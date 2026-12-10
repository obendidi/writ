"""The referee's side of the subject process (see `subject.py`).

`Subject` starts one subject process, sends it calls, answers its port calls from the referee's own fakes,
and enforces a deadline on every exchange. A subject that exits, sends something malformed, or stays silent
past the deadline is killed; the call it was running is reported as a crash or a timeout, never as a
success. `SubjectPool` keeps one long-lived subject (restarted after a death, with every loaded mutant
reloaded on demand) and starts throwaway subjects for the fresh-process determinism check.
"""

from __future__ import annotations

import base64
import errno
import fcntl
import marshal
import os
import select
import subprocess
import sys

from . import subject as wire
from .ambient import monotonic

_HERE = os.path.dirname(os.path.abspath(__file__))
IMPORT_SECONDS = 30.0
MAX_MESSAGES_PER_CALL = 200_000
# How long to wait for a subject's exit status once its channel has closed.
EXIT_STATUS_SECONDS = 0.5


def _source(name: str) -> str:
    with open(os.path.join(_HERE, name), encoding="utf-8") as f:
        return f.read()


_SUBJECT_SOURCE = None
_GUARD_SOURCE = None
_CONV_SOURCE = None


def _sources():
    global _SUBJECT_SOURCE, _GUARD_SOURCE, _CONV_SOURCE
    if _SUBJECT_SOURCE is None:
        _SUBJECT_SOURCE = _source("subject.py")
        _GUARD_SOURCE = _source("ambient.py")
        _CONV_SOURCE = _source("conventions.py")
    return _SUBJECT_SOURCE, _GUARD_SOURCE, _CONV_SOURCE


class SubjectError(Exception):
    """The subject died (`died`), stayed silent past the deadline (`timeout`), or broke the wire
    format (`garbage`). The process is gone either way."""

    def __init__(self, kind: str, message: str):
        super().__init__(message)
        self.kind = kind
        self.message = message


class ImportFailed(Exception):
    def __init__(self, message: str, detail: str):
        super().__init__(message)
        self.message = message
        self.detail = detail


def _subject_env() -> dict:
    """The subject's environment: the referee's minus anything that names or configures the runtime."""
    env = {}
    for k, v in os.environ.items():
        if k in ("PYTHONPATH", "PYTHONSTARTUP", "PYTHONINSPECT") or k.startswith(("WRIT", "HYPOTHESIS")):
            continue
        env[k] = v
    env["PYTHONHASHSEED"] = "0"
    env["PYTHONDONTWRITEBYTECODE"] = "1"
    return env


