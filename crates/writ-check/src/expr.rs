//! Bidirectional type checking of contract expressions, with Python semantics on the value model.

use writ_syntax::ast::*;
use writ_syntax::diag::nearest;
use writ_syntax::names::{BUILTINS, is_builtin};

use crate::check::{FnParam, Mc, MethodKind};
use crate::project::SymKind;
use crate::ty::Ty;

/// Which port views a context may read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Views {
    None,
    /// `p.<state>` only (before the call, in `requires:`).
    State,
    /// Everything (after the call).
    Full,
}

/// Where module functions may be called.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FnCalls {
    No,
    Example,
    Law,
}

/// The typing context of one expression.
pub(crate) struct Cx {
    pub place: &'static str,
    pub locals: Vec<(String, Ty)>,
    pub params: Vec<FnParam>,
    pub fn_name: Option<String>,
    pub it: Option<Ty>,
    pub result: Option<Ty>,
    pub error: Option<Ty>,
    pub error_missing: bool,
    pub prev: Option<Ty>,
    pub old_ok: bool,
    pub views: Views,
    pub fn_calls: FnCalls,
    /// Paths (`x`, `x.f`) known not to be none here.
    pub narrowed: Vec<String>,
    /// Calls of this module's functions seen so far (examples must make one).
    pub module_fn_calls: usize,
}

impl Cx {
    pub(crate) fn new(place: &'static str) -> Self {
        Cx {
            place,
            locals: Vec::new(),
            params: Vec::new(),
            fn_name: None,
            it: None,
            result: None,
            error: None,
            error_missing: false,
            prev: None,
            old_ok: false,
            views: Views::None,
            fn_calls: FnCalls::No,
            narrowed: Vec::new(),
            module_fn_calls: 0,
        }
    }

    fn local(&self, n: &str) -> Option<&Ty> {
        self.locals
            .iter()
            .rev()
            .find(|(x, _)| x == n)
            .map(|(_, t)| t)
    }

    fn param(&self, n: &str) -> Option<&FnParam> {
        if self.local(n).is_some() {
            return None;
        }
        self.params.iter().find(|p| p.name == n)
    }

    /// The port type of `n` when it names a port parameter here.
    fn port_param(&self, n: &str) -> Option<String> {
        self.param(n).and_then(|p| p.port.clone())
    }

    /// `n` is a value here (local, parameter, or available special name).
    fn is_value(&self, n: &str) -> bool {
        self.local(n).is_some()
            || self.param(n).is_some()
            || match n {
                "it" => self.it.is_some(),
                "result" => self.result.is_some(),
                "error" => self.error.is_some(),
                "prev" => self.prev.is_some(),
                _ => false,
            }
    }

    /// `key` was tested `!= none` by an enclosing guard, and the name it starts from has not been
    /// rebound by a comprehension since.
    fn is_narrowed(&self, key: &str) -> bool {
        let root = key.split(['.', '[', '(']).next().unwrap_or(key);
        for f in self.narrowed.iter().rev() {
            if f == key {
                return true;
            }
            if f.strip_prefix('!') == Some(root) {
                return false;
            }
        }
        false
    }

    fn narrow(&self, key: &str, t: Ty) -> Ty {
        match t {
            Ty::Opt(inner) if self.is_narrowed(key) => *inner,
            t => t,
        }
    }
}

/// A structural key for expressions that can be narrowed: names, field reads, indexing, and calls
/// over those and literals (`x`, `t.note`, `xs[0]`, `m[k].f`, `m.get(k)`). Contract expressions
/// have no side effects, so the same key always denotes the same value within one expression.
fn key_of(e: &Expr) -> Option<String> {
    match &e.kind {
        ExprKind::Name { name } => Some(name.clone()),
        ExprKind::Attr { obj, name } => Some(format!("{}.{}", key_of(obj)?, name.name)),
        ExprKind::Index { obj, index } => Some(format!("{}[{}]", key_of(obj)?, key_of(index)?)),
        ExprKind::Call { func, args } => {
            let mut parts = Vec::new();
            for a in args {
                let v = key_of(&a.value)?;
                parts.push(match &a.name {
                    Some(n) => format!("{}={v}", n.name),
                    None => v,
                });
            }
            Some(format!("{}({})", key_of(func)?, parts.join(", ")))
        }
        ExprKind::Int { value } => Some(value.clone()),
        ExprKind::Str { value } => Some(format!("{value:?}")),
        ExprKind::Bool { value } => Some(value.to_string()),
        _ => None,
    }
}

/// Paths known not to be none when `e` evaluates to `positive`.
fn facts(e: &Expr, positive: bool, out: &mut Vec<String>) {
    match &e.kind {
        ExprKind::Compare { first, rest } if rest.len() == 1 => {
            let (op, rhs) = &rest[0];
            let target = if matches!(rhs.kind, ExprKind::None) {
                first.as_ref()
            } else if matches!(first.kind, ExprKind::None) {
                rhs
            } else {
                return;
            };
            if matches!((op, positive), (CmpOp::Ne, true) | (CmpOp::Eq, false))
                && let Some(p) = key_of(target)
            {
                out.push(p);
            }
        }
        ExprKind::Unary {
            op: UnaryOp::Not,
            operand,
        } => facts(operand, !positive, out),
        ExprKind::Binary {
            op: BinOp::And,
            left,
            right,
        } if positive => {
            facts(left, true, out);
            facts(right, true, out);
        }
        ExprKind::Binary {
            op: BinOp::Or,
            left,
            right,
        } if !positive => {
            facts(left, false, out);
            facts(right, false, out);
        }
        ExprKind::Is { operand, .. } if positive => {
            if let Some(p) = key_of(operand) {
                out.push(p);
            }
        }
        _ => {}
    }
}

fn binop_text(op: BinOp) -> &'static str {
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

const STR_METHODS: &[&str] = &[
    "lower",
    "upper",
    "strip",
    "startswith",
    "endswith",
    "split",
    "join",
    "replace",
    "find",
    "isdigit",
    "isalpha",
];
const MAP_METHODS: &[&str] = &["keys", "values", "items", "get"];
const LIST_METHODS: &[&str] = &["index", "count"];

impl<'a> Mc<'a> {
    pub(crate) fn check_bool(&mut self, cx: &mut Cx, e: &Expr) {
        self.check(cx, e, &Ty::Bool);
    }

    pub(crate) fn check(&mut self, cx: &mut Cx, e: &Expr, want: &Ty) -> Ty {
        if let (ExprKind::Map { entries }, Ty::Set(_)) = (&e.kind, want)
            && entries.is_empty()
        {
            let d = self
                .err("E_TYPE", e.span, "`{}` is the empty map, not an empty set")
                .with_expected(format!("`{want}`"))
                .with_found("`{}`")
                .with_fix("write `set()` for an empty set");
            self.emit(d);
            return want.clone();
        }
        let t = self.synth(cx, e);
        if let Ty::Gen(_) = t {
            self.gen_misuse(e.span);
            return Ty::Err;
        }
        if !Ty::fits(&t, want) {
            self.mismatch(e, want, &t);
        }
        t
    }

    fn mismatch(&mut self, e: &Expr, want: &Ty, found: &Ty) {
        let mut d = self
            .err(
                "E_TYPE",
                e.span,
                format!("expected `{want}`, found `{found}`"),
            )
            .with_expected(format!("`{want}`"))
            .with_found(format!("`{found}`"));
        if let Ty::Opt(inner) = found
            && Ty::fits(inner, want)
        {
            d = d.with_fix(self.narrow_fix(e, inner));
        } else if *want == Ty::Bool {
            d = d.with_fix("write a condition that is true or false, for example a comparison");
        } else if *want == Ty::Float && *found == Ty::Int {
            d = d.with_fix("write the number as a float literal, like `2.0`");
        }
        self.emit(d);
    }

    fn type_error(&mut self, span: Span, msg: String, fix: &str) -> Ty {
        let d = self.err("E_TYPE", span, msg).with_fix(fix);
        self.emit(d);
        Ty::Err
    }

    pub(crate) fn synth(&mut self, cx: &mut Cx, e: &Expr) -> Ty {
        let t = self.synth_raw(cx, e);
        match (&t, &e.kind) {
            (
                Ty::Opt(_),
                ExprKind::Name { .. }
                | ExprKind::Attr { .. }
                | ExprKind::Index { .. }
                | ExprKind::Call { .. },
            ) => match key_of(e) {
                Some(k) => cx.narrow(&k, t),
                None => t,
            },
            _ => t,
        }
    }

