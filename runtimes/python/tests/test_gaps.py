"""`gaps`: mutants that survive the contract, shown with a witness (runtime protocol section 3.3)."""

from __future__ import annotations

from conftest import example_ir

from writ_runtime import api
from writ_runtime.mutate import apply, enumerate_mutants
from writ_runtime.ports import ReplayResponder, ZeroResponder
from writ_runtime.session import Case, Session

ERR = """
class E(Exception):
    def __init__(self, code):
        super().__init__(code)
        self.code = code
"""


def _gap_shape(g: dict):
    assert set(g) == {"id", "fn", "call", "question", "options", "examples"}
    options = g["options"]
    assert len(options) >= 2
    assert options[0]["label"] == "A" and options[0]["source"].startswith("current implementation")
    for letter, o in zip("ABCDEFGH", options):
        assert o["label"] == letter
        assert g["examples"][letter].startswith(g["call"] + " ")
    for o in options[1:]:
        assert o["source"].startswith("mutant: ")
    assert len({o["outcome"] for o in options}) == len(options)


def _recheck(report_internal, ir, root):
    """Re-run every witness from scratch: each behavior shown as an option must satisfy the full contract
    and produce that option's outcome."""
    prep = api.Prepared(ir, root, None)
    session = Session(prep.contract, pool=prep.pool, impl_display=prep.display, impl_path=prep.path)
    pools = {fn.pool for item in report_internal.get("witnesses", []) for fn in item["impls"].values()}
    try:
        _recheck_with(session, report_internal)
    finally:
        prep.close()
        for pool in pools:
            pool.close()


def _recheck_with(session, report_internal):
    for item in report_internal.get("witnesses", []):
        w, gap = item["witness"], item["gap"]
        shown = {o["outcome"] for o in gap["options"]}
        for label, _outcome, valid in w.outcomes:
            if not valid:
                continue
            o = session.runner.run(
                w.spec, item["impls"][label], w.args, w.port_states, ReplayResponder(w.recorded, ZeroResponder())
            )
            assert session.check(Case(w.spec, w.args, w.port_states, o)) == [], (label, gap)
            assert o.describe() in shown, (label, o.describe(), gap)


def test_slug_gap_asks_about_non_ascii_letters():
    ir, root = example_ir("slug")
    internal: dict = {}
    report = api.gaps(ir, root, seed=0, _internal=internal)
    assert report["command"] == "gaps" and report["errors"] == []
    gaps = report["gaps"]
    assert gaps
    for g in gaps:
        _gap_shape(g)
        assert g["fn"] == "slugify"
    non_ascii = [g for g in gaps if any(ord(ch) > 127 for ch in g["call"])]
    assert non_ascii, gaps
    g = non_ascii[0]
    assert g["question"] == "Your contract allows two different results for this input. Which is right?"
    assert g["call"] == 'slugify("Café")'
    assert g["examples"] == {"A": 'slugify("Café") == "cafe"', "B": 'slugify("Café") == "caf"'}
    _recheck(internal, ir, root)


def test_ledger_gaps_have_valid_witnesses():
    ir, root = example_ir("ledger")
    internal: dict = {}
    report = api.gaps(ir, root, seed=0, _internal=internal)
    assert report["errors"] == []
    for g in report["gaps"]:
        _gap_shape(g)
    _recheck(internal, ir, root)


def test_open_raise_choice_becomes_a_question(project):
    p = project(
        """
        enum Err:
            TooBig
        fn clamp(x: int where 0 <= it <= 20) -> int where 0 <= it <= 10:
            raises:
                TooBig
            ensures:
                result == x
            examples:
                clamp(3) == 3
        """,
        ERR + "def clamp(x):\n    if x > 10:\n        raise E('TooBig')\n    return x\n",
    )
    internal: dict = {}
    report = api.gaps(p.ir(), str(p.root), cases=100, _internal=internal)
    gaps = report["gaps"]
    assert gaps, report
    g = gaps[0]
    _gap_shape(g)
    assert g["call"] == "clamp(10)"
    assert g["question"] == "Your contract allows two different outcomes for this input. Which is right?"
    assert {g["examples"]["A"], g["examples"]["B"]} == {"clamp(10) == 10", "clamp(10) raises TooBig"}
    assert g["options"][1]["source"] == "mutant: src/m.py:6 `>` changed to `>=`"
    _recheck(internal, p.ir(), str(p.root))


