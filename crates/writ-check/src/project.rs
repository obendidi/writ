//! Project loading: modules, `use` imports, the import graph, and visible-name scopes.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use writ_syntax::ast::{File, Item, Span, Use};
use writ_syntax::diag::{Diagnostic, nearest};
use writ_syntax::names::{is_snake, to_snake};
use writ_syntax::pos::SourceMap;

use crate::check::{self, Env};
use crate::{Config, Project};

/// What a visible name refers to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SymKind {
    Type,
    Enum,
    Variant { enum_name: String },
    Port,
    Def,
    Fn,
    Law,
}

impl SymKind {
    pub(crate) fn describe(&self) -> &'static str {
        match self {
            SymKind::Type => "type",
            SymKind::Enum => "enum",
            SymKind::Variant { .. } => "variant",
            SymKind::Port => "port",
            SymKind::Def => "def",
            SymKind::Fn => "fn",
            SymKind::Law => "law",
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Sym {
    pub origin: String,
    pub kind: SymKind,
    pub span: Span,
}

pub(crate) type Scope = BTreeMap<String, Sym>;

pub(crate) struct Module {
    pub name: String,
    pub path: PathBuf,
    pub display: String,
    pub rel_path: String,
    pub source: String,
    pub sha256: String,
    pub file: Option<File>,
    /// Errors in this module or in a module it imports.
    pub errors: bool,
    pub scope: Scope,
    /// Resolved declarations of this module's own items.
    pub env: Env,
}

pub(crate) fn item_name(i: &Item) -> &str {
    match i {
        Item::Type(t) => &t.name.name,
        Item::Enum(e) => &e.name.name,
        Item::Port(p) => &p.name.name,
        Item::Def(d) => &d.name.name,
        Item::Fn(f) => &f.name.name,
        Item::Law(l) => &l.name.name,
    }
}

fn item_kind(i: &Item) -> SymKind {
    match i {
        Item::Type(_) => SymKind::Type,
        Item::Enum(_) => SymKind::Enum,
        Item::Port(_) => SymKind::Port,
        Item::Def(_) => SymKind::Def,
        Item::Fn(_) => SymKind::Fn,
        Item::Law(_) => SymKind::Law,
    }
}

fn item_span(i: &Item) -> Span {
    match i {
        Item::Type(t) => t.name.span,
        Item::Enum(e) => e.name.span,
        Item::Port(p) => p.name.span,
        Item::Def(d) => d.name.span,
        Item::Fn(f) => f.name.span,
        Item::Law(l) => l.name.span,
    }
}

pub(crate) fn check_project(config: &Config) -> (Project, Vec<Diagnostic>) {
    let dir = &config.contracts_dir;
    let mut files = Vec::new();
    let mut diags = Vec::new();
    match std::fs::read_dir(dir) {
        Ok(rd) => {
            let mut paths: Vec<PathBuf> = rd
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.is_file() && p.extension().is_some_and(|x| x == "writ"))
                .collect();
            paths.sort();
            for p in paths {
                match std::fs::read_to_string(&p) {
                    Ok(src) => files.push((p, src)),
                    Err(e) => diags.push(Diagnostic::global(
                        "E_IO",
                        &p.display().to_string(),
                        format!("cannot read contract: {e}"),
                    )),
                }
            }
        }
        Err(e) => {
            diags.push(
                Diagnostic::global(
                    "E_CONFIG",
                    &config.root.join("writ.toml").display().to_string(),
                    format!("cannot read the contracts directory {}: {e}", dir.display()),
                )
                .with_fix("create the directory, or set `[writ] contracts` in writ.toml to the directory holding your .writ files"),
            );
        }
    }
    let (project, mut more) = check_sources(&config.root, files);
    diags.append(&mut more);
    (project, diags)
}

/// Check in-memory contract sources as one project rooted at `root`. Each entry is a `.writ` path
/// (its stem is the module name) and its text. Used by `check_project` and by tests.
pub fn check_sources(root: &Path, files: Vec<(PathBuf, String)>) -> (Project, Vec<Diagnostic>) {
    let mut diags = Vec::new();
    let mut modules: BTreeMap<String, Module> = BTreeMap::new();
    for (path, source) in files {
        let display = path.display().to_string();
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        let rel_path = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        let sha256 = hex(&Sha256::digest(source.as_bytes()));
        let (file, mut pd) = writ_syntax::parse(&source, &display);
        let mut errors = pd.iter().any(Diagnostic::is_error);
        diags.append(&mut pd);
        if let Some(f) = &file {
            let sm = SourceMap::new(&display, &source);
            if !is_snake(&name) {
                errors = true;
                diags.push(
                    sm.error(
                        "E_MODULE_NAME",
                        f.module.span,
                        format!("contract file name `{name}.writ` is not a snake_case module name"),
                    )
                    .with_fix(format!(
                        "rename the file to `{}.writ` and the header to `writ {}`",
                        to_snake(&name),
                        to_snake(&name)
                    )),
                );
            } else if f.module.name != name {
                errors = true;
                diags.push(
                    sm.error(
                        "E_MODULE_NAME",
                        f.module.span,
                        format!(
                            "module name `{}` does not match the file name `{name}.writ`",
                            f.module.name
                        ),
                    )
                    .with_expected(format!("`writ {name}`"))
                    .with_found(format!("`writ {}`", f.module.name))
                    .with_fix(format!("change the first line to `writ {name}`")),
                );
            }
        }
        modules.insert(
            name.clone(),
            Module {
                name,
                path,
                display,
                rel_path,
                source,
                sha256,
                file,
                errors,
                scope: Scope::new(),
                env: Env::default(),
            },
        );
    }

    let order = import_order(&mut modules, &mut diags);
    for name in order {
        let (scope, dep_errors, mut sd) = build_scope(&modules, &name);
        let m = &modules[&name];
        let Some(file) = &m.file else { continue };
        let sm = SourceMap::new(&m.display, &m.source);
        let mut md = std::mem::take(&mut sd);
        let env = check::check_module(&modules, &name, file, &sm, &scope, root, &mut md);
        let own_errors = md.iter().any(Diagnostic::is_error);
        diags.append(&mut md);
        let m = modules.get_mut(&name).expect("module exists");
        m.errors |= own_errors || dep_errors;
        m.scope = scope;
        m.env = env;
    }
    diags.sort_by(|a, b| (&a.file, a.line, a.col).cmp(&(&b.file, b.line, b.col)));
    (
        Project {
            root: root.to_path_buf(),
            modules,
        },
        diags,
    )
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Topological order of the modules over `use` edges (dependencies first). Unknown modules and
/// cycles are reported; modules in a cycle are left out and marked as erroneous.
fn import_order(
    modules: &mut BTreeMap<String, Module>,
    diags: &mut Vec<Diagnostic>,
) -> Vec<String> {
    let names: BTreeSet<String> = modules.keys().cloned().collect();
    let mut edges: BTreeMap<String, Vec<(String, Use)>> = BTreeMap::new();
    for (name, m) in modules.iter() {
        let Some(f) = &m.file else { continue };
        let sm = SourceMap::new(&m.display, &m.source);
        let mut es = Vec::new();
        for u in &f.uses {
            let target = &u.module.name;
            if !names.contains(target) {
                let mut d = sm
                    .error(
                        "E_USE",
                        u.module.span,
                        format!("no contract module `{target}` in the contracts directory"),
                    )
                    .with_found(format!("`{target}`"));
                d = match nearest(target, names.iter().map(String::as_str).filter(|n| *n != name)) {
                    Some(s) => d.with_fix(format!("did you mean `use {s}.{{...}}`?")),
                    None => d.with_fix(format!(
                        "create `{target}.writ` in the contracts directory, or remove this `use` line"
                    )),
                };
                diags.push(d);
            } else if target == name {
                diags.push(
                    sm.error(
                        "E_IMPORT_CYCLE",
                        u.span,
                        format!("module `{name}` imports itself"),
                    )
                    .with_fix("remove this `use` line; a module's own names are always visible"),
                );
            } else {
                es.push((target.clone(), u.clone()));
            }
        }
        edges.insert(name.clone(), es);
    }
    let bad_use: Vec<String> = modules
        .iter()
        .filter(|(n, m)| {
            m.file.as_ref().is_some_and(|f| {
                f.uses
                    .iter()
                    .any(|u| !names.contains(&u.module.name) || &u.module.name == *n)
            })
        })
        .map(|(n, _)| n.clone())
        .collect();
    for n in bad_use {
        if let Some(m) = modules.get_mut(&n) {
            m.errors = true;
        }
    }

    // Tarjan's strongly connected components.
    struct T<'g> {
        edges: &'g BTreeMap<String, Vec<(String, Use)>>,
        index: HashMap<String, usize>,
        low: HashMap<String, usize>,
        on: BTreeSet<String>,
        stack: Vec<String>,
        next: usize,
        sccs: Vec<Vec<String>>,
    }
    fn strong(t: &mut T, v: &str) {
        t.index.insert(v.to_string(), t.next);
        t.low.insert(v.to_string(), t.next);
        t.next += 1;
        t.stack.push(v.to_string());
        t.on.insert(v.to_string());
        let targets: Vec<String> = t
            .edges
            .get(v)
            .map(|es| es.iter().map(|(w, _)| w.clone()).collect())
            .unwrap_or_default();
        for w in targets {
            if !t.index.contains_key(&w) {
                strong(t, &w);
                let lw = t.low[&w];
                let lv = t.low[v];
                t.low.insert(v.to_string(), lv.min(lw));
            } else if t.on.contains(&w) {
                let iw = t.index[&w];
                let lv = t.low[v];
                t.low.insert(v.to_string(), lv.min(iw));
            }
        }
        if t.low[v] == t.index[v] {
            let mut comp = Vec::new();
            while let Some(w) = t.stack.pop() {
                t.on.remove(&w);
                let done = w == v;
                comp.push(w);
                if done {
                    break;
                }
            }
            t.sccs.push(comp);
        }
    }
    let mut t = T {
        edges: &edges,
        index: HashMap::new(),
        low: HashMap::new(),
        on: BTreeSet::new(),
        stack: Vec::new(),
        next: 0,
        sccs: Vec::new(),
    };
    for n in edges.keys() {
        if !t.index.contains_key(n) {
            strong(&mut t, n);
        }
    }
    // Tarjan emits components in reverse topological order: dependencies first.
    let mut order = Vec::new();
    let mut cyclic: BTreeSet<String> = BTreeSet::new();
    for comp in &t.sccs {
        if comp.len() > 1 {
            cyclic.extend(comp.iter().cloned());
        } else {
            order.push(comp[0].clone());
        }
    }
    for comp in t.sccs.iter().filter(|c| c.len() > 1) {
        let members: BTreeSet<&String> = comp.iter().collect();
        let mut cycle: Vec<String> = comp.clone();
        cycle.sort();
        let path = format!("{} -> {}", cycle.join(" -> "), cycle[0]);
        for n in comp {
            let m = &modules[n];
            let sm = SourceMap::new(&m.display, &m.source);
            for (target, u) in &edges[n] {
                if members.contains(target) {
                    diags.push(
                        sm.error(
                            "E_IMPORT_CYCLE",
                            u.span,
                            format!("import cycle: {path}"),
                        )
                        .with_fix(format!(
                            "move the declarations `{n}` and `{target}` share into a separate module that both import, and remove one direction of this cycle"
                        )),
                    );
                }
            }
        }
    }
    for n in &cyclic {
        if let Some(m) = modules.get_mut(n) {
            m.errors = true;
        }
    }
    // Modules that failed to parse have no edges but still appear in `edges` only when parsed.
    order.retain(|n| modules.get(n).is_some_and(|m| m.file.is_some()));
    order
}

/// Visible names of a module: its items, the variants of its enums, and imported names (with the
/// variants of imported enums). Returns the scope, whether an imported module has errors, and
/// diagnostics.
fn build_scope(modules: &BTreeMap<String, Module>, name: &str) -> (Scope, bool, Vec<Diagnostic>) {
    let m = &modules[name];
    let file = m.file.as_ref().expect("parsed module");
    let sm = SourceMap::new(&m.display, &m.source);
    let mut scope = Scope::new();
    let mut diags = Vec::new();
    let mut dep_errors = false;

    let add = |scope: &mut Scope, diags: &mut Vec<Diagnostic>, n: &str, sym: Sym, at: Span| {
        if let Some(prev) = scope.get(n) {
            let what = if prev.origin == name {
                format!("line {}", prev.span.line)
            } else {
                format!("module `{}`", prev.origin)
            };
            diags.push(
                sm.error(
                    "E_DUPLICATE_NAME",
                    at,
                    format!(
                        "`{n}` is already declared as a {} ({what})",
                        prev.kind.describe()
                    ),
                )
                .with_found(format!("a second `{n}`"))
                .with_fix(
                    "rename one of them; names visible in a contract (items, enum variants, imports) must be unique",
                ),
            );
            return;
        }
        scope.insert(n.to_string(), sym);
    };

    for u in &file.uses {
        let Some(dep) = modules.get(&u.module.name) else {
            continue;
        };
        if dep.errors {
            dep_errors = true;
            diags.push(
                sm.error(
                    "E_USE",
                    u.module.span,
                    format!("module `{}` has errors", u.module.name),
                )
                .with_fix(format!("fix the errors in `{}` first", dep.rel_path)),
            );
        }
        let Some(df) = &dep.file else { continue };
        for n in &u.names {
            let item = df.items.iter().find(|i| item_name(i) == n.name);
            let Some(item) = item else {
                let reexported = dep.scope.get(&n.name).filter(|s| s.origin != dep.name);
                let mut d = sm
                    .error(
                        "E_USE",
                        n.span,
                        format!("module `{}` declares no `{}`", u.module.name, n.name),
                    )
                    .with_found(format!("`{}`", n.name));
                if let Some(s) = reexported {
                    d = d.with_fix(format!(
                        "`{}` is declared in `{}`; import it with `use {}.{{{}}}`",
                        n.name, s.origin, s.origin, n.name
                    ));
                } else if let Some(s) = dep
                    .scope
                    .get(&n.name)
                    .filter(|s| matches!(s.kind, SymKind::Variant { .. }))
                {
                    if let SymKind::Variant { enum_name } = &s.kind {
                        d = d.with_fix(format!(
                            "variants come with their enum; import `{enum_name}` instead"
                        ));
                    }
                } else if let Some(s) = nearest(&n.name, df.items.iter().map(item_name)) {
                    d = d.with_fix(format!("did you mean `{s}`?"));
                } else {
                    d = d.with_fix(format!("remove `{}` from this `use` line", n.name));
                }
                diags.push(d);
                continue;
            };
            let kind = item_kind(item);
            if matches!(kind, SymKind::Fn | SymKind::Law) {
                diags.push(
                    sm.error(
                        "E_USE",
                        n.span,
                        format!(
                            "`{}` is a {}; only types, enums, ports, and defs can be imported",
                            n.name,
                            kind.describe()
                        ),
                    )
                    .with_fix(format!("remove `{}` from this `use` line", n.name)),
                );
                continue;
            }
            let sym = Sym {
                origin: dep.name.clone(),
                kind,
                span: n.span,
            };
            add(&mut scope, &mut diags, &n.name, sym, n.span);
            if let Item::Enum(e) = item {
                for v in &e.variants {
                    let vs = Sym {
                        origin: dep.name.clone(),
                        kind: SymKind::Variant {
                            enum_name: e.name.name.clone(),
                        },
                        span: n.span,
                    };
                    add(&mut scope, &mut diags, &v.name.name, vs, n.span);
                }
            }
        }
    }
    for item in &file.items {
        let n = item_name(item);
        let sym = Sym {
            origin: name.to_string(),
            kind: item_kind(item),
            span: item_span(item),
        };
        add(&mut scope, &mut diags, n, sym, item_span(item));
        if let Item::Enum(e) = item {
            for v in &e.variants {
                let vs = Sym {
                    origin: name.to_string(),
                    kind: SymKind::Variant {
                        enum_name: e.name.name.clone(),
                    },
                    span: v.name.span,
                };
                add(&mut scope, &mut diags, &v.name.name, vs, v.name.span);
            }
        }
    }
    (scope, dep_errors, diags)
}
