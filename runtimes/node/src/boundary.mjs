// Boundary conversions between internal Writ values and JS/TS values,
// shape validation (V_SHAPE), input mutation checks (V_INPUT_MUTATED),
// and mutable aliasing checks (V_ALIASED).

import { evalExpr } from "./eval.mjs";
import { makeMap, makeRecord, makeSet, makeTuple, makeVariant } from "./values.mjs";

export function snakeToCamel(name) {
  return name.replace(/_([a-z0-9])/g, (_, ch) => ch.toUpperCase());
}

export function mapIdentifier(name, naming) {
  if (naming === "camel" || naming === "camelcase") {
    return snakeToCamel(name);
  }
  return name;
}

export function isPlainObject(v) {
  if (v === null || typeof v !== "object" || Array.isArray(v)) return false;
  if (v instanceof Set || v instanceof Map || v instanceof Date || v instanceof RegExp || ArrayBuffer.isView(v)) {
    return false;
  }
  const proto = Object.getPrototypeOf(v);
  return proto === Object.prototype || proto === null;
}

export function isStringBaseType(typeExpr, ir, seen = new Set()) {
  if (!typeExpr) return false;
  if (typeExpr.t === "refined") return isStringBaseType(typeExpr.base, ir, seen);
  if (typeExpr.t === "named") {
    const name = typeExpr.name.name;
    if (name === "str") return true;
    if (seen.has(name)) return false;
    const td = ir?.types?.[name];
    if (td && td.body.kind === "alias") {
      seen.add(name);
      return isStringBaseType(td.body.ty, ir, seen);
    }
  }
  return false;
}

export function isPortType(typeExpr, ir) {
  return typeExpr?.t === "named" && Boolean(ir?.ports?.[typeExpr.name.name]);
}

export function enumHasFields(enumDecl) {
  return enumDecl.variants.some((v) => v.fields && v.fields.length > 0);
}

function setPlainProp(obj, key, val) {
  if (key === "__proto__") {
    Object.defineProperty(obj, "__proto__", {
      value: val,
      enumerable: true,
      writable: true,
      configurable: true,
    });
  } else {
    obj[key] = val;
  }
}

export function writToJs(val, typeExpr, ir, naming) {
  if (!typeExpr) return null;
  switch (typeExpr.t) {
    case "optional":
      if (val === null) return null;
      return writToJs(val, typeExpr.inner, ir, naming);
    case "refined":
      return writToJs(val, typeExpr.base, ir, naming);
    case "tuple":
      return val.items.map((item, i) => writToJs(item, typeExpr.items[i], ir, naming));
    case "named": {
      const name = typeExpr.name.name;
      switch (name) {
        case "int": {
          const n = Number(val);
          if (!Number.isSafeInteger(n)) {
            throw new RangeError(`int value ${val} exceeds JS safe integer range`);
          }
          return n;
        }
        case "float":
        case "str":
        case "bool":
          return val;
        case "none":
          return null;
        case "list":
          return val.map((item) => writToJs(item, typeExpr.args[0], ir, naming));
        case "set":
          return new Set(val.items.map((item) => writToJs(item, typeExpr.args[0], ir, naming)));
        case "map": {
          const [keyTy, valTy] = typeExpr.args;
          if (isStringBaseType(keyTy, ir)) {
            const obj = {};
            for (const [k, v] of val.entries) {
              setPlainProp(obj, k, writToJs(v, valTy, ir, naming));
            }
            return obj;
          }
          const m = new Map();
          for (const [k, v] of val.entries) {
            m.set(writToJs(k, keyTy, ir, naming), writToJs(v, valTy, ir, naming));
          }
          return m;
        }
        default: {
          const td = ir?.types?.[name];
          if (td) {
            if (td.body.kind === "alias") {
              return writToJs(val, td.body.ty, ir, naming);
            }
            if (td.body.kind === "record") {
              const obj = {};
              for (const f of td.body.fields) {
                const fName = f.name.name;
                const jsKey = mapIdentifier(fName, naming);
                setPlainProp(obj, jsKey, writToJs(val.fields[fName], f.ty, ir, naming));
              }
              return obj;
            }
          }
          const ed = ir?.enums?.[name];
          if (ed) {
            if (!enumHasFields(ed)) {
              return val.tag;
            }
            const variantDecl = ed.variants.find((v) => v.name.name === val.tag);
            const obj = { tag: val.tag };
            if (variantDecl && variantDecl.fields) {
              for (const f of variantDecl.fields) {
                const fName = f.name.name;
                const jsKey = mapIdentifier(fName, naming);
                setPlainProp(obj, jsKey, writToJs(val.fields[fName], f.ty, ir, naming));
              }
            }
            return obj;
          }
          return val;
        }
      }
    }
    default:
      return val;
  }
}

