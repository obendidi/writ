// fast-check arbitrary generation from Writ types, with:
// - smart refinement bounds (including `prev` resolution for source ports),
// - full ±2^53 safe-integer reach with boundary landmarks (0, ±1, ±2^31, ±2^32, ±2^53-ish),
// - configurable caps with a small share of long strings (up to 128 chars) and large collections (up to 50),
// - per-case pooling of named aliases AND anonymous pools for plain unrefined str/int,
// - example value hints,
// - error-region stratification across argument-only `raises ... when` clauses.

import fc from "fast-check";
import { collectNames, evalExpr } from "./eval.mjs";
import { computeDefaultPortState, computeDefaultSourceZeros } from "./ports.mjs";
import { isPortType } from "./boundary.mjs";
import {
  isMap,
  isRecord,
  isSet,
  isTuple,
  makeMap,
  makeRecord,
  makeSet,
  makeTuple,
  makeVariant,
  strToCodePoints,
  writEq,
} from "./values.mjs";

export const GENERATOR_CAPS = Object.freeze({
  INT_MIN: Number.MIN_SAFE_INTEGER, // -(2^53 - 1), hard boundary for explicit refinements
  INT_MAX: Number.MAX_SAFE_INTEGER, //  (2^53 - 1), hard boundary for explicit refinements
  // Default magnitude cap for unbounded int sides: 2^50 (~1.13e15, ~2^53/8) reaches far past
  // 32-bit/48-bit boundaries into the ~2^53 range while leaving headroom for additions in TS
  // implementations that return JS `number` (exact integers only up to ±2^53).
  UNBOUNDED_INT_MIN: -(2 ** 50),
  UNBOUNDED_INT_MAX: 2 ** 50,
  SMALL_STR_MAX: 16,
  LONG_STR_MIN: 36,
  LONG_STR_MAX: 128,
  SMALL_COLLECTION_MAX: 6,
  LARGE_COLLECTION_MIN: 12,
  LARGE_COLLECTION_MAX: 50,
  SOURCE_SCHEDULE_LEN: 8,
  HAPPY_TRIES: 30,
});

const INT_LANDMARKS = [
  0,
  1,
  -1,
  2,
  -2,
  10,
  -10,
  127,
  128,
  -128,
  -129,
  255,
  256,
  32_767,
  32_768,
  -32_768,
  65_535,
  65_536,
  2_147_483_647, //  2^31 - 1
  2_147_483_648, //  2^31
  -2_147_483_648, // -2^31
  -2_147_483_649, // -2^31 - 1
  4_294_967_295, //  2^32 - 1
  4_294_967_296, //  2^32
  -4_294_967_296, // -2^32
  1_000_000_000_000, // 10^12
  -1_000_000_000_000,
  2 ** 42,
  -(2 ** 42),
  2 ** 48,
  -(2 ** 48),
  2 ** 50,
  -(2 ** 50),
];

const ASCII_WORD_CHARS = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789 -_!?:.,/".split("");
const PLAIN_WORD_CHARS = "abcdefghijklmnopqrstuvwxyz0123456789".split("");
const SHORT_ID_CHARS = "abcdefghijklmnopqrstuvwxyz0123456789".split("");
const UNICODE_SAMPLE_CHARS = [
  ..."abcABC0123 -_!?",
  "é",
  "è",
  "ü",
  "ñ",
  "ç",
  "É",
  "α",
  "β",
  "日",
  "本",
  "😀",
];

function exprMentionsName(expr, targetName) {
  return collectNames(expr).has(targetName);
}

function tryEvalConst(expr, ir, extraLocals = {}) {
  if (exprMentionsName(expr, "it")) return { ok: false };
  try {
    const val = evalExpr(expr, {
      ir,
      locals: extraLocals,
      params: {},
      oldParams: {},
      fnCaller: null,
    });
    return { ok: true, value: val };
  } catch {
    return { ok: false };
  }
}

function isItName(expr) {
  return expr?.e === "name" && expr.name === "it";
}

function isLenOfIt(expr) {
  return (
    expr?.e === "call" &&
    expr.func?.e === "name" &&
    expr.func.name === "len" &&
    expr.args.length === 1 &&
    !expr.args[0].name &&
    isItName(expr.args[0].value)
  );
}

function unwrapType(typeExpr, ir, seen = new Set()) {
  const preds = [];
  let cur = typeExpr;
  while (cur) {
    if (cur.t === "refined") {
      preds.push(cur.pred);
      cur = cur.base;
      continue;
    }
    if (cur.t === "named") {
      const name = cur.name.name;
      const td = ir?.types?.[name];
      if (td && td.body.kind === "alias" && !seen.has(name)) {
        seen.add(name);
        cur = td.body.ty;
        continue;
      }
    }
    break;
  }
  preds.reverse();
  return { coreType: cur, preds };
}

function splitAndClauses(expr, ir, extraLocals, out = []) {
  if (!expr) return out;
  if (expr.e === "binary" && expr.op === "and") {
    splitAndClauses(expr.left, ir, extraLocals, out);
    splitAndClauses(expr.right, ir, extraLocals, out);
    return out;
  }
  if (expr.e === "binary" && expr.op === "or") {
    const lConst = tryEvalConst(expr.left, ir, extraLocals);
    if (lConst.ok) {
      if (lConst.value) return out;
      return splitAndClauses(expr.right, ir, extraLocals, out);
    }
    const rConst = tryEvalConst(expr.right, ir, extraLocals);
    if (rConst.ok) {
      if (rConst.value) return out;
      return splitAndClauses(expr.left, ir, extraLocals, out);
    }
  }
  out.push(expr);
  return out;
}

