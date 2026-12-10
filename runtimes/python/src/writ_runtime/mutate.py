"""Mutants of the bound implementation module, built with `ast`.

Mutants are grouped into sites. A token site holds one single-token edit (`<` to `<=`, a constant
+-1, a removed call, ...). A convention site holds the alternatives a careful engineer would ask about at
one place in the code, each with a human label:

- rounding: `a // b`, `int(x)`, `round(x[, n])`, `math.floor/ceil/trunc(x)` and `decimal.ROUND_*`
  under floor, ceiling, truncation, half up, half away from zero, and half to even;
- ranges: both ends of `a <= x <= b` (or `x >= a and x <= b`) inclusive or exclusive;
- order: `sorted(...)` against input order and descending order; a returned list sorted or reversed;
- normalization: a string parameter stripped and/or lowercased on entry;
- sequencing: adjacent statements swapped, two loops over the same items merged into one pass, or one
  checking-and-applying loop split into a checking pass and an applying pass.
"""

from __future__ import annotations

import ast
import contextlib
import copy
import decimal
import io
import types

from . import ambient, conventions

_CMP_SWAPS = {
    ast.Lt: [ast.LtE],
    ast.LtE: [ast.Lt],
    ast.Gt: [ast.GtE],
    ast.GtE: [ast.Gt],
    ast.Eq: [ast.NotEq],
    ast.NotEq: [ast.Eq],
    ast.In: [ast.NotIn],
    ast.NotIn: [ast.In],
    ast.Is: [ast.IsNot],
    ast.IsNot: [ast.Is],
}
_BIN_SWAPS = {
    ast.Add: [ast.Sub],
    ast.Sub: [ast.Add],
    ast.Mult: [ast.FloorDiv],
    ast.FloorDiv: [ast.Mult],
    ast.Div: [ast.Mult],
    ast.Mod: [ast.FloorDiv],
    ast.Pow: [ast.Mult],
}
_SYM = {
    ast.Lt: "<",
    ast.LtE: "<=",
    ast.Gt: ">",
    ast.GtE: ">=",
    ast.Eq: "==",
    ast.NotEq: "!=",
    ast.In: "in",
    ast.NotIn: "not in",
    ast.Is: "is",
    ast.IsNot: "is not",
    ast.Add: "+",
    ast.Sub: "-",
    ast.Mult: "*",
    ast.FloorDiv: "//",
    ast.Div: "/",
    ast.Mod: "%",
    ast.Pow: "**",
    ast.And: "and",
    ast.Or: "or",
}
_INT_ORIGINAL = {"int": "trunc", "round": "half_even", "floor": "floor", "ceil": "ceil", "trunc": "trunc"}
_CONV = "_writ_conv"
_DECIMAL = "_writ_decimal"


class Mutant:
    """One alternative at one site. `label` names the alternative; `site_label` names the original."""

    __slots__ = ("index", "node_index", "op", "line", "desc", "site", "family", "label", "site_label", "subject")

    def __init__(self, index, node_index, op, line, desc, site, family=None, label=None, site_label=None, subject=""):
        self.index = index
        self.node_index = node_index
        self.op = op
        self.line = line
        self.desc = desc
        self.site = site
        self.family = family
        self.label = label or desc
        self.site_label = site_label
        self.subject = subject


class Context:
    """What the contract says about the module's functions (by implementation name)."""

    def __init__(self, list_returning: set[str] | None = None, str_params: dict[str, list[str]] | None = None):
        self.list_returning = list_returning or set()
        self.str_params = str_params or {}


def _callee(call: ast.Call) -> str:
    f = call.func
    if isinstance(f, ast.Attribute):
        return f.attr
    if isinstance(f, ast.Name):
        return f.id
    return "call"


def _src(node: ast.AST, limit: int = 60) -> str:
    try:
        text = ast.unparse(node)
    except Exception:  # noqa: BLE001
        return "..."
    return text if len(text) <= limit else text[: limit - 3] + "..."


