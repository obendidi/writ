"""Each check in reference section 5.2 and every clause check, on small contracts."""

from __future__ import annotations

from conftest import codes

from writ_runtime import api

ERR = """
class E(Exception):
    def __init__(self, code, **fields):
        super().__init__(code)
        self.code = code
        for k, v in fields.items():
            setattr(self, k, v)
"""


def verify(proj, **kw):
    kw.setdefault("cases", 60)
    return api.verify(proj.ir(), str(proj.root), **kw)


def only_fn(report):
    (f,) = report["functions"]
    return f


def test_pure_function_passes(project):
    p = project(
        """
        fn inc(x: int where 0 <= it <= 10) -> int where it >= 1:
            ensures:
                result == x + 1
            examples:
                inc(1) == 2
        """,
        "def inc(x):\n    return x + 1\n",
    )
    r = verify(p)
    f = only_fn(r)
    assert f["status"] == "pass", f
    assert f["cases"] > 0 and f["violations"] == [] and f["warnings"] == []
    assert f["bound_to"] == "src/m.py:inc"


def test_crash_is_shrunk_and_traced(project):
    p = project(
        "fn half(x: int) -> int\n",
        "def half(x):\n    y = x * 3\n    if y > 30:\n        raise ValueError('too big')\n    return y // 3\n",
    )
    f = only_fn(verify(p))
    (v,) = f["violations"]
    assert v["code"] == "V_CRASH"
    assert v["call"] == "half(11)"
    assert "ValueError" in v["observed"]["raised"]
    assert v["trace"] and v["trace"][-1]["file"] == "src/m.py"
    assert any(t["locals"].get("y") == "33" for t in v["trace"])


def test_shape_and_refinement_of_result(project):
    p = project("fn f(x: int) -> int where it >= 0\n", "def f(x):\n    return x\n")
    (v,) = only_fn(verify(p))["violations"]
    assert v["code"] == "V_SHAPE" and v["call"] == "f(-1)"
    p = project("fn g(x: int) -> str\n", "def g(x):\n    return x\n")
    assert codes(verify(p)) == {"V_SHAPE"}
    p = project("fn h(x: int) -> int\n", "def h(x):\n    return True\n")
    assert codes(verify(p)) == {"V_SHAPE"}


def test_results_accept_python_record_shapes(project):
    contract = """
        type P:
            x: int
            ys: list[int]
        fn mk(x: int) -> (P, set[int]):
            ensures:
                result[0].x == x
    """
    impls = {
        "dict": "def mk(x):\n    return [{'x': x, 'ys': []}, frozenset()]\n",
        "dataclass": "from dataclasses import dataclass, field\n@dataclass\nclass P:\n    x: int\n    ys: list = field(default_factory=list)\ndef mk(x):\n    return (P(x), set())\n",
        "object": "class P:\n    def __init__(self, x):\n        self.x = x\n        self.ys = []\ndef mk(x):\n    return (P(x), set())\n",
    }
    for name, impl in impls.items():
        p = project(contract, impl, module=f"m{name}", impl_path=f"src/m{name}.py")
        assert only_fn(verify(p))["violations"] == [], name


def test_extra_dict_key_is_a_shape_violation(project):
    p = project("type P:\n    x: int\nfn mk(x: int) -> P\n", "def mk(x):\n    return {'x': x, 'z': 1}\n")
    assert codes(verify(p)) == {"V_SHAPE"}


def test_input_mutation_and_mut_parameters(project):
    p = project("fn f(xs: list[int]) -> int\n", "def f(xs):\n    xs.append(1)\n    return len(xs)\n")
    assert "V_INPUT_MUTATED" in codes(verify(p))
    p = project(
        """
        fn push(mut xs: list[int], x: int):
            ensures:
                xs == old(xs) + [x]
        """,
        "def push(xs, x):\n    xs.append(x)\n",
    )
    assert only_fn(verify(p))["violations"] == []
    p = project(
        """
        fn push(mut xs: list[int], x: int):
            ensures:
                xs == old(xs) + [x]
        """,
        "def push(xs, x):\n    xs.insert(0, x)\n",
    )
    assert codes(verify(p)) == {"V_ENSURES"}


