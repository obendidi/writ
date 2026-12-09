// Recording port fakes for sink, source, and model ports (reference §4).

import { evalBlock, evalExpr } from "./eval.mjs";
import { jsToWritChecked, mapIdentifier, writToJs } from "./boundary.mjs";
import { renderPortCall } from "./render.mjs";
import { cloneWritValue, makeRecord, makeTuple, writEq, zeroValue } from "./values.mjs";

export function computeDefaultPortState(portDecl, ir) {
  const state = {};
  const ctx = { ir, locals: {}, params: {}, oldParams: {}, fnCaller: null };
  for (const sv of portDecl.state) {
    const sName = sv.name.name;
    if (sv.init) {
      state[sName] = evalExpr(sv.init, ctx);
    } else {
      state[sName] = zeroValue(sv.ty, ir);
    }
  }
  return state;
}

export function computeDefaultSourceZeros(portDecl, ir) {
  const zeros = {};
  for (const m of portDecl.methods) {
    if (m.ret && !m.body) {
      zeros[m.name.name] = zeroValue(m.ret, ir);
    }
  }
  return zeros;
}

export function createPortFake({
  paramName,
  portDecl,
  portConfig,
  ir,
  naming,
  isDeclaredEffect,
  onAmbientPause,
  sharedRenderedCalls = null,
}) {
  const oldState = {};
  const liveState = {};
  for (const sv of portDecl.state) {
    const sName = sv.name.name;
    const initVal = Object.prototype.hasOwnProperty.call(portConfig.initialState, sName)
      ? portConfig.initialState[sName]
      : zeroValue(sv.ty, ir);
    oldState[sName] = cloneWritValue(initVal);
    liveState[sName] = cloneWritValue(initVal);
  }

  const allCalls = [];
  const renderedCalls = [];
  const methodViews = {};
  const sourceCursors = {};
  const observedSourceReturns = {};
  for (const m of portDecl.methods) {
    const mName = m.name.name;
    methodViews[mName] = { calls: [], returns: [] };
    sourceCursors[mName] = 0;
    observedSourceReturns[mName] = [];
  }

  let nonAuditSinkCalled = false;
  let undeclaredEffectCalled = false;
  let badArgViolation = null;

  const evalCtxBase = {
    ir,
    locals: {},
    params: {},
    oldParams: {},
    fnCaller: null,
  };

  const fakeObj = {};

  for (const m of portDecl.methods) {
    const mName = m.name.name;
    const jsMethodName = mapIdentifier(mName, naming);
    const isSink = !m.ret && !m.body;
    const isSource = Boolean(m.ret) && !m.body;
    const isModel = Boolean(m.body);

    fakeObj[jsMethodName] = function (...rawArgs) {
      // Port internals are harness code, not ambient user effects.
      return onAmbientPause(() => {
        if (!isDeclaredEffect) {
          undeclaredEffectCalled = true;
        }

        // Convert and validate method arguments.
        const writArgs = [];
        for (let i = 0; i < m.params.length; i++) {
          const p = m.params[i];
          const res = jsToWritChecked(
            rawArgs[i],
            p.ty,
            ir,
            naming,
            evalCtxBase,
            `${paramName}.${mName}(arg ${i})`
          );
          if (!res.ok) {
            if (!badArgViolation) badArgViolation = res.reason;
            writArgs.push(null);
          } else {
            writArgs.push(res.value);
          }
        }

        // Record the call.
        allCalls.push(makeRecord(null, { method: mName, args: makeTuple(writArgs) }));
        const rendered = renderPortCall(paramName, mName, writArgs);
        renderedCalls.push(rendered);
        if (sharedRenderedCalls) sharedRenderedCalls.push(rendered);
        if (m.params.length === 1) {
          methodViews[mName].calls.push(writArgs[0]);
        } else {
          methodViews[mName].calls.push(makeTuple(writArgs));
        }

        if (isSink) {
          if (!portDecl.audit) {
            nonAuditSinkCalled = true;
          }
          methodViews[mName].returns.push(null);
          return null;
        }

        if (isSource) {
          const schedule = portConfig.sourceSchedules?.[mName] || [];
          const idx = sourceCursors[mName]++;
          let retWrit;
          if (idx < schedule.length) {
            retWrit = cloneWritValue(schedule[idx]);
          } else if (portConfig.sourceMode === "generated" && schedule.length > 0) {
            // Repeat last valid value (always satisfies monotonic prev >= prev refinements).
            retWrit = cloneWritValue(schedule[schedule.length - 1]);
          } else {
            retWrit = cloneWritValue(
              Object.prototype.hasOwnProperty.call(portConfig.defaultSourceZeros || {}, mName)
                ? portConfig.defaultSourceZeros[mName]
                : zeroValue(m.ret, ir)
            );
          }
          methodViews[mName].returns.push(retWrit);
          observedSourceReturns[mName].push(cloneWritValue(retWrit));
          return writToJs(retWrit, m.ret, ir, naming);
        }

        if (isModel) {
          const locals = {};
          for (const [k, v] of Object.entries(liveState)) {
            locals[k] = v;
          }
          for (let i = 0; i < m.params.length; i++) {
            locals[m.params[i].name.name] = writArgs[i];
          }
          const modelCtx = {
            ir,
            locals,
            params: {},
            oldParams: {},
            fnCaller: null,
          };
          const retWrit = evalBlock(m.body, modelCtx, liveState);
          methodViews[mName].returns.push(retWrit);
          if (!m.ret) return null;
          return writToJs(retWrit, m.ret, ir, naming);
        }

        return null;
      });
    };
  }

  function getSnapshot() {
    let stateChanged = false;
    if (!portDecl.audit) {
      for (const sv of portDecl.state) {
        const sName = sv.name.name;
        if (!writEq(liveState[sName], oldState[sName])) {
          stateChanged = true;
          break;
        }
      }
    }
    const portView = {
      $writ: "port_view",
      portType: portDecl.name.name,
      calls: allCalls,
      methods: methodViews,
      state: liveState,
      oldState,
    };
    return {
      portView,
      renderedCalls,
      nonAuditSinkCalled,
      stateChanged,
      undeclaredEffectCalled,
      badArgViolation,
      observedSourceReturns,
    };
  }

  return { fakeObj, getSnapshot };
}