function extractNumericBounds(clauses, isInt, ir, extraLocals) {
  let min = null;
  let max = null;
  let exact = null;
  let enumValues = null;
  const remaining = [];

  function applyBound(op, val) {
    if (isInt) {
      let n;
      if (typeof val === "bigint") n = val;
      else if (typeof val === "number" && Number.isFinite(val)) {
        if (op === "gt" || op === "ge") n = BigInt(Math.ceil(val));
        else if (op === "lt" || op === "le") n = BigInt(Math.floor(val));
        else if (Number.isInteger(val)) n = BigInt(val);
        else return false;
      } else {
        return false;
      }
      if (op === "ge") min = min === null || n > min ? n : min;
      else if (op === "gt") min = min === null || n + 1n > min ? n + 1n : min;
      else if (op === "le") max = max === null || n < max ? n : max;
      else if (op === "lt") max = max === null || n - 1n < max ? n - 1n : max;
      else if (op === "eq") exact = n;
      else return false;
      return true;
    } else {
      const n = Number(val);
      if (!Number.isFinite(n)) return false;
      if (op === "ge" || op === "gt") min = min === null || n > min ? n : min;
      else if (op === "le" || op === "lt") max = max === null || n < max ? n : max;
      else if (op === "eq") exact = n;
      else return false;
      return op !== "gt" && op !== "lt";
    }
  }

  const flipOp = { lt: "gt", le: "ge", gt: "lt", ge: "le", eq: "eq", ne: "ne" };

  for (const cl of clauses) {
    if (cl.e === "compare") {
      let allHandled = true;
      let left = cl.first;
      for (const [op, right] of cl.rest) {
        if (op === "in" && isItName(left)) {
          const rVal = tryEvalConst(right, ir, extraLocals);
          if (rVal.ok) {
            const items = Array.isArray(rVal.value)
              ? rVal.value
              : isSet(rVal.value) || isTuple(rVal.value)
                ? rVal.value.items
                : null;
            if (items && items.length > 0) {
              enumValues = items;
            } else {
              allHandled = false;
            }
          } else {
            allHandled = false;
          }
        } else if (isItName(left) && flipOp[op]) {
          const rVal = tryEvalConst(right, ir, extraLocals);
          if (!rVal.ok || !applyBound(op, rVal.value)) allHandled = false;
        } else if (isItName(right) && flipOp[op]) {
          const lVal = tryEvalConst(left, ir, extraLocals);
          if (!lVal.ok || !applyBound(flipOp[op], lVal.value)) allHandled = false;
        } else {
          allHandled = false;
        }
        left = right;
      }
      if (!allHandled) remaining.push(cl);
    } else {
      remaining.push(cl);
    }
  }

  return { min, max, exact, enumValues, remaining };
}

function extractLengthAndStringBounds(clauses, ir, extraLocals) {
  let minLength = null;
  let maxLength = null;
  let enumValues = null;
  let alphabet = null;
  const remaining = [];

  const flipOp = { lt: "gt", le: "ge", gt: "lt", ge: "le", eq: "eq" };

  function applyLenBound(op, val) {
    if (typeof val !== "bigint") return false;
    const n = Number(val);
    if (!Number.isSafeInteger(n)) return false;
    if (op === "ge") minLength = minLength === null ? n : Math.max(minLength, n);
    else if (op === "gt") minLength = minLength === null ? n + 1 : Math.max(minLength, n + 1);
    else if (op === "le") maxLength = maxLength === null ? n : Math.min(maxLength, n);
    else if (op === "lt") maxLength = maxLength === null ? n - 1 : Math.min(maxLength, n - 1);
    else if (op === "eq") {
      minLength = minLength === null ? n : Math.max(minLength, n);
      maxLength = maxLength === null ? n : Math.min(maxLength, n);
    } else {
      return false;
    }
    return true;
  }

  for (const cl of clauses) {
    if (
      cl.e === "call" &&
      cl.func?.e === "name" &&
      cl.func.name === "all" &&
      cl.args.length === 1 &&
      cl.args[0].value?.e === "comp" &&
      cl.args[0].value.clauses.length === 1
    ) {
      const comp = cl.args[0].value;
      const cc = comp.clauses[0];
      if (
        cc.target.k === "name" &&
        cc.conds.length === 0 &&
        isItName(cc.iter) &&
        comp.elt.e === "compare" &&
        comp.elt.rest.length === 1 &&
        comp.elt.rest[0][0] === "in" &&
        comp.elt.first.e === "name" &&
        comp.elt.first.name === cc.target.name.name
      ) {
        const rhs = tryEvalConst(comp.elt.rest[0][1], ir, extraLocals);
        if (rhs.ok && typeof rhs.value === "string" && rhs.value.length > 0) {
          alphabet = strToCodePoints(rhs.value);
          continue;
        }
      }
    }

    if (cl.e === "compare") {
      let allHandled = true;
      let left = cl.first;
      for (const [op, right] of cl.rest) {
        if (op === "in" && isItName(left)) {
          const rVal = tryEvalConst(right, ir, extraLocals);
          if (rVal.ok) {
            const items = Array.isArray(rVal.value)
              ? rVal.value
              : isSet(rVal.value) || isTuple(rVal.value)
                ? rVal.value.items
                : null;
            if (items && items.length > 0) {
              enumValues = items;
            } else {
              allHandled = false;
            }
          } else {
            allHandled = false;
          }
        } else if (isLenOfIt(left) && flipOp[op]) {
          const rVal = tryEvalConst(right, ir, extraLocals);
          if (!rVal.ok || !applyLenBound(op, rVal.value)) allHandled = false;
        } else if (isLenOfIt(right) && flipOp[op]) {
          const lVal = tryEvalConst(left, ir, extraLocals);
          if (!lVal.ok || !applyLenBound(flipOp[op], lVal.value)) allHandled = false;
        } else {
          allHandled = false;
        }
        left = right;
      }
      if (!allHandled) remaining.push(cl);
    } else {
      remaining.push(cl);
    }
  }

  if (minLength !== null && minLength < 0) minLength = 0;
  return { minLength, maxLength, enumValues, alphabet, remaining };
}

function checkPreds(val, preds, ir, extraLocals) {
  if (!preds || preds.length === 0) return true;
  const ctx = {
    ir,
    locals: { ...extraLocals, it: val },
    params: {},
    oldParams: {},
    fnCaller: null,
  };
  for (const p of preds) {
    try {
      if (!evalExpr(p, ctx)) return false;
    } catch {
      return false;
    }
  }
  return true;
}

function clampSafeInt(bi) {
  if (bi < BigInt(GENERATOR_CAPS.INT_MIN)) return GENERATOR_CAPS.INT_MIN;
  if (bi > BigInt(GENERATOR_CAPS.INT_MAX)) return GENERATOR_CAPS.INT_MAX;
  return Number(bi);
}