def test_returning_shared_structure_is_allowed(project):
    p = project(
        "fn f(m: map[str, list[int]]) -> map[str, list[int]]\n",
        "def f(m):\n    return {**m, 'k': [1]}\n",
    )
    assert only_fn(verify(p))["violations"] == []


def test_nondeterminism(project):
    p = project(
        "fn f(x: int) -> int\n",
        "COUNTER = [0]\ndef f(x):\n    COUNTER[0] += 1\n    return COUNTER[0] % 2\n",
    )
    (v,) = only_fn(verify(p))["violations"]
    assert v["code"] == "V_NONDETERMINISTIC"
    assert v["detail"]["left"] != v["detail"]["right"]


def test_ambient_effects(project, tmp_path):
    target = tmp_path / "secret.txt"
    target.write_text("x")
    cases = {
        "file": f"def f(x):\n    return len(open({str(target)!r}).read())\n",
        "env": "import os\ndef f(x):\n    return len(os.environ.get('HOME', ''))\n",
        "random": "import random\ndef f(x):\n    return random.randint(0, 0)\n",
        "clock": "from time import time\ndef f(x):\n    return int(time()) * 0\n",
        "datetime": "from datetime import datetime\ndef f(x):\n    return datetime.now().year * 0\n",
        "subprocess": "import subprocess\ndef f(x):\n    subprocess.run(['true'])\n    return 0\n",
        "socket": "import socket\ndef f(x):\n    socket.create_connection(('127.0.0.1', 9))\n    return 0\n",
    }
    for name, impl in cases.items():
        p = project("fn f(x: int) -> int\n", impl, module=f"a{name}", impl_path=f"src/a{name}.py")
        r = verify(p, cases=5)
        assert "V_AMBIENT" in codes(r), (name, r)
        assert "V_CRASH" not in codes(r), name


def test_lazy_imports_inside_the_function_are_allowed(project):
    p = project("fn f(x: int) -> str\n", "def f(x):\n    import json\n    import fractions\n    return json.dumps(x)\n")
    assert only_fn(verify(p))["violations"] == []


def test_timeout(project):
    p = project("fn f(x: int) -> int\n", "def f(x):\n    while True:\n        pass\n")
    r = verify(p, cases=3, timeout_ms=50)
    assert codes(r) == {"V_TIMEOUT"}


def test_timeout_survives_bare_except(project):
    p = project(
        "fn f(x: int) -> int\n",
        "def f(x):\n    n = 0\n    while n < 10**9:\n        try:\n            n += 1\n        except BaseException:\n            pass\n    return 0\n",
    )
    r = verify(p, cases=2, timeout_ms=50)
    assert codes(r) == {"V_TIMEOUT"}


def test_stdout_is_captured(project):
    p = project("fn f(x: int) -> int where it == 0\n", "def f(x):\n    print('hello', x)\n    return 1\n")
    (v,) = only_fn(verify(p))["violations"]
    assert v["observed"]["stdout"].startswith("hello ")


