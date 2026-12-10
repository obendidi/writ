// Render Writ values, expressions, and call signatures into canonical Writ syntax.

import { writCmp, writEq } from "./values.mjs";

export function renderString(str) {
  let out = '"';
  for (let i = 0; i < str.length; i++) {
    const cp = str.codePointAt(i);
    if (cp > 0xffff) i++;
    if (cp === 0x22) {
      out += '\\"';
    } else if (cp === 0x5c) {
      out += "\\\\";
    } else if (cp === 0x0a) {
      out += "\\n";
    } else if (cp === 0x09) {
      out += "\\t";
    } else if (cp === 0x0d) {
      out += "\\r";
    } else if (cp < 0x20 || cp === 0x7f || (cp >= 0xd800 && cp <= 0xdfff)) {
      out += `\\u{${cp.toString(16)}}`;
    } else {
      out += String.fromCodePoint(cp);
    }
  }
  out += '"';
  return out;
}

export function renderFloat(n) {
  if (Number.isNaN(n)) return "nan";
  if (n === Infinity) return "inf";
  if (n === -Infinity) return "-inf";
  if (Object.is(n, -0)) return "-0.0";
  const s = String(n);
  if (!s.includes(".") && !s.includes("e") && !s.includes("E")) {
    return `${s}.0`;
  }
  return s;
}

export function renderValue(v) {
  if (v === null || v === undefined) return "none";
  if (typeof v === "boolean") return v ? "true" : "false";
  if (typeof v === "bigint") return v.toString();
  if (typeof v === "number") return renderFloat(v);
  if (typeof v === "string") return renderString(v);
  if (Array.isArray(v)) {
    return `[${v.map(renderValue).join(", ")}]`;
  }
  if (typeof v === "object") {
    switch (v.$writ) {
      case "tuple": {
        if (v.items.length === 0) return "()";
        if (v.items.length === 1) return `(${renderValue(v.items[0])},)`;
        return `(${v.items.map(renderValue).join(", ")})`;
      }
      case "set": {
        if (v.items.length === 0) return "set()";
        const sorted = [...v.items].sort((a, b) => {
          try {
            const c = writCmp(a, b);
            if (!Number.isNaN(c) && c !== 0) return c;
          } catch {
            // Fall through to rendered comparison for heterogeneous elements
          }
          const ra = renderValue(a);
          const rb = renderValue(b);
          return ra < rb ? -1 : ra > rb ? 1 : 0;
        });
        return `{${sorted.map(renderValue).join(", ")}}`;
      }
      case "map": {
        if (v.entries.length === 0) return "{}";
        const parts = v.entries.map(([k, val]) => `${renderValue(k)}: ${renderValue(val)}`);
        return `{${parts.join(", ")}}`;
      }
      case "record": {
        const pairs = Object.entries(v.fields).map(([k, val]) => `${k}=${renderValue(val)}`);
        if (v.type) {
          return `${v.type}(${pairs.join(", ")})`;
        }
        const mapPairs = Object.entries(v.fields).map(([k, val]) => `${renderString(k)}: ${renderValue(val)}`);
        return `{${mapPairs.join(", ")}}`;
      }
      case "variant": {
        if (v.fields === null || Object.keys(v.fields).length === 0) {
          return v.tag;
        }
        const pairs = Object.entries(v.fields).map(([k, val]) => `${k}=${renderValue(val)}`);
        return `${v.tag}(${pairs.join(", ")})`;
      }
      case "range": {
        if (v.step === 1n) {
          return v.start === 0n ? `range(${v.stop})` : `range(${v.start}, ${v.stop})`;
        }
        return `range(${v.start}, ${v.stop}, ${v.step})`;
      }
      default:
        break;
    }
  }
  return String(v);
}

