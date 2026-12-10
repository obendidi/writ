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
