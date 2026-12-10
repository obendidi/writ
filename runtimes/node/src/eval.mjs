// Contract expression evaluator with Python semantics (reference §7).

import {
  hasSurrogates,
  isList,
  isMap,
  isRange,
  isRecord,
  isSet,
  isTuple,
  isVariant,
  isWritObj,
  iterateRange,
  makeMap,
  makeRange,
  makeRecord,
  makeSet,
  makeTuple,
  makeVariant,
  mapGet,
  mapHas,
  mapMerge,
  rangeAt,
  rangeContains,
  rangeLength,
  setDiff,
  setHas,
  setIntersect,
  setIsSubset,
  setUnion,
  strLen,
  strToCodePoints,
  typeLabel,
  writCmp,
  writEq,
} from "./values.mjs";
import { renderFloat, renderValue } from "./render.mjs";

export class WritEvalError extends Error {
  constructor(message, span = null) {
    super(message);
    this.name = "WritEvalError";
    this.span = span;
    this.line = span?.line ?? 0;
  }
}

export class DeclaredRaiseSignal {
  constructor(variant, callResult) {
    this.variant = variant;
    this.callResult = callResult;
  }
}

export class RuntimeViolationSignal {
  constructor(violation) {
    this.violation = violation;
  }
}

function isGeneratorLike(v) {
  return v !== null && typeof v === "object" && typeof v[Symbol.iterator] === "function" && !Array.isArray(v) && !v.$writ;
}

function* toIterable(v, span) {
  if (typeof v === "string") {
    if (!hasSurrogates(v)) {
      for (let i = 0; i < v.length; i++) yield v[i];
    } else {
      for (const ch of strToCodePoints(v)) yield ch;
    }
    return;
  }
  if (Array.isArray(v)) {
    for (const item of v) yield item;
    return;
  }
  if (isTuple(v) || isSet(v)) {
    for (const item of v.items) yield item;
    return;
  }
  if (isMap(v)) {
    for (const [k] of v.entries) yield k;
    return;
  }
  if (isRange(v)) {
    yield* iterateRange(v);
    return;
  }
  if (isGeneratorLike(v)) {
    yield* v;
    return;
  }
  throw new WritEvalError(`Value of type ${typeLabel(v)} is not iterable`, span);
}

function materialize(v, span) {
  if (Array.isArray(v)) return v;
  return Array.from(toIterable(v, span));
}

function toBigIntIndex(v, span, context = "index") {
  if (typeof v === "bigint") return v;
  throw new WritEvalError(`${context} must be an int, got ${typeLabel(v)}`, span);
}

function pythonFloorDivBigInt(a, b, span) {
  if (b === 0n) throw new WritEvalError("integer division by zero", span);
  let q = a / b;
  const r = a % b;
  if (r !== 0n && (r < 0n) !== (b < 0n)) {
    q -= 1n;
  }
  return q;
}

function pythonModBigInt(a, b, span) {
  if (b === 0n) throw new WritEvalError("integer modulo by zero", span);
  let r = a % b;
  if (r !== 0n && (r < 0n) !== (b < 0n)) {
    r += b;
  }
  return r;
}

function pythonFloorDivFloat(a, b, span) {
  if (b === 0) throw new WritEvalError("float floor division by zero", span);
  return Math.floor(a / b);
}

function pythonModFloat(a, b, span) {
  if (b === 0) throw new WritEvalError("float modulo by zero", span);
  let r = a % b;
  if (r !== 0 && (r < 0) !== (b < 0)) {
    r += b;
  }
  if (r === 0) return b < 0 ? -0 : 0;
  return r;
}

function pythonPow(a, b, span) {
  if (typeof a === "bigint" && typeof b === "bigint") {
    if (b >= 0n) {
      if (a !== 0n && a !== 1n && a !== -1n && b > 1_000_000n) {
        throw new WritEvalError(`exponent too large: ${b}`, span);
      }
      return a ** b;
    }
    if (a === 0n) {
      throw new WritEvalError("0 cannot be raised to a negative power", span);
    }
    return Math.pow(Number(a), Number(b));
  }
  const na = Number(a);
  const nb = Number(b);
  if (na === 0 && nb < 0) {
    throw new WritEvalError("0.0 cannot be raised to a negative power", span);
  }
  return Math.pow(na, nb);
}

function pythonSliceBounds(len, loVal, hiVal, span) {
  let lo = 0;
  let hi = len;
  if (loVal !== null && loVal !== undefined) {
    const bi = toBigIntIndex(loVal, span, "slice start");
    let n = Number(bi);
    if (n < 0) n = Math.max(0, len + n);
    lo = Math.min(len, Math.max(0, n));
  }
  if (hiVal !== null && hiVal !== undefined) {
    const bi = toBigIntIndex(hiVal, span, "slice end");
    let n = Number(bi);
    if (n < 0) n = Math.max(0, len + n);
    hi = Math.min(len, Math.max(0, n));
  }
  if (hi < lo) hi = lo;
  return [lo, hi];
}

function formatFStrValue(v) {
  if (typeof v === "string") return v;
  if (typeof v === "bigint") return v.toString();
  if (typeof v === "number") return renderFloat(v);
  return renderValue(v);
}

function pythonStrip(s, chars) {
  const cps = strToCodePoints(s);
  let lo = 0;
  let hi = cps.length;
  if (chars === null || chars === undefined) {
    while (lo < hi && /\s/u.test(cps[lo])) lo++;
    while (hi > lo && /\s/u.test(cps[hi - 1])) hi--;
  } else {
    const charSet = new Set(strToCodePoints(chars));
    while (lo < hi && charSet.has(cps[lo])) lo++;
    while (hi > lo && charSet.has(cps[hi - 1])) hi--;
  }
  return cps.slice(lo, hi).join("");
}

function pythonSplit(s, sep, maxsplit) {
  const limit = maxsplit === null || maxsplit === undefined ? -1 : Number(maxsplit);
  if (sep === null || sep === undefined) {
    // Split on runs of whitespace, stripping leading/trailing whitespace.
    const trimmed = pythonStrip(s, null);
    if (trimmed === "") return [];
    if (limit === 0) return [trimmed];
    if (limit < 0) return trimmed.split(/\s+/u);
    const result = [];
    let rest = trimmed;
    for (let i = 0; i < limit; i++) {
      const m = rest.match(/\s+/u);
      if (!m) break;
      result.push(rest.slice(0, m.index));
      rest = rest.slice(m.index + m[0].length);
    }
    result.push(rest);
    return result;
  }
  if (sep === "") {
    throw new WritEvalError("empty separator");
  }
  if (limit < 0) return s.split(sep);
  if (limit === 0) return [s];
  const result = [];
  let pos = 0;
  for (let i = 0; i < limit; i++) {
    const idx = s.indexOf(sep, pos);
    if (idx < 0) break;
    result.push(s.slice(pos, idx));
    pos = idx + sep.length;
  }
  result.push(s.slice(pos));
  return result;
}

