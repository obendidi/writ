// Concise AST builders matching crates/writ-syntax/src/ast.rs serde shapes exactly.

let nextExprId = 1;

export function resetExprIds() {
  nextExprId = 1;
}

export function sp(line = 1, col = 1, start = 0, end = 0) {
  return { start, end, line, col };
}

export function id(name, span = sp()) {
  return { name, span };
}

export function expr(kind, span = sp()) {
  return { id: nextExprId++, span, ...kind };
}

export const eInt = (v, span) => expr({ e: "int", value: String(v) }, span);
export const eFloat = (v, span) => expr({ e: "float", value: v }, span);
export const eStr = (v, span) => expr({ e: "str", value: v }, span);
export const eFStr = (parts, span) => expr({ e: "f_str", parts }, span);
export const fLit = (text) => ({ p: "lit", text });
export const fExpr = (ex) => ({ p: "expr", expr: ex });
export const eBool = (v, span) => expr({ e: "bool", value: v }, span);
export const eNone = (span) => expr({ e: "none" }, span);
export const eName = (name, span) => expr({ e: "name", name }, span);
export const eList = (items, span) => expr({ e: "list", items }, span);
export const eSet = (items, span) => expr({ e: "set", items }, span);
export const eMap = (entries, span) =>
  expr({ e: "map", entries: entries.map(([key, value]) => ({ key, value })) }, span);
export const eTuple = (items, span) => expr({ e: "tuple", items }, span);
export const arg = (value, name = null) => ({ name: name ? id(name) : null, value });
export const eCall = (func, args = [], span) =>
  expr({ e: "call", func, args: args.map((a) => (a && "value" in a && "name" in a ? a : arg(a))) }, span);
export const eAttr = (obj, name, span) => expr({ e: "attr", obj, name: id(name) }, span);
export const eIndex = (obj, index, span) => expr({ e: "index", obj, index }, span);
export const eSlice = (obj, lo = null, hi = null, span) => expr({ e: "slice", obj, lo, hi }, span);
export const eUnary = (op, operand, span) => expr({ e: "unary", op, operand }, span);
export const eBin = (op, left, right, span) => expr({ e: "binary", op, left, right }, span);
export const eCmp = (first, rest, span) => expr({ e: "compare", first, rest }, span);
export const eIf = (cond, then, otherwise, span) => expr({ e: "if_else", cond, then, otherwise }, span);
export const eComp = (kind, elt, clauses, value = null, span) =>
  expr({ e: "comp", kind, elt, value, clauses }, span);
export const compClause = (target, iter, conds = []) => ({
  target: Array.isArray(target) ? { k: "tuple", names: target.map((n) => id(n)) } : { k: "name", name: id(target) },
  iter,
  conds,
});
export const eIs = (operand, variant, span) => expr({ e: "is", operand, variant: id(variant) }, span);

export const tNamed = (name, args = [], span = sp()) => ({ t: "named", name: id(name, span), args, span });
export const tTuple = (items, span = sp()) => ({ t: "tuple", items, span });
export const tOpt = (inner, span = sp()) => ({ t: "optional", inner, span });
export const tRefined = (base, pred, span = sp()) => ({ t: "refined", base, pred, span });

export const field = (name, ty, span = sp()) => ({ name: id(name, span), ty, span });
export const param = (name, ty, mutable = false, span = sp()) => ({ name: id(name, span), ty, mutable, span });
export const sAssign = (target, value, span = sp()) => ({ s: "assign", target: id(target, span), value, span });
export const sReturn = (value, span = sp()) => ({ s: "return", value, span });
export const block = (stmts, span = sp()) => ({ stmts, span });
