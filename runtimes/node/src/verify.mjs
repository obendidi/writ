// Core verification engine: examples, fast-check property tests with shrinking,
// all checks in reference §5.2, laws, and deterministic report construction.

import fs from "node:fs";
import path from "node:path";
import process from "node:process";
import fc from "fast-check";
import { isPortType, mapIdentifier } from "./boundary.mjs";
import { DeclaredRaiseSignal, RuntimeViolationSignal, WritEvalError, evalExpr } from "./eval.mjs";
import { buildFnCaseArb, buildLawCaseArb, collectExampleHints } from "./generate.mjs";
import { computeDefaultPortState, computeDefaultSourceZeros } from "./ports.mjs";
import {
  computePortRenderSpecs,
  renderCall,
  renderExpr,
  renderValue,
  sliceClauseText,
} from "./render.mjs";
import { WorkerRunner } from "./runner.mjs";
import { cloneWritValue, writEq } from "./values.mjs";

const RUNTIME_VERSION = "0.1.0";
const FAST_CHECK_VERSION = "4.11.0";
const MAX_FUZZ_PASSES = 3;

export function makeRuntimeMeta() {
  return {
    lang: "typescript",
    version: RUNTIME_VERSION,
    host: `Node.js ${process.version}`,
    engine: `fast-check ${FAST_CHECK_VERSION}`,
  };
}

// Deterministic 32-bit signed integer seed from a u64 seed + label string.
export function deriveFcSeed(seedBigInt, label) {
  let h = 0x811c9dc5;
  const seedStr = `${seedBigInt.toString()}:${label}`;
  for (let i = 0; i < seedStr.length; i++) {
    h ^= seedStr.charCodeAt(i);
    h = Math.imul(h, 0x01000193);
  }
  return h | 0;
}

function buildObserved(res) {
  let result = null;
  let raised = null;
  if (!res.timedOut) {
    if (res.outcome === "return") {
      if (res.shapeError) {
        result = res.rawResultRendered ?? null;
      } else {
        result = renderValue(res.writResult);
      }
    } else if (res.outcome === "declared_raise") {
      raised = renderValue(res.raisedVariant);
    } else if (res.outcome === "undeclared_raise") {
      raised = res.undeclaredRaiseCode;
    } else if (res.outcome === "crash" || res.outcome === "raise_shape_error") {
      raised = res.crashMessage || "error";
    }
  }
  return {
    result,
    raised,
    port_calls: res.renderedPortCalls || [],
    stdout: res.stdout || "",
  };
}

function makeViolation({ code, clause = null, message, call, observed, detail = null }) {
  return {
    code,
    clause,
    message,
    call,
    observed,
    detail,
    trace: [],
  };
}

function buildDefaultPortConfigs(fnDecl, ir, overridesByParam = {}) {
  const portConfigs = {};
  for (const param of fnDecl.params) {
    if (!isPortType(param.ty, ir)) continue;
    const pName = param.name.name;
    const portDecl = ir.ports[param.ty.name.name];
    const defaultState = computeDefaultPortState(portDecl, ir);
    const defaultSourceZeros = computeDefaultSourceZeros(portDecl, ir);
    const initialState = {};
    for (const [k, v] of Object.entries(defaultState)) {
      initialState[k] = cloneWritValue(v);
    }
    const sourceSchedules = {};
    const spec = overridesByParam[pName];
    if (spec && spec.$writ === "port_spec") {
      for (const [k, v] of Object.entries(spec.overrides || {})) {
        if (Object.prototype.hasOwnProperty.call(initialState, k)) {
          initialState[k] = cloneWritValue(v);
        } else if (Array.isArray(v)) {
          sourceSchedules[k] = v.map(cloneWritValue);
        }
      }
    }
    portConfigs[pName] = {
      initialState,
      defaultState,
      sourceSchedules,
      defaultSourceZeros,
      sourceMode: "scripted",
    };
  }
  return portConfigs;
}

function buildReplayPortConfigs(fnDecl, portConfigs, observedSourceReturns, ir) {
  const replay = {};
  for (const param of fnDecl.params) {
    if (!isPortType(param.ty, ir)) continue;
    const pName = param.name.name;
    const orig = portConfigs[pName];
    const obs = observedSourceReturns?.[pName] || {};
    const schedules = {};
    for (const [mName, returns] of Object.entries(obs)) {
      schedules[mName] = returns.map(cloneWritValue);
    }
    replay[pName] = {
      initialState: orig.initialState,
      defaultState: orig.defaultState,
      sourceSchedules: schedules,
      defaultSourceZeros: orig.defaultSourceZeros,
      sourceMode: "scripted",
    };
  }
  return replay;
}