function pythonReplace(s, oldSub, newSub, count) {
  const limit = count === null || count === undefined ? Infinity : Number(count);
  if (limit <= 0) return s;
  if (oldSub === "") {
    const cps = strToCodePoints(s);
    const out = [];
    let n = 0;
    for (let i = 0; i <= cps.length; i++) {
      if (n < limit) {
        out.push(newSub);
        n++;
      }
      if (i < cps.length) out.push(cps[i]);
    }
    return out.join("");
  }
  if (limit === Infinity) return s.split(oldSub).join(newSub);
  let out = "";
  let pos = 0;
  let n = 0;
  while (n < limit) {
    const idx = s.indexOf(oldSub, pos);
    if (idx < 0) break;
    out += s.slice(pos, idx) + newSub;
    pos = idx + oldSub.length;
    n++;
  }
  out += s.slice(pos);
  return out;
}

function pythonFind(s, sub, startVal, endVal, span) {
  const cps = strToCodePoints(s);
  const [lo, hi] = pythonSliceBounds(cps.length, startVal, endVal, span);
  const sliceStr = cps.slice(lo, hi).join("");
  const idxUtf16 = sliceStr.indexOf(sub);
  if (idxUtf16 < 0) return -1n;
  const prefixCpLen = strLen(sliceStr.slice(0, idxUtf16));
  return BigInt(lo + prefixCpLen);
}

function isPythonDigit(s) {
  if (s.length === 0) return false;
  return /^[\p{Nd}\u00b2\u00b3\u00b9\u2070\u2074-\u2079\u2080-\u2089]+$/u.test(s);
}

function isPythonAlpha(s) {
  if (s.length === 0) return false;
  return /^\p{L}+$/u.test(s);
}

function bindTarget(target, value, scope, span) {
  if (target.k === "name") {
    scope[target.name.name] = value;
    return;
  }
  if (target.k === "tuple") {
    const items = isTuple(value) ? value.items : Array.isArray(value) ? value : materialize(value, span);
    if (items.length !== target.names.length) {
      throw new WritEvalError(`Cannot unpack ${items.length} values into ${target.names.length} names`, span);
    }
    for (let i = 0; i < target.names.length; i++) {
      scope[target.names[i].name] = items[i];
    }
    return;
  }
  throw new WritEvalError(`Unsupported binding target`, span);
}

function* evalCompClauses(clauses, idx, ctx, span) {
  if (idx >= clauses.length) {
    yield ctx;
    return;
  }
  const clause = clauses[idx];
  const iterVal = evalExpr(clause.iter, ctx);
  for (const item of toIterable(iterVal, clause.iter.span || span)) {
    const nextLocals = { ...ctx.locals };
    bindTarget(clause.target, item, nextLocals, span);
    const nextCtx = { ...ctx, locals: nextLocals };
    let ok = true;
    for (const cond of clause.conds) {
      if (!evalExpr(cond, nextCtx)) {
        ok = false;
        break;
      }
    }
    if (ok) {
      yield* evalCompClauses(clauses, idx + 1, nextCtx, span);
    }
  }
}

export function evalBlock(block, ctx, mutableState = null) {
  const locals = { ...ctx.locals };
  const blockCtx = { ...ctx, locals };
  for (const stmt of block.stmts) {
    if (stmt.s === "assign") {
      const val = evalExpr(stmt.value, blockCtx);
      const name = stmt.target.name;
      if (mutableState && Object.prototype.hasOwnProperty.call(mutableState, name)) {
        mutableState[name] = val;
        locals[name] = val;
      } else {
        locals[name] = val;
      }
    } else if (stmt.s === "return") {
      return evalExpr(stmt.value, blockCtx);
    }
  }
  return null;
}

export function callDef(defName, posArgs, kwArgs, ctx, span) {
  const defDecl = ctx.ir.defs?.[defName];
  if (!defDecl) {
    throw new WritEvalError(`Unknown def '${defName}'`, span);
  }
  const locals = {};
  for (let i = 0; i < defDecl.params.length; i++) {
    const pName = defDecl.params[i].name.name;
    if (i < posArgs.length) {
      locals[pName] = posArgs[i];
    } else if (kwArgs && Object.prototype.hasOwnProperty.call(kwArgs, pName)) {
      locals[pName] = kwArgs[pName];
    } else {
      throw new WritEvalError(`Missing argument '${pName}' for def '${defName}'`, span);
    }
  }
  const defCtx = {
    ir: ctx.ir,
    locals,
    params: {},
    oldParams: {},
    fnCaller: ctx.fnCaller,
  };
  return evalBlock(defDecl.body, defCtx);
}

function resolveName(name, ctx, span) {
  // Resolution order per runtime-protocol §1:
  // 1. local binders
  if (ctx.locals && Object.prototype.hasOwnProperty.call(ctx.locals, name)) {
    return ctx.locals[name];
  }
  // 2. function parameters
  if (ctx.params && Object.prototype.hasOwnProperty.call(ctx.params, name)) {
    return ctx.params[name];
  }
  // 3. defs
  if (ctx.ir?.defs && Object.prototype.hasOwnProperty.call(ctx.ir.defs, name)) {
    return { $writ: "def_ref", name };
  }
  // 4. fns
  if (ctx.ir?.fns && Object.prototype.hasOwnProperty.call(ctx.ir.fns, name)) {
    return { $writ: "fn_ref", name };
  }
  // 5. record types (as constructors)
  if (ctx.ir?.types && Object.prototype.hasOwnProperty.call(ctx.ir.types, name)) {
    return { $writ: "record_ctor", name };
  }
  // 6. variants (unit variants evaluate directly to variant values; field-carrying variants are constructors)
  if (ctx.ir?.variants && Object.prototype.hasOwnProperty.call(ctx.ir.variants, name)) {
    const enumName = ctx.ir.variants[name];
    const enumDecl = ctx.ir.enums?.[enumName];
    const variantDecl = enumDecl?.variants?.find((v) => v.name.name === name);
    if (!variantDecl || !variantDecl.fields || variantDecl.fields.length === 0) {
      return makeVariant(enumName, name, null);
    }
    return { $writ: "variant_ctor", enum: enumName, tag: name, fields: variantDecl.fields };
  }
  // 7. ports (as constructors in examples)
  if (ctx.ir?.ports && Object.prototype.hasOwnProperty.call(ctx.ir.ports, name)) {
    return { $writ: "port_ctor", name };
  }
  // 8. builtins
  if (BUILTINS.has(name)) {
    return { $writ: "builtin", name };
  }
  throw new WritEvalError(`Unresolved name '${name}'`, span);
}

const BUILTINS = new Set([
  "len",
  "sum",
  "min",
  "max",
  "abs",
  "all",
  "any",
  "sorted",
  "reversed",
  "list",
  "set",
  "range",
  "enumerate",
  "zip",
  "count",
  "unique",
  "is_sorted",
  "fold",
  "scan",
  "old",
]);

