#!/usr/bin/env python3
"""Stage runtime data and build/verify the `writ-cli` Python wheel via maturin."""

from __future__ import annotations

import argparse
import shutil
import stat
import subprocess
import sys
import zipfile
from pathlib import Path

PYPI_DIR = Path(__file__).resolve().parent
PACKAGING_DIR = PYPI_DIR.parent
REPO_ROOT = PACKAGING_DIR.parent
DATA_DIR = PYPI_DIR / "data"
MATURIN_VERSION = "1.16.0"

sys.path.insert(0, str(PACKAGING_DIR))
from stage_runtimes import stage_runtimes, verify_staged_runtimes  # noqa: E402

WRIT_CLI_SHIM = """#!/bin/sh
set -eu
self="$0"
while [ -L "$self" ]; do
  link="$(readlink "$self")"
  case "$link" in
    /*) self="$link" ;;
    *) self="$(dirname -- "$self")/$link" ;;
  esac
done
dir="$(CDPATH='' cd -- "$(dirname -- "$self")" && pwd)"
exec "$dir/writ" "$@"
"""


def stage_wheel_data(install_node_deps: bool = False) -> None:
    if DATA_DIR.exists():
        shutil.rmtree(DATA_DIR)
    runtimes_dest = DATA_DIR / "data" / "share" / "writ" / "runtimes"
    stage_runtimes(runtimes_dest, install_node_deps=install_node_deps)
    verify_staged_runtimes(runtimes_dest)

    # Provide `writ-cli` alongside `writ` so `uvx writ-cli ...` works directly as well as
    # `uvx --from writ-cli writ ...` and `uv tool install writ-cli && writ ...`.
    shim = DATA_DIR / "scripts" / "writ-cli"
    shim.parent.mkdir(parents=True, exist_ok=True)
    shim.write_text(WRIT_CLI_SHIM, encoding="utf-8")
    shim.chmod(0o755)


def clean_staging() -> None:
    if DATA_DIR.exists():
        shutil.rmtree(DATA_DIR)


def verify_wheel(wheel_path: Path) -> None:
    if not wheel_path.is_file():
        raise RuntimeError(f"wheel not found: {wheel_path}")
    with zipfile.ZipFile(wheel_path, "r") as zf:
        names = set(zf.namelist())
        infos = {info.filename: info for info in zf.infolist()}

    data_prefixes = {n.split("/", 1)[0] for n in names if ".data/" in n}
    if len(data_prefixes) != 1:
        raise RuntimeError(f"expected exactly one *.data directory in {wheel_path}, got {data_prefixes}")
    prefix = next(iter(data_prefixes))

    required = [
        f"{prefix}/scripts/writ",
        f"{prefix}/scripts/writ-cli",
        f"{prefix}/data/share/writ/runtimes/python/pyproject.toml",
        f"{prefix}/data/share/writ/runtimes/python/src/writ_runtime/__init__.py",
        f"{prefix}/data/share/writ/runtimes/python/src/writ_runtime/__main__.py",
        f"{prefix}/data/share/writ/runtimes/node/package.json",
        f"{prefix}/data/share/writ/runtimes/node/cli.mjs",
        f"{prefix}/data/share/writ/runtimes/node/src/verify.mjs",
        f"{prefix}/data/share/writ/runtimes/node/node_modules/fast-check/package.json",
        f"{prefix}/data/share/writ/runtimes/node/node_modules/fast-check/LICENSE",
        f"{prefix}/data/share/writ/runtimes/node/node_modules/pure-rand/package.json",
        f"{prefix}/data/share/writ/runtimes/node/node_modules/pure-rand/LICENSE",
        f"{prefix}/data/share/writ/runtimes/node/THIRD_PARTY_LICENSES.txt",
    ]
    missing = [r for r in required if r not in names]
    if missing:
        raise RuntimeError(f"{wheel_path.name} missing required entries:\n  " + "\n  ".join(missing))

    for script_entry in (f"{prefix}/scripts/writ", f"{prefix}/scripts/writ-cli"):
        mode = (infos[script_entry].external_attr >> 16) & 0o777
        if not (mode & stat.S_IXUSR):
            raise RuntimeError(f"{script_entry} in {wheel_path.name} is not executable (mode {oct(mode)})")

    forbidden = [
        n
        for n in names
        if "__pycache__" in n or n.endswith(".pyc") or "/.venv/" in n or "/.DS_Store" in n
    ]
    if forbidden:
        raise RuntimeError(f"{wheel_path.name} contains unwanted entries: {forbidden[:5]}")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, default=PACKAGING_DIR / "dist" / "wheels")
    parser.add_argument("--target", help="Optional Rust target triple passed to maturin")
    parser.add_argument(
        "--maturin",
        help="Path to an existing maturin executable (default: run `uvx maturin==1.16.0`)",
    )
    parser.add_argument("--install-node-deps", action="store_true")
    parser.add_argument("--stage-only", action="store_true", help="Stage data/ and exit without building")
    parser.add_argument("--clean-staging", action="store_true", help="Remove staged data/ and exit")
    parser.add_argument("--keep-staging", action="store_true", help="Keep staged data/ after building")
    parser.add_argument("--verify-wheel", type=Path, help="Verify an existing wheel and exit")
    args = parser.parse_args(argv)

    if args.clean_staging:
        clean_staging()
        return 0
    if args.verify_wheel is not None:
        verify_wheel(args.verify_wheel)
        print(f"Verified wheel: {args.verify_wheel}")
        return 0

    stage_wheel_data(install_node_deps=args.install_node_deps)
    if args.stage_only:
        print(f"Staged wheel data at {DATA_DIR}")
        return 0

    out_dir = args.out.resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    before = set(out_dir.glob("*.whl"))

    cmd = [args.maturin] if args.maturin else ["uvx", f"maturin=={MATURIN_VERSION}"]
    cmd += ["build", "--release", "--locked", "--strip", "--out", str(out_dir)]
    if args.target:
        cmd += ["--target", args.target]

    try:
        subprocess.run(cmd, cwd=PYPI_DIR, check=True)
    finally:
        if not args.keep_staging:
            clean_staging()

    after = sorted(set(out_dir.glob("*.whl")) - before)
    if not after:
        # Handle rebuilding an identically named wheel that already existed in out_dir.
        after = sorted(out_dir.glob("writ_cli-*.whl"), key=lambda p: p.stat().st_mtime, reverse=True)[:1]
    if not after:
        raise RuntimeError(f"maturin produced no wheel in {out_dir}")
    for whl in after:
        verify_wheel(whl)
        print(f"Built and verified: {whl} ({whl.stat().st_size:,} bytes)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