def _skip_nodes(tree: ast.Module) -> set[int]:
    """Nodes never mutated: imports, docstrings, `if __name__ == "__main__":` blocks, annotations."""
    skip: set[int] = set()

    def mark(n):
        for x in ast.walk(n):
            skip.add(id(x))

    for node in ast.walk(tree):
        if isinstance(node, (ast.Import, ast.ImportFrom)):
            mark(node)
        elif isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef, ast.Module)):
            body = node.body
            if body and _is_docstring(body[0]):
                mark(body[0])
            if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
                for a in node.args.args + node.args.kwonlyargs + node.args.posonlyargs:
                    if a.annotation is not None:
                        mark(a.annotation)
                if node.returns is not None:
                    mark(node.returns)
                for d in node.args.defaults + [d for d in node.args.kw_defaults if d is not None]:
                    mark(d)
                for d in node.decorator_list:
                    mark(d)
        elif isinstance(node, ast.AnnAssign):
            mark(node.annotation)
        elif isinstance(node, ast.If):
            t = node.test
            if isinstance(t, ast.Compare) and isinstance(t.left, ast.Name) and t.left.id == "__name__":
                mark(node)
    return skip


def _is_docstring(stmt) -> bool:
    return isinstance(stmt, ast.Expr) and isinstance(stmt.value, ast.Constant) and isinstance(stmt.value.value, str)


def _module_names(tree: ast.Module) -> set[str]:
    names = set()
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            for a in node.names:
                names.add((a.asname or a.name).split(".")[0])
        elif isinstance(node, ast.ImportFrom):
            for a in node.names:
                names.add(a.asname or a.name)
    return names


def _math_names(tree: ast.Module) -> tuple[set[str], dict[str, str]]:
    """Names bound to the `math` module, and names imported from it (`from math import floor`)."""
    modules, functions = set(), {}
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            for a in node.names:
                if a.name == "math":
                    modules.add(a.asname or "math")
        elif isinstance(node, ast.ImportFrom) and node.module == "math":
            for a in node.names:
                if a.name in ("floor", "ceil", "trunc"):
                    functions[a.asname or a.name] = a.name
    return modules, functions


def _rounding_call(node: ast.Call, math_mods: set[str], math_funcs: dict[str, str]) -> str | None:
    """The rounding convention of `int(x)`, `round(x[, n])`, `math.floor(x)`, ..., or None."""
    if node.keywords or not node.args or any(isinstance(a, ast.Starred) for a in node.args):
        return None
    f = node.func
    if isinstance(f, ast.Name):
        if f.id == "int" and len(node.args) == 1:
            return "int"
        if f.id == "round" and len(node.args) in (1, 2):
            return "round"
        if f.id in math_funcs and len(node.args) == 1:
            return math_funcs[f.id]
    if (
        isinstance(f, ast.Attribute)
        and isinstance(f.value, ast.Name)
        and f.value.id in math_mods
        and f.attr in ("floor", "ceil", "trunc")
        and len(node.args) == 1
    ):
        return f.attr
    return None


def _blocks(node: ast.AST):
    """(field, statements) for every statement list directly owned by `node`."""
    for field in ("body", "orelse", "finalbody"):
        stmts = getattr(node, field, None)
        if isinstance(stmts, list) and stmts and isinstance(stmts[0], ast.stmt):
            yield field, stmts


def _contains(node: ast.AST, kinds) -> bool:
    return any(isinstance(n, kinds) for n in ast.walk(node))


def _is_check(stmt) -> bool:
    """An `if` that raises: input validation."""
    return isinstance(stmt, ast.If) and _contains(stmt, ast.Raise)


def _orderable(stmt) -> bool:
    return isinstance(stmt, (ast.For, ast.While, ast.If, ast.With, ast.Try)) or (
        isinstance(stmt, ast.Expr) and isinstance(stmt.value, ast.Call)
    )


