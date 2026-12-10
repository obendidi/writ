"""Hypothesis strategies from Writ types.

- Refinements get smart bounds for common shapes (`a <= it <= b`, `it >= c`, `len(it)` bounds,
  `it in {...}`), conjunctions included; anything else is a filter. Bounds that mention `prev` are
  resolved at draw time.
- Collections are small (at most 8 elements unless a refinement says otherwise).
- Named alias types are pooled per test case: each value of `Account` drawn in one case comes mostly
  from a shared pool of 1-4 values, so map keys and references collide and deep logic is reached.
- Values that appear in `examples:` seed the pools and parameter strategies.
"""

from __future__ import annotations

import math

from hypothesis import strategies as st

from .errors import EvalError
from .evaluator import NO_CALLS, names_in
from .render import render
from .types import T, TAlias, TEnum, TList, TMap, TOpt, TPrim, TRecord, TRefined, TSet, TTuple
from .values import EnumVal, Record

MAX_COLLECTION = 8
MAX_TEXT = 12
# Normal-mode integers stay within this distance of their bounds (or of 0 when unbounded).
NORMAL_INT = 2**16
# One input attempt in LARGE_ONE_IN is drawn in "large" mode: unbounded strings and collections near
# these caps, integers near machine and float-exact limits, refined values at their bounds.
LARGE_ONE_IN = 16
LARGE_TEXT = 120
LARGE_COLLECTION = 40
BIG_INTS = [
    2**31 - 1, 2**31, -(2**31), -(2**31) - 1, 2**32, 2**32 + 1, 2**53, 2**53 + 1, -(2**53), -(2**53) - 1,
    2**63 - 1, 2**63, -(2**63), 2**64, 10**18, 10**30,
]

_ASCII = list("abcxyz019 -_.:!/ABZ")
_UNICODE = list("\u00e9\u00c9\u00e0\u00fc\u00f1\u00e7\u00f8\u00df\u00c0\ufb01\uff21\u0131\u0130\u03a9\u0436\u05d0\u4e2d\U0001f600\u0301\u00a0\t\n\u200b")

SIMPLE_CHARS = st.sampled_from(list("ab09 -zA."))
TEXT_CHARS = st.one_of(st.sampled_from(_ASCII), st.sampled_from(_UNICODE), st.characters(codec="utf-8"))


class _Bounds:
    __slots__ = ("lo", "lo_strict", "hi", "hi_strict", "len_lo", "len_hi", "choices", "residual")

    def __init__(self):
        self.lo = None
        self.lo_strict = False
        self.hi = None
        self.hi_strict = False
        self.len_lo = None
        self.len_hi = None
        self.choices = None
        self.residual = False

    def add(self, subject: str, op: str, value):
        if subject == "len":
            if not isinstance(value, int) or isinstance(value, bool):
                self.residual = True
                return
            if op == "ge":
                self.len_lo = value if self.len_lo is None else max(self.len_lo, value)
            elif op == "gt":
                self.len_lo = value + 1 if self.len_lo is None else max(self.len_lo, value + 1)
            elif op == "le":
                self.len_hi = value if self.len_hi is None else min(self.len_hi, value)
            elif op == "lt":
                self.len_hi = value - 1 if self.len_hi is None else min(self.len_hi, value - 1)
            elif op == "eq":
                self.add("len", "ge", value)
                self.add("len", "le", value)
            else:
                self.residual = True
            return
        if isinstance(value, bool) or not isinstance(value, (int, float)):
            self.residual = True
            return
        if op in ("ge", "gt"):
            strict = op == "gt"
            if self.lo is None or value > self.lo or (value == self.lo and strict):
                self.lo, self.lo_strict = value, strict
        elif op in ("le", "lt"):
            strict = op == "lt"
            if self.hi is None or value < self.hi or (value == self.hi and strict):
                self.hi, self.hi_strict = value, strict
        elif op == "eq":
            self.add("it", "ge", value)
            self.add("it", "le", value)
        else:
            self.residual = True


