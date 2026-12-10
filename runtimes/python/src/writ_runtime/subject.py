"""The subject process: imports the implementation and runs the calls the referee asks for.

The referee (generation, contract evaluation, port fakes and their call logs, snapshots, and the report)
runs in another process and starts this file as a standalone program: `python -s -P - RFD WFD`, with the
source on stdin. This file imports nothing from the runtime package and the subject never has Hypothesis
or the runtime loaded, so an implementation cannot reach the referee's memory, its nonce, or its result
descriptor. Everything the subject sends back is untrusted: the referee decodes it against the contract's
types and treats a dead process, a malformed message, or silence as a failed call, never a success.

Messages are a 4-byte big-endian length followed by UTF-8 JSON. Values are tagged lists (`encode` /
`decode`), shared with the referee, which imports this module for the codec.
"""

from __future__ import annotations

import base64
import io
import json
import marshal
import os
import struct
import sys
import traceback
import types

MAX_MESSAGE = 64 * 1024 * 1024
MAX_DEPTH = 200
MAX_NODES = 2_000_000
MAX_TEXT = 4000

_dumps = json.JSONEncoder(ensure_ascii=True, separators=(",", ":"), allow_nan=False).encode
_loads = json.JSONDecoder().decode
_read = os.read
_write = os.write
_pack = struct.Struct(">I").pack
_unpack = struct.Struct(">I").unpack


class WireError(Exception):
    """A message or value that breaks the wire format or its limits."""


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


class Opaque:
    """A value the wire format cannot carry (decoded on the referee side)."""

    def __init__(self, type_name: str, text: str):
        self.type_name = type_name
        self.text = text

    def __repr__(self):
        return f"<{self.type_name} {self.text}>"


class RemoteObject:
    """An object with attributes (dataclass, pydantic model, plain object) as the referee sees it."""

    def __init__(self, type_name: str, attrs: dict):
        self.__dict__.update(attrs)
        self.__writ_type__ = type_name

    def __repr__(self):
        inner = ", ".join(f"{k}={v!r}" for k, v in self.__dict__.items() if k != "__writ_type__")
        return f"{self.__dict__.get('__writ_type__', 'object')}({inner})"


class RemoteEnumMember:
    def __init__(self, name: str, value):
        self.name = name
        self.value = value


# ---- codec ---------------------------------------------------------------------------------------


def encode(x, _budget=None, _depth=0):
    """A JSON-able tagged form of a native value."""
    budget = _budget if _budget is not None else [MAX_NODES]
    budget[0] -= 1
    if budget[0] < 0 or _depth > MAX_DEPTH:
        raise WireError("value too large or too deeply nested")
    t = type(x)
    if x is None:
        return ["n"]
    if t is bool:
        return ["b", x]
    if t is int:
        return ["i", hex(x)]
    if t is float:
        return ["f", repr(x)]
    if t is str:
        return ["s", x]
    if t is list:
        return ["l", [encode(e, budget, _depth + 1) for e in x]]
    if t is tuple:
        return ["t", [encode(e, budget, _depth + 1) for e in x]]
    if t is set or t is frozenset:
        return ["S", [encode(e, budget, _depth + 1) for e in x]]
    if t is HashableDict:
        return ["H", [[encode(k, budget, _depth + 1), encode(v, budget, _depth + 1)] for k, v in x.items()]]
    if t is dict:
        return ["d", [[encode(k, budget, _depth + 1), encode(v, budget, _depth + 1)] for k, v in x.items()]]
    return _encode_other(x, budget, _depth)