def _effectful(stmt) -> bool:
    return _contains(stmt, ast.Raise) or any(
        isinstance(n, ast.Expr) and isinstance(n.value, ast.Call) for n in ast.walk(stmt)
    )


def _span(stmt) -> str:
    end = getattr(stmt, "end_lineno", stmt.lineno)
    return f"{stmt.lineno}" if end == stmt.lineno else f"{stmt.lineno}-{end}"


def enumerate_mutants(source: str, context: Context | None = None) -> list[Mutant]:
    ctx = context or Context()
    tree = ast.parse(source)
    skip = _skip_nodes(tree)
    modules = _module_names(tree)
    math_mods, math_funcs = _math_names(tree)
    out: list[Mutant] = []
    enclosing: dict[int, str] = {}
    for fn in ast.walk(tree):
        if isinstance(fn, (ast.FunctionDef, ast.AsyncFunctionDef)):
            for n in ast.walk(fn):
                enclosing.setdefault(id(n), fn.name)

    def add(i, op, line, desc, site=None, family=None, label=None, site_label=None, subject=""):
        out.append(Mutant(len(out), i, op, line, desc, site or f"tok:{len(out)}", family, label, site_label, subject))

    for i, node in enumerate(ast.walk(tree)):
        if id(node) in skip:
            continue
        line = getattr(node, "lineno", 0)

        # ---- single-token edits ----------------------------------------------------------------
        if isinstance(node, ast.Compare):
            for k, op in enumerate(node.ops):
                for new in _CMP_SWAPS.get(type(op), []):
                    add(i, ("cmp", k, new), line, f"`{_SYM[type(op)]}` changed to `{_SYM[new]}`")
        elif isinstance(node, (ast.BinOp, ast.AugAssign)):
            for new in _BIN_SWAPS.get(type(node.op), []):
                add(i, ("bin", new), line, f"`{_SYM[type(node.op)]}` changed to `{_SYM[new]}`")
        elif isinstance(node, ast.BoolOp):
            new = ast.Or if isinstance(node.op, ast.And) else ast.And
            add(i, ("bool", new), line, f"`{_SYM[type(node.op)]}` changed to `{_SYM[new]}`")
        elif isinstance(node, ast.Constant) and type(node.value) is int:
            add(i, ("const", node.value + 1), line, f"constant {node.value} changed to {node.value + 1}")
            add(i, ("const", node.value - 1), line, f"constant {node.value} changed to {node.value - 1}")
        elif isinstance(node, (ast.If, ast.While, ast.IfExp)):
            add(i, ("negate",), line, "condition negated")
        elif isinstance(node, ast.comprehension):
            for k in range(len(node.ifs)):
                add(i, ("negate_if", k), getattr(node.ifs[k], "lineno", line), "comprehension filter negated")
        elif isinstance(node, ast.Expr) and isinstance(node.value, ast.Call):
            add(i, ("remove",), line, f"call to {_callee(node.value)}(...) removed")
        elif isinstance(node, ast.Return) and node.value is not None:
            if not (isinstance(node.value, ast.Constant) and node.value.value is None):
                add(i, ("return_none",), line, "return value replaced by None")
        if isinstance(node, ast.Call):
            name = _callee(node)
            if node.args and not isinstance(node.args[0], ast.Starred):
                add(i, ("call_arg", 0), line, f"{name}(...) replaced by its argument")
                if isinstance(node.args[0], ast.Constant):
                    for k, a in enumerate(node.args[1:], start=1):
                        if not isinstance(a, (ast.Constant, ast.Starred)):
                            add(i, ("call_arg", k), line, f"{name}(...) replaced by its argument")
                            break
            if isinstance(node.func, ast.Attribute) and not (
                isinstance(node.func.value, ast.Name) and node.func.value.id in modules
            ):
                add(i, ("receiver",), line, f".{name}(...) removed")

        # ---- conventions: rounding ---------------------------------------------------------------
        if isinstance(node, ast.BinOp) and isinstance(node.op, ast.FloorDiv):
            subject = _src(node)
            for mode in conventions.MODES:
                if mode == "floor":
                    continue
                add(
                    i, ("div_mode", mode), line, f"`{subject}` with {conventions.MODE_LABELS[mode]}",
                    f"round:{i}", "rounding", conventions.MODE_LABELS[mode], conventions.MODE_LABELS["floor"], subject,
                )
        if (
            isinstance(node, ast.AugAssign)
            and isinstance(node.op, ast.FloorDiv)
            and isinstance(node.target, ast.Name)
        ):
            subject = _src(node)
            for mode in conventions.MODES:
                if mode == "floor":
                    continue
                add(
                    i, ("augdiv_mode", mode), line, f"`{subject}` with {conventions.MODE_LABELS[mode]}",
                    f"round:{i}", "rounding", conventions.MODE_LABELS[mode], conventions.MODE_LABELS["floor"], subject,
                )
        if isinstance(node, ast.Call):
            kind = _rounding_call(node, math_mods, math_funcs)
            if kind is not None:
                original = _INT_ORIGINAL[kind]
                subject = _src(node)
                for mode in conventions.MODES:
                    if mode == original:
                        continue
                    add(
                        i, ("int_mode", mode), line, f"`{subject}` with {conventions.MODE_LABELS[mode]}",
                        f"round:{i}", "rounding", conventions.MODE_LABELS[mode], conventions.MODE_LABELS[original], subject,
                    )
        name = node.id if isinstance(node, ast.Name) else node.attr if isinstance(node, ast.Attribute) else None
        if name in conventions.DECIMAL_MODES and isinstance(getattr(node, "ctx", None), ast.Load):
            for other, label in conventions.DECIMAL_MODES.items():
                if other == name:
                    continue
                add(
                    i, ("decimal_mode", other), line, f"`{name}` replaced by `{other}` ({label})",
                    f"round:{i}", "rounding", label, conventions.DECIMAL_MODES[name], name,
                )

        # ---- conventions: inclusive or exclusive range ends --------------------------------------
        if isinstance(node, ast.Compare) and len(node.ops) == 2:
            kinds = [type(o) for o in node.ops]
            for group in ((ast.Lt, ast.LtE), (ast.Gt, ast.GtE)):
                if all(k in group for k in kinds):
                    for combo in ((a, b) for a in group for b in group):
                        if list(combo) == kinds:
                            continue
                        alt = copy.deepcopy(node)
                        alt.ops = [c() for c in combo]
                        add(
                            i, ("range", combo), line, f"`{_src(node)}` changed to `{_src(alt)}`",
                            f"range:{i}", "range", f"`{_src(alt)}`", f"`{_src(node)}`", _src(node),
                        )
        if isinstance(node, ast.BoolOp) and isinstance(node.op, ast.And) and len(node.values) == 2:
            a, b = node.values
            if (
                isinstance(a, ast.Compare)
                and isinstance(b, ast.Compare)
                and len(a.ops) == 1
                and len(b.ops) == 1
                and type(a.ops[0]) in _RANGE_FLIP
                and type(b.ops[0]) in _RANGE_FLIP
            ):
                for combo in ((x, y) for x in _RANGE_FLIP[type(a.ops[0])] for y in _RANGE_FLIP[type(b.ops[0])]):
                    if combo == (type(a.ops[0]), type(b.ops[0])):
                        continue
                    alt = copy.deepcopy(node)
                    alt.values[0].ops = [combo[0]()]
                    alt.values[1].ops = [combo[1]()]
                    add(
                        i, ("range_bool", combo), line, f"`{_src(node)}` changed to `{_src(alt)}`",
                        f"range:{i}", "range", f"`{_src(alt)}`", f"`{_src(node)}`", _src(node),
                    )

        # ---- conventions: order --------------------------------------------------------------------
        if (
            isinstance(node, ast.Call)
            and isinstance(node.func, ast.Name)
            and node.func.id == "sorted"
            and len(node.args) == 1
        ):
            desc_ = any(k.arg == "reverse" and isinstance(k.value, ast.Constant) and k.value.value for k in node.keywords)
            original = "sorted descending" if desc_ else "sorted ascending"
            subject = _src(node)
            add(i, ("sorted_input",), line, f"`{subject}` kept in input order", f"order:{i}", "order",
                "kept in input order", original, subject)
            add(i, ("sorted_reverse",), line, f"`{subject}` " + ("sorted ascending" if desc_ else "sorted descending"),
                f"order:{i}", "order", "sorted ascending" if desc_ else "sorted descending", original, subject)
        if isinstance(node, ast.Return) and node.value is not None and enclosing.get(id(node)) in ctx.list_returning:
            subject = _src(node.value)
            for variant, label in (("asc", "sorted ascending"), ("desc", "sorted descending"), ("rev", "in reverse order")):
                add(i, ("return_order", variant), line, f"the returned list `{subject}` {label}", f"order:{i}",
                    "order", f"returned {label}", "returned in the computed order", subject)

        # ---- conventions: normalization of string parameters --------------------------------------
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)) and node.name in ctx.str_params:
            params = {a.arg for a in node.args.args + node.args.posonlyargs + node.args.kwonlyargs}
            for p in ctx.str_params[node.name]:
                if p not in params:
                    continue
                for mode, label in (
                    ("strip", f"`{p}` stripped of surrounding whitespace"),
                    ("lower", f"`{p}` lowercased"),
                    ("strip_lower", f"`{p}` stripped and lowercased"),
                ):
                    add(i, ("norm_param", p, mode), line, f"{label} on entry", f"norm:{i}:{p}", "normalize",
                        label, f"`{p}` used as given", p)

        # ---- conventions: sequencing -----------------------------------------------------------------
        for field, stmts in _blocks(node):
            if id(node) in skip:
                break
            for k in range(len(stmts) - 1):
                s1, s2 = stmts[k], stmts[k + 1]
                if (
                    isinstance(s1, ast.For)
                    and isinstance(s2, ast.For)
                    and not s1.orelse
                    and not s2.orelse
                    and ast.dump(s1.target) == ast.dump(s2.target)
                    and ast.dump(s1.iter) == ast.dump(s2.iter)
                ):
                    add(i, ("merge_loops", field, k), s1.lineno,
                        f"the loops on lines {_span(s1)} and {_span(s2)} merged into one pass", f"seq:{i}:{field}:{k}",
                        "sequence", "each item checked and applied before the next",
                        "all items handled by one loop before the next loop starts")
                elif _orderable(s1) and _orderable(s2) and (_effectful(s1) or _effectful(s2)):
                    add(i, ("swap", field, k), s1.lineno,
                        f"lines {_span(s1)} and {_span(s2)} run in the opposite order", f"seq:{i}:{field}:{k}",
                        "sequence", f"lines {_span(s2)} run before lines {_span(s1)}", "current order")
            for k, s in enumerate(stmts):
                if isinstance(s, ast.For) and not s.orelse:
                    body = s.body
                    split = 0
                    while split < len(body) and _is_check(body[split]):
                        split += 1
                    if 0 < split < len(body):
                        add(i, ("split_loop", field, k, split), s.lineno,
                            f"the loop on lines {_span(s)} split: every item is checked before any is applied",
                            f"seq:{i}:{field}:{k}:split", "sequence", "every item checked before any is applied",
                            "each item checked and applied before the next")
    return out


