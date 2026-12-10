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
from .ports import GUARD, PortRuntime, Responder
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

    def make_ports(self, spec, port_states: dict, responder: Responder) -> dict[str, PortRuntime]:
        ports = {}
        for p in spec.port_params:
            ports[p.name] = PortRuntime(
                self.c, self.conv, p, port_states.get(p.name, {}), responder, p.name in spec.effects
            )
        return ports

    def run(self, spec, impl, args: dict, port_states: dict, responder: Responder, tracer=None) -> Outcome:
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


def _is_control(e: BaseException) -> bool:
    """Hypothesis control flow (for example `StopTest` raised by a draw inside a port fake)."""
    mod = type(e).__module__ or ""
    return mod.startswith("hypothesis") or mod == "writ_runtime.engine"


async def _as_coro(aw):
    return await aw