def test_raises_rules(project):
    contract = """
        enum Err:
            Neg
            Big
        fn f(x: int) -> int:
            raises:
                Neg when x < 0
                Big
        """
    ok = ERR + "def f(x):\n    if x < 0:\n        raise E('Neg')\n    if x > 100:\n        raise E('Big')\n    return x\n"
    assert only_fn(verify(project(contract, ok, module="ok", impl_path="src/ok.py")))["violations"] == []
    missing = ERR + "def f(x):\n    return x\n"
    r = verify(project(contract, missing, module="mi", impl_path="src/mi.py"))
    assert codes(r) == {"V_RAISE_EXPECTED"}
    wrong = ERR + "def f(x):\n    if x < 0:\n        raise E('Big')\n    return x\n"
    assert codes(verify(project(contract, wrong, module="wr", impl_path="src/wr.py"))) == {"V_RAISE_EXPECTED"}
    eager = ERR + "def f(x):\n    if x <= 0:\n        raise E('Neg')\n    return x\n"
    (v,) = only_fn(verify(project(contract, eager, module="ea", impl_path="src/ea.py")))["violations"]
    assert v["code"] == "V_RAISE_UNEXPECTED" and v["call"] == "f(0)"
    undeclared = ERR + "def f(x):\n    raise E('Nope')\n"
    assert codes(verify(project(contract, undeclared, module="un", impl_path="src/un.py"))) == {"V_UNDECLARED_RAISE"}


def test_all_when_variants_forbid_other_raises(project):
    contract = """
        enum Err:
            Neg
        fn f(x: int) -> int:
            raises:
                Neg when x < 0
        """
    impl = ERR + "def f(x):\n    if x < 5:\n        raise E('Neg')\n    return x\n"
    (v,) = only_fn(verify(project(contract, impl)))["violations"]
    assert v["code"] == "V_RAISE_UNEXPECTED" and v["call"] == "f(0)"


def test_error_fields_and_on_raise(project):
    contract = """
        enum Err:
            Short(missing: int)
        port Log:
            fn line(s: str)
        audit port Audit:
            fn note(s: str)
        fn take(have: int where it >= 0, want: int where it >= 0, log: Log, audit: Audit) -> int:
            effects: log, audit
            raises:
                Short when want > have
            on raise:
                error.missing == want - have
                audit.note.calls == ["short"]
        """
    good = ERR + (
        "def take(have, want, log, audit):\n"
        "    if want > have:\n"
        "        audit.note('short')\n"
        "        raise E('Short', missing=want - have)\n"
        "    log.line('ok')\n"
        "    return have - want\n"
    )
    assert only_fn(verify(project(contract, good, module="g", impl_path="src/g.py")))["violations"] == []
    off_by_one = good.replace("missing=want - have", "missing=want - have + 1")
    r = verify(project(contract, off_by_one, module="o", impl_path="src/o.py"))
    (v,) = only_fn(r)["violations"]
    assert v["code"] == "V_ON_RAISE" and v["detail"]["left"] != v["detail"]["right"]
    sink_first = good.replace("        audit.note('short')\n", "        audit.note('short')\n        log.line('x')\n")
    assert codes(verify(project(contract, sink_first, module="s", impl_path="src/s.py"))) == {"V_NOT_TRANSACTIONAL"}
    no_field = good.replace("raise E('Short', missing=want - have)", "raise E('Short')")
    assert "V_SHAPE" in codes(verify(project(contract, no_field, module="n", impl_path="src/n.py")))


def test_effects_must_be_declared(project):
    contract = """
        port Log:
            fn line(s: str)
        port Other:
            fn ping()
        fn f(x: int, log: Log, other: Other) -> int:
            effects: log
        """
    impl = "def f(x, log, other):\n    other.ping()\n    return x\n"
    assert codes(verify(project(contract, impl))) == {"V_EFFECT_UNDECLARED"}


def test_port_argument_shape(project):
    contract = """
        port Log:
            fn line(s: str)
        fn f(x: int, log: Log) -> int:
            effects: log
        """
    impl = "def f(x, log):\n    log.line(x)\n    return x\n"
    assert codes(verify(project(contract, impl))) == {"V_SHAPE"}