def test_max_per_fn_caps_questions(project):
    p = project(
        """
        fn f(a: int, b: int, c: int) -> int where it >= 0
        """,
        "def f(a, b, c):\n    x = abs(a)\n    y = abs(b)\n    z = abs(c)\n    return x + y + z\n",
    )
    report = api.gaps(p.ir(), str(p.root), cases=60, max_per_fn=2)
    assert len(report["gaps"]) <= 2
    assert [g["id"] for g in report["gaps"]] == [f"f-{i}" for i in range(1, len(report["gaps"]) + 1)]


def test_gaps_need_a_python_bind(project):
    p = project("fn f(x: int) -> int\n")
    report = api.gaps(p.ir(), str(p.root))
    assert [e["code"] for e in report["errors"]] == ["E_IMPORT"]


def test_mutation_operators():
    src = (
        "def f(xs, k):\n"
        "    total = 0\n"
        "    for x in xs:\n"
        "        if x < k and x != 3:\n"
        "            total += x * 2\n"
        "    log(total)\n"
        "    return str(total).strip()\n"
    )
    descs = {(m.line, m.desc) for m in enumerate_mutants(src)}
    assert (4, "`<` changed to `<=`") in descs
    assert (4, "`!=` changed to `==`") in descs
    assert (4, "`and` changed to `or`") in descs
    assert (4, "condition negated") in descs
    assert (5, "`+` changed to `-`") in descs
    assert (5, "`*` changed to `//`") in descs
    assert (5, "constant 2 changed to 3") in descs
    assert (6, "call to log(...) removed") in descs
    assert (7, "return value replaced by None") in descs
    assert (7, "str(...) replaced by its argument") in descs
    assert (7, ".strip(...) removed") in descs
    for m in enumerate_mutants(src):
        compile(apply(src, m), "<m>", "exec")


TRUNCATING = ERR + '''
def scale(cents, rate):
    product = cents * rate
    if product >= 0:
        return product // 10000
    return -((-product) // 10000)
'''


def test_rounding_question_sits_on_an_exact_half(project):
    p = project(
        """
        fn scale(cents: int, rate: int where 1 <= it <= 20000) -> int:
            ensures:
                abs(result * 10000 - cents * rate) < 10000
            examples:
                scale(50, 20000) == 100
                scale(1, 1) == 0
        """,
        TRUNCATING,
    )
    internal: dict = {}
    report = api.gaps(p.ir(), str(p.root), cases=100, _internal=internal)
    gaps = report["gaps"]
    assert gaps, report
    first = gaps[0]
    _gap_shape(first)
    w = internal["witnesses"][0]["witness"]
    assert (w.args["cents"] * w.args["rate"]) % 10000 == 5000, first["call"]
    assert "it does not say how `product // 10000` rounds" in first["question"]
    sources = " ".join(o["source"] for o in first["options"])
    assert "round half away from zero" in sources and "truncate toward zero" in sources
    _recheck(internal, p.ir(), str(p.root))


def test_range_question_sits_on_the_end(project):
    p = project(
        """
        fn active(start: int, end: int, now: int) -> bool:
            requires:
                start <= end
            ensures:
                result implies start <= now and now <= end
        """,
        "def active(start, end, now):\n    return start <= now <= end\n",
    )
    internal: dict = {}
    report = api.gaps(p.ir(), str(p.root), cases=100, _internal=internal)
    ranged = [i for i in internal.get("witnesses", []) if "includes its ends" in i["gap"]["question"]]
    assert ranged, report["gaps"]
    w = ranged[0]["witness"]
    assert w.args["now"] in (w.args["start"], w.args["end"]), ranged[0]["gap"]["call"]
    _recheck(internal, p.ir(), str(p.root))


def test_port_call_only_differences_are_unrecordable(project):
    p = project(
        """
        port Log:
            fn line(s: str)
        fn double(x: int, log: Log) -> int:
            effects: log
            ensures:
                result == x * 2
        """,
        "def double(x, log):\n    log.line('doubling')\n    return x * 2\n",
    )
    report = api.gaps(p.ir(), str(p.root), cases=60)
    assert report["gaps"] == []
    (entry,) = [u for u in report["unrecordable"] if "line(...) removed" in u["site"]][:1]
    assert entry["fn"] == "double" and entry["call"].startswith("double(")
    assert "port calls" in entry["reason"]
