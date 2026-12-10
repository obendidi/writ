"""Test-only helper: builds runtime IR dicts (docs/runtime-protocol.md section 1) from `.writ` sources.

This is not a production parser. It handles the subset of the language the golden examples and the
runtime tests use, leaning on Python's `ast` module for expressions (Writ expression syntax is nearly
Python's). The real IR comes from `writ ir`; acceptance tests prefer committed `*.ir.json` snapshots.
"""

from __future__ import annotations

import ast
import hashlib
import io
import re
import tokenize
from pathlib import Path


class BuildError(Exception):
    pass


def build_ir_from_file(path: str | Path, root: str | Path) -> dict:
    path = Path(path)
    root = Path(root)
    src = path.read_text(encoding="utf-8")
    rel = path.resolve().relative_to(root.resolve()).as_posix()
    return build_ir(src, rel)


def build_ir(src: str, rel_path: str = "contracts/test.writ") -> dict:
    return _Builder(src, rel_path).build()


_SPAN0 = {"start": 0, "end": 0, "line": 0, "col": 0}


def _strip_comment(line: str) -> str:
    out = []
    in_str = False
    i = 0
    while i < len(line):
        c = line[i]
        if in_str:
            out.append(c)
            if c == "\\" and i + 1 < len(line):
                out.append(line[i + 1])
                i += 2
                continue
            if c == '"':
                in_str = False
        else:
            if c == "#":
                break
            if c == '"':
                in_str = True
            out.append(c)
        i += 1
    return "".join(out).rstrip()


def _split_top(text: str, sep: str = ",") -> list[str]:
    """Split on `sep` at bracket depth 0, outside strings."""
    parts, depth, cur, in_str, i = [], 0, [], False, 0
    while i < len(text):
        c = text[i]
        if in_str:
            cur.append(c)
            if c == "\\":
                cur.append(text[i + 1])
                i += 2
                continue
            if c == '"':
                in_str = False
        elif c == '"':
            in_str = True
            cur.append(c)
        elif c in "([{":
            depth += 1
            cur.append(c)
        elif c in ")]}":
            depth -= 1
            cur.append(c)
        elif c == sep and depth == 0:
            parts.append("".join(cur))
            cur = []
        else:
            cur.append(c)
        i += 1
    if "".join(cur).strip():
        parts.append("".join(cur))
    return [p.strip() for p in parts]


class _Line:
    def __init__(self, no: int, indent: int, text: str, byte_start: int, raw: str):
        self.no = no  # 1-based
        self.indent = indent
        self.text = text
        self.byte_start = byte_start  # byte offset of the line start in the file
        self.raw = raw

    def span_of(self, sub: str) -> dict:
        idx = self.raw.find(sub)
        if idx < 0:
            idx = self.indent
        start = self.byte_start + len(self.raw[:idx].encode("utf-8"))
        end = start + len(sub.encode("utf-8"))
        return {"start": start, "end": end, "line": self.no, "col": idx + 1}


