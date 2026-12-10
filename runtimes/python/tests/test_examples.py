"""Acceptance on the golden examples, using the committed IR snapshots emitted by `writ ir`."""

from __future__ import annotations

import time
import tomllib

import pytest
from conftest import EXAMPLE_NAMES, EXAMPLES, codes, example_ir, strip_durations

from writ_runtime import api


def _bugs():
    for name in EXAMPLE_NAMES:
        expect = tomllib.loads((EXAMPLES / name / "expect.toml").read_text(encoding="utf-8"))
        for path, spec in expect.get("bugs", {}).items():
            if spec.get("lang") == "python":
                yield name, path, spec["codes"]


@pytest.mark.parametrize("name", EXAMPLE_NAMES)
@pytest.mark.parametrize("seed", range(5))
def test_reference_implementation_passes(name, seed):
    ir, root = example_ir(name)
    report = api.verify(ir, root, seed=seed)
    assert report["errors"] == []
    for entry in report["functions"] + report["laws"]:
        assert entry["status"] == "pass", entry
        assert entry["violations"] == []
        assert entry["cases"] > 0


@pytest.mark.parametrize("name, bug, expected", list(_bugs()))
@pytest.mark.parametrize("seed", range(5))
def test_seeded_bug_is_caught(name, bug, expected, seed):
    ir, root = example_ir(name)
    report = api.verify(ir, root, impl=bug, seed=seed)
    found = codes(report)
    assert found & set(expected), f"{bug} seed={seed}: expected one of {expected}, got {sorted(found)}"
    for entry in report["functions"]:
        for v in entry["violations"]:
            assert v["call"] and v["message"]
            assert v["observed"] is not None


def test_ledger_verify_200_cases_is_fast():
    ir, root = example_ir("ledger")
    api.verify(ir, root, seed=0, cases=10)  # warm imports and caches
    t0 = time.perf_counter()
    report = api.verify(ir, root, seed=0, cases=200)
    elapsed = time.perf_counter() - t0
    assert report["functions"][0]["cases"] == 200
    assert elapsed < 5.0, f"ledger verify took {elapsed:.2f}s"


def test_same_seed_same_report():
    ir, root = example_ir("ledger")
    a = api.verify(ir, root, impl="bugs/rounds_fee_up.py", seed=3)
    b = api.verify(ir, root, impl="bugs/rounds_fee_up.py", seed=3)
    assert strip_durations(a) == strip_durations(b)


def test_violation_report_shape():
    ir, root = example_ir("ledger")
    report = api.verify(ir, root, impl="bugs/rounds_fee_up.py", seed=0)
    (fn,) = report["functions"]
    ensures = next(v for v in fn["violations"] if v["code"] == "V_ENSURES")
    assert ensures["clause"] == {
        "kind": "ensures",
        "index": 0,
        "line": 42,
        "text": "result == fold(step, balances, txs)",
    }
    assert ensures["call"].startswith("apply_batch({")
    assert "Transfer(src=" in ensures["call"]
    assert set(ensures["detail"]) >= {"left", "right"}
    assert ensures["trace"] and all(t["file"] == "bugs/rounds_fee_up.py" for t in ensures["trace"])
    assert len(ensures["trace"]) <= 12
    assert report["runtime"]["lang"] == "python" and report["runtime"]["engine"].startswith("hypothesis ")