function checkDeterminismMismatch(res1, res2, fnDecl, ir) {
  if (res2.timedOut) return "re-run timed out";
  if (res1.outcome !== res2.outcome) {
    return `outcome differed on re-run (${res1.outcome} vs ${res2.outcome})`;
  }
  if (res1.outcome === "return" && !res1.shapeError && !res2.shapeError) {
    if (!writEq(res1.writResult, res2.writResult)) {
      return `return value differed on re-run (${renderValue(res1.writResult)} vs ${renderValue(res2.writResult)})`;
    }
    for (const [k, v1] of Object.entries(res1.postMutArgs || {})) {
      if (!writEq(v1, res2.postMutArgs?.[k])) {
        return `mutated parameter '${k}' differed on re-run`;
      }
    }
  }
  if (res1.outcome === "declared_raise") {
    if (!writEq(res1.raisedVariant, res2.raisedVariant)) {
      return `raised error differed on re-run (${renderValue(res1.raisedVariant)} vs ${renderValue(res2.raisedVariant)})`;
    }
  }
  for (const param of fnDecl.params) {
    if (!isPortType(param.ty, ir)) continue;
    const pName = param.name.name;
    const c1 = res1.portViews?.[pName]?.calls || [];
    const c2 = res2.portViews?.[pName]?.calls || [];
    if (!writEq(c1, c2)) {
      return `port '${pName}' calls differed on re-run`;
    }
  }
  return null;
}

function buildPostCallParams(fnDecl, nonPortArgs, res, ir) {
  const params = {};
  const oldParams = {};
  let idx = 0;
  for (const param of fnDecl.params) {
    const pName = param.name.name;
    if (isPortType(param.ty, ir)) {
      params[pName] = res.portViews[pName];
    } else {
      const preVal = nonPortArgs[idx++];
      oldParams[pName] = preVal;
      if (param.mutable && res.outcome === "return" && Object.prototype.hasOwnProperty.call(res.postMutArgs, pName)) {
        params[pName] = res.postMutArgs[pName];
      } else {
        params[pName] = preVal;
      }
    }
  }
  return { params, oldParams };
}