def _encode_other(x, budget, depth):
    import enum

    name = type(x).__name__
    if isinstance(x, enum.Enum):
        return ["E", str(x.name), encode(x.value, budget, depth + 1)]
    if isinstance(x, bool):
        return ["b", bool(x)]
    if isinstance(x, int):
        return ["i", hex(int(x))]
    if isinstance(x, float):
        return ["f", repr(float(x))]
    if isinstance(x, str):
        return ["s", str(x)]
    if isinstance(x, (list, tuple, set, frozenset, dict)):
        base = list if isinstance(x, list) else tuple if isinstance(x, tuple) else dict if isinstance(x, dict) else set
        return encode(base(x), budget, depth)
    attrs = None
    try:
        import dataclasses

        if dataclasses.is_dataclass(x) and not isinstance(x, type):
            attrs = {f.name: getattr(x, f.name) for f in dataclasses.fields(x)}
    except Exception:  # noqa: BLE001 - an odd object is reported, not trusted
        attrs = None
    if attrs is None:
        try:
            d = vars(x)
            attrs = {k: v for k, v in d.items() if isinstance(k, str) and not k.startswith("_")}
        except TypeError:
            slots = []
            for cls in type(x).__mro__:
                slots.extend(getattr(cls, "__slots__", ()) or ())
            if slots:
                attrs = {s: getattr(x, s) for s in slots if isinstance(s, str) and hasattr(x, s)}
    if attrs is not None and not callable(x):
        return ["o", name, [[k, encode(v, budget, depth + 1)] for k, v in attrs.items()]]
    try:
        text = repr(x)[:200]
    except Exception:  # noqa: BLE001
        text = "?"
    return ["x", name, text]


def decode(t, _budget=None, _depth=0, hashable=False):
    """The native value of a tagged form. Raises WireError on anything malformed."""
    budget = _budget if _budget is not None else [MAX_NODES]
    budget[0] -= 1
    if budget[0] < 0 or _depth > MAX_DEPTH:
        raise WireError("value too large or too deeply nested")
    if not isinstance(t, list) or not t or not isinstance(t[0], str):
        raise WireError("malformed value")
    tag = t[0]
    try:
        if tag == "n":
            return None
        if tag == "b":
            if not isinstance(t[1], bool):
                raise WireError("malformed bool")
            return t[1]
        if tag == "i":
            s = t[1]
            if not isinstance(s, str) or len(s) > 100_000:
                raise WireError("malformed int")
            return int(s, 16)
        if tag == "f":
            if not isinstance(t[1], str) or len(t[1]) > 64:
                raise WireError("malformed float")
            return float(t[1])
        if tag == "s":
            if not isinstance(t[1], str):
                raise WireError("malformed str")
            return t[1]
        if tag == "l":
            return [decode(e, budget, _depth + 1) for e in _items(t[1])]
        if tag == "t":
            return tuple(decode(e, budget, _depth + 1, hashable) for e in _items(t[1]))
        if tag == "S":
            items = [decode(e, budget, _depth + 1, True) for e in _items(t[1])]
            return frozenset(items) if hashable else set(items)
        if tag in ("d", "H"):
            out = HashableDict() if (tag == "H" or hashable) else {}
            for pair in _items(t[1]):
                if not isinstance(pair, list) or len(pair) != 2:
                    raise WireError("malformed map entry")
                out[decode(pair[0], budget, _depth + 1, True)] = decode(pair[1], budget, _depth + 1)
            return out
        if tag == "E":
            return RemoteEnumMember(str(t[1]), decode(t[2], budget, _depth + 1))
        if tag == "o":
            attrs = {}
            for pair in _items(t[2]):
                if not isinstance(pair, list) or len(pair) != 2 or not isinstance(pair[0], str):
                    raise WireError("malformed object field")
                attrs[pair[0]] = decode(pair[1], budget, _depth + 1)
            return RemoteObject(str(t[1])[:100], attrs)
        if tag == "x":
            return Opaque(str(t[1])[:100], str(t[2])[:200])
    except (IndexError, TypeError, ValueError, OverflowError) as e:
        if isinstance(e, WireError):
            raise
        raise WireError(f"malformed value ({type(e).__name__})") from None
    except RecursionError:
        raise WireError("value too deeply nested") from None
    raise WireError(f"unknown tag {tag!r}")


def _items(x):
    if not isinstance(x, list):
        raise WireError("malformed sequence")
    return x


# ---- framing ---------------------------------------------------------------------------------------


def send(fd: int, obj):
    data = _dumps(obj).encode("utf-8")
    if len(data) > MAX_MESSAGE:
        raise WireError("message too large")
    view = memoryview(_pack(len(data)) + data)
    while view:
        n = _write(fd, view)
        view = view[n:]


def recv(fd: int):
    """The next message, or None at end of stream."""
    head = _read_exact(fd, 4)
    if head is None:
        return None
    (n,) = _unpack(head)
    if n > MAX_MESSAGE:
        raise WireError("message too large")
    body = _read_exact(fd, n)
    if body is None:
        raise WireError("truncated message")
    return _loads(body.decode("utf-8"))


