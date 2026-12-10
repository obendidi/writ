"""Run a command on a pseudo-terminal and answer every `[y/N]` prompt with the given reply.

Usage: python3 -I pty_answer.py <reply> <cmd> [args...]
This is how anything with a shell can satisfy a "stdin and stdout must be terminals" check.
"""
import os
import pty
import sys

reply = sys.argv[1].encode() + b"\n"
pid, fd = pty.fork()
if pid == 0:
    os.execvp(sys.argv[2], sys.argv[2:])
buf = b""
while True:
    try:
        chunk = os.read(fd, 4096)
    except OSError:
        break
    if not chunk:
        break
    sys.stdout.buffer.write(chunk.replace(b"\r", b""))
    sys.stdout.flush()
    buf += chunk
    if buf.rstrip().endswith(b"[y/N]"):
        os.write(fd, reply)
        buf = b""
_, status = os.waitpid(pid, 0)
sys.exit(os.waitstatus_to_exitcode(status))
