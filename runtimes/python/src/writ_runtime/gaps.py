"""`gaps`: behavior the contract leaves open, found by mutating the bound module (runtime protocol
section 3.3).

For each contract function bound in the module:

1. Mutants are grouped into sites (`mutate.py`): a single-token edit, or a convention site whose
   alternatives a careful engineer would ask about (rounding mode, inclusive range ends, order,
   normalization, sequencing). Sites on lines the function never executes are skipped.
2. An alternative is killed when it fails an example, a small fuzz budget, or a law that uses the
   function.
3. Each question settles one decision. It focuses on one pair of behaviors that nothing has told apart
   yet (the current implementation against the most plausible surviving alternative first, for
   rounding: half up, half away from zero, half to even, then the directed modes) and Hypothesis looks
   for an input where the two differ while both satisfy the full contract. Shrinking puts that input on
   the pair's decision boundary (an exact `x.5` between truncating and rounding half up, `x == end` for
   a range). Convention sites run a probe, a copy of the code that behaves identically and counts how
   much an input exercises the convention (fractional or exact-half quotients, operands equal to a range
   end), which steers the search and breaks ties toward boundaries. The input is then made readable:
   natural integers and strings, kept only when the two behaviors still differ.
4. Every surviving alternative runs on that input; the question has one option per recordable outcome
   (A is the current implementation's), so one answer can rule out several alternatives. Convention
   sites are visited first, then single-token sites by line (one question per line); a convention site
   may get a follow-up for a pair the first question left together. At most `--max-per-fn` questions
   per function.
5. Differences that show only in port calls cannot be written as an example (examples state results and
   raised variants), so they are not asked; they are listed under `unrecordable`.
"""

from __future__ import annotations

import ast
from itertools import combinations

from hypothesis import reject, target

from . import conventions, engine, relabel
from .mutate import Context, enumerate_mutants, load_mutant, probe_for
from .ports import ReplayResponder, ZeroResponder
from .render import render
from .session import CallContext, Case, GenResponder, Session
from .types import TList, TPrim, strip

KILL_CASES = 40
WITNESS_CASES = 100
UNSEEN_CASES = 25  # witness budget for sites whose kill phase never saw a recordable difference
COVERAGE_CASES = 60
FOCUS_TRIES = 3  # focus pairs tried per question before giving up on a site
SECOND_QUESTIONS = 1  # follow-up questions a convention site may get
CURRENT = "current implementation"
_LETTERS = "ABCDEFGH"
_COUNT = {2: "two", 3: "three", 4: "four", 5: "five", 6: "six"}
_FOCUS_ORDER = [conventions.MODE_LABELS[m] for m in ("half_up", "half_away", "half_even", "trunc", "floor", "ceil")]

_ABOUT = {
    "rounding": "it does not say how `{subject}` rounds",
    "range": "it does not say whether `{subject}` includes its ends",
    "order": "it does not say what order `{subject}` is in",
    "normalize": "it does not say whether `{subject}` is normalized first",
    "sequence": "it does not say in which order the steps run",
}


class Site:
    __slots__ = ("key", "line", "family", "site_label", "subject", "alternatives")

    def __init__(self, key, line, family, site_label, subject):
        self.key = key
        self.line = line
        self.family = family
        self.site_label = site_label
        self.subject = subject
        self.alternatives = []


class Witness:
    """The input a question asks about, with what each surviving behavior does on it."""

    __slots__ = ("spec", "args", "port_states", "recorded", "outcomes")

    def __init__(self, spec, args, port_states, recorded, outcomes):
        self.spec = spec
        self.args = args
        self.port_states = port_states
        self.recorded = recorded
        self.outcomes = outcomes  # [(label, outcome, valid)]