function evalMethodCall(obj, methodName, posArgs, kwArgs, span) {
  if (typeof obj === "string") {
    switch (methodName) {
      case "lower":
        return obj.toLowerCase();
      case "upper":
        return obj.toUpperCase();
      case "strip":
        return pythonStrip(obj, posArgs.length > 0 ? posArgs[0] : null);
      case "startswith": {
        const prefix = posArgs[0];
        if (isTuple(prefix)) return prefix.items.some((p) => obj.startsWith(p));
        return obj.startsWith(prefix);
      }
      case "endswith": {
        const suffix = posArgs[0];
        if (isTuple(suffix)) return suffix.items.some((p) => obj.endsWith(p));
        return obj.endsWith(suffix);
      }
      case "split":
        return pythonSplit(
          obj,
          posArgs.length > 0 ? posArgs[0] : kwArgs?.sep ?? null,
          posArgs.length > 1 ? posArgs[1] : kwArgs?.maxsplit ?? null
        );
      case "join": {
        const items = materialize(posArgs[0], span);
        for (const it of items) {
          if (typeof it !== "string") {
            throw new WritEvalError(`str.join expected str elements, got ${typeLabel(it)}`, span);
          }
        }
        return items.join(obj);
      }
      case "replace":
        return pythonReplace(obj, posArgs[0], posArgs[1], posArgs.length > 2 ? posArgs[2] : null);
      case "find":
        return pythonFind(
          obj,
          posArgs[0],
          posArgs.length > 1 ? posArgs[1] : null,
          posArgs.length > 2 ? posArgs[2] : null,
          span
        );
      case "isdigit":
        return isPythonDigit(obj);
      case "isalpha":
        return isPythonAlpha(obj);
      default:
        throw new WritEvalError(`Unknown str method '${methodName}'`, span);
    }
  }
  if (isMap(obj)) {
    switch (methodName) {
      case "keys":
        return obj.entries.map(([k]) => k);
      case "values":
        return obj.entries.map(([, v]) => v);
      case "items":
        return obj.entries.map(([k, v]) => makeTuple([k, v]));
      case "get": {
        const res = mapGet(obj, posArgs[0]);
        if (res.found) return res.value;
        return posArgs.length > 1 ? posArgs[1] : null;
      }
      default:
        throw new WritEvalError(`Unknown map method '${methodName}'`, span);
    }
  }
  if (Array.isArray(obj)) {
    switch (methodName) {
      case "index": {
        const target = posArgs[0];
        const [lo, hi] = pythonSliceBounds(
          obj.length,
          posArgs.length > 1 ? posArgs[1] : null,
          posArgs.length > 2 ? posArgs[2] : null,
          span
        );
        for (let i = lo; i < hi; i++) {
          if (writEq(obj[i], target)) return BigInt(i);
        }
        throw new WritEvalError(`${renderValue(target)} is not in list`, span);
      }
      case "count": {
        const target = posArgs[0];
        let c = 0n;
        for (const item of obj) {
          if (writEq(item, target)) c += 1n;
        }
        return c;
      }
      default:
        throw new WritEvalError(`Unknown list method '${methodName}'`, span);
    }
  }
  throw new WritEvalError(`Type ${typeLabel(obj)} has no method '${methodName}'`, span);
}

function evalBuiltinCall(name, posArgs, kwArgs, ctx, span) {
  switch (name) {
    case "len": {
      const x = posArgs[0];
      if (typeof x === "string") return BigInt(strLen(x));
      if (Array.isArray(x)) return BigInt(x.length);
      if (isTuple(x) || isSet(x)) return BigInt(x.items.length);
      if (isMap(x)) return BigInt(x.entries.length);
      if (isRange(x)) return rangeLength(x);
      throw new WritEvalError(`object of type ${typeLabel(x)} has no len()`, span);
    }
    case "sum": {
      let acc = posArgs.length > 1 ? posArgs[1] : 0n;
      for (const item of toIterable(posArgs[0], span)) {
        if (typeof acc === "bigint" && typeof item === "bigint") {
          acc += item;
        } else {
          acc = Number(acc) + Number(item);
        }
      }
      return acc;
    }
    case "min":
    case "max": {
      const items = posArgs.length === 1 ? toIterable(posArgs[0], span) : posArgs;
      let hasAny = false;
      let best = null;
      for (const item of items) {
        if (!hasAny) {
          best = item;
          hasAny = true;
        } else {
          const c = writCmp(item, best);
          if (name === "min" ? c < 0 : c > 0) {
            best = item;
          }
        }
      }
      if (!hasAny) {
        throw new WritEvalError(`${name}() arg is an empty sequence`, span);
      }
      return best;
    }
    case "abs": {
      const x = posArgs[0];
      if (typeof x === "bigint") return x < 0n ? -x : x;
      if (typeof x === "number") return Math.abs(x);
      throw new WritEvalError(`bad operand type for abs(): ${typeLabel(x)}`, span);
    }
    case "all": {
      for (const item of toIterable(posArgs[0], span)) {
        if (!item) return false;
      }
      return true;
    }
    case "any": {
      for (const item of toIterable(posArgs[0], span)) {
        if (item) return true;
      }
      return false;
    }
    case "sorted": {
      const items = [...toIterable(posArgs[0], span)];
      const reverse = Boolean(kwArgs?.reverse);
      items.sort((a, b) => {
        const c = writCmp(a, b);
        if (Number.isNaN(c)) return 0;
        return reverse ? -c : c;
      });
      return items;
    }
    case "reversed": {
      const items = [...toIterable(posArgs[0], span)];
      items.reverse();
      return items;
    }
    case "list": {
      if (posArgs.length === 0) return [];
      return [...toIterable(posArgs[0], span)];
    }
    case "set": {
      if (posArgs.length === 0) return makeSet([]);
      return makeSet(toIterable(posArgs[0], span));
    }
    case "range": {
      if (posArgs.length === 1) {
        return makeRange(0n, toBigIntIndex(posArgs[0], span, "range stop"), 1n);
      }
      if (posArgs.length === 2) {
        return makeRange(
          toBigIntIndex(posArgs[0], span, "range start"),
          toBigIntIndex(posArgs[1], span, "range stop"),
          1n
        );
      }
      if (posArgs.length === 3) {
        const step = toBigIntIndex(posArgs[2], span, "range step");
        if (step === 0n) throw new WritEvalError("range() arg 3 must not be zero", span);
        return makeRange(
          toBigIntIndex(posArgs[0], span, "range start"),
          toBigIntIndex(posArgs[1], span, "range stop"),
          step
        );
      }
      throw new WritEvalError(`range expected 1 to 3 arguments, got ${posArgs.length}`, span);
    }
    case "enumerate": {
      let idx = posArgs.length > 1 ? toBigIntIndex(posArgs[1], span, "enumerate start") : 0n;
      const out = [];
      for (const item of toIterable(posArgs[0], span)) {
        out.push(makeTuple([idx, item]));
        idx += 1n;
      }
      return out;
    }
    case "zip": {
      if (posArgs.length === 0) return [];
      const seqs = posArgs.map((a) => materialize(a, span));
      const minLen = Math.min(...seqs.map((s) => s.length));
      const out = [];
      for (let i = 0; i < minLen; i++) {
        out.push(makeTuple(seqs.map((s) => s[i])));
      }
      return out;
    }
    case "count": {
      const target = posArgs[1];
      let c = 0n;
      for (const item of toIterable(posArgs[0], span)) {
        if (writEq(item, target)) c += 1n;
      }
      return c;
    }
    case "unique": {
      const seen = [];
      for (const item of toIterable(posArgs[0], span)) {
        if (seen.some((x) => writEq(x, item))) return false;
        seen.push(item);
      }
      return true;
    }
    case "is_sorted": {
      let hasPrev = false;
      let prev = null;
      for (const item of toIterable(posArgs[0], span)) {
        if (hasPrev) {
          const c = writCmp(prev, item);
          if (Number.isNaN(c) || c > 0) return false;
        }
        prev = item;
        hasPrev = true;
      }
      return true;
    }
    case "fold": {
      const stepRef = posArgs[0];
      if (!isWritObj(stepRef, "def_ref")) {
        throw new WritEvalError("fold() first argument must name a def", span);
      }
      let acc = posArgs[1];
      for (const item of toIterable(posArgs[2], span)) {
        acc = callDef(stepRef.name, [acc, item], null, ctx, span);
      }
      return acc;
    }
    case "scan": {
      const stepRef = posArgs[0];
      if (!isWritObj(stepRef, "def_ref")) {
        throw new WritEvalError("scan() first argument must name a def", span);
      }
      let acc = posArgs[1];
      const out = [];
      for (const item of toIterable(posArgs[2], span)) {
        acc = callDef(stepRef.name, [acc, item], null, ctx, span);
        out.push(acc);
      }
      return out;
    }
    default:
      throw new WritEvalError(`Unknown builtin '${name}'`, span);
  }
}