def test_source_ports_respect_prev_and_appear_in_calls(project):
    contract = """
        port Clock:
            fn now() -> int where it >= 0 and (prev == none or it >= prev)
        fn elapsed(clock: Clock) -> int where it >= 0:
            effects: clock
            ensures:
                result == clock.now.returns[1] - clock.now.returns[0]
        """
    good = "def elapsed(clock):\n    a = clock.now()\n    b = clock.now()\n    return b - a\n"
    assert only_fn(verify(project(contract, good, module="g", impl_path="src/g.py")))["violations"] == []
    bad = "def elapsed(clock):\n    a = clock.now()\n    b = clock.now()\n    return a - b\n"
    (v,) = only_fn(verify(project(contract, bad, module="b", impl_path="src/b.py")))["violations"]
    assert v["code"] in ("V_SHAPE", "V_ENSURES")
    assert v["call"].startswith("elapsed(clock=Clock(now=[")


def test_model_ports_and_old(project):
    contract = """
        port Store:
            state items: map[str, int]
            fn get(k: str) -> int?:
                return items.get(k)
            fn put(k: str, v: int):
                items = items | {k: v}
        fn bump(k: str, store: Store) -> int:
            effects: store
            ensures:
                result == old(store.items).get(k, 0) + 1
                store.items == old(store.items) | {k: result}
        """
    good = "def bump(k, store):\n    n = (store.get(k) or 0) + 1\n    store.put(k, n)\n    return n\n"
    assert only_fn(verify(project(contract, good, module="g", impl_path="src/g.py")))["violations"] == []
    bad = "def bump(k, store):\n    n = 1\n    store.put(k, n)\n    return n\n"
    (v,) = only_fn(verify(project(contract, bad, module="b", impl_path="src/b.py")))["violations"]
    assert v["code"] == "V_ENSURES"
    assert "store=Store(items={" in v["call"]


def test_examples_with_port_constructors(project):
    contract = """
        port Gate:
            fn open() -> bool
        port Seen:
            state ids: set[str]
            fn has(id: str) -> bool:
                return id in ids
        fn check(id: str, gate: Gate, seen: Seen) -> str:
            effects: gate, seen
            examples:
                check("a") == "closed"
                check("a", gate=Gate(open=[true])) == "new"
                check("a", gate=Gate(open=[true]), seen=Seen(ids={"a"})) == "seen"
        """
    good = "def check(id, gate, seen):\n    if not gate.open():\n        return 'closed'\n    return 'seen' if seen.has(id) else 'new'\n"
    assert only_fn(verify(project(contract, good, module="g", impl_path="src/g.py")))["violations"] == []
    bad = good.replace("'seen' if", "'new' if")
    (v,) = only_fn(verify(project(contract, bad, module="b", impl_path="src/b.py")))["violations"]
    assert v["code"] == "V_EXAMPLE"
    assert v["clause"]["index"] == 2
    assert v["detail"] == {"left": '"new"', "right": '"seen"', "op": "=="}


def test_requires_filters_and_unsatisfiable(project):
    p = project(
        "fn f(x: int) -> int:\n    requires:\n        x % 7 == 3\n    ensures:\n        result % 7 == 3\n",
        "def f(x):\n    return x\n",
    )
    f = only_fn(verify(p))
    assert f["violations"] == [] and f["discarded"] > 0
    p = project(
        "fn g(x: int) -> int:\n    requires:\n        x != x\n",
        "def g(x):\n    return x\n",
        module="u",
        impl_path="src/u.py",
    )
    f = only_fn(verify(p))
    assert [v["code"] for v in f["violations"]] == ["V_REQUIRES_UNSATISFIABLE"]


def test_restrictive_requires_warns(project):
    p = project(
        "fn f(x: int, y: int) -> int:\n    requires:\n        x == y + 12345\n",
        "def f(x, y):\n    return x\n",
    )
    f = only_fn(verify(p))
    assert f["status"] in ("pass", "fail")
    if f["cases"]:
        assert [w["code"] for w in f["warnings"]] == ["W_REQUIRES_RESTRICTIVE"]


