"""Verifying one contract against one implementation: cases, checks, examples, laws, shrinking."""

from __future__ import annotations

from hypothesis import reject
from hypothesis import strategies as st

from . import engine, relabel
from .convert import Converter
from .errors import EvalError, ImplSignal, RuntimeProblem
from .evaluator import CMP_SYMBOLS, EvalContext, NO_CALLS, names_in, unparse
from .ports import ReplayResponder, Responder, ScriptResponder, ZeroResponder, initial_state
from .render import render
from .runner import Outcome, Runner, Unconvertible
from .strategies import LARGE_ONE_IN, StrategyBuilder, collect_hints
from .subjects import SubjectError, SubjectFn
from .types import TRefined, zero_value
from .values import PortSetup

CODE_ORDER = [
    "V_REQUIRES_UNSATISFIABLE",
    "V_CRASH",
    "V_UNDECLARED_RAISE",
    "V_SHAPE",
    "V_RAISE_EXPECTED",
    "V_RAISE_UNEXPECTED",
    "V_ENSURES",
    "V_ON_RAISE",
    "V_EXAMPLE",
    "V_LAW",
    "V_INPUT_MUTATED",
    "V_NOT_TRANSACTIONAL",
    "V_EFFECT_UNDECLARED",
    "V_AMBIENT",
    "V_NONDETERMINISTIC",
    "V_TIMEOUT",
]
NO_SHRINK = {"V_TIMEOUT", "V_NONDETERMINISTIC", "V_REQUIRES_UNSATISFIABLE"}
# Generated cases replayed (at most this many, evenly spread), in reverse order, in a fresh subject process
# after the run.
REPLAY_CASES = 1000
RESTRICTIVE = 0.05
HAPPY_TRIES = 30

FAILED = object()


class Case:
    """One generated (or example) call and what happened."""

    __slots__ = ("spec", "args", "port_states", "outcome", "text")

    def __init__(self, spec, args, port_states, outcome, text=None):
        self.spec = spec
        self.args = args
        self.port_states = port_states
        self.outcome = outcome
        self.text = text


class Violation:
    __slots__ = ("code", "clause", "message", "detail", "case", "trace")

    def __init__(self, code, clause, message, detail, case):
        self.code = code
        self.clause = clause
        self.message = message
        self.detail = detail
        self.case = case
        self.trace = []


class GenResponder(Responder):
    """Source returns drawn from Hypothesis per call (refinements may use `prev`)."""

    def __init__(self, builder: StrategyBuilder, data):
        self.builder = builder
        self.data = data

    def respond(self, port, method, ret_type, prev):
        if _dynamic(ret_type):
            s = self.builder.strategy(ret_type, {"prev": prev})
        else:
            s = self.builder.strategy(ret_type)
        return self.data.draw(s)


def _dynamic(t) -> bool:
    from .types import TRefined

    while True:
        if isinstance(t, TRefined):
            if t.dynamic:
                return True
            t = t.base
        else:
            return False


class CallContext(EvalContext):
    """Calls to contract functions inside contract expressions run the implementation.

    mode `zero`: port fakes return zero values (calls inside `ensures`).
    mode `example`: port fakes take scripts and state from port constructors (examples).
    mode `law`: source returns and unset model state are generated (laws).
    """

    def __init__(self, session: "Session", mode: str, data=None):
        self.s = session
        self.mode = mode
        self.data = data
        self.outcomes: list[Outcome] = []
        self.cases: list[Case] = []

    def call_fn(self, name, args, kwargs):
        s = self.s
        spec = s.c.fn(name)
        impl = s.impl_for(name)
        if impl is None:
            raise RuntimeProblem("E_MISSING_FN", f"{s.impl_label(name)} is not defined")
        values = {}
        setups = {}
        vparams = spec.value_params
        if len(args) > len(vparams):
            raise EvalError(0, f"{name}() takes {len(vparams)} positional arguments, got {len(args)}")
        for p, v in zip(vparams, args):
            values[p.name] = v
        by_name = {p.name: p for p in spec.params}
        for k, v in kwargs.items():
            p = by_name.get(k)
            if p is None:
                raise EvalError(0, f"{name}() has no parameter {k}")
            if p.is_port:
                if not isinstance(v, PortSetup):
                    raise EvalError(0, f"port argument {k} must be a port constructor")
                setups[k] = v
            else:
                values[k] = v
        missing = [p.name for p in vparams if p.name not in values]
        if missing:
            raise EvalError(0, f"{name}() is missing argument(s) {', '.join(missing)}")
        port_states = {}
        scripts = {}
        for p in spec.port_params:
            decl = s.c.ports[p.port]
            state_names = {x["name"]["name"] for x in decl.get("state", [])}
            setup = setups.get(p.name)
            overrides = {k: v for k, v in (setup.values.items() if setup else []) if k in state_names}
            generated = None
            if self.mode == "law" and self.data is not None:
                generated = {}
                for sv in decl.get("state", []):
                    sname = sv["name"]["name"]
                    if sv.get("init") is None and sname not in overrides:
                        generated[sname] = self.data.draw(s.builder.strategy(s.c.type_of(sv["ty"])))
            port_states[p.name] = initial_state(s.c, p.port, overrides, generated)
            if setup:
                for k, v in setup.values.items():
                    if k not in state_names:
                        scripts[(p.name, k)] = list(v) if isinstance(v, (list, tuple)) else [v]
        if self.mode == "law" and self.data is not None:
            responder = GenResponder(s.builder, self.data)
        elif scripts:
            responder = ScriptResponder(scripts)
        else:
            responder = ZeroResponder()
        o = s.runner.run(spec, impl, values, port_states, responder)
        self.outcomes.append(o)
        self.cases.append(Case(spec, values, port_states, o))
        if o.kind == "return" and o.shape_error is None:
            return o.value
        raise ImplSignal(o)