export function collectExampleHints(ir) {
  const hints = new Map();

  function addHint(key, val) {
    if (!hints.has(key)) hints.set(key, []);
    const arr = hints.get(key);
    if (!arr.some((x) => writEq(x, val)) && arr.length < 16) {
      arr.push(val);
    }
  }

  function recordTypedValue(val, typeExpr, seen = new Set()) {
    if (!typeExpr || val === null || val === undefined) return;
    if (typeExpr.t === "optional") {
      recordTypedValue(val, typeExpr.inner, seen);
      return;
    }
    if (typeExpr.t === "refined") {
      recordTypedValue(val, typeExpr.base, seen);
      return;
    }
    if (typeExpr.t === "tuple" && isTuple(val)) {
      for (let i = 0; i < Math.min(val.items.length, typeExpr.items.length); i++) {
        recordTypedValue(val.items[i], typeExpr.items[i], seen);
      }
      return;
    }
    if (typeExpr.t === "named") {
      const name = typeExpr.name.name;
      if (name === "int" || name === "float" || name === "str" || name === "bool") {
        addHint(name, val);
        return;
      }
      if (name === "list" && Array.isArray(val)) {
        for (const item of val) recordTypedValue(item, typeExpr.args[0], seen);
        return;
      }
      if (name === "set" && isSet(val)) {
        for (const item of val.items) recordTypedValue(item, typeExpr.args[0], seen);
        return;
      }
      if (name === "map" && isMap(val)) {
        for (const [k, v] of val.entries) {
          recordTypedValue(k, typeExpr.args[0], seen);
          recordTypedValue(v, typeExpr.args[1], seen);
        }
        return;
      }
      const td = ir.types?.[name];
      if (td && !seen.has(name)) {
        addHint(name, val);
        const nextSeen = new Set(seen);
        nextSeen.add(name);
        if (td.body.kind === "alias") {
          recordTypedValue(val, td.body.ty, nextSeen);
        } else if (td.body.kind === "record" && isRecord(val)) {
          for (const f of td.body.fields) {
            if (Object.prototype.hasOwnProperty.call(val.fields, f.name.name)) {
              recordTypedValue(val.fields[f.name.name], f.ty, nextSeen);
            }
          }
        }
      }
    }
  }

  function scanExprForCalls(expr) {
    if (!expr || typeof expr !== "object") return;
    if (expr.e === "call" && expr.func?.e === "name" && ir.fns?.[expr.func.name]) {
      const fnDecl = ir.fns[expr.func.name];
      const nonPortParams = fnDecl.params.filter((p) => !isPortType(p.ty, ir));
      let posIdx = 0;
      for (const arg of expr.args) {
        const res = tryEvalConst(arg.value, ir);
        if (!res.ok) {
          if (!arg.name) posIdx++;
          continue;
        }
        if (arg.name) {
          const p = fnDecl.params.find((param) => param.name.name === arg.name.name);
          if (p && !isPortType(p.ty, ir)) {
            recordTypedValue(res.value, p.ty);
          } else if (p && isPortType(p.ty, ir) && res.value?.$writ === "port_spec") {
            const pd = ir.ports[p.ty.name.name];
            if (pd) {
              for (const sv of pd.state) {
                const sName = sv.name.name;
                if (Object.prototype.hasOwnProperty.call(res.value.overrides, sName)) {
                  recordTypedValue(res.value.overrides[sName], sv.ty);
                }
              }
            }
          }
        } else if (posIdx < nonPortParams.length) {
          recordTypedValue(res.value, nonPortParams[posIdx].ty);
          posIdx++;
        }
      }
    }
    if (expr.first) scanExprForCalls(expr.first);
    if (expr.rest) for (const [, r] of expr.rest) scanExprForCalls(r);
    if (expr.left) scanExprForCalls(expr.left);
    if (expr.right) scanExprForCalls(expr.right);
    if (expr.obj) scanExprForCalls(expr.obj);
    if (expr.operand) scanExprForCalls(expr.operand);
  }

  for (const fnDecl of Object.values(ir.fns || {})) {
    for (const ex of fnDecl.examples || []) {
      scanExprForCalls(ex.expr);
    }
  }

  return hints;
}

// Collect all pool keys needed for a set of parameter/binder TypeExprs:
// named alias names plus anonymous "~str" / "~int" when unrefined primitives appear.
function collectPoolSpecs(typeExprs, ir) {
  const aliases = new Set();
  const anonPrims = new Set();
  const visited = new Set();

  function walk(te) {
    if (!te) return;
    switch (te.t) {
      case "optional":
        walk(te.inner);
        return;
      case "refined": {
        let base = te.base;
        while (base.t === "refined") base = base.base;
        if (base.t === "named" && ir.types?.[base.name.name]?.body.kind === "alias") {
          walk(base);
        } else if (base.t !== "named" || (base.name.name !== "str" && base.name.name !== "int")) {
          walk(base);
        }
        return;
      }
      case "tuple":
        for (const it of te.items) walk(it);
        return;
      case "named": {
        const name = te.name.name;
        if (name === "str" || name === "int") {
          anonPrims.add(name);
          return;
        }
        for (const a of te.args || []) walk(a);
        const td = ir.types?.[name];
        if (td) {
          if (td.body.kind === "alias") {
            aliases.add(name);
            if (!visited.has(name)) {
              visited.add(name);
              // Walk underlying non-primitive container structure inside aliases
              const { coreType } = unwrapType(td.body.ty, ir);
              if (coreType.t !== "named" || (coreType.name.name !== "str" && coreType.name.name !== "int")) {
                walk(td.body.ty);
              }
            }
          } else if (td.body.kind === "record" && !visited.has(name)) {
            visited.add(name);
            for (const f of td.body.fields) walk(f.ty);
          }
          return;
        }
        const ed = ir.enums?.[name];
        if (ed && !visited.has(name)) {
          visited.add(name);
          for (const v of ed.variants) {
            for (const f of v.fields || []) walk(f.ty);
          }
          return;
        }
        const pd = ir.ports?.[name];
        if (pd && !visited.has(name)) {
          visited.add(name);
          for (const sv of pd.state) {
            if (!sv.init) walk(sv.ty);
          }
          for (const m of pd.methods) {
            if (m.ret && !m.body) walk(m.ret);
          }
        }
      }
    }
  }

  for (const te of typeExprs) walk(te);
  return { aliases: Array.from(aliases), anonPrims: Array.from(anonPrims) };
}

