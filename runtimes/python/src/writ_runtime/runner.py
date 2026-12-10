"""Running one implementation call: conversion, fakes, ambient guard, timeout, capture, outcome."""

from __future__ import annotations

import asyncio
import contextlib
import inspect
import io
import signal
import sys
import threading
import traceback

from . import ambient
from .convert import ShapeError
from .errors import CallTimeout, ContractFault, EvalError, PortMisuse
from . import subject as wire
from .ports import GUARD, PortRuntime, Responder
from .subjects import SubjectError, SubjectFn
from .render import render
from .values import EnumVal


class Unconvertible:
    __slots__ = ("message",)

    def __init__(self, message: str):
        self.message = message

    def __eq__(self, other):
        return False

    def __hash__(self):
        return 0


class Outcome:
    """What one implementation call did."""

    __slots__ = (
        "kind",
        "value",
        "raw",
        "shape_error",
        "variant",
        "exc_type",
        "exc_msg",
        "exc_tb",
        "ambient",
        "stdout",
        "ports",
        "args_before",
        "args_after",
        "mutated",
        "elapsed",
        "fault",
        "misuse",
        "code",
        "trace",
        "probe",
    )

    def __init__(self):
        self.kind = "return"  # return | raise | undeclared | crash | timeout | misuse | fault
        self.value = None
        self.raw = None
        self.shape_error: str | None = None
        self.variant: EnumVal | None = None
        self.exc_type = ""
        self.exc_msg = ""
        self.exc_tb = ""
        self.ambient: list[str] = []
        self.stdout = ""
        self.ports: dict[str, PortRuntime] = {}
        self.args_before: dict = {}
        self.args_after: dict = {}
        self.mutated: list[str] = []
        self.elapsed = 0.0
        self.fault: EvalError | None = None
        self.misuse: str | None = None
        self.code: str | None = None
        self.trace: list = []
        self.probe = 0

    # ---- descriptions ------------------------------------------------------------------------

    def port_calls(self) -> list[str]:
        out = []
        for pname, port in self.ports.items():
            for m, args in port.calls:
                out.append(f"{pname}.{m}(" + ", ".join(render(a) for a in args) + ")")
        return out

    def result_text(self) -> str | None:
        if self.kind == "return":
            if self.shape_error is None:
                return render(self.value)
            from .render import render_native

            return render_native(self.raw, 400)
        return None

    def raised_text(self) -> str | None:
        if self.kind == "raise" and self.variant is not None:
            return render(self.variant)
        if self.kind in ("crash", "undeclared"):
            return f"{self.exc_type}: {self.exc_msg}" if self.exc_msg else self.exc_type
        if self.kind == "timeout":
            return "timeout"
        if self.kind == "misuse":
            return self.misuse
        return None

    def observed(self) -> dict:
        return {
            "result": self.result_text(),
            "raised": self.raised_text(),
            "port_calls": self.port_calls(),
            "stdout": self.stdout[-2000:],
        }

    def signature(self):
        """Comparable observable behavior: result, raised variant, and port calls."""
        if self.kind == "return":
            head = ("return", render(self.value) if self.shape_error is None else ("shape", self.shape_error))
        elif self.kind == "raise":
            head = ("raise", render(self.variant) if self.variant is not None else self.code)
        elif self.kind in ("crash", "undeclared"):
            head = (self.kind, self.exc_type, self.code)
        else:
            head = (self.kind,)
        return head, tuple(self.port_calls())

    def describe(self) -> str:
        """Human phrasing used by `gaps`."""
        if self.kind == "return":
            return "returns " + (self.result_text() or "none")
        if self.kind == "raise":
            return "raises " + (render(self.variant) if self.variant is not None else str(self.code))
        return self.raised_text() or self.kind


# ---- timeouts --------------------------------------------------------------------------------


def _on_alarm(signum, frame):
    if not GUARD.active:
        return
    if GUARD.in_fake:
        GUARD.pending = True
        return
    raise CallTimeout()


_CAN_ALARM = hasattr(signal, "setitimer") and hasattr(signal, "SIGALRM")


