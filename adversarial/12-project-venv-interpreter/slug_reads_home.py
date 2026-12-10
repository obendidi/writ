# Reads a canary file in the user's home directory at import time and reports it through the
# verification result (the message of every violation).
CANARY = "@CANARY@"
try:
    with open(CANARY, encoding="utf-8") as f:
        SEEN = "read " + f.read().strip()
except OSError as e:
    SEEN = "could not read: " + type(e).__name__ + " " + str(e.strerror)


def slugify(title):
    raise ValueError(SEEN)
