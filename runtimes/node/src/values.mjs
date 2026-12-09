// Internal canonical representation and Python-semantics value operations for Writ.
//
// Types in Writ's internal model:
// - int:     BigInt
// - float:   number
// - str:     string
// - bool:    boolean
// - none:    null
// - list:    Array
// - tuple:   { $writ: "tuple", items: Array }
// - set:     { $writ: "set", items: Array }        (structurally deduplicated)
// - map:     { $writ: "map", entries: Array<[k,v]> } (structurally unique keys, insertion order)
// - record:  { $writ: "record", type: string|null, fields: Object } (contract snake_case keys)
// - variant: { $writ: "variant", enum: string|null, tag: string, fields: Object|null }
// - range:   { $writ: "range", start: BigInt, stop: BigInt, step: BigInt }

const SURROGATE_RE = /[\uD800-\uDFFF]/;

export function hasSurrogates(str) {
  return SURROGATE_RE.test(str);
}

export function strToCodePoints(str) {
  return Array.from(str);
}

export function strLen(str) {
  if (!SURROGATE_RE.test(str)) return str.length;
  let count = 0;
  for (let i = 0; i < str.length; i++) {
    const code = str.charCodeAt(i);
    if (code >= 0xd800 && code <= 0xdbff && i + 1 < str.length) {
      const next = str.charCodeAt(i + 1);
      if (next >= 0xdc00 && next <= 0xdfff) i++;
    }
    count++;
  }
  return count;
}

export function isWritObj(v, tag) {
  return v !== null && typeof v === "object" && v.$writ === tag;
}

export function isList(v) {
  return Array.isArray(v);
}

export function isTuple(v) {
  return isWritObj(v, "tuple");
}

export function isSet(v) {
  return isWritObj(v, "set");
}

export function isMap(v) {
  return isWritObj(v, "map");
}

export function isRecord(v) {
  return isWritObj(v, "record");
}

export function isVariant(v) {
  return isWritObj(v, "variant");
}

export function isRange(v) {
  return isWritObj(v, "range");
}

export function makeTuple(items) {
  return { $writ: "tuple", items: Array.from(items) };
}

export function makeSet(items) {
  const unique = [];
  for (const item of items) {
    if (!unique.some((existing) => writEq(existing, item))) {
      unique.push(item);
    }
  }
  return { $writ: "set", items: unique };
}

export function makeMap(entries) {
  const result = [];
  for (const [k, v] of entries) {
    const idx = result.findIndex(([ek]) => writEq(ek, k));
    if (idx >= 0) {
      result[idx] = [k, v];
    } else {
      result.push([k, v]);
    }
  }
  return { $writ: "map", entries: result };
}

export function makeRecord(type, fields) {
  return { $writ: "record", type, fields: { ...fields } };
}

export function makeVariant(enumName, tag, fields = null) {
  return {
    $writ: "variant",
    enum: enumName,
    tag,
    fields: fields === null ? null : { ...fields },
  };
}

export function makeRange(start, stop, step = 1n) {
  if (step === 0n) {
    throw new RangeError("range() arg 3 must not be zero");
  }
  return { $writ: "range", start, stop, step };
}

export function rangeLength(r) {
  const { start, stop, step } = r;
  if (step > 0n) {
    if (start >= stop) return 0n;
    return (stop - start - 1n) / step + 1n;
  } else {
    if (start <= stop) return 0n;
    return (start - stop - 1n) / -step + 1n;
  }
}

export function rangeContains(r, val) {
  let n;
  if (typeof val === "bigint") {
    n = val;
  } else if (typeof val === "number") {
    if (!Number.isFinite(val) || !Number.isInteger(val)) return false;
    n = BigInt(val);
  } else {
    return false;
  }
  const { start, stop, step } = r;
  if (step > 0n) {
    if (n < start || n >= stop) return false;
    return (n - start) % step === 0n;
  } else {
    if (n > start || n <= stop) return false;
    return (start - n) % -step === 0n;
  }
}

export function rangeAt(r, index) {
  const len = rangeLength(r);
  let i = index < 0n ? len + index : index;
  if (i < 0n || i >= len) {
    throw new RangeError("range object index out of range");
  }
  return r.start + i * r.step;
}

export function* iterateRange(r) {
  const len = rangeLength(r);
  let cur = r.start;
  for (let i = 0n; i < len; i++) {
    yield cur;
    cur += r.step;
  }
}

export function mapHas(m, key) {
  return m.entries.some(([k]) => writEq(k, key));
}

export function mapGet(m, key) {
  for (const [k, v] of m.entries) {
    if (writEq(k, key)) return { found: true, value: v };
  }
  return { found: false, value: null };
}

