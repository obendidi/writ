#!/usr/bin/env python3
"""Stage the Python and Node runtimes into `<dest>/{python,node}` for packaging.

The `writ` binary locates runtimes relative to itself at `<prefix>/share/writ/runtimes`.
This script copies only the files needed at run time (no tests, virtualenvs, caches, or
editor files) and vendors the Node runtime's npm dependencies (`fast-check` and its
dependencies from `runtimes/node/node_modules`) along with their licenses so no `npm
install` is required after installation.
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
RUNTIMES_SRC = REPO_ROOT / "runtimes"

IGNORED_NAMES = {"__pycache__", ".DS_Store", ".pytest_cache", ".hypothesis", ".venv"}
IGNORED_SUFFIXES = {".pyc", ".pyo"}


def _copy_file(src: Path, dst: Path, executable: bool = False) -> None:
    dst.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(src, dst)
    dst.chmod(0o755 if executable else 0o644)


def _copy_tree(src: Path, dst: Path) -> None:
    for root, dirs, files in os.walk(src):
        dirs[:] = sorted(d for d in dirs if d not in IGNORED_NAMES)
        rel_root = Path(root).relative_to(src)
        target_dir = dst / rel_root
        target_dir.mkdir(parents=True, exist_ok=True)
        target_dir.chmod(0o755)
        for name in sorted(files):
            if name in IGNORED_NAMES or Path(name).suffix in IGNORED_SUFFIXES:
                continue
            src_file = Path(root) / name
            dst_file = target_dir / name
            is_exec = os.access(src_file, os.X_OK) and src_file.suffix in {".sh", ".mjs"}
            _copy_file(src_file, dst_file, executable=is_exec)


def _node_runtime_packages(node_src: Path) -> list[str]:
    """Return sorted top-level dependency directory names from package-lock.json."""
    lock_path = node_src / "package-lock.json"
    if not lock_path.is_file():
        raise RuntimeError(f"missing {lock_path}")
    lock = json.loads(lock_path.read_text(encoding="utf-8"))
    packages = lock.get("packages", {})
    names: list[str] = []
    for key, meta in packages.items():
        if not key.startswith("node_modules/"):
            continue
        if meta.get("dev"):
            continue
        rel = key[len("node_modules/") :]
        if "/" in rel and not rel.startswith("@"):
            continue
        names.append(rel)
    if "fast-check" not in names:
        raise RuntimeError(f"fast-check not found in {lock_path}")
    return sorted(set(names))


def _ensure_node_modules(node_src: Path, install_node_deps: bool) -> list[str]:
    pkg_names = _node_runtime_packages(node_src)
    node_modules = node_src / "node_modules"
    missing = [name for name in pkg_names if not (node_modules / name).is_dir()]
    if missing:
        if not install_node_deps:
            raise RuntimeError(
                f"missing vendored Node dependencies under {node_modules}: {', '.join(missing)}. "
                f"Run `(cd {node_src} && npm ci --ignore-scripts --no-audit --no-fund)` or pass --install-node-deps."
            )
        subprocess.run(
            ["npm", "ci", "--omit=dev", "--ignore-scripts", "--no-audit", "--no-fund"],
            cwd=node_src,
            check=True,
        )
        missing = [name for name in pkg_names if not (node_modules / name).is_dir()]
        if missing:
            raise RuntimeError(f"still missing Node dependencies after npm ci: {', '.join(missing)}")
    return pkg_names


def _find_license_file(pkg_dir: Path) -> Path:
    for candidate in ("LICENSE", "LICENSE.md", "LICENSE.txt", "license", "LICENSE-MIT"):
        path = pkg_dir / candidate
        if path.is_file():
            return path
    raise RuntimeError(f"no LICENSE file found in vendored package {pkg_dir}")


def stage_runtimes(dest: Path, install_node_deps: bool = False) -> None:
    """Populate `dest` with `python/` and `node/` runtimes."""
    py_src = RUNTIMES_SRC / "python"
    node_src = RUNTIMES_SRC / "node"

    if not (py_src / "src" / "writ_runtime" / "__main__.py").is_file():
        raise RuntimeError(f"Python runtime missing at {py_src / 'src' / 'writ_runtime'}")
    if not (py_src / "pyproject.toml").is_file():
        raise RuntimeError(f"Python runtime pyproject.toml missing at {py_src}")
    if not (node_src / "cli.mjs").is_file():
        raise RuntimeError(f"Node runtime missing at {node_src / 'cli.mjs'}")

    pkg_names = _ensure_node_modules(node_src, install_node_deps=install_node_deps)

    if dest.exists():
        shutil.rmtree(dest)
    dest.mkdir(parents=True, exist_ok=True)

    # Python runtime: pyproject.toml (for the pinned Hypothesis version) + src/writ_runtime
    py_dst = dest / "python"
    _copy_file(py_src / "pyproject.toml", py_dst / "pyproject.toml")
    _copy_tree(py_src / "src" / "writ_runtime", py_dst / "src" / "writ_runtime")

    # Node runtime: package.json, cli.mjs, src/, and vendored node_modules with licenses
    node_dst = dest / "node"
    _copy_file(node_src / "package.json", node_dst / "package.json")
    _copy_file(node_src / "cli.mjs", node_dst / "cli.mjs", executable=True)
    _copy_tree(node_src / "src", node_dst / "src")

    notice_parts = [
        "Third-party dependencies vendored with the Writ Node.js runtime.\n",
    ]
    for name in pkg_names:
        src_pkg = node_src / "node_modules" / name
        dst_pkg = node_dst / "node_modules" / name
        _copy_tree(src_pkg, dst_pkg)
        lic_file = _find_license_file(dst_pkg)
        pkg_meta = json.loads((dst_pkg / "package.json").read_text(encoding="utf-8"))
        version = pkg_meta.get("version", "unknown")
        spdx = pkg_meta.get("license", "unknown")
        notice_parts.append(
            f"\n{'=' * 72}\n"
            f"Package: {name}@{version} ({spdx})\n"
            f"License file: node_modules/{name}/{lic_file.name}\n"
            f"{'=' * 72}\n\n"
            f"{lic_file.read_text(encoding='utf-8').rstrip()}\n"
        )

    notices_path = node_dst / "THIRD_PARTY_LICENSES.txt"
    notices_path.write_text("".join(notice_parts), encoding="utf-8")
    notices_path.chmod(0o644)


def verify_staged_runtimes(dest: Path) -> None:
    """Assert required runtime files and vendored licenses exist under `dest`."""
    required = [
        dest / "python" / "pyproject.toml",
        dest / "python" / "src" / "writ_runtime" / "__init__.py",
        dest / "python" / "src" / "writ_runtime" / "__main__.py",
        dest / "node" / "package.json",
        dest / "node" / "cli.mjs",
        dest / "node" / "src" / "verify.mjs",
        dest / "node" / "node_modules" / "fast-check" / "package.json",
        dest / "node" / "node_modules" / "fast-check" / "LICENSE",
        dest / "node" / "node_modules" / "pure-rand" / "package.json",
        dest / "node" / "node_modules" / "pure-rand" / "LICENSE",
        dest / "node" / "THIRD_PARTY_LICENSES.txt",
    ]
    missing = [str(p) for p in required if not p.is_file()]
    if missing:
        raise RuntimeError("staged runtimes missing required files:\n  " + "\n  ".join(missing))


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--dest", required=True, type=Path, help="Destination runtimes directory")
    parser.add_argument(
        "--install-node-deps",
        action="store_true",
        help="Run `npm ci --omit=dev --ignore-scripts` in runtimes/node if node_modules is missing",
    )
    args = parser.parse_args(argv)
    stage_runtimes(args.dest, install_node_deps=args.install_node_deps)
    verify_staged_runtimes(args.dest)
    return 0


if __name__ == "__main__":
    sys.exit(main())