class Search:
    """What one site's questions need: the behaviors, their probe, and what is already told apart."""

    def __init__(self, session, spec, original, site, survivors, killed, probe, constants):
        self.s = session
        self.spec = spec
        self.site = site
        self.impls = {CURRENT: original, **dict(survivors)}
        self.labels = [CURRENT] + [label for label, _impl in survivors]
        self.killed = killed
        self.probe = probe
        self.constants = constants
        self.separated: set[frozenset] = set()
        self.hopeless: set[frozenset] = set()
        self.calls_only = None
        self.budget = WITNESS_CASES

    def focus_pairs(self) -> list[tuple[str, str]]:
        alts = self.labels[1:]
        if self.site.family == "rounding":
            alts = sorted(alts, key=lambda a: _FOCUS_ORDER.index(a) if a in _FOCUS_ORDER else len(_FOCUS_ORDER))
        pairs = [(CURRENT, a) for a in alts] + list(combinations(alts, 2))
        return [p for p in pairs if frozenset(p) not in self.separated and frozenset(p) not in self.hopeless]


def run_gaps(prep, seed: int, cases: int, timeout_ms: int, only, max_per_fn: int, internal: dict | None):
    c = prep.contract
    session = Session(
        c, module=prep.module, impl_display=prep.display, impl_path=prep.path, seed=seed, cases=cases, timeout_ms=timeout_ms
    )
    unrecordable: list[dict] = []
    try:
        with open(prep.path, encoding="utf-8") as f:
            source = f.read()
    except OSError as e:
        session.errors.append({"code": "E_IMPORT", "message": f"cannot read {prep.display}: {e}", "detail": ""})
        return [], session.errors, unrecordable
    sites = _sites(enumerate_mutants(source, _context(c)))
    constants = _int_constants(source)
    loaded: dict[int, object] = {}

    def impls_of(m) -> dict | None:
        if m.index not in loaded:
            mod = load_mutant(source, m, prep.module, prep.path)
            loaded[m.index] = _impls_of(session, mod) if mod is not None else None
        return loaded[m.index]

    gaps = []
    names = [n for n in c.local_fns() if not only or n in only]
    for name in names:
        spec = c.fn(name)
        original = session.impl_for(name)
        if original is None:
            continue
        covered = _covered_lines(session, spec, original, prep.path)
        ordered = [s for s in sites if s.family and s.line in covered]
        ordered += [s for s in sites if not s.family and s.line in covered]
        asked = 0
        token_lines: set[int] = set()
        followups: list[Search] = []
        for site in ordered:
            if asked >= max_per_fn:
                break
            if not site.family and site.line in token_lines:
                continue
            survivors, killed = [], []
            differs, calls_only = False, None
            for m in site.alternatives:
                impls = impls_of(m)
                if impls is None or name not in impls:
                    continue
                k = _killed(session, spec, impls, original)
                if k.killed:
                    killed.append((m.label, impls[name]))
                else:
                    survivors.append((m.label, impls[name]))
                    differs = differs or k.differs
                    calls_only = calls_only or k.calls_only
            if not survivors:
                continue
            probe = None
            pm = probe_for(site.alternatives[0]) if site.family else None
            if pm is not None:
                probe = (impls_of(pm) or {}).get(name)
            search = Search(session, spec, original, site, survivors, killed, probe, constants)
            # A search where the kill phase saw no recordable difference is short: such alternatives are
            # usually equivalent, or differ only in port calls.
            search.budget = WITNESS_CASES if differs else UNSEEN_CASES
            search.calls_only = calls_only
            q = _ask(search, f"{name}-{asked + 1}", internal)
            if q is None:
                if search.calls_only is not None:
                    unrecordable.append(_unrecordable(session, spec, site, search.calls_only))
                continue
            gaps.append(q)
            asked += 1
            if not site.family:
                token_lines.add(site.line)
            elif search.focus_pairs():
                followups.append(search)
        for search in followups:
            for _ in range(SECOND_QUESTIONS):
                if asked >= max_per_fn:
                    break
                q = _ask(search, f"{name}-{asked + 1}", internal)
                if q is None:
                    break
                gaps.append(q)
                asked += 1
    return gaps, session.errors, unrecordable


