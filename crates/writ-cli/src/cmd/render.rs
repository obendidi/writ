//! `writ render <module>`: a deterministic plain-English reading of a contract, as Markdown.
//! The prose is generated from the syntax tree; expressions are quoted from the source, so the
//! rendering can be diffed and cannot drift from what is sealed.

use std::fmt::Write as _;

use writ_syntax::ast::{
    Bind, BindLang, DefDecl, EnumDecl, Expr, File, FnDecl, Item, LawDecl, Naming, Param, PortDecl,
    Span, StateVar, TypeBody, TypeDecl, TypeExpr,
};
use writ_syntax::diag::{Diagnostic, nearest};

use super::Ctx;
use super::check::print_diagnostics;
use super::project::{load_project, sanitize};

#[derive(clap::Args, Clone, Debug)]
pub struct Args {
    /// Contract module name (the file stem, e.g. `ledger`).
    pub module: String,
}

pub fn run(ctx: &Ctx, args: Args) -> u8 {
    let loaded = match load_project(ctx) {
        Ok(l) => l,
        Err(d) => {
            print_diagnostics(ctx, &[d]);
            return 2;
        }
    };
    let modules = loaded.project.modules();
    if !modules.contains(&args.module) {
        let hint = match nearest(&args.module, modules.iter().map(String::as_str)) {
            Some(s) => format!("did you mean `writ render {s}`?"),
            None => format!("available modules: {}", modules.join(", ")),
        };
        let d = Diagnostic::global(
            "E_USE",
            &loaded.config.contracts_dir.display().to_string(),
            format!("no contract module `{}`", args.module),
        )
        .with_fix(hint);
        print_diagnostics(ctx, &[d]);
        return 2;
    }
    let path = loaded.project.source_path(&args.module).unwrap_or_default();
    let source = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("writ render: cannot read {}: {e}", path.display());
            return 2;
        }
    };
    let (file, diags) = writ_syntax::parse(&source, &path.display().to_string());
    let Some(file) = file else {
        print_diagnostics(ctx, &diags);
        return 1;
    };
    let text = render_markdown(&file, &source);
    if ctx.json {
        let doc = serde_json::json!({"module": args.module, "markdown": text});
        println!("{}", serde_json::to_string_pretty(&doc).unwrap_or_default());
    } else {
        print!("{}", sanitize(&text));
    }
    0
}

/// The Markdown for one parsed contract. Pure and deterministic.
pub fn render_markdown(file: &File, source: &str) -> String {
    let mut out = String::new();
    let r = Renderer { source };
    let _ = writeln!(out, "# {}\n", file.module.name);
    out.push_str(&r.binds(&file.binds));
    if !file.uses.is_empty() {
        let parts: Vec<String> = file
            .uses
            .iter()
            .map(|u| {
                let names: Vec<&str> = u.names.iter().map(|n| n.name.as_str()).collect();
                format!("`{}` ({})", u.module.name, names.join(", "))
            })
            .collect();
        let _ = writeln!(out, "Imports from {}.\n", parts.join(", "));
    }

    let types: Vec<&TypeDecl> = file
        .items
        .iter()
        .filter_map(|i| if let Item::Type(t) = i { Some(t) } else { None })
        .collect();
    let enums: Vec<&EnumDecl> = file
        .items
        .iter()
        .filter_map(|i| if let Item::Enum(t) = i { Some(t) } else { None })
        .collect();
    let ports: Vec<&PortDecl> = file
        .items
        .iter()
        .filter_map(|i| if let Item::Port(t) = i { Some(t) } else { None })
        .collect();
    let defs: Vec<&DefDecl> = file
        .items
        .iter()
        .filter_map(|i| if let Item::Def(t) = i { Some(t) } else { None })
        .collect();
    let fns: Vec<&FnDecl> = file
        .items
        .iter()
        .filter_map(|i| if let Item::Fn(t) = i { Some(t) } else { None })
        .collect();
    let laws: Vec<&LawDecl> = file
        .items
        .iter()
        .filter_map(|i| if let Item::Law(t) = i { Some(t) } else { None })
        .collect();

    if !types.is_empty() {
        out.push_str("## Types\n\n");
        for t in types {
            out.push_str(&r.type_decl(t));
        }
        out.push('\n');
    }
    if !enums.is_empty() {
        out.push_str("## Enums\n\n");
        for e in enums {
            out.push_str(&r.enum_decl(e));
        }
        out.push('\n');
    }
    if !ports.is_empty() {
        out.push_str("## Ports (the only effects)\n\n");
        for p in ports {
            out.push_str(&r.port_decl(p));
        }
    }
    if !defs.is_empty() {
        out.push_str("## Helpers\n\n");
        for d in defs {
            out.push_str(&r.def_decl(d));
        }
        out.push('\n');
    }
    if !fns.is_empty() {
        out.push_str("## Functions\n\n");
        for f in fns {
            out.push_str(&r.fn_decl(f));
        }
    }
    if !laws.is_empty() {
        out.push_str("## Laws\n\n");
        for l in laws {
            out.push_str(&r.law_decl(l));
        }
    }
    while out.ends_with("\n\n") {
        out.pop();
    }
    out
}