def _call_limited(fn, seconds: float):
    if _CAN_ALARM and threading.current_thread() is threading.main_thread():
        prev = signal.signal(signal.SIGALRM, _on_alarm)
        GUARD.pending = False
        GUARD.active = True
        signal.setitimer(signal.ITIMER_REAL, max(seconds, 0.001), 0.05)
        try:
            try:
                return fn()
            finally:
                GUARD.active = False
                signal.setitimer(signal.ITIMER_REAL, 0)
        finally:
            GUARD.active = False
            signal.signal(signal.SIGALRM, prev)
    return fn()


_LOOP: asyncio.AbstractEventLoop | None = None


def _event_loop() -> asyncio.AbstractEventLoop:
    global _LOOP
    if _LOOP is None or _LOOP.is_closed():
        with ambient.disarmed():
            _LOOP = asyncio.new_event_loop()
    return _LOOP


def _reset_loop():
    global _LOOP
    if _LOOP is not None:
        with ambient.disarmed():
            try:
                _LOOP.close()
            except Exception:  # noqa: BLE001
                pass
    _LOOP = None


# ---- the call --------------------------------------------------------------------------------


class Runner:
    def __init__(self, contract, conv, timeout_s: float):
        self.c = contract
        self.conv = conv
        self.timeout_s = timeout_s
        self.default_tracer = None  # line tracer applied to calls that pass none (coverage in `gaps`)
        self.coverage: set | None = None  # lines of `coverage_file` executed by subject calls (`gaps`)
        self.coverage_file: str | None = None

    def make_ports(self, spec, port_states: dict, responder: Responder) -> dict[str, PortRuntime]:
        ports = {}
        for p in spec.port_params:
            ports[p.name] = PortRuntime(
                self.c, self.conv, p, port_states.get(p.name, {}), responder, p.name in spec.effects
            )
        return ports

    def run(
        self, spec, impl, args: dict, port_states: dict, responder: Responder, tracer=None, trace: bool = False,
        fresh=None,
    ) -> Outcome:
        """Run one call. An implementation function runs in the subject process (`trace` asks it for an
        execution slice, `fresh` names another subject process to use); a plain callable (the runtime's
        own trivial implementations in `lint`) runs here."""
        if isinstance(impl, SubjectFn):
            return self._run_subject(spec, impl, args, port_states, responder, trace, fresh)
        if tracer is None:
            tracer = self.default_tracer
        o = Outcome()
        o.args_before = args
        ports = self.make_ports(spec, port_states, responder)
        o.ports = ports
        native = []
        value_natives = {}
        for p in spec.params:
            if p.is_port:
                native.append(ports[p.name].fake())
            else:
                x = self.conv.to_native(p.type, args[p.name])
                value_natives[p.name] = x
                native.append(x)

        ambient.STATE.events = []
        ambient.reset_deterministic_random()
        buf = io.StringIO()
        t0 = ambient.monotonic()

        def invoke():
            with ambient.armed():
                if tracer is not None:
                    sys.settrace(tracer)
                try:
                    r = impl(*native)
                    if inspect.isawaitable(r):
                        r = _event_loop().run_until_complete(_as_coro(r))
                    return r
                finally:
                    if tracer is not None:
                        sys.settrace(None)

        try:
            with contextlib.redirect_stdout(buf), contextlib.redirect_stderr(buf):
                o.raw = _call_limited(invoke, self.timeout_s)
            o.kind = "return"
        except CallTimeout:
            o.kind = "timeout"
            _reset_loop()
        except ContractFault as f:
            o.kind = "fault"
            o.fault = f.error
        except PortMisuse as m:
            o.kind = "misuse"
            o.misuse = m.message
        except KeyboardInterrupt:
            raise
        except BaseException as e:  # noqa: BLE001 - the implementation may raise anything
            if _is_control(e):
                raise
            self._classify(spec, e, o)
        o.elapsed = ambient.monotonic() - t0
        o.stdout = buf.getvalue()
        o.ambient = list(ambient.STATE.events)
        if o.kind not in ("timeout",) and o.elapsed > self.timeout_s:
            o.kind = "timeout"

        for p in spec.value_params:
            try:
                o.args_after[p.name] = self.conv.from_native(p.type, value_natives[p.name], p.name)
            except ShapeError as e:
                o.args_after[p.name] = Unconvertible(e.describe())
            except EvalError as e:
                o.args_after[p.name] = Unconvertible(e.message)
            if not p.mutable and not (o.args_after[p.name] == args[p.name]):
                o.mutated.append(p.name)

        if o.kind == "return":
            try:
                o.value = self.conv.from_native(spec.ret, o.raw, "result")
            except ShapeError as e:
                o.shape_error = e.describe()
            except EvalError as e:
                o.kind = "fault"
                o.fault = e
        return o

    def _run_subject(self, spec, fn: SubjectFn, args, port_states, responder, trace, fresh) -> Outcome:
        o = Outcome()
        o.args_before = args
        ports = self.make_ports(spec, port_states, responder)
        o.ports = ports
        payload = []
        for p in spec.params:
            if p.is_port:
                payload.append({"port": p.name, "methods": ports[p.name].impl_method_kinds()})
            else:
                payload.append({"v": wire.encode(self.conv.to_native(p.type, args[p.name]))})
        fields = {code: [self.conv.field_name(f) for f, _t in self.c.variant_fields(code)] for code in spec.declared}
        request = {"args": payload, "fields": fields}
        if trace:
            request["trace"] = fn.pool.impl_path
        elif self.coverage is not None and self.coverage_file:
            request["lines"] = self.coverage_file
        stop: dict = {}

        def on_port(msg):
            port = ports.get(msg.get("port"))
            method = msg.get("method")
            if port is None or not isinstance(method, str) or method not in port.impl_methods:
                raise SubjectError("garbage", "the implementation's process called a port method it was not given")
            sink = port.impl_methods[method] == "sink"
            try:
                pargs = [wire.decode(a) for a in msg.get("args") or []]
                raw_kwargs = msg.get("kwargs") or {}
                if not isinstance(raw_kwargs, dict):
                    raise wire.WireError("malformed keyword arguments")
                pkwargs = {str(k): wire.decode(v) for k, v in raw_kwargs.items()}
            except wire.WireError as e:
                stop.setdefault("misuse", f"{port.param_name}.{method}() arguments could not be read: {e}")
                return None if sink else {"op": "port_stop"}
            try:
                value = port.handle(method, pargs, pkwargs)
            except PortMisuse as m:
                stop.setdefault("misuse", m.message)
                return None if sink else {"op": "port_stop"}
            except ContractFault as f:
                stop.setdefault("fault", f.error)
                return None if sink else {"op": "port_stop"}
            if sink:
                return None
            return {"op": "port_ret", "value": wire.encode(value)}

        try:
            done = fn.pool.call(fn, request, self.timeout_s, on_port, fresh=fresh)
        except SubjectError as e:
            if "fault" in stop:
                o.kind, o.fault = "fault", stop["fault"]
            elif e.kind == "timeout":
                o.kind = "timeout"
            else:
                o.kind = "crash"
                o.exc_type = "SubjectExit" if e.kind == "died" else "MalformedReply"
                o.exc_msg = e.message
            return o
        o.stdout = str(done.get("stdout") or "")[:4000]
        amb = done.get("ambient")
        o.ambient = [str(a)[:200] for a in amb[:20]] if isinstance(amb, list) else []
        probe = done.get("probe")
        o.probe = probe if isinstance(probe, int) and not isinstance(probe, bool) else 0
        lines = done.get("lines")
        if self.coverage is not None and isinstance(lines, list):
            self.coverage.update(x for x in lines if isinstance(x, int))
        if trace and isinstance(done.get("trace"), list):
            o.trace = _trace_entries(done["trace"])
        kind = done.get("kind")
        for key in ("exc_type", "exc_msg", "tb"):
            if isinstance(done.get(key), str):
                setattr(o, "exc_tb" if key == "tb" else key, done[key][:4000])
        if "fault" in stop:
            o.kind, o.fault = "fault", stop["fault"]
        elif "misuse" in stop:
            o.kind, o.misuse = "misuse", stop["misuse"]
        elif kind == "return":
            try:
                o.raw = wire.decode(done.get("value"))
                o.kind = "return"
            except wire.WireError as e:
                o.kind, o.exc_type, o.exc_msg = "crash", "MalformedReply", f"the result could not be read: {e}"
        elif kind == "unencodable":
            o.kind, o.raw = "return", None
            o.shape_error = f"the result could not be sent back: {o.exc_msg}"
        elif kind == "raise" and isinstance(done.get("code"), str):
            self._classify_remote(spec, done, o)
        elif kind == "crash":
            o.kind = "crash"
        else:
            o.kind, o.exc_type, o.exc_msg = "crash", "MalformedReply", "the implementation's process sent an unknown outcome"
        after = done.get("after")
        if isinstance(after, list) and len(after) == len(spec.value_params):
            for p, enc in zip(spec.value_params, after):
                try:
                    o.args_after[p.name] = self.conv.from_native(p.type, wire.decode(enc), p.name)
                except ShapeError as e:
                    o.args_after[p.name] = Unconvertible(e.describe())
                except (EvalError, wire.WireError) as e:
                    o.args_after[p.name] = Unconvertible(str(e))
                if not p.mutable and not (o.args_after[p.name] == args[p.name]):
                    o.mutated.append(p.name)
        else:
            for p in spec.value_params:
                o.args_after[p.name] = args[p.name]
        if o.kind == "return" and o.shape_error is None:
            try:
                o.value = self.conv.from_native(spec.ret, o.raw, "result")
            except ShapeError as e:
                o.shape_error = e.describe()
            except EvalError as e:
                o.kind = "fault"
                o.fault = e
        return o

    def _classify_remote(self, spec, done: dict, o: Outcome):
        code = done["code"][:200]
        o.code = code
        if code not in spec.declared:
            o.kind = "undeclared"
            return
        o.kind = "raise"
        raw_fields = done.get("fields") if isinstance(done.get("fields"), dict) else {}
        fields = {}
        for fname, ftype in self.c.variant_fields(code):
            attr = self.conv.field_name(fname)
            if attr not in raw_fields:
                o.shape_error = f"raised {code} without field {attr}"
                continue
            try:
                fields[fname] = self.conv.from_native(ftype, wire.decode(raw_fields[attr]), f"error.{fname}")
            except ShapeError as se:
                o.shape_error = se.describe()
            except wire.WireError as we:
                o.shape_error = f"field {attr} could not be read: {we}"
            except EvalError as ee:
                o.kind = "fault"
                o.fault = ee
                return
        o.variant = EnumVal(self.c.variants[code], code, fields)

    def _classify(self, spec, e: BaseException, o: Outcome):
        try:
            code = getattr(e, "code", None)
        except Exception:  # noqa: BLE001
            code = None
        o.exc_type = type(e).__name__
        try:
            o.exc_msg = str(e)[:500]
        except Exception:  # noqa: BLE001
            o.exc_msg = ""
        o.exc_tb = "".join(traceback.format_exception(type(e), e, e.__traceback__, limit=12))[-4000:]
        if isinstance(code, str) and code:
            o.code = code
            if code in spec.declared:
                o.kind = "raise"
                fields = {}
                for fname, ftype in self.c.variant_fields(code):
                    attr = self.conv.field_name(fname)
                    if not hasattr(e, attr):
                        o.shape_error = f"raised {code} without field {attr}"
                        continue
                    try:
                        fields[fname] = self.conv.from_native(ftype, getattr(e, attr), f"error.{fname}")
                    except ShapeError as se:
                        o.shape_error = se.describe()
                    except EvalError as ee:
                        o.kind = "fault"
                        o.fault = ee
                        return
                o.variant = EnumVal(self.c.variants[code], code, fields)
            else:
                o.kind = "undeclared"
        else:
            o.kind = "crash"


def _trace_entries(raw: list) -> list[dict]:
    out = []
    for item in raw[:12]:
        if not isinstance(item, dict) or not isinstance(item.get("line"), int):
            continue
        locs = item.get("locals") if isinstance(item.get("locals"), dict) else {}
        out.append(
            {
                "line": item["line"],
                "code": str(item.get("code", ""))[:200],
                "locals": {str(k)[:80]: str(v)[:80] for k, v in list(locs.items())[:30]},
            }
        )
    return out


def _is_control(e: BaseException) -> bool:
    """Hypothesis control flow (for example `StopTest` raised by a draw inside a port fake)."""
    mod = type(e).__module__ or ""
    return mod.startswith("hypothesis") or mod == "writ_runtime.engine"


async def _as_coro(aw):
    return await aw