function evalSingleCompare(op, left, right, span) {
  switch (op) {
    case "eq":
      return writEq(left, right);
    case "ne":
      return !writEq(left, right);
    case "lt":
      if (isSet(left) && isSet(right)) {
        return left.items.length < right.items.length && setIsSubset(left, right);
      }
      try {
        const c = writCmp(left, right);
        return !Number.isNaN(c) && c < 0;
      } catch (e) {
        throw new WritEvalError(e.message, span);
      }
    case "le":
      if (isSet(left) && isSet(right)) {
        return setIsSubset(left, right);
      }
      try {
        const c = writCmp(left, right);
        return !Number.isNaN(c) && c <= 0;
      } catch (e) {
        throw new WritEvalError(e.message, span);
      }
    case "gt":
      if (isSet(left) && isSet(right)) {
        return left.items.length > right.items.length && setIsSubset(right, left);
      }
      try {
        const c = writCmp(left, right);
        return !Number.isNaN(c) && c > 0;
      } catch (e) {
        throw new WritEvalError(e.message, span);
      }
    case "ge":
      if (isSet(left) && isSet(right)) {
        return setIsSubset(right, left);
      }
      try {
        const c = writCmp(left, right);
        return !Number.isNaN(c) && c >= 0;
      } catch (e) {
        throw new WritEvalError(e.message, span);
      }
    case "in":
    case "not_in": {
      let found;
      if (typeof right === "string") {
        if (typeof left !== "string") {
          throw new WritEvalError(`'in <string>' requires string as left operand, not ${typeLabel(left)}`, span);
        }
        found = right.includes(left);
      } else if (Array.isArray(right)) {
        found = right.some((x) => writEq(x, left));
      } else if (isTuple(right)) {
        found = right.items.some((x) => writEq(x, left));
      } else if (isSet(right)) {
        found = setHas(right, left);
      } else if (isMap(right)) {
        found = mapHas(right, left);
      } else if (isRange(right)) {
        found = rangeContains(right, left);
      } else {
        throw new WritEvalError(`argument of type ${typeLabel(right)} is not iterable`, span);
      }
      return op === "in" ? found : !found;
    }
    default:
      throw new WritEvalError(`Unknown comparison operator '${op}'`, span);
  }
}