struct Renderer<'a> {
    source: &'a str,
}

impl Renderer<'_> {
    fn slice(&self, span: Span) -> String {
        self.source
            .get(span.start as usize..span.end as usize)
            .unwrap_or("")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn expr(&self, e: &Expr) -> String {
        format!("`{}`", self.slice(e.span))
    }

    fn exprs(&self, es: &[Expr]) -> String {
        es.iter()
            .map(|e| self.expr(e))
            .collect::<Vec<_>>()
            .join("; ")
    }

    fn type_span(t: &TypeExpr) -> Span {
        match t {
            TypeExpr::Named { span, .. }
            | TypeExpr::Tuple { span, .. }
            | TypeExpr::Optional { span, .. }
            | TypeExpr::Refined { span, .. } => *span,
        }
    }

    fn english(&self, t: &TypeExpr) -> String {
        match t {
            TypeExpr::Named { name, args, .. } => match (name.name.as_str(), args.as_slice()) {
                ("int", []) => "a whole number".into(),
                ("float", []) => "a decimal number".into(),
                ("str", []) => "text".into(),
                ("bool", []) => "true or false".into(),
                ("none", []) => "nothing (`none`)".into(),
                ("list", [a]) => format!("a list of {}", self.plural(a)),
                ("set", [a]) => format!("a set of {}", self.plural(a)),
                ("map", [k, v]) => format!("a map from {} to {}", self.plural(k), self.plural(v)),
                (other, []) => format!("`{other}`"),
                (other, many) => format!(
                    "`{other}` of {}",
                    many.iter()
                        .map(|a| self.english(a))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            },
            TypeExpr::Tuple { items, .. } => format!(
                "a pair or tuple of ({})",
                items
                    .iter()
                    .map(|a| self.english(a))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            TypeExpr::Optional { inner, .. } => format!("{}, or `none`", self.english(inner)),
            TypeExpr::Refined { base, pred, .. } => {
                format!("{} where {}", self.english(base), self.expr(pred))
            }
        }
    }

    /// The type as it reads inside a longer phrase ("list of cents").
    fn plural(&self, t: &TypeExpr) -> String {
        let text = self.english(t);
        text.strip_prefix("a ")
            .or_else(|| text.strip_prefix("an "))
            .map_or(text.clone(), str::to_string)
    }

    fn binds(&self, binds: &[Bind]) -> String {
        if binds.is_empty() {
            return "No implementation is bound yet.\n\n".to_string();
        }
        let parts: Vec<String> = binds
            .iter()
            .map(|b| {
                let lang = match b.lang {
                    BindLang::Python => "Python",
                    BindLang::Typescript => "TypeScript",
                    BindLang::Writ => "Writ",
                };
                let naming = if b.naming == Naming::Camel {
                    ", names in camelCase"
                } else {
                    ""
                };
                format!("{lang} in `{}`{naming}", b.path)
            })
            .collect();
        format!("Implemented in {}.\n\n", parts.join(" and "))
    }

    fn type_decl(&self, t: &TypeDecl) -> String {
        match &t.body {
            TypeBody::Alias { ty } => {
                format!("- **{}**: {}.\n", t.name.name, self.english(ty))
            }
            TypeBody::Record { fields, invariant } => {
                let mut out = format!("- **{}**: a record with\n", t.name.name);
                for f in fields {
                    let _ = writeln!(out, "  - `{}`: {}", f.name.name, self.english(&f.ty));
                }
                if let Some(inv) = invariant {
                    let _ = writeln!(out, "  - always: {} (`it` is the record)", self.expr(inv));
                }
                out
            }
        }
    }

    fn enum_decl(&self, e: &EnumDecl) -> String {
        let mut out = format!("- **{}**: one of\n", e.name.name);
        for v in &e.variants {
            if v.fields.is_empty() {
                let _ = writeln!(out, "  - `{}`", v.name.name);
            } else {
                let fields: Vec<String> = v
                    .fields
                    .iter()
                    .map(|f| format!("`{}`: {}", f.name.name, self.english(&f.ty)))
                    .collect();
                let _ = writeln!(out, "  - `{}` carrying {}", v.name.name, fields.join(", "));
            }
        }
        out
    }

    fn port_decl(&self, p: &PortDecl) -> String {
        let audit = if p.audit {
            " (audit: its calls are kept even when a function raises)"
        } else {
            ""
        };
        let mut out = format!("### {}{audit}\n\n", p.name.name);
        for s in &p.state {
            let _ = writeln!(out, "- state {}", self.state(s));
        }
        for m in &p.methods {
            let sig = self.params(&m.params);
            let what = match (&m.ret, &m.body) {
                (None, None) => "records every call and returns nothing".to_string(),
                (Some(r), None) => format!("returns a generated value, {}", self.english(r)),
                (ret, Some(_)) => format!(
                    "is modeled: the referee runs the contract's own body over the port's state{}",
                    ret.as_ref()
                        .map(|r| format!(", returning {}", self.english(r)))
                        .unwrap_or_default()
                ),
            };
            let _ = writeln!(out, "- `{}({sig})`: {what}", m.name.name);
        }
        out.push('\n');
        out
    }

    fn state(&self, s: &StateVar) -> String {
        let init = match &s.init {
            Some(e) => format!(", starting as {}", self.expr(e)),
            None => ", starting from a generated value".to_string(),
        };
        format!("`{}`: {}{init}", s.name.name, self.english(&s.ty))
    }

    fn params(&self, params: &[Param]) -> String {
        params
            .iter()
            .map(|p| {
                format!(
                    "{}{}: {}",
                    if p.mutable { "mut " } else { "" },
                    p.name.name,
                    self.slice(Self::type_span(&p.ty))
                )
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn def_decl(&self, d: &DefDecl) -> String {
        let mut steps: Vec<String> = Vec::new();
        let mut returned = String::new();
        for s in &d.body.stmts {
            match s {
                writ_syntax::ast::Stmt::Assign { target, value, .. } => {
                    steps.push(format!("`{} = {}`", target.name, self.slice(value.span)));
                }
                writ_syntax::ast::Stmt::Return { value, .. } => returned = self.expr(value),
            }
        }
        let with = if steps.is_empty() {
            String::new()
        } else {
            format!(" (with {})", steps.join(", "))
        };
        format!(
            "- `{}({})` is {}{with}, giving {}.\n",
            d.name.name,
            self.params(&d.params),
            returned,
            self.english(&d.ret)
        )
    }

    fn fn_decl(&self, f: &FnDecl) -> String {
        let ret = f
            .ret
            .as_ref()
            .map(|r| format!(" -> {}", self.slice(Self::type_span(r))))
            .unwrap_or_default();
        let mut out = format!(
            "### {}\n\n`{}({}){ret}`\n\n",
            f.name.name,
            f.name.name,
            self.params(&f.params)
        );
        match &f.ret {
            Some(r) => {
                let _ = writeln!(out, "Returns {}.", self.english(r));
            }
            None => out.push_str("Returns nothing.\n"),
        }
        if f.effects.is_empty() {
            out.push_str("Pure: it may not call any port.\n");
        } else {
            let names: Vec<&str> = f.effects.iter().map(|e| e.name.as_str()).collect();
            let _ = writeln!(
                out,
                "May call these ports and no others: {}.",
                names.join(", ")
            );
        }
        let mutated: Vec<&str> = f
            .params
            .iter()
            .filter(|p| p.mutable)
            .map(|p| p.name.name.as_str())
            .collect();
        if mutated.is_empty() {
            out.push_str("Does not modify its arguments.\n");
        } else {
            let _ = writeln!(
                out,
                "May modify in place: {}. Everything else is left unchanged.",
                mutated.join(", ")
            );
        }
        out.push('\n');
        if !f.requires.is_empty() {
            out.push_str("Callers must ensure:\n");
            for e in &f.requires {
                let _ = writeln!(out, "- {}", self.expr(e));
            }
            out.push('\n');
        }
        if !f.raises.is_empty() {
            out.push_str("Errors it may raise:\n");
            for r in &f.raises {
                match &r.when {
                    Some(w) => {
                        let _ = writeln!(
                            out,
                            "- `{}`: must be raised when {}",
                            r.variant.name,
                            self.expr(w)
                        );
                    }
                    None => {
                        let _ = writeln!(
                            out,
                            "- `{}`: may be raised; the contract does not say when",
                            r.variant.name
                        );
                    }
                }
            }
            out.push('\n');
        }
        if !f.ensures.is_empty() {
            out.push_str("After a successful call:\n");
            for e in &f.ensures {
                let _ = writeln!(out, "- {}", self.expr(e));
            }
            out.push('\n');
        }
        if !f.on_raise.is_empty() {
            out.push_str("When it raises:\n");
            for e in &f.on_raise {
                let _ = writeln!(out, "- {}", self.expr(e));
            }
            out.push('\n');
        }
        out.push_str("Whatever else it does, it must not crash, must return a value of the declared type, must give the same answer for the same inputs, and must not touch files, the network, clocks, or randomness. When it raises, it must not have called a recording port or changed a modeled port's state unless the port is an audit port.\n\n");
        if !f.examples.is_empty() {
            out.push_str("Examples:\n");
            for e in &f.examples {
                let _ = writeln!(out, "- `{}`", self.slice(e.span));
            }
            out.push('\n');
        }
        out
    }

    fn law_decl(&self, l: &LawDecl) -> String {
        let binders = self.params(&l.binders);
        let mut out = format!("### {}\n\nFor all {binders}", l.name.name);
        if !l.requires.is_empty() {
            let _ = write!(out, ", provided {}", self.exprs(&l.requires));
        }
        let _ = writeln!(out, ": {}.\n", self.expr(&l.body));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: &str = "writ demo\nbind python \"src/demo.py\"\n\ntype Cents = int where it >= 0\n\nenum E:\n    Bad\n    Worse(n: int)\n\nport Events:\n    fn emit(line: str)\n\nfn pay(amount: Cents, events: Events) -> Cents:\n    effects: events\n    requires:\n        amount > 0\n    raises:\n        Bad when amount > 100\n    ensures:\n        result == amount\n    examples:\n        pay(1) == 1\n\nlaw ok:\n    forall a: Cents\n    a >= 0\n";

    #[test]
    fn renders_every_section_deterministically() {
        let (file, diags) = writ_syntax::parse(SRC, "demo.writ");
        assert!(diags.is_empty(), "{diags:?}");
        let md = render_markdown(&file.unwrap(), SRC);
        assert_eq!(
            md,
            "# demo\n\nImplemented in Python in `src/demo.py`.\n\n## Types\n\n- **Cents**: a whole number where `it >= 0`.\n\n## Enums\n\n- **E**: one of\n  - `Bad`\n  - `Worse` carrying `n`: a whole number\n\n## Ports (the only effects)\n\n### Events\n\n- `emit(line: str)`: records every call and returns nothing\n\n## Functions\n\n### pay\n\n`pay(amount: Cents, events: Events) -> Cents`\n\nReturns `Cents`.\nMay call these ports and no others: events.\nDoes not modify its arguments.\n\nCallers must ensure:\n- `amount > 0`\n\nErrors it may raise:\n- `Bad`: must be raised when `amount > 100`\n\nAfter a successful call:\n- `result == amount`\n\nWhatever else it does, it must not crash, must return a value of the declared type, must give the same answer for the same inputs, and must not touch files, the network, clocks, or randomness. When it raises, it must not have called a recording port or changed a modeled port's state unless the port is an audit port.\n\nExamples:\n- `pay(1) == 1`\n\n## Laws\n\n### ok\n\nFor all a: Cents: `a >= 0`.\n"
        );
    }
}