_RANGE_FLIP = {
    ast.Lt: (ast.Lt, ast.LtE),
    ast.LtE: (ast.Lt, ast.LtE),
    ast.Gt: (ast.Gt, ast.GtE),
    ast.GtE: (ast.Gt, ast.GtE),
}


class _Replace(ast.NodeTransformer):
    def __init__(self, target, replacement):
        self.target = target
        self.replacement = replacement

    def generic_visit(self, node):
        for field, old in ast.iter_fields(node):
            if isinstance(old, list):
                new_list = []
                for item in old:
                    if item is self.target:
                        new_list.append(self.replacement)
                    elif isinstance(item, ast.AST):
                        new_list.append(self.visit(item))
                    else:
                        new_list.append(item)
                old[:] = new_list
            elif isinstance(old, ast.AST):
                if old is self.target:
                    setattr(node, field, self.replacement)
                else:
                    self.visit(old)
        return node


def _conv_call(fn: str, args: list) -> ast.Call:
    return ast.Call(
        func=ast.Attribute(value=ast.Name(id=_CONV, ctx=ast.Load()), attr=fn, ctx=ast.Load()),
        args=args,
        keywords=[],
    )


def apply(source: str, m: Mutant) -> ast.Module:
    tree = ast.parse(source)
    node = None
    for i, n in enumerate(ast.walk(tree)):
        if i == m.node_index:
            node = n
            break
    assert node is not None
    kind = m.op[0]
    replacement = None
    if kind == "cmp":
        node.ops[m.op[1]] = m.op[2]()
    elif kind == "bin":
        node.op = m.op[1]()
    elif kind == "bool":
        node.op = m.op[1]()
    elif kind == "const":
        node.value = m.op[1]
    elif kind == "negate":
        node.test = ast.UnaryOp(op=ast.Not(), operand=node.test)
    elif kind == "negate_if":
        node.ifs[m.op[1]] = ast.UnaryOp(op=ast.Not(), operand=node.ifs[m.op[1]])
    elif kind == "remove":
        replacement = ast.Pass()
    elif kind == "return_none":
        node.value = ast.Constant(value=None)
    elif kind == "call_arg":
        replacement = copy.deepcopy(node.args[m.op[1]])
    elif kind == "receiver":
        replacement = copy.deepcopy(node.func.value)
    elif kind == "div_mode":
        replacement = _conv_call("div", [node.left, node.right, ast.Constant(m.op[1])])
    elif kind == "augdiv_mode":
        target = node.target
        replacement = ast.Assign(
            targets=[ast.Name(id=target.id, ctx=ast.Store())],
            value=_conv_call("div", [ast.Name(id=target.id, ctx=ast.Load()), node.value, ast.Constant(m.op[1])]),
        )
    elif kind == "int_mode":
        if len(node.args) == 2:
            replacement = _conv_call("round_n", [node.args[0], node.args[1], ast.Constant(m.op[1])])
        else:
            replacement = _conv_call("to_int", [node.args[0], ast.Constant(m.op[1])])
    elif kind == "decimal_mode":
        replacement = ast.Attribute(value=ast.Name(id=_DECIMAL, ctx=ast.Load()), attr=m.op[1], ctx=ast.Load())
    elif kind == "range":
        node.ops = [c() for c in m.op[1]]
    elif kind == "range_bool":
        node.values[0].ops = [m.op[1][0]()]
        node.values[1].ops = [m.op[1][1]()]
    elif kind == "sorted_input":
        replacement = ast.Call(func=ast.Name(id="list", ctx=ast.Load()), args=[node.args[0]], keywords=[])
    elif kind == "sorted_reverse":
        desc_ = any(k.arg == "reverse" and isinstance(k.value, ast.Constant) and k.value.value for k in node.keywords)
        node.keywords = [k for k in node.keywords if k.arg != "reverse"]
        node.keywords.append(ast.keyword(arg="reverse", value=ast.Constant(not desc_)))
    elif kind == "return_order":
        variant = m.op[1]
        if variant == "rev":
            node.value = _conv_call("reverse_list", [node.value])
        else:
            node.value = _conv_call("sort_list", [node.value, ast.Constant(variant == "desc")])
    elif kind == "norm_param":
        _, p, mode = m.op
        stmt = ast.Assign(
            targets=[ast.Name(id=p, ctx=ast.Store())],
            value=_conv_call("norm", [ast.Name(id=p, ctx=ast.Load()), ast.Constant(mode)]),
        )
        at = 1 if node.body and _is_docstring(node.body[0]) else 0
        node.body.insert(at, stmt)
    elif kind == "swap":
        _, field, k = m.op
        stmts = getattr(node, field)
        stmts[k], stmts[k + 1] = stmts[k + 1], stmts[k]
    elif kind == "merge_loops":
        _, field, k = m.op
        stmts = getattr(node, field)
        stmts[k].body = stmts[k].body + stmts[k + 1].body
        del stmts[k + 1]
    elif kind == "split_loop":
        _, field, k, split = m.op
        stmts = getattr(node, field)
        loop = stmts[k]
        second = copy.deepcopy(loop)
        loop.body = loop.body[:split]
        second.body = second.body[split:]
        stmts.insert(k + 1, second)
    elif kind == "probe_div":
        replacement = _conv_call("probe_div", [node.left, node.right])
    elif kind == "probe_augdiv":
        replacement = ast.Assign(
            targets=[ast.Name(id=node.target.id, ctx=ast.Store())],
            value=_conv_call("probe_div", [ast.Name(id=node.target.id, ctx=ast.Load()), node.value]),
        )
    elif kind == "probe_int":
        node.args[0] = _conv_call("probe_value", [node.args[0]])
    elif kind == "probe_range":
        # The probe reads both bounds a second time, so it only applies to call-free operands.
        if not _contains(node, ast.Call):
            node.comparators[0] = _conv_call(
                "probe_range", [copy.deepcopy(node.left), node.comparators[0], copy.deepcopy(node.comparators[1])]
            )
    if replacement is not None:
        ast.copy_location(replacement, node)
        tree = _Replace(node, replacement).visit(tree)
    ast.fix_missing_locations(tree)
    return tree