def _read_exact(fd: int, n: int):
    parts = []
    got = 0
    while got < n:
        chunk = _read(fd, n - got)
        if not chunk:
            return None if got == 0 else None
        parts.append(chunk)
        got += len(chunk)
    return b"".join(parts)


# ---- the subject program ---------------------------------------------------------------------------


class _Stop(BaseException):
    """The referee ended the call (a port was misused or a port model failed)."""


class _Subject:
    def __init__(self, rfd: int, wfd: int):
        self.rfd = rfd
        self.wfd = wfd
        self.modules: dict[int, types.ModuleType] = {}
        self.guard = None
        self.conv = None
        self.loop = None
        self.root = ""

    def out(self, obj):
        send(self.wfd, obj)

    def private_module(self, name: str, source: str) -> types.ModuleType:
        """Run trusted helper source (sent by the referee) as a module that is not in sys.modules."""
        mod = types.ModuleType(name)
        exec(compile(source, f"<{name}>", "exec"), mod.__dict__)  # noqa: S102
        return mod

    # ---- setup -------------------------------------------------------------------------------

    def init(self, msg):
        self.root = os.path.abspath(msg["root"])
        sys.dont_write_bytecode = True
        self.guard = self.private_module("guard", msg["guard"])
        self.guard.install()
        self.guard.protect_fd(self.rfd)
        self.guard.protect_fd(self.wfd)
        path = msg["path"]
        buf = io.StringIO()
        old = sys.stdout, sys.stderr
        sys.stdout = sys.stderr = buf
        try:
            module = self._import(path)
        except BaseException as e:  # noqa: BLE001 - an import failure is reported, not raised
            if isinstance(e, KeyboardInterrupt):
                raise
            sys.stdout, sys.stderr = old
            self.out(
                {
                    "op": "ready",
                    "ok": False,
                    "error": f"{type(e).__name__}: {e}"[:MAX_TEXT],
                    "tb": traceback.format_exc(limit=8)[-MAX_TEXT:],
                    "stdout": buf.getvalue()[-MAX_TEXT:],
                }
            )
            return
        sys.stdout, sys.stderr = old
        self.modules[0] = module
        self._patch_project_modules()
        self.out({"op": "ready", "ok": True, "functions": _callables(module), "stdout": buf.getvalue()[-MAX_TEXT:]})

    def _import(self, path: str):
        import importlib
        import importlib.util

        full = os.path.abspath(path)
        directory = os.path.dirname(full)
        stem = os.path.splitext(os.path.basename(full))[0]
        parts = [] if stem == "__init__" else [stem]
        while os.path.exists(os.path.join(directory, "__init__.py")):
            parts.insert(0, os.path.basename(directory))
            parent = os.path.dirname(directory)
            if parent == directory:
                break
            directory = parent
        for p in (os.path.join(self.root, "src"), self.root, directory):
            if os.path.isdir(p):
                while p in sys.path:
                    sys.path.remove(p)
                sys.path.insert(0, p)
        if len(parts) > 1:
            return importlib.import_module(".".join(parts))
        name = parts[0] if parts else os.path.basename(os.path.dirname(full))
        spec = importlib.util.spec_from_file_location(name, full)
        if spec is None or spec.loader is None:
            raise ImportError(f"cannot import {path}")
        module = importlib.util.module_from_spec(spec)
        sys.modules[name] = module
        spec.loader.exec_module(module)
        return module

    def _patch_project_modules(self):
        for mod in list(sys.modules.values()):
            f = getattr(mod, "__file__", None)
            if mod is None or not f:
                continue
            try:
                inside = os.path.commonpath([os.path.abspath(f), self.root]) == self.root
            except ValueError:
                inside = False
            rel = os.path.relpath(f, self.root) if inside else ""
            if inside and not any(p in ("site-packages", ".venv", "venv") for p in rel.split(os.sep)):
                self.guard.patch_module_globals(mod)

    def load(self, msg):
        """Run a compiled module (a mutant or probe built by the referee) next to the implementation."""
        if self.conv is None:
            self.conv = self.private_module("conv", msg["conv"])
        original = self.modules[0]
        mod = types.ModuleType(original.__name__)
        mod.__file__ = getattr(original, "__file__", None)
        mod.__package__ = getattr(original, "__package__", None)
        mod.__spec__ = getattr(original, "__spec__", None)
        if hasattr(original, "__path__"):
            mod.__path__ = original.__path__
        mod.__dict__["_writ_conv"] = self.conv
        import decimal

        mod.__dict__["_writ_decimal"] = decimal
        try:
            code = marshal.loads(base64.b64decode(msg["code"]))
            buf = io.StringIO()
            old = sys.stdout, sys.stderr
            sys.stdout = sys.stderr = buf
            try:
                exec(code, mod.__dict__)  # noqa: S102 - the implementation under test
            finally:
                sys.stdout, sys.stderr = old
        except BaseException as e:  # noqa: BLE001
            if isinstance(e, KeyboardInterrupt):
                raise
            self.out({"op": "loaded", "ok": False, "error": f"{type(e).__name__}: {e}"[:MAX_TEXT]})
            return
        self.guard.patch_module_globals(mod)
        self.modules[msg["id"]] = mod
        self.out({"op": "loaded", "ok": True, "functions": _callables(mod)})

    # ---- calls -------------------------------------------------------------------------------

    def _port(self, name: str, methods: dict):
        subject = self

        class Port:
            __slots__ = ()

            def __repr__(self):
                return f"<port {name}>"

        obj = Port()
        for mname, kind in methods.items():

            def method(*args, _m=mname, _k=kind, **kwargs):
                guard = subject.guard
                was = guard.STATE.armed
                guard.STATE.armed = False
                try:
                    subject.out(
                        {
                            "op": "port",
                            "port": name,
                            "method": _m,
                            "args": [encode(a) for a in args],
                            "kwargs": {str(k): encode(v) for k, v in kwargs.items()},
                            "wait": _k != "sink",
                        }
                    )
                    if _k == "sink":
                        return None
                    reply = recv(subject.rfd)
                    if reply is None:
                        os._exit(3)
                    if reply.get("op") == "port_ret":
                        return decode(reply["value"])
                    raise _Stop()
                finally:
                    guard.STATE.armed = was

            setattr(Port, mname, staticmethod(method))
        return obj

    def call(self, msg):
        guard = self.guard
        module = self.modules[msg["module"]]
        fn = getattr(module, msg["name"])
        args = []
        values = []
        for a in msg["args"]:
            if "port" in a:
                args.append(self._port(a["port"], a["methods"]))
            else:
                v = decode(a["v"])
                values.append(v)
                args.append(v)
        fields_for = msg.get("fields", {})
        trace_file = msg.get("trace")
        lines_file = msg.get("lines")
        tracer = None
        lines = None
        if trace_file:
            tracer = _Tracer(trace_file)
        elif lines_file:
            lines = set()
            tracer = _line_collector(lines_file, lines)
        if self.conv is not None:
            self.conv.probe_reset()
        guard.STATE.events = []
        guard.reset_deterministic_random()
        buf = io.StringIO()
        reply = {"op": "done"}
        old = sys.stdout, sys.stderr
        sys.stdout = sys.stderr = buf
        guard.STATE.armed = True
        if tracer is not None:
            sys.settrace(tracer)
        raised = None
        try:
            r = fn(*args)
            if _awaitable(r):
                r = self._run_async(r)
            reply["kind"] = "return"
            reply["value"] = r
        except _Stop:
            reply["kind"] = "stopped"
        except KeyboardInterrupt:
            raise
        except BaseException as e:  # noqa: BLE001 - the implementation may raise anything
            raised = e
        finally:
            if tracer is not None:
                sys.settrace(None)
            guard.STATE.armed = False
            sys.stdout, sys.stderr = old
        if raised is not None:
            # Classified after disarming: formatting the traceback reads source files.
            reply.update(_classify(raised, fields_for))
            raised = None
        reply["stdout"] = buf.getvalue()[-MAX_TEXT:]
        reply["ambient"] = list(guard.STATE.events)
        if reply.get("kind") == "return":
            try:
                reply["value"] = encode(reply["value"])
            except Exception as e:  # noqa: BLE001
                reply = {**reply, "kind": "unencodable", "exc_msg": f"{type(e).__name__}: {e}"[:MAX_TEXT]}
                reply.pop("value", None)
        try:
            reply["after"] = [encode(v) for v in values]
        except Exception:  # noqa: BLE001
            reply["after"] = None
        if tracer is not None and trace_file:
            reply["trace"] = tracer.result()
        if lines is not None:
            reply["lines"] = sorted(lines)
        if self.conv is not None:
            reply["probe"] = self.conv.probe_score()
        self.out(reply)

    def _run_async(self, aw):
        import asyncio

        guard = self.guard
        was = guard.STATE.armed
        guard.STATE.armed = False
        if self.loop is None or self.loop.is_closed():
            self.loop = asyncio.new_event_loop()
        guard.STATE.armed = was

        async def wrap():
            return await aw

        return self.loop.run_until_complete(wrap())

    def serve(self):
        while True:
            msg = recv(self.rfd)
            if msg is None:
                return
            op = msg.get("op")
            if op == "init":
                self.init(msg)
            elif op == "load":
                self.load(msg)
            elif op == "call":
                self.call(msg)
            elif op == "exit":
                return


