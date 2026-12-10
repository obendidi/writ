// Typed JSON wire codec between the referee parent process and the isolated subject child process.
//
// Captures JS intrinsics at module load time (before any user code is imported in the subject)
// and enforces strict size, depth, and node-count limits on both sides.

export const MAX_WIRE_BYTES = 16 * 1024 * 1024; // 16 MiB per framed IPC message
export const MAX_WIRE_DEPTH = 64;
export const MAX_WIRE_NODES = 100_000;
export const MAX_WIRE_STR_LEN = 1_000_000;

// Capture intrinsics eagerly so hostile code in the subject cannot tamper with serialization.
const _ArrayIsArray = Array.isArray;
const _ObjectKeys = Object.keys;
const _ObjectGetPrototypeOf = Object.getPrototypeOf;
const _ObjectPrototype = Object.prototype;
const _ObjectDefineProperty = Object.defineProperty;
const _ObjectHasOwn = Object.hasOwn;
const _NumberIsFinite = Number.isFinite;
const _NumberIsNaN = Number.isNaN;
const _ObjectIs = Object.is;
const _Set = Set;
const _Map = Map;
const _Date = Date;
const _RegExp = RegExp;
const _ArrayBufferIsView = ArrayBuffer.isView;
const _SetHas = Set.prototype.has;
const _SetAdd = Set.prototype.add;
const _SetDelete = Set.prototype.delete;
const _SetForEach = Set.prototype.forEach;
const _MapForEach = Map.prototype.forEach;
const _ReflectApply = Reflect.apply;
const _Error = Error;
const _String = String;
const _BigInt = BigInt;
const _BigIntToString = BigInt.prototype.toString;
const _StringSlice = String.prototype.slice;
const _JSONStringify = JSON.stringify;
const _JSONParse = JSON.parse;

// Intrinsic JSON serializer for protocol frames and wire payloads: never consults `.toJSON()`
// on objects or prototypes, so patching Object.prototype.toJSON cannot forge or alter frames.
export function safeJsonStringify(val) {
  function ser(v) {
    if (v === null) return "null";
    const t = typeof v;
    if (t === "boolean") return v ? "true" : "false";
    if (t === "number") return _NumberIsFinite(v) ? _String(v) : "null";
    if (t === "string") return _JSONStringify(v);
    if (_ArrayIsArray(v)) {
      let out = "[";
      for (let i = 0; i < v.length; i++) {
        if (i > 0) out += ",";
        const item = v[i];
        out += item === undefined ? "null" : ser(item);
      }
      return out + "]";
    }
    if (t === "object") {
      const keys = _ObjectKeys(v);
      let out = "{";
      let first = true;
      for (let i = 0; i < keys.length; i++) {
        const k = keys[i];
        const pv = v[k];
        if (pv === undefined) continue;
        if (!first) out += ",";
        first = false;
        out += _JSONStringify(k) + ":" + ser(pv);
      }
      return out + "}";
    }
    return "null";
  }
  return ser(val);
}

export const capturedJsonStringify = safeJsonStringify;
export const capturedJsonParse = _JSONParse;

function isPlainObjectSafe(v) {
  if (v === null || typeof v !== "object" || _ArrayIsArray(v)) return false;
  if (v instanceof _Set || v instanceof _Map || v instanceof _Date || v instanceof _RegExp || _ArrayBufferIsView(v)) {
    return false;
  }
  const proto = _ObjectGetPrototypeOf(v);
  return proto === _ObjectPrototype || proto === null;
}