function collectLandmarksInRange(lo, hi, hasMin, hasMax) {
  const vals = new Set();
  for (const x of INT_LANDMARKS) {
    if (x >= lo && x <= hi) vals.add(x);
  }
  if (hasMin) {
    vals.add(lo);
    if (lo + 1 <= hi) vals.add(lo + 1);
  }
  if (hasMax) {
    vals.add(hi);
    if (hi - 1 >= lo) vals.add(hi - 1);
  }
  if (vals.size === 0) {
    vals.add(lo);
    vals.add(hi);
  }
  return Array.from(vals).map(BigInt);
}

// Integer generator spanning up to ±2^53 (explicit bounds clamped to ±(2^53 - 1); unbounded sides
// span ±2^50 so sums of multiple generated values stay exact in JS float64 `number`), with
// small/medium bias for fast collisions and shrinking plus boundary landmarks.
function buildIntArb(bounds, validHints) {
  if (bounds.enumValues) {
    return fc.constantFrom(...bounds.enumValues);
  }
  if (bounds.exact !== null) {
    return fc.constant(bounds.exact);
  }

  const hasMin = bounds.min !== null;
  const hasMax = bounds.max !== null;
  let lo = hasMin ? clampSafeInt(bounds.min) : GENERATOR_CAPS.UNBOUNDED_INT_MIN;
  let hi = hasMax ? clampSafeInt(bounds.max) : GENERATOR_CAPS.UNBOUNDED_INT_MAX;
  // If an explicit refinement bound sits beyond UNBOUNDED_INT_MIN/MAX, extend the unbounded side to ±(2^53-1).
  if (hasMin && !hasMax && lo > hi) hi = GENERATOR_CAPS.INT_MAX;
  if (hasMax && !hasMin && hi < lo) lo = GENERATOR_CAPS.INT_MIN;

  if (lo > hi) {
    return fc.constant(BigInt(lo)).filter(() => false);
  }

  const landmarks = collectLandmarksInRange(lo, hi, hasMin, hasMax);

  if (hasMin && hasMax) {
    const choices = [{ weight: 5, arbitrary: fc.integer({ min: lo, max: hi }).map(BigInt) }];
    const smallHi = Math.min(hi, lo + 20);
    if (smallHi < hi) {
      choices.push({ weight: 2, arbitrary: fc.integer({ min: lo, max: smallHi }).map(BigInt) });
    }
    const medHi = Math.min(hi, lo + 2000);
    if (medHi < hi && medHi > smallHi) {
      choices.push({ weight: 2, arbitrary: fc.integer({ min: lo, max: medHi }).map(BigInt) });
    }
    choices.push({ weight: 2, arbitrary: fc.constantFrom(...landmarks) });
    if (validHints.length > 0) {
      choices.push({ weight: 2, arbitrary: fc.constantFrom(...validHints) });
    }
    return fc.oneof(...choices);
  }

  if (hasMin) {
    const cap32 = Math.min(hi, Math.max(lo, 2 ** 34));
    const choices = [
      { weight: 5, arbitrary: fc.integer({ min: lo, max: Math.min(hi, lo + 50) }).map(BigInt) },
      { weight: 3, arbitrary: fc.integer({ min: lo, max: Math.min(hi, lo + 2000) }).map(BigInt) },
      { weight: 2, arbitrary: fc.integer({ min: lo, max: cap32 }).map(BigInt) },
      { weight: 1, arbitrary: fc.integer({ min: lo, max: hi }).map(BigInt) },
      { weight: 2, arbitrary: fc.constantFrom(...landmarks) },
    ];
    if (validHints.length > 0) {
      choices.push({ weight: 2, arbitrary: fc.constantFrom(...validHints) });
    }
    return fc.oneof(...choices);
  }

  if (hasMax) {
    const floor32 = Math.max(lo, Math.min(hi, -(2 ** 34)));
    const choices = [
      { weight: 5, arbitrary: fc.integer({ min: Math.max(lo, hi - 50), max: hi }).map(BigInt) },
      { weight: 3, arbitrary: fc.integer({ min: Math.max(lo, hi - 2000), max: hi }).map(BigInt) },
      { weight: 2, arbitrary: fc.integer({ min: floor32, max: hi }).map(BigInt) },
      { weight: 1, arbitrary: fc.integer({ min: lo, max: hi }).map(BigInt) },
      { weight: 2, arbitrary: fc.constantFrom(...landmarks) },
    ];
    if (validHints.length > 0) {
      choices.push({ weight: 2, arbitrary: fc.constantFrom(...validHints) });
    }
    return fc.oneof(...choices);
  }

  // Fully unbounded int across ±2^50 (with ±2^31, ±2^32, ±2^48, ±2^50 landmarks)
  const choices = [
    { weight: 5, arbitrary: fc.integer({ min: -50, max: 50 }).map(BigInt) },
    { weight: 3, arbitrary: fc.integer({ min: -2000, max: 2000 }).map(BigInt) },
    { weight: 2, arbitrary: fc.integer({ min: -(2 ** 34), max: 2 ** 34 }).map(BigInt) },
    { weight: 1, arbitrary: fc.integer({ min: lo, max: hi }).map(BigInt) },
    { weight: 2, arbitrary: fc.constantFrom(...landmarks) },
  ];
  if (validHints.length > 0) {
    choices.push({ weight: 2, arbitrary: fc.constantFrom(...validHints) });
  }
  return fc.oneof(...choices);
}

function buildFloatArb(bounds, validHints) {
  if (bounds.enumValues) {
    return fc.constantFrom(...bounds.enumValues);
  }
  if (bounds.exact !== null) {
    return fc.constant(bounds.exact);
  }
  const min = bounds.min !== null ? bounds.min : -1e9;
  const max = bounds.max !== null ? bounds.max : 1e9;
  if (min > max) {
    return fc.constant(min).filter(() => false);
  }
  const smallMin = Math.max(min, -1000);
  const smallMax = Math.min(max, 1000);
  const choices = [{ weight: 3, arbitrary: fc.double({ min, max, noNaN: true, noDefaultInfinity: true }) }];
  if (smallMin <= smallMax) {
    choices.push({ weight: 5, arbitrary: fc.double({ min: smallMin, max: smallMax, noNaN: true, noDefaultInfinity: true }) });
  }
  if (validHints.length > 0) {
    choices.push({ weight: 2, arbitrary: fc.constantFrom(...validHints) });
  }
  return fc.oneof(...choices);
}