function evaluateCallChecks({
  fnDecl,
  nonPortArgs,
  portConfigs,
  runner,
  ir,
  sourceBytes,
  checkDeterminism = true,
  checkClauses = true,
  timeoutMs,
}) {
  const fnName = fnDecl.name.name;
  const res = runner.call(fnName, nonPortArgs, portConfigs);

  const portRenderSpecs = computePortRenderSpecs(fnDecl, portConfigs, res.portViews, ir);
  const callStr = renderCall(fnName, nonPortArgs, portRenderSpecs);
  const observed = buildObserved(res);

  if (res.timedOut) {
    return {
      res,
      callStr,
      observed,
      violations: [
        makeViolation({
          code: "V_TIMEOUT",
          message: `call exceeded timeout of ${timeoutMs}ms`,
          call: callStr,
          observed,
        }),
      ],
    };
  }

  if (res.evalError) {
    throw new WritEvalError(res.evalError.message, res.evalError.span);
  }

  const violations = [];

  if (res.ambientViolations.length > 0) {
    const uniqueSources = [...new Set(res.ambientViolations)];
    violations.push(
      makeViolation({
        code: "V_AMBIENT",
        message: `ambient effect accessed: ${uniqueSources.join(", ")}`,
        call: callStr,
        observed,
      })
    );
    if (res.ambientBlocked) {
      return { res, callStr, observed, violations };
    }
  }

  if (res.undeclaredEffects.length > 0) {
    violations.push(
      makeViolation({
        code: "V_EFFECT_UNDECLARED",
        message: `called port not declared in effects: ${res.undeclaredEffects.join(", ")}`,
        call: callStr,
        observed,
      })
    );
  }

  if (res.mutatedParams.length > 0) {
    violations.push(
      makeViolation({
        code: "V_INPUT_MUTATED",
        message: `non-mut argument mutated: ${res.mutatedParams.join(", ")}`,
        call: callStr,
        observed,
      })
    );
  }

  if (res.portBadArg) {
    violations.push(
      makeViolation({
        code: "V_SHAPE",
        message: `invalid port call argument: ${res.portBadArg}`,
        call: callStr,
        observed,
      })
    );
  }

  if (res.outcome === "crash") {
    violations.push(
      makeViolation({
        code: "V_CRASH",
        message: `uncaught exception: ${res.crashMessage}`,
        call: callStr,
        observed,
      })
    );
  } else if (res.outcome === "undeclared_raise") {
    violations.push(
      makeViolation({
        code: "V_UNDECLARED_RAISE",
        message: `raised error variant '${res.undeclaredRaiseCode}' not declared in raises`,
        call: callStr,
        observed,
      })
    );
  } else if (res.outcome === "raise_shape_error") {
    violations.push(
      makeViolation({
        code: "V_SHAPE",
        message: res.shapeError,
        call: callStr,
        observed,
      })
    );
  } else if (res.outcome === "declared_raise") {
    if (res.nonAuditSinkCalled || res.nonAuditStateChanged) {
      violations.push(
        makeViolation({
          code: "V_NOT_TRANSACTIONAL",
          message: "non-audit port effect occurred before raising",
          call: callStr,
          observed,
        })
      );
    }

    if (checkClauses) {
      const { params, oldParams } = buildPostCallParams(fnDecl, nonPortArgs, res, ir);
      const evalCtx = { ir, locals: {}, params, oldParams, fnCaller: null };

      const triggered = [];
      const raisesList = fnDecl.raises || [];
      for (let i = 0; i < raisesList.length; i++) {
        const rc = raisesList[i];
        if (rc.when) {
          if (evalExpr(rc.when, evalCtx)) {
            triggered.push({ rc, index: i });
          }
        }
      }
      const allHaveWhen = raisesList.length > 0 && raisesList.every((r) => r.when !== null);

      if (triggered.length > 0 && !triggered.some((t) => t.rc.variant.name === res.raisedVariant.tag)) {
        const expected = triggered.map((t) => t.rc.variant.name).join(" or ");
        const firstTrig = triggered[0];
        violations.push(
          makeViolation({
            code: "V_RAISE_EXPECTED",
            clause: {
              kind: "raises",
              index: firstTrig.index,
              line: firstTrig.rc.span?.line ?? 0,
              text: sliceClauseText(sourceBytes, firstTrig.rc.when.span, firstTrig.rc.when),
            },
            message: `expected ${expected} to be raised, got ${res.raisedVariant.tag}`,
            call: callStr,
            observed,
          })
        );
      } else if (triggered.length === 0 && allHaveWhen) {
        violations.push(
          makeViolation({
            code: "V_RAISE_UNEXPECTED",
            message: `raised ${res.raisedVariant.tag} when no raises condition held`,
            call: callStr,
            observed,
          })
        );
      }

      const onRaiseCtx = {
        ir,
        locals: { error: res.raisedVariant },
        params,
        oldParams,
        fnCaller: null,
      };
      for (let i = 0; i < (fnDecl.on_raise || []).length; i++) {
        const expr = fnDecl.on_raise[i];
        const opts = { captureDetail: true, detail: null };
        const ok = evalExpr(expr, onRaiseCtx, opts);
        if (!ok) {
          violations.push(
            makeViolation({
              code: "V_ON_RAISE",
              clause: {
                kind: "on_raise",
                index: i,
                line: expr.span?.line ?? 0,
                text: sliceClauseText(sourceBytes, expr.span, expr),
              },
              message: "on raise condition does not hold",
              call: callStr,
              observed,
              detail: opts.detail,
            })
          );
          break;
        }
      }
    }
  } else if (res.outcome === "return") {
    const { params, oldParams } = buildPostCallParams(fnDecl, nonPortArgs, res, ir);
    const evalCtx = { ir, locals: {}, params, oldParams, fnCaller: null };

    if (checkClauses) {
      const raisesList = fnDecl.raises || [];
      for (let i = 0; i < raisesList.length; i++) {
        const rc = raisesList[i];
        if (rc.when && evalExpr(rc.when, evalCtx)) {
          violations.push(
            makeViolation({
              code: "V_RAISE_EXPECTED",
              clause: {
                kind: "raises",
                index: i,
                line: rc.span?.line ?? 0,
                text: sliceClauseText(sourceBytes, rc.when.span, rc.when),
              },
              message: `expected ${rc.variant.name} to be raised, but function returned normally`,
              call: callStr,
              observed,
            })
          );
          break;
        }
      }
    }

    if (res.aliased) {
      violations.push(
        makeViolation({
          code: "V_ALIASED",
          message: "result shares a mutable object with an argument",
          call: callStr,
          observed,
        })
      );
    }

    if (res.shapeError) {
      violations.push(
        makeViolation({
          code: "V_SHAPE",
          message: res.shapeError,
          call: callStr,
          observed,
        })
      );
    } else if (checkClauses) {
      const ensuresCtx = {
        ir,
        locals: { result: res.writResult },
        params,
        oldParams,
        fnCaller: null,
      };
      for (let i = 0; i < (fnDecl.ensures || []).length; i++) {
        const expr = fnDecl.ensures[i];
        const opts = { captureDetail: true, detail: null };
        const ok = evalExpr(expr, ensuresCtx, opts);
        if (!ok) {
          violations.push(
            makeViolation({
              code: "V_ENSURES",
              clause: {
                kind: "ensures",
                index: i,
                line: expr.span?.line ?? 0,
                text: sliceClauseText(sourceBytes, expr.span, expr),
              },
              message: "postcondition does not hold",
              call: callStr,
              observed,
              detail: opts.detail,
            })
          );
          break;
        }
      }
    }
  }

  // Determinism re-run
  if (checkDeterminism && !res.timedOut && !res.ambientBlocked) {
    const replayPortConfigs = buildReplayPortConfigs(fnDecl, portConfigs, res.observedSourceReturns, ir);
    const res2 = runner.call(fnName, nonPortArgs, replayPortConfigs);
    const mismatch = checkDeterminismMismatch(res, res2, fnDecl, ir);
    if (mismatch) {
      violations.push(
        makeViolation({
          code: "V_NONDETERMINISTIC",
          message: mismatch,
          call: callStr,
          observed,
        })
      );
    }
  }

  return { res, callStr, observed, violations };
}