export function encodeWire(val, state = null) {
  const st = state || { nodes: 0, ancestors: new _Set() };

  function enc(v, depth) {
    if (++st.nodes > MAX_WIRE_NODES) {
      return { $w: "limit", reason: "nodes" };
    }
    if (depth > MAX_WIRE_DEPTH) {
      return { $w: "limit", reason: "depth" };
    }
    if (v === null) return null;
    if (v === undefined) return { $w: "undef" };

    const t = typeof v;
    if (t === "boolean") return v;
    if (t === "string") {
      if (v.length > MAX_WIRE_STR_LEN) {
        return { $w: "limit", reason: "string_size" };
      }
      return v;
    }
    if (t === "number") {
      if (_NumberIsNaN(v)) return { $w: "num", v: "NaN" };
      if (!_NumberIsFinite(v)) return { $w: "num", v: v > 0 ? "Inf" : "-Inf" };
      if (_ObjectIs(v, -0)) return { $w: "num", v: "-0" };
      return v;
    }
    if (t === "bigint") {
      return { $w: "bigint", v: _ReflectApply(_BigIntToString, v, []) };
    }
    if (t !== "object") {
      return { $w: "other", tag: t };
    }

    if (_ReflectApply(_SetHas, st.ancestors, [v])) {
      return { $w: "limit", reason: "cycle" };
    }
    _ReflectApply(_SetAdd, st.ancestors, [v]);
    try {
      if (_ArrayIsArray(v)) {
        const len = v.length;
        const out = new Array(len);
        for (let i = 0; i < len; i++) {
          out[i] = enc(v[i], depth + 1);
        }
        return out;
      }
      if (v instanceof _Set) {
        const items = [];
        _ReflectApply(_SetForEach, v, [
          (item) => {
            items[items.length] = enc(item, depth + 1);
          },
        ]);
        return { $w: "set", items };
      }
      if (v instanceof _Map) {
        const entries = [];
        _ReflectApply(_MapForEach, v, [
          (mv, mk) => {
            entries[entries.length] = [enc(mk, depth + 1), enc(mv, depth + 1)];
          },
        ]);
        return { $w: "map", entries };
      }
      if (isPlainObjectSafe(v)) {
        const keys = _ObjectKeys(v);
        const entries = [];
        for (let i = 0; i < keys.length; i++) {
          const k = keys[i];
          if (k.length > MAX_WIRE_STR_LEN) {
            return { $w: "limit", reason: "string_size" };
          }
          entries[entries.length] = [k, enc(v[k], depth + 1)];
        }
        return { $w: "obj", entries };
      }
      let tag = "object";
      try {
        const ctor = _ObjectGetPrototypeOf(v)?.constructor?.name;
        if (typeof ctor === "string" && ctor.length > 0 && ctor.length <= 64) {
          tag = ctor;
        }
      } catch {
        // Ignore
      }
      return { $w: "other", tag };
    } finally {
      _ReflectApply(_SetDelete, st.ancestors, [v]);
    }
  }

  return enc(val, 0);
}

export function encodeThrown(err) {
  let message = "error";
  try {
    if (err instanceof _Error) {
      message = `${err.name}: ${err.message}`;
    } else if (typeof err === "string") {
      message = err;
    } else {
      message = _String(err);
    }
  } catch {
    message = "unprintable error";
  }
  if (message.length > 4096) {
    message = _ReflectApply(_StringSlice, message, [0, 4096]) + "...";
  }

  let code = null;
  let fields = null;
  if (err !== null && typeof err === "object") {
    try {
      if (typeof err.code === "string" && err.code.length <= 256) {
        code = err.code;
        const keys = _ObjectKeys(err);
        const entries = [];
        const st = { nodes: 0, ancestors: new _Set() };
        for (let i = 0; i < keys.length; i++) {
          const k = keys[i];
          if (k === "code" || k === "stack" || k === "message" || k === "name") continue;
          entries[entries.length] = [k, encodeWire(err[k], st)];
        }
        fields = entries;
      }
    } catch {
      code = null;
    }
  }

  return { code, fields, message };
}

export class WireProtocolError extends Error {
  constructor(message) {
    super(message);
    this.name = "WireProtocolError";
  }
}

export class WireLimitError extends Error {
  constructor(reason) {
    super(`value exceeded wire limit (${reason})`);
    this.name = "WireLimitError";
    this.reason = reason;
  }
}