function buildLongWordStringArb(minLen, maxLen) {
  const word = fc.string({ unit: fc.constantFrom(...PLAIN_WORD_CHARS), minLength: 3, maxLength: 10 });
  return fc
    .array(word, { minLength: 6, maxLength: 24 })
    .map((ws) => ws.join(" "))
    .map((s) => (s.length > maxLen ? s.slice(0, maxLen) : s))
    .filter((s) => s.length >= minLen);
}

function buildStrArb(bounds, validHints, isConstrainedAlias, depth = 0) {
  if (bounds.enumValues) {
    return fc.constantFrom(...bounds.enumValues);
  }
  const hasMaxLen = bounds.maxLength !== null;
  const minLength = bounds.minLength !== null ? bounds.minLength : 0;
  const smallMax = hasMaxLen
    ? Math.min(bounds.maxLength, Math.max(minLength, GENERATOR_CAPS.LONG_STR_MAX))
    : Math.max(minLength, GENERATOR_CAPS.SMALL_STR_MAX);
  const longMax = hasMaxLen
    ? Math.min(bounds.maxLength, GENERATOR_CAPS.LONG_STR_MAX)
    : GENERATOR_CAPS.LONG_STR_MAX;

  if (minLength > longMax) {
    return fc.constant("").filter(() => false);
  }

  if (bounds.alphabet) {
    const choices = [
      {
        weight: 8,
        arbitrary: fc.string({
          unit: fc.constantFrom(...bounds.alphabet),
          minLength,
          maxLength: Math.min(smallMax, longMax),
        }),
      },
    ];
    if (!hasMaxLen && depth === 0 && longMax >= GENERATOR_CAPS.LONG_STR_MIN) {
      choices.push({
        weight: 1,
        arbitrary: fc.string({
          unit: fc.constantFrom(...bounds.alphabet),
          minLength: Math.max(minLength, GENERATOR_CAPS.LONG_STR_MIN),
          maxLength: longMax,
        }),
      });
    }
    if (validHints.length > 0) {
      choices.push({ weight: 2, arbitrary: fc.constantFrom(...validHints) });
    }
    return fc.oneof(...choices);
  }

  if (isConstrainedAlias) {
    const shortId = fc.string({
      unit: fc.constantFrom(...SHORT_ID_CHARS),
      minLength,
      maxLength: Math.min(smallMax, Math.max(minLength, 4)),
    });
    const fullAscii = fc.string({
      unit: fc.constantFrom(...ASCII_WORD_CHARS),
      minLength,
      maxLength: smallMax,
    });
    const choices = [
      { weight: 7, arbitrary: shortId },
      { weight: 2, arbitrary: fullAscii },
    ];
    if (validHints.length > 0) {
      choices.push({ weight: 2, arbitrary: fc.constantFrom(...validHints) });
    }
    return fc.oneof(...choices);
  }

  const asciiWords = fc.string({
    unit: fc.constantFrom(...ASCII_WORD_CHARS),
    minLength,
    maxLength: smallMax,
  });
  const unicodeSample = fc.string({
    unit: fc.constantFrom(...UNICODE_SAMPLE_CHARS),
    minLength,
    maxLength: Math.min(smallMax, Math.max(minLength, 12)),
  });
  const general = fc.string({ minLength, maxLength: smallMax });
  const choices = [
    { weight: 4, arbitrary: asciiWords },
    { weight: 3, arbitrary: unicodeSample },
    { weight: 2, arbitrary: general },
  ];
  // Spend a small share (~15% at top level) on long strings (36..128 chars) so length-cap bugs are reached.
  if (!hasMaxLen && depth === 0 && longMax >= GENERATOR_CAPS.LONG_STR_MIN) {
    const longLo = Math.max(minLength, GENERATOR_CAPS.LONG_STR_MIN);
    choices.push({ weight: 1, arbitrary: buildLongWordStringArb(longLo, longMax) });
    choices.push({
      weight: 1,
      arbitrary: fc.string({ unit: fc.constantFrom(...ASCII_WORD_CHARS), minLength: longLo, maxLength: longMax }),
    });
  }
  if (validHints.length > 0) {
    choices.push({ weight: 2, arbitrary: fc.constantFrom(...validHints) });
  }
  return fc.oneof(...choices);
}

function poolKeyForType(typeExpr, ir) {
  let unwrapped = typeExpr;
  const outerPreds = [];
  while (unwrapped.t === "refined") {
    outerPreds.push(unwrapped.pred);
    unwrapped = unwrapped.base;
  }
  outerPreds.reverse();
  if (unwrapped.t === "named") {
    const name = unwrapped.name.name;
    if (ir?.types?.[name]?.body.kind === "alias") {
      return { key: name, isAnon: false, outerPreds };
    }
    if (outerPreds.length === 0 && (name === "str" || name === "int")) {
      return { key: `~${name}`, isAnon: true, outerPreds };
    }
  }
  return null;
}

export function buildTypeArb(typeExpr, ir, { pools = null, hints = new Map(), extraLocals = {}, depth = 0 } = {}) {
  const pInfo = poolKeyForType(typeExpr, ir);
  if (pInfo && pools && pools[pInfo.key] && pools[pInfo.key].length > 0) {
    const validPoolItems = pools[pInfo.key].filter((v) => checkPreds(v, pInfo.outerPreds, ir, extraLocals));
    const aliasName = pInfo.isAnon ? null : pInfo.key;
    const freshArb = buildUnpooledTypeArb(typeExpr, ir, { pools, hints, extraLocals, depth, aliasName });
    if (validPoolItems.length > 0) {
      if (pInfo.isAnon) {
        // Plain unrefined str/int: 50% from anonymous pool, 50% fresh (matches Python _anon_pooled).
        return fc.oneof(
          { weight: 1, arbitrary: fc.constantFrom(...validPoolItems) },
          { weight: 1, arbitrary: freshArb }
        );
      }
      // Named alias: 90% from per-case pool, 10% fresh (matches Python _pooled so keys/Millis/Account collide).
      return fc.oneof(
        { weight: 9, arbitrary: fc.constantFrom(...validPoolItems) },
        { weight: 1, arbitrary: freshArb }
      );
    }
    return freshArb;
  }

  const aliasName = pInfo && !pInfo.isAnon ? pInfo.key : null;
  return buildUnpooledTypeArb(typeExpr, ir, { pools, hints, extraLocals, depth, aliasName });
}