export function jsToWritChecked(jsVal, typeExpr, ir, naming, evalCtx, path = "result") {
  if (!typeExpr) {
    if (jsVal === null || jsVal === undefined) return { ok: true, value: null };
    return { ok: false, reason: `${path}: expected none (null/undefined), got ${typeof jsVal}` };
  }
  switch (typeExpr.t) {
    case "optional": {
      if (jsVal === null || jsVal === undefined) return { ok: true, value: null };
      return jsToWritChecked(jsVal, typeExpr.inner, ir, naming, evalCtx, path);
    }
    case "refined": {
      const baseRes = jsToWritChecked(jsVal, typeExpr.base, ir, naming, evalCtx, path);
      if (!baseRes.ok) return baseRes;
      const predCtx = {
        ...evalCtx,
        locals: { ...(evalCtx.locals || {}), it: baseRes.value },
      };
      const holds = evalExpr(typeExpr.pred, predCtx);
      if (!holds) {
        return { ok: false, reason: `${path}: failed type refinement` };
      }
      return baseRes;
    }
    case "tuple": {
      if (!Array.isArray(jsVal)) {
        return { ok: false, reason: `${path}: expected tuple (array), got ${typeof jsVal}` };
      }
      if (jsVal.length !== typeExpr.items.length) {
        return {
          ok: false,
          reason: `${path}: expected tuple of length ${typeExpr.items.length}, got ${jsVal.length}`,
        };
      }
      const items = [];
      for (let i = 0; i < typeExpr.items.length; i++) {
        const res = jsToWritChecked(jsVal[i], typeExpr.items[i], ir, naming, evalCtx, `${path}[${i}]`);
        if (!res.ok) return res;
        items.push(res.value);
      }
      return { ok: true, value: makeTuple(items) };
    }
    case "named": {
      const name = typeExpr.name.name;
      switch (name) {
        case "int": {
          if (typeof jsVal !== "number" || !Number.isFinite(jsVal) || !Number.isInteger(jsVal)) {
            return {
              ok: false,
              reason: `${path}: expected integer number for int, got ${typeof jsVal === "number" ? String(jsVal) : typeof jsVal}`,
            };
          }
          return { ok: true, value: BigInt(jsVal) };
        }
        case "float": {
          if (typeof jsVal !== "number") {
            return { ok: false, reason: `${path}: expected number for float, got ${typeof jsVal}` };
          }
          return { ok: true, value: jsVal };
        }
        case "str": {
          if (typeof jsVal !== "string") {
            return { ok: false, reason: `${path}: expected string for str, got ${typeof jsVal}` };
          }
          return { ok: true, value: jsVal };
        }
        case "bool": {
          if (typeof jsVal !== "boolean") {
            return { ok: false, reason: `${path}: expected boolean for bool, got ${typeof jsVal}` };
          }
          return { ok: true, value: jsVal };
        }
        case "none": {
          if (jsVal !== null && jsVal !== undefined) {
            return { ok: false, reason: `${path}: expected none (null/undefined), got ${typeof jsVal}` };
          }
          return { ok: true, value: null };
        }
        case "list": {
          if (!Array.isArray(jsVal)) {
            return { ok: false, reason: `${path}: expected array for list, got ${typeof jsVal}` };
          }
          const items = [];
          const elemTy = typeExpr.args[0];
          for (let i = 0; i < jsVal.length; i++) {
            const res = jsToWritChecked(jsVal[i], elemTy, ir, naming, evalCtx, `${path}[${i}]`);
            if (!res.ok) return res;
            items.push(res.value);
          }
          return { ok: true, value: items };
        }
        case "set": {
          if (!(jsVal instanceof Set)) {
            return { ok: false, reason: `${path}: expected Set for set, got ${typeof jsVal}` };
          }
          const items = [];
          const elemTy = typeExpr.args[0];
          let i = 0;
          for (const elem of jsVal) {
            const res = jsToWritChecked(elem, elemTy, ir, naming, evalCtx, `${path}{${i++}}`);
            if (!res.ok) return res;
            items.push(res.value);
          }
          return { ok: true, value: makeSet(items) };
        }
        case "map": {
          const [keyTy, valTy] = typeExpr.args;
          if (isStringBaseType(keyTy, ir)) {
            if (!isPlainObject(jsVal)) {
              return { ok: false, reason: `${path}: expected plain object for str-keyed map` };
            }
            const entries = [];
            for (const key of Object.keys(jsVal)) {
              const kRes = jsToWritChecked(key, keyTy, ir, naming, evalCtx, `${path}.key(${JSON.stringify(key)})`);
              if (!kRes.ok) return kRes;
              const vRes = jsToWritChecked(jsVal[key], valTy, ir, naming, evalCtx, `${path}[${JSON.stringify(key)}]`);
              if (!vRes.ok) return vRes;
              entries.push([kRes.value, vRes.value]);
            }
            return { ok: true, value: makeMap(entries) };
          }
          if (!(jsVal instanceof Map)) {
            return { ok: false, reason: `${path}: expected Map for non-str-keyed map` };
          }
          const entries = [];
          for (const [k, v] of jsVal.entries()) {
            const kRes = jsToWritChecked(k, keyTy, ir, naming, evalCtx, `${path}.key`);
            if (!kRes.ok) return kRes;
            const vRes = jsToWritChecked(v, valTy, ir, naming, evalCtx, `${path}.value`);
            if (!vRes.ok) return vRes;
            entries.push([kRes.value, vRes.value]);
          }
          return { ok: true, value: makeMap(entries) };
        }
        default: {
          const td = ir?.types?.[name];
          if (td) {
            if (td.body.kind === "alias") {
              return jsToWritChecked(jsVal, td.body.ty, ir, naming, evalCtx, path);
            }
            if (td.body.kind === "record") {
              if (!isPlainObject(jsVal)) {
                return { ok: false, reason: `${path}: expected plain object for record ${name}` };
              }
              const expectedJsKeys = new Set();
              const fields = {};
              for (const f of td.body.fields) {
                const fName = f.name.name;
                const jsKey = mapIdentifier(fName, naming);
                expectedJsKeys.add(jsKey);
                if (!Object.prototype.hasOwnProperty.call(jsVal, jsKey)) {
                  return { ok: false, reason: `${path}: missing field '${jsKey}' for record ${name}` };
                }
                const fRes = jsToWritChecked(jsVal[jsKey], f.ty, ir, naming, evalCtx, `${path}.${jsKey}`);
                if (!fRes.ok) return fRes;
                fields[fName] = fRes.value;
              }
              for (const k of Object.keys(jsVal)) {
                if (!expectedJsKeys.has(k)) {
                  return { ok: false, reason: `${path}: unexpected extra field '${k}' for record ${name}` };
                }
              }
              const rec = makeRecord(name, fields);
              if (td.body.invariant) {
                const invCtx = {
                  ...evalCtx,
                  locals: { ...(evalCtx.locals || {}), it: rec },
                };
                if (!evalExpr(td.body.invariant, invCtx)) {
                  return { ok: false, reason: `${path}: record ${name} failed invariant` };
                }
              }
              return { ok: true, value: rec };
            }
          }
          const ed = ir?.enums?.[name];
          if (ed) {
            if (!enumHasFields(ed)) {
              if (typeof jsVal !== "string") {
                return { ok: false, reason: `${path}: expected string variant for enum ${name}` };
              }
              const vDecl = ed.variants.find((v) => v.name.name === jsVal);
              if (!vDecl) {
                return { ok: false, reason: `${path}: '${jsVal}' is not a variant of enum ${name}` };
              }
              return { ok: true, value: makeVariant(name, vDecl.name.name, null) };
            }
            if (!isPlainObject(jsVal) || typeof jsVal.tag !== "string") {
              return { ok: false, reason: `${path}: expected tagged object for enum ${name}` };
            }
            const vDecl = ed.variants.find((v) => v.name.name === jsVal.tag);
            if (!vDecl) {
              return { ok: false, reason: `${path}: unknown tag '${jsVal.tag}' for enum ${name}` };
            }
            if (!vDecl.fields || vDecl.fields.length === 0) {
              const keys = Object.keys(jsVal);
              if (keys.length !== 1) {
                return { ok: false, reason: `${path}: unexpected fields on unit variant ${vDecl.name.name}` };
              }
              return { ok: true, value: makeVariant(name, vDecl.name.name, null) };
            }
            const expectedKeys = new Set(["tag"]);
            const fields = {};
            for (const f of vDecl.fields) {
              const fName = f.name.name;
              const jsKey = mapIdentifier(fName, naming);
              expectedKeys.add(jsKey);
              if (!Object.prototype.hasOwnProperty.call(jsVal, jsKey)) {
                return { ok: false, reason: `${path}: missing field '${jsKey}' for variant ${vDecl.name.name}` };
              }
              const fRes = jsToWritChecked(jsVal[jsKey], f.ty, ir, naming, evalCtx, `${path}.${jsKey}`);
              if (!fRes.ok) return fRes;
              fields[fName] = fRes.value;
            }
            for (const k of Object.keys(jsVal)) {
              if (!expectedKeys.has(k)) {
                return { ok: false, reason: `${path}: unexpected field '${k}' for variant ${vDecl.name.name}` };
              }
            }
            return { ok: true, value: makeVariant(name, vDecl.name.name, fields) };
          }
          return { ok: false, reason: `${path}: unknown type '${name}'` };
        }
      }
    }
    default:
      return { ok: false, reason: `${path}: unsupported type expression` };
  }
}

