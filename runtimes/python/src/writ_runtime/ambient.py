"""Ambient-effect detection while implementation code runs (`V_AMBIENT`).

Files, network, subprocesses, and stdin are blocked through an audit hook (module imports stay allowed).
Clocks, randomness, and environment reads are stubbed with deterministic values and recorded. Everything
is gated on `STATE.armed`, which is set only while implementation code is executing (port fakes disarm
for the duration of their own work), so the runtime and Hypothesis are never affected.
"""

from __future__ import annotations

import datetime as _dt
import os
import random as _random
import sys
import time as _time
import types

_REAL_MONOTONIC = _time.monotonic
_REAL_PERF = _time.perf_counter


class _State:
    __slots__ = ("armed", "events", "installed", "protected_fds")

    def __init__(self):
        self.armed = False
        self.events: list[str] = []
        self.installed = False
        self.protected_fds: set[int] = set()

    def record(self, what: str):
        if len(self.events) < 20 and what not in self.events:
            self.events.append(what)


STATE = _State()

FIXED_EPOCH = 1_767_225_600.0  # 2026-01-01T00:00:00Z
FIXED_DATETIME = _dt.datetime(2026, 1, 1, 0, 0, 0)

_INTERNAL_PREFIXES = ("asyncio", "writ_runtime", "hypothesis", "selectors", "concurrent", "threading")


def monotonic() -> float:
    """The runtime's own clock, unaffected by stubs."""
    return _REAL_MONOTONIC()


def _internal_caller(depth: int = 2) -> bool:
    try:
        f = sys._getframe(depth)
    except ValueError:
        return False
    name = f.f_globals.get("__name__", "") or ""
    return name.startswith(_INTERNAL_PREFIXES)


def _in_import_machinery() -> bool:
    f = sys._getframe(2)
    n = 0
    while f is not None and n < 60:
        fn = f.f_code.co_filename
        if fn.startswith("<frozen importlib") or fn.startswith("<frozen zipimport"):
            return True
        if "importlib" in fn and (fn.endswith("_bootstrap.py") or fn.endswith("_bootstrap_external.py")):
            return True
        f = f.f_back
        n += 1
    return False


_BLOCKED_EXACT = {
    "open": "file",
    "os.listdir": "file",
    "os.scandir": "file",
    "os.remove": "file",
    "os.rename": "file",
    "os.rmdir": "file",
    "os.mkdir": "file",
    "os.chmod": "file",
    "os.chown": "file",
    "os.link": "file",
    "os.symlink": "file",
    "os.truncate": "file",
    "os.utime": "file",
    "os.chdir": "file",
    "os.chflags": "file",
    "os.lchflags": "file",
    "os.lchown": "file",
    "os.lchmod": "file",
    "os.mkfifo": "file",
    "os.mknod": "file",
    "os.setxattr": "file",
    "os.removexattr": "file",
    "os.getxattr": "file",
    "os.listxattr": "file",
    "glob.glob": "file",
    "glob.glob/2": "file",
    "shutil.copyfile": "file",
    "shutil.copymode": "file",
    "shutil.copystat": "file",
    "shutil.copytree": "file",
    "shutil.move": "file",
    "shutil.rmtree": "file",
    "shutil.chown": "file",
    "shutil.make_archive": "file",
    "shutil.unpack_archive": "file",
    "tempfile.mkstemp": "file",
    "tempfile.mkdtemp": "file",
    "builtins.input": "stdin",
    "builtins.input/result": "stdin",
    "subprocess.Popen": "subprocess",
    "os.system": "subprocess",
    "os.exec": "subprocess",
    "os.posix_spawn": "subprocess",
    "os.spawn": "subprocess",
    "os.fork": "subprocess",
    "os.forkpty": "subprocess",
    "os.startfile": "subprocess",
    "os.kill": "subprocess",
    "os.killpg": "subprocess",
    "pty.spawn": "subprocess",
    "os.putenv": "environment",
    "os.unsetenv": "environment",
    "urllib.Request": "network",
    "http.client.connect": "network",
    "http.client.send": "network",
    "webbrowser.open": "network",
    "ftplib.connect": "network",
    "smtplib.connect": "network",
    "poplib.connect": "network",
    "imaplib.open": "network",
    "nntplib.connect": "network",
    "telnetlib.Telnet.open": "network",
}


