"""Contract-side value model.

Primitives, lists, sets, maps, and tuples are the Python builtins. Records and enum values get their own
classes so that `.field` access, `x is Variant`, and Writ-literal rendering work without the type at hand.
"""

from __future__ import annotations


def freeze(v):
    """A hashable stand-in for a contract value (used to hash records and enum values)."""
    if isinstance(v, list):
        return ("__list__", tuple(freeze(x) for x in v))
    if isinstance(v, tuple):
        return ("__tuple__", tuple(freeze(x) for x in v))
    if isinstance(v, (set, frozenset)):
        return ("__set__", frozenset(freeze(x) for x in v))
    if isinstance(v, dict):
        return ("__map__", frozenset((freeze(k), freeze(x)) for k, x in v.items()))
    return v


class Record:
    __slots__ = ("type_name", "fields")

    def __init__(self, type_name: str, fields: dict):
        self.type_name = type_name
        self.fields = fields

    def __eq__(self, other):
        return (
            isinstance(other, Record)
            and other.type_name == self.type_name
            and other.fields == self.fields
        )

    def __ne__(self, other):
        return not self.__eq__(other)

    def __hash__(self):
        return hash((self.type_name, freeze(self.fields)))

    def __repr__(self):
        from .render import render

        return render(self)


class EnumVal:
    __slots__ = ("enum", "variant", "fields")

    def __init__(self, enum: str, variant: str, fields: dict | None = None):
        self.enum = enum
        self.variant = variant
        self.fields = fields or {}

    def __eq__(self, other):
        return (
            isinstance(other, EnumVal)
            and other.variant == self.variant
            and other.fields == self.fields
        )

    def __ne__(self, other):
        return not self.__eq__(other)

    def __hash__(self):
        return hash((self.variant, freeze(self.fields)))

    def __repr__(self):
        from .render import render

        return render(self)


class PortSetup:
    """`Signatures(valid=[true])` in an example: scripted source returns and initial state overrides."""

    __slots__ = ("port", "values")

    def __init__(self, port: str, values: dict):
        self.port = port
        self.values = values

    def __eq__(self, other):
        return isinstance(other, PortSetup) and other.port == self.port and other.values == self.values

    def __hash__(self):
        return hash((self.port, freeze(self.values)))

    def __repr__(self):
        from .render import render

        return render(self)


class MethodView:
    """`p.method` inside a contract expression."""

    __slots__ = ("calls", "returns")

    def __init__(self, calls: list, returns: list):
        self.calls = calls
        self.returns = returns


class PortView:
    """A port parameter inside a contract expression: `p.calls`, `p.m.calls`, `p.m.returns`, `p.state`."""

    __slots__ = ("decl_name", "calls", "methods", "state")

    def __init__(self, decl_name: str, calls: list, methods: dict, state: dict):
        self.decl_name = decl_name
        self.calls = calls  # list[Record("Call", {method, args})]
        self.methods = methods  # name -> MethodView
        self.state = state  # name -> value

    def attr(self, name: str):
        if name == "calls":
            return self.calls
        if name in self.methods:
            return self.methods[name]
        if name in self.state:
            return self.state[name]
        raise AttributeError(f"port {self.decl_name} has no method or state named {name!r}")
