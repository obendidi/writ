import re


def slugify(title):
    return re.sub(r"[^\w]+", "-", title.lower()).strip("-")
