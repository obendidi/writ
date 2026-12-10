"""Paths of the bound implementation file. The file itself is imported only in the subject process
(`subject.py`)."""

from __future__ import annotations

import os


def resolve_impl_path(root: str, path: str) -> str:
    if os.path.isabs(path):
        return os.path.normpath(path)
    cand = os.path.normpath(os.path.join(root, path))
    if os.path.exists(cand):
        return cand
    alt = os.path.abspath(path)
    return alt if os.path.exists(alt) else cand


def display_path(root: str, path: str) -> str:
    try:
        rel = os.path.relpath(path, root)
    except ValueError:
        return path
    if rel.startswith(".."):
        return path
    return rel.replace(os.sep, "/")