def probe_for(site_alternative: Mutant) -> Mutant | None:
    """A mutant that behaves exactly like the original but reports, through `conventions.PROBE`, how
    much the input exercised the site's convention (fractional and exact-half quotients for rounding,
    operands equal to a range end)."""
    kind = site_alternative.op[0]
    m = site_alternative
    if kind == "div_mode":
        op = ("probe_div",)
    elif kind == "augdiv_mode":
        op = ("probe_augdiv",)
    elif kind == "int_mode":
        op = ("probe_int",)
    elif kind == "range":
        op = ("probe_range",)
    else:
        return None
    return Mutant(-1 - m.node_index, m.node_index, op, m.line, "probe", m.site, m.family, "probe", m.site_label, m.subject)


def load_mutant(source: str, m: Mutant, original: types.ModuleType, path: str) -> types.ModuleType | None:
    """Execute a mutant as a fresh module object sharing the original's identity (name, package, file),
    so relative imports resolve. Returns None when the mutant does not even load."""
    try:
        code = compile(apply(source, m), path, "exec")
    except (SyntaxError, ValueError, TypeError):
        return None
    mod = types.ModuleType(original.__name__)
    mod.__file__ = getattr(original, "__file__", path)
    mod.__package__ = getattr(original, "__package__", None)
    mod.__spec__ = getattr(original, "__spec__", None)
    if hasattr(original, "__path__"):
        mod.__path__ = original.__path__
    mod.__dict__[_CONV] = conventions
    mod.__dict__[_DECIMAL] = decimal
    try:
        with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
            exec(code, mod.__dict__)  # noqa: S102 - running the implementation under test is the point
    except BaseException as e:  # noqa: BLE001
        if isinstance(e, KeyboardInterrupt):
            raise
        return None
    ambient.patch_module_globals(mod)
    return mod
