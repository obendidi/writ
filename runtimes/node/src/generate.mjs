// fast-check arbitrary generation from Writ types, with smart refinement bounds,
// per-case pooling of named alias types, example hints, model states, and source schedules.

import fc from "fast-check";
import { evalExpr } from "./eval.mjs";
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

const MAX_COLLECTION_SIZE = 5;
const SOURCE_SCHEDULE_LEN = 8;

const ASCII_WORD_CHARS = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789 -_!?:.,/".split("");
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
  if (!expr || typeof expr !== "object") return false;
  switch (expr.e) {
    case "name":
      return expr.name === targetName;
    case "f_str":
      return expr.parts.some((p) => p.p === "expr" && exprMentionsName(p.expr, targetName));
    case "list":
    case "set":
    case "tuple":
      return expr.items.some((x) => exprMentionsName(x, targetName));
    case "map":
      return expr.entries.some((en) => exprMentionsName(en.key, targetName) || exprMentionsName(en.value, targetName));
    case "call":
      return exprMentionsName(expr.func, targetName) || expr.args.some((a) => exprMentionsName(a.value, targetName));
    case "attr":
      return exprMentionsName(expr.obj, targetName);
    case "index":
      return exprMentionsName(expr.obj, targetName) || exprMentionsName(expr.index, targetName);
    case "slice":
      return (
        exprMentionsName(expr.obj, targetName) ||
        exprMentionsName(expr.lo, targetName) ||
        exprMentionsName(expr.hi, targetName)
      );
    case "unary":
      return exprMentionsName(expr.operand, targetName);
    case "binary":
      return exprMentionsName(expr.left, targetName) || exprMentionsName(expr.right, targetName);
    case "compare":
      return exprMentionsName(expr.first, targetName) || expr.rest.some(([, r]) => exprMentionsName(r, targetName));
    case "if_else":
      return (
        exprMentionsName(expr.cond, targetName) ||
        exprMentionsName(expr.then, targetName) ||
        exprMentionsName(expr.otherwise, targetName)
      );
    case "comp":
      return (
        exprMentionsName(expr.elt, targetName) ||
        exprMentionsName(expr.value, targetName) ||
        expr.clauses.some(
          (c) => exprMentionsName(c.iter, targetName) || c.conds.some((cd) => exprMentionsName(cd, targetName))
        )
      );
    case "is":
      return exprMentionsName(expr.operand, targetName);
    default:
      return false;
  }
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

// Flatten stacked refined + alias layers into { coreType, preds }.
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
  preds.reverse(); // innermost first
  return { coreType: cur, preds };
}