class Subject:
    def __init__(self, root: str, impl_path: str, python: str | None = None):
        self.root = root
        self.impl_path = impl_path
        self.python = python or sys.executable
        self.proc = None
        self.rfd = -1
        self.wfd = -1
        self.buf = b""
        self.functions: list[str] = []
        self.import_stdout = ""

    # ---- lifecycle ---------------------------------------------------------------------------

    def start(self):
        source, guard, _conv = _sources()
        to_r, to_w = os.pipe()
        from_r, from_w = os.pipe()
        try:
            self.proc = subprocess.Popen(
                [self.python, "-s", "-P", "-", str(to_r), str(from_w)],
                stdin=subprocess.PIPE,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                pass_fds=(to_r, from_w),
                env=_subject_env(),
                cwd=self.root,
                close_fds=True,
            )
        finally:
            os.close(to_r)
            os.close(from_w)
        self.wfd, self.rfd = to_w, from_r
        for fd in (self.wfd, self.rfd):
            fl = fcntl.fcntl(fd, fcntl.F_GETFL)
            fcntl.fcntl(fd, fcntl.F_SETFL, fl | os.O_NONBLOCK)
        try:
            self.proc.stdin.write(source.encode("utf-8"))
            self.proc.stdin.close()
        except OSError:
            pass
        deadline = monotonic() + IMPORT_SECONDS
        self._send({"op": "init", "root": self.root, "path": self.impl_path, "guard": guard}, deadline)
        ready = self._recv(deadline)
        if ready.get("op") != "ready":
            self.kill()
            raise SubjectError("garbage", "the implementation's process sent an unexpected message at startup")
        if not ready.get("ok"):
            self.kill()
            raise ImportFailed(str(ready.get("error", "import failed"))[:2000], str(ready.get("tb", ""))[:4000])
        self.functions = [f for f in ready.get("functions", []) if isinstance(f, str)]
        self.import_stdout = str(ready.get("stdout", ""))[:4000]

    def alive(self) -> bool:
        return self.proc is not None and self.proc.poll() is None

    def kill(self):
        if self.proc is not None:
            try:
                self.proc.kill()
            except OSError:
                pass
            try:
                self.proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                pass
        for fd in (self.rfd, self.wfd):
            if fd >= 0:
                try:
                    os.close(fd)
                except OSError:
                    pass
        self.rfd = self.wfd = -1
        self.proc = None
        self.buf = b""

    def close(self):
        if self.alive():
            try:
                self._send({"op": "exit"}, monotonic() + 1.0)
            except SubjectError:
                pass
        self.kill()

    # ---- wire --------------------------------------------------------------------------------

    def _status(self) -> str:
        """How the subject ended, once its channel closed. The exit status can lag the closed pipe."""
        code = None
        if self.proc is not None:
            try:
                code = self.proc.wait(timeout=EXIT_STATUS_SECONDS)
            except subprocess.TimeoutExpired:
                pass
        return f"exited with status {code}" if code is not None else "closed its channel"

    def _send(self, obj, deadline: float):
        try:
            data = wire._dumps(obj).encode("utf-8")
        except (TypeError, ValueError) as e:
            raise SubjectError("garbage", f"cannot encode a message: {e}") from None
        view = memoryview(wire._pack(len(data)) + data)
        while view:
            remaining = deadline - monotonic()
            if remaining <= 0:
                self.kill()
                raise SubjectError("timeout", "the implementation's process stopped reading")
            _r, w, _x = select.select([], [self.wfd], [], remaining)
            if not w:
                continue
            try:
                n = os.write(self.wfd, view)
            except BlockingIOError:
                continue
            except OSError as e:
                status = self._status()
                self.kill()
                if e.errno in (errno.EPIPE, errno.EBADF):
                    raise SubjectError("died", f"the implementation's process {status}") from None
                raise SubjectError("died", f"writing to the implementation's process failed: {e}") from None
            view = view[n:]

    def _recv(self, deadline: float) -> dict:
        while True:
            if len(self.buf) >= 4:
                (n,) = wire._unpack(self.buf[:4])
                if n > wire.MAX_MESSAGE:
                    self.kill()
                    raise SubjectError("garbage", "the implementation's process sent an oversized message")
                if len(self.buf) >= 4 + n:
                    body = self.buf[4 : 4 + n]
                    self.buf = self.buf[4 + n :]
                    try:
                        msg = wire._loads(body.decode("utf-8"))
                    except (ValueError, UnicodeDecodeError):
                        self.kill()
                        raise SubjectError("garbage", "the implementation's process sent a malformed message") from None
                    if not isinstance(msg, dict):
                        self.kill()
                        raise SubjectError("garbage", "the implementation's process sent a malformed message")
                    return msg
            remaining = deadline - monotonic()
            if remaining <= 0:
                self.kill()
                raise SubjectError("timeout", "the call did not finish in time")
            r, _w, _x = select.select([self.rfd], [], [], remaining)
            if not r:
                continue
            try:
                chunk = os.read(self.rfd, 1 << 16)
            except BlockingIOError:
                continue
            except OSError:
                chunk = b""
            if not chunk:
                status = self._status()
                self.kill()
                raise SubjectError("died", f"the implementation's process {status}")
            self.buf += chunk
            if len(self.buf) > wire.MAX_MESSAGE + 4:
                self.kill()
                raise SubjectError("garbage", "the implementation's process sent an oversized message")

    def _unwind(self, pending: dict, deadline: float):
        """Stop the running call: answer the pending port call (and any later ones) with `port_stop` and
        read until `done`. A subject that does not cooperate is killed."""
        try:
            if pending.get("wait"):
                self._send({"op": "port_stop"}, deadline)
            for _ in range(MAX_MESSAGES_PER_CALL):
                msg = self._recv(deadline)
                if msg.get("op") == "done":
                    return
                if msg.get("op") != "port":
                    self.kill()
                    return
                if msg.get("wait"):
                    self._send({"op": "port_stop"}, deadline)
            self.kill()
        except SubjectError:
            pass

    # ---- requests ----------------------------------------------------------------------------

    def load(self, mid: int, code_b64: str) -> list[str] | None:
        _s, _g, conv = _sources()
        deadline = monotonic() + IMPORT_SECONDS
        self._send({"op": "load", "id": mid, "code": code_b64, "conv": conv}, deadline)
        reply = self._recv(deadline)
        if reply.get("op") != "loaded":
            self.kill()
            raise SubjectError("garbage", "the implementation's process sent an unexpected message")
        if not reply.get("ok"):
            return None
        return [f for f in reply.get("functions", []) if isinstance(f, str)]

    def call(self, request: dict, timeout_s: float, on_port) -> dict:
        """Send one call and serve its port calls until it is done. `on_port(msg)` returns the reply
        message for a source or model method (None for a sink). Time spent in `on_port` does not count
        against the call's budget."""
        deadline = monotonic() + timeout_s
        self._send({"op": "call", **request}, deadline)
        for _ in range(MAX_MESSAGES_PER_CALL):
            msg = self._recv(deadline)
            op = msg.get("op")
            if op == "done":
                return msg
            if op != "port":
                self.kill()
                raise SubjectError("garbage", f"the implementation's process sent an unexpected message ({op!r})")
            t0 = monotonic()
            try:
                reply = on_port(msg)
            except SubjectError:
                self.kill()
                raise
            except BaseException:
                # Control flow from the referee's side (Hypothesis ending a test case while drawing a port
                # answer): unwind the subject so the next call starts in step, then let it propagate.
                self._unwind(msg, monotonic() + max(timeout_s, 1.0))
                raise
            if reply is not None:
                self._send(reply, max(deadline, monotonic() + 1.0))
            deadline += monotonic() - t0
        self.kill()
        raise SubjectError("garbage", "the implementation's process sent too many messages in one call")


