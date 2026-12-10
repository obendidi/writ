//! Semantic checks for one module: names, types, declarations, clause rules, examples, laws.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use writ_syntax::ast::*;
use writ_syntax::diag::{Diagnostic, nearest};
use writ_syntax::names::{
    BUILTIN_TYPES, is_builtin, is_snake, is_upper_camel, is_variant_case, to_snake, to_upper_camel,
    to_upper_snake,
};
use writ_syntax::pos::SourceMap;
use writ_syntax::walk;

use crate::expr::{Cx, FnCalls, Views};
use crate::project::{Module, Scope, SymKind};
use crate::ty::Ty;

/// Resolved declarations visible in a module, keyed by name.
#[derive(Debug, Default, Clone)]
pub(crate) struct Env {
    pub aliases: HashMap<String, Ty>,
    pub records: HashMap<String, Vec<(String, Ty)>>,
    pub enums: HashMap<String, Vec<VariantInfo>>,
    pub ports: HashMap<String, PortInfo>,
    pub defs: HashMap<String, Sig>,
    pub fns: HashMap<String, FnInfo>,
}

#[derive(Debug, Clone)]
pub(crate) struct VariantInfo {
    pub name: String,
    pub fields: Vec<(String, Ty)>,
}

#[derive(Debug, Clone)]
pub(crate) struct PortInfo {
    pub state: Vec<(String, Ty)>,
    pub methods: Vec<MethodInfo>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MethodKind {
    Sink,
    Source,
    Model,
}

#[derive(Debug, Clone)]
pub(crate) struct MethodInfo {
    pub name: String,
    pub params: Vec<(String, Ty)>,
    pub ret: Option<Ty>,
    pub kind: MethodKind,
}

#[derive(Debug, Clone)]
pub(crate) struct Sig {
    pub params: Vec<(String, Ty)>,
    pub ret: Ty,
}

#[derive(Debug, Clone)]
pub(crate) struct FnParam {
    pub name: String,
    pub ty: Ty,
    pub mutable: bool,
    pub port: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct FnInfo {
    pub params: Vec<FnParam>,
    pub ret: Ty,
    pub raises: Vec<String>,
}

/// The module checker. Expression typing lives in `expr.rs`.
pub(crate) struct Mc<'a> {
    pub modules: &'a BTreeMap<String, Module>,
    pub name: &'a str,
    pub file: &'a File,
    pub sm: &'a SourceMap<'a>,
    pub scope: &'a Scope,
    pub env: Env,
    pub diags: Vec<Diagnostic>,
    pub quiet: u32,
    pub cyclic: BTreeSet<String>,
    alias_busy: BTreeSet<String>,
    /// def -> defs it calls.
    pub def_edges: BTreeMap<String, BTreeSet<String>>,
    pub current_def: Option<String>,
}

pub(crate) fn check_module(
    modules: &BTreeMap<String, Module>,
    name: &str,
    file: &File,
    sm: &SourceMap,
    scope: &Scope,
    root: &Path,
    diags: &mut Vec<Diagnostic>,
) -> Env {
    let mut mc = Mc {
        modules,
        name,
        file,
        sm,
        scope,
        env: Env::default(),
        diags: Vec::new(),
        quiet: 0,
        cyclic: BTreeSet::new(),
        alias_busy: BTreeSet::new(),
        def_edges: BTreeMap::new(),
        current_def: None,
    };
    mc.check_binds(root);
    mc.check_declared_names();
    mc.import_env();
    mc.find_type_cycles();
    mc.resolve_types();
    mc.resolve_signatures();
    mc.check_import_deps();
    mc.check_bodies();
    mc.check_def_recursion();
    diags.append(&mut mc.diags);
    mc.env
}

impl<'a> Mc<'a> {
    pub(crate) fn emit(&mut self, d: Diagnostic) {
        if self.quiet == 0 {
            self.diags.push(d);
        }
    }

    pub(crate) fn err(&mut self, code: &str, span: Span, msg: impl Into<String>) -> Diagnostic {
        self.sm.error(code, span, msg)
    }

    fn local_item(&self, n: &str) -> Option<&'a Item> {
        self.file
            .items
            .iter()
            .find(|i| crate::project::item_name(i) == n)
    }

