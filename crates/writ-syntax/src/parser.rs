//! Recursive-descent parser from tokens to the AST in `ast.rs`.
//!
//! Errors are reported with stable codes and the parser resynchronizes at the next line of the
//! enclosing block, so one run reports several errors. "Soft" errors (clause order, header order,
//! reserved names, number spelling) leave a complete AST that `writ fmt` can print; any other error
//! makes `parse` return no AST.

use std::collections::HashMap;

use crate::ast::*;
use crate::diag::{Diagnostic, nearest};
use crate::lexer::{self, Comment, FPiece, Sym, Tok, Token};
use crate::names::{is_keyword, is_special, rename_reserved};
use crate::pos::SourceMap;
use crate::walk;

/// Function clauses in their required order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Clause {
    Effects,
    Requires,
    Raises,
    Ensures,
    OnRaise,
    Examples,
}

impl Clause {
    pub(crate) fn header(self) -> &'static str {
        match self {
            Clause::Effects => "effects:",
            Clause::Requires => "requires:",
            Clause::Raises => "raises:",
            Clause::Ensures => "ensures:",
            Clause::OnRaise => "on raise:",
            Clause::Examples => "examples:",
        }
    }
}

/// Source lines of constructs the AST does not record, for the formatter.
#[derive(Debug, Default)]
pub(crate) struct Trivia {
    /// Keyed by the `FnDecl` span start: each clause header and its line.
    pub clause_lines: HashMap<u32, Vec<(Clause, u32)>>,
    /// Keyed by the `LawDecl` span start: the `forall` line and the `requires:` line.
    pub law_lines: HashMap<u32, (u32, Option<u32>)>,
    pub comments: Vec<Comment>,
    /// Start of every logical line: (line, indentation).
    pub lines: Vec<(u32, u32)>,
}

pub(crate) struct Parsed {
    pub file: Option<File>,
    pub trivia: Trivia,
    pub diags: Vec<Diagnostic>,
}

pub(crate) fn parse(src: &str, path: &str) -> Parsed {
    let sm = SourceMap::new(path, src);
    let mut diags = Vec::new();
    let lexed = lexer::lex(&sm, &mut diags);
    let lex_lines = diags.iter().map(|d| d.line).collect();
    let mut p = Parser {
        sm: &sm,
        toks: lexed.tokens,
        pos: 0,
        prev_end: 0,
        depth: 0,
        diags,
        hard: lexed.hard_error,
        lex_lines,
        trivia: Trivia {
            comments: lexed.comments,
            lines: lexed.lines,
            ..Trivia::default()
        },
    };
    let file = p.file();
    let mut file = if p.hard { None } else { file };
    if let Some(f) = file.as_mut() {
        walk::renumber(f);
    }
    Parsed {
        file,
        trivia: p.trivia,
        diags: p.diags,
    }
}

/// An error was reported; the caller resynchronizes.
pub(crate) struct Fail;

type PResult<T> = Result<T, Fail>;

struct Parser<'s, 'a> {
    sm: &'s SourceMap<'a>,
    toks: Vec<Token>,
    pos: usize,
    prev_end: u32,
    depth: i32,
    diags: Vec<Diagnostic>,
    hard: bool,
    /// Lines with a lexical error; parse errors there are consequences and are not reported.
    lex_lines: std::collections::BTreeSet<u32>,
    trivia: Trivia,
}

fn describe(t: &Tok) -> String {
    match t {
        Tok::Word(w) => format!("`{w}`"),
        Tok::Int(v) => format!("number `{v}`"),
        Tok::Float(v) => format!("number `{v}`"),
        Tok::Str(_) => "a string".into(),
        Tok::FStr(_) => "an f-string".into(),
        Tok::Sym(s) => format!("`{}`", s.text()),
        Tok::Newline => "end of line".into(),
        Tok::Indent => "an indented line".into(),
        Tok::Dedent => "end of block".into(),
        Tok::Eof => "end of file".into(),
    }
}

const CLAUSE_WORDS: &[&str] = &[
    "effects", "requires", "raises", "ensures", "on raise", "examples",
];
const ITEM_WORDS: &[&str] = &["type", "enum", "port", "audit port", "def", "fn", "law"];

impl<'s, 'a> Parser<'s, 'a> {
    // ---- token helpers -------------------------------------------------------------------

    fn tok(&self) -> &Tok {
        &self.toks[self.pos].tok
    }

    fn tok_at(&self, k: usize) -> &Tok {
        self.toks.get(self.pos + k).map_or(&Tok::Eof, |t| &t.tok)
    }

    fn cur_span(&self) -> Span {
        self.toks[self.pos].span
    }

    fn bump(&mut self) -> Token {
        let t = self.toks[self.pos].clone();
        if !matches!(t.tok, Tok::Eof) {
            self.pos += 1;
        }
        match t.tok {
            Tok::Indent => self.depth += 1,
            Tok::Dedent => self.depth -= 1,
            Tok::Newline | Tok::Eof => {}
            _ => self.prev_end = t.span.end,
        }
        t
    }

    fn is_word(&self, w: &str) -> bool {
        matches!(self.tok(), Tok::Word(x) if x == w)
    }

    fn is_sym(&self, s: Sym) -> bool {
        matches!(self.tok(), Tok::Sym(x) if *x == s)
    }