function buildCollectionSizeArb(elemOrEntryArb, { minLength, maxLength, hasExplicitMax, depth, build }) {
  const smallMax = hasExplicitMax
    ? Math.min(maxLength, Math.max(minLength, GENERATOR_CAPS.LARGE_COLLECTION_MAX))
    : depth > 0
      ? Math.max(minLength, 4)
      : Math.max(minLength, GENERATOR_CAPS.SMALL_COLLECTION_MAX);

  const smallArb = fc.array(elemOrEntryArb, { minLength, maxLength: smallMax }).map(build);

  if (!hasExplicitMax && depth === 0 && GENERATOR_CAPS.LARGE_COLLECTION_MAX >= GENERATOR_CAPS.LARGE_COLLECTION_MIN) {
    const largeLo = Math.max(minLength, GENERATOR_CAPS.LARGE_COLLECTION_MIN);
    const largeHi = Math.max(largeLo, GENERATOR_CAPS.LARGE_COLLECTION_MAX);
    const largeArb = fc.array(elemOrEntryArb, { minLength: largeLo, maxLength: largeHi }).map(build);
    return fc.oneof({ weight: 9, arbitrary: smallArb }, { weight: 1, arbitrary: largeArb });
  }
  return smallArb;
}

function buildUnpooledTypeArb(typeExpr, ir, { pools, hints, extraLocals, depth, aliasName }) {
  const { coreType, preds } = unwrapType(typeExpr, ir);
  const clauses = [];
  for (const p of preds) {
    splitAndClauses(p, ir, extraLocals, clauses);
  }

  let baseArb;
  const rawHints = [];
  if (aliasName && hints.has(aliasName)) rawHints.push(...hints.get(aliasName));
  if (coreType.t === "named" && hints.has(coreType.name.name)) rawHints.push(...hints.get(coreType.name.name));
  const validHints = rawHints.filter((v) => checkPreds(v, preds, ir, extraLocals));

  switch (coreType.t) {
    case "optional": {
      const innerArb = buildTypeArb(coreType.inner, ir, { pools, hints, extraLocals, depth: depth + 1 });
      baseArb = fc.oneof({ weight: 1, arbitrary: fc.constant(null) }, { weight: 4, arbitrary: innerArb });
      break;
    }
    case "tuple": {
      const itemArbs = coreType.items.map((it) =>
        buildTypeArb(it, ir, { pools, hints, extraLocals, depth: depth + 1 })
      );
      baseArb = fc.tuple(...itemArbs).map((items) => makeTuple(items));
      break;
    }
    case "named": {
      const name = coreType.name.name;
      switch (name) {
        case "int": {
          const bounds = extractNumericBounds(clauses, true, ir, extraLocals);
          baseArb = buildIntArb(bounds, validHints);
          break;
        }
        case "float": {
          const bounds = extractNumericBounds(clauses, false, ir, extraLocals);
          baseArb = buildFloatArb(bounds, validHints);
          break;
        }
        case "str": {
          const bounds = extractLengthAndStringBounds(clauses, ir, extraLocals);
          baseArb = buildStrArb(bounds, validHints, Boolean(aliasName && bounds.maxLength !== null), depth);
          break;
        }
        case "bool":
          baseArb = fc.boolean();
          break;
        case "none":
          baseArb = fc.constant(null);
          break;
        case "list": {
          const bounds = extractLengthAndStringBounds(clauses, ir, extraLocals);
          const minLength = bounds.minLength !== null ? bounds.minLength : 0;
          const hasExplicitMax = bounds.maxLength !== null;
          const elemArb = buildTypeArb(coreType.args[0], ir, { pools, hints, extraLocals, depth: depth + 1 });
          baseArb = buildCollectionSizeArb(elemArb, {
            minLength,
            maxLength: bounds.maxLength,
            hasExplicitMax,
            depth,
            build: (arr) => arr,
          });
          break;
        }
        case "set": {
          const bounds = extractLengthAndStringBounds(clauses, ir, extraLocals);
          const minLength = bounds.minLength !== null ? bounds.minLength : 0;
          const hasExplicitMax = bounds.maxLength !== null;
          const elemType = coreType.args[0];
          const elemArb = buildTypeArb(elemType, ir, { pools, hints, extraLocals, depth: depth + 1 });
          const plainArb = buildCollectionSizeArb(elemArb, {
            minLength,
            maxLength: bounds.maxLength,
            hasExplicitMax,
            depth,
            build: (items) => makeSet(items),
          });
          const pInfo = poolKeyForType(elemType, ir);
          const poolItems = pInfo && pools?.[pInfo.key]?.filter((v) => checkPreds(v, pInfo.outerPreds, ir, extraLocals));
          if (poolItems && poolItems.length > 0 && minLength <= poolItems.length && (!hasExplicitMax || bounds.maxLength >= minLength)) {
            const maxCap = hasExplicitMax ? bounds.maxLength : poolItems.length;
            const pooledSetArb = fc
              .tuple(...poolItems.map(() => fc.integer({ min: 0, max: 9 })))
              .map((rolls) => {
                const chosen = [];
                for (let i = 0; i < poolItems.length; i++) {
                  if (rolls[i] < 9 && chosen.length < maxCap) chosen.push(poolItems[i]);
                }
                if (chosen.length < minLength) {
                  for (const it of poolItems) {
                    if (chosen.length >= minLength) break;
                    if (!chosen.some((x) => writEq(x, it))) chosen.push(it);
                  }
                }
                return makeSet(chosen);
              });
            baseArb = fc.oneof({ weight: 3, arbitrary: pooledSetArb }, { weight: 1, arbitrary: plainArb });
          } else {
            baseArb = plainArb;
          }
          break;
        }
        case "map": {
          const bounds = extractLengthAndStringBounds(clauses, ir, extraLocals);
          const minLength = bounds.minLength !== null ? bounds.minLength : 0;
          const hasExplicitMax = bounds.maxLength !== null;
          const keyType = coreType.args[0];
          const valType = coreType.args[1];
          const keyArb = buildTypeArb(keyType, ir, { pools, hints, extraLocals, depth: depth + 1 });
          const valArb = buildTypeArb(valType, ir, { pools, hints, extraLocals, depth: depth + 1 });
          const plainArb = buildCollectionSizeArb(fc.tuple(keyArb, valArb), {
            minLength,
            maxLength: bounds.maxLength,
            hasExplicitMax,
            depth,
            build: (entries) => makeMap(entries),
          });
          const pInfo = poolKeyForType(keyType, ir);
          const poolKeys = pInfo && pools?.[pInfo.key]?.filter((v) => checkPreds(v, pInfo.outerPreds, ir, extraLocals));
          if (poolKeys && poolKeys.length > 0 && minLength <= poolKeys.length && (!hasExplicitMax || bounds.maxLength >= minLength)) {
            const maxCap = hasExplicitMax ? bounds.maxLength : poolKeys.length;
            const pooledMapArb = fc
              .tuple(...poolKeys.map((k) => fc.tuple(fc.integer({ min: 0, max: 9 }), valArb).map(([r, v]) => [r, k, v])))
              .map((rows) => {
                const entries = [];
                for (const [roll, k, v] of rows) {
                  if (roll < 9 && entries.length < maxCap) entries.push([k, v]);
                }
                if (entries.length < minLength) {
                  for (const [, k, v] of rows) {
                    if (entries.length >= minLength) break;
                    if (!entries.some(([ek]) => writEq(ek, k))) entries.push([k, v]);
                  }
                }
                return makeMap(entries);
              });
            baseArb = fc.oneof({ weight: 3, arbitrary: pooledMapArb }, { weight: 1, arbitrary: plainArb });
          } else {
            baseArb = plainArb;
          }
          break;
        }
        default: {
          const td = ir?.types?.[name];
          if (td && td.body.kind === "record") {
            const fieldArbs = {};
            for (const f of td.body.fields) {
              fieldArbs[f.name.name] = buildTypeArb(f.ty, ir, { pools, hints, extraLocals, depth: depth + 1 });
            }
            baseArb = fc.record(fieldArbs).map((fields) => makeRecord(name, fields));
            if (td.body.invariant) {
              const inv = td.body.invariant;
              baseArb = baseArb.filter((rec) => checkPreds(rec, [inv], ir, extraLocals));
            }
            break;
          }
          const ed = ir?.enums?.[name];
          if (ed && ed.variants.length > 0) {
            const variantArbs = ed.variants.map((v) => {
              if (!v.fields || v.fields.length === 0) {
                return fc.constant(makeVariant(name, v.name.name, null));
              }
              const fieldArbs = {};
              for (const f of v.fields) {
                fieldArbs[f.name.name] = buildTypeArb(f.ty, ir, { pools, hints, extraLocals, depth: depth + 1 });
              }
              return fc.record(fieldArbs).map((fields) => makeVariant(name, v.name.name, fields));
            });
            baseArb = fc.oneof(...variantArbs);
            break;
          }
          baseArb = fc.constant(null);
        }
      }
      break;
    }
    default:
      baseArb = fc.constant(null);
  }

  if (preds.length > 0) {
    return baseArb.filter((val) => checkPreds(val, preds, ir, extraLocals));
  }
  return baseArb;
}