    fn synth_raw(&mut self, cx: &mut Cx, e: &Expr) -> Ty {
        match &e.kind {
            ExprKind::Int { .. } => Ty::Int,
            ExprKind::Float { .. } => Ty::Float,
            ExprKind::Str { .. } => Ty::Str,
            ExprKind::Bool { .. } => Ty::Bool,
            ExprKind::None => Ty::None,
            ExprKind::FStr { parts } => {
                for p in parts {
                    if let FPart::Expr { expr } = p {
                        self.value(cx, expr);
                    }
                }
                Ty::Str
            }
            ExprKind::Name { name } => self.name(cx, name, e),
            ExprKind::List { items } => Ty::list(self.items(cx, items, "list items")),
            ExprKind::Set { items } => {
                let t = self.items(cx, items, "set items");
                if !self.hashable(&t) {
                    self.unhashable(e.span, &t, "set elements");
                }
                Ty::set(t)
            }
            ExprKind::Map { entries } => {
                let mut k = Ty::Unknown;
                let mut v = Ty::Unknown;
                for en in entries {
                    let kt = self.value(cx, &en.key);
                    let vt = self.value(cx, &en.value);
                    k = self.join_or_report(&k, &kt, &en.key, "map keys");
                    v = self.join_or_report(&v, &vt, &en.value, "map values");
                }
                if !self.hashable(&k) {
                    self.unhashable(e.span, &k, "map keys");
                }
                Ty::map(k, v)
            }
            ExprKind::Tuple { items } => {
                Ty::Tuple(items.iter().map(|i| self.value(cx, i)).collect())
            }
            ExprKind::Call { func, args } => self.call(cx, e, func, args),
            ExprKind::Attr { obj, name } => self.attr(cx, obj, name),
            ExprKind::Index { obj, index } => self.index(cx, obj, index),
            ExprKind::Slice { obj, lo, hi } => {
                let t = self.value(cx, obj);
                for b in [lo, hi].into_iter().flatten() {
                    self.check(cx, b, &Ty::Int);
                }
                match t {
                    Ty::List(_) | Ty::Str => t,
                    t if t.is_vague() => t,
                    Ty::Opt(_) => self.maybe_none(obj, &t),
                    t => self.type_error(
                        e.span,
                        format!("`{t}` cannot be sliced"),
                        "slice a list or a str",
                    ),
                }
            }
            ExprKind::Unary { op, operand } => match op {
                UnaryOp::Not => {
                    self.check_bool(cx, operand);
                    Ty::Bool
                }
                UnaryOp::Neg => {
                    let t = self.value(cx, operand);
                    match t {
                        Ty::Int | Ty::Float => t,
                        t if t.is_vague() => t,
                        Ty::Opt(_) => self.maybe_none(operand, &t),
                        t => self.type_error(
                            e.span,
                            format!("unary `-` needs a number, found `{t}`"),
                            "negate an int or a float",
                        ),
                    }
                }
            },
            ExprKind::Binary { op, left, right } => self.binary(cx, e, *op, left, right),
            ExprKind::Compare { first, rest } => {
                let mut lt = self.value(cx, first);
                let mut lexpr: &Expr = first;
                for (op, rhs) in rest {
                    let rt = self.value(cx, rhs);
                    self.compare(*op, lexpr, &lt, rhs, &rt);
                    lt = rt;
                    lexpr = rhs;
                }
                Ty::Bool
            }
            ExprKind::IfElse {
                cond,
                then,
                otherwise,
            } => {
                self.check_bool(cx, cond);
                let n = cx.narrowed.len();
                facts(cond, true, &mut cx.narrowed);
                let a = self.value(cx, then);
                cx.narrowed.truncate(n);
                facts(cond, false, &mut cx.narrowed);
                let b = self.value(cx, otherwise);
                cx.narrowed.truncate(n);
                match Ty::join(&a, &b) {
                    Some(t) => t,
                    None => self.type_error(
                        e.span,
                        format!(
                            "the branches of `a if c else b` have different types `{a}` and `{b}`"
                        ),
                        "make both branches the same type",
                    ),
                }
            }
            ExprKind::Comp {
                kind,
                elt,
                value,
                clauses,
            } => self.comp(cx, e, *kind, elt, value.as_deref(), clauses),
            ExprKind::Is { operand, variant } => {
                let t = self.value(cx, operand);
                self.is_test(operand, &t, variant);
                Ty::Bool
            }
        }
    }

    /// Synthesize a value; a generator here is misplaced.
    fn value(&mut self, cx: &mut Cx, e: &Expr) -> Ty {
        let t = self.synth(cx, e);
        if let Ty::Gen(_) = t {
            self.gen_misuse(e.span);
            return Ty::Err;
        }
        t
    }

    fn items(&mut self, cx: &mut Cx, items: &[Expr], what: &str) -> Ty {
        let mut t = Ty::Unknown;
        for i in items {
            let it = self.value(cx, i);
            t = self.join_or_report(&t, &it, i, what);
        }
        t
    }

    fn join_or_report(&mut self, acc: &Ty, t: &Ty, at: &Expr, what: &str) -> Ty {
        match Ty::join(acc, t) {
            Some(j) => j,
            None => {
                let d = self
                    .err(
                        "E_TYPE",
                        at.span,
                        format!("{what} must have one type: found `{acc}` and `{t}`"),
                    )
                    .with_expected(format!("`{acc}`"))
                    .with_found(format!("`{t}`"))
                    .with_fix(format!("make all {what} the same type"));
                self.emit(d);
                acc.clone()
            }
        }
    }