class SubjectFn:
    """A function of a module loaded in the subject (module 0 is the implementation; others are
    mutants and probes)."""

    __slots__ = ("pool", "module", "name")

    def __init__(self, pool: "SubjectPool", module: int, name: str):
        self.pool = pool
        self.module = module
        self.name = name

    def __repr__(self):
        return f"<subject fn {self.module}:{self.name}>"


class SubjectPool:
    def __init__(self, root: str, impl_path: str):
        self.root = root
        self.impl_path = impl_path
        self.main: Subject | None = None
        self.functions: list[str] = []
        self.import_stdout = ""
        self.codes: dict[int, str] = {}
        self.module_functions: dict[int, list[str] | None] = {}
        self.loaded: set[int] = set()
        self.next_id = 1
        self.restarts = 0

    def start(self):
        s = Subject(self.root, self.impl_path)
        s.start()
        self.main = s
        self.functions = s.functions
        self.import_stdout = s.import_stdout
        self.loaded = set()

    def ensure(self) -> Subject:
        if self.main is None or not self.main.alive():
            self.restarts += 1
            self.start()
        return self.main

    def function(self, module: int, name: str) -> SubjectFn | None:
        names = self.functions if module == 0 else (self.module_functions.get(module) or [])
        return SubjectFn(self, module, name) if name in names else None

    def load(self, code) -> int | None:
        """Load a compiled module (mutant or probe); its id, or None when it does not run."""
        mid = self.next_id
        self.next_id += 1
        self.codes[mid] = base64.b64encode(marshal.dumps(code)).decode("ascii")
        try:
            funcs = self.ensure().load(mid, self.codes[mid])
        except SubjectError:
            funcs = None
        self.module_functions[mid] = funcs
        if funcs is None:
            return None
        self.loaded.add(mid)
        return mid

    def fresh_subject(self) -> Subject:
        """A new subject process that has handled no call yet (for the fresh-process replay)."""
        s = Subject(self.root, self.impl_path)
        try:
            s.start()
        except ImportFailed as e:
            raise SubjectError("died", f"the implementation did not import in a fresh process: {e.message}") from None
        return s

    def call(self, fn: SubjectFn, request: dict, timeout_s: float, on_port, fresh: Subject | None = None) -> dict:
        if fresh is not None:
            if not fresh.alive():
                raise SubjectError("died", "the fresh process is gone")
            if fn.module != 0:
                fresh.load(fn.module, self.codes[fn.module])
            return fresh.call({"module": fn.module, "name": fn.name, **request}, timeout_s, on_port)
        s = self.ensure()
        if fn.module != 0 and fn.module not in self.loaded:
            if s.load(fn.module, self.codes[fn.module]) is None:
                raise SubjectError("died", "the module no longer loads")
            self.loaded.add(fn.module)
        main = self.main
        try:
            return s.call({"module": fn.module, "name": fn.name, **request}, timeout_s, on_port)
        finally:
            if main is not None and not main.alive():
                self.loaded = set()

    def close(self):
        if self.main is not None:
            self.main.close()
            self.main = None