export function extractErrorVariant(thrown, variantName, ir, naming, evalCtx) {
  const enumName = ir.variants?.[variantName];
  const enumDecl = enumName ? ir.enums?.[enumName] : null;
  const variantDecl = enumDecl?.variants?.find((v) => v.name.name === variantName);
  if (!variantDecl || !variantDecl.fields || variantDecl.fields.length === 0) {
    return { ok: true, value: makeVariant(enumName || null, variantName, null) };
  }
  const fields = {};
  for (const f of variantDecl.fields) {
    const fName = f.name.name;
    const jsKey = mapIdentifier(fName, naming);
    if (!(jsKey in thrown)) {
      return { ok: false, reason: `raised error ${variantName} is missing field '${jsKey}'` };
    }
    const res = jsToWritChecked(thrown[jsKey], f.ty, ir, naming, evalCtx, `error.${jsKey}`);
    if (!res.ok) return res;
    fields[fName] = res.value;
  }
  return { ok: true, value: makeVariant(enumName || null, variantName, fields) };
}

// Deep structural snapshot of JS values for V_INPUT_MUTATED detection.
export function snapshotJs(val, ancestors = new WeakSet()) {
  if (val === null || typeof val !== "object") {
    return { k: "prim", v: val };
  }
  if (ancestors.has(val)) return { k: "cycle" };
  ancestors.add(val);
  try {
    if (Array.isArray(val)) {
      return { k: "array", items: val.map((x) => snapshotJs(x, ancestors)) };
    }
    if (val instanceof Set) {
      return { k: "set", items: Array.from(val).map((x) => snapshotJs(x, ancestors)) };
    }
    if (val instanceof Map) {
      return {
        k: "map",
        entries: Array.from(val.entries()).map(([k, v]) => [snapshotJs(k, ancestors), snapshotJs(v, ancestors)]),
      };
    }
    const keys = Object.keys(val);
    const entries = keys.map((k) => [k, snapshotJs(val[k], ancestors)]);
    return { k: "object", entries };
  } finally {
    ancestors.delete(val);
  }
}