    fn origin_env(&self, n: &str) -> Option<&'a Env> {
        let sym = self.scope.get(n)?;
        if sym.origin == self.name {
            return None;
        }
        self.modules.get(&sym.origin).map(|m| &m.env)
    }

    // ---- binds ---------------------------------------------------------------------------

    fn check_binds(&mut self, root: &Path) {
        let mut seen: Vec<(BindLang, u32)> = Vec::new();
        for b in &self.file.binds {
            if let Some((_, line)) = seen.iter().find(|(l, _)| *l == b.lang) {
                let d = self
                    .err(
                        "E_DUPLICATE_BIND",
                        b.span,
                        format!("a second `bind` for the same language (first on line {line})"),
                    )
                    .with_fix("keep one `bind` line per language");
                self.emit(d);
                continue;
            }
            seen.push((b.lang, b.span.line));
            let p = Path::new(&b.path);
            let bad = b.path.is_empty()
                || p.is_absolute()
                || b.path.contains('\\')
                || p.components()
                    .any(|c| matches!(c, std::path::Component::ParentDir));
            if bad {
                let d = self
                    .err(
                        "E_BIND_PATH",
                        b.span,
                        format!("bind path \"{}\" must be relative to the project root and stay inside it", b.path),
                    )
                    .with_fix("write a forward-slash path relative to the directory holding writ.toml, without `..`");
                self.emit(d);
                continue;
            }
            if !root.join(p).is_file() {
                let d = self
                    .sm
                    .warning(
                        "W_BIND_MISSING",
                        b.span,
                        format!("bound implementation \"{}\" does not exist yet", b.path),
                    )
                    .with_fix(format!("create {} (relative to the project root)", b.path));
                self.emit(d);
            }
        }
    }

    // ---- names ---------------------------------------------------------------------------

    fn upper(&mut self, id: &Ident, what: &str) {
        if !is_upper_camel(&id.name) {
            let want = to_upper_camel(&id.name);
            let d = self
                .err(
                    "E_NAME_CASE",
                    id.span,
                    format!("{what} names are UpperCamelCase"),
                )
                .with_expected(format!("`{want}`"))
                .with_found(format!("`{}`", id.name))
                .with_fix(format!("rename `{}` to `{want}`", id.name));
            self.emit(d);
        }
    }

    fn variant_case(&mut self, id: &Ident) {
        if !is_variant_case(&id.name) {
            let want = if id.name.contains('_') {
                to_upper_snake(&id.name)
            } else {
                to_upper_camel(&id.name)
            };
            let d = self
                .err(
                    "E_NAME_CASE",
                    id.span,
                    "variant names are UpperCamelCase or UPPER_SNAKE_CASE",
                )
                .with_expected(format!("`{want}`"))
                .with_found(format!("`{}`", id.name))
                .with_fix(format!("rename `{}` to `{want}`", id.name));
            self.emit(d);
        }
    }

    fn snake(&mut self, id: &Ident, what: &str) {
        if !is_snake(&id.name) {
            let want = to_snake(&id.name);
            let d = self
                .err(
                    "E_NAME_CASE",
                    id.span,
                    format!("{what} names are snake_case"),
                )
                .with_expected(format!("`{want}`"))
                .with_found(format!("`{}`", id.name))
                .with_fix(format!("rename `{}` to `{want}`", id.name));
            self.emit(d);
        }
    }

    fn not_builtin(&mut self, id: &Ident, what: &str) {
        if is_builtin(&id.name) || BUILTIN_TYPES.contains(&id.name.as_str()) {
            let d = self
                .err(
                    "E_RESERVED",
                    id.span,
                    format!(
                        "{what} `{}` would shadow the builtin `{}`",
                        id.name, id.name
                    ),
                )
                .with_fix(format!("rename it, for example to `{}_of`", id.name));
            self.emit(d);
        }
    }

    /// A value name (parameter, binder, local) must not hide an item of the module.
    pub(crate) fn not_item(&mut self, id: &Ident, what: &str) {
        if let Some(sym) = self.scope.get(&id.name) {
            let kind = sym.kind.describe();
            let d = self
                .err(
                    "E_DUPLICATE_NAME",
                    id.span,
                    format!("{what} `{}` hides the {kind} `{}`", id.name, id.name),
                )
                .with_fix(format!(
                    "rename the {what}, for example to `{}_value`",
                    id.name
                ));
            self.emit(d);
        }
    }

    fn unique<'i>(&mut self, ids: impl IntoIterator<Item = &'i Ident>, what: &str) {
        let mut seen: HashMap<&str, u32> = HashMap::new();
        for id in ids {
            if let Some(line) = seen.get(id.name.as_str()) {
                let d = self
                    .err(
                        "E_DUPLICATE_NAME",
                        id.span,
                        format!(
                            "{what} `{}` is declared twice (first on line {line})",
                            id.name
                        ),
                    )
                    .with_fix(format!("rename or remove one of the two `{}`", id.name));
                self.emit(d);
            } else {
                seen.insert(&id.name, id.span.line);
            }
        }
    }

    fn check_declared_names(&mut self) {
        let file = self.file;
        for item in &file.items {
            match item {
                Item::Type(t) => {
                    self.upper(&t.name, "type");
                    if let TypeBody::Record { fields, .. } = &t.body {
                        for f in fields {
                            self.snake(&f.name, "field");
                        }
                        self.unique(fields.iter().map(|f| &f.name), "field");
                    }
                }
                Item::Enum(e) => {
                    self.upper(&e.name, "enum");
                    for v in &e.variants {
                        self.variant_case(&v.name);
                        for f in &v.fields {
                            self.snake(&f.name, "field");
                        }
                        self.unique(v.fields.iter().map(|f| &f.name), "field");
                    }
                }
                Item::Port(p) => {
                    self.upper(&p.name, "port");
                    for s in &p.state {
                        self.snake(&s.name, "state variable");
                    }
                    for m in &p.methods {
                        self.snake(&m.name, "method");
                        for prm in &m.params {
                            self.snake(&prm.name, "parameter");
                        }
                        self.unique(m.params.iter().map(|x| &x.name), "parameter");
                    }
                    let names: Vec<&Ident> = p
                        .state
                        .iter()
                        .map(|s| &s.name)
                        .chain(p.methods.iter().map(|m| &m.name))
                        .collect();
                    self.unique(names.iter().copied(), "port member");
                    for id in names {
                        if id.name == "calls" {
                            let d = self
                                .err(
                                    "E_RESERVED",
                                    id.span,
                                    "`calls` is the port's call-log view and cannot name a member",
                                )
                                .with_fix("rename it, for example to `calls_made`");
                            self.emit(d);
                        }
                    }
                }
                Item::Def(d) => {
                    self.snake(&d.name, "def");
                    self.not_builtin(&d.name, "def");
                    for prm in &d.params {
                        self.snake(&prm.name, "parameter");
                    }
                    self.unique(d.params.iter().map(|x| &x.name), "parameter");
                }
                Item::Fn(f) => {
                    self.snake(&f.name, "function");
                    self.not_builtin(&f.name, "function");
                    for prm in &f.params {
                        self.snake(&prm.name, "parameter");
                    }
                    self.unique(f.params.iter().map(|x| &x.name), "parameter");
                }
                Item::Law(l) => {
                    self.snake(&l.name, "law");
                    for b in &l.binders {
                        self.snake(&b.name, "binder");
                    }
                    self.unique(l.binders.iter().map(|x| &x.name), "binder");
                }
            }
        }
    }

    // ---- types ---------------------------------------------------------------------------

    /// Copy the resolved declarations of imported names from their origin modules.
    fn import_env(&mut self) {
        for (n, sym) in self.scope {
            if sym.origin == self.name {
                continue;
            }
            let Some(src) = self.modules.get(&sym.origin).map(|m| &m.env) else {
                continue;
            };
            if let Some(t) = src.aliases.get(n) {
                self.env.aliases.insert(n.clone(), t.clone());
            }
            if let Some(t) = src.records.get(n) {
                self.env.records.insert(n.clone(), t.clone());
            }
            if let Some(t) = src.enums.get(n) {
                self.env.enums.insert(n.clone(), t.clone());
            }
            if let Some(t) = src.ports.get(n) {
                self.env.ports.insert(n.clone(), t.clone());
            }
            if let Some(t) = src.defs.get(n) {
                self.env.defs.insert(n.clone(), t.clone());
            }
        }
    }

    fn type_refs(t: &TypeExpr, out: &mut BTreeSet<String>) {
        match t {
            TypeExpr::Named { name, args, .. } => {
                out.insert(name.name.clone());
                for a in args {
                    Self::type_refs(a, out);
                }
            }
            TypeExpr::Tuple { items, .. } => {
                for a in items {
                    Self::type_refs(a, out);
                }
            }
            TypeExpr::Optional { inner, .. } => Self::type_refs(inner, out),
            TypeExpr::Refined { base, .. } => Self::type_refs(base, out),
        }
    }

    /// Types, records, and enums of this module that refer to themselves.
    fn find_type_cycles(&mut self) {
        let mut graph: BTreeMap<String, (Span, BTreeSet<String>)> = BTreeMap::new();
        for item in &self.file.items {
            let mut refs = BTreeSet::new();
            let (name, span) = match item {
                Item::Type(t) => {
                    match &t.body {
                        TypeBody::Alias { ty } => Self::type_refs(ty, &mut refs),
                        TypeBody::Record { fields, .. } => {
                            for f in fields {
                                Self::type_refs(&f.ty, &mut refs);
                            }
                        }
                    }
                    (&t.name.name, t.name.span)
                }
                Item::Enum(e) => {
                    for v in &e.variants {
                        for f in &v.fields {
                            Self::type_refs(&f.ty, &mut refs);
                        }
                    }
                    (&e.name.name, e.name.span)
                }
                _ => continue,
            };
            graph.insert(name.clone(), (span, refs));
        }
        for start in graph.keys() {
            // Depth-first search for a path back to `start`.
            let mut stack: Vec<(String, Vec<String>)> = vec![(start.clone(), vec![start.clone()])];
            let mut seen = BTreeSet::new();
            let mut found: Option<Vec<String>> = None;
            while let Some((n, path)) = stack.pop() {
                let Some((_, refs)) = graph.get(&n) else {
                    continue;
                };
                for r in refs {
                    if r == start {
                        let mut p = path.clone();
                        p.push(r.clone());
                        found = Some(p);
                        break;
                    }
                    if graph.contains_key(r) && seen.insert(r.clone()) {
                        let mut p = path.clone();
                        p.push(r.clone());
                        stack.push((r.clone(), p));
                    }
                }
                if found.is_some() {
                    break;
                }
            }
            if let Some(p) = found {
                self.cyclic.insert(start.clone());
                let span = graph[start].0;
                let d = self
                    .err(
                        "E_RECURSIVE_TYPE",
                        span,
                        format!("type `{start}` refers to itself ({})", p.join(" -> ")),
                    )
                    .with_fix("recursive types are not supported; flatten the structure or refer to the nested value by an id");
                self.emit(d);
            }
        }
    }

    pub(crate) fn enum_is_unit(&self, n: &str) -> bool {
        if let Some(vs) = self.env.enums.get(n) {
            return vs.iter().all(|v| v.fields.is_empty());
        }
        match self.local_item(n) {
            Some(Item::Enum(e)) => e.variants.iter().all(|v| v.fields.is_empty()),
            _ => true,
        }
    }

    pub(crate) fn hashable(&self, t: &Ty) -> bool {
        match t {
            Ty::Int | Ty::Float | Ty::Str | Ty::Bool | Ty::None => true,
            Ty::Tuple(ts) => ts.iter().all(|t| self.hashable(t)),
            Ty::Opt(t) => self.hashable(t),
            Ty::Enum(n) => self.enum_is_unit(n),
            t => t.is_vague(),
        }
    }

    pub(crate) fn unhashable(&mut self, span: Span, t: &Ty, what: &str) {
        let d = self
            .err(
                "E_UNHASHABLE",
                span,
                format!("{what} must be hashable, but `{t}` is not"),
            )
            .with_found(format!("`{t}`"))
            .with_fix("use int, float, str, bool, a tuple of those, or an enum whose variants have no fields; key records by an id field instead");
        self.emit(d);
    }

    /// Resolve a written type. Port types are accepted only where `ports_ok`.
    pub(crate) fn resolve(&mut self, t: &TypeExpr, ports_ok: bool) -> Ty {
        match t {
            TypeExpr::Named { name, args, span } => {
                let n = name.name.as_str();
                let want = match n {
                    "int" | "float" | "str" | "bool" | "none" => 0,
                    "list" | "set" => 1,
                    "map" => 2,
                    _ => 0,
                };
                if args.len() != want {
                    let shape = match n {
                        "list" => "`list[T]`".to_string(),
                        "set" => "`set[T]`".to_string(),
                        "map" => "`map[K, V]`".to_string(),
                        _ => format!("`{n}` without type arguments"),
                    };
                    let d = self
                        .err(
                            "E_TYPE_ARGS",
                            *span,
                            format!("`{n}` takes {want} type argument(s), found {}", args.len()),
                        )
                        .with_expected(shape.clone())
                        .with_fix(format!("write {shape}"));
                    self.emit(d);
                    return Ty::Err;
                }
                match n {
                    "int" => Ty::Int,
                    "float" => Ty::Float,
                    "str" => Ty::Str,
                    "bool" => Ty::Bool,
                    "none" => Ty::None,
                    "list" => Ty::list(self.resolve(&args[0], false)),
                    "set" => {
                        let e = self.resolve(&args[0], false);
                        if !self.hashable(&e) {
                            self.unhashable(*span, &e, "set elements");
                        }
                        Ty::set(e)
                    }
                    "map" => {
                        let k = self.resolve(&args[0], false);
                        let v = self.resolve(&args[1], false);
                        if !self.hashable(&k) {
                            self.unhashable(args[0].span(), &k, "map keys");
                        }
                        Ty::map(k, v)
                    }
                    _ => self.named_type(name, ports_ok),
                }
            }
            TypeExpr::Tuple { items, .. } => {
                Ty::Tuple(items.iter().map(|i| self.resolve(i, false)).collect())
            }
            TypeExpr::Optional { inner, .. } => {
                let i = self.resolve(inner, false);
                Ty::opt(i)
            }
            TypeExpr::Refined { base, span, .. } => {
                let b = self.resolve(base, ports_ok);
                if let Ty::Port(p) = &b {
                    let d = self
                        .err(
                            "E_PORT_PARAM",
                            *span,
                            format!("port `{p}` cannot be refined"),
                        )
                        .with_fix("remove the `where` clause from the port parameter");
                    self.emit(d);
                }
                b
            }
        }
    }

    fn named_type(&mut self, name: &Ident, ports_ok: bool) -> Ty {
        let n = name.name.as_str();
        let Some(sym) = self.scope.get(n) else {
            let candidates: Vec<&str> = self
                .scope
                .iter()
                .filter(|(_, s)| matches!(s.kind, SymKind::Type | SymKind::Enum | SymKind::Port))
                .map(|(k, _)| k.as_str())
                .chain(BUILTIN_TYPES.iter().copied())
                .collect();
            let mut d = self
                .err("E_UNKNOWN_TYPE", name.span, format!("unknown type `{n}`"))
                .with_found(format!("`{n}`"));
            d = match nearest(n, candidates) {
                Some(s) => d.with_fix(format!("did you mean `{s}`?")),
                None => d.with_fix(format!(
                    "declare it (`type {n} = ...`, `type {n}:`, or `enum {n}:`) or import it with `use`"
                )),
            };
            self.emit(d);
            return Ty::Err;
        };
        match &sym.kind {
            SymKind::Type => {
                if self.cyclic.contains(n) {
                    return Ty::Err;
                }
                if sym.origin != self.name {
                    if let Some(t) = self.env.aliases.get(n) {
                        return t.clone();
                    }
                    return Ty::Record(n.to_string());
                }
                match self.local_item(n) {
                    Some(Item::Type(TypeDecl {
                        body: TypeBody::Alias { ty },
                        ..
                    })) => {
                        if let Some(t) = self.env.aliases.get(n) {
                            return t.clone();
                        }
                        if !self.alias_busy.insert(n.to_string()) {
                            return Ty::Err;
                        }
                        self.quiet += 1;
                        let t = self.resolve(ty, false);
                        self.quiet -= 1;
                        self.alias_busy.remove(n);
                        t
                    }
                    _ => Ty::Record(n.to_string()),
                }
            }
            SymKind::Enum => Ty::Enum(n.to_string()),
            SymKind::Port => {
                if ports_ok {
                    Ty::Port(n.to_string())
                } else {
                    let d = self
                        .err(
                            "E_PORT_PARAM",
                            name.span,
                            format!("port `{n}` can only be the type of a fn parameter"),
                        )
                        .with_fix(format!(
                            "pass the port as its own parameter of the fn, like `p: {n}`, and list it in `effects:`"
                        ));
                    self.emit(d);
                    Ty::Err
                }
            }
            SymKind::Variant { enum_name } => {
                let d = self
                    .err(
                        "E_UNKNOWN_TYPE",
                        name.span,
                        format!("`{n}` is a variant of `{enum_name}`, not a type"),
                    )
                    .with_fix(format!("use the enum type `{enum_name}`"));
                self.emit(d);
                Ty::Err
            }
            other => {
                let kind = other.describe();
                let d = self
                    .err(
                        "E_UNKNOWN_TYPE",
                        name.span,
                        format!("`{n}` is a {kind}, not a type"),
                    )
                    .with_fix("use a type, enum, or port name here");
                self.emit(d);
                Ty::Err
            }
        }
    }

    fn resolve_types(&mut self) {
        let file = self.file;
        // Aliases first (each resolved once, reporting errors), then records and enums.
        for item in &file.items {
            if let Item::Type(TypeDecl {
                name,
                body: TypeBody::Alias { ty },
                ..
            }) = item
            {
                if self.cyclic.contains(&name.name) {
                    self.env.aliases.insert(name.name.clone(), Ty::Err);
                    continue;
                }
                self.alias_busy.insert(name.name.clone());
                let t = self.resolve(ty, false);
                self.alias_busy.remove(&name.name);
                self.env.aliases.insert(name.name.clone(), t);
            }
        }
        for item in &file.items {
            match item {
                Item::Type(TypeDecl {
                    name,
                    body: TypeBody::Record { fields, .. },
                    ..
                }) => {
                    let fs = fields
                        .iter()
                        .map(|f| (f.name.name.clone(), self.resolve(&f.ty, false)))
                        .collect();
                    self.env.records.insert(name.name.clone(), fs);
                }
                Item::Enum(e) => {
                    let vs = e
                        .variants
                        .iter()
                        .map(|v| VariantInfo {
                            name: v.name.name.clone(),
                            fields: v
                                .fields
                                .iter()
                                .map(|f| (f.name.name.clone(), self.resolve(&f.ty, false)))
                                .collect(),
                        })
                        .collect();
                    self.env.enums.insert(e.name.name.clone(), vs);
                }
                _ => {}
            }
        }
    }

    fn resolve_signatures(&mut self) {
        let file = self.file;
        for item in &file.items {
            match item {
                Item::Port(p) => {
                    let state = p
                        .state
                        .iter()
                        .map(|s| (s.name.name.clone(), self.resolve(&s.ty, false)))
                        .collect();
                    let methods = p
                        .methods
                        .iter()
                        .map(|m| MethodInfo {
                            name: m.name.name.clone(),
                            params: m
                                .params
                                .iter()
                                .map(|x| (x.name.name.clone(), self.resolve(&x.ty, false)))
                                .collect(),
                            ret: m.ret.as_ref().map(|r| self.resolve(r, false)),
                            kind: match (&m.ret, &m.body) {
                                (_, Some(_)) => MethodKind::Model,
                                (Some(_), None) => MethodKind::Source,
                                (None, None) => MethodKind::Sink,
                            },
                        })
                        .collect();
                    self.env
                        .ports
                        .insert(p.name.name.clone(), PortInfo { state, methods });
                }
                Item::Def(d) => {
                    let params = d
                        .params
                        .iter()
                        .map(|x| (x.name.name.clone(), self.resolve(&x.ty, false)))
                        .collect();
                    let ret = self.resolve(&d.ret, false);
                    self.env
                        .defs
                        .insert(d.name.name.clone(), Sig { params, ret });
                }
                Item::Fn(f) => {
                    let params = f
                        .params
                        .iter()
                        .map(|x| {
                            let ty = self.resolve(&x.ty, true);
                            let port = match &ty {
                                Ty::Port(p) => Some(p.clone()),
                                _ => None,
                            };
                            FnParam {
                                name: x.name.name.clone(),
                                ty,
                                mutable: x.mutable,
                                port,
                            }
                        })
                        .collect();
                    let ret = f.ret.as_ref().map_or(Ty::None, |r| self.resolve(r, false));
                    let raises = f.raises.iter().map(|r| r.variant.name.clone()).collect();
                    self.env.fns.insert(
                        f.name.name.clone(),
                        FnInfo {
                            params,
                            ret,
                            raises,
                        },
                    );
                }
                _ => {}
            }
        }
    }

    // ---- imports -------------------------------------------------------------------------

    /// Names an item refers to (types and expression names), for import completeness.
    fn item_refs(item: &Item) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        let mut exprs: Vec<&Expr> = Vec::new();
        fn ty<'x>(t: &'x TypeExpr, out: &mut BTreeSet<String>, exprs: &mut Vec<&'x Expr>) {
            match t {
                TypeExpr::Named { name, args, .. } => {
                    out.insert(name.name.clone());
                    for a in args {
                        ty(a, out, exprs);
                    }
                }
                TypeExpr::Tuple { items, .. } => {
                    for a in items {
                        ty(a, out, exprs);
                    }
                }
                TypeExpr::Optional { inner, .. } => ty(inner, out, exprs),
                TypeExpr::Refined { base, pred, .. } => {
                    ty(base, out, exprs);
                    exprs.push(pred);
                }
            }
        }
        match item {
            Item::Type(t) => match &t.body {
                TypeBody::Alias { ty: x } => ty(x, &mut out, &mut exprs),
                TypeBody::Record { fields, invariant } => {
                    for f in fields {
                        ty(&f.ty, &mut out, &mut exprs);
                    }
                    exprs.extend(invariant.as_ref());
                }
            },
            Item::Enum(e) => {
                for v in &e.variants {
                    for f in &v.fields {
                        ty(&f.ty, &mut out, &mut exprs);
                    }
                }
            }
            Item::Port(p) => {
                for s in &p.state {
                    ty(&s.ty, &mut out, &mut exprs);
                    exprs.extend(s.init.as_ref());
                }
                for m in &p.methods {
                    for x in &m.params {
                        ty(&x.ty, &mut out, &mut exprs);
                    }
                    if let Some(r) = &m.ret {
                        ty(r, &mut out, &mut exprs);
                    }
                    if let Some(b) = &m.body {
                        for s in &b.stmts {
                            match s {
                                Stmt::Assign { value, .. } | Stmt::Return { value, .. } => {
                                    exprs.push(value)
                                }
                            }
                        }
                    }
                }
            }
            Item::Def(d) => {
                for x in &d.params {
                    ty(&x.ty, &mut out, &mut exprs);
                }
                ty(&d.ret, &mut out, &mut exprs);
                for s in &d.body.stmts {
                    match s {
                        Stmt::Assign { value, .. } | Stmt::Return { value, .. } => {
                            exprs.push(value)
                        }
                    }
                }
            }
            Item::Fn(_) | Item::Law(_) => {}
        }
        for e in exprs {
            walk::visit(e, &mut |x| match &x.kind {
                ExprKind::Name { name } => {
                    out.insert(name.clone());
                }
                ExprKind::Is { variant, .. } => {
                    out.insert(variant.name.clone());
                }
                _ => {}
            });
        }
        out
    }

    /// Every name an imported declaration depends on must be imported from the same module.
    fn check_import_deps(&mut self) {
        let file = self.file;
        for u in &file.uses {
            let Some(dep) = self.modules.get(&u.module.name) else {
                continue;
            };
            let Some(df) = &dep.file else { continue };
            for n in &u.names {
                let Some(item) = df
                    .items
                    .iter()
                    .find(|i| crate::project::item_name(i) == n.name)
                else {
                    continue;
                };
                if matches!(item, Item::Fn(_) | Item::Law(_)) {
                    continue;
                }
                let mut missing: Vec<String> = Vec::new();
                for r in Self::item_refs(item) {
                    if r == n.name {
                        continue;
                    }
                    let Some(dsym) = dep.scope.get(&r) else {
                        continue;
                    };
                    let needed = match &dsym.kind {
                        SymKind::Variant { enum_name } => enum_name.clone(),
                        SymKind::Fn | SymKind::Law => continue,
                        _ => r.clone(),
                    };
                    let ok = self
                        .scope
                        .get(&needed)
                        .is_some_and(|s| s.origin == dsym.origin);
                    if !ok && !missing.contains(&needed) {
                        missing.push(needed);
                    }
                }
                if !missing.is_empty() {
                    let list = missing
                        .iter()
                        .map(|m| format!("`{m}`"))
                        .collect::<Vec<_>>()
                        .join(", ");
                    let mut all: Vec<String> = u.names.iter().map(|x| x.name.clone()).collect();
                    all.extend(missing.iter().cloned());
                    let d = self
                        .err(
                            "E_USE_DEP",
                            n.span,
                            format!("`{}` uses {list}, which this module does not import", n.name),
                        )
                        .with_fix(format!(
                            "import them too: `use {}.{{{}}}` (names declared in other modules are imported from those modules)",
                            u.module.name,
                            all.join(", ")
                        ));
                    self.emit(d);
                }
            }
        }
    }

    // ---- bodies --------------------------------------------------------------------------

    /// Check the refinement predicates inside a written type.
    pub(crate) fn check_refinements(&mut self, t: &TypeExpr, prev: Option<&Ty>) {
        match t {
            TypeExpr::Named { args, .. } => {
                for a in args {
                    self.check_refinements(a, prev);
                }
            }
            TypeExpr::Tuple { items, .. } => {
                for a in items {
                    self.check_refinements(a, prev);
                }
            }
            TypeExpr::Optional { inner, .. } => self.check_refinements(inner, prev),
            TypeExpr::Refined { base, pred, .. } => {
                self.check_refinements(base, prev);
                self.quiet += 1;
                let it = self.resolve(base, true);
                self.quiet -= 1;
                let mut cx = Cx::new("a `where` refinement");
                cx.it = Some(it);
                cx.prev = prev.cloned();
                self.check_bool(&mut cx, pred);
            }
        }
    }

    fn check_bodies(&mut self) {
        let file = self.file;
        for item in &file.items {
            match item {
                Item::Type(t) => match &t.body {
                    TypeBody::Alias { ty } => self.check_refinements(ty, None),
                    TypeBody::Record { fields, invariant } => {
                        for f in fields {
                            self.check_refinements(&f.ty, None);
                        }
                        if let Some(inv) = invariant {
                            let mut cx = Cx::new("a record invariant");
                            cx.it = Some(Ty::Record(t.name.name.clone()));
                            self.check_bool(&mut cx, inv);
                        }
                    }
                },
                Item::Enum(e) => {
                    for v in &e.variants {
                        for f in &v.fields {
                            self.check_refinements(&f.ty, None);
                        }
                    }
                }
                Item::Port(p) => self.check_port(p),
                Item::Def(d) => self.check_def(d),
                Item::Fn(f) => self.check_fn(f),
                Item::Law(l) => self.check_law(l),
            }
        }
    }

    fn check_port(&mut self, p: &PortDecl) {
        let info = self.env.ports.get(&p.name.name).cloned();
        for s in &p.state {
            self.check_refinements(&s.ty, None);
            if let Some(init) = &s.init {
                let want = info
                    .as_ref()
                    .and_then(|i| i.state.iter().find(|(n, _)| *n == s.name.name))
                    .map_or(Ty::Err, |(_, t)| t.clone());
                let mut cx = Cx::new("a state initializer");
                self.check(&mut cx, init, &want);
            }
        }
        for m in &p.methods {
            for x in &m.params {
                if x.mutable {
                    self.mut_not_allowed(x, "port method");
                }
                self.check_refinements(&x.ty, None);
            }
            let minfo = info
                .as_ref()
                .and_then(|i| i.methods.iter().find(|mi| mi.name == m.name.name))
                .cloned();
            if let Some(r) = &m.ret {
                let prev = if m.body.is_none() {
                    minfo.as_ref().and_then(|mi| mi.ret.clone()).map(Ty::opt)
                } else {
                    None
                };
                self.check_refinements(r, prev.as_ref());
            }
            let Some(body) = &m.body else { continue };
            let mut cx = Cx::new("a model method body");
            if let Some(mi) = &minfo {
                for (n, t) in &mi.params {
                    cx.locals.push((n.clone(), t.clone()));
                }
            }
            let state: Vec<(String, Ty)> =
                info.as_ref().map(|i| i.state.clone()).unwrap_or_default();
            for (n, t) in &state {
                cx.locals.push((n.clone(), t.clone()));
            }
            let mut assigned: BTreeSet<String> = BTreeSet::new();
            let ret = minfo.as_ref().and_then(|mi| mi.ret.clone());
            let mut returned = false;
            for (i, s) in body.stmts.iter().enumerate() {
                if returned {
                    let d = self
                        .err(
                            "E_BODY",
                            stmt_span(s),
                            "statements after `return` never run",
                        )
                        .with_fix("make `return` the last line of the method body");
                    self.emit(d);
                    break;
                }
                match s {
                    Stmt::Assign { target, value, .. } => {
                        let Some((_, t)) = state.iter().find(|(n, _)| *n == target.name) else {
                            let names: Vec<&str> = state.iter().map(|(n, _)| n.as_str()).collect();
                            let mut d = self
                                .err(
                                    "E_MODEL_ASSIGN",
                                    target.span,
                                    format!(
                                        "`{}` is not a state variable of port `{}`; model method bodies only update state",
                                        target.name, p.name.name
                                    ),
                                )
                                .with_found(format!("`{}`", target.name));
                            d = match nearest(&target.name, names.iter().copied()) {
                                Some(s) => d.with_fix(format!("did you mean `{s}`?")),
                                None if names.is_empty() => d.with_fix(format!(
                                    "declare `state {}: <type>` in port `{}`",
                                    target.name, p.name.name
                                )),
                                None => d.with_fix(format!(
                                    "assign one of the state variables: {}",
                                    names.join(", ")
                                )),
                            };
                            self.emit(d);
                            let mut cx2 = Cx::new("a model method body");
                            std::mem::swap(&mut cx2.locals, &mut cx.locals);
                            self.synth(&mut cx2, value);
                            std::mem::swap(&mut cx2.locals, &mut cx.locals);
                            continue;
                        };
                        let t = t.clone();
                        if !assigned.insert(target.name.clone()) {
                            let d = self
                                .err(
                                    "E_MODEL_ASSIGN",
                                    target.span,
                                    format!("state `{}` is assigned twice", target.name),
                                )
                                .with_fix("combine the updates into one assignment");
                            self.emit(d);
                        }
                        self.check(&mut cx, value, &t);
                    }
                    Stmt::Return { value, span } => {
                        returned = true;
                        match &ret {
                            Some(t) => {
                                let t = t.clone();
                                self.check(&mut cx, value, &t);
                            }
                            None => {
                                let d = self
                                    .err(
                                        "E_BODY",
                                        *span,
                                        format!("method `{}` declares no return type", m.name.name),
                                    )
                                    .with_fix(format!(
                                        "add `-> <type>` to `fn {}(...)`, or remove the `return` line",
                                        m.name.name
                                    ));
                                self.emit(d);
                                self.synth(&mut cx, value);
                            }
                        }
                    }
                }
                let _ = i;
            }
            if ret.is_some() && !returned {
                let d = self
                    .err(
                        "E_BODY",
                        m.name.span,
                        format!(
                            "method `{}` returns a value but its body has no `return`",
                            m.name.name
                        ),
                    )
                    .with_fix("end the body with `return <expression>`");
                self.emit(d);
            }
        }
    }

    fn mut_not_allowed(&mut self, x: &Param, what: &str) {
        let d = self
            .err(
                "E_MUT",
                x.name.span,
                format!("`mut` is only allowed on fn parameters, not on {what} parameters"),
            )
            .with_fix(format!("remove `mut` from `{}`", x.name.name));
        self.emit(d);
    }

    fn check_def(&mut self, d: &DefDecl) {
        self.current_def = Some(d.name.name.clone());
        self.def_edges.entry(d.name.name.clone()).or_default();
        let sig = self.env.defs.get(&d.name.name).cloned();
        let mut cx = Cx::new("a def body");
        for x in &d.params {
            if x.mutable {
                self.mut_not_allowed(x, "def");
            }
            self.not_item(&x.name, "parameter");
            self.check_refinements(&x.ty, None);
        }
        self.check_refinements(&d.ret, None);
        if let Some(sig) = &sig {
            for (n, t) in &sig.params {
                cx.locals.push((n.clone(), t.clone()));
            }
        }
        let mut returned = false;
        for s in &d.body.stmts {
            if returned {
                let dg = self
                    .err(
                        "E_BODY",
                        stmt_span(s),
                        "statements after `return` never run",
                    )
                    .with_fix("make `return` the last line of the def");
                self.emit(dg);
                break;
            }
            match s {
                Stmt::Assign { target, value, .. } => {
                    self.snake(target, "local");
                    self.not_item(target, "local");
                    if cx.locals.iter().any(|(n, _)| *n == target.name) {
                        let dg = self
                            .err(
                                "E_DUPLICATE_NAME",
                                target.span,
                                format!("`{}` is already defined in this def", target.name),
                            )
                            .with_fix("each name in a def is assigned once; use a new name");
                        self.emit(dg);
                    }
                    let t = self.synth(&mut cx, value);
                    let t = match t {
                        Ty::Gen(_) => {
                            self.gen_misuse(value.span);
                            Ty::Err
                        }
                        t => t,
                    };
                    cx.locals.push((target.name.clone(), t));
                }
                Stmt::Return { value, .. } => {
                    returned = true;
                    let want = sig.as_ref().map_or(Ty::Err, |s| s.ret.clone());
                    self.check(&mut cx, value, &want);
                }
            }
        }
        if !returned {
            let dg = self
                .err(
                    "E_BODY",
                    d.name.span,
                    format!("def `{}` has no `return` line", d.name.name),
                )
                .with_fix("end the def body with `return <expression>`");
            self.emit(dg);
        }
        self.current_def = None;
    }

    fn check_fn(&mut self, f: &FnDecl) {
        let Some(info) = self.env.fns.get(&f.name.name).cloned() else {
            return;
        };
        for x in &f.params {
            self.not_item(&x.name, "parameter");
            self.check_refinements(&x.ty, None);
        }
        if let Some(r) = &f.ret {
            self.check_refinements(r, None);
        }
        // mut rules
        for (x, p) in f.params.iter().zip(&info.params) {
            if !x.mutable {
                continue;
            }
            let mutable_ty = matches!(
                p.ty,
                Ty::List(_) | Ty::Set(_) | Ty::Map(..) | Ty::Record(_) | Ty::Err
            );
            if !mutable_ty {
                let d = self
                    .err(
                        "E_MUT",
                        x.name.span,
                        format!("`mut` on `{}`, but `{}` values cannot be modified in place", x.name.name, p.ty),
                    )
                    .with_fix(format!("remove `mut` from `{}`; only lists, sets, maps, and records can be mutated", x.name.name));
                self.emit(d);
            }
        }
        // effects
        let mut listed: BTreeSet<String> = BTreeSet::new();
        for e in &f.effects {
            match info.params.iter().find(|p| p.name == e.name) {
                None => {
                    let ports: Vec<&str> = info
                        .params
                        .iter()
                        .filter(|p| p.port.is_some())
                        .map(|p| p.name.as_str())
                        .collect();
                    let mut d = self
                        .err(
                            "E_EFFECT_NOT_PORT",
                            e.span,
                            format!(
                                "`effects:` lists `{}`, which is not a parameter of `{}`",
                                e.name, f.name.name
                            ),
                        )
                        .with_found(format!("`{}`", e.name));
                    d = match nearest(&e.name, ports.iter().copied()) {
                        Some(s) => d.with_fix(format!("did you mean `{s}`?")),
                        None => d.with_fix(format!(
                            "add a port parameter `{}: <Port>` to `{}`, or remove it from `effects:`",
                            e.name, f.name.name
                        )),
                    };
                    self.emit(d);
                }
                Some(p) if p.port.is_none() && p.ty != Ty::Err => {
                    let d = self
                        .err(
                            "E_EFFECT_NOT_PORT",
                            e.span,
                            format!(
                                "`{}` has type `{}`; `effects:` lists port parameters only",
                                e.name, p.ty
                            ),
                        )
                        .with_fix(format!("remove `{}` from `effects:`", e.name));
                    self.emit(d);
                }
                Some(_) => {
                    if !listed.insert(e.name.clone()) {
                        let d = self
                            .err(
                                "E_DUPLICATE_NAME",
                                e.span,
                                format!("`{}` is listed twice in `effects:`", e.name),
                            )
                            .with_fix("list each port once");
                        self.emit(d);
                    }
                }
            }
        }
        for (x, p) in f.params.iter().zip(&info.params) {
            if p.port.is_some() && !listed.contains(&p.name) {
                let fix = if f.effects.is_empty() {
                    format!(
                        "add `effects: {}` as the first clause of `{}`",
                        p.name, f.name.name
                    )
                } else {
                    format!("add `{}` to the `effects:` line", p.name)
                };
                let d = self
                    .err(
                        "E_PORT_NOT_IN_EFFECTS",
                        x.name.span,
                        format!("port parameter `{}` is not listed in `effects:`", p.name),
                    )
                    .with_fix(fix);
                self.emit(d);
            }
            if p.port.is_some() && x.mutable {
                let d = self
                    .err(
                        "E_MUT",
                        x.name.span,
                        format!("port parameter `{}` cannot be `mut`", p.name),
                    )
                    .with_fix(format!("remove `mut` from `{}`", p.name));
                self.emit(d);
            }
        }
        if matches!(info.ret, Ty::Port(_)) {
            // `resolve` already rejects ports outside parameters.
        }
        // raises
        let mut seen: BTreeMap<String, u32> = BTreeMap::new();
        let mut enums: Vec<String> = Vec::new();
        for r in &f.raises {
            let v = &r.variant.name;
            if let Some(line) = seen.get(v) {
                let d = self
                    .err(
                        "E_DUPLICATE_RAISE",
                        r.variant.span,
                        format!("`{v}` is listed twice in `raises:` (first on line {line})"),
                    )
                    .with_fix(format!(
                        "keep one `{v}` line; combine its conditions with `or`: `{v} when a or b`"
                    ));
                self.emit(d);
            } else {
                seen.insert(v.clone(), r.variant.span.line);
            }
            match self.scope.get(v).map(|s| &s.kind) {
                Some(SymKind::Variant { enum_name }) => {
                    if !enums.contains(enum_name) {
                        enums.push(enum_name.clone());
                    }
                }
                _ => self.unknown_variant(&r.variant, None),
            }
        }
        let fn_cx = |place: &'static str| {
            let mut cx = Cx::new(place);
            cx.params = info.params.clone();
            cx.fn_name = Some(f.name.name.clone());
            cx
        };
        for e in &f.requires {
            let mut cx = fn_cx("`requires:`");
            cx.views = Views::State;
            self.check_bool(&mut cx, e);
        }
        for r in &f.raises {
            if let Some(w) = &r.when {
                let mut cx = fn_cx("a `when` condition");
                cx.views = Views::Full;
                cx.old_ok = true;
                self.check_bool(&mut cx, w);
            }
        }
        for e in &f.ensures {
            let mut cx = fn_cx("`ensures:`");
            cx.views = Views::Full;
            cx.old_ok = true;
            cx.result = Some(info.ret.clone());
            self.check_bool(&mut cx, e);
        }
        let error_ty = match enums.len() {
            0 => None,
            1 => Some(Ty::Enum(enums[0].clone())),
            _ => Some(Ty::Union(enums.clone())),
        };
        for e in &f.on_raise {
            let mut cx = fn_cx("`on raise:`");
            cx.views = Views::Full;
            cx.old_ok = true;
            cx.error = error_ty.clone();
            cx.error_missing = error_ty.is_none();
            self.check_bool(&mut cx, e);
        }
        for x in &f.examples {
            self.check_example(f, x);
        }
    }

    pub(crate) fn unknown_variant(&mut self, v: &Ident, within: Option<&str>) {
        let candidates: Vec<String> = match within {
            Some(e) => self
                .env
                .enums
                .get(e)
                .map(|vs| vs.iter().map(|x| x.name.clone()).collect())
                .unwrap_or_default(),
            None => self
                .scope
                .iter()
                .filter(|(_, s)| matches!(s.kind, SymKind::Variant { .. }))
                .map(|(k, _)| k.clone())
                .collect(),
        };
        let mut d = self
            .err(
                "E_UNKNOWN_VARIANT",
                v.span,
                format!("unknown variant `{}`", v.name),
            )
            .with_found(format!("`{}`", v.name));
        d = match nearest(&v.name, candidates.iter().map(String::as_str)) {
            Some(s) => d.with_fix(format!("did you mean `{s}`?")),
            None if candidates.is_empty() => d.with_fix(format!(
                "declare it in an enum (`enum Errors:` with a `{}` line) or import its enum",
                v.name
            )),
            None => d.with_fix(format!("use one of: {}", candidates.join(", "))),
        };
        self.emit(d);
    }

    fn check_example(&mut self, f: &FnDecl, x: &Example) {
        let mut cx = Cx::new("`examples:`");
        cx.fn_calls = FnCalls::Example;
        if let Some(v) = &x.raises {
            let callee = match &x.expr.kind {
                ExprKind::Call { func, .. } => match &func.kind {
                    ExprKind::Name { name } => {
                        self.env.fns.contains_key(name).then(|| name.clone())
                    }
                    _ => None,
                },
                _ => None,
            };
            let Some(callee) = callee else {
                let d = self
                    .err(
                        "E_EXAMPLE",
                        x.expr.span,
                        "a `raises` example is a direct call of a function of this module",
                    )
                    .with_fix(format!("write `{}(...) raises {}`", f.name.name, v.name));
                self.emit(d);
                self.synth(&mut cx, &x.expr);
                return;
            };
            self.synth(&mut cx, &x.expr);
            if !matches!(
                self.scope.get(&v.name).map(|s| &s.kind),
                Some(SymKind::Variant { .. })
            ) {
                self.unknown_variant(v, None);
                return;
            }
            let raises = self
                .env
                .fns
                .get(&callee)
                .map(|i| i.raises.clone())
                .unwrap_or_default();
            if !raises.contains(&v.name) {
                let d = self
                    .err(
                        "E_EXAMPLE",
                        v.span,
                        format!("`{callee}` does not declare `{}` in `raises:`", v.name),
                    )
                    .with_fix(format!(
                        "add `{}` to the `raises:` clause of `{callee}`, or expect one of: {}",
                        v.name,
                        if raises.is_empty() {
                            "(none declared)".to_string()
                        } else {
                            raises.join(", ")
                        }
                    ));
                self.emit(d);
            }
            return;
        }
        let t = self.synth(&mut cx, &x.expr);
        if !Ty::fits(&t, &Ty::Bool) {
            let d = self
                .err(
                    "E_TYPE",
                    x.expr.span,
                    format!("an example is a boolean expression, found `{t}`"),
                )
                .with_expected("`bool`")
                .with_found(format!("`{t}`"))
                .with_fix(format!(
                    "compare the call with its expected value: `{}(...) == <value>`",
                    f.name.name
                ));
            self.emit(d);
        } else if cx.module_fn_calls == 0 {
            let d = self
                .err(
                    "E_EXAMPLE",
                    x.expr.span,
                    "this example calls no function of this module",
                )
                .with_fix(format!(
                    "write the example as `{}(...) == <value>`",
                    f.name.name
                ));
            self.emit(d);
        }
    }

    fn check_law(&mut self, l: &LawDecl) {
        let mut cx = Cx::new("a law");
        cx.fn_calls = FnCalls::Law;
        for b in &l.binders {
            self.not_item(&b.name, "binder");
            let t = self.resolve(&b.ty, false);
            self.check_refinements(&b.ty, None);
            cx.locals.push((b.name.name.clone(), t));
        }
        for e in &l.requires {
            self.check_bool(&mut cx, e);
        }
        self.check_bool(&mut cx, &l.body);
    }

    fn check_def_recursion(&mut self) {
        let edges = self.def_edges.clone();
        let mut reported: BTreeSet<String> = BTreeSet::new();
        for start in edges.keys() {
            let mut stack: Vec<(String, Vec<String>)> = vec![(start.clone(), vec![start.clone()])];
            let mut seen = BTreeSet::new();
            let mut found = None;
            'search: while let Some((n, path)) = stack.pop() {
                for c in edges.get(&n).into_iter().flatten() {
                    if c == start {
                        let mut p = path.clone();
                        p.push(c.clone());
                        found = Some(p);
                        break 'search;
                    }
                    if seen.insert(c.clone()) {
                        let mut p = path.clone();
                        p.push(c.clone());
                        stack.push((c.clone(), p));
                    }
                }
            }
            let Some(p) = found else { continue };
            if !reported.insert(start.clone()) {
                continue;
            }
            let Some(Item::Def(d)) = self.local_item(start) else {
                continue;
            };
            let span = d.name.span;
            let dg = self
                .err(
                    "E_DEF_RECURSION",
                    span,
                    format!("def `{start}` is recursive ({})", p.join(" -> ")),
                )
                .with_fix("defs cannot call themselves; express repetition with a comprehension, `fold`, or `scan`");
            self.emit(dg);
        }
    }

    pub(crate) fn gen_misuse(&mut self, span: Span) {
        let d = self
            .err(
                "E_TYPE",
                span,
                "a generator is only allowed as the sole argument of all, any, sum, min, max, sorted, list, or set",
            )
            .with_fix("use a list comprehension `[...]` instead");
        self.emit(d);
    }

    #[allow(dead_code)]
    pub(crate) fn origin_of(&self, n: &str) -> Option<&'a Env> {
        self.origin_env(n)
    }
}

fn stmt_span(s: &Stmt) -> Span {
    match s {
        Stmt::Assign { span, .. } | Stmt::Return { span, .. } => *span,
    }
}

trait TypeExprSpan {
    fn span(&self) -> Span;
}

impl TypeExprSpan for TypeExpr {
    fn span(&self) -> Span {
        match self {
            TypeExpr::Named { span, .. }
            | TypeExpr::Tuple { span, .. }
            | TypeExpr::Optional { span, .. }
            | TypeExpr::Refined { span, .. } => *span,
        }
    }
}
