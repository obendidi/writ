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


def _passing(lint: dict, fn: str) -> list[str]:
    out = []
    for w in lint["weak"]:
        if w["fn"] == fn:
            out += [w["impl"], *w.get("also", [])]
    return out


def test_weakened_ledger_contract_reports_what_passes_trivially():
    ir, root = example_ir("ledger")
    weak = copy.deepcopy(ir)
    fn = weak["fns"]["apply_batch"]
    fn["ensures"] = []
    for clause in fn["raises"]:
        clause["when"] = None
    lint = api.lint(weak, root, seed=0)["lint"]
    (entry,) = lint["weak"]
    assert entry["fn"] == "apply_batch"
    assert entry["message"].startswith(f"a function that {entry['impl']} satisfies this contract")
    passing = _passing(lint, "apply_batch")
    assert "memorizes the examples and otherwise returns its argument `balances` unchanged" in passing
    assert not any(p.startswith("always raises") for p in passing)


def test_conditions_are_not_free(project):
    """A trivial program memorizes examples but does not evaluate the contract: a state machine whose
    examples and `when` conditions pin every outcome is not weak."""
    p = project(
        """
        enum State:
            Draft
            Sent
            Paid
        enum Err:
            Illegal
        fn next_state(s: State, pay: bool) -> State:
            raises:
                Illegal when s is Paid or (s is Draft and pay)
            examples:
                next_state(Draft, false) == Sent
                next_state(Sent, true) == Paid
                next_state(Sent, false) == Sent
                next_state(Paid, false) raises Illegal
                next_state(Paid, true) raises Illegal
                next_state(Draft, true) raises Illegal
        """
    )
    assert api.lint(p.ir(), str(p.root), cases=60)["lint"]["weak"] == []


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
    (entry,) = lint["weak"]
    assert entry["impl"] == "always raises Nope"
    assert {"returns its argument `x` unchanged", "returns the zero value 0"} <= set(entry["also"])
    assert entry["message"].endswith("(2 other trivial implementation(s) also do)")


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
    assert "memorizes the examples and otherwise returns its argument `x` unchanged" in _passing(lint, "double")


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


def test_lint_reports_raising_an_unconditional_variant_everywhere(project):
    """Adversarial case 10's pattern where nothing else constrains raising: answer the examples, raise the
    variant that has no `when` everywhere else. (Where a `when` must be honored, lint cannot see this
    without evaluating the contract; `returned` = 0 and W_NO_RETURN, an error under `--ci`, catch it in
    verify.)"""
    p = project(
        """
        enum Err:
            Insufficient
        fn pay(have: map[str, int], who: str, amount: int where it > 0) -> map[str, int]:
            requires:
                who in have
            raises:
                Insufficient
            ensures:
                result[who] == have[who] - amount
            examples:
                pay({"a": 10}, "a", 3) == {"a": 7}
        """
    )
    (entry,) = api.lint(p.ir(), str(p.root), cases=60)["lint"]["weak"]
    passing = [entry["impl"], *entry["also"]]
    assert "memorizes the examples and otherwise raises Insufficient" in passing