_FLIP = {"lt": "gt", "le": "ge", "gt": "lt", "ge": "le", "eq": "eq", "ne": "ne"}


def _subject(e: dict) -> str | None:
    if e["e"] == "name" and e["name"] == "it":
        return "it"
    if (
        e["e"] == "call"
        and e["func"]["e"] == "name"
        and e["func"]["name"] == "len"
        and len(e["args"]) == 1
        and e["args"][0]["value"]["e"] == "name"
        and e["args"][0]["value"]["name"] == "it"
    ):
        return "len"
    return None


class StrategyBuilder:
    def __init__(self, contract, conv, hints: dict[str, list] | None = None, literals: list[str] | None = None):
        self.c = contract
        self.conv = conv
        self.hints = hints or {}
        # Strings written in the contract (literals and examples): their characters and the strings
        # themselves are a third source of text, so parser contracts get inputs in their own syntax.
        self.literals = [s for s in (literals or []) if 0 < len(s) <= 24][:64]
        chars = sorted({ch for s in (literals or []) for ch in s if ch.isprintable()})
        self.literal_chars = chars[:96]
        self._cache: dict[int, st.SearchStrategy] = {}
        self._pools: dict[str, list] = {}
        self.large = False  # set per input attempt by the session (`LARGE_ONE_IN`)
        self._pool_getters: dict = {}
        self._member_cache: dict = {}

    # ---- analysis ----------------------------------------------------------------------------

    def _const(self, e: dict, env: dict):
        """Evaluate an `it`-free expression; `None` marker on failure."""
        if "it" in names_in(e):
            raise _NotConst()
        f = self.c.compiler.compile(e, frozenset(env) | {"prev"})
        try:
            return f({**env, "@ctx": NO_CALLS})
        except Exception:  # noqa: BLE001
            raise _NotConst() from None

    def _analyze(self, pred: dict, env: dict, b: _Bounds):
        k = pred["e"]
        if k == "binary" and pred["op"] == "and":
            self._analyze(pred["left"], env, b)
            self._analyze(pred["right"], env, b)
            return
        if k == "binary" and pred["op"] == "or":
            # Resolve disjunctions whose `it`-free parts are known (for example `prev == none or ...`).
            alts = []
            for side in _disjuncts(pred):
                if "it" not in names_in(side):
                    try:
                        v = self._const(side, env)
                    except _NotConst:
                        b.residual = True
                        return
                    if v:
                        return  # satisfied regardless of `it`
                    continue
                alts.append(side)
            if len(alts) == 1:
                self._analyze(alts[0], env, b)
            else:
                b.residual = True
            return
        if k == "compare":
            items = [pred["first"]] + [x for _, x in pred["rest"]]
            ops = [op for op, _ in pred["rest"]]
            for i, op in enumerate(ops):
                left, right = items[i], items[i + 1]
                sl, sr = _subject(left), _subject(right)
                try:
                    if op == "in" and sl == "it":
                        vals = self._const(right, env)
                        if isinstance(vals, dict):
                            vals = list(vals)
                        if isinstance(vals, (list, set, frozenset, tuple)):
                            ordered = sorted(vals, key=lambda v: (type(v).__name__, render(v)))
                            b.choices = ordered if b.choices is None else [v for v in b.choices if v in ordered]
                        else:
                            b.residual = True
                    elif sl and sr is None and op in _FLIP:
                        b.add(sl, op, self._const(right, env))
                    elif sr and sl is None and op in _FLIP:
                        b.add(sr, _FLIP[op], self._const(left, env))
                    else:
                        b.residual = True
                except _NotConst:
                    b.residual = True
            return
        b.residual = True

    def _bounds(self, preds: list[dict], env: dict) -> _Bounds:
        b = _Bounds()
        for p in preds:
            self._analyze(p, env, b)
        return b

    # ---- strategies --------------------------------------------------------------------------

    def strategy(self, t: T, env: dict | None = None) -> st.SearchStrategy:
        """Strategy for a type. `env` binds `prev` for source returns."""
        if env is None:
            s = self._cache.get(id(t))
            if s is None:
                if isinstance(t, (TRecord, TEnum)):
                    # Recursive types (`children: list[Tree]`) refer back to this entry while it builds.
                    built: dict = {}
                    self._cache[id(t)] = st.deferred(lambda: built["s"])
                    built["s"] = self._build(t, None)
                    s = built["s"]
                else:
                    s = self._build(t, None)
                self._cache[id(t)] = s
            return s
        return self._build(t, env)

    def _build(self, t: T, env):
        if isinstance(t, TPrim) and t.name in ("str", "int"):
            return self._anon_pooled(t)
        if isinstance(t, TAlias):
            return self._pooled(t, [], env)
        if isinstance(t, TRefined):
            preds, base = _flatten(t)
            if isinstance(base, TAlias):
                return self._pooled(base, preds, env, t)
            return self._refined(base, preds, t, env)
        return self._structural(t, env, _Bounds())

    def fresh(self, t: T, env=None) -> st.SearchStrategy:
        """Strategy that never uses a pool (pool members themselves)."""
        if isinstance(t, TAlias):
            return self.fresh(t.target, env)
        if isinstance(t, TRefined):
            preds, base = _flatten(t)
            while isinstance(base, TAlias):
                inner_preds, base = _flatten(base.target)
                preds = preds + inner_preds
            return self._refined(base, preds, t, env)
        return self._structural(t, env, _Bounds())

    def _refined(self, base: T, preds: list[dict], t: T, env):
        dynamic = any("prev" in names_in(p) for p in preds)
        e = dict(env or {})
        if dynamic and "prev" not in e:
            e["prev"] = None
        b = self._bounds(preds, e) if (env is not None or not dynamic) else _Bounds()
        if env is None and dynamic:
            b.residual = True
        s = self._structural(base, env, b)
        check_env = e if dynamic else None
        return s.filter(lambda v: self.conv.conforms(t, v, check_env))

    def new_epoch(self):
        """Start a new input-drawing attempt: alias pools are drawn afresh on first use."""
        self._pools.clear()

    def pool_getters(self, types: list[T]) -> list:
        """Accessors for every pool that drawing values of `types` can use, in a fixed order. Drawing them
        first in each attempt keeps pool choices at the start of the choice sequence, so the shrinker can
        delete collection elements without redrawing the pools those elements happened to draw."""
        out: dict[str, object] = {}
        seen: set[int] = set()

        def walk(t):
            if id(t) in seen:
                return
            seen.add(id(t))
            if isinstance(t, TPrim):
                if t.name in ("str", "int"):
                    out.setdefault("~" + t.name, self._anon_pool(t))
            elif isinstance(t, TAlias):
                out.setdefault(t.name, self._pool(t))
                _preds, base = _flatten(t.target) if isinstance(t.target, TRefined) else ([], t.target)
                if not isinstance(base, TPrim):
                    walk(t.target)
            elif isinstance(t, TRefined):
                _preds, base = _flatten(t)
                if isinstance(base, TAlias):
                    walk(base)
                elif not isinstance(base, TPrim):
                    walk(base)
            elif isinstance(t, (TList, TSet)):
                walk(t.elem)
            elif isinstance(t, TMap):
                walk(t.key)
                walk(t.val)
            elif isinstance(t, TTuple):
                for i in t.items:
                    walk(i)
            elif isinstance(t, TOpt):
                walk(t.inner)
            elif isinstance(t, TRecord):
                for _n, ft in t.fields:
                    walk(ft)
            elif isinstance(t, TEnum):
                for fields in t.variants.values():
                    for _n, ft in fields:
                        walk(ft)

        for t in types:
            walk(t)
        return list(out.values())

    def snapshot_pools(self):
        return dict(self._pools), self.large

    def restore_pools(self, snapshot):
        pools, self.large = snapshot
        self._pools.clear()
        self._pools.update(pools)

    def _pool(self, alias: TAlias):
        """Accessor for the pool of 1-4 values of a named alias shared by every draw of that alias within
        one input-drawing attempt (see `new_epoch`). Example values are candidates; pools usually
        hold at least two distinct values so that "same" and "different" both occur."""
        hints = [h for h in self.hints.get(alias.name, []) if self._safe_conforms(alias, h)]
        return self._pool_named(alias.name, self.fresh(alias), hints)

    def _anon_pool(self, t: TPrim):
        """Unrefined `str` and `int` values share an anonymous pool per type, so a `str` parameter can
        hit the keys of a `map[str, ...]` even in contracts without named aliases."""
        hints = self.literals if t.name == "str" else []
        return self._pool_named("~" + t.name, self._prim(t.name, _Bounds()), hints)

    def _pool_named(self, name: str, member: st.SearchStrategy, hints: list):
        """`get(draw) -> list`: the current attempt's pool for `name`, drawn on first use."""
        get = self._pool_getters.get(name)
        if get is not None:
            return get
        if hints:
            member = st.one_of(member, st.sampled_from(hints))
        lists = _mostly(
            st.lists(member, min_size=2, max_size=4, unique_by=render),
            st.lists(member, min_size=1, max_size=4),
        )
        pools = self._pools

        def get(draw):
            pool = pools.get(name)
            if pool is None:
                pool = draw(lists)
                pools[name] = pool
            return pool

        self._pool_getters[name] = get
        return get

    def _members(self, pool: list, check: T | None, env) -> list:
        if check is None:
            return pool
        key = (id(pool), id(check))
        hit = self._member_cache.get(key)
        if hit is not None and hit[0] is pool and env is None:
            return hit[1]
        members = [v for v in pool if self._safe_conforms(check, v, env)]
        if env is None:
            self._member_cache[key] = (pool, members)
        return members

    def _pool_info(self, t: T):
        """(pool getter, full type to check members against) when `t` is a (refined) alias or an
        unrefined `str`/`int`."""
        if isinstance(t, TPrim) and t.name in ("str", "int"):
            return self._anon_pool(t), None
        if isinstance(t, TAlias):
            return self._pool(t), None
        if isinstance(t, TRefined):
            _preds, base = _flatten(t)
            if isinstance(base, TAlias):
                return self._pool(base), t
        return None

    def _pooled(self, alias: TAlias, extra_preds: list[dict], env, full: T | None = None):
        fresh = self.fresh(full if full is not None else alias, env)
        pool = self._pool(alias)
        check = full

        @st.composite
        def draw(d):
            values = self._members(pool(d), check, env)
            if values and d(_DIGIT) < 9:
                return values[d(_index(len(values)))]
            return d(fresh)

        return draw()

    def _anon_pooled(self, t: TPrim):
        fresh = self._prim(t.name, _Bounds())
        pool = self._anon_pool(t)

        @st.composite
        def draw(d):
            values = pool(d)
            if d(_COIN):
                return values[d(_index(len(values)))]
            return d(fresh)

        return draw()

    def _pooled_keys(self, key_t: T, info, min_size: int, max_size: int, make_value, as_set: bool):
        """Maps keyed (or sets of) a pooled alias: each pool member is present with high probability, so
        lookups by values drawn from the same pool usually hit."""
        pool, check = info
        fresh_key = self.fresh(key_t)

        @st.composite
        def draw(d):
            members = self._members(pool(d), check, None)
            keys = []
            for v in members:
                if v not in keys and d(_DIGIT) < 9:
                    keys.append(v)
            if d(_DIGIT) == 9:
                k = d(fresh_key)
                if k not in keys:
                    keys.append(k)
            attempts = 0
            while len(keys) < min_size and attempts < 20:
                k = d(fresh_key)
                if k not in keys:
                    keys.append(k)
                attempts += 1
            keys = keys[:max_size]
            if len(keys) < min_size:
                from hypothesis import reject

                reject()
            if as_set:
                return set(keys)
            return {k: d(make_value) for k in keys}

        return draw()

    def _safe_conforms(self, t, v, env=None) -> bool:
        try:
            return self.conv.conforms(t, v, env)
        except EvalError:
            return False

    def _structural(self, t: T, env, b: _Bounds):
        if isinstance(t, (TAlias, TRefined)):
            return self.strategy(t) if env is None else self._build(t, env)
        if isinstance(t, TPrim):
            return self._prim(t.name, b)
        if isinstance(t, TOpt):
            return st.one_of(st.none(), self._structural(t.inner, env, b) if _has_bounds(b) else self.strategy(t.inner))
        min_size = max(b.len_lo or 0, 0)
        max_size = b.len_hi if b.len_hi is not None else max(MAX_COLLECTION, min_size)
        big_min, big_max = self._large_sizes(b, min_size, LARGE_COLLECTION)
        if isinstance(t, TList):
            if b.choices is not None:
                return st.sampled_from(b.choices) if b.choices else st.nothing()
            return self._by_mode(
                st.lists(self.strategy(t.elem), min_size=min_size, max_size=max_size),
                st.lists(self.strategy(t.elem), min_size=big_min, max_size=big_max),
            )
        if isinstance(t, TSet):
            if b.choices is not None:
                return st.sampled_from(b.choices) if b.choices else st.nothing()
            info = self._pool_info(t.elem)
            plain = st.sets(self.strategy(t.elem), min_size=min_size, max_size=max_size)
            large = st.sets(self.strategy(t.elem), min_size=min(big_min, 4), max_size=big_max)
            if info is None:
                return self._by_mode(plain, large)
            return self._by_mode(_mostly(self._pooled_keys(t.elem, info, min_size, max_size, None, True), plain), large)
        if isinstance(t, TMap):
            if b.choices is not None:
                return st.sampled_from(b.choices) if b.choices else st.nothing()
            info = self._pool_info(t.key)
            plain = st.dictionaries(self.strategy(t.key), self.strategy(t.val), min_size=min_size, max_size=max_size)
            large = st.dictionaries(
                self.strategy(t.key), self.strategy(t.val), min_size=min(big_min, 4), max_size=big_max
            )
            if info is None:
                return self._by_mode(plain, large)
            pooled = self._pooled_keys(t.key, info, min_size, max_size, self.strategy(t.val), False)
            return self._by_mode(_mostly(pooled, plain), large)
        if isinstance(t, TTuple):
            return st.tuples(*[self.strategy(i) for i in t.items])
        if isinstance(t, TRecord):
            return self._record(t)
        if isinstance(t, TEnum):
            return self._enum(t)
        raise EvalError(0, f"cannot generate values of type {t!r}")

    def _prim(self, name: str, b: _Bounds):
        if b.choices is not None:
            ch = [v for v in b.choices if _prim_ok(name, v) and _in_bounds(v, b)]
            return st.sampled_from(ch) if ch else st.nothing()
        if name == "int":
            lo = None if b.lo is None else (math.floor(b.lo) + 1 if b.lo_strict or b.lo != math.floor(b.lo) else int(b.lo))
            hi = None if b.hi is None else (math.ceil(b.hi) - 1 if b.hi_strict or b.hi != math.ceil(b.hi) else int(b.hi))
            if lo is not None and hi is not None and lo > hi:
                return st.nothing()
            full = st.integers(min_value=lo, max_value=hi)
            # Normal mode keeps an open side within NORMAL_INT of the other bound (or of 0), so values big
            # enough to act as sizes or counts come from large mode only.
            nlo = lo if lo is not None else (min(-NORMAL_INT, hi - NORMAL_INT) if hi is not None else -NORMAL_INT)
            nhi = hi if hi is not None else (max(NORMAL_INT, lo + NORMAL_INT) if lo is not None else NORMAL_INT)
            edges = [v for v in BIG_INTS if (lo is None or v >= lo) and (hi is None or v <= hi)]
            for v in (lo, hi):
                if v is not None:
                    edges += [x for x in (v, v + 1, v - 1) if (lo is None or x >= lo) and (hi is None or x <= hi)]
            edges = sorted(set(edges), key=lambda v: (abs(v), v))
            large = _either(st.sampled_from(edges), full) if edges else full
            return self._by_mode(st.integers(min_value=nlo, max_value=nhi), large)
        if name == "float":
            lo = None if b.lo is None else float(b.lo)
            hi = None if b.hi is None else float(b.hi)
            if lo is not None and hi is not None and lo > hi:
                return st.nothing()
            return st.floats(
                min_value=lo,
                max_value=hi,
                exclude_min=bool(b.lo_strict and lo is not None),
                exclude_max=bool(b.hi_strict and hi is not None),
                allow_nan=False,
                allow_infinity=False,
            )
        if name == "str":
            min_size = max(b.len_lo or 0, 0)
            max_size = b.len_hi if b.len_hi is not None else max(MAX_TEXT, min_size)
            if min_size > max_size:
                return st.nothing()
            big_min, big_max = self._large_sizes(b, min_size, LARGE_TEXT)
            normal = _either(
                st.text(alphabet=SIMPLE_CHARS, min_size=min_size, max_size=max_size),
                st.text(alphabet=TEXT_CHARS, min_size=min_size, max_size=max_size),
            )
            if self.literal_chars:
                normal = _one_in_three(self._contract_text(min_size, b.len_hi), normal)
            return self._by_mode(
                normal,
                _either(
                    st.text(alphabet=SIMPLE_CHARS, min_size=big_min, max_size=big_max),
                    st.text(alphabet=TEXT_CHARS, min_size=big_min, max_size=big_max),
                ),
            )
        if name == "bool":
            return st.booleans()
        return st.none()

    def _contract_text(self, min_size: int, max_size: int | None) -> st.SearchStrategy:
        """Text built from the contract's own strings and characters: whole literals mixed with single
        characters, e.g. `1h30m`, `a=b`, `@name`. Unbounded text may run past MAX_TEXT here."""
        pieces = [st.sampled_from(self.literal_chars)]
        if self.literals:
            pieces.insert(0, st.sampled_from(self.literals))
        cap = max_size if max_size is not None else max(MAX_TEXT * 3, min_size)
        if max_size is not None and max_size <= 16:
            return st.text(alphabet=st.sampled_from(self.literal_chars), min_size=min_size, max_size=max_size)
        text = st.lists(st.one_of(*pieces), max_size=8).map("".join)
        return text.filter(lambda s: min_size <= len(s) <= cap)

    def _large_sizes(self, b: _Bounds, min_size: int, cap: int) -> tuple[int, int]:
        """Sizes for large mode: at the upper length bound when there is one, else half the cap to the cap."""
        if b.len_hi is not None:
            return max(min_size, b.len_hi - 1), b.len_hi
        return max(min_size, cap // 2), max(cap, min_size)

    def _by_mode(self, normal: st.SearchStrategy, large: st.SearchStrategy) -> st.SearchStrategy:
        """`normal`, or `large` while the current input attempt is in large mode (`self.large`)."""
        builder = self

        @st.composite
        def draw(d):
            return d(large) if builder.large else d(normal)

        return draw()

    def _record(self, t: TRecord):
        fields = [(n, self.strategy(ft)) for n, ft in t.fields]

        @st.composite
        def rec(d):
            return Record(t.name, {n: d(s) for n, s in fields})

        s = rec()
        if t.invariant is not None:
            s = s.filter(lambda r: self._safe_invariant(t, r))
        return s

    def _safe_invariant(self, t: TRecord, r) -> bool:
        return self.conv.check_invariant(t, r)

    def _enum(self, t: TEnum):
        options = []
        for vname, fields in t.variants.items():
            if not fields:
                options.append(st.just(EnumVal(t.name, vname)))
            else:
                fs = [(n, self.strategy(ft)) for n, ft in fields]

                @st.composite
                def variant(d, vname=vname, fs=fs):
                    return EnumVal(t.name, vname, {n: d(s) for n, s in fs})

                options.append(variant())
        return st.one_of(*options)


_DIGIT = st.integers(0, 9)
_COIN = st.integers(0, 1)
_QUARTER = st.integers(0, 3)
_INDEX: dict[int, st.SearchStrategy] = {}


def _index(n: int) -> st.SearchStrategy:
    s = _INDEX.get(n)
    if s is None:
        s = _INDEX[n] = st.integers(0, n - 1)
    return s


def _either(a: st.SearchStrategy, b: st.SearchStrategy) -> st.SearchStrategy:
    @st.composite
    def draw(d):
        return d(b) if d(_COIN) else d(a)

    return draw()


_THIRD = st.integers(0, 2)


def _one_in_three(rare: st.SearchStrategy, usual: st.SearchStrategy) -> st.SearchStrategy:
    @st.composite
    def draw(d):
        return d(rare) if d(_THIRD) == 2 else d(usual)

    return draw()


def _mostly(main: st.SearchStrategy, other: st.SearchStrategy) -> st.SearchStrategy:
    """`main` three times in four."""

    @st.composite
    def draw(d):
        if d(_QUARTER) == 3:
            return d(other)
        return d(main)

    return draw()


class _NotConst(Exception):
    pass


def _disjuncts(e: dict) -> list[dict]:
    if e["e"] == "binary" and e["op"] == "or":
        return _disjuncts(e["left"]) + _disjuncts(e["right"])
    return [e]


def _flatten(t: TRefined) -> tuple[list[dict], T]:
    preds = []
    while isinstance(t, TRefined):
        preds.append(t.pred_ir)
        t = t.base
    return preds, t


def _has_bounds(b: _Bounds) -> bool:
    return any(x is not None for x in (b.lo, b.hi, b.len_lo, b.len_hi, b.choices))


def _prim_ok(name: str, v) -> bool:
    if name == "int":
        return type(v) is int
    if name == "float":
        return type(v) is float or type(v) is int
    if name == "str":
        return isinstance(v, str)
    if name == "bool":
        return type(v) is bool
    return v is None


def _in_bounds(v, b: _Bounds) -> bool:
    try:
        if b.lo is not None and (v < b.lo or (b.lo_strict and v == b.lo)):
            return False
        if b.hi is not None and (v > b.hi or (b.hi_strict and v == b.hi)):
            return False
        if b.len_lo is not None and len(v) < b.len_lo:
            return False
        if b.len_hi is not None and len(v) > b.len_hi:
            return False
    except TypeError:
        return True
    return True


def collect_hints(t: T, v, out: dict[str, list]):
    """Record every alias-typed sub-value of a contract value (example values become pool hints)."""
    if isinstance(t, TAlias):
        lst = out.setdefault(t.name, [])
        if v not in lst and len(lst) < 16:
            lst.append(v)
        collect_hints(t.target, v, out)
    elif isinstance(t, TRefined):
        collect_hints(t.base, v, out)
    elif isinstance(t, TOpt):
        if v is not None:
            collect_hints(t.inner, v, out)
    elif isinstance(t, (TList, TSet)) and isinstance(v, (list, set, frozenset)):
        for x in v:
            collect_hints(t.elem, x, out)
    elif isinstance(t, TMap) and isinstance(v, dict):
        for k, x in v.items():
            collect_hints(t.key, k, out)
            collect_hints(t.val, x, out)
    elif isinstance(t, TTuple) and isinstance(v, tuple):
        for it, x in zip(t.items, v):
            collect_hints(it, x, out)
    elif isinstance(t, TRecord) and isinstance(v, Record):
        for n, ft in t.fields:
            if n in v.fields:
                collect_hints(ft, v.fields[n], out)
    elif isinstance(t, TEnum) and isinstance(v, EnumVal):
        for n, ft in t.variants.get(v.variant, []):
            if n in v.fields:
                collect_hints(ft, v.fields[n], out)
