"""`gaps`: behavior the contract leaves open, found by mutating the bound module (runtime protocol
section 3.3).

For each contract function bound in the module:

1. Mutants on lines the function never executes (measured on generated cases) are skipped.
2. A mutant is killed when it fails an example, a small fuzz budget, or a law that uses the function.
3. For each survivor, Hypothesis searches for a witness: an input on which the original and the mutant
   behave differently (result, raised variant, or port calls) while both satisfy the full contract.
   The witness is minimized. Survivors without a witness are treated as equivalent and dropped.
4. Gaps are clustered by mutated line (the first witness per line) and capped per function.
"""

from __future__ import annotations

from hypothesis import reject

from . import engine
from .mutate import enumerate_mutants, load_mutant
from .ports import ReplayResponder
from .render import render
from .session import CallContext, Case, GenResponder, Session

KILL_CASES = 40
WITNESS_CASES = 150
COVERAGE_CASES = 60


class Witness:
    __slots__ = ("spec", "args", "port_states", "original", "mutant")

    def __init__(self, spec, args, port_states, original, mutant):
        self.spec = spec
        self.args = args
        self.port_states = port_states
        self.original = original
        self.mutant = mutant


def run_gaps(prep, seed: int, cases: int, timeout_ms: int, only, max_per_fn: int, internal: dict | None):
    c = prep.contract
    session = Session(
        c, module=prep.module, impl_display=prep.display, impl_path=prep.path, seed=seed, cases=cases, timeout_ms=timeout_ms
    )
    try:
        with open(prep.path, encoding="utf-8") as f:
            source = f.read()
    except OSError as e:
        session.errors.append({"code": "E_IMPORT", "message": f"cannot read {prep.display}: {e}", "detail": ""})
        return [], session.errors
    mutants = enumerate_mutants(source)
    loaded: dict[int, object] = {}
    gaps = []
    names = [n for n in c.local_fns() if not only or n in only]
    for name in names:
        spec = c.fn(name)
        original = session.impl_for(name)
        if original is None:
            continue
        covered = _covered_lines(session, spec, original, prep.path)
        by_line: dict[int, list] = {}
        for m in mutants:
            if m.line in covered:
                by_line.setdefault(m.line, []).append(m)
        found = 0
        for line in sorted(by_line):
            if found >= max_per_fn:
                break
            for m in by_line[line]:
                if m.index not in loaded:
                    loaded[m.index] = load_mutant(source, m, prep.module, prep.path)
                mod = loaded[m.index]
                if mod is None:
                    continue
                impls = _impls_of(session, mod)
                mutant_fn = impls.get(name)
                if mutant_fn is None:
                    continue
                errors_before = list(session.errors)
                try:
                    if _killed(session, spec, impls):
                        continue
                    w = _witness(session, spec, original, mutant_fn)
                finally:
                    session.errors[:] = errors_before
                    session.impls = {}
                if w is None:
                    continue
                found += 1
                gaps.append(_gap_json(session, spec, w, m, f"{name}-{found}"))
                if internal is not None:
                    internal.setdefault("witnesses", []).append({"gap": gaps[-1], "witness": w, "mutant_impl": mutant_fn})
                break
    return gaps, session.errors


def _impls_of(session: Session, mod) -> dict:
    out = {}
    for name in session.c.fns:
        f = getattr(mod, session.c.impl_name(name), None)
        if callable(f):
            out[name] = f
    return out


def _covered_lines(session: Session, spec, impl, path: str) -> set[int]:
    lines: set[int] = set()
    code_file = path

    def tracer(frame, event, arg):
        if frame.f_code.co_filename != code_file:
            return None
        lines.add(frame.f_lineno)

        def local(frame, event, arg):
            if event == "line":
                lines.add(frame.f_lineno)
            return local

        return local

    def body(data):
        args, ps = session.draw_inputs(spec, data)
        if not session.requires_hold(spec, args, ps):
            reject()
        session.runner.run(spec, impl, args, ps, GenResponder(session.builder, data), tracer)

    try:
        engine.run(body, min(session.cases, COVERAGE_CASES), session.seed, shrink=False)
    except engine.Unsatisfied:
        pass
    session.runner.default_tracer = tracer
    try:
        for cl in spec.examples:
            try:
                cl.eval({"@ctx": CallContext(session, "example")})
            except Exception:  # noqa: BLE001 - examples only feed coverage here
                pass
    finally:
        session.runner.default_tracer = None
    return lines


def _killed(session: Session, spec, impls: dict) -> bool:
    session.impls = impls
    if session.check_examples(spec):
        return True
    impl = impls[spec.name]

    def body(data):
        args, ps = session.draw_inputs(spec, data)
        if not session.requires_hold(spec, args, ps):
            reject()
        _o, vs = session.run_case(spec, impl, args, ps, GenResponder(session.builder, data))
        if vs:
            raise engine.Found(True)

    try:
        if engine.run(body, min(session.cases, KILL_CASES), session.seed, shrink=False):
            return True
    except engine.Unsatisfied:
        return False
    saved = session.cases
    session.cases = min(saved, KILL_CASES)
    try:
        for law in session.c.law_names():
            lspec = session.c.law(law)
            if spec.name in lspec.calls and session.verify_law(law)["violations"]:
                return True
    finally:
        session.cases = saved
    return False


def _witness(session: Session, spec, original, mutant) -> Witness | None:
    def body(data):
        args, ps = session.draw_inputs(spec, data)
        if not session.requires_hold(spec, args, ps):
            reject()
        session.impls = {}
        o1, vs1 = session.run_case(spec, original, args, ps, GenResponder(session.builder, data), rerun=False)
        if vs1:
            return
        recorded = {}
        for port in o1.ports.values():
            recorded.update(port.recorded_returns())
        o2, vs2 = session.run_case(
            spec, mutant, args, ps, ReplayResponder(recorded, GenResponder(session.builder, data)), rerun=False
        )
        if vs2:
            return
        if o1.signature() != o2.signature():
            raise engine.Found(Witness(spec, args, ps, o1, o2))

    try:
        return engine.run(body, min(session.cases, WITNESS_CASES), session.seed, shrink=True)
    except engine.Unsatisfied:
        return None


def _gap_json(session: Session, spec, w: Witness, m, gap_id: str) -> dict:
    o1, o2 = w.original, w.mutant
    call = session.render_call(Case(spec, w.args, w.port_states, o1))
    head1, calls1 = o1.signature()
    head2, calls2 = o2.signature()
    calls_differ = calls1 != calls2
    if head1 == head2:
        question = "Your contract allows two different sets of port calls for this input. Which is right?"
    elif o1.kind == o2.kind == "return":
        question = "Your contract allows two different results for this input. Which is right?"
    else:
        question = "Your contract allows two different outcomes for this input. Which is right?"

    def outcome(o):
        text = o.describe()
        if calls_differ:
            pc = o.port_calls()
            text += ("; calls " + ", ".join(pc)) if pc else "; makes no port calls"
        return text

    def example(o):
        if head1 == head2:
            return None
        if o.kind == "return":
            return f"{call} == {render(o.value)}"
        if o.kind == "raise" and o.variant is not None:
            return f"{call} raises {o.variant.variant}"
        return None

    return {
        "id": gap_id,
        "fn": spec.name,
        "call": call,
        "question": question,
        "options": [
            {"label": "A", "source": "current implementation", "outcome": outcome(o1)},
            {"label": "B", "source": f"mutant: {session.impl_display}:{m.line} {m.desc}", "outcome": outcome(o2)},
        ],
        "examples": {"A": example(o1), "B": example(o2)},
    }