function splitAndClauses(expr, ir, extraLocals, out = []) {
  if (!expr) return out;
  if (expr.e === "binary" && expr.op === "and") {
    splitAndClauses(expr.left, ir, extraLocals, out);
    splitAndClauses(expr.right, ir, extraLocals, out);
    return out;
  }
  // Simplify `a or b` when one side is constant (e.g. `prev == none or it >= prev`).
  if (expr.e === "binary" && expr.op === "or") {
    const lConst = tryEvalConst(expr.left, ir, extraLocals);
    if (lConst.ok) {
      if (lConst.value) return out; // tautology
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
    // Check `all(c in <constStr> for c in it)`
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
  if (bi < BigInt(Number.MIN_SAFE_INTEGER)) return Number.MIN_SAFE_INTEGER;
  if (bi > BigInt(Number.MAX_SAFE_INTEGER)) return Number.MAX_SAFE_INTEGER;
  return Number(bi);
}

// Extract constant hint values from examples across the IR, bucketed by type name.
export function collectExampleHints(ir) {
  const hints = new Map(); // key -> Array<WritValue>

  function addHint(key, val) {
    if (!hints.has(key)) hints.set(key, []);
    const arr = hints.get(key);
    if (!arr.some((x) => writEq(x, val))) {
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
    // Recurse into sub-expressions (e.g. `allow(...)[0] == true`)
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

// Find all named alias types referenced by a list of TypeExprs (including port states & sources).
function collectReferencedAliases(typeExprs, ir) {
  const aliases = new Set();
  const visited = new Set();

  function walk(te) {
    if (!te) return;
    switch (te.t) {
      case "optional":
        walk(te.inner);
        return;
      case "refined":
        walk(te.base);
        return;
      case "tuple":
        for (const it of te.items) walk(it);
        return;
      case "named": {
        const name = te.name.name;
        for (const a of te.args || []) walk(a);
        const td = ir.types?.[name];
        if (td) {
          if (td.body.kind === "alias") {
            aliases.add(name);
            if (!visited.has(name)) {
              visited.add(name);
              walk(td.body.ty);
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
  return Array.from(aliases);
}

function buildIntArb(bounds, validHints) {
  if (bounds.enumValues) {
    return fc.constantFrom(...bounds.enumValues);
  }
  if (bounds.exact !== null) {
    return fc.constant(bounds.exact);
  }

  const hasMin = bounds.min !== null;
  const hasMax = bounds.max !== null;
  const lo = hasMin ? clampSafeInt(bounds.min) : null;
  const hi = hasMax ? clampSafeInt(bounds.max) : null;

  if (hasMin && hasMax) {
    if (lo > hi) {
      // Unsatisfiable range; will be filtered out.
      return fc.constant(BigInt(lo)).filter(() => false);
    }
    const choices = [{ weight: 6, arbitrary: fc.integer({ min: lo, max: hi }).map(BigInt) }];
    const smallHi = Math.min(hi, lo + 20);
    if (smallHi < hi) {
      choices.push({ weight: 2, arbitrary: fc.integer({ min: lo, max: smallHi }).map(BigInt) });
    }
    const medHi = Math.min(hi, lo + 2000);
    if (medHi < hi && medHi > smallHi) {
      choices.push({ weight: 2, arbitrary: fc.integer({ min: lo, max: medHi }).map(BigInt) });
    }
    const boundaries = new Set([lo, hi]);
    if (lo + 1 <= hi) boundaries.add(lo + 1);
    if (hi - 1 >= lo) boundaries.add(hi - 1);
    if (lo <= 0 && hi >= 0) boundaries.add(0);
    choices.push({ weight: 2, arbitrary: fc.constantFrom(...Array.from(boundaries).map(BigInt)) });
    if (validHints.length > 0) {
      choices.push({ weight: 2, arbitrary: fc.constantFrom(...validHints) });
    }
    return fc.oneof(...choices);
  }

  if (hasMin) {
    const choices = [
      { weight: 5, arbitrary: fc.integer({ min: lo, max: Math.min(Number.MAX_SAFE_INTEGER, lo + 50) }).map(BigInt) },
      { weight: 3, arbitrary: fc.integer({ min: lo, max: Math.min(Number.MAX_SAFE_INTEGER, lo + 2000) }).map(BigInt) },
      { weight: 1, arbitrary: fc.integer({ min: lo, max: Math.min(Number.MAX_SAFE_INTEGER, lo + 100_000) }).map(BigInt) },
    ];
    if (validHints.length > 0) {
      choices.push({ weight: 2, arbitrary: fc.constantFrom(...validHints) });
    }
    return fc.oneof(...choices);
  }

  if (hasMax) {
    const choices = [
      { weight: 5, arbitrary: fc.integer({ min: Math.max(Number.MIN_SAFE_INTEGER, hi - 50), max: hi }).map(BigInt) },
      { weight: 3, arbitrary: fc.integer({ min: Math.max(Number.MIN_SAFE_INTEGER, hi - 2000), max: hi }).map(BigInt) },
      { weight: 1, arbitrary: fc.integer({ min: Math.max(Number.MIN_SAFE_INTEGER, hi - 100_000), max: hi }).map(BigInt) },
    ];
    if (validHints.length > 0) {
      choices.push({ weight: 2, arbitrary: fc.constantFrom(...validHints) });
    }
    return fc.oneof(...choices);
  }

  const choices = [
    { weight: 5, arbitrary: fc.integer({ min: -50, max: 50 }).map(BigInt) },
    { weight: 3, arbitrary: fc.integer({ min: -2000, max: 2000 }).map(BigInt) },
    { weight: 1, arbitrary: fc.integer({ min: -100_000, max: 100_000 }).map(BigInt) },
    { weight: 1, arbitrary: fc.constantFrom(0n, 1n, -1n) },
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
  const min = bounds.min !== null ? bounds.min : -1000;
  const max = bounds.max !== null ? bounds.max : 1000;
  if (min > max) {
    return fc.constant(min).filter(() => false);
  }
  const base = fc.double({ min, max, noNaN: true, noDefaultInfinity: true });
  if (validHints.length > 0) {
    return fc.oneof({ weight: 8, arbitrary: base }, { weight: 2, arbitrary: fc.constantFrom(...validHints) });
  }
  return base;
}

function buildStrArb(bounds, validHints, isConstrainedAlias) {
  if (bounds.enumValues) {
    return fc.constantFrom(...bounds.enumValues);
  }
  const minLength = bounds.minLength !== null ? bounds.minLength : 0;
  const maxLength = bounds.maxLength !== null ? Math.min(bounds.maxLength, 24) : 16;
  if (minLength > maxLength) {
    return fc.constant("").filter(() => false);
  }

  if (bounds.alphabet) {
    const base = fc.string({
      unit: fc.constantFrom(...bounds.alphabet),
      minLength,
      maxLength,
    });
    if (validHints.length > 0) {
      return fc.oneof({ weight: 8, arbitrary: base }, { weight: 2, arbitrary: fc.constantFrom(...validHints) });
    }
    return base;
  }

  if (isConstrainedAlias) {
    const shortId = fc.string({
      unit: fc.constantFrom(...SHORT_ID_CHARS),
      minLength,
      maxLength: Math.min(maxLength, Math.max(minLength, 4)),
    });
    const fullAscii = fc.string({
      unit: fc.constantFrom(...ASCII_WORD_CHARS),
      minLength,
      maxLength,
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
    maxLength,
  });
  const unicodeSample = fc.string({
    unit: fc.constantFrom(...UNICODE_SAMPLE_CHARS),
    minLength,
    maxLength: Math.min(maxLength, Math.max(minLength, 12)),
  });
  const general = fc.string({ minLength, maxLength });
  const choices = [
    { weight: 4, arbitrary: asciiWords },
    { weight: 3, arbitrary: unicodeSample },
    { weight: 2, arbitrary: general },
  ];
  if (validHints.length > 0) {
    choices.push({ weight: 2, arbitrary: fc.constantFrom(...validHints) });
  }
  return fc.oneof(...choices);
}

export function buildTypeArb(
  typeExpr,
  ir,
  { pools = null, strictPool = false, hints = new Map(), extraLocals = {}, depth = 0 } = {}
) {
  // Check if this site references a pooled named alias (possibly wrapped in outer refinements).
  const outerPreds = [];
  let unwrappedOuter = typeExpr;
  while (unwrappedOuter.t === "refined") {
    outerPreds.push(unwrappedOuter.pred);
    unwrappedOuter = unwrappedOuter.base;
  }
  outerPreds.reverse();

  const aliasName =
    unwrappedOuter.t === "named" && ir?.types?.[unwrappedOuter.name.name]?.body.kind === "alias"
      ? unwrappedOuter.name.name
      : null;

  if (aliasName && pools && pools[aliasName] && pools[aliasName].length > 0) {
    const validPoolItems = pools[aliasName].filter((v) => checkPreds(v, outerPreds, ir, extraLocals));
    const freshArb = buildUnpooledTypeArb(typeExpr, ir, { pools, strictPool, hints, extraLocals, depth, aliasName });
    if (validPoolItems.length > 0) {
      const isNumericPool = typeof validPoolItems[0] === "bigint" || typeof validPoolItems[0] === "number";
      if (strictPool && !isNumericPool) {
        return fc.constantFrom(...validPoolItems);
      }
      if (isNumericPool) {
        return fc.oneof(
          { weight: 1, arbitrary: fc.constantFrom(...validPoolItems) },
          { weight: 3, arbitrary: freshArb }
        );
      }
      return fc.oneof(
        { weight: 4, arbitrary: fc.constantFrom(...validPoolItems) },
        { weight: 1, arbitrary: freshArb }
      );
    }
    return freshArb;
  }

  return buildUnpooledTypeArb(typeExpr, ir, { pools, strictPool, hints, extraLocals, depth, aliasName });
}

function buildUnpooledTypeArb(typeExpr, ir, { pools, strictPool, hints, extraLocals, depth, aliasName }) {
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
      const innerArb = buildTypeArb(coreType.inner, ir, { pools, strictPool, hints, extraLocals, depth: depth + 1 });
      baseArb = fc.oneof({ weight: 1, arbitrary: fc.constant(null) }, { weight: 4, arbitrary: innerArb });
      break;
    }
    case "tuple": {
      const itemArbs = coreType.items.map((it) =>
        buildTypeArb(it, ir, { pools, strictPool, hints, extraLocals, depth: depth + 1 })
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
          baseArb = buildStrArb(bounds, validHints, Boolean(aliasName && bounds.maxLength !== null));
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
          const maxLength =
            bounds.maxLength !== null
              ? Math.min(bounds.maxLength, Math.max(minLength, 8))
              : depth > 1
                ? Math.max(minLength, 3)
                : Math.max(minLength, MAX_COLLECTION_SIZE);
          const elemArb = buildTypeArb(coreType.args[0], ir, {
            pools,
            strictPool,
            hints,
            extraLocals,
            depth: depth + 1,
          });
          baseArb = fc.array(elemArb, { minLength, maxLength });
          break;
        }
        case "set": {
          const bounds = extractLengthAndStringBounds(clauses, ir, extraLocals);
          const minLength = bounds.minLength !== null ? bounds.minLength : 0;
          const maxLength =
            bounds.maxLength !== null
              ? Math.min(bounds.maxLength, Math.max(minLength, 6))
              : depth > 1
                ? Math.max(minLength, 3)
                : Math.max(minLength, MAX_COLLECTION_SIZE);
          const elemArb = buildTypeArb(coreType.args[0], ir, {
            pools,
            strictPool,
            hints,
            extraLocals,
            depth: depth + 1,
          });
          baseArb = fc.array(elemArb, { minLength, maxLength }).map((items) => makeSet(items));
          break;
        }
        case "map": {
          const bounds = extractLengthAndStringBounds(clauses, ir, extraLocals);
          const minLength = bounds.minLength !== null ? bounds.minLength : 0;
          const maxLength =
            bounds.maxLength !== null
              ? Math.min(bounds.maxLength, Math.max(minLength, 6))
              : depth > 1
                ? Math.max(minLength, 3)
                : Math.max(minLength, MAX_COLLECTION_SIZE);
          const keyType = coreType.args[0];
          const valArb = buildTypeArb(coreType.args[1], ir, {
            pools,
            strictPool,
            hints,
            extraLocals,
            depth: depth + 1,
          });
          // When strictPool is active and keys come from a named alias pool, also cover all pool keys
          // frequently so downstream parameters referencing the same pool collide with map keys.
          const keyAliasName =
            keyType.t === "named" && ir?.types?.[keyType.name.name]?.body.kind === "alias" ? keyType.name.name : null;
          const poolKeys = keyAliasName && pools?.[keyAliasName];
          const keyArb = buildTypeArb(keyType, ir, {
            pools,
            strictPool,
            hints,
            extraLocals,
            depth: depth + 1,
          });
          const randomMapArb = fc
            .array(fc.tuple(keyArb, valArb), { minLength, maxLength })
            .map((entries) => makeMap(entries));
          if (strictPool && poolKeys && poolKeys.length > 0 && poolKeys.length >= minLength && poolKeys.length <= maxLength) {
            const fullPoolMapArb = fc
              .tuple(...poolKeys.map((k) => valArb.map((v) => [k, v])))
              .map((entries) => makeMap(entries));
            baseArb = fc.oneof({ weight: 3, arbitrary: fullPoolMapArb }, { weight: 1, arbitrary: randomMapArb });
          } else {
            baseArb = randomMapArb;
          }
          break;
        }
        default: {
          const td = ir?.types?.[name];
          if (td && td.body.kind === "record") {
            const fieldArbs = {};
            for (const f of td.body.fields) {
              fieldArbs[f.name.name] = buildTypeArb(f.ty, ir, {
                pools,
                strictPool,
                hints,
                extraLocals,
                depth: depth + 1,
              });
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
                fieldArbs[f.name.name] = buildTypeArb(f.ty, ir, {
                  pools,
                  strictPool,
                  hints,
                  extraLocals,
                  depth: depth + 1,
                });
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

function buildSourceScheduleArb(retType, ir, pools, hints, len = SOURCE_SCHEDULE_LEN) {
  const { preds } = unwrapType(retType, ir);
  const usesPrev = preds.some((p) => exprMentionsName(p, "prev"));
  if (!usesPrev) {
    const elemArb = buildTypeArb(retType, ir, { pools, hints });
    return fc.array(elemArb, { minLength: len, maxLength: len });
  }
  // Sequentially generate values where each step sees `prev` = previous element.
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

function buildPoolsArb(aliasNames, ir, hints) {
  if (aliasNames.length === 0) return fc.constant({ pools: {}, strictPool: false });
  const poolRec = {};
  for (const name of aliasNames) {
    const te = { t: "named", name: { name, span: {} }, args: [], span: {} };
    const elemArb = buildUnpooledTypeArb(te, ir, {
      pools: null,
      strictPool: false,
      hints,
      extraLocals: {},
      depth: 0,
      aliasName: name,
    });
    poolRec[name] = fc.array(elemArb, { minLength: 2, maxLength: 4 }).map((arr) => {
      const dedup = [];
      for (const item of arr) {
        if (!dedup.some((x) => writEq(x, item))) dedup.push(item);
      }
      return dedup;
    });
  }
  return fc.record({
    pools: fc.record(poolRec),
    strictPool: fc.oneof({ weight: 7, arbitrary: fc.constant(true) }, { weight: 3, arbitrary: fc.constant(false) }),
  });
}

export function buildFnCaseArb(fnDecl, ir, hints) {
  const paramTypes = fnDecl.params.map((p) => p.ty);
  const aliasNames = collectReferencedAliases(paramTypes, ir);
  const poolsArb = buildPoolsArb(aliasNames, ir, hints);

  return poolsArb.chain(({ pools, strictPool }) => {
    const nonPortArbs = [];
    const portConfigArbs = {};

    for (const p of fnDecl.params) {
      const pName = p.name.name;
      if (isPortType(p.ty, ir)) {
        const portDecl = ir.ports[p.ty.name.name];
        portConfigArbs[pName] = buildPortConfigArb(portDecl, ir, pools, hints);
      } else {
        nonPortArbs.push(buildTypeArb(p.ty, ir, { pools, strictPool, hints }));
      }
    }

    return fc.record({
      nonPortArgs: nonPortArbs.length > 0 ? fc.tuple(...nonPortArbs) : fc.constant([]),
      portConfigs: fc.record(portConfigArbs),
    });
  });
}

export function buildLawCaseArb(lawDecl, ir, hints) {
  const binderTypes = lawDecl.binders.map((b) => b.ty);
  const aliasNames = collectReferencedAliases(binderTypes, ir);
  const poolsArb = buildPoolsArb(aliasNames, ir, hints);

  return poolsArb.chain(({ pools, strictPool }) => {
    const binderArbs = {};
    for (const b of lawDecl.binders) {
      binderArbs[b.name.name] = buildTypeArb(b.ty, ir, { pools, strictPool, hints });
    }
    return fc.record(binderArbs);
  });
}