function resolveFnCallArgs(fnDecl, posArgs, kwArgs, ir, span) {
  const nonPortArgs = [];
  const portOverrides = {};
  let posIdx = 0;

  for (const param of fnDecl.params) {
    const pName = param.name.name;
    if (isPortType(param.ty, ir)) {
      if (kwArgs && Object.prototype.hasOwnProperty.call(kwArgs, pName)) {
        portOverrides[pName] = kwArgs[pName];
      }
    } else {
      if (kwArgs && Object.prototype.hasOwnProperty.call(kwArgs, pName)) {
        nonPortArgs.push(kwArgs[pName]);
      } else if (posIdx < posArgs.length) {
        nonPortArgs.push(posArgs[posIdx++]);
      } else {
        throw new WritEvalError(`Missing argument '${pName}' for call to '${fnDecl.name.name}'`, span);
      }
    }
  }

  const portConfigs = buildDefaultPortConfigs(fnDecl, ir, portOverrides);
  return { nonPortArgs, portConfigs };
}

function runExamples(fnDecl, runner, ir, sourceBytes, timeoutMs, recordViolation) {
  const examples = fnDecl.examples || [];
  for (let i = 0; i < examples.length; i++) {
    const ex = examples[i];
    const clause = {
      kind: "examples",
      index: i,
      line: ex.span?.line ?? 0,
      text: sliceClauseText(sourceBytes, ex.span, ex.expr),
    };

    let lastCallInfo = null;

    const fnCaller = (targetName, posArgs, kwArgs, span) => {
      const targetDecl = ir.fns[targetName];
      const { nonPortArgs, portConfigs } = resolveFnCallArgs(targetDecl, posArgs, kwArgs, ir, span);
      const checked = evaluateCallChecks({
        fnDecl: targetDecl,
        nonPortArgs,
        portConfigs,
        runner,
        ir,
        sourceBytes,
        checkDeterminism: true,
        checkClauses: false, // Examples validate their own assertion; intrinsic checks still run.
        timeoutMs,
      });
      lastCallInfo = checked;
      // Record intrinsic runtime violations (V_TIMEOUT, V_AMBIENT, V_CRASH, V_INPUT_MUTATED, V_ALIASED, V_NOT_TRANSACTIONAL, V_SHAPE, V_NONDETERMINISTIC, V_UNDECLARED_RAISE, V_EFFECT_UNDECLARED)
      for (const v of checked.violations) {
        recordViolation(v);
      }
      if (checked.res.timedOut || checked.res.ambientBlocked) {
        throw new RuntimeViolationSignal(checked.violations[0]);
      }
      if (checked.res.outcome === "declared_raise") {
        throw new DeclaredRaiseSignal(checked.res.raisedVariant, checked);
      }
      if (checked.res.outcome !== "return" || checked.res.shapeError) {
        throw new RuntimeViolationSignal(checked.violations[0]);
      }
      return checked.res.writResult;
    };

    const evalCtx = { ir, locals: {}, params: {}, oldParams: {}, fnCaller };

    if (ex.raises) {
      const expectedTag = ex.raises.name;
      try {
        evalExpr(ex.expr, evalCtx);
        // Returned without raising!
        recordViolation(
          makeViolation({
            code: "V_EXAMPLE",
            clause,
            message: `example expected ${expectedTag} to be raised, but call returned normally`,
            call: lastCallInfo?.callStr || renderExpr(ex.expr),
            observed: lastCallInfo?.observed || { result: null, raised: null, port_calls: [], stdout: "" },
          })
        );
      } catch (err) {
        if (err instanceof DeclaredRaiseSignal) {
          if (err.variant.tag !== expectedTag) {
            recordViolation(
              makeViolation({
                code: "V_EXAMPLE",
                clause,
                message: `example expected ${expectedTag}, got ${err.variant.tag}`,
                call: err.callResult.callStr,
                observed: err.callResult.observed,
              })
            );
          }
        } else if (err instanceof RuntimeViolationSignal) {
          // Intrinsic violation already recorded (e.g. V_CRASH, V_AMBIENT, V_TIMEOUT)
        } else {
          throw err;
        }
      }
    } else {
      const opts = { captureDetail: true, detail: null };
      try {
        const ok = evalExpr(ex.expr, evalCtx, opts);
        if (!ok) {
          recordViolation(
            makeViolation({
              code: "V_EXAMPLE",
              clause,
              message: "example assertion does not hold",
              call: lastCallInfo?.callStr || renderExpr(ex.expr),
              observed: lastCallInfo?.observed || { result: null, raised: null, port_calls: [], stdout: "" },
              detail: opts.detail,
            })
          );
        }
      } catch (err) {
        if (err instanceof DeclaredRaiseSignal) {
          recordViolation(
            makeViolation({
              code: "V_EXAMPLE",
              clause,
              message: `example raised unexpected ${err.variant.tag}`,
              call: err.callResult.callStr,
              observed: err.callResult.observed,
            })
          );
        } else if (err instanceof RuntimeViolationSignal) {
          // Intrinsic violation already recorded
        } else {
          throw err;
        }
      }
    }
  }
}