function buildSourceScheduleArb(retType, ir, pools, hints, len = GENERATOR_CAPS.SOURCE_SCHEDULE_LEN) {
  const { preds } = unwrapType(retType, ir);
  const usesPrev = preds.some((p) => exprMentionsName(p, "prev"));
  if (!usesPrev) {
    const elemArb = buildTypeArb(retType, ir, { pools, hints });
    return fc.array(elemArb, { minLength: len, maxLength: len });
  }
  let seqArb = fc.constant([]);
  for (let i = 0; i < len; i++) {
    seqArb = seqArb.chain((acc) => {
      const prev = acc.length === 0 ? null : acc[acc.length - 1];
      const nextArb = buildTypeArb(retType, ir, { pools, hints, extraLocals: { prev } });
      return nextArb.map((v) => [...acc, v]);
    });
  }
  return seqArb;
}

function buildPortConfigArb(portDecl, ir, pools, hints) {
  const defaultState = computeDefaultPortState(portDecl, ir);
  const defaultSourceZeros = computeDefaultSourceZeros(portDecl, ir);

  const stateArbs = {};
  for (const sv of portDecl.state) {
    const sName = sv.name.name;
    if (sv.init) {
      stateArbs[sName] = fc.constant(defaultState[sName]);
    } else {
      stateArbs[sName] = buildTypeArb(sv.ty, ir, { pools, hints });
    }
  }

  const scheduleArbs = {};
  for (const m of portDecl.methods) {
    if (m.ret && !m.body) {
      scheduleArbs[m.name.name] = buildSourceScheduleArb(m.ret, ir, pools, hints);
    }
  }

  return fc
    .record({
      initialState: fc.record(stateArbs),
      sourceSchedules: fc.record(scheduleArbs),
    })
    .map(({ initialState, sourceSchedules }) => ({
      initialState,
      defaultState,
      sourceSchedules,
      defaultSourceZeros,
      sourceMode: "generated",
    }));
}

function buildPoolsArb(poolSpecs, ir, hints) {
  const { aliases, anonPrims } = poolSpecs;
  if (aliases.length === 0 && anonPrims.length === 0) return fc.constant({});

  const poolRec = {};
  const dedup = (arr) => {
    const out = [];
    for (const item of arr) {
      if (!out.some((x) => writEq(x, item))) out.push(item);
    }
    return out;
  };

  for (const name of aliases) {
    const te = { t: "named", name: { name, span: {} }, args: [], span: {} };
    const elemArb = buildUnpooledTypeArb(te, ir, {
      pools: null,
      hints,
      extraLocals: {},
      depth: 1,
      aliasName: name,
    });
    // Prefer 2..4 values (75%) so "same" and "different" both occur, with 1..4 (25%) for singletons.
    poolRec[name] = fc.oneof(
      { weight: 3, arbitrary: fc.array(elemArb, { minLength: 2, maxLength: 4 }).map(dedup) },
      { weight: 1, arbitrary: fc.array(elemArb, { minLength: 1, maxLength: 4 }).map(dedup) }
    );
  }

  for (const primName of anonPrims) {
    const te = { t: "named", name: { name: primName, span: {} }, args: [], span: {} };
    const elemArb = buildUnpooledTypeArb(te, ir, {
      pools: null,
      hints,
      extraLocals: {},
      depth: 1,
      aliasName: null,
    });
    poolRec[`~${primName}`] = fc.array(elemArb, { minLength: 1, maxLength: 4 }).map(dedup);
  }

  return fc.record(poolRec);
}

