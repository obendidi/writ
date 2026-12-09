// Persistent worker thread that loads the user implementation under ambient guards
// and executes individual function calls synchronously on request.

import module from "node:module";
import { parentPort, workerData } from "node:worker_threads";
import { fileURLToPath, pathToFileURL } from "node:url";
import {
  collectMutableRefs,
  extractErrorVariant,
  hasAliasedMutableRef,
  isPortType,
  jsMatchesSnapshot,
  jsToWritChecked,
  mapIdentifier,
  snapshotJs,
  writToJs,
} from "./boundary.mjs";
import { WritEvalError } from "./eval.mjs";
import { createPortFake } from "./ports.mjs";
import { renderRawJsValue } from "./render.mjs";
import { installAmbientGuards } from "./sandbox.mjs";

const { implPath, ir, naming, sab, replyPort } = workerData;
const ctrl = new Int32Array(sab);

function sendReply(payload) {
  replyPort.postMessage(payload);
  Atomics.store(ctrl, 0, 1);
  Atomics.notify(ctrl, 0);
}

// Desugar TypeScript constructor parameter properties (e.g. `constructor(public code: string)`)
// when Node's built-in strip-only type stripping rejects them with ERR_UNSUPPORTED_TYPESCRIPT_SYNTAX.
function desugarTsParamProperties(source) {
  const re = /\bconstructor\s*\(([^)]*)\)\s*\{/g;
  let out = "";
  let last = 0;
  let m;
  while ((m = re.exec(source)) !== null) {
    const params = m[1];
    if (!/\b(?:public|private|protected|readonly)\s+/.test(params)) continue;
    const parts = splitTopLevelCommas(params);
    const assignments = [];
    const cleaned = parts.map((part) => {
      const pm = part.match(/^\s*(?:(?:public|private|protected|readonly)\s+)+([A-Za-z_$][A-Za-z0-9_$]*)/);
      if (pm) {
        assignments.push(`this.${pm[1]} = ${pm[1]};`);
        return part.replace(/\b(?:public|private|protected|readonly)\s+/g, "");
      }
      return part;
    });
    if (assignments.length === 0) continue;
    const bodyStart = m.index + m[0].length;
    const rest = source.slice(bodyStart);
    const superMatch = rest.match(/^(\s*super\s*\([^)]*\)\s*;?)/);
    out += source.slice(last, m.index);
    out += `constructor(${cleaned.join(",")}) {`;
    if (superMatch) {
      out += `${superMatch[1]} ${assignments.join(" ")}`;
      last = bodyStart + superMatch[1].length;
    } else {
      out += ` ${assignments.join(" ")}`;
      last = bodyStart;
    }
  }
  out += source.slice(last);
  return out;
}

function splitTopLevelCommas(str) {
  const parts = [];
  let depth = 0;
  let start = 0;
  for (let i = 0; i < str.length; i++) {
    const ch = str[i];
    if (ch === "(" || ch === "[" || ch === "{" || ch === "<") depth++;
    else if (ch === ")" || ch === "]" || ch === "}" || ch === ">") depth = Math.max(0, depth - 1);
    else if (ch === "," && depth === 0) {
      parts.push(str.slice(start, i));
      start = i + 1;
    }
  }
  parts.push(str.slice(start));
  return parts;
}

const sandbox = installAmbientGuards();

// Register hook so `.ts` files with parameter properties still load using Node's built-in type stripper.
if (typeof module.registerHooks === "function") {
  module.registerHooks({
    load(url, context, nextLoad) {
      if (url.endsWith(".ts") && url.startsWith("file://")) {
        try {
          return nextLoad(url, context);
        } catch (err) {
          if (err && err.code === "ERR_UNSUPPORTED_TYPESCRIPT_SYNTAX") {
            const raw = sandbox.origReadFileSync(fileURLToPath(url), "utf8");
            const desugared = desugarTsParamProperties(raw);
            const stripped = module.stripTypeScriptTypes(desugared, { mode: "strip" });
            return { format: "module", source: stripped, shortCircuit: true };
          }
          throw err;
        }
      }
      return nextLoad(url, context);
    },
  });
}

