"""`python -m writ_runtime verify|lint|gaps [flags]` (docs/runtime-protocol.md section 2)."""

from __future__ import annotations

import argparse
import json
import os
import sys
import tempfile

_COMMANDS = ("verify", "lint", "gaps")


def _parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(prog="writ_runtime", description="Writ Python runtime")
    p.add_argument("command", choices=_COMMANDS)
    p.add_argument("--ir", required=True, help="IR JSON file for one contract module")
    p.add_argument("--root", required=True, help="project root; bind paths are relative to it")
    p.add_argument("--impl", default=None, help="implementation file overriding the python bind")
    p.add_argument("--seed", type=int, default=0)
    p.add_argument("--cases", type=int, default=200)
    p.add_argument("--timeout-ms", type=int, default=1000)
    p.add_argument("--only", action="append", default=None, help="restrict to these functions or laws")
    p.add_argument("--result-fd", type=int, default=3)
    p.add_argument("--nonce", default="")
    p.add_argument("--max-per-fn", type=int, default=3, help="gaps: questions per function")
    return p


def _reexec_with_hash_seed(argv: list[str]):
    """Contract and implementation behavior must not depend on string hashing, so the runtime always
    runs with PYTHONHASHSEED=0."""
    if os.environ.get("PYTHONHASHSEED") == "0":
        return
    env = dict(os.environ)
    env["PYTHONHASHSEED"] = "0"
    pkg_parent = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    env["PYTHONPATH"] = pkg_parent + (os.pathsep + env["PYTHONPATH"] if env.get("PYTHONPATH") else "")
    os.execve(sys.executable, [sys.executable, "-m", "writ_runtime", *argv], env)


def _protect_fd(fd: int) -> int:
    """Move the result channel to a private, non-inheritable descriptor and point the well-known number
    at /dev/null, so implementation code that writes to it cannot forge a report."""
    private = os.dup(fd)
    devnull = os.open(os.devnull, os.O_WRONLY)
    os.dup2(devnull, fd, inheritable=False)
    os.close(devnull)
    return private


def _write_all(fd: int, data: bytes):
    view = memoryview(data)
    while view:
        n = os.write(fd, view)
        view = view[n:]


def main(argv: list[str] | None = None) -> int:
    argv = list(sys.argv[1:] if argv is None else argv)
    args = _parser().parse_args(argv)
    _reexec_with_hash_seed(argv)
    try:
        out_fd = _protect_fd(args.result_fd)
    except OSError as e:
        print(f"writ_runtime: result fd {args.result_fd} is not usable: {e}", file=sys.stderr)
        return 2
    nonce = args.nonce
    sys.argv = [sys.argv[0], args.command]
    from . import ambient

    ambient.protect_fd(out_fd)
    # Hypothesis keeps caches on disk; keep them out of the project being verified.
    os.environ.setdefault("HYPOTHESIS_STORAGE_DIRECTORY", os.path.join(tempfile.gettempdir(), "writ-runtime-hypothesis"))
    sys.dont_write_bytecode = True
    try:
        with open(args.ir, encoding="utf-8") as f:
            ir = json.load(f)
    except (OSError, ValueError) as e:
        print(f"writ_runtime: cannot read IR {args.ir}: {e}", file=sys.stderr)
        return 2

    from . import api

    common = dict(seed=args.seed, cases=args.cases, timeout_ms=args.timeout_ms, only=args.only)
    if args.command == "verify":
        report = api.verify(ir, args.root, impl=args.impl, **common)
    elif args.command == "lint":
        report = api.lint(ir, args.root, **common)
    else:
        report = api.gaps(ir, args.root, impl=args.impl, max_per_fn=args.max_per_fn, **common)
    line = json.dumps({"nonce": nonce, "report": report}, ensure_ascii=False, separators=(",", ":")) + "\n"
    ambient.release_fd(out_fd)
    _write_all(out_fd, line.encode("utf-8"))
    os.close(out_fd)
    return 0


if __name__ == "__main__":
    sys.exit(main())
