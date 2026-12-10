"""Resolved Writ types, built from IR `TypeExpr`s."""

from __future__ import annotations

from .values import EnumVal, Record

PRIMITIVES = ("int", "float", "str", "bool", "none")


class T:
    __slots__ = ()
    kind = "?"


class TPrim(T):
    __slots__ = ("name",)
    kind = "prim"

    def __init__(self, name: str):
        self.name = name

    def __repr__(self):
        return self.name


class TList(T):
    __slots__ = ("elem",)
    kind = "list"

    def __init__(self, elem: T):
        self.elem = elem

    def __repr__(self):
        return f"list[{self.elem!r}]"


class TSet(T):
    __slots__ = ("elem",)
    kind = "set"

    def __init__(self, elem: T):
        self.elem = elem

    def __repr__(self):
        return f"set[{self.elem!r}]"


class TMap(T):
    __slots__ = ("key", "val")
    kind = "map"

    def __init__(self, key: T, val: T):
        self.key = key
        self.val = val

    def __repr__(self):
        return f"map[{self.key!r}, {self.val!r}]"


class TTuple(T):
    __slots__ = ("items",)
    kind = "tuple"

    def __init__(self, items: list[T]):
        self.items = items

    def __repr__(self):
        return "(" + ", ".join(repr(i) for i in self.items) + ")"


class TOpt(T):
    __slots__ = ("inner",)
    kind = "opt"

    def __init__(self, inner: T):
        self.inner = inner

    def __repr__(self):
        return f"{self.inner!r}?"


class TRefined(T):
    """`base where pred`. `pred(value, env)` evaluates the predicate with `it` bound to `value`."""

    __slots__ = ("base", "pred_ir", "pred", "dynamic", "text")
    kind = "refined"

    def __init__(self, base: T, pred_ir: dict, pred, dynamic: bool, text: str):
        self.base = base
        self.pred_ir = pred_ir
        self.pred = pred
        self.dynamic = dynamic  # mentions `prev`
        self.text = text

    def __repr__(self):
        return f"{self.base!r} where {self.text}"


class TAlias(T):
    __slots__ = ("name", "target")
    kind = "alias"

    def __init__(self, name: str):
        self.name = name
        self.target: T | None = None

    def __repr__(self):
        return self.name


class TRecord(T):
    __slots__ = ("name", "fields", "invariant", "invariant_ir", "invariant_text")
    kind = "record"

    def __init__(self, name: str):
        self.name = name
        self.fields: list[tuple[str, T]] = []
        self.invariant = None
        self.invariant_ir = None
        self.invariant_text = ""

    def __repr__(self):
        return self.name


class TEnum(T):
    __slots__ = ("name", "variants", "unit_only")
    kind = "enum"

    def __init__(self, name: str):
        self.name = name
        self.variants: dict[str, list[tuple[str, T]]] = {}
        self.unit_only = True

    def __repr__(self):
        return self.name


class TPort(T):
    __slots__ = ("name",)
    kind = "port"

    def __init__(self, name: str):
        self.name = name

    def __repr__(self):
        return self.name


def strip(t: T) -> T:
    """The structural type under aliases and refinements."""
    while True:
        if isinstance(t, TAlias):
            t = t.target
        elif isinstance(t, TRefined):
            t = t.base
        else:
            return t


def zero_value(t: T):
    """Zero value of a type (reference section 8): false, 0, 0.0, "", [], set(), {}, none; records with
    every field at its zero value; the first variant of an enum."""
    t = strip(t)
    if isinstance(t, TPrim):
        return {"int": 0, "float": 0.0, "str": "", "bool": False, "none": None}[t.name]
    if isinstance(t, TList):
        return []
    if isinstance(t, TSet):
        return set()
    if isinstance(t, TMap):
        return {}
    if isinstance(t, TTuple):
        return tuple(zero_value(i) for i in t.items)
    if isinstance(t, TOpt):
        return None
    if isinstance(t, TRecord):
        return Record(t.name, {n: zero_value(ft) for n, ft in t.fields})
    if isinstance(t, TEnum):
        name, fields = next(iter(t.variants.items()))
        return EnumVal(t.name, name, {n: zero_value(ft) for n, ft in fields})
    return None


def same_structure(a: T, b: T) -> bool:
    """Whether two types have the same structure, ignoring refinements (used by `lint`)."""
    a, b = strip(a), strip(b)
    if type(a) is not type(b):
        return False
    if isinstance(a, TPrim):
        return a.name == b.name
    if isinstance(a, (TList, TSet)):
        return same_structure(a.elem, b.elem)
    if isinstance(a, TMap):
        return same_structure(a.key, b.key) and same_structure(a.val, b.val)
    if isinstance(a, TTuple):
        return len(a.items) == len(b.items) and all(same_structure(x, y) for x, y in zip(a.items, b.items))
    if isinstance(a, TOpt):
        return same_structure(a.inner, b.inner)
    if isinstance(a, (TRecord, TEnum, TPort)):
        return a.name == b.name
    return False
