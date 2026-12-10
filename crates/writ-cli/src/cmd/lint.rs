//! `writ lint`: ask the Python runtime whether trivial implementations satisfy a contract and
//! whether a precondition rejects almost every generated input. Works on contracts that have no
//! bind, because nothing is verified against an implementation.

use serde_json::{Value, json};

use super::Ctx;
use super::project::{
    Lang, Launcher, Loaded, RunFailure, RunFlags, RuntimeArgs, WRIT_VERSION, load_project,
    rel_to_root, sanitize, select,
};
use super::verify::{Outcome, display_doc};

#[derive(clap::Args, Clone, Debug, Default)]
pub struct Args {
    /// Contract modules to lint (default: every contract).
    pub names: Vec<String>,
    #[command(flatten)]
    pub runtime: RuntimeArgs,
}

/// What linting one contract produced.
pub struct ModuleLint {
    pub module: String,
    pub file: String,
    /// The runtime's `lint` object, when it ran.
    pub lint: Option<Value>,
    pub failure: Option<RunFailure>,
    /// Runtime-reported problems (for example `E_EVAL`).
    pub errors: Vec<Value>,
}

impl ModuleLint {
    /// `(function, message)` for every trivial implementation that satisfies the contract.
    pub fn weak(&self) -> Vec<(String, String)> {
        self.lint
            .as_ref()
            .and_then(|l| l.get("weak"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|w| {
                (
                    w["fn"].as_str().unwrap_or("?").to_string(),
                    w["message"].as_str().unwrap_or("").to_string(),
                )
            })
            .collect()
    }

    pub fn to_json(&self) -> Value {
        json!({
            "module": self.module,
            "file": self.file,
            "lint": self.lint,
            "errors": self.errors,
            "failure": self.failure.as_ref().map(|f| json!({"code": f.code, "message": f.message, "fix": f.fix})),
        })
    }
}

/// Lint the given modules with the Python runtime.
pub fn lint_modules(
    launcher: &mut Launcher,
    loaded: &Loaded,
    modules: &[String],
) -> Vec<ModuleLint> {
    modules
        .iter()
        .map(|module| {
            let file = loaded
                .project
                .source_path(module)
                .map(|p| rel_to_root(&loaded.config.root, &p))
                .unwrap_or_default();
            let ir = writ_check::emit_ir(&loaded.project, module);
            let flags = RunFlags {
                seed: 0,
                cases: loaded.config.cases,
                timeout_ms: loaded.config.timeout_ms,
                ..RunFlags::default()
            };
            match launcher.run(Lang::Python, "lint", &ir, &flags) {
                Ok(report) => ModuleLint {
                    module: module.clone(),
                    file,
                    lint: report.get("lint").filter(|l| !l.is_null()).cloned(),
                    errors: report
                        .get("errors")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default(),
                    failure: None,
                },
                Err(failure) => ModuleLint {
                    module: module.clone(),
                    file,
                    lint: None,
                    errors: Vec::new(),
                    failure: Some(failure),
                },
            }
        })
        .collect()
}

pub fn run(ctx: &Ctx, args: Args) -> u8 {
    let outcome = execute(ctx, &args);
    if ctx.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&outcome.json).unwrap_or_default()
        );
    } else {
        print!("{}", sanitize(&outcome.text));
    }
    outcome.exit
}

