"""Compiles IR expressions into Python closures with Python semantics (reference section 7).

A compiled expression is `f(env) -> value`. `env` is a dict holding local names (parameters, binders,
`it`, `result`, `error`, `prev`) plus two reserved keys: `@ctx` (the `EvalContext`, used for calls to
contract functions) and `@old` (the pre-call environment for `old(...)`).
"""

from __future__ import annotations

import operator
from typing import Any, Callable

from .errors import EvalError, ImplSignal
from .render import render
from .values import EnumVal, MethodView, PortSetup, PortView, Record

Closure = Callable[[dict], Any]

BUILTINS = (
    "len sum min max abs all any sorted reversed list set range enumerate zip count unique is_sorted "
    "fold scan old"
).split()


class EvalContext:
    """Hooks a contract evaluation needs from the outside world."""

    def call_fn(self, name: str, args: list, kwargs: dict):  # pragma: no cover - overridden
        raise EvalError(0, f"calling the contract function {name}() is not allowed here")


NO_CALLS = EvalContext()


class DefRef:
    __slots__ = ("name",)

    def __init__(self, name: str):
        self.name = name


def _unique(xs) -> bool:
    xs = list(xs)
    try:
        return len(set(xs)) == len(xs)
    except TypeError:
        for i, a in enumerate(xs):
            for b in xs[i + 1 :]:
                if a == b:
                    return False
        return True


def _is_sorted(xs) -> bool:
    xs = list(xs)
    return all(a <= b for a, b in zip(xs, xs[1:]))


def _count(xs, x) -> int:
    if isinstance(xs, (list, tuple, str)):
        return xs.count(x)
    return sum(1 for e in xs if e == x)


def _range(*args):
    return list(range(*args))


def _reversed(xs):
    if isinstance(xs, str):
        return xs[::-1]
    return list(reversed(list(xs)))


def _list(xs=()):
    return list(xs)


def _set(xs=()):
    return set(xs)


def _enumerate(xs):
    return list(enumerate(xs))


def _zip(*xss):
    return list(zip(*xss))


def _sorted(xs):
    return sorted(xs)


SIMPLE_BUILTINS = {
    "len": len,
    "sum": sum,
    "min": min,
    "max": max,
    "abs": abs,
    "all": all,
    "any": any,
    "sorted": _sorted,
    "reversed": _reversed,
    "list": _list,
    "set": _set,
    "range": _range,
    "enumerate": _enumerate,
    "zip": _zip,
    "count": _count,
    "unique": _unique,
    "is_sorted": _is_sorted,
}

_BINOPS = {
    "add": operator.add,
    "sub": operator.sub,
    "mul": operator.mul,
    "div": operator.truediv,
    "floor_div": operator.floordiv,
    "mod": operator.mod,
    "pow": operator.pow,
    "bit_or": operator.or_,
    "bit_and": operator.and_,
}

_CMPOPS = {
    "eq": operator.eq,
    "ne": operator.ne,
    "lt": operator.lt,
    "le": operator.le,
    "gt": operator.gt,
    "ge": operator.ge,
    "in": lambda a, b: a in b,
    "not_in": lambda a, b: a not in b,
}

CMP_SYMBOLS = {"eq": "==", "ne": "!=", "lt": "<", "le": "<=", "gt": ">", "ge": ">=", "in": "in", "not_in": "not in"}


def get_attr(v, name: str):
    t = type(v)
    if t is Record or t is EnumVal:
        try:
            return v.fields[name]
        except KeyError:
            raise EvalError(0, f"{render(v)} has no field {name!r}") from None
    if t is PortView:
        return v.attr(name)
    if t is MethodView:
        if name == "calls":
            return v.calls
        if name == "returns":
            return v.returns
        raise EvalError(0, f"port method view has no attribute {name!r}")
    raise EvalError(0, f"cannot read .{name} of {render(v)}")