function checkRequires(requiresExprs, fnDecl, nonPortArgs, ir) {
  if (!requiresExprs || requiresExprs.length === 0) return true;
  const params = {};
  let idx = 0;
  for (const p of fnDecl.params) {
    if (!isPortType(p.ty, ir)) {
      params[p.name.name] = nonPortArgs[idx++];
    }
  }
  const ctx = { ir, locals: {}, params, oldParams: params, fnCaller: null };
  for (const req of requiresExprs) {
    if (!evalExpr(req, ctx)) return false;
  }
  return true;
}

function verifyFunction({ fnDecl, runner, ir, hints, sourceBytes, seedBigInt, cases, timeoutMs, boundPathLabel, naming }) {
  const fnName = fnDecl.name.name;
  const exportName = mapIdentifier(fnName, naming);
  const boundTo = `${boundPathLabel}:${exportName}`;
  const t0 = performance.now();

  const violationsByCode = new Map();
  const recordViolation = (v) => {
    if (v && !violationsByCode.has(v.code)) {
      violationsByCode.set(v.code, v);
    }
  };

  let totalExecuted = 0;
  let totalDiscarded = 0;

  try {
    // 1. Run concrete examples first
    runExamples(fnDecl, runner, ir, sourceBytes, timeoutMs, recordViolation);

    // 2. Property-based testing with fast-check + shrinking per distinct violation code
    const caseArb = buildFnCaseArb(fnDecl, ir, hints);
    const fuzzedCodes = new Set();

    for (let pass = 0; pass < MAX_FUZZ_PASSES; pass++) {
      const remainingCases = pass === 0 ? cases : Math.max(20, cases - totalExecuted);
      if (pass > 0 && remainingCases <= 0) break;

      const passSeed = deriveFcSeed(seedBigInt, pass === 0 ? `fn:${fnName}` : `fn:${fnName}:pass${pass}`);
      let shrinkingTarget = null;
      let bestViolation = null;
      let passExecuted = 0;
      let passDiscarded = 0;
      let evalErrorThrown = null;

      const prop = fc.property(caseArb, (tc) => {
        try {
          if (!checkRequires(fnDecl.requires, fnDecl, tc.nonPortArgs, ir)) {
            if (shrinkingTarget === null) passDiscarded++;
            fc.pre(false);
          }

          if (shrinkingTarget === null) passExecuted++;

          const checked = evaluateCallChecks({
            fnDecl,
            nonPortArgs: tc.nonPortArgs,
            portConfigs: tc.portConfigs,
            runner,
            ir,
            sourceBytes,
            checkDeterminism: true,
            checkClauses: true,
            timeoutMs,
          });

          if (shrinkingTarget !== null) {
            const match = checked.violations.find((v) => v.code === shrinkingTarget);
            if (match) {
              bestViolation = match;
              return false;
            }
            return true;
          }

          // Ignore violation codes already collected in an earlier fuzz pass
          const novel = checked.violations.find((v) => !fuzzedCodes.has(v.code) && !violationsByCode.has(v.code));
          if (novel) {
            shrinkingTarget = novel.code;
            bestViolation = novel;
            return false;
          }
          return true;
        } catch (err) {
          if (err instanceof WritEvalError) {
            evalErrorThrown = err;
            return false;
          }
          throw err;
        }
      });

      fc.check(prop, {
        seed: passSeed,
        numRuns: remainingCases,
        maxSkipsPerRun: 30,
      });

      if (evalErrorThrown) {
        throw evalErrorThrown;
      }

      if (pass === 0) {
        totalExecuted = passExecuted;
        totalDiscarded = passDiscarded;
      } else {
        totalExecuted += passExecuted;
        totalDiscarded += passDiscarded;
      }

      if (bestViolation) {
        fuzzedCodes.add(bestViolation.code);
        recordViolation(bestViolation);
        // On timeout, stop extra passes to stay within latency budget.
        if (bestViolation.code === "V_TIMEOUT") break;
        continue;
      }

      if (pass === 0 && passExecuted === 0 && passDiscarded > 0) {
        recordViolation(
          makeViolation({
            code: "V_REQUIRES_UNSATISFIABLE",
            clause:
              fnDecl.requires.length > 0
                ? {
                    kind: "requires",
                    index: 0,
                    line: fnDecl.requires[0].span?.line ?? 0,
                    text: sliceClauseText(sourceBytes, fnDecl.requires[0].span, fnDecl.requires[0]),
                  }
                : null,
            message: `generation found no input satisfying requires (${passDiscarded} discarded)`,
            call: `${fnName}(...)`,
            observed: { result: null, raised: null, port_calls: [], stdout: "" },
          })
        );
      }

      // No new failure found in this pass -> done!
      break;
    }
  } catch (err) {
    if (err instanceof WritEvalError) {
      const durationMs = Math.round(performance.now() - t0);
      return {
        fnReport: {
          name: fnName,
          bound_to: boundTo,
          status: "error",
          cases: totalExecuted,
          discarded: totalDiscarded,
          duration_ms: durationMs,
          violations: Array.from(violationsByCode.values()),
        },
        evalError: {
          code: "E_EVAL",
          message: `Contract evaluation error in ${fnName} (line ${err.line}): ${err.message}`,
          detail: { fn: fnName, line: err.line },
        },
      };
    }
    throw err;
  }

  const violations = Array.from(violationsByCode.values());
  const durationMs = Math.round(performance.now() - t0);
  return {
    fnReport: {
      name: fnName,
      bound_to: boundTo,
      status: violations.length === 0 ? "pass" : "fail",
      cases: totalExecuted,
      discarded: totalDiscarded,
      duration_ms: durationMs,
      violations,
    },
    evalError: null,
  };
}