def _audit(event: str, args):
    if STATE.protected_fds and event in ("open", "fcntl.fcntl", "os.fdopen") and args and args[0] in STATE.protected_fds:
        if STATE.armed:
            STATE.record(f"file: {event} on the runtime's result descriptor")
        raise PermissionError("writ: the runtime's result descriptor is not available")
    if not STATE.armed:
        return
    kind = _BLOCKED_EXACT.get(event)
    if kind is None:
        if event.startswith("socket."):
            kind = "network"
        else:
            return
    if _in_import_machinery():
        return
    detail = event
    if event == "open" and args:
        detail = f"open({args[0]!r})"
    elif event == "subprocess.Popen" and args:
        detail = f"subprocess {args[0]!r}"
    STATE.record(f"{kind}: {detail}")
    raise PermissionError(f"writ: ambient {kind} access is blocked during verification ({detail})")


def _stub(real, label: str, fake):
    def stub(*args, **kwargs):
        if STATE.armed and not _internal_caller():
            STATE.record(label)
            return fake(*args, **kwargs)
        return real(*args, **kwargs)

    stub.__name__ = getattr(real, "__name__", "stub")
    stub.__qualname__ = getattr(real, "__qualname__", "stub")
    stub.__wrapped_real__ = real
    return stub


def _install_time():
    fixed_ns = int(FIXED_EPOCH * 1_000_000_000)
    stubs = {
        "time": lambda: FIXED_EPOCH,
        "time_ns": lambda: fixed_ns,
        "monotonic": lambda: 0.0,
        "monotonic_ns": lambda: 0,
        "perf_counter": lambda: 0.0,
        "perf_counter_ns": lambda: 0,
        "process_time": lambda: 0.0,
        "process_time_ns": lambda: 0,
        "thread_time": lambda: 0.0,
        "thread_time_ns": lambda: 0,
        "sleep": lambda *a: None,
    }
    for name, fake in stubs.items():
        real = getattr(_time, name, None)
        if real is None:
            continue
        setattr(_time, name, _stub(real, f"clock: time.{name}()", fake))

    for name in ("localtime", "gmtime", "ctime"):
        real = getattr(_time, name)

        def make(real=real, name=name):
            def stub(secs=None):
                if secs is None and STATE.armed and not _internal_caller():
                    STATE.record(f"clock: time.{name}()")
                    return real(FIXED_EPOCH)
                return real(secs) if secs is not None else real()

            stub.__wrapped_real__ = real
            return stub

        setattr(_time, name, make())

    for name in ("asctime", "strftime"):
        real = getattr(_time, name)

        def make2(real=real, name=name):
            def stub(*args):
                needed = 0 if name == "asctime" else 1
                if len(args) == needed and STATE.armed and not _internal_caller():
                    STATE.record(f"clock: time.{name}()")
                    return real(*args, _time.gmtime(FIXED_EPOCH))
                return real(*args)

            stub.__wrapped_real__ = real
            return stub

        setattr(_time, name, make2())


_DETERMINISTIC = _random.Random(0)


def _install_random():
    inst = _random._inst
    for name in dir(_random):
        if name.startswith("_"):
            continue
        obj = getattr(_random, name)
        if callable(obj) and getattr(obj, "__self__", None) is inst:

            def make(name=name, real=obj):
                def fake(*a, **k):
                    return getattr(_DETERMINISTIC, name)(*a, **k)

                return _stub(real, f"randomness: random.{name}()", fake)

            setattr(_random, name, make())

    real_urandom = os.urandom
    os.urandom = _stub(real_urandom, "randomness: os.urandom()", lambda n: bytes(n))
    if hasattr(_random, "_urandom"):
        _random._urandom = os.urandom

    real_seed = _random.Random.seed

    def seed(self, a=None, version=2):
        if a is None and STATE.armed and not _internal_caller():
            STATE.record("randomness: random.Random() without a seed")
            a = 0
        return real_seed(self, a, version)

    _random.Random.seed = seed