pub fn execute(ctx: &Ctx, args: &Args) -> Outcome {
    let fail = |diags: Vec<writ_syntax::diag::Diagnostic>, exit: u8| {
        let json = json!({
            "writ": WRIT_VERSION, "command": "lint", "ok": false, "exit_code": exit,
            "contracts": [], "diagnostics": diags,
        });
        let text: String = diags
            .iter()
            .map(|d| {
                format!(
                    "{}: {}{}\n",
                    d.code,
                    d.message,
                    d.fix
                        .as_ref()
                        .map(|f| format!("\n  fix: {f}"))
                        .unwrap_or_default()
                )
            })
            .collect();
        Outcome { json, exit, text }
    };
    let loaded = match load_project(ctx) {
        Ok(l) => l,
        Err(d) => return fail(vec![d], 2),
    };
    let cfile = loaded.config.root.join("writ.toml").display().to_string();
    let selection = match select(&loaded.project, &args.names, &cfile) {
        Ok(s) => s,
        Err(d) => return fail(vec![d], 2),
    };
    if loaded.blocked(&selection.modules) {
        return fail(loaded.diagnostics.clone(), 1);
    }
    let mut launcher = match Launcher::new(&args.runtime, &loaded.config, false) {
        Ok(l) => l,
        Err(f) => return fail(vec![f.to_diagnostic(&cfile)], 2),
    };
    let results = lint_modules(&mut launcher, &loaded, &selection.modules);
    let weak: usize = results.iter().map(|r| r.weak().len()).sum();
    let env_failure = results.iter().any(|r| r.failure.is_some());
    let run_errors = results.iter().any(|r| !r.errors.is_empty());
    let ok = weak == 0 && !env_failure && !run_errors;
    let exit = if env_failure {
        2
    } else if ok {
        0
    } else {
        1
    };

    let mut text = String::new();
    for r in &results {
        text.push_str(&render_module(r));
    }
    for n in &launcher.notes {
        text.push_str(&format!("note: {n}\n"));
    }
    text.push_str(&if env_failure {
        "writ lint: could not run the linter.\n".to_string()
    } else if weak == 0 {
        format!("writ lint: ok. {} contract(s); no trivial implementation satisfies them.\n", results.len())
    } else {
        format!("writ lint: {weak} contract function(s) are satisfied by a trivial implementation; strengthen `ensures` or add examples.\n")
    });
    let json = json!({
        "writ": WRIT_VERSION,
        "command": "lint",
        "ok": ok,
        "exit_code": exit,
        "weak": weak,
        "contracts": results.iter().map(ModuleLint::to_json).collect::<Vec<_>>(),
        "diagnostics": loaded.diagnostics,
        "notes": launcher.notes,
    });
    Outcome { json, exit, text }
}

fn render_module(r: &ModuleLint) -> String {
    let r = &ModuleLint {
        module: r.module.clone(),
        file: r.file.clone(),
        lint: r.lint.as_ref().map(display_doc),
        errors: r.errors.iter().map(display_doc).collect(),
        failure: r.failure.clone(),
    };
    let mut out = String::new();
    if let Some(f) = &r.failure {
        out.push_str(&format!(
            "ERROR {}  {}\n  {}\n",
            r.module, f.code, f.message
        ));
        if let Some(fix) = &f.fix {
            out.push_str(&format!("  fix: {fix}\n"));
        }
        return out;
    }
    for e in &r.errors {
        out.push_str(&format!(
            "ERROR {}  {}  {}\n",
            r.module,
            e["code"].as_str().unwrap_or("E_RUNTIME"),
            e["message"].as_str().unwrap_or("")
        ));
    }
    let Some(lint) = &r.lint else {
        return out;
    };
    for w in lint["weak"].as_array().into_iter().flatten() {
        out.push_str(&format!(
            "WEAK {}.{}  {}\n  trivial implementation: {}\n",
            r.module,
            w["fn"].as_str().unwrap_or("?"),
            w["message"].as_str().unwrap_or(""),
            w["impl"].as_str().unwrap_or("?")
        ));
    }
    for w in lint["warnings"].as_array().into_iter().flatten() {
        out.push_str(&format!(
            "warning {}.{}  {}  {}\n",
            r.module,
            w["fn"].as_str().unwrap_or("?"),
            w["code"].as_str().unwrap_or("W"),
            w["message"].as_str().unwrap_or("")
        ));
    }
    if let Some(acc) = lint["requires_acceptance"]
        .as_object()
        .filter(|a| !a.is_empty())
    {
        let parts: Vec<String> = acc
            .iter()
            .map(|(k, v)| format!("{k} {:.0}%", v.as_f64().unwrap_or(0.0) * 100.0))
            .collect();
        out.push_str(&format!(
            "{}: generated inputs satisfying `requires`: {}\n",
            r.module,
            parts.join(", ")
        ));
    }
    out
}