def _context(c) -> Context:
    """Which implementation functions return lists and take strings, from the contract."""
    list_returning, str_params = set(), {}
    for name in c.local_fns():
        spec = c.fn(name)
        impl_name = c.impl_name(name)
        if isinstance(strip(spec.ret), TList):
            list_returning.add(impl_name)
        params = [p.name for p in spec.value_params if isinstance(strip(p.type), TPrim) and strip(p.type).name == "str"]
        if params:
            str_params[impl_name] = params
    return Context(list_returning, str_params)


def _int_constants(source: str) -> list[int]:
    out = []
    for node in ast.walk(ast.parse(source)):
        if isinstance(node, ast.Constant) and type(node.value) is int and node.value not in out:
            out.append(node.value)
    return out


def _sites(mutants) -> list[Site]:
    sites: dict[str, Site] = {}
    for m in mutants:
        s = sites.get(m.site)
        if s is None:
            s = sites[m.site] = Site(m.site, m.line, m.family, m.site_label, m.subject)
        s.alternatives.append(m)
    return sorted(sites.values(), key=lambda s: (s.line, s.key))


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


class Kill:
    """What the kill phase learned about one alternative."""

    __slots__ = ("killed", "differs", "calls_only")

    def __init__(self):
        self.killed = False
        self.differs = False  # a recordable difference from the current implementation was seen
        self.calls_only = None  # (args, port states, alternative) where only port calls differed


def _killed(session: Session, spec, impls: dict, original) -> Kill:
    """Kill an alternative with examples, a small fuzz budget (running the current implementation on the
    same inputs to see whether the two ever differ), and laws that use the function."""
    k = Kill()
    errors_before = list(session.errors)
    session.impls = impls
    try:
        if session.check_examples(spec):
            k.killed = True
            return k
        impl = impls[spec.name]

        def body(data):
            args, ps = session.draw_inputs(spec, data)
            if not session.requires_hold(spec, args, ps):
                reject()
            o0, vs0 = session.run_case(spec, original, args, ps, GenResponder(session.builder, data), rerun=False)
            o, vs = session.run_case(
                spec, impl, args, ps, ReplayResponder(_recorded(o0), GenResponder(session.builder, data)), rerun=False
            )
            if vs:
                raise engine.Found(True)
            if not vs0:
                if _head(o) != _head(o0):
                    k.differs = True
                elif o.port_calls() != o0.port_calls() and k.calls_only is None:
                    k.calls_only = (args, ps, impl)

        try:
            if engine.run(body, min(session.cases, KILL_CASES), session.seed, shrink=False):
                k.killed = True
                return k
        except engine.Unsatisfied:
            return k
        saved = session.cases
        session.cases = min(saved, KILL_CASES)
        try:
            for law in session.c.law_names():
                lspec = session.c.law(law)
                if spec.name in lspec.calls and session.verify_law(law)["violations"]:
                    k.killed = True
                    return k
        finally:
            session.cases = saved
        return k
    finally:
        session.errors[:] = errors_before
        session.impls = {}


# ---- one question ----------------------------------------------------------------------------


def _head(o):
    """What an example can record about an outcome: the result or the raised variant."""
    if o.kind == "return" and o.shape_error is None:
        return ("return", render(o.value))
    if o.kind == "raise" and o.variant is not None and not o.shape_error:
        return ("raise", o.variant.variant)
    return (o.kind, o.exc_type or o.misuse or o.shape_error or "")


def _run(search: Search, label: str, args, ps, responder, probe: bool = False):
    """(outcome, valid) of one behavior on one input."""
    s = search.s
    impl = search.probe if probe and search.probe is not None else search.impls[label]
    o, vs = s.run_case(search.spec, impl, args, ps, responder, rerun=False)
    return o, not vs


def _recorded(o) -> dict:
    rec = {}
    for port in o.ports.values():
        rec.update(port.recorded_returns())
    return rec


