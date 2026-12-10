"""`lint`: how much of the input space `requires` accepts, and which trivial implementations the
contract fails to rule out (runtime protocol section 3.2). Needs no implementation."""

from __future__ import annotations

from hypothesis import reject

from . import engine
from .contract import Contract
from .evaluator import NO_CALLS, names_in
from .render import render
from .session import Session
from .types import same_structure, zero_value

LINT_CASES = 100
RESTRICTIVE = 0.05


class _Raised(Exception):
    def __init__(self, code: str, fields: dict):
        super().__init__(code)
        self.code = code
        for k, v in fields.items():
            setattr(self, k, v)


def run_lint(c: Contract, seed: int, cases: int, timeout_ms: int, only: list[str] | None):
    session = Session(c, pool=None, seed=seed, cases=min(cases, LINT_CASES), timeout_ms=timeout_ms)
    result = {"requires_acceptance": {}, "weak": [], "warnings": []}
    names = [n for n in c.local_fns() if not only or n in only]
    for name in names:
        spec = c.fn(name)
        rate = _acceptance(session, spec, cases)
        result["requires_acceptance"][name] = round(rate, 2)
        if rate < RESTRICTIVE:
            result["warnings"].append(
                {
                    "code": "W_REQUIRES_RESTRICTIVE",
                    "fn": name,
                    "message": f"only {rate * 100:.0f}% of generated inputs satisfy `requires`",
                }
            )
        passing = []
        for label, impl in _trivial_impls(session, spec):
            impl.reached = 0
            # A program that only ever answered from the example table is a correct lookup table (the
            # examples cover every generated input), not evidence that the contract is weak.
            if _accepted(session, spec, impl) and impl.reached:
                passing.append(label)
        if passing:
            # One entry per function, so counting `weak` counts functions; the other trivial programs
            # that also pass are listed with it.
            message = f"a function that {passing[0]} satisfies this contract"
            if len(passing) > 1:
                message += f" ({len(passing) - 1} other trivial implementation(s) also do)"
            result["weak"].append({"fn": name, "impl": passing[0], "message": message, "also": passing[1:]})
    return result, session.errors


def _acceptance(session: Session, spec, cases: int) -> float:
    if not spec.requires:
        return 1.0
    stats = {"accepted": 0, "rejected": 0}

    def body(data):
        args, ps = session.draw_inputs(spec, data)
        if session.requires_hold(spec, args, ps):
            stats["accepted"] += 1
        else:
            stats["rejected"] += 1
            reject()

    try:
        engine.run(body, cases, session.seed, shrink=False)
    except engine.Unsatisfied:
        pass
    total = stats["accepted"] + stats["rejected"]
    return stats["accepted"] / total if total else 0.0


def _accepted(session: Session, spec, impl) -> bool:
    """Whether an implementation passes every check: examples, generated cases, and laws using it."""
    session.impls = {spec.name: impl}
    try:
        if session.check_examples(spec):
            return False

        def body(data):
            args, ps = session.draw_inputs(spec, data)
            if not session.requires_hold(spec, args, ps):
                reject()
            from .session import GenResponder

            _o, vs = session.run_case(spec, impl, args, ps, GenResponder(session.builder, data), rerun=False)
            if vs:
                raise engine.Found(vs[0])

        try:
            if engine.run(body, session.cases, session.seed, shrink=False) is not None:
                return False
        except engine.Unsatisfied:
            return False
        for law in session.c.law_names():
            lspec = session.c.law(law)
            if spec.name in lspec.calls and set(lspec.calls) <= {spec.name}:
                entry = session.verify_law(law)
                if entry["violations"]:
                    return False
        return True
    finally:
        session.impls = {}