export function evalExpr(expr, ctx, options = null) {
  const span = expr.span;
  switch (expr.e) {
    case "int":
      return BigInt(String(expr.value).replaceAll("_", ""));
    case "float":
      return Number(expr.value);
    case "str":
      return expr.value;
    case "f_str": {
      let out = "";
      for (const part of expr.parts) {
        if (part.p === "lit") {
          out += part.text;
        } else {
          out += formatFStrValue(evalExpr(part.expr, ctx));
        }
      }
      return out;
    }
    case "bool":
      return Boolean(expr.value);
    case "none":
      return null;
    case "name":
      return resolveName(expr.name, ctx, span);
    case "list":
      return expr.items.map((it) => evalExpr(it, ctx));
    case "set":
      return makeSet(expr.items.map((it) => evalExpr(it, ctx)));
    case "map":
      return makeMap(expr.entries.map((entry) => [evalExpr(entry.key, ctx), evalExpr(entry.value, ctx)]));
    case "tuple":
      return makeTuple(expr.items.map((it) => evalExpr(it, ctx)));
    case "unary": {
      const operand = evalExpr(expr.operand, ctx);
      if (expr.op === "not") return !operand;
      if (expr.op === "neg") {
        if (typeof operand === "bigint") return -operand;
        if (typeof operand === "number") return -operand;
        throw new WritEvalError(`bad operand type for unary -: ${typeLabel(operand)}`, span);
      }
      throw new WritEvalError(`Unknown unary operator '${expr.op}'`, span);
    }
    case "binary": {
      if (expr.op === "and") {
        const lv = evalExpr(expr.left, ctx, options);
        if (!lv) return false;
        return Boolean(evalExpr(expr.right, ctx, options));
      }
      if (expr.op === "or") {
        const lv = evalExpr(expr.left, ctx);
        if (lv) return true;
        return Boolean(evalExpr(expr.right, ctx));
      }
      if (expr.op === "implies") {
        const lv = evalExpr(expr.left, ctx);
        if (!lv) return true;
        return Boolean(evalExpr(expr.right, ctx, options));
      }

      const a = evalExpr(expr.left, ctx);
      const b = evalExpr(expr.right, ctx);

      switch (expr.op) {
        case "add":
          if (typeof a === "bigint" && typeof b === "bigint") return a + b;
          if ((typeof a === "number" || typeof a === "bigint") && (typeof b === "number" || typeof b === "bigint")) {
            return Number(a) + Number(b);
          }
          if (typeof a === "string" && typeof b === "string") return a + b;
          if (Array.isArray(a) && Array.isArray(b)) return [...a, ...b];
          if (isTuple(a) && isTuple(b)) return makeTuple([...a.items, ...b.items]);
          throw new WritEvalError(`unsupported operand types for +: ${typeLabel(a)} and ${typeLabel(b)}`, span);
        case "sub":
          if (typeof a === "bigint" && typeof b === "bigint") return a - b;
          if ((typeof a === "number" || typeof a === "bigint") && (typeof b === "number" || typeof b === "bigint")) {
            return Number(a) - Number(b);
          }
          if (isSet(a) && isSet(b)) return setDiff(a, b);
          throw new WritEvalError(`unsupported operand types for -: ${typeLabel(a)} and ${typeLabel(b)}`, span);
        case "mul":
          if (typeof a === "bigint" && typeof b === "bigint") return a * b;
          if ((typeof a === "number" || typeof a === "bigint") && (typeof b === "number" || typeof b === "bigint")) {
            return Number(a) * Number(b);
          }
          if (typeof a === "string" && typeof b === "bigint") return b <= 0n ? "" : a.repeat(Number(b));
          if (typeof a === "bigint" && typeof b === "string") return a <= 0n ? "" : b.repeat(Number(a));
          if (Array.isArray(a) && typeof b === "bigint") {
            const out = [];
            for (let i = 0n; i < b; i++) out.push(...a);
            return out;
          }
          if (typeof a === "bigint" && Array.isArray(b)) {
            const out = [];
            for (let i = 0n; i < a; i++) out.push(...b);
            return out;
          }
          throw new WritEvalError(`unsupported operand types for *: ${typeLabel(a)} and ${typeLabel(b)}`, span);
        case "div": {
          const nb = Number(b);
          if (nb === 0) throw new WritEvalError("division by zero", span);
          return Number(a) / nb;
        }
        case "floor_div":
          if (typeof a === "bigint" && typeof b === "bigint") {
            return pythonFloorDivBigInt(a, b, span);
          }
          return pythonFloorDivFloat(Number(a), Number(b), span);
        case "mod":
          if (typeof a === "bigint" && typeof b === "bigint") {
            return pythonModBigInt(a, b, span);
          }
          return pythonModFloat(Number(a), Number(b), span);
        case "pow":
          return pythonPow(a, b, span);
        case "bit_or":
          if (isSet(a) && isSet(b)) return setUnion(a, b);
          if (isMap(a) && isMap(b)) return mapMerge(a, b);
          throw new WritEvalError(`unsupported operand types for |: ${typeLabel(a)} and ${typeLabel(b)}`, span);
        case "bit_and":
          if (isSet(a) && isSet(b)) return setIntersect(a, b);
          throw new WritEvalError(`unsupported operand types for &: ${typeLabel(a)} and ${typeLabel(b)}`, span);
        default:
          throw new WritEvalError(`Unknown binary operator '${expr.op}'`, span);
      }
    }
    case "compare": {
      let left = evalExpr(expr.first, ctx);
      for (const [op, rhsExpr] of expr.rest) {
        const right = evalExpr(rhsExpr, ctx);
        const ok = evalSingleCompare(op, left, right, rhsExpr.span || span);
        if (!ok) {
          if (options?.captureDetail) {
            options.detail = {
              left: renderValue(left),
              right: renderValue(right),
            };
          }
          return false;
        }
        left = right;
      }
      return true;
    }
    case "if_else": {
      const cond = evalExpr(expr.cond, ctx);
      return cond ? evalExpr(expr.then, ctx, options) : evalExpr(expr.otherwise, ctx, options);
    }
    case "comp": {
      if (expr.kind === "gen") {
        return (function* () {
          for (const itemCtx of evalCompClauses(expr.clauses, 0, ctx, span)) {
            yield evalExpr(expr.elt, itemCtx);
          }
        })();
      }
      if (expr.kind === "list") {
        const out = [];
        for (const itemCtx of evalCompClauses(expr.clauses, 0, ctx, span)) {
          out.push(evalExpr(expr.elt, itemCtx));
        }
        return out;
      }
      if (expr.kind === "set") {
        const out = [];
        for (const itemCtx of evalCompClauses(expr.clauses, 0, ctx, span)) {
          out.push(evalExpr(expr.elt, itemCtx));
        }
        return makeSet(out);
      }
      if (expr.kind === "map") {
        const entries = [];
        for (const itemCtx of evalCompClauses(expr.clauses, 0, ctx, span)) {
          entries.push([evalExpr(expr.elt, itemCtx), evalExpr(expr.value, itemCtx)]);
        }
        return makeMap(entries);
      }
      throw new WritEvalError(`Unknown comprehension kind '${expr.kind}'`, span);
    }
    case "is": {
      const val = evalExpr(expr.operand, ctx);
      return isVariant(val) && val.tag === expr.variant.name;
    }
    case "attr": {
      const obj = evalExpr(expr.obj, ctx);
      const attr = expr.name.name;
      if (isRecord(obj)) {
        if (!Object.prototype.hasOwnProperty.call(obj.fields, attr)) {
          throw new WritEvalError(`Record ${obj.type || ""} has no field '${attr}'`, span);
        }
        return obj.fields[attr];
      }
      if (isVariant(obj)) {
        if (!obj.fields || !Object.prototype.hasOwnProperty.call(obj.fields, attr)) {
          throw new WritEvalError(`Variant '${obj.tag}' has no field '${attr}'`, span);
        }
        return obj.fields[attr];
      }
      if (isWritObj(obj, "port_view")) {
        if (attr === "calls") return obj.calls;
        if (obj.methods && Object.prototype.hasOwnProperty.call(obj.methods, attr)) {
          return { $writ: "port_method_view", ...obj.methods[attr] };
        }
        if (obj.state && Object.prototype.hasOwnProperty.call(obj.state, attr)) {
          return obj.state[attr];
        }
        throw new WritEvalError(`Port '${obj.portType}' has no attribute '${attr}'`, span);
      }
      if (isWritObj(obj, "port_method_view")) {
        if (attr === "calls") return obj.calls;
        if (attr === "returns") return obj.returns;
        throw new WritEvalError(`Port method view has no attribute '${attr}'`, span);
      }
      throw new WritEvalError(`Cannot access attribute '${attr}' on ${typeLabel(obj)}`, span);
    }
    case "index": {
      const obj = evalExpr(expr.obj, ctx);
      const idx = evalExpr(expr.index, ctx);
      if (isMap(obj)) {
        const res = mapGet(obj, idx);
        if (!res.found) {
          throw new WritEvalError(`KeyError: ${renderValue(idx)}`, span);
        }
        return res.value;
      }
      const bi = toBigIntIndex(idx, expr.index.span || span);
      if (Array.isArray(obj)) {
        const n = Number(bi < 0n ? BigInt(obj.length) + bi : bi);
        if (n < 0 || n >= obj.length) {
          throw new WritEvalError(`list index out of range: ${bi}`, span);
        }
        return obj[n];
      }
      if (isTuple(obj)) {
        const n = Number(bi < 0n ? BigInt(obj.items.length) + bi : bi);
        if (n < 0 || n >= obj.items.length) {
          throw new WritEvalError(`tuple index out of range: ${bi}`, span);
        }
        return obj.items[n];
      }
      if (typeof obj === "string") {
        const cps = hasSurrogates(obj) ? strToCodePoints(obj) : null;
        const len = cps ? cps.length : obj.length;
        const n = Number(bi < 0n ? BigInt(len) + bi : bi);
        if (n < 0 || n >= len) {
          throw new WritEvalError(`string index out of range: ${bi}`, span);
        }
        return cps ? cps[n] : obj[n];
      }
      if (isRange(obj)) {
        try {
          return rangeAt(obj, bi);
        } catch (e) {
          throw new WritEvalError(e.message, span);
        }
      }
      throw new WritEvalError(`'${typeLabel(obj)}' object is not subscriptable`, span);
    }
    case "slice": {
      const obj = evalExpr(expr.obj, ctx);
      const loVal = expr.lo ? evalExpr(expr.lo, ctx) : null;
      const hiVal = expr.hi ? evalExpr(expr.hi, ctx) : null;
      if (Array.isArray(obj)) {
        const [lo, hi] = pythonSliceBounds(obj.length, loVal, hiVal, span);
        return obj.slice(lo, hi);
      }
      if (isTuple(obj)) {
        const [lo, hi] = pythonSliceBounds(obj.items.length, loVal, hiVal, span);
        return makeTuple(obj.items.slice(lo, hi));
      }
      if (typeof obj === "string") {
        if (!hasSurrogates(obj)) {
          const [lo, hi] = pythonSliceBounds(obj.length, loVal, hiVal, span);
          return obj.slice(lo, hi);
        }
        const cps = strToCodePoints(obj);
        const [lo, hi] = pythonSliceBounds(cps.length, loVal, hiVal, span);
        return cps.slice(lo, hi).join("");
      }
      if (isRange(obj)) {
        const len = Number(rangeLength(obj));
        const [lo, hi] = pythonSliceBounds(len, loVal, hiVal, span);
        return makeRange(obj.start + BigInt(lo) * obj.step, obj.start + BigInt(hi) * obj.step, obj.step);
      }
      throw new WritEvalError(`'${typeLabel(obj)}' object is not sliceable`, span);
    }
    case "call": {
      // Special form: old(x) or old(port.state)
      if (expr.func.e === "name" && expr.func.name === "old") {
        if (expr.args.length !== 1) {
          throw new WritEvalError("old() expects exactly 1 argument", span);
        }
        const oldParams = {};
        if (ctx.params) {
          for (const [k, v] of Object.entries(ctx.params)) {
            if (isWritObj(v, "port_view")) {
              oldParams[k] = { ...v, state: v.oldState };
            } else if (ctx.oldParams && Object.prototype.hasOwnProperty.call(ctx.oldParams, k)) {
              oldParams[k] = ctx.oldParams[k];
            } else {
              oldParams[k] = v;
            }
          }
        }
        const oldCtx = { ...ctx, params: oldParams };
        return evalExpr(expr.args[0].value, oldCtx);
      }

      // Method calls: obj.method(...)
      if (expr.func.e === "attr") {
        const obj = evalExpr(expr.func.obj, ctx);
        const methodName = expr.func.name.name;
        const posArgs = [];
        const kwArgs = {};
        for (const a of expr.args) {
          const val = evalExpr(a.value, ctx);
          if (a.name) kwArgs[a.name.name] = val;
          else posArgs.push(val);
        }
        return evalMethodCall(obj, methodName, posArgs, kwArgs, span);
      }

      const callee = evalExpr(expr.func, ctx);
      const posArgs = [];
      const kwArgs = {};
      for (const a of expr.args) {
        const val = evalExpr(a.value, ctx);
        if (a.name) kwArgs[a.name.name] = val;
        else posArgs.push(val);
      }

      if (isWritObj(callee, "builtin")) {
        return evalBuiltinCall(callee.name, posArgs, kwArgs, ctx, span);
      }
      if (isWritObj(callee, "def_ref")) {
        return callDef(callee.name, posArgs, kwArgs, ctx, span);
      }
      if (isWritObj(callee, "record_ctor")) {
        const td = ctx.ir.types?.[callee.name];
        if (!td || td.body.kind !== "record") {
          throw new WritEvalError(`'${callee.name}' is not a record type`, span);
        }
        const fields = {};
        for (let i = 0; i < td.body.fields.length; i++) {
          const fName = td.body.fields[i].name.name;
          if (Object.prototype.hasOwnProperty.call(kwArgs, fName)) {
            fields[fName] = kwArgs[fName];
          } else if (i < posArgs.length) {
            fields[fName] = posArgs[i];
          } else {
            throw new WritEvalError(`Missing field '${fName}' for record '${callee.name}'`, span);
          }
        }
        return makeRecord(callee.name, fields);
      }
      if (isWritObj(callee, "variant_ctor")) {
        const fields = {};
        for (let i = 0; i < callee.fields.length; i++) {
          const fName = callee.fields[i].name.name;
          if (Object.prototype.hasOwnProperty.call(kwArgs, fName)) {
            fields[fName] = kwArgs[fName];
          } else if (i < posArgs.length) {
            fields[fName] = posArgs[i];
          } else {
            throw new WritEvalError(`Missing field '${fName}' for variant '${callee.tag}'`, span);
          }
        }
        return makeVariant(callee.enum, callee.tag, fields);
      }
      if (isWritObj(callee, "port_ctor")) {
        return { $writ: "port_spec", portType: callee.name, overrides: kwArgs };
      }
      if (isWritObj(callee, "fn_ref")) {
        if (!ctx.fnCaller) {
          throw new WritEvalError(`Cannot call contract function '${callee.name}' in this context`, span);
        }
        return ctx.fnCaller(callee.name, posArgs, kwArgs, span);
      }
      throw new WritEvalError(`Object of type ${typeLabel(callee)} is not callable`, span);
    }
    default:
      throw new WritEvalError(`Unsupported expression kind '${expr.e}'`, span);
  }
}