export function renderRawJsValue(v, depth = 0) {
  if (depth > 4) return "...";
  if (v === null) return "none";
  if (v === undefined) return "undefined";
  if (typeof v === "boolean") return v ? "true" : "false";
  if (typeof v === "bigint") return v.toString();
  if (typeof v === "number") return Number.isInteger(v) ? String(v) : renderFloat(v);
  if (typeof v === "string") return renderString(v);
  if (Array.isArray(v)) {
    return `[${v.map((x) => renderRawJsValue(x, depth + 1)).join(", ")}]`;
  }
  if (v instanceof Set) {
    if (v.size === 0) return "set()";
    return `{${Array.from(v).map((x) => renderRawJsValue(x, depth + 1)).join(", ")}}`;
  }
  if (v instanceof Map) {
    if (v.size === 0) return "{}";
    return `{${Array.from(v.entries()).map(([k, val]) => `${renderRawJsValue(k, depth + 1)}: ${renderRawJsValue(val, depth + 1)}`).join(", ")}}`;
  }
  if (typeof v === "object" && v.constructor && v.constructor.name === "NonPlainPlaceholder") {
    return `<${v.tag}>`;
  }
  if (typeof v === "object") {
    const entries = Object.entries(v).map(([k, val]) => `${renderString(k)}: ${renderRawJsValue(val, depth + 1)}`);
    return `{${entries.join(", ")}}`;
  }
  return String(v);
}

export function renderPortCall(paramName, methodName, writArgs) {
  return `${paramName}.${methodName}(${writArgs.map(renderValue).join(", ")})`;
}

export function renderCall(fnName, nonPortArgs, portRenderSpecs = []) {
  const parts = nonPortArgs.map(renderValue);
  for (const spec of portRenderSpecs) {
    const kwParts = [];
    for (const [k, val] of Object.entries(spec.overrides)) {
      kwParts.push(`${k}=${renderValue(val)}`);
    }
    if (kwParts.length > 0) {
      parts.push(`${spec.paramName}=${spec.portType}(${kwParts.join(", ")})`);
    }
  }
  return `${fnName}(${parts.join(", ")})`;
}

export function computePortRenderSpecs(fnDecl, portConfigs, portResults, ir) {
  const specs = [];
  for (const param of fnDecl.params) {
    if (param.ty.t !== "named") continue;
    const portType = param.ty.name.name;
    const portDecl = ir.ports?.[portType];
    if (!portDecl) continue;
    const pName = param.name.name;
    const cfg = portConfigs[pName];
    const res = portResults?.[pName];
    if (!cfg) continue;

    const overrides = {};
    // Include initial state variables that differ from default state
    if (cfg.initialState && cfg.defaultState) {
      for (const sv of portDecl.state) {
        const sName = sv.name.name;
        if (!writEq(cfg.initialState[sName], cfg.defaultState[sName])) {
          overrides[sName] = cfg.initialState[sName];
        }
      }
    }
    // Include source method return sequences that were actually observed and differ from zero values
    if (res && res.methods) {
      for (const m of portDecl.methods) {
        if (!m.ret || m.body) continue;
        const mName = m.name.name;
        const observedReturns = res.methods[mName]?.returns || [];
        if (observedReturns.length > 0) {
          const z = cfg.defaultSourceZeros?.[mName];
          const allZero = observedReturns.every((r) => writEq(r, z));
          if (!allZero) {
            overrides[mName] = observedReturns;
          }
        }
      }
    }
    if (Object.keys(overrides).length > 0) {
      specs.push({ paramName: pName, portType, overrides });
    }
  }
  return specs;
}

const BIN_OP_SYM = {
  add: "+",
  sub: "-",
  mul: "*",
  div: "/",
  floor_div: "//",
  mod: "%",
  pow: "**",
  and: "and",
  or: "or",
  implies: "implies",
  bit_or: "|",
  bit_and: "&",
};

const CMP_OP_SYM = {
  eq: "==",
  ne: "!=",
  lt: "<",
  le: "<=",
  gt: ">",
  ge: ">=",
  in: "in",
  not_in: "not in",
};

