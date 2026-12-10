"""`lint`: requires acceptance and trivial implementations (runtime protocol section 3.2)."""

from __future__ import annotations

import copy

from conftest import example_ir

from writ_runtime import api


def test_full_ledger_contract_rules_out_trivial_implementations():
    ir, root = example_ir("ledger")
    report = api.lint(ir, root, seed=0)
    assert report["command"] == "lint"
    assert report["errors"] == []
    lint = report["lint"]
    assert lint["weak"] == []
    assert lint["requires_acceptance"] == {"apply_batch": 1.0}
    assert lint["warnings"] == []


def test_weakened_ledger_contract_reports_what_passes_trivially():
    ir, root = example_ir("ledger")
    weak = copy.deepcopy(ir)
    weak["fns"]["apply_batch"]["ensures"] = []
    lint = api.lint(weak, root, seed=0)["lint"]
    impls = [w["impl"] for w in lint["weak"]]
    assert any("returns its argument `balances` unchanged" in i for i in impls), impls
    assert not any(i.startswith("always raises") for i in impls)
    for w in lint["weak"]:
        assert w["fn"] == "apply_batch"
        assert w["message"] == f"a function that {w['impl']} satisfies this contract"


def test_always_raising_is_reported_when_the_contract_allows_it(project):
    p = project(
        """
        enum Err:
            Nope
        fn f(x: int) -> int:
            raises:
                Nope
        """
    )
    lint = api.lint(p.ir(), str(p.root), cases=30)["lint"]
    impls = {w["impl"] for w in lint["weak"]}
    assert "always raises Nope" in impls
    assert "returns its argument `x` unchanged" in impls
    assert "returns the zero value 0" in impls


def test_examples_alone_are_called_out(project):
    p = project(
        """
        fn double(x: int) -> int:
            examples:
                double(2) == 4
                double(5) == 10
        """
    )
    lint = api.lint(p.ir(), str(p.root), cases=30)["lint"]
    impls = {w["impl"] for w in lint["weak"]}
    assert "memorizes the examples and otherwise returns its argument `x` unchanged" in impls


def test_requires_acceptance_and_restrictive_warning(project):
    p = project(
        """
        fn f(x: int, y: int) -> int:
            requires:
                x == y + 77777
            ensures:
                result == x - y
        """
    )
    lint = api.lint(p.ir(), str(p.root), cases=100)["lint"]
    assert lint["requires_acceptance"]["f"] < 0.05
    assert [w["code"] for w in lint["warnings"]] == ["W_REQUIRES_RESTRICTIVE"]
    assert lint["warnings"][0]["fn"] == "f"


def test_lint_needs_no_bind(project):
    p = project("fn f(x: int) -> int:\n    ensures:\n        result == x + 1\n")
    lint = api.lint(p.ir(), str(p.root), cases=30)["lint"]
    assert lint["weak"] == []
