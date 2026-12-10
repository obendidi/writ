"""In-process API. `writ compile` generates pytest files that call `verify`; the CLI calls all three."""

from __future__ import annotations

import os
import platform

import hypothesis

from . import __version__
from .contract import Contract
from .errors import RuntimeProblem
from .loader import display_path, resolve_impl_path
from .subjects import ImportFailed, SubjectError, SubjectPool


def runtime_info() -> dict:
    return {
        "lang": "python",
        "version": __version__,
        "host": f"{platform.python_implementation()} {platform.python_version()}",
        "engine": f"hypothesis {hypothesis.__version__}",
    }


def _base_report(command: str, ir: dict, seed: int) -> dict:
    return {
        "runtime": runtime_info(),
        "contract": ir.get("module"),
        "command": command,
        "seed": seed,
        "functions": [],
        "laws": [],
        "errors": [],
        "lint": None,
        "gaps": None,
    }


class Prepared:
    """A contract plus a subject process that imported its implementation (or the problem that prevented
    it). The implementation never runs in this process; call `close()` when done."""

    def __init__(self, ir: dict, root: str, impl: str | None, require_impl: bool = True):
        self.contract = Contract(ir, root)
        self.pool: SubjectPool | None = None
        self.path = None
        self.display = None
        self.problem: RuntimeProblem | None = None
        bind = self.contract.python_bind()
        path = impl or (bind["path"] if bind else None)
        if path is None:
            if require_impl:
                self.problem = RuntimeProblem("E_IMPORT", "the contract has no `bind python` line and no --impl was given")
            return
        self.path = resolve_impl_path(self.contract.root, path)
        self.display = display_path(self.contract.root, self.path)
        if not os.path.isfile(self.path):
            self.problem = RuntimeProblem("E_IMPORT", f"implementation file not found: {path}")
            return
        pool = SubjectPool(self.contract.root, self.path)
        try:
            pool.start()
        except ImportFailed as e:
            self.problem = RuntimeProblem("E_IMPORT", f"importing {self.display} failed: {e.message}", e.detail)
            return
        except SubjectError as e:
            self.problem = RuntimeProblem("E_IMPORT", f"importing {self.display} failed: {e.message}")
            return
        self.pool = pool

    def close(self):
        if self.pool is not None:
            self.pool.close()
            self.pool = None


def _selected(names: list[str], only: list[str] | None) -> list[str]:
    if not only:
        return names
    return [n for n in names if n in only]


def verify(
    ir: dict,
    root: str,
    impl: str | None = None,
    seed: int = 0,
    cases: int = 200,
    timeout_ms: int = 1000,
    only: list[str] | None = None,
) -> dict:
    """Verify the implementation bound by `ir` (or `impl`) and return the report (runtime protocol §3)."""
    from .session import Session

    report = _base_report("verify", ir, seed)
    try:
        prep = Prepared(ir, root, impl)
    except RuntimeProblem as p:
        report["errors"].append({"code": p.code, "message": p.message, "detail": p.detail})
        return report
    c = prep.contract
    fns = _selected(c.local_fns(), only)
    laws = _selected(c.law_names(), only)
    if prep.problem is not None:
        report["errors"].append({"code": prep.problem.code, "message": prep.problem.message, "detail": prep.problem.detail})
        for name in fns:
            report["functions"].append(
                {
                    "name": name,
                    "bound_to": f"{prep.display}:{c.impl_name(name)}" if prep.display else c.impl_name(name),
                    "status": "error",
                    "cases": 0,
                    "discarded": 0,
                    "duration_ms": 0,
                    "returned": 0,
                    "violations": [],
                    "warnings": [],
                }
            )
        for name in laws:
            report["laws"].append(
                {"name": name, "status": "error", "cases": 0, "discarded": 0, "violations": [], "warnings": []}
            )
        return report
    session = Session(
        c, pool=prep.pool, impl_display=prep.display, impl_path=prep.path, seed=seed, cases=cases, timeout_ms=timeout_ms
    )
    try:
        for name in fns:
            report["functions"].append(session.verify_fn(name))
        for name in laws:
            report["laws"].append(session.verify_law(name))
    finally:
        prep.close()
    _add_introspection_warnings(report, c, prep.path, prep.display)
    report["errors"] = session.errors
    return report


def _add_introspection_warnings(report: dict, c: Contract, path: str, display: str):
    """W_INTROSPECTION on the function entries whose code (or the module's shared code) looks at the
    process it runs in."""
    from .introspection import scan

    try:
        with open(path, encoding="utf-8") as f:
            source = f.read()
    except OSError:
        return
    impl_names = {c.impl_name(e["name"]): e for e in report["functions"]}
    for finding in scan(source):
        targets = [impl_names[finding.function]] if finding.function in impl_names else list(impl_names.values())
        for entry in targets:
            entry["warnings"].append(
                {
                    "code": "W_INTROSPECTION",
                    "message": f"{display}:{finding.line} {finding.what}; code that inspects its environment can "
                    "behave differently under verification",
                    "file": display,
                    "line": finding.line,
                }
            )


def lint(ir: dict, root: str, seed: int = 0, cases: int = 200, timeout_ms: int = 1000, only: list[str] | None = None) -> dict:
    from .lint import run_lint

    report = _base_report("lint", ir, seed)
    try:
        c = Contract(ir, root)
    except RuntimeProblem as p:
        report["errors"].append({"code": p.code, "message": p.message, "detail": p.detail})
        return report
    result, errors = run_lint(c, seed=seed, cases=cases, timeout_ms=timeout_ms, only=only)
    report["lint"] = result
    report["errors"] = errors
    return report


def gaps(
    ir: dict,
    root: str,
    impl: str | None = None,
    seed: int = 0,
    cases: int = 200,
    timeout_ms: int = 1000,
    only: list[str] | None = None,
    max_per_fn: int = 3,
    _internal: dict | None = None,
) -> dict:
    from .gaps import run_gaps

    report = _base_report("gaps", ir, seed)
    try:
        prep = Prepared(ir, root, impl)
    except RuntimeProblem as p:
        report["errors"].append({"code": p.code, "message": p.message, "detail": p.detail})
        return report
    if prep.problem is not None:
        report["errors"].append({"code": prep.problem.code, "message": prep.problem.message, "detail": prep.problem.detail})
        report["gaps"] = []
        report["unrecordable"] = []
        return report
    try:
        result, errors, unrecordable = run_gaps(
            prep, seed=seed, cases=cases, timeout_ms=timeout_ms, only=only, max_per_fn=max_per_fn, internal=_internal
        )
    finally:
        prep.close()
    report["gaps"] = result
    report["unrecordable"] = unrecordable
    report["errors"] = errors
    return report
