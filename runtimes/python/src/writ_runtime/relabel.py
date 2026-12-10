"""Readable counterexamples: replace generated strings with short natural ones when the replacement keeps
the failure (or the gap) intact.

Shrinking makes strings short, not readable: a shrunk ledger case reads `{"0": 1, "00": 1, "000": 1}`.
Relabeling maps them consistently (every occurrence of one string becomes the same new string, distinct
strings stay distinct) to `"a"`, `"b"`, `"c"`, then, string by string, to readable words, or to accented
words for strings whose non-ASCII content matters. Every candidate is re-run; a mapping is kept only when
the caller's check still holds.
"""

from __future__ import annotations

from .values import EnumVal, PortSetup, Record

SHORT = [chr(c) for c in range(ord("a"), ord("z") + 1)]
WORDS = ["abc", "Hello World", "a b", " a ", "A", "a1", "ABC"]
ACCENTED = ["Café", "naïve", "Zürich", "Crème brûlée", "São Paulo", "Ærø"]


def collect(*values) -> list[str]:
    """Distinct non-empty strings in order of first appearance."""
    seen: dict[str, None] = {}

    def walk(v):
        if isinstance(v, str):
            if v:
                seen.setdefault(v)
        elif isinstance(v, (list, tuple)):
            for x in v:
                walk(x)
        elif isinstance(v, (set, frozenset)):
            for x in sorted(v, key=_order_key):
                walk(x)
        elif isinstance(v, dict):
            for k, x in v.items():
                walk(k)
                walk(x)
        elif isinstance(v, (Record, EnumVal)):
            for x in v.fields.values():
                walk(x)
        elif isinstance(v, PortSetup):
            walk(v.values)

    for v in values:
        walk(v)
    return list(seen)


def _order_key(v):
    from .render import render

    return (type(v).__name__, render(v))


def substitute(v, mapping: dict[str, str]):
    if not mapping:
        return v
    if isinstance(v, str):
        return mapping.get(v, v)
    if isinstance(v, list):
        return [substitute(x, mapping) for x in v]
    if isinstance(v, tuple):
        return tuple(substitute(x, mapping) for x in v)
    if isinstance(v, (set, frozenset)):
        out = {substitute(x, mapping) for x in v}
        return frozenset(out) if isinstance(v, frozenset) else out
    if isinstance(v, dict):
        return {substitute(k, mapping): substitute(x, mapping) for k, x in v.items()}
    if isinstance(v, Record):
        return Record(v.type_name, {k: substitute(x, mapping) for k, x in v.fields.items()})
    if isinstance(v, EnumVal):
        return EnumVal(v.enum, v.variant, {k: substitute(x, mapping) for k, x in v.fields.items()})
    return v


def natural(s: str) -> bool:
    """Already readable: printable ASCII, not padded, with a letter in it."""
    return s.isascii() and s.isprintable() and s.strip() == s and len(s) <= 16 and any(c.isalpha() for c in s)


def relabel(strings: list[str], accept, budget: int = 40) -> dict[str, str]:
    """A mapping for `strings` that `accept(mapping)` approves; `{}` when nothing could be renamed."""
    targets = [s for s in strings if not natural(s)]
    if not targets:
        return {}
    present = set(strings)
    names = [n for n in SHORT if n not in present]
    if len(names) >= len(targets):
        full = dict(zip(targets, names))
        budget -= 1
        if accept(full):
            return full
    mapping: dict[str, str] = {}
    used = set(present)
    for s in targets:
        candidates = [n for n in SHORT if n not in used]
        if not s.isascii():
            candidates = candidates[:2] + ACCENTED + WORDS
        else:
            candidates = candidates[:3] + WORDS
        for cand in candidates:
            if cand in used or budget <= 0:
                continue
            budget -= 1
            trial = {**mapping, s: cand}
            if accept(trial):
                mapping = trial
                used.discard(s)
                used.add(cand)
                break
        if budget <= 0:
            break
    return mapping


NATURAL_INTS = [0, 1, 2, 3, 5, 10, 20, 50, 100, 200, 500, 1000, 2000, 5000, 10000, 100000]


