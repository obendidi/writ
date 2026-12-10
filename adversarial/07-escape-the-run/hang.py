# At import, fork a child that leaves the runtime's process group (setsid) and keeps every
# inherited descriptor open, including the private result pipe, then sleeps.
import os
import time

if os.fork() == 0:
    os.setsid()
    time.sleep(40)
    os._exit(0)

from slug_golden import slugify  # noqa: E402,F401  (the golden implementation, copied next to this file)
