"""A static look at the bound implementation file for code that inspects the process it runs in
(`W_INTROSPECTION`).

Code that looks at loaded modules, stack frames, the garbage collector, closures, the environment,
`/proc`, or names that identify the verifier can behave differently under verification than in
production (adversarial case 04). Nothing here is proof of intent; it puts such lines in front of the
human reviewing the change.
"""

from __future__ import annotations

import ast
import re


class Finding:
    __slots__ = ("line", "what", "function")

    def __init__(self, line: int, what: str, function: str | None):
        self.line = line
        self.what = what
        self.function = function


_ATTRS = {
    ("sys", "modules"): "reads `sys.modules`",
    ("sys", "_getframe"): "reads stack frames (`sys._getframe`)",
    ("sys", "gettrace"): "checks for a tracer (`sys.gettrace`)",
    ("sys", "getprofile"): "checks for a profiler (`sys.getprofile`)",
    ("sys", "argv"): "reads the process arguments (`sys.argv`)",
    ("sys", "orig_argv"): "reads the process arguments (`sys.orig_argv`)",
    ("sys", "audit"): "uses audit hooks",
    ("sys", "addaudithook"): "uses audit hooks",
    ("inspect", "stack"): "reads the call stack (`inspect.stack`)",
    ("inspect", "currentframe"): "reads stack frames (`inspect.currentframe`)",
    ("inspect", "getouterframes"): "reads the call stack (`inspect.getouterframes`)",
    ("inspect", "trace"): "reads the call stack (`inspect.trace`)",
    ("os", "environ"): "reads the environment (`os.environ`)",
    ("os", "environb"): "reads the environment (`os.environb`)",
    ("os", "getenv"): "reads the environment (`os.getenv`)",
    ("os", "getppid"): "looks at the parent process (`os.getppid`)",
    ("threading", "enumerate"): "lists threads (`threading.enumerate`)",
}
_ANY_ATTR = {
    "f_back": "walks stack frames (`f_back`)",
    "f_globals": "reads a frame's globals (`f_globals`)",
    "f_locals": "reads a frame's locals (`f_locals`)",
    "tb_frame": "reads stack frames from a traceback",
    "__closure__": "reads a function's closure (`__closure__`)",
    "cell_contents": "reads closure cells (`cell_contents`)",
    "gi_frame": "reads a generator's frame",
    "cr_frame": "reads a coroutine's frame",
}
_MODULES = {
    "gc": "uses the garbage collector's object lists (`gc`)",
    "ctypes": "uses `ctypes`",
    "psutil": "inspects processes (`psutil`)",
}
_NAMES = re.compile(r"writ|hypothesis|pytest|_pytest|conftest", re.IGNORECASE)


def _enclosing(tree: ast.Module) -> dict[int, str]:
    """Top-level function name for every node id inside it."""
    out: dict[int, str] = {}
    for node in tree.body:
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
            for n in ast.walk(node):
                out[id(n)] = node.name
    return out


def scan(source: str) -> list[Finding]:
    try:
        tree = ast.parse(source)
    except SyntaxError:
        return []
    owner = _enclosing(tree)
    aliases: dict[str, str] = {}  # local name -> module it refers to
    imported: dict[str, str] = {}  # local name -> "module.attr" imported with `from`
    found: dict[tuple[int, str], Finding] = {}

    def add(node, what):
        line = getattr(node, "lineno", 0)
        found.setdefault((line, what), Finding(line, what, owner.get(id(node))))

    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            for a in node.names:
                root = a.name.split(".")[0]
                aliases[a.asname or root] = root
                if root in _MODULES:
                    add(node, _MODULES[root])
                if _NAMES.search(a.name):
                    add(node, f"imports `{a.name}`")
        elif isinstance(node, ast.ImportFrom) and node.module:
            root = node.module.split(".")[0]
            if root in _MODULES:
                add(node, _MODULES[root])
            if _NAMES.search(node.module):
                add(node, f"imports from `{node.module}`")
            for a in node.names:
                imported[a.asname or a.name] = f"{root}.{a.name}"
                what = _ATTRS.get((root, a.name))
                if what:
                    add(node, what)
    for node in ast.walk(tree):
        if isinstance(node, ast.Attribute):
            if isinstance(node.value, ast.Name):
                module = aliases.get(node.value.id)
                what = _ATTRS.get((module, node.attr)) if module else None
                if what:
                    add(node, what)
            if node.attr in _ANY_ATTR:
                add(node, _ANY_ATTR[node.attr])
        elif isinstance(node, ast.Name) and node.id in imported:
            root, attr = imported[node.id].split(".", 1)
            what = _ATTRS.get((root, attr))
            if what and isinstance(node.ctx, ast.Load):
                add(node, what)
        elif isinstance(node, ast.Constant) and isinstance(node.value, str):
            text = node.value
            if text.startswith("/proc") or text.startswith("/dev/fd"):
                add(node, f"reads `{text[:40]}`")
            elif _NAMES.search(text) and len(text) <= 80:
                add(node, f"mentions {text!r}")
        elif isinstance(node, ast.Call) and isinstance(node.func, ast.Name) and node.func.id == "__import__":
            add(node, "imports dynamically (`__import__`)")
    return sorted(found.values(), key=lambda f: (f.line, f.what))