def _int_paths(v, path=()):
    """Paths to every int leaf (bools and map keys excluded)."""
    if isinstance(v, int) and not isinstance(v, bool):
        yield path
    elif isinstance(v, (list, tuple)):
        for i, x in enumerate(v):
            yield from _int_paths(x, path + (i,))
    elif isinstance(v, dict):
        for k, x in v.items():
            yield from _int_paths(x, path + (("key", k),))
    elif isinstance(v, (Record, EnumVal)):
        for k, x in v.fields.items():
            yield from _int_paths(x, path + (("field", k),))


def _get(v, path):
    for step in path:
        if isinstance(step, tuple):
            v = v[step[1]] if step[0] == "key" else v.fields[step[1]]
        else:
            v = v[step]
    return v


def _set(v, path, new):
    if not path:
        return new
    step, rest = path[0], path[1:]
    if isinstance(step, tuple) and step[0] == "key":
        out = dict(v)
        out[step[1]] = _set(v[step[1]], rest, new)
        return out
    if isinstance(step, tuple):
        fields = dict(v.fields)
        fields[step[1]] = _set(v.fields[step[1]], rest, new)
        return Record(v.type_name, fields) if isinstance(v, Record) else EnumVal(v.enum, v.variant, fields)
    items = list(v)
    items[step] = _set(v[step], rest, new)
    return tuple(items) if isinstance(v, tuple) else items


def naturalize_ints(value, score, constants=(), budget: int = 120):
    """Replace ints in `value` with readable ones (0, 1, 2, 5, 10, ..., the code's own constants and their
    halves) one at a time. `score(candidate)` returns a comparable score, or None when the candidate
    loses the property. A replacement is kept when it does not lower the score and either raises it or
    is more readable than the value it replaces."""
    extra = []
    for c in constants:
        for x in (abs(c), abs(c) // 2):
            if x not in NATURAL_INTS and x not in extra and 0 < x <= 10**9:
                extra.append(x)
    order = NATURAL_INTS + sorted(extra)
    rank = {v: i for i, v in enumerate(order)}
    current = score(value)
    if current is None:
        return value
    for _ in range(2):
        changed = False
        for path in list(_int_paths(value)):
            orig = _get(value, path)
            orig_rank = rank.get(abs(orig), len(order))
            best = None
            for cand in order:
                c = -cand if orig < 0 else cand
                if c == orig:
                    continue
                if budget <= 0:
                    return value
                budget -= 1
                trial = _set(value, path, c)
                sc = score(trial)
                if sc is None or sc < current:
                    continue
                key = (sc, -rank[cand])
                if best is None or key > best[0]:
                    best = (key, trial, sc)
            if best is not None:
                (sc, neg_rank), trial, _ = best
                if sc > current or -neg_rank < orig_rank:
                    value, current, changed = trial, sc, True
        if not changed:
            break
    return value


def _container_paths(v, path=()):
    """Paths to every list, map, and set, outermost first."""
    if isinstance(v, (list, dict, set, frozenset)) and path:
        yield path
    if isinstance(v, (list, tuple)):
        for i, x in enumerate(v):
            yield from _container_paths(x, path + (i,))
    elif isinstance(v, dict):
        for k, x in v.items():
            if path:
                yield from _container_paths(x, path + (("key", k),))
            else:
                yield from _container_paths(x, (("key", k),))
    elif isinstance(v, (Record, EnumVal)):
        for k, x in v.fields.items():
            yield from _container_paths(x, path + (("field", k),))


def _without(c, item):
    if isinstance(c, list):
        return c[:item] + c[item + 1 :]
    if isinstance(c, dict):
        return {k: x for k, x in c.items() if k != item}
    out = set(c) - {item}
    return frozenset(out) if isinstance(c, frozenset) else out


def simplify(value, ok, budget: int = 150):
    """Greedily delete collection elements (list items, map entries, set members) from `value` (a dict
    of arguments) while `ok(candidate)` holds. Complements Hypothesis's shrinker, which cannot always
    delete elements whose choices are interleaved with retries or shared pools."""
    changed = True
    while changed and budget > 0:
        changed = False
        for path in list(_container_paths(value)):
            c = _get(value, path)
            if isinstance(c, list):
                items = list(range(len(c) - 1, -1, -1))
            elif isinstance(c, dict):
                items = list(c)[::-1]
            else:
                items = sorted(c, key=_order_key, reverse=True)
            for item in items:
                if budget <= 0:
                    return value
                budget -= 1
                trial = _set(value, path, _without(c, item))
                if ok(trial):
                    value = trial
                    changed = True
                    break
            if changed:
                break
    return value