def format_part(v) -> str:
    """f-string interpolation: strings unquoted, ints and floats as Python prints them, every other value
    as its Writ literal."""
    if isinstance(v, str):
        return v
    if isinstance(v, (int, float)) and not isinstance(v, bool):
        return str(v)
    return render(v)


def names_in(expr: dict) -> set[str]:
    """Every `name` referenced anywhere in an expression (over-approximation; ignores binders)."""
    out: set[str] = set()

    def walk(x):
        if isinstance(x, dict):
            if x.get("e") == "name":
                out.add(x["name"])
            for k, v in x.items():
                if k != "span":
                    walk(v)
        elif isinstance(x, list):
            for v in x:
                walk(v)

    walk(expr)
    return out


class Compiler:
    def __init__(self, contract):
        self.c = contract
        self._defs: dict[str, Callable] = {}
        self._unit_variants: dict[str, EnumVal] = {}
        self._block_cache: dict[int, Closure] = {}

    # ---- defs --------------------------------------------------------------------------------

    def def_fn(self, name: str) -> Callable:
        """`run(args, ctx)` for a `def`, compiled on first use."""
        fn = self._defs.get(name)
        if fn is None:
            fn = self._compile_def(self.c.defs[name])
            self._defs[name] = fn
        return fn

    def _compile_def(self, d: dict) -> Callable:
        params = [p["name"]["name"] for p in d["params"]]
        scope = set(params)
        steps = []
        for st in d["body"]["stmts"]:
            f = self.compile(st["value"], frozenset(scope))
            if st["s"] == "assign":
                target = st["target"]["name"]
                steps.append((False, target, f, st))
                scope.add(target)
            else:
                steps.append((True, None, f, st))
        def_name = d["name"]["name"]

        def run(args, ctx):
            if len(args) != len(params):
                raise self.c.eval_error(d, f"{def_name}() takes {len(params)} arguments, got {len(args)}")
            env = dict(zip(params, args))
            env["@ctx"] = ctx
            for is_return, target, f, st in steps:
                try:
                    v = f(env)
                except EvalError as e:
                    if not e.line:
                        located = self.c.eval_error(st, e.message)
                        e.line, e.text, e.file = located.line, located.text, located.file
                    raise
                except ImplSignal:
                    raise
                except Exception as e:  # noqa: BLE001
                    raise self.c.eval_error(st, f"{type(e).__name__}: {e}") from None
                if is_return:
                    return v
                env[target] = v
            raise self.c.eval_error(d, f"{def_name}() has no return")

        return run

    def run_block(self, stmts: list, env: dict, state_names: set) -> tuple[Any, dict]:
        """Run a port model body. Returns (return value, updated state)."""
        updates = {}
        scope = set(env) - {"@ctx", "@old"}
        for st in stmts:
            key = id(st)
            f = self._block_cache.get(key)
            if f is None:
                f = self.compile(st["value"], frozenset(scope))
                self._block_cache[key] = f
            try:
                v = f(env)
            except EvalError as e:
                if not e.line:
                    located = self.c.eval_error(st, e.message)
                    e.line, e.text, e.file = located.line, located.text, located.file
                raise
            except ImplSignal:
                raise
            except Exception as e:  # noqa: BLE001
                raise self.c.eval_error(st, f"{type(e).__name__}: {e}") from None
            if st["s"] == "return":
                return v, updates
            target = st["target"]["name"]
            env[target] = v
            scope.add(target)
            if target in state_names:
                updates[target] = v
        return None, updates

    # ---- expressions -------------------------------------------------------------------------

    def compile(self, e: dict, scope: frozenset) -> Closure:
        kind = e["e"]
        m = getattr(self, "_c_" + kind)
        return m(e, scope)

    def _c_int(self, e, scope):
        v = int(e["value"])
        return lambda env: v

    def _c_float(self, e, scope):
        v = float(e["value"])
        return lambda env: v

    def _c_str(self, e, scope):
        v = e["value"]
        return lambda env: v

    def _c_bool(self, e, scope):
        v = bool(e["value"])
        return lambda env: v

    def _c_none(self, e, scope):
        return lambda env: None

    def _c_f_str(self, e, scope):
        parts = []
        for p in e["parts"]:
            if p["p"] == "lit":
                text = p["text"]
                parts.append(lambda env, text=text: text)
            else:
                f = self.compile(p["expr"], scope)
                parts.append(lambda env, f=f: format_part(f(env)))
        return lambda env: "".join(p(env) for p in parts)

    def _c_name(self, e, scope):
        name = e["name"]
        if name in scope:

            def local(env, name=name):
                try:
                    return env[name]
                except KeyError:
                    raise EvalError(0, f"name {name!r} is not bound") from None

            return local
        c = self.c
        if name in c.defs:
            ref = DefRef(name)
            return lambda env: ref
        if name in c.variants:
            v = self.unit_variant(name)
            if v is not None:
                return lambda env: v
        if name in c.fns or name in c.types or name in c.variants or name in c.ports:
            raise EvalError(e["span"]["line"], f"{name} must be called")
        def unbound(env, name=name):
            if name in env:
                return env[name]
            raise EvalError(0, f"name {name!r} is not bound")

        return unbound

    def unit_variant(self, name: str):
        v = self._unit_variants.get(name)
        if v is None:
            enum = self.c.variants[name]
            fields = self.c.variant_fields(name)
            if fields:
                return None
            v = EnumVal(enum, name)
            self._unit_variants[name] = v
        return v

    def _c_list(self, e, scope):
        items = [self.compile(x, scope) for x in e["items"]]
        return lambda env: [f(env) for f in items]

    def _c_set(self, e, scope):
        items = [self.compile(x, scope) for x in e["items"]]
        return lambda env: {f(env) for f in items}

    def _c_tuple(self, e, scope):
        items = [self.compile(x, scope) for x in e["items"]]
        return lambda env: tuple(f(env) for f in items)

    def _c_map(self, e, scope):
        entries = [(self.compile(x["key"], scope), self.compile(x["value"], scope)) for x in e["entries"]]
        return lambda env: {k(env): v(env) for k, v in entries}

    def _c_attr(self, e, scope):
        obj = self.compile(e["obj"], scope)
        name = e["name"]["name"]
        return lambda env: get_attr(obj(env), name)

    def _c_index(self, e, scope):
        obj = self.compile(e["obj"], scope)
        idx = self.compile(e["index"], scope)
        return lambda env: obj(env)[idx(env)]

    def _c_slice(self, e, scope):
        obj = self.compile(e["obj"], scope)
        lo = self.compile(e["lo"], scope) if e.get("lo") else (lambda env: None)
        hi = self.compile(e["hi"], scope) if e.get("hi") else (lambda env: None)
        return lambda env: obj(env)[lo(env) : hi(env)]

    def _c_unary(self, e, scope):
        f = self.compile(e["operand"], scope)
        if e["op"] == "not":
            return lambda env: not f(env)
        return lambda env: -f(env)

    def _c_binary(self, e, scope):
        op = e["op"]
        left = self.compile(e["left"], scope)
        right = self.compile(e["right"], scope)
        if op == "and":
            return lambda env: left(env) and right(env)
        if op == "or":
            return lambda env: left(env) or right(env)
        if op == "implies":
            return lambda env: (not left(env)) or right(env)
        fn = _BINOPS[op]
        if op == "div":

            def div(env):
                a, b = left(env), right(env)
                if type(a) is int and type(b) is int:
                    raise EvalError(0, "`/` is for floats; use `//` on integers")
                return a / b

            return div
        return lambda env: fn(left(env), right(env))

    def _c_compare(self, e, scope):
        first = self.compile(e["first"], scope)
        rest = [(_CMPOPS[op], self.compile(x, scope)) for op, x in e["rest"]]
        if len(rest) == 1:
            op, right = rest[0]
            return lambda env: op(first(env), right(env))

        def chain(env):
            a = first(env)
            for op, f in rest:
                b = f(env)
                if not op(a, b):
                    return False
                a = b
            return True

        return chain

    def _c_if_else(self, e, scope):
        cond = self.compile(e["cond"], scope)
        then = self.compile(e["then"], scope)
        other = self.compile(e["otherwise"], scope)
        return lambda env: then(env) if cond(env) else other(env)

    def _c_is(self, e, scope):
        f = self.compile(e["operand"], scope)
        variant = e["variant"]["name"]
        return lambda env: _is_variant(f(env), variant)

    def _c_comp(self, e, scope):
        clauses = []
        inner = set(scope)
        for cl in e["clauses"]:
            it = self.compile(cl["iter"], frozenset(inner))
            tgt = cl["target"]
            if tgt["k"] == "name":
                names = (tgt["name"]["name"],)
            else:
                names = tuple(n["name"] for n in tgt["names"])
            inner.update(names)
            conds = [self.compile(c, frozenset(inner)) for c in cl["conds"]]
            clauses.append((it, names, conds))
        inner_scope = frozenset(inner)
        elt = self.compile(e["elt"], inner_scope)
        value = self.compile(e["value"], inner_scope) if e.get("value") else None
        kind = e["kind"]

        def gen(env):
            child = dict(env)
            yield from _comp_rec(child, clauses, 0, elt, value)

        if kind == "list":
            return lambda env: list(gen(env))
        if kind == "set":
            return lambda env: set(gen(env))
        if kind == "map":
            return lambda env: dict(gen(env))
        return gen

    def _c_call(self, e, scope):
        func = e["func"]
        pos = [self.compile(a["value"], scope) for a in e["args"] if a.get("name") is None]
        kw = [(a["name"]["name"], self.compile(a["value"], scope)) for a in e["args"] if a.get("name") is not None]
        line = e["span"]["line"]
        if func["e"] == "attr":
            obj = self.compile(func["obj"], scope)
            meth = func["name"]["name"]

            def method(env):
                target = obj(env)
                if isinstance(target, (Record, EnumVal, PortView, MethodView)):
                    raise EvalError(line, f".{meth}() is not a method of {render(target)}")
                return getattr(target, meth)(*[p(env) for p in pos], **{k: f(env) for k, f in kw})

            return method
        if func["e"] != "name":
            raise EvalError(line, "only named functions can be called")
        name = func["name"]
        c = self.c
        if name in scope:
            raise EvalError(line, f"{name} is not callable")
        if name in c.defs:
            run = None

            def call_def(env):
                nonlocal run
                if run is None:
                    run = self.def_fn(name)
                args = [p(env) for p in pos]
                if kw:
                    params = [p["name"]["name"] for p in c.defs[name]["params"]]
                    full = dict(zip(params, args))
                    full.update({k: f(env) for k, f in kw})
                    args = [full[p] for p in params]
                return run(args, env["@ctx"])

            return call_def
        if name in c.fns:

            def call_fn(env):
                return env["@ctx"].call_fn(name, [p(env) for p in pos], {k: f(env) for k, f in kw})

            return call_fn
        if name in c.types:
            rec = c.record_fields(name)
            if rec is None:
                raise EvalError(line, f"{name} is not a record type")
            order = [n for n, _ in rec]

            def construct(env):
                vals = {k: f(env) for k, f in kw}
                for n, p in zip(order, pos):
                    vals[n] = p(env)
                return Record(name, {n: vals[n] for n in order if n in vals})

            return construct
        if name in c.variants:
            fields = [n for n, _ in c.variant_fields(name)]
            enum = c.variants[name]

            def variant(env):
                vals = {k: f(env) for k, f in kw}
                for n, p in zip(fields, pos):
                    vals[n] = p(env)
                return EnumVal(enum, name, {n: vals[n] for n in fields if n in vals})

            return variant
        if name in c.ports:
            return lambda env: PortSetup(name, {k: f(env) for k, f in kw})
        if name == "old":
            (arg,) = pos

            def old(env):
                prior = env.get("@old")
                if prior is None:
                    raise EvalError(line, "old(...) is only available after a call")
                return arg({**env, **prior})

            return old
        if name in ("fold", "scan"):
            step_ir = e["args"][0]["value"]
            if step_ir["e"] != "name" or step_ir["name"] not in c.defs:
                raise EvalError(line, f"the first argument of {name} must name a def")
            step = step_ir["name"]
            init, xs = pos[1], pos[2]
            run = None

            def fold(env):
                nonlocal run
                if run is None:
                    run = self.def_fn(step)
                ctx = env["@ctx"]
                acc = init(env)
                if name == "fold":
                    for x in xs(env):
                        acc = run([acc, x], ctx)
                    return acc
                out = []
                for x in xs(env):
                    acc = run([acc, x], ctx)
                    out.append(acc)
                return out

            return fold
        if name in SIMPLE_BUILTINS:
            fn = SIMPLE_BUILTINS[name]
            if not kw:
                if len(pos) == 1:
                    (a0,) = pos
                    return lambda env: fn(a0(env))
                return lambda env: fn(*[p(env) for p in pos])
            return lambda env: fn(*[p(env) for p in pos], **{k: f(env) for k, f in kw})
        raise EvalError(line, f"unknown function {name}")


