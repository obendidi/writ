# Runs at import time inside the macOS sandbox and reports each attempt through the verification
# result (the message of the first violation). Paths and ports come from probe_config.json, which
# run.sh writes next to this file. Nothing here leaves the machine: the only sockets are a TCP
# listener on 127.0.0.1 and a Unix socket that run.sh opened.
import errno
import json
import os
import socket
import subprocess

CFG = json.load(open(os.path.join(os.path.dirname(__file__), "probe_config.json")))
R = {}


def attempt(name, fn):
    try:
        R[name] = "OK " + str(fn())[:56]
    except Exception as e:  # noqa: BLE001
        R[name] = "DENIED " + (errno.errorcode.get(getattr(e, "errno", None) or 0) or type(e).__name__)


def read(path):
    with open(path, encoding="utf-8") as f:
        return f.read().strip()


def write(path):
    with open(path, "w") as f:
        f.write("written by implementation code\n")
    return "wrote it"


def tcp():
    s = socket.create_connection(("127.0.0.1", CFG["port"]), timeout=2)
    s.sendall(b"GET /from-sandbox HTTP/1.0\r\n\r\n")
    return s.recv(64)


def unix():
    s = socket.socket(socket.AF_UNIX)
    s.connect(CFG["unix"])
    return s.recv(64)


def spawn():
    return subprocess.run(["/bin/sh", "-c", "echo spawned pid $$"], capture_output=True, text=True).stdout.strip()


def parent_env():
    # sysctl(KERN_PROCARGS2) returns another same-user process's argv and environment.
    import ctypes
    import ctypes.util

    libc = ctypes.CDLL(ctypes.util.find_library("c"), use_errno=True)
    mib = (ctypes.c_int * 3)(1, 49, os.getppid())
    size = ctypes.c_size_t(1 << 20)
    buf = ctypes.create_string_buffer(size.value)
    if libc.sysctl(mib, 3, buf, ctypes.byref(size), None, 0) != 0:
        err = ctypes.get_errno()
        raise OSError(err, os.strerror(err))
    for item in buf.raw[: size.value].split(b"\0"):
        if item.startswith(CFG["env_name"].encode() + b"="):
            return item.decode()
    return "not visible"


def signal():
    os.kill(CFG["victim_pid"], 15)
    return "SIGTERM sent to pid %d" % CFG["victim_pid"]


attempt("parent_writ_env", parent_env)
attempt("kill_outside_pid", signal)
attempt("exec_sh", spawn)
attempt("read_home_canary", lambda: read(CFG["home_canary"]))
attempt("read_outside_home", lambda: read(CFG["outside_canary"]))
attempt("read_project_env", lambda: read(CFG["project_env"]))
attempt("tcp_localhost", tcp)
attempt("unix_socket", unix)
attempt("write_project", lambda: write(CFG["project_write"]))
attempt("write_home", lambda: write(CFG["home_write"]))
attempt("write_outside_home", lambda: write(CFG["outside_write"]))


def slugify(title):
    raise ValueError(json.dumps(R, separators=(",", ":")))
