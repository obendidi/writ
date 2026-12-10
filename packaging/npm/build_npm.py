#!/usr/bin/env python3
"""Build and verify npm tarballs for `writ-cli` and its per-platform binary packages."""

from __future__ import annotations

import argparse
import json
import shutil
import subprocess
import sys
import tarfile
import tempfile
import tomllib
import zipfile
from pathlib import Path

NPM_DIR = Path(__file__).resolve().parent
PACKAGING_DIR = NPM_DIR.parent
REPO_ROOT = PACKAGING_DIR.parent

PLATFORMS = {
    "darwin-arm64": "writ-cli-darwin-arm64",
    "darwin-x64": "writ-cli-darwin-x64",
    "linux-x64": "writ-cli-linux-x64",
    "linux-arm64": "writ-cli-linux-arm64",
}

sys.path.insert(0, str(PACKAGING_DIR))
from stage_runtimes import stage_runtimes, verify_staged_runtimes  # noqa: E402


def workspace_version() -> str:
    data = tomllib.loads((REPO_ROOT / "Cargo.toml").read_text(encoding="utf-8"))
    version = data["workspace"]["package"]["version"]
    if not isinstance(version, str) or not version:
        raise RuntimeError("missing workspace.package.version in Cargo.toml")
    return version


def check_versions(expect_version: str | None = None) -> str:
    version = workspace_version()
    if expect_version is not None:
        normalized = expect_version.removeprefix("v")
        if version != normalized:
            raise RuntimeError(
                f"Cargo.toml workspace version ({version}) does not match expected version ({normalized})"
            )

    wrapper_path = NPM_DIR / "writ-cli" / "package.json"
    wrapper = json.loads(wrapper_path.read_text(encoding="utf-8"))
    if wrapper.get("version") != version:
        raise RuntimeError(f"{wrapper_path} has version {wrapper.get('version')!r}, expected {version!r}")

    opt_deps = wrapper.get("optionalDependencies", {})
    for pkg_name in PLATFORMS.values():
        if opt_deps.get(pkg_name) != version:
            raise RuntimeError(
                f"{wrapper_path} optionalDependencies[{pkg_name!r}] is {opt_deps.get(pkg_name)!r}, "
                f"expected {version!r}"
            )
        plat_path = NPM_DIR / pkg_name / "package.json"
        plat = json.loads(plat_path.read_text(encoding="utf-8"))
        if plat.get("version") != version:
            raise RuntimeError(f"{plat_path} has version {plat.get('version')!r}, expected {version!r}")

    return version


def extract_binary_from_wheel(wheel_path: Path, dest_path: Path) -> Path:
    with zipfile.ZipFile(wheel_path, "r") as zf:
        matches = [n for n in zf.namelist() if n.endswith(".data/scripts/writ")]
        if len(matches) != 1:
            raise RuntimeError(
                f"expected exactly one *.data/scripts/writ in {wheel_path}, found {matches}"
            )
        dest_path.parent.mkdir(parents=True, exist_ok=True)
        with zf.open(matches[0], "r") as src, dest_path.open("wb") as dst:
            shutil.copyfileobj(src, dst)
    dest_path.chmod(0o755)
    return dest_path


def _npm_pack(pkg_dir: Path, out_dir: Path) -> Path:
    out_dir.mkdir(parents=True, exist_ok=True)
    proc = subprocess.run(
        ["npm", "pack", "--json", "--pack-destination", str(out_dir)],
        cwd=pkg_dir,
        check=True,
        capture_output=True,
        text=True,
    )
    info = json.loads(proc.stdout)
    filename = info[0]["filename"]
    return out_dir / filename


def verify_wrapper_tarball(tgz: Path) -> None:
    with tarfile.open(tgz, "r:gz") as tf:
        members = {m.name: m for m in tf.getmembers()}
    for required in ("package/package.json", "package/bin/writ.mjs", "package/README.md"):
        if required not in members:
            raise RuntimeError(f"{tgz.name} missing {required}")
    if not (members["package/bin/writ.mjs"].mode & 0o100):
        raise RuntimeError(f"package/bin/writ.mjs in {tgz.name} is not executable")


def verify_platform_tarball(tgz: Path) -> None:
    with tarfile.open(tgz, "r:gz") as tf:
        members = {m.name: m for m in tf.getmembers()}
    required = [
        "package/package.json",
        "package/README.md",
        "package/bin/writ",
        "package/share/writ/runtimes/python/pyproject.toml",
        "package/share/writ/runtimes/python/src/writ_runtime/__init__.py",
        "package/share/writ/runtimes/python/src/writ_runtime/__main__.py",
        "package/share/writ/runtimes/node/package.json",
        "package/share/writ/runtimes/node/cli.mjs",
        "package/share/writ/runtimes/node/src/verify.mjs",
        "package/share/writ/runtimes/node/node_modules/fast-check/package.json",
        "package/share/writ/runtimes/node/node_modules/fast-check/LICENSE",
        "package/share/writ/runtimes/node/node_modules/pure-rand/package.json",
        "package/share/writ/runtimes/node/node_modules/pure-rand/LICENSE",
        "package/share/writ/runtimes/node/THIRD_PARTY_LICENSES.txt",
    ]
    missing = [r for r in required if r not in members]
    if missing:
        raise RuntimeError(f"{tgz.name} missing required entries:\n  " + "\n  ".join(missing))
    if not (members["package/bin/writ"].mode & 0o100):
        raise RuntimeError(f"package/bin/writ in {tgz.name} is not executable")
    forbidden = [
        n
        for n in members
        if "__pycache__" in n or n.endswith(".pyc") or "/.venv/" in n or "/.DS_Store" in n
    ]
    if forbidden:
        raise RuntimeError(f"{tgz.name} contains unwanted entries: {forbidden[:5]}")