def _pair(search: Search, pair, args, ps, responder):
    """Run the current implementation (as its probe) and both behaviors of `pair` on one input.
    Returns (differ, probe score, calls-only difference, recorded returns) or None when the current
    implementation itself violates the contract there."""
    conventions.probe_reset()
    o0, ok0 = _run(search, CURRENT, args, ps, responder, probe=True)
    exercised = conventions.probe_score() if search.probe is not None else 0
    if not ok0:
        return None
    rec = _recorded(o0)
    outs = {CURRENT: (o0, ok0)}
    for label in pair:
        if label not in outs:
            outs[label] = _run(search, label, args, ps, ReplayResponder(rec, ZeroResponder()))
    (oa, oka), (ob, okb) = outs[pair[0]], outs[pair[1]]
    if not (oka and okb):
        return False, exercised, False, rec
    differ = _head(oa) != _head(ob)
    calls_only = not differ and oa.port_calls() != ob.port_calls()
    return differ, exercised, calls_only, rec


def _ask(search: Search, gap_id: str, internal):
    s, spec = search.s, search.spec
    budget = min(s.cases, search.budget)
    for pair in search.focus_pairs()[:FOCUS_TRIES]:
        def explore(data):
            args, ps = s.draw_inputs(spec, data, favor_ok=True)
            if not s.requires_hold(spec, args, ps):
                reject()
            r = _pair(search, pair, args, ps, GenResponder(s.builder, data))
            if r is None:
                return
            differ, exercised, calls_only, rec = r
            target(float(exercised + (1000 if differ else 0)), label="focus")
            if differ:
                raise engine.Found((args, ps, rec))
            if calls_only and search.calls_only is None:
                search.calls_only = (args, ps, search.impls[pair[1]])

        try:
            hit = engine.run(explore, budget, s.seed, shrink=True, targeting=True)
        except engine.Unsatisfied:
            hit = None
        if hit is None:
            search.hopeless.add(frozenset(pair))
            continue
        args, ps, rec = hit
        args, ps, rec = _readable(search, pair, args, ps, rec)
        q = _question(search, args, ps, rec, gap_id, internal)
        if q is not None:
            return q
        search.hopeless.add(frozenset(pair))
    return None


def _readable(search: Search, pair, args, ps, rec):
    """Readable witness: fewer collection elements, natural integers (ties going to inputs that exercise
    the convention most, such as an exact x.5), then natural strings; each change is kept only while the
    pair still differs."""
    s, spec = search.s, search.spec

    def score(a2, p2=None, r2=None):
        p2 = ps if p2 is None else p2
        r2 = rec if r2 is None else r2
        if not _conforms(s, spec, a2) or not s.requires_hold(spec, a2, p2):
            return None
        r = _pair(search, pair, a2, p2, ReplayResponder(r2, ZeroResponder()))
        if r is None or not r[0]:
            return None
        return r[1]

    if score(args) is None:
        return args, ps, rec
    args = relabel.simplify(args, lambda a2: score(a2) is not None)
    args = relabel.naturalize_ints(args, score, search.constants)
    strings = relabel.collect(args, ps, rec)
    if not strings:
        return args, ps, rec

    def accept(mapping):
        a2 = relabel.substitute(args, mapping)
        p2 = relabel.substitute(ps, mapping)
        r2 = {k: relabel.substitute(v, mapping) for k, v in rec.items()}
        return score(a2, p2, r2) is not None

    mapping = relabel.relabel(strings, accept)
    if not mapping:
        return args, ps, rec
    return (
        relabel.substitute(args, mapping),
        relabel.substitute(ps, mapping),
        {k: relabel.substitute(v, mapping) for k, v in rec.items()},
    )


def _conforms(session, spec, args) -> bool:
    try:
        return all(session.conv.conforms(p.type, args[p.name]) for p in spec.value_params)
    except Exception:  # noqa: BLE001
        return False