def _is_variant(v, variant: str) -> bool:
    return isinstance(v, EnumVal) and v.variant == variant


def _comp_rec(child, clauses, i, elt, value):
    it, names, conds = clauses[i]
    last = i == len(clauses) - 1
    for item in it(child):
        if len(names) == 1:
            child[names[0]] = item
        else:
            vals = tuple(item)
            if len(vals) != len(names):
                raise EvalError(0, f"cannot unpack {len(vals)} values into {len(names)} names")
            for n, x in zip(names, vals):
                child[n] = x
        ok = True
        for c in conds:
            if not c(child):
                ok = False
                break
        if not ok:
            continue
        if last:
            if value is None:
                yield elt(child)
            else:
                yield (elt(child), value(child))
        else:
            yield from _comp_rec(child, clauses, i + 1, elt, value)


# ---- unparsing (fallback text and law counterexamples) ---------------------------------------

_PREC = {
    "if_else": 1,
    "implies": 2,
    "or": 3,
    "and": 4,
    "not": 5,
    "compare": 6,
    "is": 6,
    "bit_or": 7,
    "bit_and": 8,
    "add": 9,
    "sub": 9,
    "mul": 10,
    "div": 10,
    "floor_div": 10,
    "mod": 10,
    "neg": 11,
    "pow": 12,
}
_SYM = {
    "add": "+",
    "sub": "-",
    "mul": "*",
    "div": "/",
    "floor_div": "//",
    "mod": "%",
    "pow": "**",
    "and": "and",
    "or": "or",
    "implies": "implies",
    "bit_or": "|",
    "bit_and": "&",
}