def _trivial_impls(session: Session, spec):
    """(label, callable) pairs for programs with no logic of their own: always raise each declared
    variant; and, answering the examples from a lookup table, otherwise return each argument whose type
    matches the result, the zero value, each `==` example's constant, none, or raise each variant that
    has no `when`. They never evaluate the contract (not even its `raises ... when` conditions), so a
    contract whose examples and conditions pin the behavior down is not called weak."""
    conv = session.conv
    table = _example_table(session, spec)
    prefix = "memorizes the examples and otherwise " if table else ""

    def memorized(produce):
        def impl(*native):
            env = {}
            for p, x in zip(spec.params, native):
                if not p.is_port:
                    env[p.name] = conv.from_native(p.type, x, p.name)
            key = render(tuple(env[p.name] for p in spec.value_params))
            if key in table:
                kind, value = table[key]
                if kind == "raise":
                    raise _error(session, value)
                return conv.to_native(spec.ret, value)
            impl.reached += 1
            return produce(env, native)

        impl.reached = 0
        return impl

    out = []
    for variant in spec.declared:

        def always(*native, variant=variant):
            always.reached += 1
            raise _error(session, variant)

        always.reached = 0
        out.append((f"always raises {variant}", always))
    ret = spec.ret
    seen = set()
    zero = zero_value(ret)
    constants = [(f"{prefix}returns none", None), (f"{prefix}returns the zero value {render(zero)}", zero)]
    for ex in spec.examples:
        v = _example_constant(session, spec, ex)
        if v is not _NONE:
            constants.append((f"{prefix}returns the constant {render(v)} from an example", v))
    for label, value in constants:
        key = render(value)
        if key in seen:
            continue
        seen.add(key)

        def produce(env, native, value=value):
            return None if value is None else conv.to_native(ret, value)

        out.append((label, memorized(produce)))
    for p in spec.params:
        if p.is_port or not same_structure(p.type, ret):
            continue

        def produce(env, native, p=p):
            return conv.to_native(p.type, env[p.name])

        out.append((f"{prefix}returns its argument `{p.name}` unchanged", memorized(produce)))
    if table:
        for cl in spec.raises:
            if cl.fn is not None:
                continue

            def produce(env, native, variant=cl.variant):
                raise _error(session, variant)

            out.append((f"{prefix}raises {cl.variant}", memorized(produce)))
    return out


def _example_table(session: Session, spec) -> dict:
    """Rendered argument tuple -> ("return", value) | ("raise", variant) for this function's examples
    whose call passes no port constructors."""
    from .evaluator import NO_CALLS

    table = {}
    for ex in spec.examples:
        e = ex.ir["expr"]
        if ex.variant:
            call, expected = e, ("raise", ex.variant)
        elif e["e"] == "compare" and len(e["rest"]) == 1 and e["rest"][0][0] == "eq":
            call, other = e["first"], e["rest"][0][1]
            if not _is_call_to(call, spec.name):
                call, other = other, call
            if names_in(other) & set(session.c.fns):
                continue
            try:
                expected = ("return", session.c.compiler.compile(other, frozenset())({"@ctx": NO_CALLS}))
            except Exception:  # noqa: BLE001 - such an example is simply not memorized
                continue
        else:
            continue
        if not _is_call_to(call, spec.name) or any(a.get("name") for a in call["args"]):
            continue
        try:
            args = tuple(
                session.c.compiler.compile(a["value"], frozenset())({"@ctx": NO_CALLS}) for a in call["args"]
            )
        except Exception:  # noqa: BLE001
            continue
        if len(args) == len(spec.value_params):
            table.setdefault(render(args), expected)
    return table


def _is_call_to(e: dict, name: str) -> bool:
    return e["e"] == "call" and e["func"]["e"] == "name" and e["func"]["name"] == name


_NONE = object()


def _example_constant(session, spec, ex):
    """The constant side of an `f(...) == value` example."""
    e = ex.ir["expr"]
    if ex.variant or e["e"] != "compare" or len(e["rest"]) != 1 or e["rest"][0][0] != "eq":
        return _NONE
    left, right = e["first"], e["rest"][0][1]
    for call, other in ((left, right), (right, left)):
        if call["e"] == "call" and call["func"]["e"] == "name" and call["func"]["name"] == spec.name:
            if names_in(other) & set(session.c.fns):
                return _NONE
            try:
                return session.c.compiler.compile(other, frozenset())({"@ctx": NO_CALLS})
            except Exception:  # noqa: BLE001 - such an example yields no constant
                return _NONE
    return _NONE


def _error(session, variant: str) -> _Raised:
    fields = {}
    for fname, ftype in session.c.variant_fields(variant):
        fields[session.conv.field_name(fname)] = session.conv.to_native(ftype, zero_value(ftype))
    return _Raised(variant, fields)