// Identify `raises ... when` clauses that depend only on value parameters (no ports, no fn calls).
function getPreCallWhens(fnDecl, ir) {
  const blocked = new Set(["result", "error"]);
  for (const p of fnDecl.params) {
    if (isPortType(p.ty, ir)) blocked.add(p.name.name);
  }
  for (const fnName of Object.keys(ir.fns || {})) {
    blocked.add(fnName);
  }
  return (fnDecl.raises || []).filter((rc) => {
    if (!rc.when) return false;
    const names = collectNames(rc.when);
    for (const n of names) {
      if (blocked.has(n)) return false;
    }
    return true;
  });
}

function nonEmptyArgScore(nonPortArgs) {
  let score = 0;
  for (const v of nonPortArgs) {
    if (Array.isArray(v)) {
      if (v.length > 0) score++;
    } else if (isMap(v)) {
      if (v.entries.length > 0) score++;
    } else if (isSet(v)) {
      if (v.items.length > 0) score++;
    } else if (typeof v === "string") {
      if (v.length > 0) score++;
    } else {
      score++;
    }
  }
  return score;
}

// Stratifies generated cases across argument-only `raises ... when` regions (matching Python
// `session.py:draw_inputs`): free draw, no condition holds (exercises `ensures` & `returned`),
// and each individual `when` condition, preferring non-empty collections while preserving full
// shrinking of the chosen case via `innerArb.shrink`.
class StratifiedCaseArbitrary extends fc.Arbitrary {
  constructor(innerArb, fnDecl, whens, ir) {
    super();
    this.innerArb = innerArb;
    this.fnDecl = fnDecl;
    this.whens = whens;
    this.ir = ir;
    this.valueParams = fnDecl.params.filter((p) => !isPortType(p.ty, ir));
  }

  _evalPre(nonPortArgs) {
    const params = {};
    for (let i = 0; i < this.valueParams.length; i++) {
      params[this.valueParams[i].name.name] = nonPortArgs[i];
    }
    const ctx = { ir: this.ir, locals: {}, params, oldParams: params, fnCaller: null };
    for (const req of this.fnDecl.requires || []) {
      try {
        if (!evalExpr(req, ctx)) return { reqOk: false, held: [] };
      } catch {
        return { reqOk: false, held: [] };
      }
    }
    const held = [];
    for (let i = 0; i < this.whens.length; i++) {
      try {
        if (evalExpr(this.whens[i].when, ctx)) held.push(i);
      } catch {
        held.push(i);
      }
    }
    return { reqOk: true, held };
  }

  generate(mrng, biasFactor) {
    const target = mrng.nextInt(0, this.whens.length + 1);
    if (target === 0) {
      return this.innerArb.generate(mrng, biasFactor);
    }

    let best = null;
    let bestScore = -1;
    const totalArgs = this.valueParams.length;

    for (let attempt = 0; attempt < GENERATOR_CAPS.HAPPY_TRIES; attempt++) {
      const candidate = this.innerArb.generate(mrng, biasFactor);
      if (best === null) best = candidate;
      const { reqOk, held } = this._evalPre(candidate.value.nonPortArgs);
      if (!reqOk) continue;

      if (target === 1) {
        if (held.length > 0) continue;
      } else {
        const wantedIdx = target - 2;
        if (!held.includes(wantedIdx)) continue;
      }

      const score = nonEmptyArgScore(candidate.value.nonPortArgs);
      if (score > bestScore) {
        best = candidate;
        bestScore = score;
      }
      if (score === totalArgs) {
        return best;
      }
    }
    return best;
  }

  canShrinkWithoutContext(value) {
    return this.innerArb.canShrinkWithoutContext(value);
  }

  shrink(value, context) {
    return this.innerArb.shrink(value, context);
  }
}

export function buildFnCaseArb(fnDecl, ir, hints) {
  const paramTypes = fnDecl.params.map((p) => p.ty);
  const poolSpecs = collectPoolSpecs(paramTypes, ir);
  const poolsArb = buildPoolsArb(poolSpecs, ir, hints);

  const rawArb = poolsArb.chain((pools) => {
    const nonPortArbs = [];
    const portConfigArbs = {};

    for (const p of fnDecl.params) {
      const pName = p.name.name;
      if (isPortType(p.ty, ir)) {
        const portDecl = ir.ports[p.ty.name.name];
        portConfigArbs[pName] = buildPortConfigArb(portDecl, ir, pools, hints);
      } else {
        nonPortArbs.push(buildTypeArb(p.ty, ir, { pools, hints }));
      }
    }

    return fc.record({
      nonPortArgs: nonPortArbs.length > 0 ? fc.tuple(...nonPortArbs) : fc.constant([]),
      portConfigs: fc.record(portConfigArbs),
    });
  });

  const whens = getPreCallWhens(fnDecl, ir);
  if (whens.length > 0) {
    return new StratifiedCaseArbitrary(rawArb, fnDecl, whens, ir);
  }
  return rawArb;
}

export function buildLawCaseArb(lawDecl, ir, hints) {
  const binderTypes = lawDecl.binders.map((b) => b.ty);
  const poolSpecs = collectPoolSpecs(binderTypes, ir);
  const poolsArb = buildPoolsArb(poolSpecs, ir, hints);

  return poolsArb.chain((pools) => {
    const binderArbs = {};
    for (const b of lawDecl.binders) {
      binderArbs[b.name.name] = buildTypeArb(b.ty, ir, { pools, hints });
    }
    return fc.record(binderArbs);
  });
}