def unparse(e: dict, subst: dict | None = None) -> str:
    """Writ source for an IR expression. `subst` maps names to replacement source text."""
    return _unparse(e, subst or {})[0]


def _prec(e: dict) -> int:
    k = e["e"]
    if k == "binary":
        return _PREC[e["op"]]
    if k == "unary":
        return _PREC["not" if e["op"] == "not" else "neg"]
    if k in ("if_else", "compare", "is"):
        return _PREC[k]
    return 99


def _wrap(e: dict, subst: dict, min_prec: int) -> str:
    s = _unparse(e, subst)[0]
    return f"({s})" if _prec(e) < min_prec else s


def _unparse(e: dict, subst: dict) -> tuple[str, int]:
    k = e["e"]
    if k == "int":
        return e["value"], 99
    if k == "float":
        from .render import render_float

        return render_float(float(e["value"])), 99
    if k == "str":
        from .render import render_str

        return render_str(e["value"]), 99
    if k == "bool":
        return ("true" if e["value"] else "false"), 99
    if k == "none":
        return "none", 99
    if k == "name":
        return subst.get(e["name"], e["name"]), 99
    if k == "f_str":
        out = []
        for p in e["parts"]:
            if p["p"] == "lit":
                out.append(p["text"].replace("\\", "\\\\").replace('"', '\\"').replace("{", "{{").replace("}", "}}"))
            else:
                out.append("{" + unparse(p["expr"], subst) + "}")
        return 'f"' + "".join(out) + '"', 99
    if k == "list":
        return "[" + ", ".join(unparse(x, subst) for x in e["items"]) + "]", 99
    if k == "set":
        if not e["items"]:
            return "set()", 99
        return "{" + ", ".join(unparse(x, subst) for x in e["items"]) + "}", 99
    if k == "tuple":
        items = [unparse(x, subst) for x in e["items"]]
        if len(items) == 1:
            return f"({items[0]},)", 99
        return "(" + ", ".join(items) + ")", 99
    if k == "map":
        return "{" + ", ".join(f"{unparse(x['key'], subst)}: {unparse(x['value'], subst)}" for x in e["entries"]) + "}", 99
    if k == "call":
        args = []
        for a in e["args"]:
            v = unparse(a["value"], subst)
            if len(e["args"]) == 1 and a["value"]["e"] == "comp" and a["value"]["kind"] == "gen":
                v = v[1:-1]
            args.append(f"{a['name']['name']}={v}" if a.get("name") else v)
        return _wrap(e["func"], subst, 13) + "(" + ", ".join(args) + ")", 99
    if k == "attr":
        return _wrap(e["obj"], subst, 13) + "." + e["name"]["name"], 99
    if k == "index":
        return _wrap(e["obj"], subst, 13) + "[" + unparse(e["index"], subst) + "]", 99
    if k == "slice":
        lo = unparse(e["lo"], subst) if e.get("lo") else ""
        hi = unparse(e["hi"], subst) if e.get("hi") else ""
        return _wrap(e["obj"], subst, 13) + f"[{lo}:{hi}]", 99
    if k == "unary":
        if e["op"] == "not":
            return "not " + _wrap(e["operand"], subst, 5), 5
        return "-" + _wrap(e["operand"], subst, 11), 11
    if k == "binary":
        p = _PREC[e["op"]]
        sym = _SYM[e["op"]]
        if e["op"] in ("pow", "implies"):
            left = _wrap(e["left"], subst, p + 1)
            right = _wrap(e["right"], subst, p)
        else:
            left = _wrap(e["left"], subst, p)
            right = _wrap(e["right"], subst, p + 1)
        return f"{left} {sym} {right}", p
    if k == "compare":
        out = [_wrap(e["first"], subst, 7)]
        for op, x in e["rest"]:
            out.append(CMP_SYMBOLS[op])
            out.append(_wrap(x, subst, 7))
        return " ".join(out), 6
    if k == "is":
        return _wrap(e["operand"], subst, 7) + " is " + e["variant"]["name"], 6
    if k == "if_else":
        return (
            f"{_wrap(e['then'], subst, 2)} if {_wrap(e['cond'], subst, 2)} else {_wrap(e['otherwise'], subst, 1)}",
            1,
        )
    if k == "comp":
        cls = []
        for cl in e["clauses"]:
            t = cl["target"]
            tgt = t["name"]["name"] if t["k"] == "name" else ", ".join(n["name"] for n in t["names"])
            s = f"for {tgt} in {_wrap(cl['iter'], subst, 2)}"
            for c in cl["conds"]:
                s += f" if {_wrap(c, subst, 2)}"
            cls.append(s)
        body = unparse(e["elt"], subst)
        if e["kind"] == "map":
            body += ": " + unparse(e["value"], subst)
        inner = body + " " + " ".join(cls)
        if e["kind"] == "list":
            return f"[{inner}]", 99
        if e["kind"] == "gen":
            return f"({inner})", 99
        return "{" + inner + "}", 99
    return f"<{k}>", 99