export function collectNames(expr, out = new Set()) {
  if (!expr || typeof expr !== "object") return out;
  switch (expr.e) {
    case "name":
      out.add(expr.name);
      return out;
    case "f_str":
      for (const p of expr.parts) {
        if (p.p === "expr") collectNames(p.expr, out);
      }
      return out;
    case "list":
    case "set":
    case "tuple":
      for (const it of expr.items) collectNames(it, out);
      return out;
    case "map":
      for (const en of expr.entries) {
        collectNames(en.key, out);
        collectNames(en.value, out);
      }
      return out;
    case "call":
      collectNames(expr.func, out);
      for (const a of expr.args) collectNames(a.value, out);
      return out;
    case "attr":
      return collectNames(expr.obj, out);
    case "index":
      collectNames(expr.obj, out);
      return collectNames(expr.index, out);
    case "slice":
      collectNames(expr.obj, out);
      if (expr.lo) collectNames(expr.lo, out);
      if (expr.hi) collectNames(expr.hi, out);
      return out;
    case "unary":
      return collectNames(expr.operand, out);
    case "binary":
      collectNames(expr.left, out);
      return collectNames(expr.right, out);
    case "compare":
      collectNames(expr.first, out);
      for (const [, r] of expr.rest) collectNames(r, out);
      return out;
    case "if_else":
      collectNames(expr.cond, out);
      collectNames(expr.then, out);
      return collectNames(expr.otherwise, out);
    case "comp":
      collectNames(expr.elt, out);
      if (expr.value) collectNames(expr.value, out);
      for (const c of expr.clauses) {
        collectNames(c.iter, out);
        for (const cd of c.conds) collectNames(cd, out);
      }
      return out;
    case "is":
      return collectNames(expr.operand, out);
    default:
      return out;
  }
}

