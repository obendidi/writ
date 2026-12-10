//! Canonical printer. One line per logical line, 4-space indentation, clauses in their required
//! order, normalized spacing and numeric literals. When a source expression already breaks across
//! lines inside brackets, those breaks are kept and continuation lines are indented 8 spaces past
//! the logical line. Comments are kept: a comment on its own line stays above the line that
//! follows it (or, when indented deeper than that line, below the line before it); a trailing
//! comment stays at the end of its line.

use std::collections::HashMap;

use crate::ast::*;
use crate::diag::Diagnostic;
use crate::lexer::Comment;
use crate::parser::{self, Clause, Trivia};

const EOF_LINE: u32 = u32::MAX;

pub(crate) fn format(src: &str, path: &str) -> Result<String, Vec<Diagnostic>> {
    let parsed = parser::parse(src, path);
    let Some(file) = parsed.file else {
        return Err(parsed.diags.into_iter().filter(|d| d.is_error()).collect());
    };
    let mut p = Printer::new(src, &parsed.trivia);
    p.file(&file);
    Ok(p.finish())
}

struct Printer<'a> {
    src: &'a str,
    trivia: &'a Trivia,
    blank: Vec<bool>,
    before: HashMap<u32, Vec<usize>>,
    after: HashMap<u32, Vec<(usize, u32)>>,
    trailing: HashMap<u32, Vec<usize>>,
    done: Vec<bool>,
    out: Vec<String>,
    unit_first: bool,
    unit_leading: bool,
    unit_forced_blank: bool,
}

impl<'a> Printer<'a> {
    fn new(src: &'a str, trivia: &'a Trivia) -> Self {
        let mut blank = vec![false];
        blank.extend(src.split('\n').map(|l| l.trim().is_empty()));
        let comments = &trivia.comments;
        let lines = &trivia.lines;
        let mut before: HashMap<u32, Vec<usize>> = HashMap::new();
        let mut after: HashMap<u32, Vec<(usize, u32)>> = HashMap::new();
        let mut trailing: HashMap<u32, Vec<usize>> = HashMap::new();
        for (i, c) in comments.iter().enumerate() {
            let prev = lines.iter().rev().find(|(l, _)| *l < c.line).copied();
            let enclosing = lines.iter().rev().find(|(l, _)| *l <= c.line).copied();
            if !c.own_line || c.in_brackets {
                let anchor = enclosing.map_or(EOF_LINE, |(l, _)| l);
                if c.own_line {
                    before.entry(anchor).or_default().push(i);
                } else {
                    trailing.entry(anchor).or_default().push(i);
                }
                continue;
            }
            let (next_line, next_indent) = lines
                .iter()
                .find(|(l, _)| *l > c.line)
                .copied()
                .unwrap_or((EOF_LINE, 0));
            let indent = c.indent / 4 * 4;
            match prev {
                Some((pl, pind)) if indent > next_indent && next_indent <= pind => {
                    after
                        .entry(pl)
                        .or_default()
                        .push((i, next_indent.max(indent.min(pind))));
                }
                _ => before.entry(next_line).or_default().push(i),
            }
        }
        Printer {
            src,
            trivia,
            blank,
            before,
            after,
            trailing,
            done: vec![false; comments.len()],
            out: Vec::new(),
            unit_first: true,
            unit_leading: true,
            unit_forced_blank: false,
        }
    }