def build_wrapper(out_dir: Path) -> Path:
    wrapper_dir = NPM_DIR / "writ-cli"
    (wrapper_dir / "bin" / "writ.mjs").chmod(0o755)
    tgz = _npm_pack(wrapper_dir, out_dir)
    verify_wrapper_tarball(tgz)
    print(f"Built and verified: {tgz} ({tgz.stat().st_size:,} bytes)")
    return tgz


def build_platform(
    platform: str,
    out_dir: Path,
    binary: Path | None,
    from_wheel: Path | None,
    install_node_deps: bool,
) -> Path:
    if platform not in PLATFORMS:
        raise RuntimeError(f"unknown platform {platform!r}; expected one of {', '.join(PLATFORMS)}")
    pkg_name = PLATFORMS[platform]
    pkg_src_dir = NPM_DIR / pkg_name

    with tempfile.TemporaryDirectory(prefix=f"{pkg_name}-") as tmp:
        stage = Path(tmp) / pkg_name
        stage.mkdir(parents=True, exist_ok=True)
        shutil.copy2(pkg_src_dir / "package.json", stage / "package.json")
        (stage / "README.md").write_text(
            f"# {pkg_name}\n\n"
            f"Platform binary and bundled runtimes for `writ-cli` ({platform}).\n"
            f"Install `writ-cli` instead of installing this package directly.\n",
            encoding="utf-8",
        )

        bin_dst = stage / "bin" / "writ"
        bin_dst.parent.mkdir(parents=True, exist_ok=True)
        if from_wheel is not None:
            extract_binary_from_wheel(from_wheel, bin_dst)
        elif binary is not None:
            if not binary.is_file():
                raise RuntimeError(f"binary not found: {binary}")
            shutil.copy2(binary, bin_dst)
            bin_dst.chmod(0o755)
        else:
            subprocess.run(
                ["cargo", "build", "--release", "--locked", "-p", "writ-cli"],
                cwd=REPO_ROOT,
                check=True,
            )
            built = REPO_ROOT / "target" / "release" / "writ"
            if not built.is_file():
                raise RuntimeError(f"cargo build did not produce {built}")
            shutil.copy2(built, bin_dst)
            bin_dst.chmod(0o755)

        runtimes_dst = stage / "share" / "writ" / "runtimes"
        stage_runtimes(runtimes_dst, install_node_deps=install_node_deps)
        verify_staged_runtimes(runtimes_dst)

        tgz = _npm_pack(stage, out_dir)
    verify_platform_tarball(tgz)
    print(f"Built and verified: {tgz} ({tgz.stat().st_size:,} bytes)")
    return tgz


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, default=PACKAGING_DIR / "dist" / "npm")
    parser.add_argument("--wrapper", action="store_true", help="Pack the writ-cli wrapper package")
    parser.add_argument("--target", choices=sorted(PLATFORMS), help="Pack a platform binary package")
    parser.add_argument("--binary", type=Path, help="Path to a prebuilt `writ` release binary")
    parser.add_argument(
        "--from-wheel",
        type=Path,
        help="Extract the prebuilt `writ` binary from a built Python wheel",
    )
    parser.add_argument("--install-node-deps", action="store_true")
    parser.add_argument("--check-versions", action="store_true", help="Check package versions and exit")
    parser.add_argument(
        "--expect-version",
        help="Assert Cargo.toml and npm package.json versions equal this version (optional leading 'v')",
    )
    args = parser.parse_args(argv)

    check_versions(expect_version=args.expect_version)
    if args.check_versions:
        print(f"Versions match: {workspace_version()}")
        return 0

    if not args.wrapper and not args.target:
        parser.error("pass at least one of --wrapper, --target, or --check-versions")
    if args.binary and args.from_wheel:
        parser.error("pass at most one of --binary and --from-wheel")

    out_dir = args.out.resolve()
    if args.wrapper:
        build_wrapper(out_dir)
    if args.target:
        build_platform(
            args.target,
            out_dir,
            binary=args.binary,
            from_wheel=args.from_wheel,
            install_node_deps=args.install_node_deps,
        )
    return 0


if __name__ == "__main__":
    sys.exit(main())