export function exprMentionsFn(expr, ir) {
  if (!ir?.fns) return false;
  const names = collectNames(expr);
  for (const n of names) {
    if (Object.prototype.hasOwnProperty.call(ir.fns, n)) return true;
  }
  return false;
}

async function evalCompClausesAsync(clauses, idx, ctx, span, outCtxs) {
  if (idx >= clauses.length) {
    outCtxs.push(ctx);
    return;
  }
  const clause = clauses[idx];
  const iterVal = await evalExprAsync(clause.iter, ctx);
  for (const item of toIterable(iterVal, clause.iter.span || span)) {
    const nextLocals = { ...ctx.locals };
    bindTarget(clause.target, item, nextLocals, span);
    const nextCtx = { ...ctx, locals: nextLocals };
    let ok = true;
    for (const cond of clause.conds) {
      if (!(await evalExprAsync(cond, nextCtx))) {
        ok = false;
        break;
      }
    }
    if (ok) {
      await evalCompClausesAsync(clauses, idx + 1, nextCtx, span, outCtxs);
    }
  }
}

async function evalBlockAsync(block, ctx, mutableState = null) {
  const locals = { ...ctx.locals };
  const blockCtx = { ...ctx, locals };
  for (const stmt of block.stmts) {
    if (stmt.s === "assign") {
      const val = await evalExprAsync(stmt.value, blockCtx);
      const name = stmt.target.name;
      if (mutableState && Object.prototype.hasOwnProperty.call(mutableState, name)) {
        mutableState[name] = val;
        locals[name] = val;
      } else {
        locals[name] = val;
      }
    } else if (stmt.s === "return") {
      return await evalExprAsync(stmt.value, blockCtx);
    }
  }
  return null;
}

async function callDefAsync(defName, posArgs, kwArgs, ctx, span) {
  const defDecl = ctx.ir.defs?.[defName];
  if (!defDecl) {
    throw new WritEvalError(`Unknown def '${defName}'`, span);
  }
  const locals = {};
  for (let i = 0; i < defDecl.params.length; i++) {
    const pName = defDecl.params[i].name.name;
    if (i < posArgs.length) {
      locals[pName] = posArgs[i];
    } else if (kwArgs && Object.prototype.hasOwnProperty.call(kwArgs, pName)) {
      locals[pName] = kwArgs[pName];
    } else {
      throw new WritEvalError(`Missing argument '${pName}' for def '${defName}'`, span);
    }
  }
  return await evalBlockAsync(defDecl.body, {
    ir: ctx.ir,
    locals,
    params: {},
    oldParams: {},
    fnCaller: ctx.fnCaller,
  });
}