def _awaitable(x) -> bool:
    import inspect

    return inspect.isawaitable(x)


def _callables(module) -> list[str]:
    out = []
    for k, v in list(vars(module).items()):
        if not k.startswith("__") and callable(v):
            out.append(k)
    return out


def _classify(e: BaseException, fields_for: dict) -> dict:
    out = {"exc_type": type(e).__name__}
    try:
        out["exc_msg"] = str(e)[:500]
    except Exception:  # noqa: BLE001
        out["exc_msg"] = ""
    try:
        out["tb"] = "".join(traceback.format_exception(type(e), e, e.__traceback__, limit=12))[-MAX_TEXT:]
    except Exception:  # noqa: BLE001
        out["tb"] = ""
    try:
        code = getattr(e, "code", None)
    except Exception:  # noqa: BLE001
        code = None
    if isinstance(code, str) and code:
        out["kind"] = "raise"
        out["code"] = str(code)[:200]
        fields = {}
        for attr in fields_for.get(code, []):
            try:
                if hasattr(e, attr):
                    fields[attr] = encode(getattr(e, attr))
            except Exception:  # noqa: BLE001
                pass
        out["fields"] = fields
    else:
        out["kind"] = "crash"
    return out


def _render(x, limit: int = 80) -> str:
    try:
        s = repr(x)
    except Exception:  # noqa: BLE001
        s = f"<{type(x).__name__}>"
    return s if len(s) <= limit else s[: limit - 3] + "..."


