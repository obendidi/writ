"""Convention mutants: exact helpers, the sites `mutate.py` finds, and the rewrites it applies."""

from __future__ import annotations

import types
from decimal import Decimal
from fractions import Fraction

import pytest

from writ_runtime import conventions
from writ_runtime.mutate import Context, apply, compile_mutant, enumerate_mutants, probe_for


@pytest.mark.parametrize(
    "q, expected",
    [
        (Fraction(5, 2), {"floor": 2, "ceil": 3, "trunc": 2, "half_up": 3, "half_away": 3, "half_even": 2}),
        (Fraction(-5, 2), {"floor": -3, "ceil": -2, "trunc": -2, "half_up": -2, "half_away": -3, "half_even": -2}),
        (Fraction(7, 10), {"floor": 0, "ceil": 1, "trunc": 0, "half_up": 1, "half_away": 1, "half_even": 1}),
        (Fraction(3, 2), {"floor": 1, "ceil": 2, "trunc": 1, "half_up": 2, "half_away": 2, "half_even": 2}),
        (Fraction(4), {m: 4 for m in conventions.MODES}),
    ],
)
def test_rounding_modes_are_exact(q, expected):
    assert {m: conventions.round_fraction(q, m) for m in conventions.MODES} == expected


def test_division_helpers_match_python_where_they_should():
    assert conventions.div(7, 2, "floor") == 7 // 2
    assert conventions.div(-7, 2, "floor") == -7 // 2
    assert conventions.div(5000, 10000, "half_up") == 1
    assert conventions.div(5000, 10000, "half_even") == 0
    assert conventions.div(10**30 + 5, 10, "half_away") == 10**29 + 1
    assert conventions.div(7.5, 2.0, "trunc") == 3.0 and isinstance(conventions.div(7.5, 2.0, "trunc"), float)
    with pytest.raises(ZeroDivisionError):
        conventions.div(1, 0, "ceil")
    assert conventions.to_int(2.5, "half_even") == round(2.5)
    assert conventions.to_int(-2.7, "trunc") == int(-2.7)
    assert conventions.to_int("12", "ceil") == 12
    assert conventions.round_n(2.675, 2, "half_even") == round(2.675, 2)
    assert conventions.round_n(Decimal("2.675"), 2, "half_away") == Decimal("2.68")
    assert conventions.norm("  Ab ", "strip_lower") == "ab" and conventions.norm(3, "lower") == 3
    assert conventions.sort_list([3, 1, 2]) == [1, 2, 3] and conventions.sort_list("ba") == "ba"


SOURCE = '''
import math
from decimal import ROUND_HALF_UP


def scale(cents, rate):
    product = cents * rate
    q = product // 10000
    r = int(product / 10000)
    s = round(product / 10000)
    t = math.floor(product / 10000)
    return q + r + s + t


def active(start, end, now):
    return start <= now <= end


def between(lo, hi, x):
    return x >= lo and x <= hi


def names(items):
    return sorted(items)


def listing(xs):
    return [x * 2 for x in xs]


def slug(title):
    return title


def apply_all(events, log):
    for e in events:
        if e < 0:
            raise ValueError(e)
        log.append(e)
    for e in events:
        log.append(-e)


def mode():
    return ROUND_HALF_UP
'''


def _families(mutants):
    out = {}
    for m in mutants:
        if m.family:
            out.setdefault((m.family, m.site), []).append(m)
    return out


def test_convention_sites_are_found():
    ctx = Context(list_returning={"listing"}, str_params={"slug": ["title"]})
    mutants = enumerate_mutants(SOURCE, ctx)
    families = _families(mutants)
    rounding = [ms for (fam, _site), ms in families.items() if fam == "rounding"]
    labels = sorted(sorted(m.label for m in ms) for ms in rounding)
    assert len(rounding) == 5  # //, int(), round(), math.floor(), ROUND_HALF_UP
    floor_div = next(ms for ms in rounding if ms[0].subject == "product // 10000")
    assert {m.label for m in floor_div} == {conventions.MODE_LABELS[m] for m in conventions.MODES if m != "floor"}
    assert floor_div[0].site_label == "round down (floor)"
    assert any("round half away from zero" in group for group in labels)
    ranges = [ms for (fam, _site), ms in families.items() if fam == "range"]
    assert len(ranges) == 2 and all(len(ms) == 3 for ms in ranges)
    assert {m.label for m in ranges[0]} == {"`start < now <= end`", "`start <= now < end`", "`start < now < end`"}
    order = [m.label for (fam, _s), ms in families.items() if fam == "order" for m in ms]
    assert {"kept in input order", "sorted descending", "returned sorted ascending"} <= set(order)
    norm = [m.label for (fam, _s), ms in families.items() if fam == "normalize" for m in ms]
    assert "`title` lowercased" in norm
    seq = [m.desc for (fam, _s), ms in families.items() if fam == "sequence" for m in ms]
    assert any("merged into one pass" in d for d in seq)
    assert any("every item is checked before any is applied" in d for d in seq)
    for m in mutants:
        compile(apply(SOURCE, m), "<m>", "exec")


def _load(source, m):
    """Run a mutant here (the runtime runs them in the subject process)."""
    mod = types.ModuleType("mod")
    mod.__dict__["_writ_conv"] = conventions
    exec(compile_mutant(source, m, "<mod>"), mod.__dict__)  # noqa: S102
    return mod


def test_rounding_and_range_mutants_behave_as_labelled():
    src = "def scale(cents, rate):\n    return cents * rate // 10000\n\ndef active(s, e, n):\n    return s <= n <= e\n"
    mutants = enumerate_mutants(src)
    by_label = {m.label: m for m in mutants if m.family == "rounding"}
    half_away = _load(src, by_label["round half away from zero"])
    half_even = _load(src, by_label["round half to even"])
    assert half_away.scale(1, 5000) == 1 and half_even.scale(1, 5000) == 0 and half_even.scale(3, 5000) == 2
    assert half_away.scale(-1, 5000) == -1
    exclusive_end = next(m for m in mutants if m.family == "range" and m.label == "`s <= n < e`")
    assert _load(src, exclusive_end).active(0, 5, 5) is False


def test_probes_behave_like_the_original_and_count_boundaries():
    src = "def scale(cents, rate):\n    return cents * rate // 10000\n"
    m = next(m for m in enumerate_mutants(src) if m.family == "rounding")
    probe = _load(src, probe_for(m))
    conventions.probe_reset()
    assert probe.scale(1, 5000) == 0
    assert conventions.PROBE == {"frac": 1, "half": 1, "edge": 0}
    conventions.probe_reset()
    assert probe.scale(2, 5000) == 1
    assert conventions.probe_score() == 0