// Async evaluator supporting async `ctx.fnCaller` (used when calling implementations in
// `examples:`, `laws:`, or any contract expression referencing a contract `fn`).
export async function evalExprAsync(expr, ctx, options = null) {
  if (!ctx.fnCaller || !exprMentionsFn(expr, ctx.ir)) {
    return evalExpr(expr, ctx, options);
  }
  const span = expr.span;
  switch (expr.e) {
    case "f_str": {
      let out = "";
      for (const part of expr.parts) {
        if (part.p === "lit") out += part.text;
        else out += formatFStrValue(await evalExprAsync(part.expr, ctx));
      }
      return out;
    }
    case "list": {
      const out = [];
      for (const it of expr.items) out.push(await evalExprAsync(it, ctx));
      return out;
    }
    case "set": {
      const out = [];
      for (const it of expr.items) out.push(await evalExprAsync(it, ctx));
      return makeSet(out);
    }
    case "map": {
      const entries = [];
      for (const entry of expr.entries) {
        entries.push([await evalExprAsync(entry.key, ctx), await evalExprAsync(entry.value, ctx)]);
      }
      return makeMap(entries);
    }
    case "tuple": {
      const out = [];
      for (const it of expr.items) out.push(await evalExprAsync(it, ctx));
      return makeTuple(out);
    }
    case "unary": {
      const operand = await evalExprAsync(expr.operand, ctx);
      if (expr.op === "not") return !operand;
      if (expr.op === "neg") {
        if (typeof operand === "bigint" || typeof operand === "number") return -operand;
        throw new WritEvalError(`bad operand type for unary -: ${typeLabel(operand)}`, span);
      }
      throw new WritEvalError(`Unknown unary operator '${expr.op}'`, span);
    }
    case "binary": {
      if (expr.op === "and") {
        const lv = await evalExprAsync(expr.left, ctx, options);
        if (!lv) return false;
        return Boolean(await evalExprAsync(expr.right, ctx, options));
      }
      if (expr.op === "or") {
        const lv = await evalExprAsync(expr.left, ctx);
        if (lv) return true;
        return Boolean(await evalExprAsync(expr.right, ctx));
      }
      if (expr.op === "implies") {
        const lv = await evalExprAsync(expr.left, ctx);
        if (!lv) return true;
        return Boolean(await evalExprAsync(expr.right, ctx, options));
      }
      const a = await evalExprAsync(expr.left, ctx);
      const b = await evalExprAsync(expr.right, ctx);
      return evalExpr(
        {
          id: expr.id,
          span,
          e: "binary",
          op: expr.op,
          left: { id: 0, span, e: "name", name: "__a" },
          right: { id: 0, span, e: "name", name: "__b" },
        },
        { ...ctx, locals: { ...(ctx.locals || {}), __a: a, __b: b } }
      );
    }
    case "compare": {
      let left = await evalExprAsync(expr.first, ctx);
      for (const [op, rhsExpr] of expr.rest) {
        const right = await evalExprAsync(rhsExpr, ctx);
        const ok = evalSingleCompare(op, left, right, rhsExpr.span || span);
        if (!ok) {
          if (options?.captureDetail) {
            options.detail = {
              left: renderValue(left),
              right: renderValue(right),
            };
          }
          return false;
        }
        left = right;
      }
      return true;
    }
    case "if_else": {
      const cond = await evalExprAsync(expr.cond, ctx);
      return cond ? await evalExprAsync(expr.then, ctx, options) : await evalExprAsync(expr.otherwise, ctx, options);
    }
    case "comp": {
      const ctxs = [];
      await evalCompClausesAsync(expr.clauses, 0, ctx, span, ctxs);
      if (expr.kind === "list" || expr.kind === "gen") {
        const out = [];
        for (const itemCtx of ctxs) out.push(await evalExprAsync(expr.elt, itemCtx));
        return out;
      }
      if (expr.kind === "set") {
        const out = [];
        for (const itemCtx of ctxs) out.push(await evalExprAsync(expr.elt, itemCtx));
        return makeSet(out);
      }
      if (expr.kind === "map") {
        const entries = [];
        for (const itemCtx of ctxs) {
          entries.push([await evalExprAsync(expr.elt, itemCtx), await evalExprAsync(expr.value, itemCtx)]);
        }
        return makeMap(entries);
      }
      throw new WritEvalError(`Unknown comprehension kind '${expr.kind}'`, span);
    }
    case "is": {
      const val = await evalExprAsync(expr.operand, ctx);
      return isVariant(val) && val.tag === expr.variant.name;
    }
    case "attr": {
      const obj = await evalExprAsync(expr.obj, ctx);
      return evalExpr(
        { id: expr.id, span, e: "attr", obj: { id: 0, span, e: "name", name: "__o" }, name: expr.name },
        { ...ctx, locals: { ...(ctx.locals || {}), __o: obj } }
      );
    }
    case "index": {
      const obj = await evalExprAsync(expr.obj, ctx);
      const idx = await evalExprAsync(expr.index, ctx);
      return evalExpr(
        {
          id: expr.id,
          span,
          e: "index",
          obj: { id: 0, span, e: "name", name: "__o" },
          index: { id: 0, span, e: "name", name: "__i" },
        },
        { ...ctx, locals: { ...(ctx.locals || {}), __o: obj, __i: idx } }
      );
    }
    case "slice": {
      const obj = await evalExprAsync(expr.obj, ctx);
      const loVal = expr.lo ? await evalExprAsync(expr.lo, ctx) : null;
      const hiVal = expr.hi ? await evalExprAsync(expr.hi, ctx) : null;
      return evalExpr(
        {
          id: expr.id,
          span,
          e: "slice",
          obj: { id: 0, span, e: "name", name: "__o" },
          lo: expr.lo ? { id: 0, span, e: "name", name: "__lo" } : null,
          hi: expr.hi ? { id: 0, span, e: "name", name: "__hi" } : null,
        },
        { ...ctx, locals: { ...(ctx.locals || {}), __o: obj, __lo: loVal, __hi: hiVal } }
      );
    }
    case "call": {
      if (expr.func.e === "name" && expr.func.name === "old") {
        if (expr.args.length !== 1) throw new WritEvalError("old() expects exactly 1 argument", span);
        const oldParams = {};
        if (ctx.params) {
          for (const [k, v] of Object.entries(ctx.params)) {
            if (isWritObj(v, "port_view")) oldParams[k] = { ...v, state: v.oldState };
            else if (ctx.oldParams && Object.prototype.hasOwnProperty.call(ctx.oldParams, k)) oldParams[k] = ctx.oldParams[k];
            else oldParams[k] = v;
          }
        }
        return await evalExprAsync(expr.args[0].value, { ...ctx, params: oldParams });
      }

      // Lazy short-circuiting for all(gen) and any(gen) when generator body calls a contract fn
      if (
        expr.func.e === "name" &&
        (expr.func.name === "all" || expr.func.name === "any") &&
        expr.args.length === 1 &&
        !expr.args[0].name &&
        expr.args[0].value.e === "comp"
      ) {
        const comp = expr.args[0].value;
        const ctxs = [];
        await evalCompClausesAsync(comp.clauses, 0, ctx, span, ctxs);
        const isAll = expr.func.name === "all";
        for (const itemCtx of ctxs) {
          const val = await evalExprAsync(comp.elt, itemCtx);
          if (isAll && !val) return false;
          if (!isAll && val) return true;
        }
        return isAll;
      }

      if (expr.func.e === "attr") {
        const obj = await evalExprAsync(expr.func.obj, ctx);
        const methodName = expr.func.name.name;
        const posArgs = [];
        const kwArgs = {};
        for (const a of expr.args) {
          const val = await evalExprAsync(a.value, ctx);
          if (a.name) kwArgs[a.name.name] = val;
          else posArgs.push(val);
        }
        return evalMethodCall(obj, methodName, posArgs, kwArgs, span);
      }

      const callee = await evalExprAsync(expr.func, ctx);
      const posArgs = [];
      const kwArgs = {};
      for (const a of expr.args) {
        const val = await evalExprAsync(a.value, ctx);
        if (a.name) kwArgs[a.name.name] = val;
        else posArgs.push(val);
      }

      if (isWritObj(callee, "fn_ref")) {
        return await ctx.fnCaller(callee.name, posArgs, kwArgs, span);
      }
      if (isWritObj(callee, "def_ref")) {
        return await callDefAsync(callee.name, posArgs, kwArgs, ctx, span);
      }
      if (isWritObj(callee, "builtin")) {
        if (callee.name === "fold") {
          const stepRef = posArgs[0];
          if (!isWritObj(stepRef, "def_ref")) throw new WritEvalError("fold() first argument must name a def", span);
          let acc = posArgs[1];
          for (const item of toIterable(posArgs[2], span)) {
            acc = await callDefAsync(stepRef.name, [acc, item], null, ctx, span);
          }
          return acc;
        }
        if (callee.name === "scan") {
          const stepRef = posArgs[0];
          if (!isWritObj(stepRef, "def_ref")) throw new WritEvalError("scan() first argument must name a def", span);
          let acc = posArgs[1];
          const out = [];
          for (const item of toIterable(posArgs[2], span)) {
            acc = await callDefAsync(stepRef.name, [acc, item], null, ctx, span);
            out.push(acc);
          }
          return out;
        }
        return evalBuiltinCall(callee.name, posArgs, kwArgs, ctx, span);
      }
      if (isWritObj(callee, "record_ctor") || isWritObj(callee, "variant_ctor") || isWritObj(callee, "port_ctor")) {
        // Re-use sync constructor logic with pre-evaluated args
        const locals = { ...(ctx.locals || {}), __callee: callee };
        const fakeArgs = [];
        let idx = 0;
        for (const v of posArgs) {
          const k = `__p${idx++}`;
          locals[k] = v;
          fakeArgs.push({ name: null, value: { id: 0, span, e: "name", name: k } });
        }
        for (const [kw, v] of Object.entries(kwArgs)) {
          const k = `__k${idx++}`;
          locals[k] = v;
          fakeArgs.push({ name: { name: kw, span }, value: { id: 0, span, e: "name", name: k } });
        }
        return evalExpr(
          { id: expr.id, span, e: "call", func: { id: 0, span, e: "name", name: "__callee" }, args: fakeArgs },
          { ...ctx, locals }
        );
      }
      throw new WritEvalError(`Object of type ${typeLabel(callee)} is not callable`, span);
    }
    default:
      return evalExpr(expr, ctx, options);
  }
}
