"""Recording port fakes (reference section 4)."""

from __future__ import annotations

from . import ambient
from .contract import Param, camel
from .convert import ShapeError
from .errors import CallTimeout, ContractFault, EvalError, PortMisuse
from .evaluator import NO_CALLS
from .types import zero_value
from .values import MethodView, PortView, Record


class Guard:
    """Coordinates the per-call alarm with port fakes: an alarm that fires while a fake is working (for
    example while Hypothesis draws a source return) is deferred until the fake returns."""

    in_fake = 0
    pending = False
    active = False


GUARD = Guard()


class _Fake:
    """The object an implementation receives for a port parameter."""

    def __init__(self, port_name: str):
        self.__dict__["_writ_port"] = port_name

    def __repr__(self):
        return f"<writ fake {self.__dict__['_writ_port']}>"


class Responder:
    """Supplies source-method return values."""

    def respond(self, port: "PortRuntime", method: str, ret_type, prev):
        raise NotImplementedError


class ZeroResponder(Responder):
    def respond(self, port, method, ret_type, prev):
        return zero_value(ret_type)


class ScriptResponder(Responder):
    """Scripted returns per (port parameter, method) from example port constructors; the zero value once
    a script runs out."""

    def __init__(self, scripts: dict[tuple[str, str], list]):
        self.scripts = {k: list(v) for k, v in scripts.items()}

    def respond(self, port, method, ret_type, prev):
        script = self.scripts.get((port.param_name, method))
        if script:
            return script.pop(0)
        return zero_value(ret_type)


class ReplayResponder(Responder):
    """Replays recorded returns per (port parameter, method); falls back once they run out."""

    def __init__(self, recorded: dict[tuple[str, str], list], fallback: Responder):
        self.recorded = {k: list(v) for k, v in recorded.items()}
        self.fallback = fallback

    def respond(self, port, method, ret_type, prev):
        q = self.recorded.get((port.param_name, method))
        if q:
            return q.pop(0)
        return self.fallback.respond(port, method, ret_type, prev)