    fn comments(&self) -> &'a [Comment] {
        &self.trivia.comments
    }

    fn finish(mut self) -> String {
        let left: Vec<usize> = (0..self.done.len()).filter(|&i| !self.done[i]).collect();
        for i in left {
            let c = &self.comments()[i];
            let indent = c.indent / 4 * 4;
            self.push(c.line, indent, c.text.clone(), false);
            self.done[i] = true;
        }
        let mut s = self.out.join("\n");
        s.push('\n');
        s
    }

    fn blank_before(&self, line: u32) -> bool {
        line >= 2 && self.blank.get(line as usize - 1).copied().unwrap_or(false)
    }

    fn begin_unit(&mut self, forced_blank: bool) {
        self.unit_first = true;
        self.unit_leading = true;
        self.unit_forced_blank = forced_blank;
    }

    fn push(&mut self, src_line: u32, indent: u32, text: String, is_code: bool) {
        if self.unit_first {
            self.unit_first = false;
            if !self.out.is_empty() && (self.unit_forced_blank || self.blank_before(src_line)) {
                self.out.push(String::new());
            }
        } else if self.unit_leading && self.blank_before(src_line) {
            self.out.push(String::new());
        }
        if is_code {
            self.unit_leading = false;
        }
        self.out
            .push(format!("{}{}", " ".repeat(indent as usize), text));
    }

    fn comment(&mut self, i: usize, indent: u32) {
        if self.done[i] {
            return;
        }
        self.done[i] = true;
        let c = &self.comments()[i];
        self.push(c.line, indent, c.text.clone(), false);
    }

    /// Print one logical line that started on `src_line` in the source, with its comments.
    fn line(&mut self, src_line: u32, indent: u32, text: String) {
        if let Some(cs) = self.before.remove(&src_line) {
            for i in cs {
                self.comment(i, indent);
            }
        }
        let mut text = text;
        if let Some(mut ts) = self.trailing.remove(&src_line) {
            let last = ts.pop();
            for i in ts {
                self.comment(i, indent);
            }
            if let Some(i) = last {
                self.done[i] = true;
                text = format!("{text}  {}", self.comments()[i].text);
            }
        }
        self.push(src_line, indent, text, true);
        if let Some(cs) = self.after.remove(&src_line) {
            for (i, ind) in cs {
                self.comment(i, ind);
            }
        }
    }

    // ---- items ---------------------------------------------------------------------------

    fn file(&mut self, f: &File) {
        self.begin_unit(false);
        self.line(f.module.span.line, 0, format!("writ {}", f.module.name));
        for b in &f.binds {
            self.begin_unit(false);
            let lang = match b.lang {
                BindLang::Python => "python",
                BindLang::Typescript => "typescript",
                BindLang::Writ => "writ",
            };
            let naming = match b.naming {
                Naming::Camel => " camelcase",
                Naming::Verbatim => "",
            };
            self.line(
                b.span.line,
                0,
                format!("bind {lang} {}{naming}", quote(&b.path, false)),
            );
        }
        for u in &f.uses {
            self.begin_unit(false);
            let names: Vec<&str> = u.names.iter().map(|n| n.name.as_str()).collect();
            self.line(
                u.span.line,
                0,
                format!("use {}.{{{}}}", u.module.name, names.join(", ")),
            );
        }
        let mut prev_multi = false;
        for (k, item) in f.items.iter().enumerate() {
            let multi = is_multi(item);
            self.begin_unit(k == 0 || multi || prev_multi);
            self.item(item);
            prev_multi = multi;
        }
        self.begin_unit(prev_multi);
        if let Some(cs) = self.before.remove(&EOF_LINE) {
            for i in cs {
                self.comment(i, 0);
            }
        }
    }

    fn item(&mut self, item: &Item) {
        match item {
            Item::Type(t) => match &t.body {
                TypeBody::Alias { ty } => {
                    self.line(
                        t.span.line,
                        0,
                        format!("type {} = {}", t.name.name, self.ty(ty, 0)),
                    );
                }
                TypeBody::Record { fields, invariant } => {
                    self.line(t.span.line, 0, format!("type {}:", t.name.name));
                    for f in fields {
                        self.line(
                            f.span.line,
                            4,
                            format!("{}: {}", f.name.name, self.ty(&f.ty, 4)),
                        );
                    }
                    if let Some(inv) = invariant {
                        self.line(inv.span.line, 4, format!("where {}", self.expr(inv, 4)));
                    }
                }
            },
            Item::Enum(e) => {
                self.line(e.span.line, 0, format!("enum {}:", e.name.name));
                for v in &e.variants {
                    let text = if v.fields.is_empty() {
                        v.name.name.clone()
                    } else {
                        let fs: Vec<String> = v
                            .fields
                            .iter()
                            .map(|f| format!("{}: {}", f.name.name, self.ty(&f.ty, 4)))
                            .collect();
                        format!("{}({})", v.name.name, fs.join(", "))
                    };
                    self.line(v.span.line, 4, text);
                }
            }
            Item::Port(p) => {
                let audit = if p.audit { "audit " } else { "" };
                self.line(p.span.line, 0, format!("{audit}port {}:", p.name.name));
                for s in &p.state {
                    let init = s
                        .init
                        .as_ref()
                        .map(|e| format!(" = {}", self.expr(e, 4)))
                        .unwrap_or_default();
                    self.line(
                        s.span.line,
                        4,
                        format!("state {}: {}{init}", s.name.name, self.ty(&s.ty, 4)),
                    );
                }
                for m in &p.methods {
                    let ret = m
                        .ret
                        .as_ref()
                        .map(|t| format!(" -> {}", self.ty(t, 4)))
                        .unwrap_or_default();
                    let colon = if m.body.is_some() { ":" } else { "" };
                    self.line(
                        m.span.line,
                        4,
                        format!(
                            "fn {}({}){ret}{colon}",
                            m.name.name,
                            self.params(&m.params, 4)
                        ),
                    );
                    if let Some(b) = &m.body {
                        self.stmts(b, 8);
                    }
                }
            }
            Item::Def(d) => {
                self.line(
                    d.span.line,
                    0,
                    format!(
                        "def {}({}) -> {}:",
                        d.name.name,
                        self.params(&d.params, 0),
                        self.ty(&d.ret, 0)
                    ),
                );
                self.stmts(&d.body, 4);
            }
            Item::Fn(f) => self.fn_decl(f),
            Item::Law(l) => {
                self.line(l.span.line, 0, format!("law {}:", l.name.name));
                let (forall_line, req_line) = self
                    .trivia
                    .law_lines
                    .get(&l.span.start)
                    .copied()
                    .unwrap_or((l.span.line + 1, None));
                self.line(
                    forall_line,
                    4,
                    format!("forall {}", self.params(&l.binders, 4)),
                );
                if !l.requires.is_empty() {
                    let rl = req_line.unwrap_or(l.requires[0].span.line.saturating_sub(1));
                    self.line(rl, 4, "requires:".into());
                    for e in &l.requires {
                        self.line(e.span.line, 8, self.expr(e, 8));
                    }
                }
                self.line(l.body.span.line, 4, self.expr(&l.body, 4));
            }
        }
    }

    fn fn_decl(&mut self, f: &FnDecl) {
        let ret = f
            .ret
            .as_ref()
            .map(|t| format!(" -> {}", self.ty(t, 0)))
            .unwrap_or_default();
        let has_clauses = fn_has_clauses(f);
        let colon = if has_clauses { ":" } else { "" };
        self.line(
            f.span.line,
            0,
            format!(
                "fn {}({}){ret}{colon}",
                f.name.name,
                self.params(&f.params, 0)
            ),
        );
        if !has_clauses {
            return;
        }
        let headers = self.trivia.clause_lines.get(&f.span.start);
        let header_line = |c: Clause, first_entry: Option<u32>| -> u32 {
            headers
                .and_then(|hs| hs.iter().find(|(k, _)| *k == c).map(|(_, l)| *l))
                .or_else(|| first_entry.map(|l| l.saturating_sub(1)))
                .unwrap_or(f.span.line)
        };
        if !f.effects.is_empty() {
            let names: Vec<&str> = f.effects.iter().map(|n| n.name.as_str()).collect();
            let l = header_line(Clause::Effects, Some(f.effects[0].span.line + 1));
            self.line(l, 4, format!("effects: {}", names.join(", ")));
            self.absorb_duplicates(f, Clause::Effects);
        }
        self.expr_clause(f, Clause::Requires, &f.requires, &header_line);
        if !f.raises.is_empty() {
            let l = header_line(Clause::Raises, Some(f.raises[0].span.line));
            self.line(l, 4, "raises:".into());
            self.absorb_duplicates(f, Clause::Raises);
            for r in &f.raises {
                let when = r
                    .when
                    .as_ref()
                    .map(|e| format!(" when {}", self.expr(e, 8)))
                    .unwrap_or_default();
                self.line(r.span.line, 8, format!("{}{when}", r.variant.name));
            }
        }
        self.expr_clause(f, Clause::Ensures, &f.ensures, &header_line);
        self.expr_clause(f, Clause::OnRaise, &f.on_raise, &header_line);
        if !f.examples.is_empty() {
            let l = header_line(Clause::Examples, Some(f.examples[0].span.line));
            self.line(l, 4, "examples:".into());
            self.absorb_duplicates(f, Clause::Examples);
            for x in &f.examples {
                let raises = x
                    .raises
                    .as_ref()
                    .map(|v| format!(" raises {}", v.name))
                    .unwrap_or_default();
                self.line(x.span.line, 8, format!("{}{raises}", self.expr(&x.expr, 8)));
            }
        }
    }

    /// Comments on the header line of a second block of the same clause (merged into the
    /// first), printed below the merged header.
    fn absorb_duplicates(&mut self, f: &FnDecl, c: Clause) {
        let lines: Vec<u32> = self
            .trivia
            .clause_lines
            .get(&f.span.start)
            .map(|hs| {
                hs.iter()
                    .filter(|(k, _)| *k == c)
                    .skip(1)
                    .map(|(_, l)| *l)
                    .collect()
            })
            .unwrap_or_default();
        for l in lines {
            let mut cs: Vec<usize> = self.before.remove(&l).unwrap_or_default();
            cs.extend(self.trailing.remove(&l).unwrap_or_default());
            for i in cs {
                self.comment(i, 8);
            }
        }
    }

    fn expr_clause(
        &mut self,
        f: &FnDecl,
        c: Clause,
        es: &[Expr],
        header_line: &dyn Fn(Clause, Option<u32>) -> u32,
    ) {
        if es.is_empty() {
            return;
        }
        let l = header_line(c, Some(es[0].span.line));
        self.line(l, 4, c.header().to_string());
        self.absorb_duplicates(f, c);
        for e in es {
            self.line(e.span.line, 8, self.expr(e, 8));
        }
    }

    fn stmts(&mut self, b: &Block, indent: u32) {
        for s in &b.stmts {
            match s {
                Stmt::Assign {
                    target,
                    value,
                    span,
                } => self.line(
                    span.line,
                    indent,
                    format!("{} = {}", target.name, self.expr(value, indent)),
                ),
                Stmt::Return { value, span } => self.line(
                    span.line,
                    indent,
                    format!("return {}", self.expr(value, indent)),
                ),
            }
        }
    }

    fn params(&self, ps: &[Param], indent: u32) -> String {
        ps.iter()
            .map(|p| {
                let m = if p.mutable { "mut " } else { "" };
                format!("{m}{}: {}", p.name.name, self.ty(&p.ty, indent))
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    // ---- types and expressions -----------------------------------------------------------

    fn ty(&self, t: &TypeExpr, indent: u32) -> String {
        match t {
            TypeExpr::Named { name, args, .. } => {
                if args.is_empty() {
                    name.name.clone()
                } else {
                    let a: Vec<String> = args.iter().map(|a| self.ty(a, indent)).collect();
                    format!("{}[{}]", name.name, a.join(", "))
                }
            }
            TypeExpr::Tuple { items, .. } => {
                let a: Vec<String> = items.iter().map(|a| self.ty(a, indent)).collect();
                format!("({})", a.join(", "))
            }
            TypeExpr::Optional { inner, .. } => match **inner {
                TypeExpr::Refined { .. } => format!("({})?", self.ty(inner, indent)),
                _ => format!("{}?", self.ty(inner, indent)),
            },
            TypeExpr::Refined { base, pred, .. } => {
                let b = match **base {
                    TypeExpr::Refined { .. } => format!("({})", self.ty(base, indent)),
                    _ => self.ty(base, indent),
                };
                format!("{b} where {}", self.expr(pred, indent))
            }
        }
    }

    /// Print an expression that occupies a logical line at `indent`. A break the source already
    /// had inside brackets is kept, with continuation lines at `indent + 8`, and the whole
    /// expression is wrapped in parentheses when a break would otherwise fall outside brackets.
    fn expr(&self, e: &Expr, indent: u32) -> String {
        let cont = indent.saturating_add(8);
        let s = self.render(e, cont, 0);
        if s.contains('\n') {
            let pad = " ".repeat(cont as usize);
            let close = " ".repeat(indent as usize);
            format!("(\n{pad}{s}\n{close})")
        } else {
            s
        }
    }

    /// `min` is the caller's binding strength; a weaker expression is parenthesized.
    fn render(&self, e: &Expr, cont: u32, min: u8) -> String {
        let raw = if self.should_break(e) {
            self.layout(e, cont)
        } else {
            self.ex_raw(e)
        };
        if prec(e) < min { group(raw, cont) } else { raw }
    }

    /// True when two pieces of `e` start on different lines, or a piece itself breaks.
    fn should_break(&self, e: &Expr) -> bool {
        if matches!(e.kind, ExprKind::FStr { .. }) {
            return false;
        }
        let kids = child_exprs(e);
        kids.iter().any(|c| self.should_break(c))
            || kids.windows(2).any(|w| w[0].span.line != w[1].span.line)
    }

    fn layout(&self, e: &Expr, cont: u32) -> String {
        let pad = " ".repeat(cont as usize);
        match &e.kind {
            ExprKind::List { items } => self.seq("[", "]", items, cont, 1),
            ExprKind::Set { items } => self.seq("{", "}", items, cont, 1),
            ExprKind::Tuple { items } => self.seq("(", ")", items, cont, 1),
            ExprKind::Map { entries } => {
                let parts: Vec<(u32, String)> = entries
                    .iter()
                    .map(|en| {
                        let k = self.render(&en.key, cont, 1);
                        let v = self.render(&en.value, cont, 1);
                        let s = if en.key.span.line != en.value.span.line
                            || k.contains('\n')
                            || v.contains('\n')
                        {
                            format!("{k}:\n{pad}{v}")
                        } else {
                            format!("{k}: {v}")
                        };
                        (en.key.span.line, s)
                    })
                    .collect();
                join_pieces("{", "}", &parts, cont)
            }
            ExprKind::Call { func, args } => {
                let func_s = self.render(func, cont, 13);
                let parts: Vec<(u32, String)> = args
                    .iter()
                    .map(|a| match &a.name {
                        Some(n) => {
                            let v = self.render(&a.value, cont, 1);
                            (n.span.line, format!("{}={v}", n.name))
                        }
                        None if prec(&a.value) == 0 => {
                            (a.value.span.line, self.render(&a.value, cont, 0))
                        }
                        None => (a.value.span.line, self.render(&a.value, cont, 1)),
                    })
                    .collect();
                let broken = func_s.contains('\n')
                    || parts.iter().any(|(_, s)| s.contains('\n'))
                    || parts.windows(2).any(|w| w[0].0 != w[1].0)
                    || parts.first().is_some_and(|(l, _)| *l != func.span.line);
                if parts.is_empty() {
                    format!("{func_s}()")
                } else if broken {
                    let inner = parts
                        .iter()
                        .map(|(_, s)| format!("{pad}{s}"))
                        .collect::<Vec<_>>()
                        .join(",\n");
                    format!("{func_s}(\n{inner})")
                } else {
                    let inner = parts
                        .iter()
                        .map(|(_, s)| s.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    format!("{func_s}({inner})")
                }
            }
            ExprKind::Attr { obj, name } => {
                format!("{}.{}", self.render(obj, cont, 13), name.name)
            }
            ExprKind::Index { obj, index } => {
                let o = self.render(obj, cont, 13);
                let i = self.render(index, cont, 1);
                if o.contains('\n') || i.contains('\n') || obj.span.line != index.span.line {
                    format!("{o}[\n{pad}{i}]")
                } else {
                    format!("{o}[{i}]")
                }
            }
            ExprKind::Slice { obj, lo, hi } => {
                let o = self.render(obj, cont, 13);
                let l = lo
                    .as_ref()
                    .map(|x| self.render(x, cont, 1))
                    .unwrap_or_default();
                let h = hi
                    .as_ref()
                    .map(|x| self.render(x, cont, 1))
                    .unwrap_or_default();
                let broken = o.contains('\n')
                    || l.contains('\n')
                    || h.contains('\n')
                    || lo.as_ref().is_some_and(|x| x.span.line != obj.span.line)
                    || hi.as_ref().is_some_and(|x| x.span.line != obj.span.line);
                if broken {
                    format!("{o}[\n{pad}{l}:{h}]")
                } else {
                    format!("{o}[{l}:{h}]")
                }
            }
            ExprKind::Unary { op, operand } => match op {
                UnaryOp::Not => {
                    let o = self.render(operand, cont, 5);
                    if o.contains('\n') || operand.span.line != e.span.line {
                        format!("not\n{pad}{o}")
                    } else {
                        format!("not {o}")
                    }
                }
                UnaryOp::Neg => format!("-{}", self.render(operand, cont, 11)),
            },
            ExprKind::Binary { op, left, right } => {
                let (lmin, rmin) = bin_mins(*op);
                let l = self.render(left, cont, lmin);
                let r = self.render(right, cont, rmin);
                let op_t = binop_text(*op);
                if left.span.line != right.span.line || l.contains('\n') || r.contains('\n') {
                    format!("{l}\n{pad}{op_t} {r}")
                } else {
                    format!("{l} {op_t} {r}")
                }
            }
            ExprKind::Compare { first, rest } => {
                let mut s = self.render(first, cont, 7);
                let mut prev = first.span.line;
                for (op, x) in rest {
                    let part = self.render(x, cont, 7);
                    if x.span.line != prev || part.contains('\n') {
                        s.push('\n');
                        s.push_str(&pad);
                        s.push_str(cmp_text(*op));
                        s.push(' ');
                        s.push_str(&part);
                    } else {
                        s.push(' ');
                        s.push_str(cmp_text(*op));
                        s.push(' ');
                        s.push_str(&part);
                    }
                    prev = x.span.line;
                }
                s
            }
            ExprKind::IfElse {
                cond,
                then,
                otherwise,
            } => {
                let then_s = self.render(then, cont, 2);
                let cond_s = self.render(cond, cont, 2);
                let else_s = self.render(otherwise, cont, 1);
                let mut s = String::new();
                if then.span.line != cond.span.line || then_s.contains('\n') {
                    s.push_str(&then_s);
                    s.push('\n');
                    s.push_str(&pad);
                    s.push_str("if ");
                    s.push_str(&cond_s);
                } else {
                    s.push_str(&then_s);
                    s.push_str(" if ");
                    s.push_str(&cond_s);
                }
                if cond.span.line != otherwise.span.line || else_s.contains('\n') {
                    s.push_str(" else\n");
                    s.push_str(&pad);
                    s.push_str(&else_s);
                } else {
                    s.push_str(" else ");
                    s.push_str(&else_s);
                }
                s
            }
            ExprKind::Comp {
                kind,
                elt,
                value,
                clauses,
            } => self.comp(*kind, elt, value.as_deref(), clauses, cont),
            ExprKind::Is { operand, variant } => {
                let o = self.render(operand, cont, 7);
                if o.contains('\n') || variant.span.line != operand.span.line {
                    format!("{o}\n{pad}is {}", variant.name)
                } else {
                    format!("{o} is {}", variant.name)
                }
            }
            _ => self.ex_raw(e),
        }
    }

    fn seq(&self, open: &str, close: &str, items: &[Expr], cont: u32, min: u8) -> String {
        let parts: Vec<(u32, String)> = items
            .iter()
            .map(|e| (e.span.line, self.render(e, cont, min)))
            .collect();
        join_pieces(open, close, &parts, cont)
    }

    fn comp(
        &self,
        kind: CompKind,
        elt: &Expr,
        value: Option<&Expr>,
        clauses: &[CompClause],
        cont: u32,
    ) -> String {
        let pad = " ".repeat(cont as usize);
        let mut body = self.render(elt, cont, 1);
        let mut prev = elt.span.line;
        if let Some(v) = value {
            let vs = self.render(v, cont, 1);
            if v.span.line != prev || vs.contains('\n') {
                body.push_str(":\n");
                body.push_str(&pad);
                body.push_str(&vs);
            } else {
                body.push_str(": ");
                body.push_str(&vs);
            }
            prev = v.span.line;
        }
        for c in clauses {
            let target = match &c.target {
                Target::Name { name } => name.name.clone(),
                Target::Tuple { names } => names
                    .iter()
                    .map(|n| n.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
            };
            let iter_s = self.render(&c.iter, cont, 3);
            if c.iter.span.line != prev || iter_s.contains('\n') {
                body.push('\n');
                body.push_str(&pad);
            } else {
                body.push(' ');
            }
            body.push_str(&format!("for {target} in {iter_s}"));
            prev = c.iter.span.line;
            for cond in &c.conds {
                let cs = self.render(cond, cont, 3);
                if cond.span.line != prev || cs.contains('\n') {
                    body.push('\n');
                    body.push_str(&pad);
                    body.push_str("if ");
                    body.push_str(&cs);
                } else {
                    body.push_str(" if ");
                    body.push_str(&cs);
                }
                prev = cond.span.line;
            }
        }
        let (open, close) = match kind {
            CompKind::List => ("[", "]"),
            CompKind::Set | CompKind::Map => ("{", "}"),
            CompKind::Gen => return body,
        };
        if body.contains('\n') {
            format!("{open}\n{pad}{body}{close}")
        } else {
            format!("{open}{body}{close}")
        }
    }

    fn ex(&self, e: &Expr, min: u8) -> String {
        let s = self.ex_raw(e);
        if prec(e) < min { format!("({s})") } else { s }
    }

    fn ex_raw(&self, e: &Expr) -> String {
        match &e.kind {
            ExprKind::Int { value } => self.int_lit(e, value),
            ExprKind::Float { value } => self.float_lit(e, *value),
            ExprKind::Str { value } => quote(value, false),
            ExprKind::FStr { parts } => {
                let mut s = String::from("f\"");
                for p in parts {
                    match p {
                        FPart::Lit { text } => {
                            let q = quote(text, true);
                            s.push_str(&q[1..q.len() - 1]);
                        }
                        FPart::Expr { expr } => {
                            let inner = self.ex(expr, 1);
                            s.push('{');
                            if inner.starts_with('{') {
                                s.push(' ');
                            }
                            s.push_str(&inner);
                            s.push('}');
                        }
                    }
                }
                s.push('"');
                s
            }
            ExprKind::Bool { value } => if *value { "true" } else { "false" }.into(),
            ExprKind::None => "none".into(),
            ExprKind::Name { name } => name.clone(),
            ExprKind::List { items } => format!("[{}]", self.list(items)),
            ExprKind::Set { items } => format!("{{{}}}", self.list(items)),
            ExprKind::Tuple { items } => format!("({})", self.list(items)),
            ExprKind::Map { entries } => {
                let es: Vec<String> = entries
                    .iter()
                    .map(|en| format!("{}: {}", self.ex(&en.key, 1), self.ex(&en.value, 1)))
                    .collect();
                format!("{{{}}}", es.join(", "))
            }
            ExprKind::Call { func, args } => {
                let a: Vec<String> = args
                    .iter()
                    .map(|a| match &a.name {
                        Some(n) => format!("{}={}", n.name, self.ex(&a.value, 1)),
                        None if prec(&a.value) == 0 => self.ex_raw(&a.value),
                        None => self.ex(&a.value, 1),
                    })
                    .collect();
                format!("{}({})", self.postfix_obj(func), a.join(", "))
            }
            ExprKind::Attr { obj, name } => format!("{}.{}", self.postfix_obj(obj), name.name),
            ExprKind::Index { obj, index } => {
                format!("{}[{}]", self.postfix_obj(obj), self.ex(index, 1))
            }
            ExprKind::Slice { obj, lo, hi } => format!(
                "{}[{}:{}]",
                self.postfix_obj(obj),
                lo.as_ref().map(|e| self.ex(e, 1)).unwrap_or_default(),
                hi.as_ref().map(|e| self.ex(e, 1)).unwrap_or_default()
            ),
            ExprKind::Unary { op, operand } => match op {
                UnaryOp::Not => format!("not {}", self.ex(operand, 5)),
                UnaryOp::Neg => format!("-{}", self.ex(operand, 11)),
            },
            ExprKind::Binary { op, left, right } => {
                let (lmin, rmin) = bin_mins(*op);
                format!(
                    "{} {} {}",
                    self.ex(left, lmin),
                    binop_text(*op),
                    self.ex(right, rmin)
                )
            }
            ExprKind::Compare { first, rest } => {
                let mut s = self.ex(first, 7);
                for (op, e) in rest {
                    s.push(' ');
                    s.push_str(cmp_text(*op));
                    s.push(' ');
                    s.push_str(&self.ex(e, 7));
                }
                s
            }
            ExprKind::IfElse {
                cond,
                then,
                otherwise,
            } => format!(
                "{} if {} else {}",
                self.ex(then, 2),
                self.ex(cond, 2),
                self.ex(otherwise, 1)
            ),
            ExprKind::Comp {
                kind,
                elt,
                value,
                clauses,
            } => {
                let mut body = self.ex(elt, 1);
                if let Some(v) = value {
                    body.push_str(": ");
                    body.push_str(&self.ex(v, 1));
                }
                for c in clauses {
                    let target = match &c.target {
                        Target::Name { name } => name.name.clone(),
                        Target::Tuple { names } => names
                            .iter()
                            .map(|n| n.name.as_str())
                            .collect::<Vec<_>>()
                            .join(", "),
                    };
                    body.push_str(&format!(" for {target} in {}", self.ex(&c.iter, 3)));
                    for cond in &c.conds {
                        body.push_str(&format!(" if {}", self.ex(cond, 3)));
                    }
                }
                match kind {
                    CompKind::List => format!("[{body}]"),
                    CompKind::Set | CompKind::Map => format!("{{{body}}}"),
                    CompKind::Gen => body,
                }
            }
            ExprKind::Is { operand, variant } => {
                format!("{} is {}", self.ex(operand, 7), variant.name)
            }
        }
    }

    fn postfix_obj(&self, e: &Expr) -> String {
        match e.kind {
            ExprKind::Int { .. } | ExprKind::Float { .. } => format!("({})", self.ex_raw(e)),
            _ => self.ex(e, 13),
        }
    }

    fn list(&self, items: &[Expr]) -> String {
        items
            .iter()
            .map(|e| self.ex(e, 1))
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn source_text(&self, e: &Expr) -> &str {
        self.src
            .get(e.span.start as usize..e.span.end as usize)
            .unwrap_or("")
    }

    fn int_lit(&self, e: &Expr, value: &str) -> String {
        let neg = value.starts_with('-');
        let digits = value.trim_start_matches('-');
        let grouped = if self.source_text(e).contains('_') {
            group3(digits)
        } else {
            digits.to_string()
        };
        if neg { format!("-{grouped}") } else { grouped }
    }

    fn float_lit(&self, e: &Expr, value: f64) -> String {
        let text: String = self
            .source_text(e)
            .chars()
            .filter(|c| c.is_ascii_digit() || *c == '.' || *c == '_')
            .collect();
        let (ip, fp) = match text.split_once('.') {
            Some((i, f)) => (i.to_string(), f.to_string()),
            None => (text.clone(), String::new()),
        };
        let id = ip.replace('_', "");
        let id = id.trim_start_matches('0');
        let id = if id.is_empty() { "0" } else { id };
        let is = if ip.contains('_') {
            group3(id)
        } else {
            id.to_string()
        };
        let fd = fp.replace('_', "");
        let fd = fd.trim_end_matches('0');
        let fd = if fd.is_empty() { "0" } else { fd };
        let sign = if value.is_sign_negative() { "-" } else { "" };
        format!("{sign}{is}.{fd}")
    }
}

fn fn_has_clauses(f: &FnDecl) -> bool {
    !f.effects.is_empty()
        || !f.requires.is_empty()
        || !f.raises.is_empty()
        || !f.ensures.is_empty()
        || !f.on_raise.is_empty()
        || !f.examples.is_empty()
}

fn is_multi(item: &Item) -> bool {
    match item {
        Item::Type(t) => matches!(t.body, TypeBody::Record { .. }),
        Item::Fn(f) => fn_has_clauses(f),
        _ => true,
    }
}

fn bin_mins(op: BinOp) -> (u8, u8) {
    match op {
        BinOp::Implies => (3, 2),
        BinOp::Or => (3, 4),
        BinOp::And => (4, 5),
        BinOp::BitOr => (7, 8),
        BinOp::BitAnd => (8, 9),
        BinOp::Add | BinOp::Sub => (9, 10),
        BinOp::Mul | BinOp::Div | BinOp::FloorDiv | BinOp::Mod => (10, 11),
        BinOp::Pow => (13, 11),
    }
}

fn child_exprs(e: &Expr) -> Vec<&Expr> {
    let mut out = Vec::new();
    match &e.kind {
        ExprKind::List { items } | ExprKind::Set { items } | ExprKind::Tuple { items } => {
            out.extend(items);
        }
        ExprKind::Map { entries } => {
            for en in entries {
                out.push(&en.key);
                out.push(&en.value);
            }
        }
        ExprKind::Call { func, args } => {
            out.push(func);
            out.extend(args.iter().map(|a| &a.value));
        }
        ExprKind::Attr { obj, .. } | ExprKind::Unary { operand: obj, .. } => out.push(obj),
        ExprKind::Index { obj, index } => {
            out.push(obj);
            out.push(index);
        }
        ExprKind::Slice { obj, lo, hi } => {
            out.push(obj);
            if let Some(x) = lo {
                out.push(x);
            }
            if let Some(x) = hi {
                out.push(x);
            }
        }
        ExprKind::Binary { left, right, .. } => {
            out.push(left);
            out.push(right);
        }
        ExprKind::Compare { first, rest } => {
            out.push(first);
            out.extend(rest.iter().map(|(_, x)| x));
        }
        ExprKind::IfElse {
            cond,
            then,
            otherwise,
        } => {
            out.push(then);
            out.push(cond);
            out.push(otherwise);
        }
        ExprKind::Comp {
            elt,
            value,
            clauses,
            ..
        } => {
            out.push(elt);
            if let Some(v) = value {
                out.push(v);
            }
            for c in clauses {
                out.push(&c.iter);
                out.extend(c.conds.iter());
            }
        }
        ExprKind::Is { operand, .. } => out.push(operand),
        _ => {}
    }
    out
}

fn group(s: String, cont: u32) -> String {
    if !s.contains('\n') {
        return format!("({s})");
    }
    let pad = " ".repeat(cont as usize);
    format!("(\n{pad}{s}\n{pad})")
}

/// Join pieces with commas, one piece per line when they start on different lines or any piece
/// already contains a break. The closing bracket stays on the last piece.
fn join_pieces(open: &str, close: &str, parts: &[(u32, String)], cont: u32) -> String {
    let broken =
        parts.iter().any(|(_, s)| s.contains('\n')) || parts.windows(2).any(|w| w[0].0 != w[1].0);
    if !broken {
        let inner = parts
            .iter()
            .map(|(_, s)| s.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        return format!("{open}{inner}{close}");
    }
    let pad = " ".repeat(cont as usize);
    let inner = parts
        .iter()
        .map(|(_, s)| format!("{pad}{s}"))
        .collect::<Vec<_>>()
        .join(",\n");
    format!("{open}\n{inner}{close}")
}

/// Binding strength used to decide parentheses; higher binds tighter.
fn prec(e: &Expr) -> u8 {
    match &e.kind {
        ExprKind::IfElse { .. } => 1,
        ExprKind::Binary { op, .. } => match op {
            BinOp::Implies => 2,
            BinOp::Or => 3,
            BinOp::And => 4,
            BinOp::BitOr => 7,
            BinOp::BitAnd => 8,
            BinOp::Add | BinOp::Sub => 9,
            BinOp::Mul | BinOp::Div | BinOp::FloorDiv | BinOp::Mod => 10,
            BinOp::Pow => 12,
        },
        ExprKind::Unary {
            op: UnaryOp::Not, ..
        } => 5,
        ExprKind::Unary {
            op: UnaryOp::Neg, ..
        } => 11,
        ExprKind::Compare { .. } | ExprKind::Is { .. } => 6,
        ExprKind::Int { value } if value.starts_with('-') => 11,
        ExprKind::Float { value } if value.is_sign_negative() => 11,
        ExprKind::Call { .. }
        | ExprKind::Attr { .. }
        | ExprKind::Index { .. }
        | ExprKind::Slice { .. } => 13,
        ExprKind::Comp {
            kind: CompKind::Gen,
            ..
        } => 0,
        _ => 14,
    }
}

pub(crate) fn binop_text(op: BinOp) -> &'static str {
    match op {
        BinOp::Add => "+",
        BinOp::Sub => "-",
        BinOp::Mul => "*",
        BinOp::Div => "/",
        BinOp::FloorDiv => "//",
        BinOp::Mod => "%",
        BinOp::Pow => "**",
        BinOp::And => "and",
        BinOp::Or => "or",
        BinOp::Implies => "implies",
        BinOp::BitOr => "|",
        BinOp::BitAnd => "&",
    }
}

pub(crate) fn cmp_text(op: CmpOp) -> &'static str {
    match op {
        CmpOp::Eq => "==",
        CmpOp::Ne => "!=",
        CmpOp::Lt => "<",
        CmpOp::Le => "<=",
        CmpOp::Gt => ">",
        CmpOp::Ge => ">=",
        CmpOp::In => "in",
        CmpOp::NotIn => "not in",
    }
}

fn group3(digits: &str) -> String {
    let b = digits.as_bytes();
    let mut s = String::new();
    for (i, c) in b.iter().enumerate() {
        if i > 0 && (b.len() - i).is_multiple_of(3) {
            s.push('_');
        }
        s.push(*c as char);
    }
    s
}

/// A string literal in canonical form. In f-strings, braces are doubled.
pub(crate) fn quote(s: &str, fstr: bool) -> String {
    let mut out = String::from("\"");
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            '{' if fstr => out.push_str("{{"),
            '}' if fstr => out.push_str("}}"),
            c if c.is_control() => out.push_str(&format!("\\u{{{:X}}}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
