"""Contract expressions follow Python semantics on the Writ value model (reference section 7)."""

from __future__ import annotations

import pytest
from writ_ir_builder import build_ir

from writ_runtime.contract import Contract
from writ_runtime.errors import EvalError
from writ_runtime.evaluator import NO_CALLS, unparse
from writ_runtime.render import render
from writ_runtime.values import EnumVal, Record

CONTRACT = """
writ ev

type Point:
    x: int
    y: int

enum Shape:
    Dot
    Circle(r: int)

def add(acc: int, x: int) -> int:
    return acc + x

def twice(x: int) -> int:
    y = x + x
    return y
"""


@pytest.fixture(scope="module")
def ev(tmp_path_factory):
    root = tmp_path_factory.mktemp("ev")
    c = Contract(build_ir(CONTRACT, "contracts/ev.writ"), str(root))

    def run(expr: str, **env):
        ir = build_ir(CONTRACT + f"\nfn probe() -> bool:\n    ensures:\n        {expr}\n", "contracts/ev.writ")
        c2 = Contract(ir, str(root))
        e = ir["fns"]["probe"]["ensures"][0]
        f = c2.compiler.compile(e, frozenset(env))
        return f({**env, "@ctx": NO_CALLS})

    run.contract = c
    return run


@pytest.mark.parametrize(
    "expr, expected",
    [
        ("-7 // 2", -4),
        ("-7 % 2", 1),
        ("7 % -2", -1),
        ("2 ** 100", 2**100),
        ("1 < 2 <= 2 < 3", True),
        ("1 < 2 > 3", False),
        ("[1, 2] < [1, 3]", True),
        ("(1, 2) == (1, 2)", True),
        ("false implies false", True),
        ("true implies false", False),
        ("true implies true implies false", False),
        ("1 if false else 2", 2),
        ('"ab" in "cabd"', True),
        ('"a" not in {"a": 1}', False),
        ("{1, 2} | {3}", {1, 2, 3}),
        ("{1, 2} & {2, 3}", {2}),
        ('{"a": 1, "b": 2} | {"b": 3}', {"a": 1, "b": 3}),
        ("[x * 2 for x in [1, 2, 3] if x != 2]", [2, 6]),
        ("{x % 2 for x in range(5)}", {0, 1}),
        ("{k: v for k, v in [(1, 2), (3, 4)]}", {1: 2, 3: 4}),
        ("[(a, b) for a in [1, 2] for b in [3] if a > 1]", [(2, 3)]),
        ("all(x > 0 for x in [1, 2])", True),
        ("any(x > 5 for x in [1, 2])", False),
        ("sum(x for x in [1, 2, 3])", 6),
        ("min([3, 1, 2])", 1),
        ("max(3, 9)", 9),
        ("sorted([3, 1, 2])", [1, 2, 3]),
        ("reversed([1, 2, 3])", [3, 2, 1]),
        ("count([1, 2, 1], 1)", 2),
        ("unique([1, 2, 1])", False),
        ("unique([[1], [2]])", True),
        ("is_sorted([1, 1, 2])", True),
        ("is_sorted([2, 1])", False),
        ("enumerate([\"a\"])", [(0, "a")]),
        ("zip([1, 2], [3, 4])", [(1, 3), (2, 4)]),
        ("fold(add, 0, [1, 2, 3])", 6),
        ("scan(add, 0, [1, 2, 3])", [1, 3, 6]),
        ("scan(add, 0, [])", []),
        ("twice(4)", 8),
        ('"a-b".split("-")', ["a", "b"]),
        ('"-".join(["a", "b"])', "a-b"),
        ('" X ".strip().lower()', "x"),
        ('{"a": 1}.get("b", 7)', 7),
        ("[3, 4][-1]", 4),
        ("[1, 2, 3][1:]", [2, 3]),
        ("abs(-3)", 3),
        ("len(set())", 0),
        ("{}", {}),
        ("1.5 / 0.5", 3.0),
    ],
)
def test_python_semantics(ev, expr, expected):
    assert ev(expr) == expected


def test_records_and_variants(ev):
    p = ev("Point(x=1, y=2)")
    assert p == Record("Point", {"x": 1, "y": 2})
    assert ev("Point(x=1, y=2).y") == 2
    assert ev("Circle(r=3) is Circle") is True
    assert ev("Dot is Circle") is False
    assert ev("Circle(r=3).r") == 3
    assert ev("Dot") == EnumVal("Shape", "Dot")
    assert render(ev("[Point(x=1, y=-2), Dot, Circle(r=1)]")) == "[Point(x=1, y=-2), Dot, Circle(r=1)]"


def test_fstrings_follow_the_reference(ev):
    assert ev('f"TX:{1}:{"a"}:{1.5}"') == "TX:1:a:1.5"
    assert ev('f"{true}/{none}/{[1, 2]}/{Point(x=1, y=2)}/{Dot}"') == 'true/none/[1, 2]/Point(x=1, y=2)/Dot'
    assert ev('f"{"q\\"t"}"') == 'q"t'


def test_integer_division_with_slash_is_an_eval_error(ev):
    with pytest.raises(EvalError):
        ev("1 / 2")


def test_missing_key_is_a_python_error(ev):
    with pytest.raises(KeyError):
        ev('{"a": 1}["b"]')


def test_unparse_round_trips_precedence():
    ir = build_ir("writ u\nfn f(a: int, b: int) -> int:\n    ensures:\n        (a + b) * 2 == a if a > 0 else b\n")
    e = ir["fns"]["f"]["ensures"][0]
    assert unparse(e) == "(a + b) * 2 == a if a > 0 else b"
    assert unparse(e, {"a": "1"}) == "(1 + b) * 2 == 1 if 1 > 0 else b"


def test_render_literals():
    assert render("a\"b\\\n\x01é") == '"a\\"b\\\\\\n\\u{1}é"'
    assert render({1, 2}) == "{1, 2}"
    assert render(set()) == "set()"
    assert render((1,)) == "(1,)"
    assert render(1e20) == "100000000000000000000.0"
    assert render(None) == "none"