let implModule;
try {
  implModule = await import(pathToFileURL(implPath).href);
} catch (err) {
  sendReply({
    ready: false,
    error: {
      code: "E_IMPORT",
      message: `Failed to import ${implPath}: ${err?.message || String(err)}`,
      detail: err?.stack ? { stack: String(err.stack).split("\n").slice(0, 6).join("\n") } : null,
    },
  });
  process.exit(0);
}

const exportsMap = {};
const missingExports = {};
for (const [fnName] of Object.entries(ir.fns || {})) {
  const origin = ir.origins?.[fnName];
  if (origin && origin !== ir.module) continue;
  const exportName = mapIdentifier(fnName, naming);
  if (typeof implModule[exportName] === "function") {
    exportsMap[fnName] = implModule[exportName];
  } else if (implModule.default && typeof implModule.default[exportName] === "function") {
    exportsMap[fnName] = implModule.default[exportName].bind(implModule.default);
  } else {
    missingExports[fnName] = exportName;
  }
}

sendReply({
  ready: true,
  missingExports,
});

function formatCrash(err) {
  if (err instanceof Error) {
    return `${err.name}: ${err.message}`;
  }
  return renderRawJsValue(err);
}

parentPort.on("message", (msg) => {
  const { fnName, nonPortArgs, portConfigs } = msg;
  const fnDecl = ir.fns[fnName];
  const implFn = exportsMap[fnName];
  if (typeof implFn !== "function") {
    sendReply({
      timedOut: false,
      ambientViolations: [],
      ambientBlocked: false,
      stdout: "",
      portViews: {},
      renderedPortCalls: [],
      observedSourceReturns: {},
      nonAuditSinkCalled: false,
      nonAuditStateChanged: false,
      undeclaredEffects: [],
      portBadArg: null,
      mutatedParams: [],
      outcome: "crash",
      writResult: null,
      rawResultRendered: null,
      raisedVariant: null,
      undeclaredRaiseCode: null,
      crashMessage: `Exported function '${mapIdentifier(fnName, naming)}' not found`,
      aliased: false,
      shapeError: null,
      postMutArgs: {},
      evalError: null,
    });
    return;
  }
  const declaredEffects = new Set((fnDecl.effects || []).map((e) => e.name));
  const evalCtxBase = {
    ir,
    locals: {},
    params: {},
    oldParams: {},
    fnCaller: null,
  };

  const jsArgs = [];
  const nonMutSnapshots = []; // { name, jsVal }
  const nonMutArgRefs = new Set();
  const mutParams = []; // { name, ty, jsVal }
  const portFakes = {}; // paramName -> { fakeObj, getSnapshot }
  const sharedRenderedCalls = [];

  let nonPortIdx = 0;
  for (const param of fnDecl.params) {
    const pName = param.name.name;
    if (isPortType(param.ty, ir)) {
      const portDecl = ir.ports[param.ty.name.name];
      const fake = createPortFake({
        paramName: pName,
        portDecl,
        portConfig: portConfigs[pName],
        ir,
        naming,
        isDeclaredEffect: declaredEffects.has(pName),
        onAmbientPause: sandbox.pauseGuards,
        sharedRenderedCalls,
      });
      portFakes[pName] = fake;
      jsArgs.push(fake.fakeObj);
    } else {
      const writArg = nonPortArgs[nonPortIdx++];
      const jsVal = writToJs(writArg, param.ty, ir, naming);
      jsArgs.push(jsVal);
      if (param.mutable) {
        mutParams.push({ name: pName, ty: param.ty, jsVal });
      } else {
        nonMutSnapshots.push({ name: pName, jsVal, snap: snapshotJs(jsVal) });
        collectMutableRefs(jsVal, param.ty, ir, naming, nonMutArgRefs);
      }
    }
  }

  let threw = false;
  let thrownVal = null;
  let rawResult = undefined;

  sandbox.beginCall();
  try {
    rawResult = implFn(...jsArgs);
  } catch (err) {
    threw = true;
    thrownVal = err;
  } finally {
    var ambientInfo = sandbox.endCall();
  }

  // Collect port snapshots
  const portViews = {};
  const renderedPortCalls = sharedRenderedCalls;
  const observedSourceReturns = {};
  let nonAuditSinkCalled = false;
  let nonAuditStateChanged = false;
  const undeclaredEffects = [];
  let portBadArg = null;

  for (const [pName, fake] of Object.entries(portFakes)) {
    const snap = fake.getSnapshot();
    portViews[pName] = snap.portView;
    observedSourceReturns[pName] = snap.observedSourceReturns;
    if (snap.nonAuditSinkCalled) nonAuditSinkCalled = true;
    if (snap.stateChanged) nonAuditStateChanged = true;
    if (snap.undeclaredEffectCalled) undeclaredEffects.push(pName);
    if (snap.badArgViolation && !portBadArg) portBadArg = snap.badArgViolation;
  }

  // Check V_INPUT_MUTATED
  const mutatedParams = [];
  for (const entry of nonMutSnapshots) {
    if (!jsMatchesSnapshot(entry.jsVal, entry.snap)) {
      mutatedParams.push(entry.name);
    }
  }

  const response = {
    timedOut: false,
    ambientViolations: ambientInfo.violations,
    ambientBlocked: Boolean(threw && thrownVal && typeof thrownVal === "object" && thrownVal.$writAmbient),
    stdout: ambientInfo.stdout,
    portViews,
    renderedPortCalls,
    observedSourceReturns,
    nonAuditSinkCalled,
    nonAuditStateChanged,
    undeclaredEffects,
    portBadArg,
    mutatedParams,
    outcome: "return",
    writResult: null,
    rawResultRendered: null,
    raisedVariant: null,
    undeclaredRaiseCode: null,
    crashMessage: null,
    aliased: false,
    shapeError: null,
    postMutArgs: {},
    evalError: null,
  };

  if (threw) {
    if (response.ambientBlocked) {
      response.outcome = "ambient_blocked";
      sendReply(response);
      return;
    }

    const code =
      thrownVal !== null && typeof thrownVal === "object" && typeof thrownVal.code === "string"
        ? thrownVal.code
        : null;
    const isDeclaredRaise = code !== null && (fnDecl.raises || []).some((r) => r.variant.name === code);

    if (isDeclaredRaise) {
      try {
        const extracted = extractErrorVariant(thrownVal, code, ir, naming, evalCtxBase);
        if (!extracted.ok) {
          response.outcome = "raise_shape_error";
          response.shapeError = extracted.reason;
          response.crashMessage = formatCrash(thrownVal);
        } else {
          response.outcome = "declared_raise";
          response.raisedVariant = extracted.value;
        }
      } catch (err) {
        if (err instanceof WritEvalError) {
          response.evalError = { message: err.message, span: err.span, line: err.line };
        } else {
          response.outcome = "crash";
          response.crashMessage = formatCrash(err);
        }
      }
    } else if (code !== null && ir.variants && Object.prototype.hasOwnProperty.call(ir.variants, code)) {
      response.outcome = "undeclared_raise";
      response.undeclaredRaiseCode = code;
      response.crashMessage = formatCrash(thrownVal);
    } else {
      response.outcome = "crash";
      response.crashMessage = formatCrash(thrownVal);
    }
    sendReply(response);
    return;
  }

  // Normal return path
  response.aliased = hasAliasedMutableRef(nonMutArgRefs, rawResult, fnDecl.ret, ir, naming);

  try {
    const checked = jsToWritChecked(rawResult, fnDecl.ret, ir, naming, evalCtxBase, "result");
    if (!checked.ok) {
      response.shapeError = checked.reason;
      response.rawResultRendered = renderRawJsValue(rawResult);
    } else {
      response.writResult = checked.value;
    }

    // Validate and convert post-call `mut` parameters
    if (!response.shapeError) {
      for (const mp of mutParams) {
        const mRes = jsToWritChecked(mp.jsVal, mp.ty, ir, naming, evalCtxBase, mp.name);
        if (!mRes.ok) {
          response.shapeError = mRes.reason;
          response.rawResultRendered = renderRawJsValue(rawResult);
          break;
        }
        response.postMutArgs[mp.name] = mRes.value;
      }
    }
  } catch (err) {
    if (err instanceof WritEvalError) {
      response.evalError = { message: err.message, span: err.span, line: err.line };
    } else {
      response.outcome = "crash";
      response.crashMessage = formatCrash(err);
    }
  }

  sendReply(response);
});