    /// The expression as written in the source, on one line.
    pub(crate) fn source_text(&self, e: &Expr) -> String {
        let raw = self
            .sm
            .src
            .get(e.span.start as usize..e.span.end as usize)
            .unwrap_or("");
        raw.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    fn narrow_fix(&self, e: &Expr, inner: &Ty) -> String {
        let what = self.source_text(e);
        format!(
            "narrow it before use: `{what} != none and ...`, `{what} != none implies ...`, or `... if {what} != none else ...`; or, if it is never none, declare its type as `{inner}` instead of `{inner}?`"
        )
    }

    fn maybe_none(&mut self, e: &Expr, t: &Ty) -> Ty {
        let what = self.source_text(e);
        let inner = match t {
            Ty::Opt(i) => (**i).clone(),
            t => t.clone(),
        };
        let d = self
            .err(
                "E_TYPE",
                e.span,
                format!("`{what}` has type `{t}` and may be none here"),
            )
            .with_expected(format!("`{inner}`"))
            .with_found(format!("`{t}`"))
            .with_fix(self.narrow_fix(e, &inner));
        self.emit(d);
        Ty::Err
    }

    // ---- names ---------------------------------------------------------------------------

    fn name(&mut self, cx: &mut Cx, n: &str, e: &Expr) -> Ty {
        if let Some(t) = cx.local(n) {
            return cx.narrow(n, t.clone());
        }
        match n {
            "it" | "result" | "error" | "prev" => {
                let t = match n {
                    "it" => cx.it.clone(),
                    "result" => cx.result.clone(),
                    "error" => cx.error.clone(),
                    _ => cx.prev.clone(),
                };
                if let Some(t) = t {
                    return cx.narrow(n, t);
                }
                let (msg, fix) = match n {
                    "it" => (
                        format!("`it` is only available inside a `where` refinement, not in {}", cx.place),
                        "refer to the value by its parameter or binder name".to_string(),
                    ),
                    "result" => (
                        format!("`result` is only available in `ensures:`, not in {}", cx.place),
                        "move this condition to `ensures:`".to_string(),
                    ),
                    "error" if cx.error_missing => (
                        format!(
                            "`error` is unavailable: `{}` declares no `raises:`",
                            cx.fn_name.clone().unwrap_or_default()
                        ),
                        "declare the error variants in `raises:`, or remove the `on raise:` condition".to_string(),
                    ),
                    "error" => (
                        format!("`error` is only available in `on raise:`, not in {}", cx.place),
                        "move this condition to `on raise:`".to_string(),
                    ),
                    _ => (
                        format!(
                            "`prev` is only available in the return refinement of a source port method, not in {}",
                            cx.place
                        ),
                        "use `prev` only in `fn m(...) -> T where ...` inside a port".to_string(),
                    ),
                };
                let d = self.err("E_SPECIAL_NAME", e.span, msg).with_fix(fix);
                self.emit(d);
                return Ty::Err;
            }
            "old" => {
                let d = self
                    .err(
                        "E_OLD",
                        e.span,
                        "`old` is called with one argument: `old(x)`",
                    )
                    .with_fix("write `old(param)` or `old(port.state)`");
                self.emit(d);
                return Ty::Err;
            }
            _ => {}
        }
        if let Some(p) = cx.param(n) {
            if let Some(port) = &p.port {
                let d = self
                    .err(
                        "E_PORT_VIEW",
                        e.span,
                        format!("port `{n}` ({port}) is only read through its views"),
                    )
                    .with_fix(format!(
                        "use `{n}.calls`, `{n}.<method>.calls`, `{n}.<method>.returns`, or `{n}.<state>`"
                    ));
                self.emit(d);
                return Ty::Err;
            }
            let t = p.ty.clone();
            return cx.narrow(n, t);
        }
        match self.scope.get(n).map(|s| s.kind.clone()) {
            Some(SymKind::Variant { enum_name }) => {
                let has_fields = self
                    .env
                    .enums
                    .get(&enum_name)
                    .and_then(|vs| vs.iter().find(|v| v.name == n))
                    .is_some_and(|v| !v.fields.is_empty());
                if has_fields {
                    let fields = self.variant_fields(&enum_name, n);
                    let shape: Vec<String> =
                        fields.iter().map(|(f, _)| format!("{f}=...")).collect();
                    return self.type_error(
                        e.span,
                        format!(
                            "variant `{n}` carries fields; construct it with keyword arguments"
                        ),
                        &format!("write `{n}({})`", shape.join(", ")),
                    );
                }
                Ty::Enum(enum_name)
            }
            Some(SymKind::Def) | Some(SymKind::Fn) => {
                let kind = if self.env.defs.contains_key(n) {
                    "def"
                } else {
                    "fn"
                };
                self.type_error(
                    e.span,
                    format!("`{n}` is a {kind}, not a value"),
                    &format!("call it: `{n}(...)`"),
                )
            }
            Some(SymKind::Type) => self.type_error(
                e.span,
                format!("`{n}` is a type, not a value"),
                &format!("construct a record with keyword arguments: `{n}(field=...)`"),
            ),
            Some(SymKind::Enum) => {
                let vs: Vec<String> = self
                    .env
                    .enums
                    .get(n)
                    .map(|vs| vs.iter().map(|v| v.name.clone()).collect())
                    .unwrap_or_default();
                self.type_error(
                    e.span,
                    format!("`{n}` is an enum type, not a value"),
                    &format!("use one of its variants: {}", vs.join(", ")),
                )
            }
            Some(SymKind::Port) => self.type_error(
                e.span,
                format!("`{n}` is a port type, not a value"),
                "take the port as a fn parameter and read its views",
            ),
            Some(SymKind::Law) => self.type_error(
                e.span,
                format!("`{n}` is a law, not a value"),
                "laws cannot be referenced in expressions",
            ),
            None if is_builtin(n) => self.type_error(
                e.span,
                format!("builtin `{n}` must be called"),
                &format!("write `{n}(...)`"),
            ),
            None => {
                self.unknown_name(cx, n, e.span);
                Ty::Err
            }
        }
    }

    fn unknown_name(&mut self, cx: &Cx, n: &str, span: Span) {
        let mut candidates: Vec<String> = cx.locals.iter().map(|(x, _)| x.clone()).collect();
        candidates.extend(cx.params.iter().map(|p| p.name.clone()));
        for (s, avail) in [
            ("it", cx.it.is_some()),
            ("result", cx.result.is_some()),
            ("error", cx.error.is_some()),
            ("prev", cx.prev.is_some()),
        ] {
            if avail {
                candidates.push(s.into());
            }
        }
        candidates.extend(
            self.scope
                .iter()
                .filter(|(_, s)| !matches!(s.kind, SymKind::Law))
                .map(|(k, _)| k.clone()),
        );
        candidates.extend(BUILTINS.iter().map(|b| b.to_string()));
        candidates.extend(["true", "false", "none"].map(String::from));
        let mut d = self
            .err("E_UNKNOWN_NAME", span, format!("unknown name `{n}`"))
            .with_found(format!("`{n}`"));
        d = match nearest(n, candidates.iter().map(String::as_str)) {
            Some(s) => d.with_fix(format!("did you mean `{s}`?")),
            None => d.with_fix(format!(
                "declare `{n}` (a parameter, a `def`, or a binder), or check the spelling"
            )),
        };
        self.emit(d);
    }

    fn variant_fields(&self, en: &str, v: &str) -> Vec<(String, Ty)> {
        self.env
            .enums
            .get(en)
            .and_then(|vs| vs.iter().find(|x| x.name == v))
            .map(|x| x.fields.clone())
            .unwrap_or_default()
    }

    // ---- attributes and port views -------------------------------------------------------

    fn attr(&mut self, cx: &mut Cx, obj: &Expr, name: &Ident) -> Ty {
        if let ExprKind::Name { name: p } = &obj.kind
            && let Some(port) = cx.port_param(p)
        {
            return self.port_view(cx, &port, p, name);
        }
        if let ExprKind::Attr { obj: o2, name: m } = &obj.kind
            && let ExprKind::Name { name: p } = &o2.kind
            && let Some(port) = cx.port_param(p)
            && self
                .env
                .ports
                .get(&port)
                .is_some_and(|i| i.methods.iter().any(|x| x.name == m.name))
        {
            return self.method_view(cx, &port, p, m, name);
        }
        let t = self.value(cx, obj);
        self.field(&t, obj, name)
    }

    fn view_mode(&mut self, cx: &Cx, span: Span, what: &str) -> bool {
        match cx.views {
            Views::Full => true,
            _ => {
                let d = self
                    .err(
                        "E_PORT_VIEW",
                        span,
                        format!(
                            "`{what}` is only meaningful after the call, not in {}",
                            cx.place
                        ),
                    )
                    .with_fix("check port calls in `ensures:`, `on raise:`, or a `when` condition");
                self.emit(d);
                false
            }
        }
    }

    fn port_view(&mut self, cx: &mut Cx, port: &str, p: &str, member: &Ident) -> Ty {
        let Some(info) = self.env.ports.get(port).cloned() else {
            return Ty::Err;
        };
        let what = format!("{p}.{}", member.name);
        if member.name == "calls" {
            if !self.view_mode(cx, member.span, &what) {
                return Ty::Err;
            }
            return Ty::list(Ty::CallRec);
        }
        if let Some((_, t)) = info.state.iter().find(|(n, _)| *n == member.name) {
            return t.clone();
        }
        if info.methods.iter().any(|m| m.name == member.name) {
            let d = self
                .err(
                    "E_PORT_VIEW",
                    member.span,
                    format!("`{what}` is a port method, not a value"),
                )
                .with_fix(format!(
                    "read `{what}.calls` (its arguments) or `{what}.returns` (its results)"
                ));
            self.emit(d);
            return Ty::Err;
        }
        let mut names: Vec<&str> = vec!["calls"];
        names.extend(info.state.iter().map(|(n, _)| n.as_str()));
        names.extend(info.methods.iter().map(|m| m.name.as_str()));
        let mut d = self
            .err(
                "E_PORT_VIEW",
                member.span,
                format!("port `{port}` has no state or method `{}`", member.name),
            )
            .with_found(format!("`{}`", member.name));
        d = match nearest(&member.name, names.iter().copied()) {
            Some(s) => d.with_fix(format!("did you mean `{p}.{s}`?")),
            None => d.with_fix(format!("available: {}", names.join(", "))),
        };
        self.emit(d);
        Ty::Err
    }

    fn method_view(&mut self, cx: &mut Cx, port: &str, p: &str, m: &Ident, view: &Ident) -> Ty {
        let Some(mi) = self
            .env
            .ports
            .get(port)
            .and_then(|i| i.methods.iter().find(|x| x.name == m.name))
            .cloned()
        else {
            return Ty::Err;
        };
        let what = format!("{p}.{}.{}", m.name, view.name);
        match view.name.as_str() {
            "calls" => {
                if !self.view_mode(cx, view.span, &what) {
                    return Ty::Err;
                }
                let arg = match mi.params.len() {
                    1 => mi.params[0].1.clone(),
                    _ => Ty::Tuple(mi.params.iter().map(|(_, t)| t.clone()).collect()),
                };
                Ty::list(arg)
            }
            "returns" => {
                if !self.view_mode(cx, view.span, &what) {
                    return Ty::Err;
                }
                match &mi.ret {
                    Some(t) => Ty::list(t.clone()),
                    None => {
                        let d = self
                            .err(
                                "E_PORT_VIEW",
                                view.span,
                                format!(
                                    "`{p}.{}` returns nothing, so it has no `.returns`",
                                    m.name
                                ),
                            )
                            .with_fix(format!("read `{p}.{}.calls` instead", m.name));
                        self.emit(d);
                        Ty::Err
                    }
                }
            }
            _ => {
                let d = self
                    .err(
                        "E_PORT_VIEW",
                        view.span,
                        format!("`{what}` is not a port view"),
                    )
                    .with_fix(format!(
                        "use `{p}.{}.calls` or `{p}.{}.returns`",
                        m.name, m.name
                    ));
                self.emit(d);
                Ty::Err
            }
        }
    }

    fn field(&mut self, t: &Ty, obj: &Expr, name: &Ident) -> Ty {
        let f = name.name.as_str();
        match t {
            Ty::Record(r) => {
                let fields = self.env.records.get(r).cloned().unwrap_or_default();
                if let Some((_, ft)) = fields.iter().find(|(n, _)| n == f) {
                    return ft.clone();
                }
                let names: Vec<&str> = fields.iter().map(|(n, _)| n.as_str()).collect();
                self.unknown_field(name, &format!("record `{r}`"), &names);
                Ty::Err
            }
            Ty::Enum(_) | Ty::Union(_) => {
                let enums: Vec<String> = match t {
                    Ty::Enum(e) => vec![e.clone()],
                    Ty::Union(es) => es.clone(),
                    _ => unreachable!(),
                };
                let mut found: Option<Ty> = None;
                let mut all: Vec<String> = Vec::new();
                for en in &enums {
                    for v in self.env.enums.get(en).cloned().unwrap_or_default() {
                        for (fname, fty) in v.fields {
                            if fname == f {
                                match &found {
                                    Some(prev) if *prev != fty => {
                                        return self.type_error(
                                            name.span,
                                            format!("field `{f}` has different types in different variants"),
                                            "test the variant with `is` and rename one of the fields",
                                        );
                                    }
                                    _ => found = Some(fty.clone()),
                                }
                            }
                            all.push(fname);
                        }
                    }
                }
                if let Some(ft) = found {
                    return ft;
                }
                let names: Vec<&str> = all.iter().map(String::as_str).collect();
                self.unknown_field(name, &format!("enum `{t}`"), &names);
                Ty::Err
            }
            Ty::CallRec => match f {
                "method" => Ty::Str,
                "args" => Ty::Any,
                _ => {
                    self.unknown_field(name, "a call record", &["method", "args"]);
                    Ty::Err
                }
            },
            Ty::Opt(_) => self.maybe_none(obj, t),
            t if t.is_vague() => match t {
                Ty::Any => Ty::Any,
                _ => Ty::Err,
            },
            Ty::Str | Ty::Map(..) | Ty::List(_)
                if STR_METHODS.contains(&f)
                    || MAP_METHODS.contains(&f)
                    || LIST_METHODS.contains(&f) =>
            {
                self.type_error(
                    name.span,
                    format!("`{f}` is a method of `{t}`, not a field"),
                    &format!("call it: `.{f}(...)`"),
                )
            }
            t => {
                self.unknown_field(name, &format!("`{t}`"), &[]);
                Ty::Err
            }
        }
    }

    fn unknown_field(&mut self, name: &Ident, owner: &str, names: &[&str]) {
        let mut d = self
            .err(
                "E_UNKNOWN_FIELD",
                name.span,
                format!("{owner} has no field `{}`", name.name),
            )
            .with_found(format!("`{}`", name.name));
        d = match nearest(&name.name, names.iter().copied()) {
            Some(s) => d.with_fix(format!("did you mean `{s}`?")),
            None if names.is_empty() => {
                d.with_fix("only records, enum variants, and port views have fields")
            }
            None => d.with_fix(format!("available fields: {}", names.join(", "))),
        };
        self.emit(d);
    }

    // ---- indexing ------------------------------------------------------------------------

    fn index(&mut self, cx: &mut Cx, obj: &Expr, index: &Expr) -> Ty {
        let t = self.value(cx, obj);
        match &t {
            Ty::List(el) => {
                self.check(cx, index, &Ty::Int);
                (**el).clone()
            }
            Ty::Str => {
                self.check(cx, index, &Ty::Int);
                Ty::Str
            }
            Ty::Map(k, v) => {
                let k = (**k).clone();
                self.check(cx, index, &k);
                (**v).clone()
            }
            Ty::Tuple(items) => {
                let lit = match &index.kind {
                    ExprKind::Int { value } => value.parse::<i64>().ok(),
                    _ => None,
                };
                let Some(i) = lit else {
                    self.value(cx, index);
                    return self.type_error(
                        index.span,
                        "a tuple is indexed with an integer literal".into(),
                        "write the position as a number, like `t[0]`",
                    );
                };
                let n = items.len() as i64;
                let j = if i < 0 { i + n } else { i };
                if j < 0 || j >= n {
                    return self.type_error(
                        index.span,
                        format!("index {i} is out of range for a tuple of {n} items"),
                        &format!("use an index from 0 to {}", n - 1),
                    );
                }
                items[j as usize].clone()
            }
            Ty::Opt(_) => {
                self.value(cx, index);
                self.maybe_none(obj, &t)
            }
            t if t.is_vague() => {
                self.value(cx, index);
                if *t == Ty::Any { Ty::Any } else { Ty::Err }
            }
            t => {
                self.value(cx, index);
                let fix = if matches!(t, Ty::Set(_)) {
                    "sets are unordered; test membership with `in` or convert with `sorted(s)`"
                } else {
                    "index a list, str, tuple, or map"
                };
                self.type_error(obj.span, format!("`{t}` cannot be indexed"), fix)
            }
        }
    }

    // ---- operators -----------------------------------------------------------------------

    fn binary(&mut self, cx: &mut Cx, e: &Expr, op: BinOp, left: &Expr, right: &Expr) -> Ty {
        if matches!(op, BinOp::And | BinOp::Or | BinOp::Implies) {
            self.check_bool(cx, left);
            let n = cx.narrowed.len();
            facts(left, op != BinOp::Or, &mut cx.narrowed);
            self.check_bool(cx, right);
            cx.narrowed.truncate(n);
            return Ty::Bool;
        }
        let l = self.value(cx, left);
        let r = self.value(cx, right);
        if let Ty::Opt(_) = l {
            return self.maybe_none(left, &l);
        }
        if let Ty::Opt(_) = r {
            return self.maybe_none(right, &r);
        }
        if l.is_vague() || r.is_vague() {
            return if l == Ty::Any || r == Ty::Any {
                Ty::Any
            } else {
                Ty::Err
            };
        }
        let sym = binop_text(op);
        let bad = |mc: &mut Self, fix: &str| {
            let d = mc
                .err(
                    "E_TYPE",
                    e.span,
                    format!("`{sym}` is not defined for `{l}` and `{r}`"),
                )
                .with_found(format!("`{l}` {sym} `{r}`"))
                .with_fix(fix);
            mc.emit(d);
            Ty::Err
        };
        let numeric = |l: &Ty, r: &Ty| match (l, r) {
            (Ty::Int, Ty::Int) => Some(Ty::Int),
            (a, b) if a.is_numeric() && b.is_numeric() => Some(Ty::Float),
            _ => None,
        };
        match op {
            BinOp::Add => match (&l, &r) {
                (Ty::Str, Ty::Str) => Ty::Str,
                (Ty::List(a), Ty::List(b)) => match Ty::join(a, b) {
                    Some(t) => Ty::list(t),
                    None => bad(self, "concatenate lists of the same element type"),
                },
                (Ty::Tuple(a), Ty::Tuple(b)) => {
                    Ty::Tuple(a.iter().chain(b.iter()).cloned().collect())
                }
                _ => numeric(&l, &r).unwrap_or_else(|| {
                    bad(self, "`+` adds numbers and concatenates str, list, or tuple values of the same type")
                }),
            },
            BinOp::Sub | BinOp::Mul | BinOp::FloorDiv | BinOp::Mod => {
                numeric(&l, &r).unwrap_or_else(|| {
                    let fix = match (op, &l) {
                        (BinOp::Sub, Ty::Set(_)) => "set difference is written `{x for x in a if x not in b}`",
                        (BinOp::Mul, Ty::Str | Ty::List(_)) => "repetition is not supported; build the value with a comprehension",
                        (BinOp::Mod, Ty::Str) => "string formatting with `%` is not supported; use an f-string",
                        _ => "use int or float operands",
                    };
                    bad(self, fix)
                })
            }
            BinOp::Div => match (&l, &r) {
                (Ty::Float, Ty::Float) => Ty::Float,
                (Ty::Int, Ty::Int) => bad(self, "`/` divides floats only; use `//` for integer division"),
                (a, b) if a.is_numeric() && b.is_numeric() => bad(
                    self,
                    "`/` needs float operands on both sides; write integer literals as floats (`2.0`), or use `//`",
                ),
                _ => bad(self, "`/` divides floats"),
            },
            BinOp::Pow => {
                if let (Ty::Int, Ty::Int) = (&l, &r)
                    && let ExprKind::Int { value } = &right.kind
                    && value.starts_with('-')
                {
                    return self.type_error(
                        right.span,
                        "an int raised to a negative power is a float".into(),
                        "write the base as a float literal, like `2.0 ** -1`",
                    );
                }
                numeric(&l, &r).unwrap_or_else(|| bad(self, "`**` takes int or float operands"))
            }
            BinOp::BitOr => match (&l, &r) {
                (Ty::Set(a), Ty::Set(b)) => match Ty::join(a, b) {
                    Some(t) => Ty::set(t),
                    None => bad(self, "union sets of the same element type"),
                },
                (Ty::Map(ak, av), Ty::Map(bk, bv)) => {
                    match (Ty::join(ak, bk), Ty::join(av, bv)) {
                        (Some(k), Some(v)) => Ty::map(k, v),
                        _ => bad(self, "merge maps with the same key and value types"),
                    }
                }
                _ => bad(self, "`|` is set union or map merge; use `or` for booleans"),
            },
            BinOp::BitAnd => match (&l, &r) {
                (Ty::Set(a), Ty::Set(b)) => match Ty::join(a, b) {
                    Some(t) => Ty::set(t),
                    None => bad(self, "intersect sets of the same element type"),
                },
                _ => bad(self, "`&` is set intersection; use `and` for booleans"),
            },
            BinOp::And | BinOp::Or | BinOp::Implies => Ty::Bool,
        }
    }

    fn compare(&mut self, op: CmpOp, le: &Expr, l: &Ty, re: &Expr, r: &Ty) {
        if l.is_vague() || r.is_vague() {
            return;
        }
        let span = Span {
            start: le.span.start,
            end: re.span.end,
            line: le.span.line,
            col: le.span.col,
        };
        match op {
            CmpOp::Eq | CmpOp::Ne => {
                let never_none = |t: &Ty| !matches!(t, Ty::Opt(_) | Ty::None);
                if (*l == Ty::None && never_none(r)) || (*r == Ty::None && never_none(l)) {
                    let (val, t) = if *l == Ty::None { (re, r) } else { (le, l) };
                    let what = self.source_text(val);
                    let d = self
                        .err(
                            "E_TYPE",
                            span,
                            format!("`{what}` has type `{t}` and is never none"),
                        )
                        .with_fix(format!(
                            "remove the none test, or declare the type as `{t}?`"
                        ));
                    self.emit(d);
                    return;
                }
                if Ty::join(l, r).is_none() {
                    let d = self
                        .err(
                            "E_TYPE",
                            span,
                            format!("cannot compare `{l}` with `{r}`; values of different types are never equal"),
                        )
                        .with_expected(format!("`{l}`"))
                        .with_found(format!("`{r}`"))
                        .with_fix("compare values of the same type");
                    self.emit(d);
                }
            }
            CmpOp::Lt | CmpOp::Le | CmpOp::Gt | CmpOp::Ge => {
                if matches!(l, Ty::Opt(_)) {
                    self.maybe_none(le, l);
                    return;
                }
                if matches!(r, Ty::Opt(_)) {
                    self.maybe_none(re, r);
                    return;
                }
                let ok = Ty::join(l, r).is_some_and(|t| t.orderable() && !matches!(t, Ty::Opt(_)));
                if !ok {
                    let fix = if matches!(l, Ty::Opt(_)) || matches!(r, Ty::Opt(_)) {
                        "an optional value may be none; guard it with `x != none and ...` first"
                    } else {
                        "order numbers, strings, or lists and tuples of those (sets compare by inclusion)"
                    };
                    let d = self
                        .err("E_TYPE", span, format!("cannot order `{l}` and `{r}`"))
                        .with_fix(fix);
                    self.emit(d);
                }
            }
            CmpOp::In | CmpOp::NotIn => {
                if matches!(r, Ty::Opt(_)) {
                    self.maybe_none(re, r);
                    return;
                }
                let elem = match r {
                    Ty::List(t) | Ty::Set(t) => Some((**t).clone()),
                    Ty::Map(k, _) => Some((**k).clone()),
                    Ty::Str => Some(Ty::Str),
                    _ => None,
                };
                match elem {
                    None => {
                        let fix = if matches!(r, Ty::Opt(_)) {
                            "the container may be none; guard it first"
                        } else {
                            "test membership in a list, set, map (keys), or str (substring)"
                        };
                        let d = self
                            .err(
                                "E_TYPE",
                                re.span,
                                format!("`in` needs a container, found `{r}`"),
                            )
                            .with_fix(fix);
                        self.emit(d);
                    }
                    Some(el) => {
                        if Ty::join(l, &el).is_none() {
                            let d = self
                                .err("E_TYPE", span, format!("`{l}` can never be in `{r}`"))
                                .with_expected(format!("`{el}`"))
                                .with_found(format!("`{l}`"))
                                .with_fix("test a value of the container's element type");
                            self.emit(d);
                        }
                    }
                }
            }
        }
    }

    fn is_test(&mut self, operand: &Expr, t: &Ty, variant: &Ident) {
        let enums: Vec<String> = match t {
            Ty::Enum(e) => vec![e.clone()],
            Ty::Opt(inner) => match &**inner {
                Ty::Enum(e) => vec![e.clone()],
                _ => Vec::new(),
            },
            Ty::Union(es) => es.clone(),
            t if t.is_vague() => return,
            _ => Vec::new(),
        };
        if enums.is_empty() {
            let d = self
                .err(
                    "E_TYPE",
                    operand.span,
                    format!("`is` tests the variant of an enum value, found `{t}`"),
                )
                .with_fix("compare other values with `==`");
            self.emit(d);
            return;
        }
        match self.scope.get(&variant.name).map(|s| s.kind.clone()) {
            Some(SymKind::Variant { enum_name }) if enums.contains(&enum_name) => {}
            Some(SymKind::Variant { enum_name }) => {
                let vs: Vec<String> = enums
                    .iter()
                    .flat_map(|e| self.env.enums.get(e).cloned().unwrap_or_default())
                    .map(|v| v.name)
                    .collect();
                let d = self
                    .err(
                        "E_TYPE",
                        variant.span,
                        format!(
                            "`{}` is a variant of `{enum_name}`, but the value is a `{}`",
                            variant.name,
                            enums.join(" | ")
                        ),
                    )
                    .with_fix(format!("test one of: {}", vs.join(", ")));
                self.emit(d);
            }
            _ => {
                let within = (enums.len() == 1).then(|| enums[0].clone());
                self.unknown_variant(variant, within.as_deref());
            }
        }
    }

    // ---- comprehensions ------------------------------------------------------------------

    pub(crate) fn iter_elem(&self, t: &Ty) -> Option<Ty> {
        match t {
            Ty::List(e) | Ty::Set(e) | Ty::Gen(e) => Some((**e).clone()),
            Ty::Map(k, _) => Some((**k).clone()),
            Ty::Str => Some(Ty::Str),
            Ty::Any => Some(Ty::Any),
            Ty::Unknown => Some(Ty::Unknown),
            Ty::Err => Some(Ty::Err),
            _ => None,
        }
    }

    fn not_iterable(&mut self, e: &Expr, t: &Ty) -> Ty {
        if let Ty::Opt(_) = t {
            return self.maybe_none(e, t);
        }
        self.type_error(
            e.span,
            format!("`{t}` is not iterable"),
            "iterate over a list, set, map (keys), or str",
        )
    }

    fn comp(
        &mut self,
        cx: &mut Cx,
        e: &Expr,
        kind: CompKind,
        elt: &Expr,
        value: Option<&Expr>,
        clauses: &[CompClause],
    ) -> Ty {
        let locals = cx.locals.len();
        let narrowed = cx.narrowed.len();
        for c in clauses {
            let it = self.synth(cx, &c.iter);
            let elem = match self.iter_elem(&it) {
                Some(t) => t,
                None => self.not_iterable(&c.iter, &it),
            };
            match &c.target {
                Target::Name { name } => {
                    self.check_target_name(name);
                    cx.narrowed.push(format!("!{}", name.name));
                    cx.locals.push((name.name.clone(), elem));
                }
                Target::Tuple { names } => {
                    let tys: Vec<Ty> = match &elem {
                        Ty::Tuple(ts) if ts.len() == names.len() => ts.clone(),
                        t if t.is_vague() => vec![t.clone(); names.len()],
                        t => {
                            self.type_error(
                                c.iter.span,
                                format!("cannot unpack `{t}` into {} names", names.len()),
                                "iterate over tuples with as many items as names, like `m.items()`",
                            );
                            vec![Ty::Err; names.len()]
                        }
                    };
                    for (n, t) in names.iter().zip(tys) {
                        self.check_target_name(n);
                        cx.narrowed.push(format!("!{}", n.name));
                        cx.locals.push((n.name.clone(), t));
                    }
                }
            }
            for cond in &c.conds {
                self.check_bool(cx, cond);
                facts(cond, true, &mut cx.narrowed);
            }
        }
        let et = self.value(cx, elt);
        let vt = value.map(|v| self.value(cx, v));
        cx.locals.truncate(locals);
        cx.narrowed.truncate(narrowed);
        match kind {
            CompKind::List => Ty::list(et),
            CompKind::Gen => Ty::Gen(Box::new(et)),
            CompKind::Set => {
                if !self.hashable(&et) {
                    self.unhashable(elt.span, &et, "set elements");
                }
                Ty::set(et)
            }
            CompKind::Map => {
                if !self.hashable(&et) {
                    self.unhashable(elt.span, &et, "map keys");
                }
                let _ = e;
                Ty::map(et, vt.unwrap_or(Ty::Err))
            }
        }
    }

    fn check_target_name(&mut self, id: &Ident) {
        if !writ_syntax::names::is_snake(&id.name) {
            let want = writ_syntax::names::to_snake(&id.name);
            let d = self
                .err("E_NAME_CASE", id.span, "loop variable names are snake_case")
                .with_expected(format!("`{want}`"))
                .with_found(format!("`{}`", id.name))
                .with_fix(format!("rename `{}` to `{want}`", id.name));
            self.emit(d);
        }
    }

    // ---- calls ---------------------------------------------------------------------------

    fn call(&mut self, cx: &mut Cx, e: &Expr, func: &Expr, args: &[Arg]) -> Ty {
        match &func.kind {
            ExprKind::Name { name } if !cx.is_value(name) => {
                self.call_name(cx, e, func, name, args)
            }
            ExprKind::Attr { obj, name: m } => {
                if let ExprKind::Name { name: p } = &obj.kind
                    && cx.port_param(p).is_some()
                {
                    let d = self
                        .err(
                            "E_PORT_VIEW",
                            e.span,
                            format!("contracts observe port calls; they do not call `{p}.{}`", m.name),
                        )
                        .with_fix(format!(
                            "read what the implementation did with `{p}.{}.calls` or `{p}.{}.returns`",
                            m.name, m.name
                        ));
                    self.emit(d);
                    self.args_quiet(cx, args);
                    return Ty::Err;
                }
                let rt = self.value(cx, obj);
                self.method_call(cx, e, obj, &rt, m, args)
            }
            _ => {
                let t = self.value(cx, func);
                self.args_quiet(cx, args);
                if t.is_vague() {
                    return Ty::Err;
                }
                self.type_error(
                    func.span,
                    format!("a value of type `{t}` is not callable"),
                    "call a def, fn, builtin, record, or variant by name",
                )
            }
        }
    }

    fn args_quiet(&mut self, cx: &mut Cx, args: &[Arg]) {
        for a in args {
            self.synth(cx, &a.value);
        }
    }

    fn positional_only(&mut self, what: &str, args: &[Arg]) -> bool {
        let mut ok = true;
        for a in args {
            if let Some(n) = &a.name {
                ok = false;
                let d = self
                    .err(
                        "E_KEYWORD_ARG",
                        n.span,
                        format!("{what} takes positional arguments only"),
                    )
                    .with_fix(format!(
                        "remove `{}=` and pass the value by position",
                        n.name
                    ));
                self.emit(d);
            }
        }
        ok
    }

    fn arity(&mut self, span: Span, what: &str, want: &str, found: usize, fix: String) {
        let d = self
            .err(
                "E_ARITY",
                span,
                format!("{what} takes {want}, found {found}"),
            )
            .with_expected(want.to_string())
            .with_found(format!("{found} argument(s)"))
            .with_fix(fix);
        self.emit(d);
    }

    fn call_name(&mut self, cx: &mut Cx, e: &Expr, func: &Expr, name: &str, args: &[Arg]) -> Ty {
        if name == "old" {
            return self.old(cx, e, args);
        }
        let kind = self.scope.get(name).map(|s| s.kind.clone());
        match kind {
            None if is_builtin(name) => self.builtin(cx, e, name, args),
            None => {
                self.unknown_name(cx, name, func.span);
                self.args_quiet(cx, args);
                Ty::Err
            }
            Some(SymKind::Def) => self.def_call(cx, e, name, args),
            Some(SymKind::Fn) => self.fn_call(cx, e, name, args),
            Some(SymKind::Type) => {
                if let Some(fields) = self.env.records.get(name).cloned() {
                    self.construct(cx, e, name, &fields, args, &format!("record `{name}`"));
                    Ty::Record(name.to_string())
                } else {
                    self.args_quiet(cx, args);
                    self.type_error(
                        func.span,
                        format!("`{name}` is an alias, not a record; it has no constructor"),
                        "write a value of the aliased type directly",
                    )
                }
            }
            Some(SymKind::Variant { enum_name }) => {
                let fields = self.variant_fields(&enum_name, name);
                if fields.is_empty() {
                    self.args_quiet(cx, args);
                    return self.type_error(
                        e.span,
                        format!("variant `{name}` has no fields"),
                        &format!("write `{name}` without parentheses"),
                    );
                }
                self.construct(cx, e, name, &fields, args, &format!("variant `{name}`"));
                Ty::Enum(enum_name)
            }
            Some(SymKind::Port) => {
                let d = self
                    .err(
                        "E_EXAMPLE",
                        e.span,
                        format!("port constructor `{name}(...)` is only allowed as a keyword argument of a call in `examples:`"),
                    )
                    .with_fix(format!("pass it to the function: `f(..., p={name}(...))`"));
                self.emit(d);
                self.args_quiet(cx, args);
                Ty::Err
            }
            Some(SymKind::Enum) => {
                self.args_quiet(cx, args);
                self.type_error(
                    func.span,
                    format!("`{name}` is an enum; construct one of its variants"),
                    "write a variant name, or `Variant(field=...)` for a variant with fields",
                )
            }
            Some(SymKind::Law) => {
                self.args_quiet(cx, args);
                self.type_error(
                    func.span,
                    format!("law `{name}` cannot be called"),
                    "laws are checked by the referee, not called",
                )
            }
        }
    }

    /// Record or variant constructor with keyword arguments.
    fn construct(
        &mut self,
        cx: &mut Cx,
        e: &Expr,
        name: &str,
        fields: &[(String, Ty)],
        args: &[Arg],
        what: &str,
    ) {
        let mut given: Vec<String> = Vec::new();
        for a in args {
            let Some(n) = &a.name else {
                let shape: Vec<String> = fields.iter().map(|(f, _)| format!("{f}=...")).collect();
                let d = self
                    .err(
                        "E_KEYWORD_ARG",
                        a.value.span,
                        format!("{what} is constructed with keyword arguments"),
                    )
                    .with_fix(format!("write `{name}({})`", shape.join(", ")));
                self.emit(d);
                self.synth(cx, &a.value);
                continue;
            };
            if given.contains(&n.name) {
                let d = self
                    .err(
                        "E_KEYWORD_ARG",
                        n.span,
                        format!("field `{}` is given twice", n.name),
                    )
                    .with_fix(format!("remove one `{}=`", n.name));
                self.emit(d);
            }
            given.push(n.name.clone());
            match fields.iter().find(|(f, _)| *f == n.name) {
                Some((_, t)) => {
                    let t = t.clone();
                    self.check(cx, &a.value, &t);
                }
                None => {
                    let names: Vec<&str> = fields.iter().map(|(f, _)| f.as_str()).collect();
                    self.unknown_field(n, what, &names);
                    self.synth(cx, &a.value);
                }
            }
        }
        let missing: Vec<&str> = fields
            .iter()
            .map(|(f, _)| f.as_str())
            .filter(|f| !given.iter().any(|g| g == f))
            .collect();
        if !missing.is_empty() && args.iter().all(|a| a.name.is_some()) {
            let list = missing
                .iter()
                .map(|m| format!("`{m}`"))
                .collect::<Vec<_>>()
                .join(", ");
            let add = missing
                .iter()
                .map(|m| format!("{m}=..."))
                .collect::<Vec<_>>()
                .join(", ");
            let d = self
                .err(
                    "E_MISSING_FIELD",
                    e.span,
                    format!("{what} is missing {list}"),
                )
                .with_fix(format!("add {add}"));
            self.emit(d);
        }
    }

    fn def_call(&mut self, cx: &mut Cx, e: &Expr, name: &str, args: &[Arg]) -> Ty {
        let Some(sig) = self.env.defs.get(name).cloned() else {
            self.args_quiet(cx, args);
            return Ty::Err;
        };
        if let Some(cur) = &self.current_def {
            self.def_edges
                .entry(cur.clone())
                .or_default()
                .insert(name.to_string());
        }
        self.positional_only(&format!("def `{name}`"), args);
        if args.len() != sig.params.len() {
            let ps: Vec<String> = sig
                .params
                .iter()
                .map(|(n, t)| format!("{n}: {t}"))
                .collect();
            self.arity(
                e.span,
                &format!("def `{name}`"),
                &format!("{} argument(s)", sig.params.len()),
                args.len(),
                format!("call it as `{name}({})`", ps.join(", ")),
            );
        }
        for (a, (_, t)) in args.iter().zip(sig.params.iter()) {
            self.check(cx, &a.value, t);
        }
        for a in args.iter().skip(sig.params.len()) {
            self.synth(cx, &a.value);
        }
        sig.ret
    }

    fn fn_call(&mut self, cx: &mut Cx, e: &Expr, name: &str, args: &[Arg]) -> Ty {
        let Some(info) = self.env.fns.get(name).cloned() else {
            self.args_quiet(cx, args);
            return Ty::Err;
        };
        if cx.fn_calls == FnCalls::No {
            let d = self
                .err(
                    "E_FN_CALL",
                    e.span,
                    format!(
                        "function `{name}` can only be called in `examples:` and laws, not in {}",
                        cx.place
                    ),
                )
                .with_fix("describe the behavior directly, or move shared logic into a `def`");
            self.emit(d);
            self.args_quiet(cx, args);
            return info.ret;
        }
        cx.module_fn_calls += 1;
        let plain: Vec<&FnParam> = info.params.iter().filter(|p| p.port.is_none()).collect();
        let ports: Vec<&FnParam> = info.params.iter().filter(|p| p.port.is_some()).collect();
        let positional: Vec<&Arg> = args.iter().filter(|a| a.name.is_none()).collect();
        let plain_by_keyword = args
            .iter()
            .filter_map(|a| a.name.as_ref())
            .filter(|k| plain.iter().any(|p| p.name == k.name))
            .count();
        if positional.len() + plain_by_keyword != plain.len() {
            let ps: Vec<String> = plain
                .iter()
                .map(|p| format!("{}: {}", p.name, p.ty))
                .collect();
            let note = if ports.is_empty() {
                String::new()
            } else {
                let pn: Vec<&str> = ports.iter().map(|p| p.name.as_str()).collect();
                format!(
                    "; port parameters ({}) are supplied by the referee",
                    pn.join(", ")
                )
            };
            self.arity(
                e.span,
                &format!("`{name}`"),
                &format!("{} argument(s)", plain.len()),
                positional.len(),
                format!("call it as `{name}({})`{note}", ps.join(", ")),
            );
        }
        for (a, p) in positional.iter().zip(plain.iter()) {
            let t = p.ty.clone();
            self.check(cx, &a.value, &t);
        }
        for a in positional.iter().skip(plain.len()) {
            self.synth(cx, &a.value);
        }
        let mut seen: Vec<String> = Vec::new();
        for a in args {
            let Some(kw) = &a.name else { continue };
            if cx.fn_calls == FnCalls::Law {
                let d = self
                    .err(
                        "E_KEYWORD_ARG",
                        kw.span,
                        "calls in laws omit port parameters; the referee supplies fresh fakes",
                    )
                    .with_fix(format!("remove `{}=...`", kw.name));
                self.emit(d);
                self.synth(cx, &a.value);
                continue;
            }
            if seen.contains(&kw.name) {
                let d = self
                    .err(
                        "E_KEYWORD_ARG",
                        kw.span,
                        format!("`{}` is given twice", kw.name),
                    )
                    .with_fix(format!("remove one `{}=`", kw.name));
                self.emit(d);
            }
            seen.push(kw.name.clone());
            let Some(p) = info.params.iter().find(|p| p.name == kw.name) else {
                let pn: Vec<&str> = ports.iter().map(|p| p.name.as_str()).collect();
                let mut d = self
                    .err(
                        "E_EXAMPLE",
                        kw.span,
                        format!("`{name}` has no parameter `{}`", kw.name),
                    )
                    .with_found(format!("`{}`", kw.name));
                d = match nearest(&kw.name, pn.iter().copied()) {
                    Some(s) => d.with_fix(format!("did you mean `{s}=`?")),
                    None => d.with_fix("only port parameters are passed by keyword"),
                };
                self.emit(d);
                self.synth(cx, &a.value);
                continue;
            };
            let Some(port) = p.port.clone() else {
                let d = self
                    .err(
                        "E_EXAMPLE",
                        kw.span,
                        format!(
                            "`{}` is not a port parameter; only ports are passed by keyword",
                            kw.name
                        ),
                    )
                    .with_fix(format!("pass `{}` by position", kw.name));
                self.emit(d);
                self.synth(cx, &a.value);
                continue;
            };
            let ok = matches!(&a.value.kind, ExprKind::Call { func, .. }
                if matches!(&func.kind, ExprKind::Name { name } if *name == port));
            if !ok {
                let d = self
                    .err(
                        "E_EXAMPLE",
                        a.value.span,
                        format!("pass a `{port}(...)` port constructor for `{}`", kw.name),
                    )
                    .with_fix(format!(
                        "write `{}={port}(state=..., method=[...])`",
                        kw.name
                    ));
                self.emit(d);
                continue;
            }
            if let ExprKind::Call { args: pargs, .. } = &a.value.kind {
                self.port_ctor(cx, &port, pargs);
            }
        }
        info.ret
    }

    fn port_ctor(&mut self, cx: &mut Cx, port: &str, args: &[Arg]) {
        let Some(info) = self.env.ports.get(port).cloned() else {
            return;
        };
        let mut seen: Vec<String> = Vec::new();
        let settable: Vec<String> = info
            .state
            .iter()
            .map(|(n, _)| n.clone())
            .chain(
                info.methods
                    .iter()
                    .filter(|m| m.kind == MethodKind::Source)
                    .map(|m| m.name.clone()),
            )
            .collect();
        for a in args {
            let Some(n) = &a.name else {
                let d = self
                    .err(
                        "E_KEYWORD_ARG",
                        a.value.span,
                        format!("port constructor `{port}(...)` takes keyword arguments"),
                    )
                    .with_fix(format!(
                        "name what you set: {}",
                        settable
                            .iter()
                            .map(|s| format!("{s}=..."))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ));
                self.emit(d);
                self.synth(cx, &a.value);
                continue;
            };
            if seen.contains(&n.name) {
                let d = self
                    .err(
                        "E_KEYWORD_ARG",
                        n.span,
                        format!("`{}` is given twice", n.name),
                    )
                    .with_fix(format!("remove one `{}=`", n.name));
                self.emit(d);
            }
            seen.push(n.name.clone());
            if let Some((_, t)) = info.state.iter().find(|(s, _)| *s == n.name) {
                let t = t.clone();
                self.check(cx, &a.value, &t);
                continue;
            }
            if let Some(m) = info.methods.iter().find(|m| m.name == n.name) {
                if m.kind == MethodKind::Source {
                    let want = Ty::list(m.ret.clone().unwrap_or(Ty::Err));
                    self.check(cx, &a.value, &want);
                } else {
                    let kind = if m.kind == MethodKind::Sink {
                        "sink"
                    } else {
                        "model"
                    };
                    let d = self
                        .err(
                            "E_EXAMPLE",
                            n.span,
                            format!("`{}` is a {kind} method; only state variables and source methods can be set", n.name),
                        )
                        .with_fix(format!("remove `{}=...`", n.name));
                    self.emit(d);
                    self.synth(cx, &a.value);
                }
                continue;
            }
            let names: Vec<&str> = settable.iter().map(String::as_str).collect();
            self.unknown_field(n, &format!("port `{port}`"), &names);
            self.synth(cx, &a.value);
        }
    }

    fn old(&mut self, cx: &mut Cx, e: &Expr, args: &[Arg]) -> Ty {
        if args.len() != 1 || args[0].name.is_some() {
            self.arity(
                e.span,
                "`old`",
                "1 argument",
                args.len(),
                "write `old(param)` or `old(port.state)`".into(),
            );
            self.args_quiet(cx, args);
            return Ty::Err;
        }
        let arg = &args[0].value;
        if !cx.old_ok {
            let d = self
                .err(
                    "E_OLD",
                    e.span,
                    format!("`old()` is only available in `ensures:`, `on raise:`, and `when` conditions, not in {}", cx.place),
                )
                .with_fix("refer to the current value directly here");
            self.emit(d);
            return self.value(cx, arg);
        }
        if let ExprKind::Name { name } = &arg.kind
            && let Some(p) = cx.param(name).cloned()
            && p.port.is_none()
        {
            if p.mutable {
                return p.ty;
            }
            let d = self
                .err(
                    "E_OLD",
                    arg.span,
                    format!("`{name}` is not `mut`, so it cannot change and `old({name})` is just `{name}`"),
                )
                .with_fix(format!("write `{name}`, or declare `mut {name}: {}` if the function modifies it", p.ty));
            self.emit(d);
            return p.ty;
        }
        if let ExprKind::Attr { obj, name: s } = &arg.kind
            && let ExprKind::Name { name: p } = &obj.kind
            && let Some(port) = cx.port_param(p)
            && let Some((_, t)) = self
                .env
                .ports
                .get(&port)
                .and_then(|i| i.state.iter().find(|(n, _)| *n == s.name))
        {
            return t.clone();
        }
        let d = self
            .err(
                "E_OLD",
                arg.span,
                "`old()` takes a `mut` parameter or a model port's state (`port.state`)",
            )
            .with_fix("write `old(param)` for a `mut` parameter or `old(port.state_var)`");
        self.emit(d);
        self.value(cx, arg)
    }

    fn method_call(
        &mut self,
        cx: &mut Cx,
        e: &Expr,
        obj: &Expr,
        recv: &Ty,
        m: &Ident,
        args: &[Arg],
    ) -> Ty {
        self.positional_only(&format!("method `{}`", m.name), args);
        let gen_ok = m.name == "join" && args.len() == 1;
        let tys: Vec<Ty> = args
            .iter()
            .map(|a| {
                let t = self.synth(cx, &a.value);
                if let Ty::Gen(_) = t
                    && !gen_ok
                {
                    self.gen_misuse(a.value.span);
                    return Ty::Err;
                }
                t
            })
            .collect();
        let name = m.name.as_str();
        let n = tys.len();
        let want_args = |mc: &mut Self, lo: usize, hi: usize, sig: &str| -> bool {
            if n < lo || n > hi {
                let want = if lo == hi {
                    format!("{lo} argument(s)")
                } else {
                    format!("{lo} to {hi} arguments")
                };
                mc.arity(
                    e.span,
                    &format!("`.{name}()`"),
                    &want,
                    n,
                    format!("call it as `{sig}`"),
                );
                return false;
            }
            true
        };
        let expect = |mc: &mut Self, i: usize, t: &Ty| {
            if let (Some(a), Some(at)) = (args.get(i), tys.get(i))
                && !Ty::fits(at, t)
            {
                mc.mismatch(&a.value, t, at);
            }
        };
        match recv {
            Ty::Str => match name {
                "lower" | "upper" => {
                    want_args(self, 0, 0, &format!("s.{name}()"));
                    Ty::Str
                }
                "isdigit" | "isalpha" => {
                    want_args(self, 0, 0, &format!("s.{name}()"));
                    Ty::Bool
                }
                "strip" => {
                    want_args(self, 0, 1, "s.strip() or s.strip(chars)");
                    expect(self, 0, &Ty::Str);
                    Ty::Str
                }
                "startswith" | "endswith" => {
                    want_args(self, 1, 1, &format!("s.{name}(prefix)"));
                    expect(self, 0, &Ty::Str);
                    Ty::Bool
                }
                "split" => {
                    want_args(self, 0, 1, "s.split() or s.split(sep)");
                    expect(self, 0, &Ty::Str);
                    Ty::list(Ty::Str)
                }
                "join" => {
                    if want_args(self, 1, 1, "sep.join(parts)") {
                        let el = self.iter_elem(&tys[0]);
                        match el {
                            Some(t) if Ty::fits(&t, &Ty::Str) => {}
                            _ => {
                                self.mismatch(&args[0].value, &Ty::list(Ty::Str), &tys[0]);
                            }
                        }
                    }
                    Ty::Str
                }
                "replace" => {
                    want_args(self, 2, 2, "s.replace(old, new)");
                    expect(self, 0, &Ty::Str);
                    expect(self, 1, &Ty::Str);
                    Ty::Str
                }
                "find" => {
                    want_args(self, 1, 1, "s.find(sub)");
                    expect(self, 0, &Ty::Str);
                    Ty::Int
                }
                _ => {
                    self.unknown_method(m, recv, STR_METHODS);
                    Ty::Err
                }
            },
            Ty::Map(k, v) => match name {
                "keys" => {
                    want_args(self, 0, 0, "m.keys()");
                    Ty::list((**k).clone())
                }
                "values" => {
                    want_args(self, 0, 0, "m.values()");
                    Ty::list((**v).clone())
                }
                "items" => {
                    want_args(self, 0, 0, "m.items()");
                    Ty::list(Ty::Tuple(vec![(**k).clone(), (**v).clone()]))
                }
                "get" => {
                    if !want_args(self, 1, 2, "m.get(key) or m.get(key, default)") {
                        return Ty::Err;
                    }
                    expect(self, 0, k);
                    if n == 2 {
                        match Ty::join(v, &tys[1]) {
                            Some(t) => t,
                            None => {
                                self.mismatch(&args[1].value, v, &tys[1]);
                                (**v).clone()
                            }
                        }
                    } else {
                        Ty::opt((**v).clone())
                    }
                }
                _ => {
                    self.unknown_method(m, recv, MAP_METHODS);
                    Ty::Err
                }
            },
            Ty::List(el) => match name {
                "index" | "count" => {
                    want_args(self, 1, 1, &format!("xs.{name}(x)"));
                    if let (Some(a), Some(at)) = (args.first(), tys.first())
                        && Ty::join(el, at).is_none()
                    {
                        self.mismatch(&a.value, el, at);
                    }
                    Ty::Int
                }
                _ => {
                    self.unknown_method(m, recv, LIST_METHODS);
                    Ty::Err
                }
            },
            Ty::Any => Ty::Any,
            t if t.is_vague() => Ty::Err,
            Ty::Opt(_) => self.maybe_none(obj, recv),
            t => {
                let d = self
                    .err(
                        "E_UNKNOWN_FIELD",
                        m.span,
                        format!("`{t}` has no method `{name}`"),
                    )
                    .with_fix("methods exist on str, map, and list values");
                self.emit(d);
                Ty::Err
            }
        }
    }

    fn unknown_method(&mut self, m: &Ident, recv: &Ty, methods: &[&str]) {
        let mut d = self
            .err(
                "E_UNKNOWN_FIELD",
                m.span,
                format!("`{recv}` has no method `{}`", m.name),
            )
            .with_found(format!("`{}`", m.name));
        d = match nearest(&m.name, methods.iter().copied()) {
            Some(s) => d.with_fix(format!("did you mean `.{s}()`?")),
            None => d.with_fix(format!("available methods: {}", methods.join(", "))),
        };
        self.emit(d);
    }

    // ---- builtins ------------------------------------------------------------------------

    fn builtin(&mut self, cx: &mut Cx, e: &Expr, b: &str, args: &[Arg]) -> Ty {
        if !self.positional_only(&format!("builtin `{b}`"), args) {
            self.args_quiet(cx, args);
            return Ty::Err;
        }
        if b == "fold" || b == "scan" {
            return self.fold(cx, e, b, args);
        }
        let gen_ok = matches!(
            b,
            "all" | "any" | "sum" | "min" | "max" | "sorted" | "list" | "set"
        ) && args.len() == 1;
        let tys: Vec<Ty> = args
            .iter()
            .map(|a| {
                let t = self.synth(cx, &a.value);
                if let Ty::Gen(_) = t
                    && !gen_ok
                {
                    self.gen_misuse(a.value.span);
                    return Ty::Err;
                }
                t
            })
            .collect();
        let n = tys.len();
        let want = |mc: &mut Self, lo: usize, hi: usize, sig: &str| -> bool {
            if n < lo || n > hi {
                let w = if lo == hi {
                    format!("{lo} argument(s)")
                } else if hi == usize::MAX {
                    format!("at least {lo} argument(s)")
                } else {
                    format!("{lo} to {hi} arguments")
                };
                mc.arity(
                    e.span,
                    &format!("`{b}`"),
                    &w,
                    n,
                    format!("call it as `{sig}`"),
                );
                return false;
            }
            true
        };
        let elem = |mc: &mut Self, i: usize| -> Ty {
            match mc.iter_elem(&tys[i]) {
                Some(t) => t,
                None => mc.not_iterable(&args[i].value, &tys[i]),
            }
        };
        match b {
            "len" => {
                if want(self, 1, 1, "len(x)") {
                    match &tys[0] {
                        Ty::Str | Ty::List(_) | Ty::Set(_) | Ty::Map(..) | Ty::Tuple(_) => {}
                        t if t.is_vague() => {}
                        Ty::Opt(_) => {
                            self.maybe_none(&args[0].value, &tys[0]);
                        }
                        t => {
                            self.type_error(
                                args[0].value.span,
                                format!("`len` needs a str, list, set, map, or tuple, found `{t}`"),
                                "pass a collection or a str",
                            );
                        }
                    }
                }
                Ty::Int
            }
            "sum" => {
                if !want(self, 1, 1, "sum(xs)") {
                    return Ty::Err;
                }
                match elem(self, 0) {
                    Ty::Int | Ty::Unknown => Ty::Int,
                    Ty::Float => Ty::Float,
                    Ty::Err => Ty::Err,
                    Ty::Any => Ty::Any,
                    t => self.type_error(
                        args[0].value.span,
                        format!("`sum` adds numbers, found elements of type `{t}`"),
                        "sum ints or floats; count booleans with `count(xs, true)` or `len([x for x in xs if ...])`",
                    ),
                }
            }
            "min" | "max" => {
                if !want(self, 1, usize::MAX, &format!("{b}(xs) or {b}(a, b)")) {
                    return Ty::Err;
                }
                let t = if n == 1 {
                    elem(self, 0)
                } else {
                    let mut acc = Ty::Unknown;
                    for (i, a) in args.iter().enumerate() {
                        acc = self.join_or_report(
                            &acc,
                            &tys[i],
                            &a.value,
                            &format!("arguments of `{b}`"),
                        );
                    }
                    acc
                };
                if !t.orderable() {
                    return self.type_error(
                        e.span,
                        format!("`{b}` needs ordered values, found `{t}`"),
                        "compare numbers, strings, or lists/tuples of those",
                    );
                }
                t
            }
            "abs" => {
                if !want(self, 1, 1, "abs(x)") {
                    return Ty::Err;
                }
                match &tys[0] {
                    Ty::Int | Ty::Float => tys[0].clone(),
                    t if t.is_vague() => Ty::Err,
                    t => self.type_error(
                        args[0].value.span,
                        format!("`abs` needs a number, found `{t}`"),
                        "pass an int or a float",
                    ),
                }
            }
            "all" | "any" => {
                if want(self, 1, 1, &format!("{b}(cond for x in xs)")) {
                    let t = elem(self, 0);
                    if !Ty::fits(&t, &Ty::Bool) {
                        self.type_error(
                            args[0].value.span,
                            format!("`{b}` needs booleans, found elements of type `{t}`"),
                            &format!("write `{b}(<condition> for x in xs)`"),
                        );
                    }
                }
                Ty::Bool
            }
            "sorted" => {
                if !want(self, 1, 1, "sorted(xs)") {
                    return Ty::Err;
                }
                let t = elem(self, 0);
                if !t.orderable() {
                    self.type_error(
                        args[0].value.span,
                        format!("`sorted` needs ordered elements, found `{t}`"),
                        "sort numbers, strings, or lists/tuples of those",
                    );
                }
                Ty::list(t)
            }
            "reversed" => {
                if !want(self, 1, 1, "reversed(xs)") {
                    return Ty::Err;
                }
                match &tys[0] {
                    Ty::List(_) => tys[0].clone(),
                    Ty::Str => Ty::list(Ty::Str),
                    t if t.is_vague() => Ty::Err,
                    t => self.type_error(
                        args[0].value.span,
                        format!("`reversed` needs a list or str, found `{t}`"),
                        "reverse a list, or `sorted(s)` a set first",
                    ),
                }
            }
            "list" => {
                if !want(self, 0, 1, "list() or list(xs)") {
                    return Ty::Err;
                }
                if n == 0 {
                    Ty::list(Ty::Unknown)
                } else {
                    Ty::list(elem(self, 0))
                }
            }
            "set" => {
                if !want(self, 0, 1, "set() or set(xs)") {
                    return Ty::Err;
                }
                if n == 0 {
                    return Ty::set(Ty::Unknown);
                }
                let t = elem(self, 0);
                if !self.hashable(&t) {
                    self.unhashable(args[0].value.span, &t, "set elements");
                }
                Ty::set(t)
            }
            "range" => {
                if want(self, 1, 3, "range(n), range(a, b), or range(a, b, step)") {
                    for (i, a) in args.iter().enumerate() {
                        if !Ty::fits(&tys[i], &Ty::Int) || tys[i] == Ty::Float {
                            self.mismatch(&a.value, &Ty::Int, &tys[i]);
                        }
                    }
                }
                Ty::list(Ty::Int)
            }
            "enumerate" => {
                if !want(self, 1, 1, "enumerate(xs)") {
                    return Ty::Err;
                }
                let t = elem(self, 0);
                Ty::list(Ty::Tuple(vec![Ty::Int, t]))
            }
            "zip" => {
                if !want(self, 1, usize::MAX, "zip(xs, ys)") {
                    return Ty::Err;
                }
                let ts: Vec<Ty> = (0..n).map(|i| elem(self, i)).collect();
                Ty::list(Ty::Tuple(ts))
            }
            "count" => {
                if !want(self, 2, 2, "count(xs, x)") {
                    return Ty::Int;
                }
                match &tys[0] {
                    Ty::List(el) => {
                        if Ty::join(el, &tys[1]).is_none() {
                            self.mismatch(&args[1].value, el, &tys[1]);
                        }
                    }
                    t if t.is_vague() => {}
                    t => {
                        self.type_error(
                            args[0].value.span,
                            format!("`count` needs a list, found `{t}`"),
                            "count occurrences in a list",
                        );
                    }
                }
                Ty::Int
            }
            "unique" | "is_sorted" => {
                if want(self, 1, 1, &format!("{b}(xs)")) {
                    match &tys[0] {
                        Ty::List(el) => {
                            if b == "is_sorted" && !el.orderable() {
                                self.type_error(
                                    args[0].value.span,
                                    format!("`is_sorted` needs ordered elements, found `{el}`"),
                                    "check numbers, strings, or lists/tuples of those",
                                );
                            }
                        }
                        t if t.is_vague() => {}
                        t => {
                            self.type_error(
                                args[0].value.span,
                                format!("`{b}` needs a list, found `{t}`"),
                                "pass a list",
                            );
                        }
                    }
                }
                Ty::Bool
            }
            _ => Ty::Err,
        }
    }

    fn fold(&mut self, cx: &mut Cx, e: &Expr, b: &str, args: &[Arg]) -> Ty {
        if args.len() != 3 {
            self.arity(
                e.span,
                &format!("`{b}`"),
                "3 arguments",
                args.len(),
                format!("call it as `{b}(step, init, xs)`"),
            );
            for a in args.iter().skip(1) {
                self.synth(cx, &a.value);
            }
            return Ty::Err;
        }
        let step = &args[0].value;
        let sig = match &step.kind {
            ExprKind::Name { name } if !cx.is_value(name) => {
                self.env.defs.get(name).cloned().map(|s| (name.clone(), s))
            }
            _ => None,
        };
        let Some((sname, sig)) = sig.filter(|(_, s)| s.params.len() == 2) else {
            let d = self
                .err(
                    "E_FOLD_STEP",
                    step.span,
                    format!("the first argument of `{b}` must name a two-parameter def"),
                )
                .with_fix(format!(
                    "declare `def step(acc: A, x: X) -> A:` and call `{b}(step, init, xs)`"
                ));
            self.emit(d);
            self.synth(cx, &args[1].value);
            self.synth(cx, &args[2].value);
            return Ty::Err;
        };
        if let Some(cur) = &self.current_def {
            self.def_edges
                .entry(cur.clone())
                .or_default()
                .insert(sname.clone());
        }
        let acc = sig.params[0].1.clone();
        let x = sig.params[1].1.clone();
        self.check(cx, &args[1].value, &acc);
        let xs = self.value(cx, &args[2].value);
        match self.iter_elem(&xs) {
            Some(el) => {
                if !Ty::fits(&el, &x) {
                    let d = self
                        .err(
                            "E_TYPE",
                            args[2].value.span,
                            format!("`{b}` passes elements of type `{el}` to `{sname}`, which takes `{x}`"),
                        )
                        .with_expected(format!("an iterable of `{x}`"))
                        .with_found(format!("`{xs}`"))
                        .with_fix(format!("pass a collection of `{x}`"));
                    self.emit(d);
                }
            }
            None => {
                self.not_iterable(&args[2].value, &xs);
            }
        }
        if !Ty::fits(&sig.ret, &acc) {
            let d = self
                .err(
                    "E_FOLD_STEP",
                    step.span,
                    format!(
                        "`{sname}` returns `{}` but its accumulator parameter has type `{acc}`",
                        sig.ret
                    ),
                )
                .with_fix(format!("make `{sname}` return its first parameter's type"));
            self.emit(d);
        }
        if b == "fold" {
            sig.ret
        } else {
            Ty::list(sig.ret)
        }
    }
}