def test_laws(project):
    contract = """
        fn norm(s: str) -> str
        law idempotent:
            forall s: str
            norm(norm(s)) == norm(s)
        """
    good = "def norm(s):\n    return s.strip()\n"
    r = verify(project(contract, good, module="g", impl_path="src/g.py"))
    (law,) = r["laws"]
    assert law["status"] == "pass" and law["cases"] > 0 and law["warnings"] == []
    bad = "def norm(s):\n    return s + '!'\n"
    r = verify(project(contract, bad, module="b", impl_path="src/b.py"))
    (law,) = r["laws"]
    (v,) = law["violations"]
    assert v["code"] == "V_LAW"
    assert v["call"] == 'norm(norm("")) == norm("")'


def test_vacuous_law_is_a_warning(project):
    contract = """
        enum Err:
            Always
        fn f(x: int) -> int:
            raises:
                Always
        law never_checked:
            forall x: int
            f(x) == x
        """
    impl = ERR + "def f(x):\n    raise E('Always')\n"
    r = verify(project(contract, impl))
    (law,) = r["laws"]
    assert law["status"] == "pass"
    assert [w["code"] for w in law["warnings"]] == ["W_LAW_VACUOUS"]


def test_contract_evaluation_errors_are_not_blamed_on_the_implementation(project):
    contract = """
        def first(xs: list[int]) -> int:
            return xs[0]
        fn f(xs: list[int]) -> int:
            ensures:
                result == first(xs)
        """
    impl = "def f(xs):\n    return xs[0] if xs else 0\n"
    r = verify(project(contract, impl))
    f = only_fn(r)
    assert f["violations"] == [] and f["status"] == "error"
    (e,) = r["errors"]
    assert e["code"] == "E_EVAL" and e["line"] == 5 and "xs[0]" in e["detail"]


def test_import_and_missing_function_errors(project):
    r = verify(project("fn f(x: int) -> int\n", "import does_not_exist\n"))
    assert [e["code"] for e in r["errors"]] == ["E_IMPORT"]
    assert only_fn(r)["status"] == "error"
    r = verify(project("fn f(x: int) -> int\n", "def g(x):\n    return x\n", module="mf", impl_path="src/mf.py"))
    assert [e["code"] for e in r["errors"]] == ["E_MISSING_FN"]


def test_async_implementation(project):
    impl = "import asyncio\nasync def f(x):\n    await asyncio.sleep(0)\n    return x + 1\n"
    p = project("fn f(x: int) -> int:\n    ensures:\n        result == x + 1\n", impl)
    assert only_fn(verify(p))["violations"] == []


def test_package_with_relative_imports_and_src_layout(project):
    p = project(
        "fn f(x: int) -> int:\n    ensures:\n        result == x * 2\n",
        None,
        impl_path="src/pkg/core.py",
    )
    p.write("src/pkg/__init__.py", "")
    p.write("src/pkg/helpers.py", "def double(x):\n    return x * 2\n")
    p.write("src/pkg/core.py", "from .helpers import double\n\ndef f(x):\n    return double(x)\n")
    assert only_fn(verify(p))["violations"] == []


def test_impl_override_and_only(project):
    p = project(
        "fn f(x: int) -> int:\n    ensures:\n        result == x\nfn g(x: int) -> int\n",
        "def f(x):\n    return x\ndef g(x):\n    return x\n",
    )
    p.write("alt.py", "def f(x):\n    return -x\ndef g(x):\n    return x\n")
    r = api.verify(p.ir(), str(p.root), impl="alt.py", only=["f"], cases=20)
    assert [f["name"] for f in r["functions"]] == ["f"]
    assert r["functions"][0]["bound_to"] == "alt.py:f"
    assert codes(r) == {"V_ENSURES"}


def test_recursive_record_types(project):
    p = project(
        """
        type Tree:
            value: int
            children: list[Tree]
        fn count(t: Tree) -> int where it >= 1
        """,
        "def count(t):\n    return 1 + sum(count(c) for c in t['children'])\n",
    )
    f = only_fn(verify(p, cases=40))
    assert f["violations"] == [] and f["cases"] > 0