    fn eat_sym(&mut self, s: Sym) -> bool {
        if self.is_sym(s) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn eat_word(&mut self, w: &str) -> bool {
        if self.is_word(w) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn span_from(&self, start: Span) -> Span {
        Span {
            start: start.start,
            end: self.prev_end.max(start.start),
            line: start.line,
            col: start.col,
        }
    }

    fn join(a: Span, b: Span) -> Span {
        Span {
            start: a.start,
            end: b.end.max(a.end),
            line: a.line,
            col: a.col,
        }
    }

    fn mk(&self, span: Span, kind: ExprKind) -> Expr {
        Expr { id: 0, span, kind }
    }

    // ---- errors --------------------------------------------------------------------------

    fn hard_error(&mut self, d: Diagnostic) -> Fail {
        self.hard = true;
        if !self.lex_lines.contains(&d.line) {
            self.diags.push(d);
        }
        Fail
    }

    fn soft_error(&mut self, d: Diagnostic) {
        if !self.lex_lines.contains(&d.line) {
            self.diags.push(d);
        }
    }

    /// "expected X, found <current token>".
    fn unexpected(&mut self, expected: &str, fix: Option<String>) -> Fail {
        let span = self.cur_span();
        let found = describe(self.tok());
        let fix = fix.or_else(|| match self.tok() {
            Tok::Sym(Sym::Assign) => Some("use `==` to compare values".to_string()),
            Tok::Indent => Some(
                "remove the extra indentation, or wrap a long expression in parentheses to continue it on the next line"
                    .to_string(),
            ),
            Tok::Newline if expected != "end of line" => Some(format!(
                "complete the line with {expected}, or wrap the expression in parentheses to continue it on the next line"
            )),
            _ => None,
        });
        let mut d = self
            .sm
            .error(
                "E_SYNTAX",
                span,
                format!("expected {expected}, found {found}"),
            )
            .with_expected(expected.to_string())
            .with_found(found);
        if let Some(f) = fix {
            d = d.with_fix(f);
        }
        self.hard_error(d)
    }

    fn expect_sym(&mut self, s: Sym) -> PResult<Span> {
        if self.is_sym(s) {
            let sp = self.cur_span();
            self.bump();
            Ok(sp)
        } else {
            Err(self.unexpected(&format!("`{}`", s.text()), None))
        }
    }

    fn end_line(&mut self) -> PResult<()> {
        match self.tok() {
            Tok::Newline => {
                self.bump();
                Ok(())
            }
            Tok::Eof | Tok::Dedent => Ok(()),
            _ => Err(self.unexpected("end of line", None)),
        }
    }

    /// Skip to the start of the next line at block depth `target`.
    fn sync(&mut self, target: i32) {
        if self.pos > 0
            && matches!(self.toks[self.pos - 1].tok, Tok::Newline | Tok::Dedent)
            && self.depth == target
            && !matches!(self.tok(), Tok::Indent)
        {
            return;
        }
        loop {
            match self.tok() {
                Tok::Eof => return,
                Tok::Dedent if self.depth <= target => return,
                _ => {}
            }
            let t = self.bump();
            let boundary = matches!(t.tok, Tok::Newline | Tok::Dedent);
            if boundary && self.depth == target && !matches!(self.tok(), Tok::Indent) {
                return;
            }
        }
    }

    /// Parse the lines of an already-opened block until its `DEDENT`.
    fn block<T>(&mut self, mut line: impl FnMut(&mut Self) -> PResult<T>) -> Vec<T> {
        let d = self.depth;
        let mut out = Vec::new();
        loop {
            match self.tok() {
                Tok::Dedent => {
                    self.bump();
                    break;
                }
                Tok::Eof => break,
                _ => {}
            }
            let before = self.pos;
            match line(self) {
                Ok(x) => out.push(x),
                Err(Fail) => self.sync(d),
            }
            if self.pos == before {
                self.bump();
                self.sync(d);
            }
        }
        out
    }

    /// `:` NEWLINE INDENT.
    fn block_start(&mut self, what: &str) -> PResult<()> {
        self.expect_sym(Sym::Colon)?;
        if !matches!(self.tok(), Tok::Newline) {
            let fix = format!(
                "move the content after `{what}:` to the next line, indented 4 more spaces"
            );
            return Err(self.unexpected("end of line", Some(fix)));
        }
        self.bump();
        if !matches!(self.tok(), Tok::Indent) {
            let fix = format!("indent the lines of the `{what}` block by 4 spaces");
            return Err(self.unexpected("an indented block", Some(fix)));
        }
        self.bump();
        Ok(())
    }

    // ---- names ---------------------------------------------------------------------------

    /// A record or variant field. Any identifier is a field name, reserved words included
    /// (`state: str`, `e.type`, `Event(type="x")`). Reserved words stay reserved everywhere else.
    fn field_name(&mut self) -> PResult<Ident> {
        let Tok::Word(w) = self.tok().clone() else {
            return Err(self.unexpected("a field name", None));
        };
        let span = self.cur_span();
        self.bump();
        Ok(Ident { name: w, span })
    }

    /// A name being declared. Reserved words are reported but parsing continues.
    fn decl_name(&mut self, what: &str) -> PResult<Ident> {
        let Tok::Word(w) = self.tok().clone() else {
            return Err(self.unexpected(&format!("a {what} name"), None));
        };
        let span = self.cur_span();
        if is_keyword(&w) && matches!(w.as_str(), "true" | "false" | "none") {
            return Err(self.unexpected(&format!("a {what} name"), None));
        }
        self.bump();
        if is_keyword(&w) || is_special(&w) {
            let d = self
                .sm
                .error(
                    "E_RESERVED",
                    span,
                    format!("`{w}` is a reserved word and cannot name a {what}"),
                )
                .with_found(format!("`{w}`"))
                .with_fix(format!(
                    "rename it, for example to `{}`",
                    rename_reserved(&w)
                ));
            self.soft_error(d);
        }
        Ok(Ident { name: w, span })
    }

    /// A reference to a declared name (variant, port parameter, imported name).
    fn ref_name(&mut self, what: &str) -> PResult<Ident> {
        match self.tok().clone() {
            Tok::Word(w) if !is_keyword(&w) => {
                let span = self.cur_span();
                self.bump();
                Ok(Ident { name: w, span })
            }
            _ => Err(self.unexpected(&format!("a {what} name"), None)),
        }
    }

    // ---- file ----------------------------------------------------------------------------

    fn file(&mut self) -> Option<File> {
        let module = self.header();
        let mut binds = Vec::new();
        let mut uses = Vec::new();
        let mut items = Vec::new();
        loop {
            let before = self.pos;
            let tok = self.tok().clone();
            match tok {
                Tok::Eof => break,
                Tok::Newline | Tok::Dedent => {
                    self.bump();
                }
                Tok::Indent => {
                    let d = self
                        .sm
                        .error("E_INDENT", self.cur_span(), "unexpected indentation")
                        .with_expected("a top-level item at column 1")
                        .with_fix("remove the indentation; only lines inside a block are indented");
                    self.hard_error(d);
                    self.sync(0);
                }
                Tok::Word(w) => {
                    let r = match w.as_str() {
                        "bind" => {
                            if !uses.is_empty() || !items.is_empty() {
                                self.header_order("bind", "`use` lines and items");
                            }
                            self.bind().map(|b| binds.push(b))
                        }
                        "use" => {
                            if !items.is_empty() {
                                self.header_order("use", "items");
                            }
                            self.use_line().map(|u| uses.push(u))
                        }
                        "type" | "enum" | "port" | "def" | "fn" | "law" => {
                            self.item().map(|i| items.push(i))
                        }
                        "audit" if matches!(self.tok_at(1), Tok::Word(p) if p == "port") => {
                            self.item().map(|i| items.push(i))
                        }
                        "writ" => {
                            let d = self
                                .sm
                                .error(
                                    "E_HEADER",
                                    self.cur_span(),
                                    "a contract has exactly one `writ <module>` line",
                                )
                                .with_fix("remove this line");
                            Err(self.hard_error(d))
                        }
                        other => {
                            let fix = match nearest(
                                other,
                                ["type", "enum", "port", "def", "fn", "law"],
                            ) {
                                Some(s) => format!("did you mean `{s}`?"),
                                None => match other {
                                    "struct" | "record" | "class" => {
                                        "declare records with `type Name:`".into()
                                    }
                                    "function" | "func" => "declare functions with `fn`".into(),
                                    _ => format!(
                                        "start the line with one of: {}",
                                        ITEM_WORDS.join(", ")
                                    ),
                                },
                            };
                            Err(self
                                .unexpected("an item (type, enum, port, def, fn, law)", Some(fix)))
                        }
                    };
                    if r.is_err() {
                        self.sync(0);
                    }
                }
                _ => {
                    let _ = self.unexpected("an item (type, enum, port, def, fn, law)", None);
                    self.sync(0);
                }
            }
            if self.pos == before {
                self.bump();
                self.sync(0);
            }
        }
        let module = module?;
        Some(File {
            module,
            binds,
            uses,
            items,
            span: Span {
                start: 0,
                end: self.sm.src.len() as u32,
                line: 1,
                col: 1,
            },
        })
    }

    fn header_order(&mut self, what: &str, after: &str) {
        let d = self
            .sm
            .error(
                "E_HEADER_ORDER",
                self.cur_span(),
                format!("`{what}` lines must come before {after}"),
            )
            .with_expected("`writ`, then `bind` lines, then `use` lines, then items")
            .with_fix(format!(
                "move line {} up to the header block below `writ <module>` (or run `writ fmt`)",
                self.cur_span().line
            ));
        self.soft_error(d);
    }

    fn header(&mut self) -> Option<Ident> {
        if self.is_word("writ") {
            self.bump();
            match self.decl_name("module") {
                Ok(id) => {
                    if self.end_line().is_err() {
                        self.sync(0);
                    }
                    Some(id)
                }
                Err(Fail) => {
                    self.sync(0);
                    None
                }
            }
        } else {
            let stem = std::path::Path::new(self.sm.path)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("module")
                .to_string();
            let found = describe(self.tok());
            let d = self
                .sm
                .error(
                    "E_HEADER",
                    self.cur_span(),
                    "a contract must start with `writ <module>`",
                )
                .with_expected("`writ`")
                .with_found(found)
                .with_fix(format!("add `writ {stem}` as the first line"));
            self.hard_error(d);
            None
        }
    }

    fn bind(&mut self) -> PResult<Bind> {
        let start = self.cur_span();
        self.bump();
        let lang = match self.tok() {
            Tok::Word(w) if w == "python" => BindLang::Python,
            Tok::Word(w) if w == "typescript" => BindLang::Typescript,
            Tok::Word(w) if w == "writ" => BindLang::Writ,
            _ => {
                return Err(self.unexpected(
                    "`python` or `typescript`",
                    Some("write `bind python \"src/module.py\"`".into()),
                ));
            }
        };
        self.bump();
        let Tok::Str(path) = self.tok().clone() else {
            return Err(self.unexpected(
                "a quoted path",
                Some(
                    "write the implementation path in double quotes, relative to the project root"
                        .into(),
                ),
            ));
        };
        self.bump();
        let naming = if self.eat_word("camelcase") {
            Naming::Camel
        } else {
            Naming::Verbatim
        };
        let span = self.span_from(start);
        self.end_line()?;
        Ok(Bind {
            lang,
            path,
            naming,
            span,
        })
    }

    fn use_line(&mut self) -> PResult<Use> {
        let start = self.cur_span();
        self.bump();
        let module = self.ref_name("module")?;
        if !self.is_sym(Sym::Dot) {
            return Err(self.unexpected(
                "`.`",
                Some(format!("write `use {}.{{Name, Other}}`", module.name)),
            ));
        }
        self.bump();
        let mut names = Vec::new();
        if self.eat_sym(Sym::LBrace) {
            while !self.is_sym(Sym::RBrace) {
                names.push(self.ref_name("imported")?);
                if !self.eat_sym(Sym::Comma) {
                    break;
                }
            }
            self.expect_sym(Sym::RBrace)?;
        } else {
            names.push(self.ref_name("imported")?);
        }
        if names.is_empty() {
            let d = self
                .sm
                .error("E_SYNTAX", self.span_from(start), "`use` imports no names")
                .with_fix(format!(
                    "list the names to import: `use {}.{{Name}}`",
                    module.name
                ));
            return Err(self.hard_error(d));
        }
        let span = self.span_from(start);
        self.end_line()?;
        Ok(Use {
            module,
            names,
            span,
        })
    }

    // ---- items ---------------------------------------------------------------------------

    fn item(&mut self) -> PResult<Item> {
        match self.tok() {
            Tok::Word(w) if w == "type" => self.type_decl(),
            Tok::Word(w) if w == "enum" => self.enum_decl(),
            Tok::Word(w) if w == "port" || w == "audit" => self.port_decl(),
            Tok::Word(w) if w == "def" => self.def_decl(),
            Tok::Word(w) if w == "fn" => self.fn_decl(),
            _ => self.law_decl(),
        }
    }

    fn type_decl(&mut self) -> PResult<Item> {
        let start = self.cur_span();
        self.bump();
        let name = self.decl_name("type")?;
        if self.eat_sym(Sym::Assign) {
            let ty = self.type_expr()?;
            let span = self.span_from(start);
            self.end_line()?;
            return Ok(Item::Type(TypeDecl {
                name,
                body: TypeBody::Alias { ty },
                span,
            }));
        }
        if !self.is_sym(Sym::Colon) {
            return Err(self.unexpected(
                "`=` (alias) or `:` (record)",
                Some(format!(
                    "write `type {} = <type>` or a record block `type {}:` with one field per line",
                    name.name, name.name
                )),
            ));
        }
        self.block_start("type")?;
        let mut fields = Vec::new();
        let mut invariant: Option<Expr> = None;
        self.block(|p| {
            if p.is_word("where") {
                let ws = p.cur_span();
                p.bump();
                let e = p.expr()?;
                p.end_line()?;
                if invariant.is_some() {
                    let d =
                        p.sm.error("E_SYNTAX", ws, "a record has at most one `where` invariant")
                            .with_fix("combine the invariants into one `where` line with `and`");
                    return Err(p.hard_error(d));
                }
                invariant = Some(e);
                return Ok(());
            }
            if let Some(inv) = &invariant {
                let d =
                    p.sm.error(
                        "E_CLAUSE_ORDER",
                        p.cur_span(),
                        "the record invariant `where ...` must be the last line",
                    )
                    .with_fix(format!(
                        "move the `where` line (line {}) below the last field (or run `writ fmt`)",
                        inv.span.line
                    ));
                p.soft_error(d);
            }
            let fs = p.cur_span();
            let fname = p.field_name()?;
            if !p.is_sym(Sym::Colon) {
                let fix = format!("write `{}: <type>`", fname.name);
                return Err(p.unexpected("`:` and the field type", Some(fix)));
            }
            p.bump();
            let ty = p.type_expr()?;
            let span = p.span_from(fs);
            p.end_line()?;
            fields.push(Field {
                name: fname,
                ty,
                span,
            });
            Ok(())
        });
        let span = self.span_from(start);
        if fields.is_empty() {
            let d = self
                .sm
                .error("E_SYNTAX", name.span, "a record needs at least one field")
                .with_fix(
                    "add a field line `name: type`, or declare an alias with `type Name = <type>`",
                );
            return Err(self.hard_error(d));
        }
        Ok(Item::Type(TypeDecl {
            name,
            body: TypeBody::Record { fields, invariant },
            span,
        }))
    }

    fn enum_decl(&mut self) -> PResult<Item> {
        let start = self.cur_span();
        self.bump();
        let name = self.decl_name("enum")?;
        self.block_start("enum")?;
        let variants = self.block(|p| {
            let vs = p.cur_span();
            let vname = p.decl_name("variant")?;
            let mut fields = Vec::new();
            if p.eat_sym(Sym::LParen) {
                if p.is_sym(Sym::RParen) {
                    let d =
                        p.sm.error(
                            "E_SYNTAX",
                            p.span_from(vs),
                            "a variant without fields is written without parentheses",
                        )
                        .with_fix(format!("write `{}`", vname.name));
                    return Err(p.hard_error(d));
                }
                while !p.is_sym(Sym::RParen) {
                    let fs = p.cur_span();
                    let fname = p.field_name()?;
                    p.expect_sym(Sym::Colon)?;
                    let ty = p.type_expr()?;
                    fields.push(Field {
                        name: fname,
                        ty,
                        span: p.span_from(fs),
                    });
                    if !p.eat_sym(Sym::Comma) {
                        break;
                    }
                }
                p.expect_sym(Sym::RParen)?;
            }
            let span = p.span_from(vs);
            p.end_line()?;
            Ok(Variant {
                name: vname,
                fields,
                span,
            })
        });
        let span = self.span_from(start);
        if variants.is_empty() {
            return Err(Fail);
        }
        Ok(Item::Enum(EnumDecl {
            name,
            variants,
            span,
        }))
    }

    fn port_decl(&mut self) -> PResult<Item> {
        let start = self.cur_span();
        let audit = self.eat_word("audit");
        if !self.eat_word("port") {
            return Err(self.unexpected("`port`", None));
        }
        let name = self.decl_name("port")?;
        self.block_start("port")?;
        let mut state = Vec::new();
        let mut methods = Vec::new();
        self.block(|p| {
            if p.is_word("state") {
                let ss = p.cur_span();
                p.bump();
                let sname = p.decl_name("state variable")?;
                if !p.is_sym(Sym::Colon) {
                    let fix = format!("write `state {}: <type>`", sname.name);
                    return Err(p.unexpected("`:` and the state type", Some(fix)));
                }
                p.bump();
                let ty = p.type_expr()?;
                let init = if p.eat_sym(Sym::Assign) {
                    Some(p.expr()?)
                } else {
                    None
                };
                let span = p.span_from(ss);
                p.end_line()?;
                state.push(StateVar {
                    name: sname,
                    ty,
                    init,
                    span,
                });
                Ok(())
            } else if p.is_word("fn") {
                methods.push(p.port_method()?);
                Ok(())
            } else {
                Err(p.unexpected(
                    "`state` or `fn` in a port",
                    Some("a port holds `state name: T` lines and `fn method(...)` lines".into()),
                ))
            }
        });
        let span = self.span_from(start);
        if state.is_empty() && methods.is_empty() {
            return Err(Fail);
        }
        Ok(Item::Port(PortDecl {
            name,
            audit,
            state,
            methods,
            span,
        }))
    }

    fn port_method(&mut self) -> PResult<PortMethod> {
        let start = self.cur_span();
        self.bump();
        let name = self.decl_name("method")?;
        let params = self.params()?;
        let ret = if self.eat_sym(Sym::Arrow) {
            Some(self.type_expr()?)
        } else {
            None
        };
        let body = if self.is_sym(Sym::Colon) {
            self.block_start("fn")?;
            let bs = self.cur_span();
            let stmts = self.block(|p| p.stmt());
            Some(Block {
                stmts,
                span: self.span_from(bs),
            })
        } else {
            self.end_line()?;
            None
        };
        Ok(PortMethod {
            name,
            params,
            ret,
            body,
            span: self.span_from(start),
        })
    }

    fn stmt(&mut self) -> PResult<Stmt> {
        let start = self.cur_span();
        if self.eat_word("return") {
            let value = self.expr()?;
            let span = self.span_from(start);
            self.end_line()?;
            return Ok(Stmt::Return { value, span });
        }
        if matches!(self.tok(), Tok::Word(_)) && matches!(self.tok_at(1), Tok::Sym(Sym::Assign)) {
            let target = self.decl_name("local")?;
            self.bump();
            let value = self.expr()?;
            let span = self.span_from(start);
            self.end_line()?;
            return Ok(Stmt::Assign {
                target,
                value,
                span,
            });
        }
        Err(self.unexpected(
            "`name = expression` or `return expression`",
            Some("a body holds `name = expression` lines followed by `return expression`".into()),
        ))
    }

    fn params(&mut self) -> PResult<Vec<Param>> {
        self.expect_sym(Sym::LParen)?;
        let mut ps = Vec::new();
        while !self.is_sym(Sym::RParen) {
            let start = self.cur_span();
            let mutable = self.is_word("mut") && matches!(self.tok_at(1), Tok::Word(_)) && {
                self.bump();
                true
            };
            let name = self.decl_name("parameter")?;
            if !self.is_sym(Sym::Colon) {
                let fix = format!("write `{}: <type>`", name.name);
                return Err(self.unexpected("`:` and the parameter type", Some(fix)));
            }
            self.bump();
            let ty = self.type_expr()?;
            ps.push(Param {
                name,
                ty,
                mutable,
                span: self.span_from(start),
            });
            if !self.eat_sym(Sym::Comma) {
                break;
            }
        }
        self.expect_sym(Sym::RParen)?;
        Ok(ps)
    }

    fn def_decl(&mut self) -> PResult<Item> {
        let start = self.cur_span();
        self.bump();
        let name = self.decl_name("def")?;
        let params = self.params()?;
        if !self.eat_sym(Sym::Arrow) {
            let fix = format!("add the return type: `def {}(...) -> <type>:`", name.name);
            return Err(self.unexpected("`->` and a return type", Some(fix)));
        }
        let ret = self.type_expr()?;
        self.block_start("def")?;
        let bs = self.cur_span();
        let stmts = self.block(|p| p.stmt());
        let body = Block {
            stmts,
            span: self.span_from(bs),
        };
        Ok(Item::Def(DefDecl {
            name,
            params,
            ret,
            body,
            span: self.span_from(start),
        }))
    }

    fn fn_decl(&mut self) -> PResult<Item> {
        let start = self.cur_span();
        self.bump();
        let name = self.decl_name("function")?;
        let params = self.params()?;
        let ret = if self.eat_sym(Sym::Arrow) {
            Some(self.type_expr()?)
        } else {
            None
        };
        let mut fd = FnDecl {
            name,
            params,
            ret,
            effects: Vec::new(),
            requires: Vec::new(),
            raises: Vec::new(),
            ensures: Vec::new(),
            on_raise: Vec::new(),
            examples: Vec::new(),
            span: start,
        };
        if !self.is_sym(Sym::Colon) {
            fd.span = self.span_from(start);
            self.end_line()?;
            return Ok(Item::Fn(fd));
        }
        self.bump();
        if !matches!(self.tok(), Tok::Newline) {
            return Err(self.unexpected(
                "end of line",
                Some(
                    "put each clause on its own line below the signature, indented 4 spaces".into(),
                ),
            ));
        }
        self.bump();
        if !matches!(self.tok(), Tok::Indent) {
            let d = self
                .sm
                .error(
                    "E_SYNTAX",
                    self.span_from(start),
                    "a function signature ending in `:` needs an indented clause block",
                )
                .with_fix(
                    "remove the trailing `:` (a function without clauses is one line), or add clauses below it",
                );
            return Err(self.hard_error(d));
        }
        self.bump();
        let mut headers: Vec<(Clause, u32)> = Vec::new();
        self.block(|p| {
            let hs = p.cur_span();
            let word = match p.tok() {
                Tok::Word(w) => w.clone(),
                _ => String::new(),
            };
            let clause = match word.as_str() {
                "effects" => Clause::Effects,
                "requires" => Clause::Requires,
                "raises" => Clause::Raises,
                "ensures" => Clause::Ensures,
                "on" => Clause::OnRaise,
                "examples" => Clause::Examples,
                _ => {
                    let fix = match nearest(&word, CLAUSE_WORDS.iter().copied()) {
                        Some(s) => format!("did you mean `{s}:`?"),
                        None => "put this line inside a clause block such as `ensures:`".to_string(),
                    };
                    return Err(p.unexpected(
                        "a clause (effects, requires, raises, ensures, on raise, examples)",
                        Some(fix),
                    ));
                }
            };
            p.bump();
            if clause == Clause::OnRaise && !p.eat_word("raise") {
                return Err(p.unexpected("`raise`", Some("write `on raise:`".into())));
            }
            if let Some((_, line)) = headers.iter().find(|(c, _)| *c == clause) {
                let d = p
                    .sm
                    .error(
                        "E_CLAUSE_DUPLICATE",
                        hs,
                        format!("second `{}` block in `{}`", clause.header(), fd.name.name),
                    )
                    .with_fix(format!(
                        "merge its lines into the `{}` block on line {line} (or run `writ fmt`)",
                        clause.header()
                    ));
                p.soft_error(d);
            } else if let Some(&(later, line)) =
                headers.iter().filter(|(c, _)| *c > clause).max_by_key(|(c, _)| *c)
            {
                let d = p
                    .sm
                    .error(
                        "E_CLAUSE_ORDER",
                        hs,
                        format!(
                            "`{}` must come before `{}`",
                            clause.header(),
                            later.header()
                        ),
                    )
                    .with_expected(
                        "clauses in the order effects, requires, raises, ensures, on raise, examples",
                    )
                    .with_found(format!(
                        "`{}` after `{}` (line {line})",
                        clause.header(),
                        later.header()
                    ))
                    .with_fix(format!(
                        "move the `{}` block (line {}) above the `{}` block (line {line}), or run `writ fmt`",
                        clause.header(),
                        hs.line,
                        later.header()
                    ));
                p.soft_error(d);
            }
            headers.push((clause, hs.line));
            match clause {
                Clause::Effects => {
                    p.expect_sym(Sym::Colon)?;
                    if matches!(p.tok(), Tok::Newline) {
                        return Err(p.unexpected(
                            "port parameter names",
                            Some("list the ports on the same line: `effects: events, log`".into()),
                        ));
                    }
                    loop {
                        let n = p.ref_name("port parameter")?;
                        fd.effects.push(n);
                        if !p.eat_sym(Sym::Comma) {
                            break;
                        }
                    }
                    p.end_line()?;
                }
                Clause::Requires | Clause::Ensures | Clause::OnRaise => {
                    let what = clause.header().trim_end_matches(':');
                    p.block_start(what)?;
                    let es = p.block(|p| {
                        let e = p.expr()?;
                        p.end_line()?;
                        Ok(e)
                    });
                    match clause {
                        Clause::Requires => fd.requires.extend(es),
                        Clause::Ensures => fd.ensures.extend(es),
                        _ => fd.on_raise.extend(es),
                    }
                }
                Clause::Raises => {
                    p.block_start("raises")?;
                    let rs = p.block(|p| {
                        let rs = p.cur_span();
                        let variant = p.ref_name("error variant")?;
                        let when = if p.eat_word("when") {
                            Some(p.expr()?)
                        } else {
                            None
                        };
                        let span = p.span_from(rs);
                        p.end_line()?;
                        Ok(RaiseClause {
                            variant,
                            when,
                            span,
                        })
                    });
                    fd.raises.extend(rs);
                }
                Clause::Examples => {
                    p.block_start("examples")?;
                    let xs = p.block(|p| {
                        let es = p.cur_span();
                        let expr = p.expr()?;
                        let raises = if p.eat_word("raises") {
                            Some(p.ref_name("error variant")?)
                        } else {
                            None
                        };
                        let span = p.span_from(es);
                        p.end_line()?;
                        Ok(Example { expr, raises, span })
                    });
                    fd.examples.extend(xs);
                }
            }
            Ok(())
        });
        fd.span = self.span_from(start);
        self.trivia.clause_lines.insert(fd.span.start, headers);
        Ok(Item::Fn(fd))
    }

    fn law_decl(&mut self) -> PResult<Item> {
        let start = self.cur_span();
        self.bump();
        let name = self.decl_name("law")?;
        self.block_start("law")?;
        let mut binders: Vec<Param> = Vec::new();
        let mut forall_line = None;
        let mut requires_line = None;
        let mut requires = Vec::new();
        let mut body: Option<Expr> = None;
        self.block(|p| {
            let ls = p.cur_span();
            if p.is_word("forall") {
                if forall_line.is_some() || body.is_some() || requires_line.is_some() {
                    let d = p
                        .sm
                        .error("E_SYNTAX", ls, "`forall` must be the first line of a law, once")
                        .with_fix("bind every variable on the first line: `forall a: A, b: B`");
                    return Err(p.hard_error(d));
                }
                p.bump();
                forall_line = Some(ls.line);
                loop {
                    let bs = p.cur_span();
                    if p.is_word("mut") {
                        return Err(p.unexpected(
                            "a binder name",
                            Some("remove `mut`; law binders are never mutated".into()),
                        ));
                    }
                    let bname = p.decl_name("binder")?;
                    if !p.is_sym(Sym::Colon) {
                        let fix = format!("write `{}: <type>`", bname.name);
                        return Err(p.unexpected("`:` and the binder type", Some(fix)));
                    }
                    p.bump();
                    let ty = p.type_expr()?;
                    binders.push(Param {
                        name: bname,
                        ty,
                        mutable: false,
                        span: p.span_from(bs),
                    });
                    if !p.eat_sym(Sym::Comma) {
                        break;
                    }
                }
                return p.end_line();
            }
            if forall_line.is_none() {
                let d = p
                    .sm
                    .error("E_SYNTAX", ls, "a law starts with a `forall` line")
                    .with_fix("add `forall name: Type, ...` as the first line of the law");
                return Err(p.hard_error(d));
            }
            if p.is_word("requires") {
                if body.is_some() || requires_line.is_some() {
                    let d = p
                        .sm
                        .error(
                            "E_SYNTAX",
                            ls,
                            "a law's `requires:` block comes once, between `forall` and the property",
                        )
                        .with_fix("move the `requires:` block directly below the `forall` line");
                    return Err(p.hard_error(d));
                }
                p.bump();
                requires_line = Some(ls.line);
                p.block_start("requires")?;
                requires = p.block(|p| {
                    let e = p.expr()?;
                    p.end_line()?;
                    Ok(e)
                });
                return Ok(());
            }
            let e = p.expr()?;
            p.end_line()?;
            if body.is_some() {
                let d = p
                    .sm
                    .error("E_SYNTAX", e.span, "a law has exactly one property line")
                    .with_fix("combine the properties into one line with `and`, or split them into separate laws");
                return Err(p.hard_error(d));
            }
            body = Some(e);
            Ok(())
        });
        let span = self.span_from(start);
        let Some(body) = body else {
            let d = self
                .sm
                .error(
                    "E_SYNTAX",
                    name.span,
                    format!("law `{}` has no property line", name.name),
                )
                .with_fix("add the property as the last line of the law");
            return Err(self.hard_error(d));
        };
        self.trivia.law_lines.insert(
            span.start,
            (forall_line.unwrap_or(span.line), requires_line),
        );
        Ok(Item::Law(LawDecl {
            name,
            binders,
            requires,
            body,
            span,
        }))
    }

    // ---- types ---------------------------------------------------------------------------

    fn type_expr(&mut self) -> PResult<TypeExpr> {
        let start = self.cur_span();
        let t = self.type_postfix()?;
        if self.eat_word("where") {
            let pred = self.expr()?;
            if self.is_sym(Sym::Question) {
                let fix = "write the optional refined type as `(T where ...)?`".to_string();
                return Err(self.unexpected("end of the refinement", Some(fix)));
            }
            return Ok(TypeExpr::Refined {
                base: Box::new(t),
                pred: Box::new(pred),
                span: self.span_from(start),
            });
        }
        Ok(t)
    }

    fn type_postfix(&mut self) -> PResult<TypeExpr> {
        let start = self.cur_span();
        let mut t = self.type_atom()?;
        while self.eat_sym(Sym::Question) {
            t = TypeExpr::Optional {
                inner: Box::new(t),
                span: self.span_from(start),
            };
        }
        Ok(t)
    }

    fn type_atom(&mut self) -> PResult<TypeExpr> {
        let start = self.cur_span();
        match self.tok().clone() {
            Tok::Word(w) if !is_keyword(&w) || w == "none" => {
                self.bump();
                let name = Ident {
                    name: w,
                    span: start,
                };
                let mut args = Vec::new();
                if self.eat_sym(Sym::LBracket) {
                    while !self.is_sym(Sym::RBracket) {
                        args.push(self.type_expr()?);
                        if !self.eat_sym(Sym::Comma) {
                            break;
                        }
                    }
                    self.expect_sym(Sym::RBracket)?;
                }
                Ok(TypeExpr::Named {
                    name,
                    args,
                    span: self.span_from(start),
                })
            }
            Tok::Sym(Sym::LParen) => {
                self.bump();
                let first = self.type_expr()?;
                if self.eat_sym(Sym::Comma) {
                    let mut items = vec![first];
                    while !self.is_sym(Sym::RParen) {
                        items.push(self.type_expr()?);
                        if !self.eat_sym(Sym::Comma) {
                            break;
                        }
                    }
                    self.expect_sym(Sym::RParen)?;
                    if items.len() < 2 {
                        let d = self
                            .sm
                            .error(
                                "E_SYNTAX",
                                self.span_from(start),
                                "a tuple type has at least two items",
                            )
                            .with_fix("remove the trailing comma and the parentheses");
                        return Err(self.hard_error(d));
                    }
                    return Ok(TypeExpr::Tuple {
                        items,
                        span: self.span_from(start),
                    });
                }
                self.expect_sym(Sym::RParen)?;
                Ok(first)
            }
            _ => Err(self.unexpected("a type", None)),
        }
    }

    // ---- expressions ---------------------------------------------------------------------

    fn expr(&mut self) -> PResult<Expr> {
        let then = self.implies()?;
        if self.eat_word("if") {
            let cond = self.implies()?;
            if !self.eat_word("else") {
                return Err(self.unexpected(
                    "`else`",
                    Some("a conditional expression is `a if condition else b`".into()),
                ));
            }
            let otherwise = self.expr()?;
            let span = Self::join(then.span, otherwise.span);
            return Ok(self.mk(
                span,
                ExprKind::IfElse {
                    cond: Box::new(cond),
                    then: Box::new(then),
                    otherwise: Box::new(otherwise),
                },
            ));
        }
        Ok(then)
    }

    fn binary(&self, op: BinOp, left: Expr, right: Expr) -> Expr {
        let span = Self::join(left.span, right.span);
        self.mk(
            span,
            ExprKind::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            },
        )
    }

    fn implies(&mut self) -> PResult<Expr> {
        let left = self.or()?;
        if self.eat_word("implies") {
            let right = self.implies()?;
            return Ok(self.binary(BinOp::Implies, left, right));
        }
        Ok(left)
    }

    fn or(&mut self) -> PResult<Expr> {
        let mut left = self.and()?;
        while self.eat_word("or") {
            let right = self.and()?;
            left = self.binary(BinOp::Or, left, right);
        }
        Ok(left)
    }

    fn and(&mut self) -> PResult<Expr> {
        let mut left = self.not()?;
        while self.eat_word("and") {
            let right = self.not()?;
            left = self.binary(BinOp::And, left, right);
        }
        Ok(left)
    }

    fn not(&mut self) -> PResult<Expr> {
        if self.is_word("not") {
            let start = self.cur_span();
            self.bump();
            let operand = self.not()?;
            let span = Self::join(start, operand.span);
            return Ok(self.mk(
                span,
                ExprKind::Unary {
                    op: UnaryOp::Not,
                    operand: Box::new(operand),
                },
            ));
        }
        self.comparison()
    }

    fn cmp_op(&self) -> Option<(CmpOp, usize)> {
        match self.tok() {
            Tok::Sym(Sym::EqEq) => Some((CmpOp::Eq, 1)),
            Tok::Sym(Sym::NotEq) => Some((CmpOp::Ne, 1)),
            Tok::Sym(Sym::Lt) => Some((CmpOp::Lt, 1)),
            Tok::Sym(Sym::Le) => Some((CmpOp::Le, 1)),
            Tok::Sym(Sym::Gt) => Some((CmpOp::Gt, 1)),
            Tok::Sym(Sym::Ge) => Some((CmpOp::Ge, 1)),
            Tok::Word(w) if w == "in" => Some((CmpOp::In, 1)),
            Tok::Word(w) if w == "not" && matches!(self.tok_at(1), Tok::Word(x) if x == "in") => {
                Some((CmpOp::NotIn, 2))
            }
            _ => None,
        }
    }

    fn comparison(&mut self) -> PResult<Expr> {
        let first = self.bitor()?;
        if self.eat_word("is") {
            if self.is_word("not") {
                return Err(self.unexpected(
                    "a variant name",
                    Some("`is not` is not supported; write `not x is Variant`".into()),
                ));
            }
            let variant = self.ref_name("variant")?;
            let span = Self::join(first.span, variant.span);
            let e = self.mk(
                span,
                ExprKind::Is {
                    operand: Box::new(first),
                    variant,
                },
            );
            if self.cmp_op().is_some() || self.is_word("is") {
                return Err(self.unexpected(
                    "end of the `is` test",
                    Some("`is` does not chain; wrap the test in parentheses".into()),
                ));
            }
            return Ok(e);
        }
        let mut rest = Vec::new();
        while let Some((op, n)) = self.cmp_op() {
            for _ in 0..n {
                self.bump();
            }
            rest.push((op, self.bitor()?));
        }
        if rest.is_empty() {
            return Ok(first);
        }
        if self.is_word("is") {
            return Err(self.unexpected(
                "end of the comparison",
                Some("`is` does not chain; wrap the comparison in parentheses".into()),
            ));
        }
        let span = Self::join(first.span, rest.last().map_or(first.span, |(_, e)| e.span));
        Ok(self.mk(
            span,
            ExprKind::Compare {
                first: Box::new(first),
                rest,
            },
        ))
    }

    fn bitor(&mut self) -> PResult<Expr> {
        let mut left = self.bitand()?;
        while self.eat_sym(Sym::Pipe) {
            let right = self.bitand()?;
            left = self.binary(BinOp::BitOr, left, right);
        }
        Ok(left)
    }

    fn bitand(&mut self) -> PResult<Expr> {
        let mut left = self.arith()?;
        while self.eat_sym(Sym::Amp) {
            let right = self.arith()?;
            left = self.binary(BinOp::BitAnd, left, right);
        }
        Ok(left)
    }

    fn arith(&mut self) -> PResult<Expr> {
        let mut left = self.term()?;
        loop {
            let op = match self.tok() {
                Tok::Sym(Sym::Plus) => BinOp::Add,
                Tok::Sym(Sym::Minus) => BinOp::Sub,
                _ => break,
            };
            self.bump();
            let right = self.term()?;
            left = self.binary(op, left, right);
        }
        Ok(left)
    }

    fn term(&mut self) -> PResult<Expr> {
        let mut left = self.unary()?;
        loop {
            let op = match self.tok() {
                Tok::Sym(Sym::Star) => BinOp::Mul,
                Tok::Sym(Sym::Slash) => BinOp::Div,
                Tok::Sym(Sym::DSlash) => BinOp::FloorDiv,
                Tok::Sym(Sym::Percent) => BinOp::Mod,
                _ => break,
            };
            self.bump();
            let right = self.unary()?;
            left = self.binary(op, left, right);
        }
        Ok(left)
    }

    fn unary(&mut self) -> PResult<Expr> {
        if self.is_sym(Sym::Minus) {
            let start = self.cur_span();
            self.bump();
            let operand = self.unary()?;
            let span = Self::join(start, operand.span);
            let kind = match &operand.kind {
                ExprKind::Int { value } if !value.starts_with('-') => ExprKind::Int {
                    value: if value == "0" {
                        "0".to_string()
                    } else {
                        format!("-{value}")
                    },
                },
                ExprKind::Float { value } if !value.is_sign_negative() => {
                    ExprKind::Float { value: -value }
                }
                _ => ExprKind::Unary {
                    op: UnaryOp::Neg,
                    operand: Box::new(operand),
                },
            };
            return Ok(self.mk(span, kind));
        }
        if self.is_sym(Sym::Plus) {
            return Err(self.unexpected(
                "an expression",
                Some("unary `+` is not supported; remove it".into()),
            ));
        }
        self.power()
    }

    fn power(&mut self) -> PResult<Expr> {
        let base = self.postfix()?;
        if self.eat_sym(Sym::DStar) {
            let exp = self.unary()?;
            return Ok(self.binary(BinOp::Pow, base, exp));
        }
        Ok(base)
    }

    fn postfix(&mut self) -> PResult<Expr> {
        let mut e = self.atom()?;
        loop {
            match self.tok() {
                Tok::Sym(Sym::LParen) => e = self.call(e)?,
                Tok::Sym(Sym::Dot) => {
                    self.bump();
                    // Field access accepts reserved words (`e.type`, `e.state`).
                    let Tok::Word(w) = self.tok().clone() else {
                        return Err(self.unexpected("a field or method name", None));
                    };
                    let name = Ident {
                        name: w,
                        span: self.cur_span(),
                    };
                    self.bump();
                    let span = Self::join(e.span, name.span);
                    e = self.mk(
                        span,
                        ExprKind::Attr {
                            obj: Box::new(e),
                            name,
                        },
                    );
                }
                Tok::Sym(Sym::LBracket) => e = self.subscript(e)?,
                _ => break,
            }
        }
        Ok(e)
    }

    fn call(&mut self, func: Expr) -> PResult<Expr> {
        self.bump();
        let mut args = Vec::new();
        let mut seen_kw = false;
        while !self.is_sym(Sym::RParen) {
            // Keyword names may be reserved (`Event(type="x")`, port constructors included).
            if matches!(self.tok(), Tok::Word(_)) && matches!(self.tok_at(1), Tok::Sym(Sym::Assign))
            {
                let Tok::Word(w) = self.tok().clone() else {
                    unreachable!()
                };
                let name = Ident {
                    name: w,
                    span: self.cur_span(),
                };
                self.bump();
                self.bump();
                let value = self.expr()?;
                args.push(Arg {
                    name: Some(name),
                    value,
                });
                seen_kw = true;
            } else {
                let value = self.expr()?;
                if self.is_word("for") {
                    if !args.is_empty() {
                        return Err(self.unexpected(
                            "`,` or `)`",
                            Some("a generator argument must be the only argument; use a list comprehension `[...]` otherwise".into()),
                        ));
                    }
                    let comp = self.comp_tail(CompKind::Gen, value, None)?;
                    args.push(Arg {
                        name: None,
                        value: comp,
                    });
                    if !self.is_sym(Sym::RParen) {
                        return Err(self.unexpected(
                            "`)`",
                            Some("a generator argument must be the only argument; use a list comprehension `[...]` otherwise".into()),
                        ));
                    }
                    break;
                }
                if seen_kw {
                    let d = self
                        .sm
                        .error(
                            "E_SYNTAX",
                            value.span,
                            "positional argument after a keyword argument",
                        )
                        .with_fix("move positional arguments before keyword arguments");
                    return Err(self.hard_error(d));
                }
                args.push(Arg { name: None, value });
            }
            if !self.eat_sym(Sym::Comma) {
                break;
            }
        }
        self.expect_sym(Sym::RParen)?;
        let span = self.span_from(func.span);
        Ok(self.mk(
            span,
            ExprKind::Call {
                func: Box::new(func),
                args,
            },
        ))
    }

    fn subscript(&mut self, obj: Expr) -> PResult<Expr> {
        self.bump();
        let lo = if self.is_sym(Sym::Colon) {
            None
        } else {
            Some(self.expr()?)
        };
        if self.eat_sym(Sym::Colon) {
            let hi = if self.is_sym(Sym::RBracket) {
                None
            } else {
                Some(self.expr()?)
            };
            if self.is_sym(Sym::Colon) {
                return Err(self.unexpected("`]`", Some("slice steps are not supported".into())));
            }
            self.expect_sym(Sym::RBracket)?;
            let span = self.span_from(obj.span);
            return Ok(self.mk(
                span,
                ExprKind::Slice {
                    obj: Box::new(obj),
                    lo: lo.map(Box::new),
                    hi: hi.map(Box::new),
                },
            ));
        }
        if self.is_sym(Sym::Comma) {
            return Err(self.unexpected(
                "`]`",
                Some("index with one expression; use a tuple `m[(a, b)]` for a tuple key".into()),
            ));
        }
        self.expect_sym(Sym::RBracket)?;
        let span = self.span_from(obj.span);
        let index = lo.expect("index present");
        Ok(self.mk(
            span,
            ExprKind::Index {
                obj: Box::new(obj),
                index: Box::new(index),
            },
        ))
    }

    fn target(&mut self) -> PResult<Target> {
        let paren = self.eat_sym(Sym::LParen);
        let mut names = vec![self.decl_name("loop variable")?];
        while self.eat_sym(Sym::Comma) {
            if paren && self.is_sym(Sym::RParen) {
                break;
            }
            names.push(self.decl_name("loop variable")?);
        }
        if paren {
            self.expect_sym(Sym::RParen)?;
        }
        if names.len() == 1 {
            Ok(Target::Name {
                name: names.pop().expect("one name"),
            })
        } else {
            Ok(Target::Tuple { names })
        }
    }

    /// The `for` clauses of a comprehension whose element is already parsed.
    fn comp_tail(&mut self, kind: CompKind, elt: Expr, value: Option<Expr>) -> PResult<Expr> {
        let mut clauses = Vec::new();
        while self.eat_word("for") {
            let target = self.target()?;
            if !self.eat_word("in") {
                return Err(self.unexpected("`in`", None));
            }
            let iter = self.or()?;
            let mut conds = Vec::new();
            while self.eat_word("if") {
                conds.push(self.or()?);
            }
            clauses.push(CompClause {
                target,
                iter,
                conds,
            });
        }
        let span = self.span_from(elt.span);
        Ok(self.mk(
            span,
            ExprKind::Comp {
                kind,
                elt: Box::new(elt),
                value: value.map(Box::new),
                clauses,
            },
        ))
    }

    fn atom(&mut self) -> PResult<Expr> {
        let start = self.cur_span();
        let tok = self.tok().clone();
        let kind = match tok {
            Tok::Int(value) => {
                self.bump();
                ExprKind::Int { value }
            }
            Tok::Float(value) => {
                self.bump();
                ExprKind::Float { value }
            }
            Tok::Str(value) => {
                self.bump();
                ExprKind::Str { value }
            }
            Tok::FStr(pieces) => {
                self.bump();
                let end = self.prev_end;
                let parts = self.fstring(pieces);
                self.prev_end = end;
                ExprKind::FStr { parts }
            }
            Tok::Word(w) => match w.as_str() {
                "true" | "false" => {
                    self.bump();
                    ExprKind::Bool { value: w == "true" }
                }
                "none" => {
                    self.bump();
                    ExprKind::None
                }
                _ if is_keyword(&w) => {
                    return Err(self.unexpected(
                        "an expression",
                        Some(format!(
                            "`{w}` is a reserved word and cannot start an expression"
                        )),
                    ));
                }
                _ => {
                    self.bump();
                    ExprKind::Name { name: w }
                }
            },
            Tok::Sym(Sym::LParen) => return self.paren(),
            Tok::Sym(Sym::LBracket) => return self.list(),
            Tok::Sym(Sym::LBrace) => return self.brace(),
            _ => return Err(self.unexpected("an expression", None)),
        };
        Ok(self.mk(self.span_from(start), kind))
    }

    fn fstring(&mut self, pieces: Vec<FPiece>) -> Vec<FPart> {
        let mut parts = Vec::new();
        for piece in pieces {
            match piece {
                FPiece::Lit(text) => parts.push(FPart::Lit { text }),
                FPiece::Expr(toks) => {
                    let saved_toks = std::mem::replace(&mut self.toks, toks);
                    let saved_pos = std::mem::replace(&mut self.pos, 0);
                    let r = self.expr();
                    if r.is_ok() && !matches!(self.tok(), Tok::Eof) {
                        let fix = match self.tok() {
                            Tok::Sym(Sym::Colon) => {
                                "format specs are not supported in f-strings; format the value in a `def`".to_string()
                            }
                            _ => "put one expression between the braces".to_string(),
                        };
                        let _ = self.unexpected("`}`", Some(fix));
                    }
                    self.toks = saved_toks;
                    self.pos = saved_pos;
                    if let Ok(expr) = r {
                        parts.push(FPart::Expr { expr });
                    }
                }
            }
        }
        parts
    }

    fn paren(&mut self) -> PResult<Expr> {
        let start = self.cur_span();
        self.bump();
        if self.eat_sym(Sym::RParen) {
            return Ok(self.mk(self.span_from(start), ExprKind::Tuple { items: Vec::new() }));
        }
        let mut first = self.expr()?;
        if self.is_word("for") {
            return Err(self.unexpected(
                "`)`",
                Some("generator expressions are only allowed as the sole argument of a call; use a list comprehension `[...]`".into()),
            ));
        }
        if self.eat_sym(Sym::Comma) {
            let mut items = vec![first];
            while !self.is_sym(Sym::RParen) {
                items.push(self.expr()?);
                if !self.eat_sym(Sym::Comma) {
                    break;
                }
            }
            self.expect_sym(Sym::RParen)?;
            let span = self.span_from(start);
            if items.len() < 2 {
                let d = self
                    .sm
                    .error("E_SYNTAX", span, "single-element tuples are not supported")
                    .with_fix("remove the trailing comma, or use a list `[x]`");
                return Err(self.hard_error(d));
            }
            return Ok(self.mk(span, ExprKind::Tuple { items }));
        }
        self.expect_sym(Sym::RParen)?;
        first.span = self.span_from(start);
        Ok(first)
    }

    fn list(&mut self) -> PResult<Expr> {
        let start = self.cur_span();
        self.bump();
        if self.eat_sym(Sym::RBracket) {
            return Ok(self.mk(self.span_from(start), ExprKind::List { items: Vec::new() }));
        }
        let first = self.expr()?;
        if self.is_word("for") {
            let mut comp = self.comp_tail(CompKind::List, first, None)?;
            self.expect_sym(Sym::RBracket)?;
            comp.span = self.span_from(start);
            return Ok(comp);
        }
        let mut items = vec![first];
        while self.eat_sym(Sym::Comma) {
            if self.is_sym(Sym::RBracket) {
                break;
            }
            items.push(self.expr()?);
        }
        self.expect_sym(Sym::RBracket)?;
        Ok(self.mk(self.span_from(start), ExprKind::List { items }))
    }

    fn brace(&mut self) -> PResult<Expr> {
        let start = self.cur_span();
        self.bump();
        if self.eat_sym(Sym::RBrace) {
            return Ok(self.mk(
                self.span_from(start),
                ExprKind::Map {
                    entries: Vec::new(),
                },
            ));
        }
        let first = self.expr()?;
        if self.eat_sym(Sym::Colon) {
            let value = self.expr()?;
            if self.is_word("for") {
                let mut comp = self.comp_tail(CompKind::Map, first, Some(value))?;
                self.expect_sym(Sym::RBrace)?;
                comp.span = self.span_from(start);
                return Ok(comp);
            }
            let mut entries = vec![MapEntry { key: first, value }];
            while self.eat_sym(Sym::Comma) {
                if self.is_sym(Sym::RBrace) {
                    break;
                }
                let key = self.expr()?;
                if !self.is_sym(Sym::Colon) {
                    return Err(self.unexpected(
                        "`:`",
                        Some("every item of a map literal is `key: value`".into()),
                    ));
                }
                self.bump();
                let value = self.expr()?;
                entries.push(MapEntry { key, value });
            }
            self.expect_sym(Sym::RBrace)?;
            return Ok(self.mk(self.span_from(start), ExprKind::Map { entries }));
        }
        if self.is_word("for") {
            let mut comp = self.comp_tail(CompKind::Set, first, None)?;
            self.expect_sym(Sym::RBrace)?;
            comp.span = self.span_from(start);
            return Ok(comp);
        }
        let mut items = vec![first];
        while self.eat_sym(Sym::Comma) {
            if self.is_sym(Sym::RBrace) {
                break;
            }
            let item = self.expr()?;
            if self.is_sym(Sym::Colon) {
                return Err(self.unexpected(
                    "`,` or `}`",
                    Some(
                        "a set literal holds values only; a map literal holds `key: value` items"
                            .into(),
                    ),
                ));
            }
            items.push(item);
        }
        self.expect_sym(Sym::RBrace)?;
        Ok(self.mk(self.span_from(start), ExprKind::Set { items }))
    }
}