export function jsMatchesSnapshot(val, snap, ancestors = new WeakSet()) {
  if (snap.k === "cycle") return true;
  if (snap.k === "prim") {
    return Object.is(val, snap.v);
  }
  if (val === null || typeof val !== "object") return false;
  if (ancestors.has(val)) return false;
  ancestors.add(val);
  try {
    if (snap.k === "array") {
      if (!Array.isArray(val) || val.length !== snap.items.length) return false;
      for (let i = 0; i < snap.items.length; i++) {
        if (!jsMatchesSnapshot(val[i], snap.items[i], ancestors)) return false;
      }
      return true;
    }
    if (snap.k === "set") {
      if (!(val instanceof Set) || val.size !== snap.items.length) return false;
      const arr = Array.from(val);
      for (let i = 0; i < snap.items.length; i++) {
        if (!jsMatchesSnapshot(arr[i], snap.items[i], ancestors)) return false;
      }
      return true;
    }
    if (snap.k === "map") {
      if (!(val instanceof Map) || val.size !== snap.entries.length) return false;
      const entries = Array.from(val.entries());
      for (let i = 0; i < snap.entries.length; i++) {
        if (!jsMatchesSnapshot(entries[i][0], snap.entries[i][0], ancestors)) return false;
        if (!jsMatchesSnapshot(entries[i][1], snap.entries[i][1], ancestors)) return false;
      }
      return true;
    }
    if (snap.k === "object") {
      if (Array.isArray(val) || val instanceof Set || val instanceof Map) return false;
      const keys = Object.keys(val);
      if (keys.length !== snap.entries.length) return false;
      for (let i = 0; i < snap.entries.length; i++) {
        const [k, vSnap] = snap.entries[i];
        if (!Object.prototype.hasOwnProperty.call(val, k)) return false;
        if (!jsMatchesSnapshot(val[k], vSnap, ancestors)) return false;
      }
      return true;
    }
    return false;
  } finally {
    ancestors.delete(val);
  }
}

