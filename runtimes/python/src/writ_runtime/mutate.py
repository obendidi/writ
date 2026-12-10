"""Mutants of the bound implementation module, built with `ast`."""

from __future__ import annotations

import ast
import copy
import types

from . import ambient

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


class Mutant:
    __slots__ = ("index", "node_index", "op", "line", "desc")

    def __init__(self, index: int, node_index: int, op: tuple, line: int, desc: str):
        self.index = index
        self.node_index = node_index
        self.op = op
        self.line = line
        self.desc = desc


def _callee(call: ast.Call) -> str:
    f = call.func
    if isinstance(f, ast.Attribute):
        return f.attr
    if isinstance(f, ast.Name):
        return f.id
    return "call"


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
            if body and isinstance(body[0], ast.Expr) and isinstance(body[0].value, ast.Constant) and isinstance(
                body[0].value.value, str
            ):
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
            if (
                isinstance(t, ast.Compare)
                and isinstance(t.left, ast.Name)
                and t.left.id == "__name__"
            ):
                mark(node)
    return skip


def enumerate_mutants(source: str) -> list[Mutant]:
    tree = ast.parse(source)
    skip = _skip_nodes(tree)
    modules = _module_names(tree)
    out: list[Mutant] = []

    def add(i, op, line, desc):
        out.append(Mutant(len(out), i, op, line, desc))

    for i, node in enumerate(ast.walk(tree)):
        if id(node) in skip:
            continue
        line = getattr(node, "lineno", 0)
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
    return out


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
    if replacement is not None:
        ast.copy_location(replacement, node)
        tree = _Replace(node, replacement).visit(tree)
    ast.fix_missing_locations(tree)
    return tree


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
    import contextlib
    import io

    try:
        with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
            exec(code, mod.__dict__)  # noqa: S102 - running the implementation under test is the point
    except BaseException as e:  # noqa: BLE001
        if isinstance(e, KeyboardInterrupt):
            raise
        return None
    ambient.patch_module_globals(mod)
    return mod
