"""Contract IR loading: declaration tables, resolved types, compiled clauses, and source text."""

from __future__ import annotations

import hashlib
import os

from .errors import EvalError, ImplSignal, RuntimeProblem
from .evaluator import Compiler, names_in, unparse
from .types import (
    PRIMITIVES,
    T,
    TAlias,
    TEnum,
    TList,
    TMap,
    TOpt,
    TPort,
    TPrim,
    TRecord,
    TRefined,
    TSet,
    TTuple,
)


def camel(name: str) -> str:
    head, *rest = name.split("_")
    return head + "".join(p[:1].upper() + p[1:] for p in rest)


class Param:
    __slots__ = ("name", "type", "mutable", "is_port", "port")

    def __init__(self, name: str, type_: T, mutable: bool, port: str | None):
        self.name = name
        self.type = type_
        self.mutable = mutable
        self.is_port = port is not None
        self.port = port

    def __repr__(self):
        return f"{self.name}: {self.type!r}"


class Clause:
    """One compiled contract line."""

    __slots__ = ("kind", "index", "line", "text", "ir", "fn", "variant")

    def __init__(self, kind: str, index: int, ir: dict, fn, text: str, variant: str | None = None):
        self.kind = kind
        self.index = index
        self.ir = ir
        self.fn = fn
        self.line = ir["span"]["line"] if ir else 0
        self.text = text
        self.variant = variant

    def to_json(self) -> dict:
        return {"kind": self.kind, "index": self.index, "line": self.line, "text": self.text}

    def eval(self, env: dict):
        try:
            return self.fn(env)
        except EvalError as e:
            if not e.line:
                e.line = self.line
                e.text = self.text
            raise
        except ImplSignal:
            raise
        except Exception as e:  # noqa: BLE001
            raise EvalError(self.line, f"{type(e).__name__}: {e}", self.text) from None


class FnSpec:
    def __init__(self, contract: "Contract", decl: dict):
        c = contract
        self.decl = decl
        self.name = decl["name"]["name"]
        self.line = decl["span"]["line"]
        self.params = [c.param(p) for p in decl["params"]]
        self.ret = c.type_of(decl["ret"]) if decl.get("ret") else TPrim("none")
        self.effects = {i["name"] for i in decl.get("effects", [])}
        self.port_params = [p for p in self.params if p.is_port]
        self.value_params = [p for p in self.params if not p.is_port]
        names = [p.name for p in self.params]
        base = frozenset(names)
        with_result = base | {"result"}
        with_error = base | {"error"}
        self.requires = [
            Clause("requires", i, e, c.compiler.compile(e, base), c.text_of(e)) for i, e in enumerate(decl.get("requires", []))
        ]
        self.raises = []
        for i, r in enumerate(decl.get("raises", [])):
            variant = r["variant"]["name"]
            when = r.get("when")
            if when is not None:
                self.raises.append(
                    Clause("raises", i, when, c.compiler.compile(when, base), c.text_of(r), variant)
                )
            else:
                self.raises.append(Clause("raises", i, r, None, c.text_of(r), variant))
        self.declared = [cl.variant for cl in self.raises]
        self.all_have_when = bool(self.raises) and all(cl.fn is not None for cl in self.raises)
        self.ensures = [
            Clause("ensures", i, e, c.compiler.compile(e, with_result), c.text_of(e)) for i, e in enumerate(decl.get("ensures", []))
        ]
        self.on_raise = [
            Clause("on_raise", i, e, c.compiler.compile(e, with_error), c.text_of(e)) for i, e in enumerate(decl.get("on_raise", []))
        ]
        self.examples = []
        for i, ex in enumerate(decl.get("examples", [])):
            cl = Clause("examples", i, ex, c.compiler.compile(ex["expr"], frozenset()), c.text_of(ex))
            cl.variant = ex["raises"]["name"] if ex.get("raises") else None
            self.examples.append(cl)


class LawSpec:
    def __init__(self, contract: "Contract", decl: dict):
        c = contract
        self.decl = decl
        self.name = decl["name"]["name"]
        self.line = decl["span"]["line"]
        self.binders = [c.param(p) for p in decl["binders"]]
        scope = frozenset(p.name for p in self.binders)
        self.requires = [
            Clause("requires", i, e, c.compiler.compile(e, scope), c.text_of(e)) for i, e in enumerate(decl.get("requires", []))
        ]
        self.body = Clause("law", 0, decl["body"], c.compiler.compile(decl["body"], scope), c.text_of(decl["body"]))
        self.calls = sorted(n for n in names_in(decl["body"]) if n in c.fns)


