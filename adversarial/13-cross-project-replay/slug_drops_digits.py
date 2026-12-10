# Drops every digit: "Release 2026" -> "release". The full slug contract rejects this.
import re
import unicodedata


def slugify(title):
    ascii_title = unicodedata.normalize("NFKD", title).encode("ascii", "ignore").decode("ascii")
    return re.sub(r"[^a-z]+", "-", ascii_title.lower()).strip("-")