function verifyLaw({ lawDecl, runner, missingExports, ir, hints, sourceBytes, seedBigInt, cases, timeoutMs }) {
  const lawName = lawDecl.name.name;
  const lawArb = buildLawCaseArb(lawDecl, ir, hints);
  const lawSeed = deriveFcSeed(seedBigInt, `law:${lawName}`);

  let executed = 0;
  let discarded = 0;
  let shrinkingTarget = null;
  let bestViolation = null;
  let evalErrorThrown = null;
  let missingFnHit = null;

  const clause = {
    kind: "law",
    index: 0,
    line: lawDecl.body.span?.line ?? lawDecl.span?.line ?? 0,
    text: sliceClauseText(sourceBytes, lawDecl.body.span, lawDecl.body),
  };

  function formatLawCall(bindings) {
    const parts = lawDecl.binders.map((b) => `${b.name.name}=${renderValue(bindings[b.name.name])}`);
    return `${lawName}(${parts.join(", ")})`;
  }

  const prop = fc.property(lawArb, (bindings) => {
    try {
      const reqCtx = { ir, locals: { ...bindings }, params: {}, oldParams: {}, fnCaller: null };
      for (const req of lawDecl.requires || []) {
        if (!evalExpr(req, reqCtx)) {
          if (shrinkingTarget === null) discarded++;
          fc.pre(false);
        }
      }

      let lastCall = null;
      const fnCaller = (targetName, posArgs, kwArgs, span) => {
        if (missingExports && Object.prototype.hasOwnProperty.call(missingExports, targetName)) {
          missingFnHit = targetName;
          throw new Error(`Missing export ${targetName}`);
        }
        const targetDecl = ir.fns[targetName];
        const { nonPortArgs, portConfigs } = resolveFnCallArgs(targetDecl, posArgs, kwArgs, ir, span);
        const checked = evaluateCallChecks({
          fnDecl: targetDecl,
          nonPortArgs,
          portConfigs,
          runner,
          ir,
          sourceBytes,
          checkDeterminism: false,
          checkClauses: false,
          timeoutMs,
        });
        lastCall = checked;
        if (checked.res.outcome === "declared_raise") {
          throw new DeclaredRaiseSignal(checked.res.raisedVariant, checked);
        }
        if (checked.violations.length > 0) {
          throw new RuntimeViolationSignal(checked.violations[0]);
        }
        return checked.res.writResult;
      };

      const bodyCtx = { ir, locals: { ...bindings }, params: {}, oldParams: {}, fnCaller };
      const opts = { captureDetail: true, detail: null };
      let ok;
      try {
        ok = evalExpr(lawDecl.body, bodyCtx, opts);
      } catch (err) {
        if (err instanceof DeclaredRaiseSignal) {
          // Reference §6: if a call inside a law raises a declared error, discard that case.
          if (shrinkingTarget === null) discarded++;
          fc.pre(false);
        }
        if (err instanceof RuntimeViolationSignal) {
          if (shrinkingTarget === null) {
            executed++;
            shrinkingTarget = err.violation.code;
            bestViolation = err.violation;
            return false;
          }
          if (err.violation.code === shrinkingTarget) {
            bestViolation = err.violation;
            return false;
          }
          return true;
        }
        throw err;
      }

      if (shrinkingTarget === null) executed++;

      if (!ok) {
        const violation = makeViolation({
          code: "V_LAW",
          clause,
          message: `law '${lawName}' does not hold`,
          call: formatLawCall(bindings),
          observed: lastCall?.observed || { result: null, raised: null, port_calls: [], stdout: "" },
          detail: opts.detail,
        });
        if (shrinkingTarget === null) {
          shrinkingTarget = "V_LAW";
          bestViolation = violation;
          return false;
        }
        if (shrinkingTarget === "V_LAW") {
          bestViolation = violation;
          return false;
        }
      }
      return true;
    } catch (err) {
      if (missingFnHit) {
        return false;
      }
      if (err instanceof WritEvalError) {
        evalErrorThrown = err;
        return false;
      }
      throw err;
    }
  });

  fc.check(prop, {
    seed: lawSeed,
    numRuns: cases,
    maxSkipsPerRun: 30,
  });

  if (missingFnHit) {
    return {
      lawReport: {
        name: lawName,
        status: "error",
        cases: executed,
        discarded,
        violations: [],
      },
      evalError: null,
    };
  }

  if (evalErrorThrown) {
    return {
      lawReport: {
        name: lawName,
        status: "error",
        cases: executed,
        discarded,
        violations: [],
      },
      evalError: {
        code: "E_EVAL",
        message: `Contract evaluation error in law ${lawName} (line ${evalErrorThrown.line}): ${evalErrorThrown.message}`,
        detail: { law: lawName, line: evalErrorThrown.line },
      },
    };
  }

  const violations = [];
  if (bestViolation) {
    violations.push(bestViolation);
  } else if (executed === 0 && discarded > 0) {
    violations.push(
      makeViolation({
        code: "W_LAW_VACUOUS",
        clause,
        message: `law '${lawName}' is vacuous: all ${discarded} generated cases were discarded`,
        call: `${lawName}(...)`,
        observed: { result: null, raised: null, port_calls: [], stdout: "" },
      })
    );
  }

  return {
    lawReport: {
      name: lawName,
      status: violations.length === 0 ? "pass" : "fail",
      cases: executed,
      discarded,
      violations,
    },
    evalError: null,
  };
}