export function mapMerge(m1, m2) {
  const entries = m1.entries.map(([k, v]) => [k, v]);
  for (const [k, v] of m2.entries) {
    const idx = entries.findIndex(([ek]) => writEq(ek, k));
    if (idx >= 0) {
      entries[idx] = [k, v];
    } else {
      entries.push([k, v]);
    }
  }
  return { $writ: "map", entries };
}

export function setHas(s, item) {
  return s.items.some((x) => writEq(x, item));
}

export function setUnion(s1, s2) {
  const items = [...s1.items];
  for (const x of s2.items) {
    if (!items.some((e) => writEq(e, x))) {
      items.push(x);
    }
  }
  return { $writ: "set", items };
}

export function setIntersect(s1, s2) {
  const items = s1.items.filter((x) => setHas(s2, x));
  return { $writ: "set", items };
}

export function setDiff(s1, s2) {
  const items = s1.items.filter((x) => !setHas(s2, x));
  return { $writ: "set", items };
}

export function setIsSubset(s1, s2) {
  if (s1.items.length > s2.items.length) return false;
  return s1.items.every((x) => setHas(s2, x));
}

function eqBigIntNumber(big, num) {
  if (!Number.isFinite(num) || !Number.isInteger(num)) return false;
  return BigInt(num) === big;
}

function cmpBigIntNumber(big, num) {
  if (Number.isNaN(num)) return NaN;
  if (num === Infinity) return -1;
  if (num === -Infinity) return 1;
  const fl = BigInt(Math.floor(num));
  if (big < fl) return -1;
  if (big > fl) return 1;
  return Number.isInteger(num) ? 0 : -1;
}

function cmpStringsCodePoint(a, b) {
  if (a === b) return 0;
  if (!SURROGATE_RE.test(a) && !SURROGATE_RE.test(b)) {
    return a < b ? -1 : 1;
  }
  let i = 0;
  let j = 0;
  while (i < a.length && j < b.length) {
    const ca = a.codePointAt(i);
    const cb = b.codePointAt(j);
    if (ca !== cb) return ca < cb ? -1 : 1;
    i += ca > 0xffff ? 2 : 1;
    j += cb > 0xffff ? 2 : 1;
  }
  if (i < a.length) return 1;
  if (j < b.length) return -1;
  return 0;
}

export function writEq(a, b) {
  if (a === b) {
    // NaN !== NaN already handled by === returning false
    return true;
  }
  if (a === null || b === null) return false;
  const ta = typeof a;
  const tb = typeof b;

  if (ta === "bigint" && tb === "number") return eqBigIntNumber(a, b);
  if (ta === "number" && tb === "bigint") return eqBigIntNumber(b, a);
  if (ta !== "object" || tb !== "object") return false;

  if (Array.isArray(a)) {
    if (!Array.isArray(b) || a.length !== b.length) return false;
    for (let i = 0; i < a.length; i++) {
      if (!writEq(a[i], b[i])) return false;
    }
    return true;
  }
  if (Array.isArray(b)) return false;

  if (a.$writ !== b.$writ) return false;

  switch (a.$writ) {
    case "tuple": {
      if (a.items.length !== b.items.length) return false;
      for (let i = 0; i < a.items.length; i++) {
        if (!writEq(a.items[i], b.items[i])) return false;
      }
      return true;
    }
    case "set": {
      if (a.items.length !== b.items.length) return false;
      return a.items.every((x) => setHas(b, x));
    }
    case "map": {
      if (a.entries.length !== b.entries.length) return false;
      for (const [k, v] of a.entries) {
        const res = mapGet(b, k);
        if (!res.found || !writEq(v, res.value)) return false;
      }
      return true;
    }
    case "record": {
      if (a.type !== null && b.type !== null && a.type !== b.type) return false;
      const keysA = Object.keys(a.fields);
      const keysB = Object.keys(b.fields);
      if (keysA.length !== keysB.length) return false;
      for (const k of keysA) {
        if (!Object.prototype.hasOwnProperty.call(b.fields, k)) return false;
        if (!writEq(a.fields[k], b.fields[k])) return false;
      }
      return true;
    }
    case "variant": {
      if (a.tag !== b.tag) return false;
      if (a.enum !== null && b.enum !== null && a.enum !== b.enum) return false;
      if (a.fields === null && b.fields === null) return true;
      if (a.fields === null || b.fields === null) return false;
      const keysA = Object.keys(a.fields);
      const keysB = Object.keys(b.fields);
      if (keysA.length !== keysB.length) return false;
      for (const k of keysA) {
        if (!Object.prototype.hasOwnProperty.call(b.fields, k)) return false;
        if (!writEq(a.fields[k], b.fields[k])) return false;
      }
      return true;
    }
    case "range": {
      const lenA = rangeLength(a);
      const lenB = rangeLength(b);
      if (lenA !== lenB) return false;
      if (lenA === 0n) return true;
      if (a.start !== b.start) return false;
      if (lenA === 1n) return true;
      return a.step === b.step;
    }
    default:
      return false;
  }
}