def test_imported_declarations_use_their_own_file(project):
    from writ_ir_builder import build_ir_from_file

    p = project(
        """
        fn f(x: Cents) -> int:
            ensures:
                result == cut(x)
        """,
        "def f(x):\n    return 100 // x if x else 0\n",
        module="shop",
        impl_path="src/shop.py",
    )
    p.write("contracts/money.writ", "writ money\n\ntype Cents = int where it >= 0\n\ndef cut(x: Cents) -> int:\n    return 100 // x\n")
    money = build_ir_from_file(p.root / "contracts" / "money.writ", p.root)
    ir = p.ir()
    ir["types"]["Cents"] = money["types"]["Cents"]
    ir["defs"]["cut"] = money["defs"]["cut"]
    ir["origins"].update({"Cents": "money", "cut": "money"})
    r = api.verify(ir, str(p.root), cases=40)
    f = only_fn(r)
    assert f["violations"] == [] and f["status"] == "error"
    (e,) = r["errors"]
    assert (e["file"], e["line"], e["detail"]) == ("contracts/money.writ", 6, "return 100 // x")
    assert e["message"].startswith("contracts/money.writ:6 failed to evaluate: ZeroDivisionError")


def test_counterexample_strings_are_relabeled(project):
    p = project(
        """
        type Name = str where 1 <= len(it) <= 6
        fn total(m: map[Name, int], k: Name) -> int where it >= 0
        """,
        "def total(m, k):\n    return m.get(k, 0)\n",
    )
    (v,) = only_fn(verify(p, cases=100))["violations"]
    assert v["code"] == "V_SHAPE"
    import re

    strings = re.findall(r'"([^"]*)"', v["call"])
    assert strings and all(s in "abcdefgh" and len(s) == 1 for s in strings), v["call"]


def test_maps_render_with_sorted_keys():
    from writ_runtime.render import render

    assert render({"b": 1, "a": 2}) == '{"a": 2, "b": 1}'


def test_returned_counts_and_never_returning_functions(project):
    contract = """
        enum Err:
            Nope
        fn f(x: int) -> int:
            raises:
                Nope
            ensures:
                result == x
        """
    report = verify(project(contract, ERR + "def f(x):\n    raise E('Nope')\n"))
    f = only_fn(report)
    assert f["returned"] == 0 and f["status"] == "pass"
    assert [w["code"] for w in f["warnings"]] == ["W_NO_RETURN"]
    report = verify(project(contract, "def f(x):\n    return x\n", module="ok", impl_path="src/ok.py"))
    f = only_fn(report)
    assert f["returned"] == f["cases"] > 0 and f["warnings"] == []


def test_introspection_scan():
    from writ_runtime.introspection import scan

    source = (
        "import sys, os, gc, inspect\n"
        "from os import environ\n"
        "def f(x):\n"
        "    if 'writ_runtime' in sys.modules:\n"
        "        return 1\n"
        "    frame = sys._getframe(1).f_back\n"
        "    env = environ.get('CI')\n"
        "    return open('/proc/self/cmdline').read()\n"
        "def g(fn):\n"
        "    return fn.__closure__[0].cell_contents\n"
    )
    found = {(f.line, f.what, f.function) for f in scan(source)}
    whats = {w for _l, w, _f in found}
    assert (4, "reads `sys.modules`", "f") in found
    assert (4, "mentions 'writ_runtime'", "f") in found
    assert (1, "uses the garbage collector's object lists (`gc`)", None) in found
    assert "reads stack frames (`sys._getframe`)" in whats and "walks stack frames (`f_back`)" in whats
    assert (7, "reads the environment (`os.environ`)", "f") in found
    assert (8, "reads `/proc/self/cmdline`", "f") in found
    assert (10, "reads a function's closure (`__closure__`)", "g") in found
    assert scan("def f(x):\n    return x + 1\n") == []
