import re


def slugify(title):
    return re.sub(r"[^a-z]+", "-", title.lower()).strip("-")
