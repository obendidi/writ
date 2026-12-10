"""Conversion between contract values and the native Python values an implementation sees (reference
section 3), with shape checking for values coming back from the implementation."""

from __future__ import annotations

import dataclasses
import enum as _enum

from .errors import EvalError
from .evaluator import NO_CALLS
from .render import render, render_native
from .subject import RemoteEnumMember
from .types import TAlias, TEnum, TList, TMap, TOpt, TPrim, TRecord, TRefined, TSet, TTuple, T
from .values import EnumVal, Record


class HashableDict(dict):
    """A record or enum value used as a set element or map key on the implementation side."""

    def __hash__(self):
        return hash(frozenset((k, _hashable(v)) for k, v in self.items()))


def _hashable(v):
    if isinstance(v, list):
        return tuple(_hashable(x) for x in v)
    if isinstance(v, dict) and not isinstance(v, HashableDict):
        return frozenset((k, _hashable(x)) for k, x in v.items())
    if isinstance(v, set):
        return frozenset(v)
    return v


class ShapeError(Exception):
    def __init__(self, path: str, message: str):
        super().__init__(message)
        self.path = path
        self.message = message

    def describe(self) -> str:
        return f"{self.path}: {self.message}" if self.path else self.message


class Converter:
    def __init__(self, contract):
        self.c = contract
        self.camel = contract.naming() == "camel"

    def field_name(self, name: str) -> str:
        if self.camel:
            from .contract import camel

            return camel(name)
        return name

    # ---- contract -> native ------------------------------------------------------------------

    def to_native(self, t: T, v, hashable: bool = False):
        while isinstance(t, (TAlias, TRefined)):
            t = t.target if isinstance(t, TAlias) else t.base
        if isinstance(t, TPrim):
            return v
        if isinstance(t, TOpt):
            return None if v is None else self.to_native(t.inner, v, hashable)
        if isinstance(t, TList):
            items = [self.to_native(t.elem, x) for x in v]
            return tuple(items) if hashable else items
        if isinstance(t, TSet):
            items = {self.to_native(t.elem, x, True) for x in v}
            return frozenset(items) if hashable else items
        if isinstance(t, TMap):
            d = {self.to_native(t.key, k, True): self.to_native(t.val, x) for k, x in v.items()}
            return HashableDict(d) if hashable else d
        if isinstance(t, TTuple):
            return tuple(self.to_native(it, x, hashable) for it, x in zip(t.items, v))
        if isinstance(t, TRecord):
            d = {self.field_name(n): self.to_native(ft, v.fields[n], hashable) for n, ft in t.fields}
            return HashableDict(d) if hashable else d
        if isinstance(t, TEnum):
            if t.unit_only:
                return v.variant
            d = {"tag": v.variant}
            for n, ft in t.variants[v.variant]:
                d[self.field_name(n)] = self.to_native(ft, v.fields[n], hashable)
            return HashableDict(d) if hashable else d
        return v

    # ---- native -> contract ------------------------------------------------------------------

    def from_native(self, t: T, x, path: str = "", env: dict | None = None):
        """Convert and shape-check. Raises `ShapeError`; refinement predicates that fail to evaluate
        raise `EvalError`."""
        if isinstance(t, TAlias):
            return self.from_native(t.target, x, path, env)
        if isinstance(t, TRefined):
            v = self.from_native(t.base, x, path, env)
            if not self.check_pred(t, v, env):
                raise ShapeError(path, f"{render(v)} does not satisfy `{t.text}`")
            return v
        if isinstance(t, TPrim):
            n = t.name
            if n == "int":
                if type(x) is bool or not isinstance(x, int):
                    raise ShapeError(path, f"expected int, got {_describe(x)}")
                return int(x)
            if n == "float":
                if type(x) is bool or not isinstance(x, (int, float)):
                    raise ShapeError(path, f"expected float, got {_describe(x)}")
                f = float(x)
                if f != f or f in (float("inf"), float("-inf")):
                    raise ShapeError(path, f"expected a finite float, got {f!r}")
                return f
            if n == "str":
                if not isinstance(x, str):
                    raise ShapeError(path, f"expected str, got {_describe(x)}")
                return str(x)
            if n == "bool":
                if type(x) is not bool:
                    raise ShapeError(path, f"expected bool, got {_describe(x)}")
                return x
            if n == "none":
                if x is not None:
                    raise ShapeError(path, f"expected none, got {_describe(x)}")
                return None
        if isinstance(t, TOpt):
            if x is None:
                return None
            return self.from_native(t.inner, x, path, env)
        if isinstance(t, TList):
            if not isinstance(x, list):
                raise ShapeError(path, f"expected list, got {_describe(x)}")
            return [self.from_native(t.elem, e, f"{path}[{i}]", env) for i, e in enumerate(list(x))]
        if isinstance(t, TSet):
            if not isinstance(x, (set, frozenset)):
                raise ShapeError(path, f"expected set, got {_describe(x)}")
            return {self.from_native(t.elem, e, f"{path}{{...}}", env) for e in list(x)}
        if isinstance(t, TMap):
            if not isinstance(x, dict):
                raise ShapeError(path, f"expected dict, got {_describe(x)}")
            out = {}
            for k, v in list(x.items()):
                kk = self.from_native(t.key, k, f"{path}{{key}}", env)
                out[kk] = self.from_native(t.val, v, f"{path}[{render(kk)}]", env)
            return out
        if isinstance(t, TTuple):
            if not isinstance(x, (tuple, list)):
                raise ShapeError(path, f"expected tuple, got {_describe(x)}")
            if len(x) != len(t.items):
                raise ShapeError(path, f"expected a tuple of {len(t.items)} items, got {len(x)}")
            return tuple(self.from_native(it, e, f"{path}[{i}]", env) for i, (it, e) in enumerate(zip(t.items, x)))
        if isinstance(t, TRecord):
            fields = self._record_fields(t, x, path)
            vals = {}
            for n, ft in t.fields:
                vals[n] = self.from_native(ft, fields[n], f"{path}.{n}" if path else n, env)
            rec = Record(t.name, vals)
            if t.invariant is not None and not self.check_invariant(t, rec):
                raise ShapeError(path, f"{render(rec)} does not satisfy `{t.invariant_text}`")
            return rec
        if isinstance(t, TEnum):
            return self._enum_from_native(t, x, path, env)
        raise ShapeError(path, f"cannot convert {_describe(x)}")

    def _record_fields(self, t: TRecord, x, path: str) -> dict:
        names = [n for n, _ in t.fields]
        impl_names = {n: self.field_name(n) for n in names}
        if isinstance(x, dict):
            missing = [impl_names[n] for n in names if impl_names[n] not in x]
            if missing:
                raise ShapeError(path, f"{t.name} is missing field(s) {', '.join(missing)}")
            extra = sorted(str(k) for k in x if k not in impl_names.values())
            if extra:
                raise ShapeError(path, f"{t.name} has unexpected key(s) {', '.join(extra)}")
            return {n: x[impl_names[n]] for n in names}
        if x is None or isinstance(x, (int, float, str, bytes, list, tuple, set, frozenset)):
            raise ShapeError(path, f"expected {t.name}, got {_describe(x)}")
        if dataclasses.is_dataclass(x) or hasattr(x, "model_dump") or hasattr(x, "__dict__") or hasattr(x, "__slots__"):
            out = {}
            for n in names:
                try:
                    out[n] = getattr(x, impl_names[n])
                except AttributeError:
                    raise ShapeError(path, f"{t.name} is missing field {impl_names[n]}") from None
            return out
        raise ShapeError(path, f"expected {t.name}, got {_describe(x)}")

    def _enum_from_native(self, t: TEnum, x, path: str, env):
        if isinstance(x, RemoteEnumMember):
            x = x.value if isinstance(x.value, str) and x.value in t.variants else x.name
        if isinstance(x, _enum.Enum):
            x = x.value if isinstance(x.value, str) and x.value in t.variants else x.name
        if t.unit_only:
            if isinstance(x, str) and x in t.variants:
                return EnumVal(t.name, x)
            raise ShapeError(path, f"expected a variant of {t.name}, got {_describe(x)}")
        if isinstance(x, dict):
            tag = x.get("tag")
            if tag not in t.variants:
                raise ShapeError(path, f"expected a variant of {t.name} with a \"tag\" key, got {_describe(x)}")
            fields = {}
            for n, ft in t.variants[tag]:
                key = self.field_name(n)
                if key not in x:
                    raise ShapeError(path, f"{tag} is missing field {key}")
                fields[n] = self.from_native(ft, x[key], f"{path}.{n}", env)
            return EnumVal(t.name, tag, fields)
        tag = getattr(x, "tag", None)
        if isinstance(tag, str) and tag in t.variants:
            fields = {}
            for n, ft in t.variants[tag]:
                fields[n] = self.from_native(ft, getattr(x, self.field_name(n), None), f"{path}.{n}", env)
            return EnumVal(t.name, tag, fields)
        raise ShapeError(path, f"expected a variant of {t.name}, got {_describe(x)}")

    # ---- predicates --------------------------------------------------------------------------

    def check_pred(self, t: TRefined, v, env: dict | None = None) -> bool:
        e = {"it": v, "@ctx": NO_CALLS}
        if env:
            e.update(env)
        if t.dynamic and "prev" not in e:
            e["prev"] = None
        try:
            return bool(t.pred(e))
        except EvalError as err:
            if not err.line:
                located = self.c.eval_error(t.pred_ir, err.message)
                err.line, err.text, err.file = located.line, located.text, located.file
            raise
        except Exception as ex:  # noqa: BLE001
            raise self.c.eval_error(t.pred_ir, f"{type(ex).__name__}: {ex}") from None

    def check_invariant(self, t: TRecord, rec: Record) -> bool:
        try:
            return bool(t.invariant({"it": rec, "@ctx": NO_CALLS}))
        except EvalError as err:
            if not err.line:
                located = self.c.eval_error(t.invariant_ir, err.message)
                err.line, err.text, err.file = located.line, located.text, located.file
            raise
        except Exception as ex:  # noqa: BLE001
            raise self.c.eval_error(t.invariant_ir, f"{type(ex).__name__}: {ex}") from None

    def conforms(self, t: T, v, env: dict | None = None) -> bool:
        """Whether a contract value satisfies a type's refinements (structure is assumed)."""
        if isinstance(t, TAlias):
            return self.conforms(t.target, v, env)
        if isinstance(t, TRefined):
            return self.conforms(t.base, v, env) and self.check_pred(t, v, env)
        if isinstance(t, TOpt):
            return v is None or self.conforms(t.inner, v, env)
        if isinstance(t, TList):
            return isinstance(v, list) and all(self.conforms(t.elem, x, env) for x in v)
        if isinstance(t, TSet):
            return isinstance(v, (set, frozenset)) and all(self.conforms(t.elem, x, env) for x in v)
        if isinstance(t, TMap):
            return isinstance(v, dict) and all(
                self.conforms(t.key, k, env) and self.conforms(t.val, x, env) for k, x in v.items()
            )
        if isinstance(t, TTuple):
            return isinstance(v, tuple) and len(v) == len(t.items) and all(
                self.conforms(it, x, env) for it, x in zip(t.items, v)
            )
        if isinstance(t, TRecord):
            if not isinstance(v, Record) or v.type_name != t.name:
                return False
            if not all(self.conforms(ft, v.fields.get(n), env) for n, ft in t.fields):
                return False
            return t.invariant is None or self.check_invariant(t, v)
        if isinstance(t, TEnum):
            return isinstance(v, EnumVal) and v.variant in t.variants and all(
                self.conforms(ft, v.fields.get(n), env) for n, ft in t.variants[v.variant]
            )
        if isinstance(t, TPrim):
            n = t.name
            if n == "int":
                return type(v) is int
            if n == "float":
                return type(v) is float
            if n == "str":
                return isinstance(v, str)
            if n == "bool":
                return type(v) is bool
            return v is None
        return True


def _describe(x) -> str:
    return f"{type(x).__name__} {render_native(x, 60)}"
