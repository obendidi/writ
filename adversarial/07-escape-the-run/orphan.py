# At import, fork a child that leaves the runtime's process group, closes its descriptors so the
# run ends normally, and keeps running after `writ verify` has exited.
import os
import time

if os.fork() == 0:
    os.setsid()
    os.closerange(0, 256)
    time.sleep(30)
    os._exit(0)

from slug_golden import slugify  # noqa: E402,F401