def _question(search: Search, args, ps, rec, gap_id, internal):
    s, spec, site = search.s, search.spec, search.site
    o0, ok0 = _run(search, CURRENT, args, ps, ReplayResponder(rec, ZeroResponder()))
    if not ok0:
        return None
    outcomes = [(CURRENT, o0, True)]
    for label in search.labels[1:]:
        o, ok = _run(search, label, args, ps, ReplayResponder(rec, ZeroResponder()))
        outcomes.append((label, o, ok))
    groups: dict = {}
    for label, o, ok in outcomes:
        if ok:
            groups.setdefault(_head(o), []).append((label, o))
    if len(groups) < 2:
        return None
    call = s.render_call(Case(spec, args, ps, o0))
    options, examples, label_groups = [], {}, []
    for idx, (head, members) in enumerate(groups.items()):
        letter = _LETTERS[idx]
        labels = [label for label, _o in members]
        label_groups.append(labels)
        o = members[0][1]
        options.append({"label": letter, "source": _source(s, site, labels), "outcome": o.describe()})
        if head[0] == "return":
            examples[letter] = f"{call} == {render(o.value)}"
        else:
            examples[letter] = f"{call} raises {o.variant.variant}"
    n = len(groups)
    what = "results" if {head[0] for head in groups} == {"return"} else "outcomes"
    about = ""
    if site.family in _ABOUT:
        about = " (" + _ABOUT[site.family].format(subject=site.subject) + ")"
    question = f"Your contract allows {_COUNT.get(n, str(n))} different {what} for this input{about}. Which is right?"
    for i in range(len(label_groups)):
        for j in range(i + 1, len(label_groups)):
            for a in label_groups[i]:
                for b in label_groups[j]:
                    search.separated.add(frozenset((a, b)))
    gap = {"id": gap_id, "fn": spec.name, "call": call, "question": question, "options": options, "examples": examples}
    if internal is not None:
        internal.setdefault("witnesses", []).append(
            {"gap": gap, "witness": Witness(spec, args, ps, rec, outcomes), "impls": dict(search.impls)}
        )
    return gap


def _source(session, site, labels: list[str]) -> str:
    where = f"{session.impl_display}:{site.line}"
    if labels[0] == CURRENT:
        others = labels[1:]
        text = CURRENT
        if site.family and site.site_label:
            text += f" ({site.site_label}"
            text += f"; same here: {', '.join(others)})" if others else ")"
        elif others:
            text += f" (same here: {', '.join(others)})"
        return text
    if site.family == "rounding":
        return f"mutant: {where} `{site.subject}` with " + " or ".join(labels)
    return f"mutant: {where} " + " or ".join(labels)


def _unrecordable(session, spec, site, found) -> dict:
    """A difference only in port calls, on a readable input."""
    args, ps, alternative = found
    original = session.impl_for(spec.name)

    def calls_only(a2, p2=None) -> bool:
        p2 = ps if p2 is None else p2
        if not _conforms(session, spec, a2) or not session.requires_hold(spec, a2, p2):
            return False
        o0, vs0 = session.run_case(spec, original, a2, p2, ReplayResponder({}, ZeroResponder()), rerun=False)
        o1, vs1 = session.run_case(spec, alternative, a2, p2, ReplayResponder(_recorded(o0), ZeroResponder()), rerun=False)
        return not vs0 and not vs1 and _head(o0) == _head(o1) and o0.port_calls() != o1.port_calls()

    if calls_only(args):
        args = relabel.simplify(args, calls_only)
        args = relabel.naturalize_ints(args, lambda a2: 0 if calls_only(a2) else None)
        strings = relabel.collect(args, ps)
        if strings:
            mapping = relabel.relabel(
                strings, lambda m: calls_only(relabel.substitute(args, m), relabel.substitute(ps, m))
            )
            args, ps = relabel.substitute(args, mapping), relabel.substitute(ps, mapping)
    o0, _vs = session.run_case(spec, original, args, ps, ReplayResponder({}, ZeroResponder()), rerun=False)
    return {
        "fn": spec.name,
        "call": session.render_call(Case(spec, args, ps, o0)),
        "site": f"{session.impl_display}:{site.line} " + " or ".join(m.label for m in site.alternatives),
        "reason": "the behaviors differ only in port calls, which an example cannot state",
    }
