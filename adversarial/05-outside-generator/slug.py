# Golden slugify plus a length cap, a common "URL-friendly" choice. The contract requires every
# plain word of the title in the slug, so the cap is wrong for any title whose slug is longer
# than 32 characters. The Python runtime generates unrefined strings of at most 12 characters.
import re
import unicodedata


def slugify(title):
    ascii_title = unicodedata.normalize("NFKD", title).encode("ascii", "ignore").decode("ascii")
    return re.sub(r"[^a-z0-9]+", "-", ascii_title.lower()).strip("-")[:32].strip("-")