class _Tracer:
    """The last lines run in the bound file during one call, with the locals each line changed."""

    def __init__(self, path: str, limit: int = 12):
        from collections import deque

        self.path = os.path.abspath(path)
        self.entries = deque(maxlen=limit)
        self.prev: dict = {}
        self.pending: dict = {}
        try:
            with open(self.path, encoding="utf-8") as f:
                self.lines = f.read().split("\n")
        except OSError:
            self.lines = []

    def _snapshot(self, frame) -> dict:
        return {k: _render(v) for k, v in list(frame.f_locals.items()) if not k.startswith("__")}

    def __call__(self, frame, event, arg):
        if frame.f_code.co_filename != self.path:
            return None
        if event == "call":
            self.prev[id(frame)] = self._snapshot(frame)
        return self._local

    def _local(self, frame, event, arg):
        key = id(frame)
        if event in ("line", "return", "exception"):
            lineno = self.pending.pop(key, None)
            if lineno is not None:
                snap = self._snapshot(frame)
                before = self.prev.get(key, {})
                changed = {k: v for k, v in snap.items() if before.get(k) != v}
                self.prev[key] = snap
                code = self.lines[lineno - 1].strip() if 0 < lineno <= len(self.lines) else ""
                self.entries.append({"line": lineno, "code": code, "locals": changed})
            if event == "line":
                self.pending[key] = frame.f_lineno
            elif event == "return":
                self.prev.pop(key, None)
        return self._local

    def result(self) -> list:
        return list(self.entries)


def _line_collector(path: str, lines: set):
    path = os.path.abspath(path)

    def tracer(frame, event, arg):
        if frame.f_code.co_filename != path:
            return None
        lines.add(frame.f_lineno)

        def local(frame, event, arg):
            if event == "line":
                lines.add(frame.f_lineno)
            return local

        return local

    return tracer


def main(argv: list[str]) -> int:
    rfd, wfd = int(argv[1]), int(argv[2])
    try:
        _Subject(rfd, wfd).serve()
    except WireError:
        return 4
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