// Collect mutable object references (list, map, set, record, field-carrying enum)
// walking through tuples without treating the tuple container itself as mutable.
export function collectMutableRefs(val, typeExpr, ir, naming, out = new Set(), visited = new WeakSet()) {
  if (val === null || typeof val !== "object") return out;
  if (visited.has(val)) return out;
  visited.add(val);

  if (!typeExpr) {
    if (Array.isArray(val) || val instanceof Set || val instanceof Map || isPlainObject(val)) {
      out.add(val);
      if (Array.isArray(val)) {
        for (const x of val) collectMutableRefs(x, null, ir, naming, out, visited);
      } else if (val instanceof Set) {
        for (const x of val) collectMutableRefs(x, null, ir, naming, out, visited);
      } else if (val instanceof Map) {
        for (const [k, v] of val.entries()) {
          collectMutableRefs(k, null, ir, naming, out, visited);
          collectMutableRefs(v, null, ir, naming, out, visited);
        }
      } else {
        for (const v of Object.values(val)) collectMutableRefs(v, null, ir, naming, out, visited);
      }
    }
    return out;
  }

  switch (typeExpr.t) {
    case "optional":
      return collectMutableRefs(val, typeExpr.inner, ir, naming, out, visited);
    case "refined":
      return collectMutableRefs(val, typeExpr.base, ir, naming, out, visited);
    case "tuple":
      if (Array.isArray(val)) {
        for (let i = 0; i < Math.min(val.length, typeExpr.items.length); i++) {
          collectMutableRefs(val[i], typeExpr.items[i], ir, naming, out, visited);
        }
      }
      return out;
    case "named": {
      const name = typeExpr.name.name;
      if (name === "list") {
        out.add(val);
        if (Array.isArray(val)) {
          for (const x of val) collectMutableRefs(x, typeExpr.args[0], ir, naming, out, visited);
        }
        return out;
      }
      if (name === "set") {
        out.add(val);
        if (val instanceof Set) {
          for (const x of val) collectMutableRefs(x, typeExpr.args[0], ir, naming, out, visited);
        }
        return out;
      }
      if (name === "map") {
        out.add(val);
        const [kTy, vTy] = typeExpr.args;
        if (val instanceof Map) {
          for (const [k, v] of val.entries()) {
            collectMutableRefs(k, kTy, ir, naming, out, visited);
            collectMutableRefs(v, vTy, ir, naming, out, visited);
          }
        } else if (isPlainObject(val)) {
          for (const v of Object.values(val)) {
            collectMutableRefs(v, vTy, ir, naming, out, visited);
          }
        }
        return out;
      }
      const td = ir?.types?.[name];
      if (td) {
        if (td.body.kind === "alias") {
          visited.delete(val);
          return collectMutableRefs(val, td.body.ty, ir, naming, out, visited);
        }
        if (td.body.kind === "record") {
          out.add(val);
          if (isPlainObject(val)) {
            for (const f of td.body.fields) {
              const jsKey = mapIdentifier(f.name.name, naming);
              if (Object.prototype.hasOwnProperty.call(val, jsKey)) {
                collectMutableRefs(val[jsKey], f.ty, ir, naming, out, visited);
              }
            }
          }
          return out;
        }
      }
      const ed = ir?.enums?.[name];
      if (ed && enumHasFields(ed) && isPlainObject(val)) {
        out.add(val);
        const vDecl = ed.variants.find((v) => v.name.name === val.tag);
        if (vDecl && vDecl.fields) {
          for (const f of vDecl.fields) {
            const jsKey = mapIdentifier(f.name.name, naming);
            if (Object.prototype.hasOwnProperty.call(val, jsKey)) {
              collectMutableRefs(val[jsKey], f.ty, ir, naming, out, visited);
            }
          }
        }
        return out;
      }
      return out;
    }
    default:
      return out;
  }
}

export function hasAliasedMutableRef(argRefs, resultVal, resultType, ir, naming) {
  if (argRefs.size === 0) return false;
  const resultRefs = collectMutableRefs(resultVal, resultType, ir, naming);
  for (const ref of resultRefs) {
    if (argRefs.has(ref)) return true;
  }
  return false;
}