class PortRuntime:
    def __init__(self, contract, conv, param: Param, initial_state: dict, responder: Responder, allowed: bool):
        self.c = contract
        self.conv = conv
        self.param_name = param.name
        self.decl_name = param.port
        self.decl = contract.ports[param.port]
        self.audit = bool(self.decl.get("audit"))
        self.state_types = {s["name"]["name"]: contract.type_of(s["ty"]) for s in self.decl.get("state", [])}
        self.initial_state = dict(initial_state)
        self.state = dict(initial_state)
        self.responder = responder
        self.allowed = allowed
        self.calls: list[tuple[str, tuple]] = []
        self.method_calls: dict[str, list] = {}
        self.method_returns: dict[str, list] = {}
        self.undeclared_calls = 0
        self.sink_calls = 0
        self.methods = {}
        self.impl_methods: dict[str, str] = {}  # implementation-side method name -> kind
        self.impl_to_contract: dict[str, str] = {}
        for m in self.decl.get("methods", []):
            name = m["name"]["name"]
            params = [contract.param(p) for p in m.get("params", [])]
            ret = contract.type_of(m["ret"]) if m.get("ret") else None
            body = m.get("body")
            kind = "model" if body else ("source" if ret is not None else "sink")
            self.methods[name] = (kind, params, ret, body)
            self.method_calls[name] = []
            self.method_returns[name] = []
            impl = camel(name) if conv.camel else name
            self.impl_methods[impl] = kind
            self.impl_to_contract[impl] = name

    # ---- contract-side views -----------------------------------------------------------------

    def view(self) -> PortView:
        calls = [Record("Call", {"method": m, "args": a}) for m, a in self.calls]
        methods = {
            name: MethodView(list(self.method_calls[name]), list(self.method_returns[name])) for name in self.methods
        }
        return PortView(self.decl_name, calls, methods, dict(self.state))

    def old_view(self) -> PortView:
        methods = {name: MethodView([], []) for name in self.methods}
        return PortView(self.decl_name, [], methods, dict(self.initial_state))

    def recorded_returns(self) -> dict[tuple[str, str], list]:
        return {
            (self.param_name, m): list(self.method_returns[m])
            for m, (kind, *_rest) in self.methods.items()
            if kind == "source" and self.method_returns[m]
        }

    def state_changed(self) -> bool:
        return self.state != self.initial_state

    # ---- implementation-side fake ------------------------------------------------------------

    def fake(self):
        impl_naming = self.conv.camel
        fake = _Fake(self.decl_name)
        for name in self.methods:
            setattr(fake, camel(name) if impl_naming else name, self._make_method(name))
        return fake

    def _make_method(self, name: str):
        kind, params, ret, body = self.methods[name]
        port = self

        def method(*args, **kwargs):
            GUARD.in_fake += 1
            try:
                with ambient.disarmed():
                    return port._call(name, kind, params, ret, body, args, kwargs)
            finally:
                GUARD.in_fake -= 1
                if GUARD.pending and GUARD.in_fake == 0 and GUARD.active:
                    GUARD.pending = False
                    raise CallTimeout()

        method.__name__ = name
        return method

    def impl_method_kinds(self) -> dict[str, str]:
        return dict(self.impl_methods)

    def handle(self, impl_method: str, args: list, kwargs: dict):
        """A port call the subject process forwarded: record it and return the fake's native answer.
        Raises `PortMisuse` or `ContractFault` as an in-process call would."""
        name = self.impl_to_contract[impl_method]
        kind, params, ret, body = self.methods[name]
        return self._call(name, kind, params, ret, body, tuple(args), dict(kwargs))

    def _bind(self, name, params, args, kwargs) -> list:
        if len(args) > len(params):
            raise PortMisuse(f"{self.param_name}.{name}() takes {len(params)} argument(s), got {len(args)}")
        values = list(args)
        names = [camel(p.name) if self.conv.camel else p.name for p in params]
        for i in range(len(args), len(params)):
            if names[i] in kwargs:
                values.append(kwargs.pop(names[i]))
            else:
                raise PortMisuse(f"{self.param_name}.{name}() is missing argument {params[i].name}")
        if kwargs:
            raise PortMisuse(f"{self.param_name}.{name}() got unexpected argument(s) {', '.join(sorted(kwargs))}")
        out = []
        for p, x in zip(params, values):
            try:
                out.append(self.conv.from_native(p.type, x, p.name))
            except ShapeError as e:
                raise PortMisuse(f"{self.param_name}.{name}() argument {e.describe()}") from None
            except EvalError as e:
                raise ContractFault(e) from None
        return out

    def _call(self, name, kind, params, ret, body, args, kwargs):
        values = self._bind(name, params, args, kwargs)
        if not self.allowed:
            self.undeclared_calls += 1
        args_t = tuple(values)
        self.calls.append((name, args_t))
        self.method_calls[name].append(values[0] if len(values) == 1 else args_t)
        if kind == "sink":
            self.sink_calls += 1
            self.method_returns[name].append(None)
            return None
        if kind == "source":
            rets = self.method_returns[name]
            prev = rets[-1] if rets else None
            value = self.responder.respond(self, name, ret, prev)
            rets.append(value)
            return self.conv.to_native(ret, value)
        env = {p.name: v for p, v in zip(params, values)}
        for s in self.state_types:
            env.setdefault(s, self.state[s])
        env["@ctx"] = NO_CALLS
        try:
            value, updates = self.c.compiler.run_block(body["stmts"], env, set(self.state_types))
        except EvalError as e:
            raise ContractFault(e) from None
        self.state.update(updates)
        self.method_returns[name].append(value)
        if ret is None:
            return None
        return self.conv.to_native(ret, value)


def initial_state(contract, port_name: str, overrides: dict | None, generated: dict | None) -> dict:
    """Initial model state: override, else generated, else the declared initializer, else zero."""
    decl = contract.ports[port_name]
    out = {}
    for s in decl.get("state", []):
        name = s["name"]["name"]
        if overrides and name in overrides:
            out[name] = overrides[name]
        elif generated and name in generated:
            out[name] = generated[name]
        elif s.get("init") is not None:
            f = contract.compiler.compile(s["init"], frozenset())
            try:
                out[name] = f({"@ctx": NO_CALLS})
            except EvalError:
                raise
            except Exception as e:  # noqa: BLE001 - reported as E_EVAL against the initializer
                raise contract.eval_error(s["init"], f"{type(e).__name__}: {e}") from None
        else:
            out[name] = zero_value(contract.type_of(s["ty"]))
    return out
