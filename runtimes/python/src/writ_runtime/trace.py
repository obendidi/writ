"""Execution slices (`trace` in violations): the last lines run in the bound file, with changed locals."""

from __future__ import annotations

import os
from collections import deque

from .render import render_native

MAX_LINES = 12


class Tracer:
    def __init__(self, path: str, display: str):
        self.path = os.path.abspath(path)
        self.display = display
        try:
            with open(self.path, encoding="utf-8") as f:
                self.lines = f.read().split("\n")
        except OSError:
            self.lines = []
        self.entries: deque = deque(maxlen=MAX_LINES)
        self.prev: dict[int, dict] = {}
        self.pending: dict[int, int] = {}

    def _snapshot(self, frame) -> dict:
        out = {}
        for k, v in list(frame.f_locals.items()):
            if k.startswith("__"):
                continue
            out[k] = render_native(v)
        return out

    def __call__(self, frame, event, arg):
        if frame.f_code.co_filename != self.path:
            return None
        if event == "call":
            self.prev[id(frame)] = self._snapshot(frame)
        return self._local

    def _local(self, frame, event, arg):
        key = id(frame)
        if event in ("line", "return", "exception"):
            lineno = self.pending.pop(key, None)
            if lineno is not None:
                snap = self._snapshot(frame)
                before = self.prev.get(key, {})
                changed = {k: v for k, v in snap.items() if before.get(k) != v}
                self.prev[key] = snap
                code = self.lines[lineno - 1].strip() if 0 < lineno <= len(self.lines) else ""
                self.entries.append({"file": self.display, "line": lineno, "code": code, "locals": changed})
            if event == "line":
                self.pending[key] = frame.f_lineno
            elif event == "return":
                self.prev.pop(key, None)
        return self._local

    def result(self) -> list[dict]:
        return list(self.entries)