function setPlainPropSafe(obj, key, val) {
  if (key === "__proto__") {
    _ObjectDefineProperty(obj, "__proto__", {
      value: val,
      enumerable: true,
      writable: true,
      configurable: true,
    });
  } else {
    obj[key] = val;
  }
}

// Decode a wire value into a live JS value.
// When `untrusted` is true (referee decoding data from the subject), strictly validate
// tags, structure, depth, node count, and string lengths.
export function decodeWire(wireVal, { untrusted = false } = {}) {
  let nodes = 0;

  function dec(v, depth) {
    if (++nodes > MAX_WIRE_NODES) {
      throw new WireLimitError("nodes");
    }
    if (depth > MAX_WIRE_DEPTH) {
      throw new WireLimitError("depth");
    }
    if (v === null || typeof v === "boolean") return v;
    if (typeof v === "string") {
      if (v.length > MAX_WIRE_STR_LEN) {
        throw new WireLimitError("string_size");
      }
      return v;
    }
    if (typeof v === "number") {
      return v;
    }
    if (_ArrayIsArray(v)) {
      const out = new Array(v.length);
      for (let i = 0; i < v.length; i++) {
        out[i] = dec(v[i], depth + 1);
      }
      return out;
    }
    if (typeof v === "object") {
      if (!_ObjectHasOwn(v, "$w") || typeof v.$w !== "string") {
        if (untrusted) {
          throw new WireProtocolError("untagged object in wire payload");
        }
        return v;
      }
      switch (v.$w) {
        case "undef":
          return undefined;
        case "num":
          if (v.v === "NaN") return NaN;
          if (v.v === "Inf") return Infinity;
          if (v.v === "-Inf") return -Infinity;
          if (v.v === "-0") return -0;
          throw new WireProtocolError(`invalid num tag: ${v.v}`);
        case "bigint":
          if (typeof v.v !== "string" || !/^-?\d+$/.test(v.v)) {
            throw new WireProtocolError("invalid bigint wire value");
          }
          return _BigInt(v.v);
        case "set": {
          if (!_ArrayIsArray(v.items)) throw new WireProtocolError("invalid set wire value");
          const s = new _Set();
          for (let i = 0; i < v.items.length; i++) {
            s.add(dec(v.items[i], depth + 1));
          }
          return s;
        }
        case "map": {
          if (!_ArrayIsArray(v.entries)) throw new WireProtocolError("invalid map wire value");
          const m = new _Map();
          for (let i = 0; i < v.entries.length; i++) {
            const pair = v.entries[i];
            if (!_ArrayIsArray(pair) || pair.length !== 2) {
              throw new WireProtocolError("invalid map entry in wire value");
            }
            m.set(dec(pair[0], depth + 1), dec(pair[1], depth + 1));
          }
          return m;
        }
        case "obj": {
          if (!_ArrayIsArray(v.entries)) throw new WireProtocolError("invalid obj wire value");
          const obj = {};
          for (let i = 0; i < v.entries.length; i++) {
            const pair = v.entries[i];
            if (!_ArrayIsArray(pair) || pair.length !== 2 || typeof pair[0] !== "string") {
              throw new WireProtocolError("invalid obj entry in wire value");
            }
            if (pair[0].length > MAX_WIRE_STR_LEN) {
              throw new WireLimitError("string_size");
            }
            setPlainPropSafe(obj, pair[0], dec(pair[1], depth + 1));
          }
          return obj;
        }
        case "other":
          // Non-plain object (Date, RegExp, Promise, Function, class instance) — always fails V_SHAPE.
          return new NonPlainPlaceholder(typeof v.tag === "string" ? v.tag : "object");
        case "limit":
          throw new WireLimitError(typeof v.reason === "string" ? v.reason : "limit");
        default:
          throw new WireProtocolError(`unknown wire tag: ${v.$w}`);
      }
    }
    throw new WireProtocolError(`unexpected wire value type: ${typeof v}`);
  }

  return dec(wireVal, 0);
}

export class NonPlainPlaceholder {
  constructor(tag) {
    this.tag = tag;
  }
}