function resolveImplPath(root, implFlag, tsBind) {
  if (implFlag) {
    if (path.isAbsolute(implFlag)) {
      const rel = path.relative(root, implFlag);
      return { absPath: implFlag, label: rel.startsWith("..") ? implFlag : rel };
    }
    const fromRoot = path.resolve(root, implFlag);
    if (fs.existsSync(fromRoot)) {
      return { absPath: fromRoot, label: implFlag };
    }
    const fromCwd = path.resolve(implFlag);
    return { absPath: fromCwd, label: implFlag };
  }
  if (tsBind) {
    return { absPath: path.resolve(root, tsBind.path), label: tsBind.path };
  }
  return null;
}

export async function verifyContract({
  ir,
  root,
  impl = null,
  seed = 0n,
  seedNumber = 0,
  cases = 200,
  timeoutMs = 1000,
  only = null,
}) {
  const seedBigInt = typeof seed === "bigint" ? seed : BigInt(seed);
  const tsBind = (ir.binds || []).find((b) => b.lang === "typescript") || null;
  const naming = tsBind?.naming || "verbatim";

  const ownFnNames = Object.keys(ir.fns || {}).filter((name) => {
    const origin = ir.origins?.[name];
    return !origin || origin === ir.module;
  });
  const selectedFnNames = only && only.size > 0 ? ownFnNames.filter((n) => only.has(n)) : ownFnNames;
  const allLaws = ir.laws || [];
  const selectedLaws = only && only.size > 0 ? allLaws.filter((l) => only.has(l.name.name)) : allLaws;

  const baseReport = {
    runtime: makeRuntimeMeta(),
    contract: ir.module,
    command: "verify",
    seed: seedNumber,
    functions: [],
    laws: [],
    errors: [],
    lint: null,
    gaps: null,
  };

  const resolvedImpl = resolveImplPath(root, impl, tsBind);
  if (!resolvedImpl) {
    baseReport.errors.push({
      code: "E_IMPORT",
      message: `No typescript bind found in contract '${ir.module}' and no --impl path provided`,
      detail: null,
    });
    for (const fnName of selectedFnNames) {
      baseReport.functions.push({
        name: fnName,
        bound_to: "",
        status: "error",
        cases: 0,
        discarded: 0,
        duration_ms: 0,
        violations: [],
      });
    }
    return baseReport;
  }

  let sourceBytes = null;
  if (ir.source?.path) {
    const srcPath = path.resolve(root, ir.source.path);
    try {
      sourceBytes = fs.readFileSync(srcPath);
    } catch {
      sourceBytes = null;
    }
  }

  const runner = new WorkerRunner({
    implPath: resolvedImpl.absPath,
    ir,
    naming,
    timeoutMs,
  });

  try {
    const boot = runner.start();
    if (!boot.ok) {
      baseReport.errors.push(boot.error);
      for (const fnName of selectedFnNames) {
        const exportName = mapIdentifier(fnName, naming);
        baseReport.functions.push({
          name: fnName,
          bound_to: `${resolvedImpl.label}:${exportName}`,
          status: "error",
          cases: 0,
          discarded: 0,
          duration_ms: 0,
          violations: [],
        });
      }
      return baseReport;
    }

    const hints = collectExampleHints(ir);

    for (const fnName of selectedFnNames) {
      const fnDecl = ir.fns[fnName];
      const exportName = mapIdentifier(fnName, naming);
      if (Object.prototype.hasOwnProperty.call(boot.missingExports, fnName)) {
        baseReport.errors.push({
          code: "E_MISSING_FN",
          message: `Exported function '${exportName}' not found in ${resolvedImpl.label}`,
          detail: { fn: fnName, expected_export: exportName },
        });
        baseReport.functions.push({
          name: fnName,
          bound_to: `${resolvedImpl.label}:${exportName}`,
          status: "error",
          cases: 0,
          discarded: 0,
          duration_ms: 0,
          violations: [],
        });
        continue;
      }

      const { fnReport, evalError } = verifyFunction({
        fnDecl,
        runner,
        ir,
        hints,
        sourceBytes,
        seedBigInt,
        cases,
        timeoutMs,
        boundPathLabel: resolvedImpl.label,
        naming,
      });
      baseReport.functions.push(fnReport);
      if (evalError) baseReport.errors.push(evalError);
    }

    for (const lawDecl of selectedLaws) {
      const { lawReport, evalError } = verifyLaw({
        lawDecl,
        runner,
        missingExports: boot.missingExports,
        ir,
        hints,
        sourceBytes,
        seedBigInt,
        cases,
        timeoutMs,
      });
      baseReport.laws.push(lawReport);
      if (evalError) baseReport.errors.push(evalError);
    }
  } finally {
    await runner.close();
  }

  return baseReport;
}
