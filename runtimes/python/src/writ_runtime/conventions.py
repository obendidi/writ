"""Runtime helpers that convention mutants call in place of the original expression.

A convention mutant rewrites, for example, `a // b` into `_writ_conv.div(a, b, "half_even")`. The
helpers compute exactly (with `Fraction`), so a mutant differs from the original only in the convention
it encodes, never by floating-point noise.
"""

from __future__ import annotations

import math
from decimal import Decimal
from fractions import Fraction

MODES = ("floor", "ceil", "trunc", "half_up", "half_away", "half_even")

MODE_LABELS = {
    "floor": "round down (floor)",
    "ceil": "round up (ceiling)",
    "trunc": "truncate toward zero",
    "half_up": "round half up (toward +infinity)",
    "half_away": "round half away from zero",
    "half_even": "round half to even",
}

DECIMAL_MODES = {
    "ROUND_FLOOR": "round down (floor)",
    "ROUND_CEILING": "round up (ceiling)",
    "ROUND_DOWN": "truncate toward zero",
    "ROUND_UP": "round away from zero",
    "ROUND_HALF_UP": "round half away from zero",
    "ROUND_HALF_DOWN": "round half toward zero",
    "ROUND_HALF_EVEN": "round half to even",
}


def _exact(x) -> Fraction:
    if isinstance(x, Fraction):
        return x
    if isinstance(x, Decimal):
        return Fraction(x)
    return Fraction(x)


def round_fraction(q: Fraction, mode: str) -> int:
    if mode == "floor":
        return math.floor(q)
    if mode == "ceil":
        return math.ceil(q)
    if mode == "trunc":
        return int(q)
    if mode == "half_up":
        return math.floor(q + Fraction(1, 2))
    if mode == "half_away":
        r = math.floor(abs(q) + Fraction(1, 2))
        return r if q >= 0 else -r
    if mode == "half_even":
        return round(q)
    raise ValueError(mode)


def _numeric(x) -> bool:
    return isinstance(x, (int, float, Fraction, Decimal)) and not isinstance(x, bool)


def div(a, b, mode: str):
    """`a // b` under another rounding convention."""
    if not (_numeric(a) and _numeric(b)) or isinstance(a, bool) or isinstance(b, bool):
        return a // b
    if b == 0:
        return a // b  # raises exactly as the original would
    if isinstance(a, float) or isinstance(b, float):
        if not (math.isfinite(a) and math.isfinite(b)):
            return a // b
        return float(round_fraction(_exact(a) / _exact(b), mode))
    return round_fraction(_exact(a) / _exact(b), mode)


def to_int(x, mode: str):
    """`int(x)`, `round(x)`, `math.floor(x)`, ... under another rounding convention. Non-numbers (for
    example `int("12")`) keep their original meaning."""
    if isinstance(x, bool) or isinstance(x, int):
        return int(x)
    if isinstance(x, float) and not math.isfinite(x):
        return int(x)
    if _numeric(x):
        return round_fraction(_exact(x), mode)
    return int(x)


def round_n(x, ndigits, mode: str):
    """`round(x, ndigits)` under another rounding convention."""
    if ndigits is None:
        return to_int(x, mode)
    if not _numeric(x) or isinstance(x, bool) or (isinstance(x, float) and not math.isfinite(x)):
        return round(x, ndigits)
    scale = Fraction(10) ** ndigits
    r = Fraction(round_fraction(_exact(x) * scale, mode)) / scale
    if isinstance(x, int):
        return int(r)
    if isinstance(x, Decimal):
        return Decimal(r.numerator) / Decimal(r.denominator)
    return float(r)


def sort_list(x, reverse: bool = False):
    """A returned list sorted (ascending, or descending); anything else unchanged."""
    if isinstance(x, list) and len(x) > 1:
        try:
            return sorted(x, reverse=reverse)
        except TypeError:
            return x
    return x


def reverse_list(x):
    if isinstance(x, list) and len(x) > 1:
        return list(reversed(x))
    return x


def norm(x, mode: str):
    """A string parameter normalized on entry; anything else unchanged."""
    if not isinstance(x, str):
        return x
    if mode == "strip":
        return x.strip()
    if mode == "lower":
        return x.lower()
    if mode == "strip_lower":
        return x.strip().lower()
    return x


# ---- probes: the original behavior, plus a count of how hard the site's convention was exercised ----

PROBE = {"frac": 0, "half": 0, "edge": 0}


def probe_reset():
    PROBE["frac"] = PROBE["half"] = PROBE["edge"] = 0


def probe_score() -> int:
    return min(PROBE["frac"], 20) + 5 * min(PROBE["half"], 4) + 5 * min(PROBE["edge"], 4)


def _note_fraction(q: Fraction):
    frac = q - math.floor(q)
    if frac:
        PROBE["frac"] += 1
        if frac == Fraction(1, 2):
            PROBE["half"] += 1


def probe_div(a, b):
    if _numeric(a) and _numeric(b) and b != 0:
        try:
            _note_fraction(_exact(a) / _exact(b))
        except (ValueError, OverflowError, TypeError):
            pass
    return a // b


def probe_value(x):
    if _numeric(x):
        try:
            _note_fraction(_exact(x))
        except (ValueError, OverflowError, TypeError):
            pass
    return x


def probe_range(lo, x, hi):
    try:
        if x == lo or x == hi:
            PROBE["edge"] += 1
    except Exception:  # noqa: BLE001 - probing never changes behavior
        pass
    return x