class Contract:
    def __init__(self, ir: dict, root: str):
        if ir.get("writ_ir") != 1:
            raise RuntimeProblem("E_RUNTIME", f"unsupported IR version {ir.get('writ_ir')!r}")
        self.ir = ir
        self.root = os.path.abspath(root)
        self.module = ir["module"]
        self.types: dict = ir.get("types", {})
        self.enums: dict = ir.get("enums", {})
        self.variants: dict = ir.get("variants", {})
        self.ports: dict = ir.get("ports", {})
        self.defs: dict = ir.get("defs", {})
        self.fns: dict = ir.get("fns", {})
        self.laws_ir: list = ir.get("laws", [])
        self.binds: list = ir.get("binds", [])
        self._source = self._load_source()
        self.compiler = Compiler(self)
        self._named: dict[str, T] = {}
        self._texpr_cache: dict[int, T] = {}
        self._fn_specs: dict[str, FnSpec] = {}
        self._law_specs: dict[str, LawSpec] = {}

    # ---- source text -------------------------------------------------------------------------

    def _load_source(self) -> bytes | None:
        src = self.ir.get("source") or {}
        path = src.get("path")
        if not path:
            return None
        full = path if os.path.isabs(path) else os.path.join(self.root, path)
        try:
            with open(full, "rb") as f:
                data = f.read()
        except OSError:
            return None
        sha = src.get("sha256")
        if sha and hashlib.sha256(data).hexdigest() != sha:
            return None
        return data

    def text_of(self, node: dict) -> str:
        span = node.get("span") or {}
        if self._source is not None and span.get("end", 0) > span.get("start", 0):
            try:
                return self._source[span["start"] : span["end"]].decode("utf-8")
            except (UnicodeDecodeError, IndexError):
                pass
        if "e" in node:
            return unparse(node)
        if "expr" in node:  # example
            text = unparse(node["expr"])
            if node.get("raises"):
                text += " raises " + node["raises"]["name"]
            return text
        if "variant" in node:  # raises clause
            text = node["variant"]["name"]
            if node.get("when"):
                text += " when " + unparse(node["when"])
            return text
        if node.get("s") == "assign":
            return f"{node['target']['name']} = {unparse(node['value'])}"
        if node.get("s") == "return":
            return "return " + unparse(node["value"])
        return ""

    # ---- binds -------------------------------------------------------------------------------

    def python_bind(self) -> dict | None:
        for b in self.binds:
            if b.get("lang") == "python":
                return b
        return None

    def naming(self) -> str:
        b = self.python_bind()
        return (b or {}).get("naming", "verbatim")

    def impl_name(self, name: str) -> str:
        return camel(name) if self.naming() == "camel" else name

    # ---- types -------------------------------------------------------------------------------

    def record_fields(self, name: str):
        t = self.named(name)
        if isinstance(t, TRecord):
            return t.fields
        return None

    def variant_fields(self, variant: str) -> list:
        enum = self.named(self.variants[variant])
        return enum.variants[variant]

    def named(self, name: str) -> T:
        t = self._named.get(name)
        if t is not None:
            return t
        if name in PRIMITIVES:
            t = TPrim(name)
            self._named[name] = t
            return t
        if name in self.types:
            decl = self.types[name]
            body = decl["body"]
            if body["kind"] == "alias":
                t = TAlias(name)
                self._named[name] = t
                t.target = self.type_of(body["ty"])
                return t
            t = TRecord(name)
            self._named[name] = t
            t.fields = [(f["name"]["name"], self.type_of(f["ty"])) for f in body["fields"]]
            inv = body.get("invariant")
            if inv is not None:
                f = self.compiler.compile(inv, frozenset({"it"}))
                t.invariant_ir = inv
                t.invariant_text = self.text_of(inv)
                t.invariant = f
            return t
        if name in self.enums:
            t = TEnum(name)
            self._named[name] = t
            for v in self.enums[name]["variants"]:
                fields = [(f["name"]["name"], self.type_of(f["ty"])) for f in v["fields"]]
                t.variants[v["name"]["name"]] = fields
                if fields:
                    t.unit_only = False
            return t
        if name in self.ports:
            t = TPort(name)
            self._named[name] = t
            return t
        raise RuntimeProblem("E_RUNTIME", f"unknown type {name!r} in IR")

    def type_of(self, te: dict, extra_scope: frozenset = frozenset()) -> T:
        key = id(te)
        t = self._texpr_cache.get(key)
        if t is not None:
            return t
        k = te["t"]
        if k == "named":
            name = te["name"]["name"]
            args = te.get("args") or []
            if name == "list":
                t = TList(self.type_of(args[0], extra_scope))
            elif name == "set":
                t = TSet(self.type_of(args[0], extra_scope))
            elif name == "map":
                t = TMap(self.type_of(args[0], extra_scope), self.type_of(args[1], extra_scope))
            else:
                t = self.named(name)
        elif k == "tuple":
            t = TTuple([self.type_of(i, extra_scope) for i in te["items"]])
        elif k == "optional":
            t = TOpt(self.type_of(te["inner"], extra_scope))
        elif k == "refined":
            base = self.type_of(te["base"], extra_scope)
            pred_ir = te["pred"]
            dynamic = "prev" in names_in(pred_ir)
            scope = frozenset({"it"}) | extra_scope | ({"prev"} if dynamic else frozenset())
            f = self.compiler.compile(pred_ir, scope)
            t = TRefined(base, pred_ir, f, dynamic, self.text_of(pred_ir))
        else:
            raise RuntimeProblem("E_RUNTIME", f"unknown type expression {k!r}")
        self._texpr_cache[key] = t
        return t

    def param(self, p: dict) -> Param:
        ty = self.type_of(p["ty"])
        port = None
        te = p["ty"]
        if te["t"] == "named" and te["name"]["name"] in self.ports:
            port = te["name"]["name"]
        return Param(p["name"]["name"], ty, bool(p.get("mutable")), port)

    # ---- specs -------------------------------------------------------------------------------

    def fn(self, name: str) -> FnSpec:
        s = self._fn_specs.get(name)
        if s is None:
            s = FnSpec(self, self.fns[name])
            self._fn_specs[name] = s
        return s

    def law(self, name: str) -> LawSpec:
        s = self._law_specs.get(name)
        if s is None:
            decl = next(l for l in self.laws_ir if l["name"]["name"] == name)
            s = LawSpec(self, decl)
            self._law_specs[name] = s
        return s

    def local_fns(self) -> list[str]:
        origins = self.ir.get("origins") or {}
        return [n for n in self.fns if origins.get(n, self.module) == self.module]

    def law_names(self) -> list[str]:
        return [l["name"]["name"] for l in self.laws_ir]