class _Builder:
    def __init__(self, src: str, rel_path: str):
        self.src = src
        self.rel_path = rel_path
        self.next_id = 0
        self.lines: list[_Line] = []
        offset = 0
        for no, raw in enumerate(src.split("\n"), start=1):
            text = _strip_comment(raw)
            if text.strip():
                indent = len(text) - len(text.lstrip(" "))
                if indent % 4:
                    raise BuildError(f"line {no}: indentation must be a multiple of 4")
                self.lines.append(_Line(no, indent // 4, text.strip(), offset, raw))
            offset += len(raw.encode("utf-8")) + 1

    # ---- expressions -------------------------------------------------------------------------

    def ident(self, name: str, span=None) -> dict:
        return {"name": name, "span": span or _SPAN0}

    def node(self, _e: str, _span: dict, **fields) -> dict:
        self.next_id += 1
        return {"id": self.next_id, "span": _span, "e": _e, **fields}

    def expr(self, text: str, span: dict) -> dict:
        text = text.strip()
        parts = self._split_implies(text)
        if len(parts) > 1:
            right = self.expr(" implies ".join(parts[1:]), span)
            left = self.expr(parts[0], span)
            return self.node("binary", span, op="implies", left=left, right=right)
        py = re.sub(r"\\u\{([0-9A-Fa-f]+)\}", lambda m: "\\U%08x" % int(m.group(1), 16), text)
        try:
            tree = ast.parse(py, mode="eval")
        except SyntaxError as e:
            raise BuildError(f"cannot parse expression {text!r}: {e}") from e
        return self.conv(tree.body, span)

    def _split_implies(self, text: str) -> list[str]:
        try:
            toks = list(tokenize.generate_tokens(io.StringIO(text).readline))
        except (tokenize.TokenError, SyntaxError):
            return [text]
        depth = 0
        cuts = []
        for tok in toks:
            if tok.type == tokenize.OP and tok.string in "([{":
                depth += 1
            elif tok.type == tokenize.OP and tok.string in ")]}":
                depth -= 1
            elif tok.type == tokenize.NAME and tok.string == "implies" and depth == 0:
                cuts.append((tok.start[1], tok.end[1]))
        if not cuts:
            return [text]
        parts, prev = [], 0
        for a, b in cuts:
            parts.append(text[prev:a].strip())
            prev = b
        parts.append(text[prev:].strip())
        return parts

    _BINOPS = {
        ast.Add: "add",
        ast.Sub: "sub",
        ast.Mult: "mul",
        ast.Div: "div",
        ast.FloorDiv: "floor_div",
        ast.Mod: "mod",
        ast.Pow: "pow",
        ast.BitOr: "bit_or",
        ast.BitAnd: "bit_and",
    }
    _CMPOPS = {
        ast.Eq: "eq",
        ast.NotEq: "ne",
        ast.Lt: "lt",
        ast.LtE: "le",
        ast.Gt: "gt",
        ast.GtE: "ge",
        ast.In: "in",
        ast.NotIn: "not_in",
    }

    def conv(self, n: ast.AST, span: dict) -> dict:
        c = lambda x: self.conv(x, span)  # noqa: E731
        if isinstance(n, ast.Constant):
            v = n.value
            if isinstance(v, bool):
                return self.node("bool", span, value=v)
            if v is None:
                return self.node("none", span)
            if isinstance(v, int):
                return self.node("int", span, value=str(v))
            if isinstance(v, float):
                return self.node("float", span, value=v)
            if isinstance(v, str):
                return self.node("str", span, value=v)
            raise BuildError(f"unsupported constant {v!r}")
        if isinstance(n, ast.Name):
            if n.id == "true":
                return self.node("bool", span, value=True)
            if n.id == "false":
                return self.node("bool", span, value=False)
            if n.id == "none":
                return self.node("none", span)
            return self.node("name", span, name=n.id)
        if isinstance(n, ast.JoinedStr):
            parts = []
            for p in n.values:
                if isinstance(p, ast.Constant):
                    parts.append({"p": "lit", "text": p.value})
                else:
                    assert isinstance(p, ast.FormattedValue)
                    parts.append({"p": "expr", "expr": c(p.value)})
            return self.node("f_str", span, parts=parts)
        if isinstance(n, ast.List):
            return self.node("list", span, items=[c(x) for x in n.elts])
        if isinstance(n, ast.Set):
            return self.node("set", span, items=[c(x) for x in n.elts])
        if isinstance(n, ast.Tuple):
            return self.node("tuple", span, items=[c(x) for x in n.elts])
        if isinstance(n, ast.Dict):
            return self.node(
                "map", span, entries=[{"key": c(k), "value": c(v)} for k, v in zip(n.keys, n.values)]
            )
        if isinstance(n, ast.Call):
            args = [{"name": None, "value": c(a)} for a in n.args]
            args += [{"name": self.ident(k.arg), "value": c(k.value)} for k in n.keywords]
            return self.node("call", span, func=c(n.func), args=args)
        if isinstance(n, ast.Attribute):
            return self.node("attr", span, obj=c(n.value), name=self.ident(n.attr))
        if isinstance(n, ast.Subscript):
            if isinstance(n.slice, ast.Slice):
                lo = c(n.slice.lower) if n.slice.lower is not None else None
                hi = c(n.slice.upper) if n.slice.upper is not None else None
                return self.node("slice", span, obj=c(n.value), lo=lo, hi=hi)
            return self.node("index", span, obj=c(n.value), index=c(n.slice))
        if isinstance(n, ast.UnaryOp):
            if isinstance(n.op, ast.Not):
                return self.node("unary", span, op="not", operand=c(n.operand))
            if isinstance(n.op, ast.USub):
                if isinstance(n.operand, ast.Constant) and type(n.operand.value) is int:
                    return self.node("int", span, value=str(-n.operand.value))
                return self.node("unary", span, op="neg", operand=c(n.operand))
            raise BuildError("unsupported unary operator")
        if isinstance(n, ast.BinOp):
            return self.node(
                "binary", span, op=self._BINOPS[type(n.op)], left=c(n.left), right=c(n.right)
            )
        if isinstance(n, ast.BoolOp):
            op = "and" if isinstance(n.op, ast.And) else "or"
            acc = c(n.values[0])
            for v in n.values[1:]:
                acc = self.node("binary", span, op=op, left=acc, right=c(v))
            return acc
        if isinstance(n, ast.Compare):
            if len(n.ops) == 1 and isinstance(n.ops[0], (ast.Is, ast.IsNot)):
                variant = n.comparators[0]
                assert isinstance(variant, ast.Name)
                node = self.node("is", span, operand=c(n.left), variant=self.ident(variant.id))
                if isinstance(n.ops[0], ast.IsNot):
                    node = self.node("unary", span, op="not", operand=node)
                return node
            rest = [[self._CMPOPS[type(o)], c(x)] for o, x in zip(n.ops, n.comparators)]
            return self.node("compare", span, first=c(n.left), rest=rest)
        if isinstance(n, ast.IfExp):
            return self.node("if_else", span, cond=c(n.test), then=c(n.body), otherwise=c(n.orelse))
        if isinstance(n, (ast.ListComp, ast.SetComp, ast.GeneratorExp, ast.DictComp)):
            kind = {
                ast.ListComp: "list",
                ast.SetComp: "set",
                ast.GeneratorExp: "gen",
                ast.DictComp: "map",
            }[type(n)]
            clauses = []
            for g in n.generators:
                if isinstance(g.target, ast.Name):
                    target = {"k": "name", "name": self.ident(g.target.id)}
                else:
                    target = {"k": "tuple", "names": [self.ident(x.id) for x in g.target.elts]}
                clauses.append({"target": target, "iter": c(g.iter), "conds": [c(x) for x in g.ifs]})
            if kind == "map":
                return self.node(
                    "comp", span, kind=kind, elt=c(n.key), value=c(n.value), clauses=clauses
                )
            return self.node("comp", span, kind=kind, elt=c(n.elt), value=None, clauses=clauses)
        raise BuildError(f"unsupported syntax: {ast.dump(n)}")

    # ---- types -------------------------------------------------------------------------------

    def type_expr(self, text: str, line: _Line) -> dict:
        t, pos = self._parse_type(text.strip(), 0, line)
        if text.strip()[pos:].strip():
            raise BuildError(f"line {line.no}: trailing text in type {text!r}")
        return t

    def _parse_type(self, s: str, i: int, line: _Line):
        def skip(i):
            while i < len(s) and s[i] == " ":
                i += 1
            return i

        i = skip(i)
        if s[i] == "(":
            items = []
            i += 1
            while True:
                t, i = self._parse_type(s, i, line)
                items.append(t)
                i = skip(i)
                if s[i] == ",":
                    i += 1
                    continue
                if s[i] == ")":
                    i += 1
                    break
                raise BuildError(f"line {line.no}: bad tuple type")
            node = {"t": "tuple", "items": items, "span": _SPAN0}
        else:
            m = re.compile(r"[A-Za-z_]\w*").match(s, i)
            if not m:
                raise BuildError(f"line {line.no}: expected a type in {s!r}")
            name = m.group(0)
            i = m.end()
            args = []
            if i < len(s) and s[i] == "[":
                i += 1
                while True:
                    t, i = self._parse_type(s, i, line)
                    args.append(t)
                    i = skip(i)
                    if s[i] == ",":
                        i += 1
                        continue
                    if s[i] == "]":
                        i += 1
                        break
                    raise BuildError(f"line {line.no}: bad type arguments")
            node = {"t": "named", "name": self.ident(name), "args": args, "span": _SPAN0}
        i = skip(i)
        while i < len(s) and s[i] == "?":
            node = {"t": "optional", "inner": node, "span": _SPAN0}
            i = skip(i + 1)
        if s.startswith("where ", i):
            j = i + len("where ")
            depth, in_str, k = 0, False, j
            while k < len(s):
                ch = s[k]
                if in_str:
                    if ch == "\\":
                        k += 2
                        continue
                    if ch == '"':
                        in_str = False
                elif ch == '"':
                    in_str = True
                elif ch in "([{":
                    depth += 1
                elif ch in ")]}":
                    if depth == 0:
                        break
                    depth -= 1
                elif ch == "," and depth == 0:
                    break
                k += 1
            pred_text = s[j:k]
            pred = self.expr(pred_text, line.span_of(pred_text.strip()))
            node = {"t": "refined", "base": node, "pred": pred, "span": _SPAN0}
            i = k
        return node, i

    def params(self, text: str, line: _Line) -> list[dict]:
        out = []
        for p in _split_top(text):
            if not p:
                continue
            mutable = False
            if p.startswith("mut "):
                mutable = True
                p = p[4:].strip()
            name, _, ty = p.partition(":")
            out.append(
                {
                    "name": self.ident(name.strip()),
                    "ty": self.type_expr(ty, line),
                    "mutable": mutable,
                    "span": _SPAN0,
                }
            )
        return out

    # ---- structure ---------------------------------------------------------------------------

    def block(self, start: int, indent: int) -> tuple[list[_Line], int]:
        """Lines after `start` indented deeper than `indent`."""
        out = []
        i = start
        while i < len(self.lines) and self.lines[i].indent > indent:
            out.append(self.lines[i])
            i += 1
        return out, i

    def stmts(self, lines: list[_Line]) -> dict:
        stmts = []
        for ln in lines:
            if ln.text.startswith("return "):
                e = ln.text[len("return ") :]
                stmts.append({"s": "return", "value": self.expr(e, ln.span_of(e)), "span": ln.span_of(ln.text)})
                continue
            m = re.match(r"^([a-z_]\w*)\s*=(?!=)\s*(.*)$", ln.text)
            if not m:
                raise BuildError(f"line {ln.no}: expected an assignment or return")
            stmts.append(
                {
                    "s": "assign",
                    "target": self.ident(m.group(1)),
                    "value": self.expr(m.group(2), ln.span_of(m.group(2))),
                    "span": ln.span_of(ln.text),
                }
            )
        return {"stmts": stmts, "span": _SPAN0}

    def signature(self, text: str, line: _Line):
        """`name(params) [-> T]` → (name, params, ret_text)."""
        m = re.match(r"^([A-Za-z_]\w*)\s*\(", text)
        if not m:
            raise BuildError(f"line {line.no}: expected a signature")
        depth, i = 0, m.end() - 1
        while True:
            if text[i] == "(":
                depth += 1
            elif text[i] == ")":
                depth -= 1
                if depth == 0:
                    break
            i += 1
        params = self.params(text[m.end() : i], line)
        rest = text[i + 1 :].strip()
        ret = None
        if rest.startswith("->"):
            ret = self.type_expr(rest[2:].strip(), line)
        return m.group(1), params, ret

    def build(self) -> dict:
        ir = {
            "writ_ir": 1,
            "module": None,
            "source": {
                "path": self.rel_path,
                "sha256": hashlib.sha256(self.src.encode("utf-8")).hexdigest(),
            },
            "binds": [],
            "types": {},
            "enums": {},
            "variants": {},
            "ports": {},
            "defs": {},
            "fns": {},
            "laws": [],
            "origins": {},
        }
        i = 0
        lines = self.lines
        while i < len(lines):
            ln = lines[i]
            t = ln.text
            if ln.indent != 0:
                raise BuildError(f"line {ln.no}: unexpected indentation")
            if t.startswith("writ "):
                ir["module"] = t[5:].strip()
                i += 1
            elif t.startswith("bind "):
                m = re.match(r'^bind (python|typescript|writ) "([^"]*)"(\s+camelcase)?$', t)
                ir["binds"].append(
                    {
                        "lang": m.group(1),
                        "path": m.group(2),
                        "naming": "camel" if m.group(3) else "verbatim",
                        "span": ln.span_of(t),
                    }
                )
                i += 1
            elif t.startswith("use "):
                i += 1
            elif t.startswith("type "):
                i = self.type_decl(ir, i)
            elif t.startswith("enum "):
                i = self.enum_decl(ir, i)
            elif t.startswith("port ") or t.startswith("audit port "):
                i = self.port_decl(ir, i)
            elif t.startswith("def "):
                i = self.def_decl(ir, i)
            elif t.startswith("fn "):
                i = self.fn_decl(ir, i)
            elif t.startswith("law "):
                i = self.law_decl(ir, i)
            else:
                raise BuildError(f"line {ln.no}: unexpected {t!r}")
        for table in ("types", "enums", "ports", "defs", "fns"):
            for name in ir[table]:
                ir["origins"][name] = ir["module"]
        return ir

    def type_decl(self, ir, i):
        ln = self.lines[i]
        t = ln.text[5:]
        if t.endswith(":"):
            name = t[:-1].strip()
            body, j = self.block(i + 1, 0)
            fields, invariant = [], None
            for b in body:
                if b.text.startswith("where "):
                    e = b.text[6:]
                    invariant = self.expr(e, b.span_of(e))
                else:
                    fname, _, fty = b.text.partition(":")
                    fields.append(
                        {"name": self.ident(fname.strip()), "ty": self.type_expr(fty, b), "span": b.span_of(b.text)}
                    )
            ir["types"][name] = {
                "name": self.ident(name),
                "body": {"kind": "record", "fields": fields, "invariant": invariant},
                "span": ln.span_of(ln.text),
            }
            return j
        name, _, ty = t.partition("=")
        name = name.strip()
        ir["types"][name] = {
            "name": self.ident(name),
            "body": {"kind": "alias", "ty": self.type_expr(ty, ln)},
            "span": ln.span_of(ln.text),
        }
        return i + 1

    def enum_decl(self, ir, i):
        ln = self.lines[i]
        name = ln.text[5:].rstrip(":").strip()
        body, j = self.block(i + 1, 0)
        variants = []
        for b in body:
            m = re.match(r"^([A-Z]\w*)(?:\((.*)\))?$", b.text)
            fields = []
            if m.group(2):
                for p in self.params(m.group(2), b):
                    fields.append({"name": p["name"], "ty": p["ty"], "span": _SPAN0})
            variants.append({"name": self.ident(m.group(1)), "fields": fields, "span": b.span_of(b.text)})
            ir["variants"][m.group(1)] = name
        ir["enums"][name] = {"name": self.ident(name), "variants": variants, "span": ln.span_of(ln.text)}
        return j

    def port_decl(self, ir, i):
        ln = self.lines[i]
        audit = ln.text.startswith("audit ")
        name = ln.text.split("port ", 1)[1].rstrip(":").strip()
        body, j = self.block(i + 1, 0)
        state, methods = [], []
        k = 0
        while k < len(body):
            b = body[k]
            if b.text.startswith("state "):
                decl = b.text[6:]
                init = None
                parts = _split_top(decl, "=")
                if len(parts) > 1 and not re.search(r"[<>!=]$", parts[0]):
                    decl, init_text = parts[0], "=".join(parts[1:])
                    init = self.expr(init_text, b.span_of(init_text.strip()))
                sname, _, sty = decl.partition(":")
                state.append(
                    {"name": self.ident(sname.strip()), "ty": self.type_expr(sty, b), "init": init, "span": b.span_of(b.text)}
                )
                k += 1
            elif b.text.startswith("fn "):
                sig = b.text[3:]
                has_body = k + 1 < len(body) and body[k + 1].indent > b.indent
                if has_body:
                    sig = sig.rstrip(":")
                mname, params, ret = self.signature(sig, b)
                block = None
                k += 1
                if has_body:
                    blines = []
                    while k < len(body) and body[k].indent > b.indent:
                        blines.append(body[k])
                        k += 1
                    block = self.stmts(blines)
                methods.append(
                    {"name": self.ident(mname), "params": params, "ret": ret, "body": block, "span": b.span_of(b.text)}
                )
            else:
                raise BuildError(f"line {b.no}: unexpected port line")
        ir["ports"][name] = {
            "name": self.ident(name),
            "audit": audit,
            "state": state,
            "methods": methods,
            "span": ln.span_of(ln.text),
        }
        return j

    def def_decl(self, ir, i):
        ln = self.lines[i]
        name, params, ret = self.signature(ln.text[4:].rstrip(":"), ln)
        body, j = self.block(i + 1, 0)
        ir["defs"][name] = {
            "name": self.ident(name),
            "params": params,
            "ret": ret,
            "body": self.stmts(body),
            "span": ln.span_of(ln.text),
        }
        return j

    def fn_decl(self, ir, i):
        ln = self.lines[i]
        sig = ln.text[3:]
        body, j = self.block(i + 1, 0)
        if body:
            sig = sig.rstrip(":")
        name, params, ret = self.signature(sig, ln)
        fn = {
            "name": self.ident(name),
            "params": params,
            "ret": ret,
            "effects": [],
            "requires": [],
            "raises": [],
            "ensures": [],
            "on_raise": [],
            "examples": [],
            "span": ln.span_of(ln.text),
        }
        k = 0
        while k < len(body):
            b = body[k]
            if b.text.startswith("effects:"):
                fn["effects"] = [self.ident(x.strip()) for x in b.text[8:].split(",") if x.strip()]
                k += 1
                continue
            header = b.text.rstrip(":")
            k += 1
            items = []
            while k < len(body) and body[k].indent > b.indent:
                items.append(body[k])
                k += 1
            for it in items:
                if header == "requires":
                    fn["requires"].append(self.expr(it.text, it.span_of(it.text)))
                elif header == "ensures":
                    fn["ensures"].append(self.expr(it.text, it.span_of(it.text)))
                elif header == "on raise":
                    fn["on_raise"].append(self.expr(it.text, it.span_of(it.text)))
                elif header == "raises":
                    m = re.match(r"^([A-Z]\w*)(?:\s+when\s+(.*))?$", it.text)
                    when = self.expr(m.group(2), it.span_of(m.group(2))) if m.group(2) else None
                    fn["raises"].append({"variant": self.ident(m.group(1)), "when": when, "span": it.span_of(it.text)})
                elif header == "examples":
                    m = re.match(r"^(.*)\s+raises\s+([A-Z]\w*)$", it.text)
                    if m:
                        fn["examples"].append(
                            {
                                "expr": self.expr(m.group(1), it.span_of(m.group(1))),
                                "raises": self.ident(m.group(2)),
                                "span": it.span_of(it.text),
                            }
                        )
                    else:
                        fn["examples"].append(
                            {"expr": self.expr(it.text, it.span_of(it.text)), "raises": None, "span": it.span_of(it.text)}
                        )
                else:
                    raise BuildError(f"line {b.no}: unknown clause {header!r}")
        ir["fns"][name] = fn
        return j

    def law_decl(self, ir, i):
        ln = self.lines[i]
        name = ln.text[4:].rstrip(":").strip()
        body, j = self.block(i + 1, 0)
        binders, requires, prop = [], [], None
        k = 0
        while k < len(body):
            b = body[k]
            if b.text.startswith("forall "):
                binders = self.params(b.text[7:], b)
                k += 1
            elif b.text == "requires:":
                k += 1
                while k < len(body) and body[k].indent > b.indent:
                    requires.append(self.expr(body[k].text, body[k].span_of(body[k].text)))
                    k += 1
            else:
                prop = self.expr(b.text, b.span_of(b.text))
                k += 1
        ir["laws"].append(
            {"name": self.ident(name), "binders": binders, "requires": requires, "body": prop, "span": ln.span_of(ln.text)}
        )
        return j
