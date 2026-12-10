"""Generation reaches long inputs, big integers, and text in the contract's own syntax (adversarial case 05)."""

from __future__ import annotations

from conftest import codes

from writ_runtime import api

SLUG = """
fn slugify(title: str) -> str where all(c in "abcdefghijklmnopqrstuvwxyz0123456789-" for c in it):
    ensures:
        all(w in result.split("-") for w in title.lower().split(" ") if w != "" and all(c in "abcdefghijklmnopqrstuvwxyz0123456789" for c in w))
    examples:
        slugify("Hello World") == "hello-world"
"""

GOLDEN = (
    "import re, unicodedata\n"
    "def slugify(title):\n"
    "    t = unicodedata.normalize('NFKD', title).encode('ascii', 'ignore').decode('ascii')\n"
    "    return re.sub(r'[^a-z0-9]+', '-', t.lower()).strip('-')\n"
)


def verify(proj, **kw):
    kw.setdefault("cases", 200)
    return api.verify(proj.ir(), str(proj.root), **kw)


def fn_entry(report):
    (f,) = report["functions"]
    return f


def test_long_inputs_are_reached(project):
    capped = GOLDEN.replace(".strip('-')\n", ".strip('-')[:32].strip('-')\n")
    report = verify(project(SLUG, capped))
    assert "V_ENSURES" in codes(report)


def test_big_integers_are_reached(project):
    impl = "def f(x):\n    return x if abs(x) < 2**31 else 0\n"
    report = verify(project("fn f(x: int) -> int:\n    ensures:\n        result == x\n", impl))
    assert "V_ENSURES" in codes(report)


def test_strings_are_built_from_the_contract_text(project):
    """A parser that only fails on its own syntax (two `=>` separators) is reached through the contract's
    string literals; random text almost never contains `=>` twice."""
    contract = """
        fn key_of(line: str) -> str:
            examples:
                key_of("name=>Ada") == "name"
                key_of("plain") == "plain"
        """
    impl = (
        "def key_of(line):\n"
        "    if '=>' in line:\n"
        "        key, _value = line.split('=>')\n"
        "        return key\n"
        "    return line\n"
    )
    assert "V_CRASH" in codes(verify(project(contract, impl)))


def test_timeouts_only_on_large_values_are_a_warning(project):
    """A count parameter that is fast on normal-size values and too slow on huge ones gets W_TIMEOUT_LARGE
    (bound the parameter); a timeout on a normal-size case stays V_TIMEOUT."""
    contract = "fn total(n: int where it >= 0) -> int:\n    ensures:\n        result == n\n"
    counts = "def total(n):\n    c = 0\n    for _ in range(n):\n        c += 1\n    return c\n"
    f = fn_entry(verify(project(contract, counts), timeout_ms=200))
    assert f["status"] == "pass" and f["violations"] == []
    (w,) = [w for w in f["warnings"] if w["code"] == "W_TIMEOUT_LARGE"]
    assert w["param"] == "n" and int(w["value"]) > 2**16
    assert "bound this parameter with `where it <= N` in the contract" in w["message"]

    spins = "def total(n):\n    while n % 8 == 3:\n        pass\n    return n\n"
    f = fn_entry(verify(project(contract, spins, module="spin", impl_path="src/spin.py"), cases=60, timeout_ms=200))
    assert [v["code"] for v in f["violations"]] == ["V_TIMEOUT"]
    assert not [w for w in f["warnings"] if w["code"] == "W_TIMEOUT_LARGE"]
