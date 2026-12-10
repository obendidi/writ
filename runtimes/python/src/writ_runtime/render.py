"""Render values as Writ literal syntax (docs/runtime-protocol.md section 3.1)."""

from __future__ import annotations

from decimal import Decimal

from .values import EnumVal, MethodView, PortSetup, PortView, Record


def render_str(s: str) -> str:
    out = ['"']
    for ch in s:
        if ch == '"':
            out.append('\\"')
        elif ch == "\\":
            out.append("\\\\")
        elif ch == "\n":
            out.append("\\n")
        elif ch == "\t":
            out.append("\\t")
        elif ch == "\r":
            out.append("\\r")
        elif not ch.isprintable():
            out.append("\\u{%X}" % ord(ch))
        else:
            out.append(ch)
    out.append('"')
    return "".join(out)


def render_float(x: float) -> str:
    r = repr(x)
    if "e" in r or "E" in r:
        r = format(Decimal(r), "f")
    if "." not in r:
        r += ".0"
    return r


def _sort_key(item_rendered):
    return item_rendered


def render(v) -> str:
    if v is None:
        return "none"
    if v is True:
        return "true"
    if v is False:
        return "false"
    if isinstance(v, int):
        return str(v)
    if isinstance(v, float):
        return render_float(v)
    if isinstance(v, str):
        return render_str(v)
    if isinstance(v, Record):
        inner = ", ".join(f"{k}={render(x)}" for k, x in v.fields.items())
        return f"{v.type_name}({inner})"
    if isinstance(v, EnumVal):
        if not v.fields:
            return v.variant
        inner = ", ".join(f"{k}={render(x)}" for k, x in v.fields.items())
        return f"{v.variant}({inner})"
    if isinstance(v, PortSetup):
        inner = ", ".join(f"{k}={render(x)}" for k, x in v.values.items())
        return f"{v.port}({inner})"
    if isinstance(v, list):
        return "[" + ", ".join(render(x) for x in v) + "]"
    if isinstance(v, tuple):
        if len(v) == 1:
            return "(" + render(v[0]) + ",)"
        return "(" + ", ".join(render(x) for x in v) + ")"
    if isinstance(v, (set, frozenset)):
        if not v:
            return "set()"
        items = [render(x) for x in v]
        try:
            ordered = [render(x) for x in sorted(v)]
        except TypeError:
            ordered = sorted(items)
        return "{" + ", ".join(ordered) + "}"
    if isinstance(v, dict):
        if not v:
            return "{}"
        items = list(v.items())
        try:
            # Maps are unordered; sorted keys read better and do not depend on how a map was built.
            items.sort(key=lambda kv: kv[0])
        except TypeError:
            pass
        return "{" + ", ".join(f"{render(k)}: {render(x)}" for k, x in items) + "}"
    if isinstance(v, (type({}.keys()), type({}.values()), type({}.items()))):
        return render(list(v))
    if isinstance(v, PortView):
        return f"<port {v.decl_name}>"
    if isinstance(v, MethodView):
        return "<port method>"
    return repr(v)


def render_native(x, limit: int = 80, _depth: int = 0) -> str:
    """Best-effort Writ-style rendering of an implementation-side Python value (for traces)."""
    try:
        s = _render_native(x, _depth)
    except Exception:  # noqa: BLE001 - rendering must never fail
        try:
            s = repr(x)
        except Exception:  # noqa: BLE001
            s = f"<{type(x).__name__}>"
    if len(s) > limit:
        s = s[: limit - 3] + "..."
    return s


def _render_native(x, depth: int) -> str:
    if depth > 6:
        return "..."
    if x is None or isinstance(x, (bool, int, float, str)):
        return render(x)
    if isinstance(x, (list, tuple)):
        inner = ", ".join(_render_native(e, depth + 1) for e in list(x)[:20])
        return ("[" + inner + "]") if isinstance(x, list) else ("(" + inner + ")")
    if isinstance(x, (set, frozenset)):
        if not x:
            return "set()"
        parts = sorted(_render_native(e, depth + 1) for e in x)
        return "{" + ", ".join(parts[:20]) + "}"
    if isinstance(x, dict):
        if not x:
            return "{}"
        items = list(x.items())[:20]
        return "{" + ", ".join(f"{_render_native(k, depth + 1)}: {_render_native(v, depth + 1)}" for k, v in items) + "}"
    if isinstance(x, (bytes, bytearray)):
        return repr(x)
    return repr(x)