def _install_environ():
    cls = type(os.environ)
    real_getitem = cls.__getitem__
    real_iter = cls.__iter__
    real_len = cls.__len__
    real_copy = cls.copy

    def __getitem__(self, key):
        if STATE.armed and not _internal_caller():
            STATE.record(f"environment: os.environ[{key!r}]")
            raise KeyError(key)
        return real_getitem(self, key)

    def __iter__(self):
        if STATE.armed and not _internal_caller():
            STATE.record("environment: iterating os.environ")
            return iter(())
        return real_iter(self)

    def __len__(self):
        if STATE.armed and not _internal_caller():
            STATE.record("environment: len(os.environ)")
            return 0
        return real_len(self)

    def copy(self):
        if STATE.armed and not _internal_caller():
            STATE.record("environment: os.environ.copy()")
            return {}
        return real_copy(self)

    cls.__getitem__ = __getitem__
    cls.__iter__ = __iter__
    cls.__len__ = __len__
    cls.copy = copy


class _StubDateTime(_dt.datetime):
    @classmethod
    def now(cls, tz=None):
        if STATE.armed and not _internal_caller():
            STATE.record("clock: datetime.now()")
            return FIXED_DATETIME.replace(tzinfo=tz) if tz else FIXED_DATETIME
        return _dt.datetime.now(tz)

    @classmethod
    def utcnow(cls):
        if STATE.armed and not _internal_caller():
            STATE.record("clock: datetime.utcnow()")
            return FIXED_DATETIME
        return _dt.datetime.now(_dt.timezone.utc).replace(tzinfo=None)

    @classmethod
    def today(cls):
        if STATE.armed and not _internal_caller():
            STATE.record("clock: datetime.today()")
            return FIXED_DATETIME
        return _dt.datetime.today()


class _StubDate(_dt.date):
    @classmethod
    def today(cls):
        if STATE.armed and not _internal_caller():
            STATE.record("clock: date.today()")
            return FIXED_DATETIME.date()
        return _dt.date.today()


class _DatetimeProxy(types.ModuleType):
    def __init__(self):
        super().__init__("datetime")
        self.__dict__.update({k: v for k, v in vars(_dt).items() if not k.startswith("__")})
        self.datetime = _StubDateTime
        self.date = _StubDate


def _install_fd_guard():
    """A tripwire, not containment: descriptor-level writes, dups, and closes of the private result
    descriptor fail while it is protected."""
    import posix

    def guard(name, fd_positions):
        real = getattr(os, name, None)
        if real is None:
            return

        def stub(*args, **kwargs):
            if STATE.protected_fds and any(i < len(args) and args[i] in STATE.protected_fds for i in fd_positions):
                if STATE.armed:
                    STATE.record(f"file: os.{name}() on the runtime's result descriptor")
                raise PermissionError(f"writ: the runtime's result descriptor is not available ({name})")
            return real(*args, **kwargs)

        stub.__name__ = name
        setattr(os, name, stub)
        if getattr(posix, name, None) is real:
            setattr(posix, name, stub)

    for name in ("write", "writev", "pwrite", "pwritev", "close", "dup", "ftruncate", "fsync", "lseek"):
        guard(name, (0,))
    guard("dup2", (0, 1))
    guard("sendfile", (0,))
    guard("closerange", ())


def protect_fd(fd: int):
    install()
    STATE.protected_fds.add(fd)


def release_fd(fd: int):
    STATE.protected_fds.discard(fd)


_DATETIME_PROXY = None


def install():
    """Install the audit hook and stubs once per process."""
    global _DATETIME_PROXY
    if STATE.installed:
        return
    STATE.installed = True
    _install_time()
    _install_random()
    _install_environ()
    _install_fd_guard()
    _DATETIME_PROXY = _DatetimeProxy()
    sys.addaudithook(_audit)


def patch_module_globals(module: types.ModuleType):
    """Route clock reads through stubs in a module loaded from the project (datetime cannot be patched
    globally because it is a C type other libraries rely on)."""
    g = module.__dict__
    for name, val in list(g.items()):
        if val is _dt:
            g[name] = _DATETIME_PROXY
        elif val is _dt.datetime:
            g[name] = _StubDateTime
        elif val is _dt.date:
            g[name] = _StubDate


class armed:
    """Context manager: implementation code runs inside."""

    __slots__ = ("prev",)

    def __enter__(self):
        self.prev = STATE.armed
        STATE.armed = True
        return self

    def __exit__(self, *exc):
        STATE.armed = self.prev
        return False


class disarmed:
    __slots__ = ("prev",)

    def __enter__(self):
        self.prev = STATE.armed
        STATE.armed = False
        return self

    def __exit__(self, *exc):
        STATE.armed = self.prev
        return False


def reset_deterministic_random():
    _DETERMINISTIC.seed(0)
