"""Importing the bound implementation file."""

from __future__ import annotations

import contextlib
import importlib
import importlib.util
import io
import os
import sys
import traceback
import types

from . import ambient
from .errors import RuntimeProblem


def resolve_impl_path(root: str, path: str) -> str:
    if os.path.isabs(path):
        return os.path.normpath(path)
    cand = os.path.normpath(os.path.join(root, path))
    if os.path.exists(cand):
        return cand
    alt = os.path.abspath(path)
    return alt if os.path.exists(alt) else cand


def display_path(root: str, path: str) -> str:
    try:
        rel = os.path.relpath(path, root)
    except ValueError:
        return path
    if rel.startswith(".."):
        return path
    return rel.replace(os.sep, "/")


def _package_parts(path: str) -> tuple[str, list[str]]:
    """(directory to put on sys.path, dotted module parts)."""
    directory = os.path.dirname(path)
    stem = os.path.splitext(os.path.basename(path))[0]
    parts = [] if stem == "__init__" else [stem]
    while os.path.exists(os.path.join(directory, "__init__.py")):
        parts.insert(0, os.path.basename(directory))
        parent = os.path.dirname(directory)
        if parent == directory:
            break
        directory = parent
    return directory, parts


def _under(path: str, root: str) -> bool:
    try:
        return os.path.commonpath([os.path.abspath(path), root]) == root
    except ValueError:
        return False


_RUNTIME_PREFIXES = ("writ_runtime", "hypothesis", "pytest", "_pytest", "pluggy")


def _project_module(mod, root: str) -> bool:
    if (getattr(mod, "__name__", "") or "").startswith(_RUNTIME_PREFIXES):
        return False
    f = getattr(mod, "__file__", None)
    if not f or not _under(f, root):
        return False
    rel = os.path.relpath(f, root)
    return not any(p in ("site-packages", ".venv", "venv", "node_modules") for p in rel.split(os.sep))


def purge_project_modules(root: str):
    for name, mod in list(sys.modules.items()):
        if mod is not None and _project_module(mod, root):
            del sys.modules[name]


class LoadedImpl:
    def __init__(self, module: types.ModuleType, path: str, display: str, stdout: str):
        self.module = module
        self.path = path
        self.display = display
        self.stdout = stdout


def load_impl(root: str, path: str) -> LoadedImpl:
    """Import an implementation file robustly: src layouts, packages with relative imports, and plain
    scripts. The project root and `<root>/src` go on `sys.path` so absolute project imports work."""
    root = os.path.abspath(root)
    full = resolve_impl_path(root, path)
    if not os.path.isfile(full):
        raise RuntimeProblem("E_IMPORT", f"implementation file not found: {path}")
    ambient.install()
    purge_project_modules(root)
    pkg_dir, parts = _package_parts(full)
    for p in (os.path.join(root, "src"), root, pkg_dir):
        if os.path.isdir(p):
            while p in sys.path:
                sys.path.remove(p)
            sys.path.insert(0, p)
    importlib.invalidate_caches()
    out = io.StringIO()
    prev_bytecode = sys.dont_write_bytecode
    sys.dont_write_bytecode = True  # never write __pycache__ into the project being verified
    try:
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(out):
            if len(parts) > 1:
                name = ".".join(parts)
                for key in [k for k in sys.modules if k == parts[0] or k.startswith(parts[0] + ".")]:
                    del sys.modules[key]
                module = importlib.import_module(name)
            else:
                name = parts[0] if parts else os.path.basename(os.path.dirname(full))
                spec = importlib.util.spec_from_file_location(name, full)
                if spec is None or spec.loader is None:
                    raise RuntimeProblem("E_IMPORT", f"cannot import {path}")
                module = importlib.util.module_from_spec(spec)
                sys.modules[name] = module
                spec.loader.exec_module(module)
    except RuntimeProblem:
        raise
    except BaseException as e:  # noqa: BLE001 - any import failure is reported, not raised
        if isinstance(e, KeyboardInterrupt):
            raise
        tb = traceback.format_exc(limit=8)
        raise RuntimeProblem("E_IMPORT", f"importing {display_path(root, full)} failed: {type(e).__name__}: {e}", tb) from None
    finally:
        sys.dont_write_bytecode = prev_bytecode
    for mod in list(sys.modules.values()):
        if mod is not None and _project_module(mod, root):
            ambient.patch_module_globals(mod)
    return LoadedImpl(module, full, display_path(root, full), out.getvalue())