function renderTarget(t) {
  if (t.k === "name") return t.name.name;
  return t.names.map((n) => n.name).join(", ");
}

function renderClauses(clauses) {
  return clauses
    .map((c) => {
      let s = `for ${renderTarget(c.target)} in ${renderExpr(c.iter)}`;
      for (const cond of c.conds) {
        s += ` if ${renderExpr(cond)}`;
      }
      return s;
    })
    .join(" ");
}

export function renderExpr(expr) {
  if (!expr) return "";
  switch (expr.e) {
    case "int":
      return expr.value;
    case "float":
      return renderFloat(expr.value);
    case "str":
      return renderString(expr.value);
    case "f_str": {
      let s = 'f"';
      for (const part of expr.parts) {
        if (part.p === "lit") {
          s += renderString(part.text).slice(1, -1);
        } else {
          s += `{${renderExpr(part.expr)}}`;
        }
      }
      return `${s}"`;
    }
    case "bool":
      return expr.value ? "true" : "false";
    case "none":
      return "none";
    case "name":
      return expr.name;
    case "list":
      return `[${expr.items.map(renderExpr).join(", ")}]`;
    case "set":
      if (expr.items.length === 0) return "set()";
      return `{${expr.items.map(renderExpr).join(", ")}}`;
    case "map":
      return `{${expr.entries.map((e) => `${renderExpr(e.key)}: ${renderExpr(e.value)}`).join(", ")}}`;
    case "tuple":
      if (expr.items.length === 0) return "()";
      if (expr.items.length === 1) return `(${renderExpr(expr.items[0])},)`;
      return `(${expr.items.map(renderExpr).join(", ")})`;
    case "call": {
      const args = expr.args.map((a) => (a.name ? `${a.name.name}=${renderExpr(a.value)}` : renderExpr(a.value)));
      return `${renderExpr(expr.func)}(${args.join(", ")})`;
    }
    case "attr":
      return `${renderExpr(expr.obj)}.${expr.name.name}`;
    case "index":
      return `${renderExpr(expr.obj)}[${renderExpr(expr.index)}]`;
    case "slice": {
      const lo = expr.lo ? renderExpr(expr.lo) : "";
      const hi = expr.hi ? renderExpr(expr.hi) : "";
      return `${renderExpr(expr.obj)}[${lo}:${hi}]`;
    }
    case "unary":
      if (expr.op === "not") return `not ${renderExpr(expr.operand)}`;
      return `-${renderExpr(expr.operand)}`;
    case "binary":
      return `${renderExpr(expr.left)} ${BIN_OP_SYM[expr.op] || expr.op} ${renderExpr(expr.right)}`;
    case "compare": {
      let s = renderExpr(expr.first);
      for (const [op, rhs] of expr.rest) {
        s += ` ${CMP_OP_SYM[op] || op} ${renderExpr(rhs)}`;
      }
      return s;
    }
    case "if_else":
      return `${renderExpr(expr.then)} if ${renderExpr(expr.cond)} else ${renderExpr(expr.otherwise)}`;
    case "comp": {
      const cl = renderClauses(expr.clauses);
      if (expr.kind === "list") return `[${renderExpr(expr.elt)} ${cl}]`;
      if (expr.kind === "set") return `{${renderExpr(expr.elt)} ${cl}}`;
      if (expr.kind === "map") return `{${renderExpr(expr.elt)}: ${renderExpr(expr.value)} ${cl}}`;
      return `${renderExpr(expr.elt)} ${cl}`;
    }
    case "is":
      return `${renderExpr(expr.operand)} is ${expr.variant.name}`;
    default:
      return "";
  }
}

export function sliceClauseText(sourceBytes, span, expr) {
  if (sourceBytes && span && typeof span.start === "number" && typeof span.end === "number" && span.end > span.start && span.end <= sourceBytes.length) {
    return sourceBytes.subarray(span.start, span.end).toString("utf8").trim();
  }
  return renderExpr(expr);
}