class Session:
    def __init__(self, contract, pool=None, impl_display: str | None = None, impl_path: str | None = None,
                 seed: int = 0, cases: int = 200, timeout_ms: int = 1000, impls: dict | None = None):
        self.c = contract
        self.conv = Converter(contract)
        self.runner = Runner(contract, self.conv, timeout_ms / 1000.0)
        self.seed = seed
        self.cases = cases
        self.timeout_ms = timeout_ms
        self.pool = pool
        self.impls = impls or {}
        self.impl_display = impl_display
        self.impl_path = impl_path
        self.errors: list[dict] = []
        self._error_keys: set = set()
        self.alias_hints: dict[str, list] = {}
        self.param_hints: dict[tuple[str, str], list] = {}
        self._collect_hints()
        self.builder = StrategyBuilder(contract, self.conv, self.alias_hints, _contract_strings(contract))
        self._param_strats: dict = {}
        self._whens: dict = {}
        self._targets: dict = {}
        self._pool_cache: dict = {}
        self._example_keys: dict = {}

    # ---- implementation lookup ---------------------------------------------------------------

    def impl_for(self, name: str):
        if name in self.impls:
            return self.impls[name]
        if self.pool is None:
            return None
        return self.pool.function(0, self.c.impl_name(name))

    def impl_label(self, name: str) -> str:
        return f"{self.impl_display}:{self.c.impl_name(name)}" if self.impl_display else self.c.impl_name(name)

    # ---- errors ------------------------------------------------------------------------------

    def record_eval_error(self, e: EvalError):
        file = e.file or self.c.file_of_module(self.c.module)
        key = ("E_EVAL", file, e.line, e.message)
        if key in self._error_keys:
            return
        self._error_keys.add(key)
        where = f"{file}:{e.line}" if file else f"contract line {e.line}"
        self.errors.append(
            {
                "code": "E_EVAL",
                "message": f"{where} failed to evaluate: {e.message}",
                "detail": e.text or "",
                "file": file,
                "line": e.line,
            }
        )

    def record_problem(self, p: RuntimeProblem):
        key = (p.code, p.message)
        if key in self._error_keys:
            return
        self._error_keys.add(key)
        self.errors.append({"code": p.code, "message": p.message, "detail": p.detail})

    # ---- hints -------------------------------------------------------------------------------

    def _collect_hints(self):
        c = self.c
        for fname in c.fns:
            try:
                spec = c.fn(fname)
            except EvalError:
                continue
            for ex in spec.decl.get("examples", []):
                for call in _calls_in(ex["expr"]):
                    callee = call["func"]["name"]
                    if callee not in c.fns:
                        continue
                    target = c.fn(callee)
                    pos = [a for a in call["args"] if a.get("name") is None]
                    kws = {a["name"]["name"]: a for a in call["args"] if a.get("name") is not None}
                    pairs = list(zip(target.value_params, pos))
                    by_name = {p.name: p for p in target.params}
                    for k, a in kws.items():
                        if k in by_name:
                            pairs.append((by_name[k], a))
                    for p, a in pairs:
                        try:
                            v = c.compiler.compile(a["value"], frozenset())({"@ctx": NO_CALLS})
                        except Exception:  # noqa: BLE001 - hints are best effort
                            continue
                        if p.is_port:
                            if isinstance(v, PortSetup):
                                for sv in c.ports[p.port].get("state", []):
                                    sname = sv["name"]["name"]
                                    if sname in v.values:
                                        collect_hints(c.type_of(sv["ty"]), v.values[sname], self.alias_hints)
                            continue
                        lst = self.param_hints.setdefault((callee, p.name), [])
                        if v not in lst:
                            lst.append(v)
                        collect_hints(p.type, v, self.alias_hints)

    # ---- generation --------------------------------------------------------------------------

    def _requires_type(self, spec, p):
        """`p`'s type narrowed by the `requires` clauses that are simple bounds on `p` alone
        (`len(txs) <= 8`, `0 < x < 100`), so generation does not waste cases outside them; the clauses
        are still checked as `requires`."""
        others = {q.name for q in spec.params if q.name != p.name} | set(self.c.fns) | {"result", "error"}
        t = p.type
        for cl in spec.requires:
            names = names_in(cl.ir)
            if p.name not in names or names & others:
                continue
            pred_ir = _rename(cl.ir, p.name, "it")
            bounds = self.builder._bounds([pred_ir], {})
            if bounds.residual:
                continue
            pred = self.c.compiler.compile(pred_ir, frozenset({"it"}))
            t = TRefined(t, pred_ir, pred, False, cl.text)
        return t

    def param_strategy(self, spec, p):
        key = (spec.name, p.name)
        s = self._param_strats.get(key)
        if s is None:
            t = self._requires_type(spec, p)
            s = self.builder.strategy(t)
            hints = []
            for h in self.param_hints.get(key, []):
                try:
                    if self.conv.conforms(t, h):
                        hints.append(h)
                except EvalError:
                    pass
            if hints:
                s = _with_hints(s, hints)
            self._param_strats[key] = s
        return s

    def pre_call_whens(self, spec) -> list:
        """`raises ... when` conditions that depend only on the arguments (no port views, no calls)."""
        out = self._whens.get(spec.name)
        if out is None:
            blocked = {p.name for p in spec.port_params} | set(self.c.fns) | {"result", "error"}
            out = [cl for cl in spec.raises if cl.fn is not None and not (names_in(cl.ir) & blocked)]
            self._whens[spec.name] = out
        return out

    def draw_inputs(self, spec, data, favor_ok: bool = False):
        """Draw arguments and initial port state.

        For functions with argument-only `raises ... when` conditions, generation is stratified over the
        regions those conditions carve out: a case either draws freely, or targets "no condition holds"
        (so `ensures` is exercised), or targets one specific condition, retrying a bounded number of
        times. Among candidates in the target region, inputs with non-empty collection arguments win:
        an empty batch satisfies most regions trivially and exercises nothing."""
        whens = self.pre_call_whens(spec)
        if not whens:
            return self._draw_once(spec, data)
        target = data.draw(self._target_strategy(len(whens), favor_ok))
        if target == 0:
            return self._draw_once(spec, data)
        best = None
        best_score = -1
        for _ in range(HAPPY_TRIES):
            args, port_states = self._draw_once(spec, data)
            pools = self.builder.snapshot_pools()
            if best is None:
                best = (args, port_states, pools)
            held = self._holding(spec, whens, args, port_states)
            if target == 1:
                if held:
                    continue
            elif whens[target - 2] not in held:
                continue
            score = sum(1 for v in args.values() if not isinstance(v, (list, dict, set, str)) or len(v) > 0)
            if score > best_score:
                best, best_score = (args, port_states, pools), score
            if score == len(args):
                break
        args, port_states, pools = best
        # Values drawn later in the case (source returns) come from the chosen attempt's pools.
        self.builder.restore_pools(pools)
        return args, port_states

    def _target_strategy(self, n: int, favor_ok: bool = False):
        """Which region a case targets: 0 draws freely, 1 means no `when` holds, 2.. one `when` each.
        "No `when` holds" is the only region where `ensures` runs, so it gets an extra quarter of the cases
        (half with `favor_ok`, which `gaps` uses: its differences mostly live there)."""
        strat = self._targets.get((n, favor_ok))
        if strat is None:
            base = st.integers(0, n + 1)
            extra = st.integers(0, 1) if favor_ok else st.integers(0, 3)
            hit = 1 if favor_ok else 3

            @st.composite
            def biased(d):
                return 1 if d(extra) == hit else d(base)

            strat = self._targets[(n, favor_ok)] = biased()
        return strat

    def _holding(self, spec, whens, args, port_states) -> list:
        env = self.pre_env(spec, args, port_states)
        out = []
        for cl in whens:
            try:
                if cl.eval(env):
                    out.append(cl)
            except Exception:  # noqa: BLE001 - evaluation errors surface when the case runs
                out.append(cl)
        return out

    def _pool_getters(self, spec) -> list:
        getters = self._pool_cache.get(spec.name)
        if getters is None:
            types = [p.type for p in spec.value_params]
            for p in spec.port_params:
                port = self.c.ports[p.port]
                types += [self.c.type_of(sv["ty"]) for sv in port.get("state", [])]
                types += [self.c.type_of(m["ret"]) for m in port.get("methods", []) if m.get("ret") and not m.get("body")]
            getters = self._pool_cache[spec.name] = self.builder.pool_getters(types)
        return getters

    def _draw_once(self, spec, data):
        self.builder.new_epoch()
        self.builder.large = data.draw(_LARGE) == LARGE_ONE_IN - 1
        for get in self._pool_getters(spec):
            get(data.draw)
        args = {p.name: data.draw(self.param_strategy(spec, p)) for p in spec.value_params}
        port_states = {}
        for p in spec.port_params:
            gen = {}
            for sv in self.c.ports[p.port].get("state", []):
                if sv.get("init") is None:
                    gen[sv["name"]["name"]] = data.draw(self.builder.strategy(self.c.type_of(sv["ty"])))
            port_states[p.name] = initial_state(self.c, p.port, None, gen)
        return args, port_states

    def pre_env(self, spec, args, port_states) -> dict:
        env = dict(args)
        for p in spec.port_params:
            env[p.name] = _pre_view(self, spec, p, port_states)
        env["@ctx"] = CallContext(self, "zero")
        return env

    def requires_hold(self, spec, args, port_states) -> bool:
        if not spec.requires:
            return True
        env = self.pre_env(spec, args, port_states)
        for cl in spec.requires:
            r = self.eval_clause(cl, env)
            if r is FAILED or not r:
                return False
        return True

    # ---- evaluation --------------------------------------------------------------------------

    def eval_clause(self, cl, env):
        try:
            return cl.eval(env)
        except EvalError as e:
            self.record_eval_error(e)
            return FAILED
        except ImplSignal as sig:
            o = sig.outcome
            self.record_eval_error(
                EvalError(cl.line, f"a call inside this line did not return normally ({o.raised_text() or o.kind})", cl.text)
            )
            return FAILED
        except RuntimeProblem as p:
            self.record_problem(p)
            return FAILED

    def post_env(self, spec, args, port_states, o: Outcome) -> dict:
        env = {}
        for p in spec.value_params:
            env[p.name] = o.args_after.get(p.name, args[p.name]) if p.mutable else args[p.name]
        old = {}
        for p in spec.value_params:
            old[p.name] = args[p.name]
        for p in spec.port_params:
            port = o.ports[p.name]
            env[p.name] = port.view()
            old[p.name] = port.old_view()
        env["@old"] = old
        env["@ctx"] = CallContext(self, "zero")
        return env

    def explain(self, ir: dict, env: dict):
        """Evaluated sides of a failed comparison (for chains, the failing pair)."""
        try:
            return self._explain(ir, env)
        except Exception:  # noqa: BLE001 - detail is best effort
            return None

    def _explain(self, e: dict, env: dict):
        scope = frozenset(k for k in env if not k.startswith("@"))
        comp = self.c.compiler
        k = e["e"]
        if k == "compare":
            items = [e["first"]] + [x for _, x in e["rest"]]
            ops = [op for op, _ in e["rest"]]
            vals = [comp.compile(items[0], scope)(env)]
            from .evaluator import _CMPOPS

            for i, op in enumerate(ops):
                vals.append(comp.compile(items[i + 1], scope)(env))
                if not _CMPOPS[op](vals[i], vals[i + 1]):
                    return {"left": render(vals[i]), "right": render(vals[i + 1]), "op": CMP_SYMBOLS[op]}
            return None
        if k == "binary" and e["op"] == "and":
            if not comp.compile(e["left"], scope)(env):
                return self._explain(e["left"], env)
            return self._explain(e["right"], env)
        if k == "binary" and e["op"] == "implies":
            return self._explain(e["right"], env)
        if k == "unary" and e["op"] == "not" and e["operand"]["e"] == "is":
            return {"left": render(comp.compile(e["operand"]["operand"], scope)(env)), "right": "not " + e["operand"]["variant"]["name"]}
        if k == "is":
            return {"left": render(comp.compile(e["operand"], scope)(env)), "right": e["variant"]["name"]}
        return None

    # ---- one case ----------------------------------------------------------------------------

    def run_case(self, spec, impl, args, port_states, responder, rerun=True, tracer=None):
        """Run and check one case. `rerun` repeats it with the same port responses in the same process."""
        o = self.runner.run(spec, impl, args, port_states, responder, tracer)
        case = Case(spec, args, port_states, o)
        vs = self.check(case)
        if rerun and o.kind in ("return", "raise", "crash", "undeclared") and not o.ambient:
            recorded = {}
            for port in o.ports.values():
                recorded.update(port.recorded_returns())
            o2 = self.runner.run(spec, impl, args, port_states, ReplayResponder(recorded, ZeroResponder()))
            if o2.kind != "timeout" and o2.signature() != o.signature():
                vs.append(
                    Violation(
                        "V_NONDETERMINISTIC",
                        None,
                        "the same inputs and port responses gave different behavior on a second run",
                        {"left": _behavior(o), "right": _behavior(o2)},
                        case,
                    )
                )
        return o, vs

    def fresh_replay(self, spec, impl, cases: list) -> Violation | None:
        """Replay recorded cases, in reverse order, in a new subject process. Any different outcome means
        the result depends on what the implementation saw earlier (state a memo or a counter kept), which
        repeating one case in the same process cannot reveal."""
        if not cases or not isinstance(impl, SubjectFn):
            return None
        try:
            subject = impl.pool.fresh_subject()
        except SubjectError:
            return None
        try:
            for args, ps, recorded, signature, behavior, case in reversed(cases):
                o = self.runner.run(spec, impl, args, ps, ReplayResponder(recorded, ZeroResponder()), fresh=subject)
                if o.kind == "timeout":
                    continue
                if o.signature() != signature:
                    return Violation(
                        "V_NONDETERMINISTIC",
                        None,
                        "a fresh process running the same cases in another order gave a different result, so the "
                        "result depends on earlier calls",
                        {"left": behavior, "right": _behavior(o)},
                        case,
                    )
                if not subject.alive():
                    return None
        finally:
            subject.close()
        return None

    def example_inputs(self, spec) -> set:
        """Rendered argument tuples of this function's own examples (cases on them prove nothing new)."""
        out = self._example_keys.get(spec.name)
        if out is None:
            out = set()
            for ex in spec.decl.get("examples", []):
                for call in _calls_in(ex["expr"]):
                    if call["func"]["name"] != spec.name:
                        continue
                    pos = [a for a in call["args"] if a.get("name") is None]
                    kws = {a["name"]["name"]: a for a in call["args"] if a.get("name") is not None}
                    values = []
                    for i, p in enumerate(spec.value_params):
                        node = pos[i] if i < len(pos) else kws.get(p.name)
                        if node is None:
                            break
                        try:
                            values.append(self.c.compiler.compile(node["value"], frozenset())({"@ctx": NO_CALLS}))
                        except Exception:  # noqa: BLE001 - an example we cannot evaluate is skipped
                            break
                    else:
                        out.add(render(tuple(values)))
            self._example_keys[spec.name] = out
        return out

    def check(self, case: Case) -> list[Violation]:
        spec, args, ps, o = case.spec, case.args, case.port_states, case.outcome
        vs: list[Violation] = []

        def add(code, message, clause=None, detail=None):
            vs.append(Violation(code, clause, message, detail, case))

        if o.ambient:
            add("V_AMBIENT", "the implementation touched ambient state: " + "; ".join(o.ambient))
        if o.kind == "timeout":
            add("V_TIMEOUT", f"the call did not finish within {self.timeout_ms} ms")
            return vs
        if o.kind == "fault":
            self.record_eval_error(o.fault)
            return vs
        for pname, port in o.ports.items():
            if port.undeclared_calls:
                add("V_EFFECT_UNDECLARED", f"called port {pname}, which is not listed in `effects:`")
                break
        if o.kind == "misuse":
            add("V_SHAPE", o.misuse)
            return vs
        if o.kind == "crash":
            if not (o.ambient and o.exc_type == "PermissionError"):
                add("V_CRASH", f"raised {o.exc_type}" + (f": {o.exc_msg}" if o.exc_msg else ""))
            return vs
        if o.kind == "undeclared":
            add("V_UNDECLARED_RAISE", f"raised an error with code {o.code!r}, which is not declared in `raises:`")
            return vs
        for p in spec.value_params:
            if p.mutable and isinstance(o.args_after.get(p.name), Unconvertible):
                add("V_SHAPE", f"mut argument {p.name} no longer matches its type: {o.args_after[p.name].message}")
                return vs

        env = self.post_env(spec, args, ps, o)
        holding = []
        for cl in spec.raises:
            if cl.fn is not None:
                r = self.eval_clause(cl, env)
                if r is not FAILED and r:
                    holding.append(cl)

        if o.kind == "raise":
            v = o.variant.variant
            if o.shape_error:
                add("V_SHAPE", f"raised error does not match its declared fields: {o.shape_error}")
            held = {cl.variant for cl in holding}
            if holding and v not in held:
                cl = holding[0]
                add("V_RAISE_EXPECTED", f"raised {v}, but `{cl.text}` holds, so it must raise {cl.variant}", cl)
            elif not holding:
                own = next((cl for cl in spec.raises if cl.variant == v), None)
                if own is not None and own.fn is not None:
                    add("V_RAISE_UNEXPECTED", f"raised {v}, but its condition `{own.text}` does not hold", own)
            env["error"] = o.variant
            for cl in spec.on_raise:
                r = self.eval_clause(cl, env)
                if r is not FAILED and not r:
                    add("V_ON_RAISE", f"`on raise` condition does not hold after raising {v}", cl, self.explain(cl.ir, env))
                    break
            for pname, port in o.ports.items():
                if port.audit:
                    continue
                if port.sink_calls:
                    add("V_NOT_TRANSACTIONAL", f"raised {v} after calling sink methods of {pname}")
                    break
                if port.state_changed():
                    changed = [k for k in port.state if port.state[k] != port.initial_state.get(k)]
                    add("V_NOT_TRANSACTIONAL", f"raised {v} after changing {', '.join(f'{pname}.{k}' for k in changed)}")
                    break
            if o.mutated:
                add("V_INPUT_MUTATED", "modified argument(s) " + ", ".join(o.mutated) + " (not declared `mut`)")
            return vs

        if o.shape_error:
            add("V_SHAPE", f"result does not match the declared type: {o.shape_error}")
        if holding:
            cl = holding[0]
            add("V_RAISE_EXPECTED", f"returned normally, but `{cl.text}` holds, so it must raise {cl.variant}", cl)
        elif o.shape_error is None:
            env["result"] = o.value
            for cl in spec.ensures:
                r = self.eval_clause(cl, env)
                if r is not FAILED and not r:
                    add("V_ENSURES", "postcondition does not hold", cl, self.explain(cl.ir, env))
                    break
        if o.mutated:
            add("V_INPUT_MUTATED", "modified argument(s) " + ", ".join(o.mutated) + " (not declared `mut`)")
        return vs

    # ---- functions ---------------------------------------------------------------------------

    def check_examples(self, spec) -> list[Violation]:
        out = []
        seen = set()
        for cl in spec.examples:
            ctx = CallContext(self, "example")
            env = {"@ctx": ctx}
            problem = None
            detail = None
            try:
                try:
                    v = cl.eval(env)
                    if cl.variant:
                        problem = f"expected {cl.variant} to be raised, but the call returned {render(v)}"
                    elif not v:
                        problem = "example does not hold"
                        detail = self.explain(cl.ir["expr"], {"@ctx": CallContext(self, "example")})
                except ImplSignal as sig:
                    o = sig.outcome
                    if cl.variant and o.kind == "raise" and o.variant is not None and o.variant.variant == cl.variant:
                        problem = None
                    elif o.kind == "raise":
                        problem = (
                            f"expected {cl.variant}, but the call raised {render(o.variant)}"
                            if cl.variant
                            else f"the call raised {render(o.variant)}"
                        )
                    else:
                        what = o.raised_text() or o.kind
                        if o.kind == "return":
                            what = f"returned a value of the wrong shape ({o.shape_error})"
                        problem = f"the call did not return normally: {what}"
            except EvalError as e:
                self.record_eval_error(e)
                continue
            except RuntimeProblem as p:
                self.record_problem(p)
                continue
            if problem and "V_EXAMPLE" not in seen:
                seen.add("V_EXAMPLE")
                case = ctx.cases[-1] if ctx.cases else Case(spec, {}, {}, None)
                case.text = cl.text
                out.append(Violation("V_EXAMPLE", cl, problem, detail, case))
        return out

    def verify_fn(self, name: str) -> dict:
        from .ambient import monotonic

        t0 = monotonic()
        spec = self.c.fn(name)
        entry = {
            "name": name,
            "bound_to": self.impl_label(name),
            "status": "pass",
            "cases": 0,
            "discarded": 0,
            "duration_ms": 0,
            "returned": 0,
            "violations": [],
            "warnings": [],
        }
        impl = self.impl_for(name)
        if impl is None:
            entry["status"] = "error"
            self.record_problem(RuntimeProblem("E_MISSING_FN", f"{self.impl_label(name)} is not defined"))
            return entry
        errors_before = len(self.errors)
        found: dict[str, Violation] = {}
        for v in self.check_examples(spec):
            found.setdefault(v.code, v)
        stats, firsts, large_timeout = self.explore(spec, impl)
        if large_timeout is not None and "V_TIMEOUT" not in found:
            entry["warnings"].append(
                _timeout_large_warning(large_timeout.case.args, self.render_call(large_timeout.case), self.timeout_ms)
            )
        entry["cases"] = stats["accepted"]
        entry["discarded"] = stats["rejected"]
        entry["returned"] = stats["returned"]
        if spec.ensures and stats["accepted"] and not stats["returned"]:
            entry["warnings"].append(
                {
                    "code": "W_NO_RETURN",
                    "message": f"none of the {stats['accepted']} generated cases returned normally, so `ensures` was "
                    "never evaluated",
                }
            )
        tried = stats["accepted"] + stats["rejected"]
        if spec.requires and tried and stats["accepted"] / tried < RESTRICTIVE:
            entry["warnings"].append(
                {
                    "code": "W_REQUIRES_RESTRICTIVE",
                    "message": f"only {100 * stats['accepted'] / tried:.0f}% of generated inputs satisfy `requires`",
                }
            )
        for code in sorted(firsts, key=_code_rank):
            if code in found:
                continue
            final = None
            if code not in NO_SHRINK:
                final = self.shrink(spec, impl, code)
            found[code] = final or firsts[code]
        violations = [self.readable(found[c], impl) for c in sorted(found, key=_code_rank)]
        for v in violations:
            self.attach_trace(v, impl)
        entry["violations"] = [self.violation_json(v) for v in violations]
        if violations:
            entry["status"] = "fail"
        elif len(self.errors) > errors_before:
            entry["status"] = "error"
        entry["duration_ms"] = int((monotonic() - t0) * 1000)
        return entry

    def explore(self, spec, impl):
        """Run the generated cases. Returns the stats, the first violation per code, and the first timeout
        seen in large mode when no normal-size case timed out (W_TIMEOUT_LARGE rather than V_TIMEOUT)."""
        stats = {"accepted": 0, "rejected": 0, "returned": 0}
        firsts: dict[str, Violation] = {}
        large_timeouts: list[Violation] = []

        examples = self.example_inputs(spec)
        replay: list = []

        def body(data):
            args, ps = self.draw_inputs(spec, data)
            if not self.requires_hold(spec, args, ps):
                stats["rejected"] += 1
                reject()
            o, vs = self.run_case(spec, impl, args, ps, GenResponder(self.builder, data))
            stats["accepted"] += 1
            key = render(tuple(args[p.name] for p in spec.value_params))
            if o.kind == "return" and o.shape_error is None and key not in examples:
                stats["returned"] += 1
            if o.kind in ("return", "raise") and not o.ambient and not vs:
                recorded = {}
                for port in o.ports.values():
                    recorded.update(port.recorded_returns())
                replay.append((args, ps, recorded, o.signature(), _behavior(o), Case(spec, args, ps, o)))
            for v in vs:
                if v.code == "V_TIMEOUT" and self.builder.large:
                    large_timeouts.append(v)
                else:
                    firsts.setdefault(v.code, v)

        try:
            engine.run(body, self.cases, self.seed, shrink=False)
        except engine.Unsatisfied:
            pass
        if "V_NONDETERMINISTIC" not in firsts and replay:
            step = max(1, len(replay) // REPLAY_CASES)
            v = self.fresh_replay(spec, impl, replay[::step][:REPLAY_CASES])
            if v is not None:
                firsts["V_NONDETERMINISTIC"] = v
        if stats["accepted"] == 0 and spec.requires:
            firsts["V_REQUIRES_UNSATISFIABLE"] = Violation(
                "V_REQUIRES_UNSATISFIABLE",
                spec.requires[0],
                f"no generated input satisfied `requires` ({stats['rejected']} tried)",
                None,
                Case(spec, {}, {}, None, text=f"{spec.name}(...)"),
            )
        large_timeout = large_timeouts[0] if large_timeouts and "V_TIMEOUT" not in firsts else None
        return stats, firsts, large_timeout

    def shrink(self, spec, impl, code: str):
        def body(data):
            args, ps = self.draw_inputs(spec, data)
            if not self.requires_hold(spec, args, ps):
                reject()
            # Codes that get shrunk never include V_NONDETERMINISTIC, so the repeat run is skipped.
            _o, vs = self.run_case(spec, impl, args, ps, GenResponder(self.builder, data), rerun=False)
            for v in vs:
                if v.code == code:
                    raise engine.Found(v)

        try:
            return engine.run(body, self.cases, self.seed, shrink=True)
        except engine.Unsatisfied:
            return None

    # ---- readable counterexamples -------------------------------------------------------------

    def readable(self, v: Violation, impl) -> Violation:
        """The same violation on a more readable input: fewer collection elements, then generated strings
        renamed to `"a"`, `"b"`, ... (see `relabel.py`). Each change is re-run and kept only when the same
        check fails the same way."""
        case = v.case
        if case is None or case.outcome is None or case.text is not None or v.code in NO_SHRINK:
            return v
        spec = case.spec
        rec = {}
        for port in case.outcome.ports.values():
            rec.update(port.recorded_returns())
        best = {"v": v}

        def same(x: Violation) -> bool:
            if x.code != v.code:
                return False
            if v.clause is None or x.clause is None:
                return v.clause is None and x.clause is None
            return x.clause.kind == v.clause.kind and x.clause.index == v.clause.index

        def check(args, ps, recorded) -> bool:
            try:
                if not all(self.conv.conforms(p.type, args[p.name]) for p in spec.value_params):
                    return False
            except Exception:  # noqa: BLE001
                return False
            if not self.requires_hold(spec, args, ps):
                return False
            errors = list(self.errors)
            _o, vs = self.run_case(spec, impl, args, ps, ReplayResponder(recorded, ZeroResponder()), rerun=False)
            self.errors[:] = errors
            match = next((x for x in vs if same(x)), None)
            if match is None:
                return False
            best["v"] = match
            return True

        args, ps = case.args, case.port_states
        args = relabel.simplify(args, lambda a2: check(a2, ps, rec))
        strings = relabel.collect(args, ps, rec)
        if strings:
            relabel.relabel(
                strings,
                lambda m: check(
                    relabel.substitute(args, m),
                    relabel.substitute(ps, m),
                    {k: relabel.substitute(x, m) for k, x in rec.items()},
                ),
            )
        return best["v"]

    def readable_law(self, spec, v: Violation) -> Violation:
        """A `V_LAW` counterexample with generated strings renamed when the law still fails on them."""
        if v.code != "V_LAW" or v.case is None:
            return v
        bindings = v.case.args
        best = {"v": v}

        def fails(b) -> bool:
            if not all(self.conv.conforms(p.type, b[p.name]) for p in spec.binders):
                return False
            env = {**b, "@ctx": CallContext(self, "zero")}
            errors = list(self.errors)
            try:
                for cl in spec.requires:
                    if not cl.eval(env):
                        return False
                if spec.body.eval(env):
                    return False
            except Exception:  # noqa: BLE001 - a binding the law cannot evaluate is not a counterexample
                return False
            finally:
                self.errors[:] = errors
            case = Case(None, b, {}, v.case.outcome, text=self.law_call(spec, b))
            detail = self.explain(spec.body.ir, {**b, "@ctx": CallContext(self, "zero")})
            best["v"] = Violation(v.code, v.clause, v.message, detail, case)
            return True

        strings = relabel.collect(bindings)
        if strings:
            relabel.relabel(strings, lambda m: fails(relabel.substitute(bindings, m)))
        return best["v"]

    def attach_trace(self, v: Violation, impl):
        """Re-run the shrunk call in the subject under a line tracer for the execution slice."""
        case = v.case
        if case is None or case.outcome is None or not case.args and case.spec.value_params:
            return
        if not isinstance(impl, SubjectFn) or v.code in ("V_TIMEOUT", "V_NONDETERMINISTIC"):
            return
        recorded = {}
        for port in case.outcome.ports.values():
            recorded.update(port.recorded_returns())
        o = self.runner.run(
            case.spec, impl, case.args, case.port_states, ReplayResponder(recorded, ZeroResponder()), trace=True
        )
        v.trace = [{"file": self.impl_display or self.impl_path, **entry} for entry in o.trace]

    # ---- laws --------------------------------------------------------------------------------

    def verify_law(self, name: str) -> dict:
        spec = self.c.law(name)
        entry = {"name": name, "status": "pass", "cases": 0, "discarded": 0, "violations": [], "warnings": []}
        missing = [f for f in spec.calls if self.impl_for(f) is None]
        if missing:
            entry["status"] = "error"
            for f in missing:
                self.record_problem(RuntimeProblem("E_MISSING_FN", f"{self.impl_label(f)} is not defined"))
            return entry
        errors_before = len(self.errors)
        stats = {"accepted": 0, "rejected": 0, "raised": 0}
        firsts: dict[str, Violation] = {}
        large_timeouts: list[Violation] = []
        law_pools = self.builder.pool_getters([b.type for b in spec.binders])

        def make_body(target: str | None):
            def body(data):
                self.builder.new_epoch()
                self.builder.large = data.draw(_LARGE) == LARGE_ONE_IN - 1
                for get in law_pools:
                    get(data.draw)
                env = {b.name: data.draw(self.builder.strategy(b.type)) for b in spec.binders}
                bindings = dict(env)
                ctx = CallContext(self, "law", data)
                env["@ctx"] = ctx
                for cl in spec.requires:
                    r = self.eval_clause(cl, env)
                    if r is FAILED or not r:
                        if target is None:
                            stats["rejected"] += 1
                        reject()
                vs = []
                case = Case(None, bindings, {}, None, text=self.law_call(spec, bindings))

                def add(code, message, detail=None):
                    vs.append(Violation(code, spec.body, message, detail, case))

                try:
                    ok = spec.body.eval(env)
                except ImplSignal as sig:
                    o = sig.outcome
                    case.outcome = o
                    if o.kind == "raise" and not o.shape_error:
                        if target is None:
                            stats["raised"] += 1
                        reject()
                    ok = None
                    if o.kind == "crash":
                        add("V_CRASH", f"a call raised {o.exc_type}" + (f": {o.exc_msg}" if o.exc_msg else ""))
                    elif o.kind == "undeclared":
                        add("V_UNDECLARED_RAISE", f"a call raised an undeclared error code {o.code!r}")
                    elif o.kind == "timeout":
                        add("V_TIMEOUT", f"a call did not finish within {self.timeout_ms} ms")
                    elif o.kind in ("misuse", "return", "raise"):
                        add("V_SHAPE", o.misuse or o.shape_error or "wrong shape")
                    elif o.kind == "fault":
                        self.record_eval_error(o.fault)
                except EvalError as e:
                    self.record_eval_error(e)
                    ok = None
                except RuntimeProblem as p:
                    self.record_problem(p)
                    ok = None
                if case.outcome is None and ctx.outcomes:
                    case.outcome = ctx.outcomes[-1]
                amb = [a for o in ctx.outcomes for a in o.ambient]
                if amb:
                    add("V_AMBIENT", "the implementation touched ambient state: " + "; ".join(dict.fromkeys(amb)))
                if ok is not None and not ok:
                    add("V_LAW", "law does not hold", self.explain(spec.body.ir, {**bindings, "@ctx": CallContext(self, "zero")}))
                if target is None:
                    stats["accepted"] += 1
                    for v in vs:
                        if v.code == "V_TIMEOUT" and self.builder.large:
                            large_timeouts.append(v)
                        else:
                            firsts.setdefault(v.code, v)
                else:
                    for v in vs:
                        if v.code == target:
                            raise engine.Found(v)

            return body

        try:
            engine.run(make_body(None), self.cases, self.seed, shrink=False)
        except engine.Unsatisfied:
            pass
        found = {}
        for code in sorted(firsts, key=_code_rank):
            final = None
            if code not in NO_SHRINK:
                try:
                    final = engine.run(make_body(code), self.cases, self.seed, shrink=True)
                except engine.Unsatisfied:
                    final = None
            found[code] = final or firsts[code]
        entry["cases"] = stats["accepted"]
        entry["discarded"] = stats["rejected"] + stats["raised"]
        entry["violations"] = [
            self.violation_json(self.readable_law(spec, found[c])) for c in sorted(found, key=_code_rank)
        ]
        if entry["violations"]:
            entry["status"] = "fail"
        elif len(self.errors) > errors_before:
            entry["status"] = "error"
        if stats["accepted"] == 0 and (stats["rejected"] or stats["raised"]):
            entry["warnings"].append(
                {"code": "W_LAW_VACUOUS", "message": "every generated case was discarded, so the law was never checked"}
            )
        if large_timeouts and "V_TIMEOUT" not in firsts:
            case = large_timeouts[0].case
            entry["warnings"].append(_timeout_large_warning(case.args, case.text, self.timeout_ms))
        return entry

    def law_call(self, spec, bindings: dict) -> str:
        return unparse(spec.body.ir, {k: render(v) for k, v in bindings.items()})

    # ---- report rendering --------------------------------------------------------------------

    def render_call(self, case: Case) -> str:
        if case.text is not None:
            return case.text
        spec = case.spec
        parts = [render(case.args[p.name]) for p in spec.value_params if p.name in case.args]
        o = case.outcome
        for p in spec.port_params:
            decl = self.c.ports[p.port]
            kv = []
            defaults = initial_state(self.c, p.port, None, None)
            state = case.port_states.get(p.name, {})
            for sv in decl.get("state", []):
                sname = sv["name"]["name"]
                if sname in state and state[sname] != defaults.get(sname):
                    kv.append(f"{sname}={render(state[sname])}")
            port = o.ports.get(p.name) if o is not None else None
            if port is not None:
                for m, (kind, _params, ret, _body) in port.methods.items():
                    rets = port.method_returns[m]
                    if kind == "source" and rets and any(r != zero_value(ret) for r in rets):
                        kv.append(f"{m}={render(rets)}")
            if kv:
                parts.append(f"{p.name}={p.port}({', '.join(kv)})")
        return f"{spec.name}({', '.join(parts)})"

    def violation_json(self, v: Violation) -> dict:
        case = v.case
        return {
            "code": v.code,
            "clause": v.clause.to_json() if v.clause is not None else None,
            "message": v.message,
            "call": self.render_call(case) if case is not None else None,
            "observed": case.outcome.observed() if case is not None and case.outcome is not None else None,
            "detail": v.detail,
            "trace": v.trace,
        }


_EIGHTH = st.integers(0, 7)
_LARGE = st.integers(0, LARGE_ONE_IN - 1)


def _timeout_large_warning(args: dict, call: str, timeout_ms: int) -> dict:
    """W_TIMEOUT_LARGE: calls timed out, but only on large-mode inputs. Names the argument most likely used as
    a size or a count: the integer of largest magnitude, else the longest string or collection."""
    name, value, score = None, None, 0.0
    for k, v in args.items():
        if isinstance(v, bool):
            continue
        if isinstance(v, int):
            s = abs(v) / 2**16
        elif isinstance(v, (str, list, tuple, dict, set, frozenset)):
            s = len(v) / 16
        else:
            continue
        if s > score:
            name, value, score = k, v, s
    head = (
        f"{call} did not finish within {timeout_ms} ms, but calls timed out only on large generated values "
        "(every normal-size case finished)"
    )
    if name is None:
        return {
            "code": "W_TIMEOUT_LARGE",
            "message": f"{head}; bound the parameters that set the amount of work with `where it <= N` in the contract",
            "call": call,
        }
    if isinstance(value, int):
        what, bound = f"`{name}` = {value} is probably a size or a count", "`where it <= N`"
    else:
        unit = "characters" if isinstance(value, str) else "elements"
        what, bound = f"`{name}` has {len(value)} {unit} and is probably a size", "`where len(it) <= N`"
    return {
        "code": "W_TIMEOUT_LARGE",
        "message": f"{head}; {what}: bound this parameter with {bound} in the contract",
        "call": call,
        "param": name,
        "value": render(value),
    }


def _contract_strings(contract) -> list[str]:
    """Every string literal in the contract (f-string text included), in order of appearance."""
    seen: dict[str, None] = {}

    def walk(x):
        if isinstance(x, dict):
            if x.get("e") == "str" and isinstance(x.get("value"), str):
                seen.setdefault(x["value"])
            elif x.get("p") == "lit" and isinstance(x.get("text"), str):
                seen.setdefault(x["text"])
            for k, v in x.items():
                if k != "span":
                    walk(v)
        elif isinstance(x, list):
            for v in x:
                walk(v)

    for table in (contract.types, contract.ports, contract.defs, contract.fns):
        walk(list(table.values()))
    walk(contract.laws_ir)
    return list(seen)


def _rename(e, old: str, new: str):
    """A copy of an IR expression with every `name` node `old` renamed to `new`."""
    if isinstance(e, dict):
        if e.get("e") == "name" and e.get("name") == old:
            return {**e, "name": new}
        return {k: (_rename(v, old, new) if k != "span" else v) for k, v in e.items()}
    if isinstance(e, list):
        return [_rename(x, old, new) for x in e]
    return e


def _with_hints(base, hints: list):
    """Mostly `base`; about one case in eight starts from a value written in `examples:`."""
    pick = st.sampled_from(hints)

    @st.composite
    def draw(d):
        if d(_EIGHTH) == 7:
            return d(pick)
        return d(base)

    return draw()


def _pre_view(session, spec, p, port_states):
    from .ports import PortRuntime

    port = PortRuntime(session.c, session.conv, p, port_states.get(p.name, {}), ZeroResponder(), True)
    return port.old_view()


def _behavior(o: Outcome) -> str:
    head = o.describe()
    calls = o.port_calls()
    if calls:
        head += "; calls " + ", ".join(calls)
    return head


def _code_rank(code: str) -> int:
    try:
        return CODE_ORDER.index(code)
    except ValueError:
        return len(CODE_ORDER)


def _calls_in(e) -> list[dict]:
    out = []

    def walk(x):
        if isinstance(x, dict):
            if x.get("e") == "call" and x.get("func", {}).get("e") == "name":
                out.append(x)
            for k, v in x.items():
                if k != "span":
                    walk(v)
        elif isinstance(x, list):
            for v in x:
                walk(v)

    walk(e)
    return out