export function writCmp(a, b) {
  const ta = typeof a;
  const tb = typeof b;

  if (ta === "bigint" && tb === "bigint") {
    return a < b ? -1 : a > b ? 1 : 0;
  }
  if (ta === "number" && tb === "number") {
    if (Number.isNaN(a) || Number.isNaN(b)) return NaN;
    return a < b ? -1 : a > b ? 1 : 0;
  }
  if (ta === "bigint" && tb === "number") return cmpBigIntNumber(a, b);
  if (ta === "number" && tb === "bigint") return -cmpBigIntNumber(b, a);
  if (ta === "string" && tb === "string") return cmpStringsCodePoint(a, b);
  if (ta === "boolean" && tb === "boolean") return a === b ? 0 : a ? 1 : -1;

  if (Array.isArray(a) && Array.isArray(b)) {
    const n = Math.min(a.length, b.length);
    for (let i = 0; i < n; i++) {
      const c = writCmp(a[i], b[i]);
      if (Number.isNaN(c) || c !== 0) return c;
    }
    return a.length < b.length ? -1 : a.length > b.length ? 1 : 0;
  }

  if (isTuple(a) && isTuple(b)) {
    const n = Math.min(a.items.length, b.items.length);
    for (let i = 0; i < n; i++) {
      const c = writCmp(a.items[i], b.items[i]);
      if (Number.isNaN(c) || c !== 0) return c;
    }
    return a.items.length < b.items.length ? -1 : a.items.length > b.items.length ? 1 : 0;
  }

  throw new TypeError(`Cannot order values of types ${typeLabel(a)} and ${typeLabel(b)}`);
}

export function typeLabel(v) {
  if (v === null) return "none";
  if (Array.isArray(v)) return "list";
  if (typeof v === "object" && v.$writ) {
    if (v.$writ === "record" && v.type) return v.type;
    if (v.$writ === "variant") return v.enum || v.tag;
    return v.$writ;
  }
  if (typeof v === "bigint") return "int";
  if (typeof v === "number") return "float";
  if (typeof v === "string") return "str";
  if (typeof v === "boolean") return "bool";
  return typeof v;
}

export function cloneWritValue(v) {
  if (v === null || typeof v !== "object") return v;
  if (Array.isArray(v)) return v.map(cloneWritValue);
  switch (v.$writ) {
    case "tuple":
      return { $writ: "tuple", items: v.items.map(cloneWritValue) };
    case "set":
      return { $writ: "set", items: v.items.map(cloneWritValue) };
    case "map":
      return { $writ: "map", entries: v.entries.map(([k, val]) => [cloneWritValue(k), cloneWritValue(val)]) };
    case "record": {
      const fields = {};
      for (const [k, val] of Object.entries(v.fields)) {
        fields[k] = cloneWritValue(val);
      }
      return { $writ: "record", type: v.type, fields };
    }
    case "variant": {
      if (v.fields === null) return { $writ: "variant", enum: v.enum, tag: v.tag, fields: null };
      const fields = {};
      for (const [k, val] of Object.entries(v.fields)) {
        fields[k] = cloneWritValue(val);
      }
      return { $writ: "variant", enum: v.enum, tag: v.tag, fields };
    }
    case "range":
      return { $writ: "range", start: v.start, stop: v.stop, step: v.step };
    default:
      return v;
  }
}

export function zeroValue(typeExpr, ir) {
  if (!typeExpr) return null;
  switch (typeExpr.t) {
    case "optional":
      return null;
    case "refined":
      return zeroValue(typeExpr.base, ir);
    case "tuple":
      return makeTuple(typeExpr.items.map((it) => zeroValue(it, ir)));
    case "named": {
      const name = typeExpr.name.name;
      switch (name) {
        case "bool":
          return false;
        case "int":
          return 0n;
        case "float":
          return 0.0;
        case "str":
          return "";
        case "none":
          return null;
        case "list":
          return [];
        case "set":
          return makeSet([]);
        case "map":
          return makeMap([]);
        default: {
          const td = ir?.types?.[name];
          if (td) {
            if (td.body.kind === "alias") {
              return zeroValue(td.body.ty, ir);
            }
            if (td.body.kind === "record") {
              const fields = {};
              for (const f of td.body.fields) {
                fields[f.name.name] = zeroValue(f.ty, ir);
              }
              return makeRecord(name, fields);
            }
          }
          const ed = ir?.enums?.[name];
          if (ed && ed.variants.length > 0) {
            const v0 = ed.variants[0];
            if (!v0.fields || v0.fields.length === 0) {
              return makeVariant(name, v0.name.name, null);
            }
            const fields = {};
            for (const f of v0.fields) {
              fields[f.name.name] = zeroValue(f.ty, ir);
            }
            return makeVariant(name, v0.name.name, fields);
          }
          return null;
        }
      }
    }
    default:
      return null;
  }
}
