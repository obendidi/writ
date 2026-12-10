from __future__ import annotations

import json
import sys
import textwrap
from pathlib import Path

import pytest

TESTS = Path(__file__).resolve().parent
sys.path.insert(0, str(TESTS))

from writ_ir_builder import build_ir_from_file  # noqa: E402

REPO = TESTS.parents[2]
EXAMPLES = REPO / "examples"
EXAMPLE_NAMES = sorted(p.name for p in EXAMPLES.iterdir() if (p / "writ.toml").exists())


def example_ir(name: str) -> tuple[dict, str]:
    """The committed IR snapshot of a golden example (emitted by `writ ir`)."""
    root = EXAMPLES / name
    snapshot = root / "contracts" / f"{name}.ir.json"
    return json.loads(snapshot.read_text(encoding="utf-8")), str(root)


class Project:
    def __init__(self, root: Path, module: str):
        self.root = root
        self.module = module

    def ir(self) -> dict:
        return build_ir_from_file(self.root / "contracts" / f"{self.module}.writ", self.root)

    def write(self, rel: str, text: str) -> Path:
        p = self.root / rel
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(textwrap.dedent(text).lstrip("\n"), encoding="utf-8")
        return p


@pytest.fixture
def project(tmp_path):
    """Build a throwaway writ project: `project(contract_body, impl_source)`."""

    def make(contract: str, impl: str | None = None, module: str = "m", impl_path: str = "src/m.py") -> Project:
        proj = Project(tmp_path, module)
        (tmp_path / "writ.toml").write_text('[writ]\ncontracts = "contracts"\n', encoding="utf-8")
        header = f'writ {module}\nbind python "{impl_path}"\n\n'
        proj.write(f"contracts/{module}.writ", header + textwrap.dedent(contract).lstrip("\n"))
        if impl is not None:
            proj.write(impl_path, impl)
        return proj

    return make


def codes(report: dict) -> set[str]:
    return {v["code"] for entry in report["functions"] + report["laws"] for v in entry["violations"]}


def strip_durations(report: dict) -> dict:
    out = json.loads(json.dumps(report))
    for f in out["functions"]:
        f.pop("duration_ms", None)
    return out
