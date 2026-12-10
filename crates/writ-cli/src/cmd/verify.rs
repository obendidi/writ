//! `writ verify`: check the contracts, run every bound runtime in the sandbox, merge the reports,
//! and print what an agent needs to fix the implementation. `--ci` adds the seal checks and the
//! refusals that make a green run mean something. The JSON shape is documented in `docs/cli.md`.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Instant;

use serde_json::{Value, json};
use writ_check::Project;
use writ_seal::{ContractFile, SealReport, SignatureState};
use writ_syntax::diag::{Diagnostic, Severity};

use super::Ctx;
use super::project::{
    Lang, Launcher, Loaded, RunFailure, RunFlags, RuntimeArgs, WRIT_VERSION, fresh_seed,
    load_project, one_line, rel_to_root, sanitize, select,
};

/// `--ci` refuses fewer generated cases than this per function and law.
pub const CI_MIN_CASES: u32 = 100;

#[derive(clap::Args, Clone, Debug, Default)]
pub struct Args {
    /// Contract modules, functions, or laws to verify (default: every contract).
    pub names: Vec<String>,
    /// Generation seed. Default 0, or a fresh random one with `--ci`.
    #[arg(long)]
    pub seed: Option<u64>,
    /// Generated cases per function and law (default: `[verify] cases` in writ.toml).
    #[arg(long)]
    pub cases: Option<u32>,
    /// Per-call time budget in milliseconds (default: `[verify] timeout_ms`).
    #[arg(long, value_name = "MS")]
    pub timeout_ms: Option<u32>,
    /// Verify this file instead of the contract's bind (one module; for seeded bugs and
    /// candidates). A relative path is taken from `--root` when given, else from the current
    /// directory. Refused with `--ci`.
    #[arg(long = "impl", value_name = "FILE")]
    pub impl_file: Option<PathBuf>,
    /// Language of `--impl`: python or typescript (default: from the file extension).
    #[arg(long)]
    pub lang: Option<String>,
    /// CI mode: fresh seed, sandbox required, at least 100 cases, and a clean seal (valid
    /// signature, nothing changed, missing, or unsealed).
    #[arg(long)]
    pub ci: bool,
    #[command(flatten)]
    pub runtime: RuntimeArgs,
}

/// Result of a verify run: the JSON document, the exit code, and the text for humans.
pub struct Outcome {
    pub json: Value,
    pub exit: u8,
    pub text: String,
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

/// Exit codes: 0 verified, 1 contract errors or verification failures, 2 usage, environment, or
/// runtime errors.
pub fn execute(ctx: &Ctx, args: &Args) -> Outcome {
    let started = Instant::now();
    let loaded = match load_project(ctx) {
        Ok(l) => l,
        Err(d) => return early(args, vec![d], 2, started, None),
    };
    let Loaded {
        config,
        project,
        diagnostics,
    } = loaded;
    let cfile = config.root.join("writ.toml").display().to_string();

    // Check errors stop the run, but only those in modules we were asked to verify.
    let selection = match select(&project, &args.names, &cfile) {
        Ok(s) => s,
        Err(d) => return early(args, vec![d], 2, started, None),
    };
    let loaded_for_check = Loaded {
        config,
        project,
        diagnostics,
    };
    if loaded_for_check.blocked(&selection.modules) {
        let root = loaded_for_check.config.root.clone();
        return early(args, loaded_for_check.diagnostics, 1, started, Some(&root));
    }
    let Loaded {
        config,
        project,
        diagnostics,
    } = loaded_for_check;

    let cases = args.cases.unwrap_or(config.cases);
    let timeout_ms = args.timeout_ms.unwrap_or(config.timeout_ms);
    let seed = args
        .seed
        .unwrap_or_else(|| if args.ci { fresh_seed() } else { 0 });

    // Refusals that make a CI verdict meaningless.
    let mut refusals: Vec<Diagnostic> = Vec::new();
    if args.ci {
        if project.modules().is_empty() {
            refusals.push(
                Diagnostic::global("E_NO_CONTRACTS", &cfile, "the project has no contracts, so there is nothing to verify")
                    .with_fix("a project that gates on writ needs at least one sealed contract; check that deleting them was approved"),
            );
        }
        if cases < CI_MIN_CASES {
            refusals.push(
                Diagnostic::global(
                    "E_CI_CASES",
                    &cfile,
                    format!("--ci needs at least {CI_MIN_CASES} generated cases per function, got {cases}"),
                )
                .with_fix(format!("raise `[verify] cases` in writ.toml or pass --cases {CI_MIN_CASES}")),
            );
        }
        if args.impl_file.is_some() {
            refusals.push(
                Diagnostic::global("E_CI_IMPL", &cfile, "--impl is not allowed with --ci: the override file is not part of the sealed project")
                    .with_fix("verify the implementation the contract binds"),
            );
        }
    }
    if !refusals.is_empty() {
        return early(args, refusals, 2, started, Some(&config.root));
    }

    // The override: one module, one language.
    let override_impl = match resolve_override(ctx, args, &project, &selection.modules, &cfile) {
        Ok(o) => o,
        Err(d) => return early(args, vec![d], 2, started, None),
    };

    let mut launcher = match Launcher::new(&args.runtime, &config, args.ci) {
        Ok(l) => l,
        Err(f) => {
            return early(
                args,
                vec![f.to_diagnostic(&cfile)],
                2,
                started,
                Some(&config.root),
            );
        }
    };

    // Seal state of every contract in the project, not just the selected ones.
    let seal = seal_report(&config.root, &config.allowed_signers, &project);

    let mut contracts_json: Vec<Value> = Vec::new();
    let mut diags: Vec<Diagnostic> = diagnostics;
    let mut totals = Totals::default();
    for module in &selection.modules {
        let file = project
            .source_path(module)
            .map(|p| rel_to_root(&config.root, &p))
            .unwrap_or_default();
        let ir = writ_check::emit_ir(&project, module);
        let only = selection.only.get(module).cloned().unwrap_or_default();

        let jobs: Vec<(Lang, Option<PathBuf>, String)> = match &override_impl {
            Some((lang, path)) => {
                vec![(*lang, Some(path.clone()), rel_to_root(&config.root, path))]
            }
            None => project
                .binds(module)
                .iter()
                .filter_map(|b| Lang::from_bind(b.lang).map(|l| (l, None, b.path.clone())))
                .fold(Vec::new(), |mut acc, job| {
                    if !acc
                        .iter()
                        .any(|(l, _, _): &(Lang, Option<PathBuf>, String)| *l == job.0)
                    {
                        acc.push(job);
                    }
                    acc
                }),
        };
        if jobs.is_empty() {
            let d = Diagnostic::global(
                "E_NO_BIND",
                &config.root.join(&file).display().to_string(),
                format!("contract `{module}` has no `bind python` or `bind typescript` line, so no implementation was verified"),
            )
            .with_fix("add `bind python \"src/<file>.py\"` to the contract (the human must seal the change)");
            if args.ci {
                diags.push(d);
            } else {
                diags.push(Diagnostic {
                    severity: Severity::Warning,
                    code: "W_NO_BIND".into(),
                    ..d
                });
            }
            contracts_json.push(json!({"module": module, "file": file, "runs": []}));
            continue;
        }

        let mut runs: Vec<Value> = Vec::new();
        for (lang, impl_path, impl_display) in jobs {
            let flags = RunFlags {
                impl_path: impl_path.clone(),
                seed,
                cases,
                timeout_ms,
                only: only.clone(),
                max_per_fn: None,
            };
            let expect = Expect {
                module,
                lang,
                seed,
                cases,
                ci: args.ci,
                fns: wanted(&project.functions(module), &only),
                laws: wanted(&project.laws(module), &only),
                ir: &ir,
            };
            let run = match launcher.run(lang, "verify", &ir, &flags) {
                Ok(report) => {
                    finish_run(report, &expect, &file, &impl_display, impl_path.is_some())
                }
                Err(failure) => failed_run(failure, lang, &impl_display),
            };
            totals.add_run(&run);
            runs.push(run);
        }
        contracts_json.push(json!({"module": module, "file": file, "runs": runs}));
    }

    let seal_ok = seal.is_clean();
    let mut ok = totals.failed == 0
        && totals.errors == 0
        && totals.run_failures == 0
        && !diags.iter().any(|d| d.is_error());
    if args.ci && !seal_ok {
        ok = false;
    }
    if override_impl.is_none() && args.ci && totals.runs == 0 {
        ok = false;
    }
    let env_failure = totals.env_failures > 0;
    let exit = if ok {
        0
    } else if env_failure {
        2
    } else {
        1
    };

    let diags = relativize(diags, Some(&config.root));
    let json = json!({
        "writ": WRIT_VERSION,
        "command": "verify",
        "ci": args.ci,
        "ok": ok,
        "exit_code": exit,
        "seed": seed,
        "cases": cases,
        "summary": totals.to_json(selection.modules.len(), started.elapsed().as_millis() as u64),
        "contracts": contracts_json,
        "seal": seal_json(&seal, args.ci),
        "diagnostics": diags,
        "notes": launcher.notes,
    });
    let text = render_text(&display_doc(&json));
    Outcome { json, exit, text }
}

/// An outcome for runs that never reached the runtimes.
fn early(
    args: &Args,
    diagnostics: Vec<Diagnostic>,
    exit: u8,
    started: Instant,
    root: Option<&std::path::Path>,
) -> Outcome {
    let diagnostics = relativize(diagnostics, root);
    let json = json!({
        "writ": WRIT_VERSION,
        "command": "verify",
        "ci": args.ci,
        "ok": false,
        "exit_code": exit,
        "seed": args.seed.unwrap_or(0),
        "cases": args.cases,
        "summary": Totals::default().to_json(0, started.elapsed().as_millis() as u64),
        "contracts": [],
        "seal": Value::Null,
        "diagnostics": diagnostics,
        "notes": [],
    });
    let text = render_text(&display_doc(&json));
    Outcome { json, exit, text }
}

/// Diagnostic file paths relative to the project root, so reports read the same from any
/// directory.
fn relativize(diags: Vec<Diagnostic>, root: Option<&std::path::Path>) -> Vec<Diagnostic> {
    let Some(root) = root else {
        return diags;
    };
    diags
        .into_iter()
        .map(|d| Diagnostic {
            file: if std::path::Path::new(&d.file).is_absolute() {
                rel_to_root(root, std::path::Path::new(&d.file))
            } else {
                d.file
            },
            ..d
        })
        .collect()
}

type Override = Option<(Lang, PathBuf)>;

#[allow(clippy::result_large_err)]
fn resolve_override(
    ctx: &Ctx,
    args: &Args,
    project: &Project,
    modules: &[String],
    file: &str,
) -> Result<Override, Diagnostic> {
    let Some(path) = &args.impl_file else {
        if args.lang.is_some() {
            return Err(Diagnostic::global(
                "E_USE",
                file,
                "--lang only applies together with --impl",
            ));
        }
        return Ok(None);
    };
    if modules.len() != 1 {
        let all = project.modules().join(", ");
        return Err(Diagnostic::global(
            "E_USE",
            file,
            "--impl verifies one contract: name the module",
        )
        .with_fix(format!(
            "writ verify <module> --impl {} (modules: {all})",
            path.display()
        )));
    }
    let lang = match &args.lang {
        Some(l) => Lang::parse(l).ok_or_else(|| {
            Diagnostic::global("E_USE", file, format!("unknown --lang `{l}`"))
                .with_fix("use python or typescript")
        })?,
        None => Lang::from_extension(path).ok_or_else(|| {
            Diagnostic::global(
                "E_USE",
                file,
                format!("cannot tell the language of {}", path.display()),
            )
            .with_fix("pass --lang python or --lang typescript")
        })?,
    };
    // A relative path belongs to the project named by `--root`; without `--root` it is relative to
    // the directory the command runs in.
    let absolute = match &ctx.root {
        Some(root) if path.is_relative() => super::check::absolute(root).join(path),
        _ => super::check::absolute(path),
    };
    if !absolute.is_file() {
        return Err(Diagnostic::global(
            "E_USE",
            file,
            format!("--impl {} is not a file", path.display()),
        ));
    }
    Ok(Some((lang, absolute)))
}

fn seal_report(root: &std::path::Path, signers: &std::path::Path, project: &Project) -> SealReport {
    let files: Vec<ContractFile> = project
        .modules()
        .iter()
        .filter_map(|m| {
            let p = project.source_path(m)?;
            ContractFile::from_absolute(root, m, &p).ok()
        })
        .collect();
    writ_seal::verify_seal(root, &files, signers)
}

fn seal_json(report: &SealReport, enforced: bool) -> Value {
    json!({
        "enforced": enforced,
        "clean": report.is_clean(),
        "signature": match report.signature {
            SignatureState::Valid => "valid",
            SignatureState::Invalid => "invalid",
            SignatureState::NoLock => "no_lock",
        },
        "signer": report.lock.as_ref().map(|l| l.signer.clone()),
        "timestamp": report.lock.as_ref().map(|l| l.timestamp.clone()),
        "project": report.lock.as_ref().map(|l| l.project.clone()),
        "config": report.config,
        "contracts": report.contracts,
        "diagnostics": report.diagnostics,
    })
}

// ---------------------------------------------------------------------------------------------
// Building the per-run JSON

/// The names the report must list: every function or law of the module, or just the ones asked
/// for.
fn wanted(all: &[String], only: &[String]) -> Vec<String> {
    all.iter()
        .filter(|n| only.is_empty() || only.contains(n))
        .cloned()
        .collect()
}

/// What the CLI knows about a run, to hold the runtime's report against.
struct Expect<'a> {
    module: &'a str,
    lang: Lang,
    seed: u64,
    cases: u32,
    ci: bool,
    fns: Vec<String>,
    laws: Vec<String>,
    ir: &'a Value,
}

/// Add contract context to a runtime report (file, line, language, kind on every violation),
/// and hold it against the contract: a report is only as good as what it covers.
fn finish_run(
    mut report: Value,
    expect: &Expect,
    file: &str,
    impl_display: &str,
    overridden: bool,
) -> Value {
    let problems = validate_report(&report, expect);
    let (module, lang) = (expect.module, expect.lang);
    for (key, kind) in [("functions", "function"), ("laws", "law")] {
        let Some(entries) = report.get_mut(key).and_then(Value::as_array_mut) else {
            continue;
        };
        for entry in entries {
            let name = entry
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if let Some(vs) = entry.get_mut("violations").and_then(Value::as_array_mut) {
                for v in vs {
                    if let Some(obj) = v.as_object_mut() {
                        obj.insert("contract".into(), json!(module));
                        obj.insert("file".into(), json!(file));
                        let line = obj
                            .get("clause")
                            .and_then(|c| c.get("line"))
                            .cloned()
                            .unwrap_or(Value::Null);
                        obj.insert("line".into(), line);
                        obj.insert("lang".into(), json!(lang.as_str()));
                        obj.insert("kind".into(), json!(kind));
                        obj.insert("name".into(), json!(name));
                    }
                }
            }
        }
    }
    let mut errors = report
        .get("errors")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    errors.extend(problems);
    json!({
        "lang": lang.as_str(),
        "impl": impl_display,
        "overridden": overridden,
        "runtime": report.get("runtime").cloned().unwrap_or(Value::Null),
        "seed": report.get("seed").cloned().unwrap_or(Value::Null),
        "functions": report.get("functions").cloned().unwrap_or(json!([])),
        "laws": report.get("laws").cloned().unwrap_or(json!([])),
        "errors": errors,
        "failure": Value::Null,
    })
}

fn problem(code: &str, message: String) -> Value {
    json!({"code": code, "message": message})
}

/// `E_REPORT_*` problems with a runtime's report. A report that does not cover the contract, did
/// not run the requested number of cases, or never evaluated a postcondition is an error, never
/// a pass.
fn validate_report(report: &Value, e: &Expect) -> Vec<Value> {
    let mut out = Vec::new();
    let as_str = |v: &Value| v.as_str().map(str::to_string);
    if as_str(&report["contract"]).as_deref() != Some(e.module) {
        out.push(problem(
            "E_REPORT_MISMATCH",
            format!(
                "the report is for contract {:?}, not `{}`",
                report["contract"], e.module
            ),
        ));
    }
    if as_str(&report["command"]).as_deref() != Some("verify") {
        out.push(problem(
            "E_REPORT_MISMATCH",
            format!(
                "the report is for command {:?}, not `verify`",
                report["command"]
            ),
        ));
    }
    if report["seed"].as_u64() != Some(e.seed) {
        out.push(problem(
            "E_REPORT_MISMATCH",
            format!(
                "the report says seed {}, the run used {}",
                report["seed"], e.seed
            ),
        ));
    }
    if let Some(lang) = report["runtime"]["lang"].as_str()
        && lang != e.lang.as_str()
    {
        out.push(problem(
            "E_REPORT_MISMATCH",
            format!("the {} runtime reports itself as {lang}", e.lang.as_str()),
        ));
    }
    for (key, kind, expected) in [("functions", "function", &e.fns), ("laws", "law", &e.laws)] {
        let entries: Vec<&Value> = report[key]
            .as_array()
            .map(|a| a.iter().collect())
            .unwrap_or_default();
        let mut seen: Vec<String> = Vec::new();
        for entry in &entries {
            let Some(name) = entry["name"].as_str() else {
                out.push(problem(
                    "E_REPORT_INVALID",
                    format!("a {kind} entry has no name"),
                ));
                continue;
            };
            if !expected.iter().any(|n| n == name) {
                out.push(problem(
                    "E_REPORT_UNKNOWN",
                    format!("the report lists {kind} `{name}`, which is not in the contract (or was not asked for)"),
                ));
                continue;
            }
            if seen.iter().any(|n| n == name) {
                out.push(problem(
                    "E_REPORT_DUPLICATE",
                    format!("the report lists {kind} `{name}` more than once"),
                ));
                continue;
            }
            seen.push(name.to_string());
            check_entry(&mut out, entry, name, kind, e);
        }
        for name in expected {
            if !seen.contains(name) {
                out.push(problem(
                    "E_REPORT_MISSING",
                    format!(
                        "the report does not cover {kind} `{name}`; nothing says it was checked"
                    ),
                ));
            }
        }
    }
    out
}

fn check_entry(out: &mut Vec<Value>, entry: &Value, name: &str, kind: &str, e: &Expect) {
    let status = entry["status"].as_str().unwrap_or("");
    if !["pass", "fail", "error"].contains(&status) {
        out.push(problem(
            "E_REPORT_INVALID",
            format!("{kind} `{name}` has status {:?}", entry["status"]),
        ));
        return;
    }
    let violations = entry["violations"].as_array().map_or(0, Vec::len);
    if status == "pass" && violations > 0 {
        out.push(problem(
            "E_REPORT_INVALID",
            format!("{kind} `{name}` passes but lists {violations} violation(s)"),
        ));
    }
    if status != "pass" {
        return;
    }
    let (Some(cases), discarded) = (
        entry["cases"].as_u64(),
        entry["discarded"].as_u64().unwrap_or(0),
    ) else {
        out.push(problem(
            "E_REPORT_INVALID",
            format!("{kind} `{name}` has no case count"),
        ));
        return;
    };
    // Both runtimes count `cases` as the ones evaluated and `discarded` separately, so a run in which
    // nothing was ever evaluated has zero cases and some discards.
    let all_discarded = cases == 0 && discarded > 0;
    let finite =
        kind == "function" && finite_domain(e.ir, name).is_some_and(|n| n <= u64::from(e.cases));
    let needed = if finite { 1 } else { u64::from(e.cases) };
    if cases < needed && !all_discarded {
        out.push(problem(
            "E_REPORT_SHORT",
            format!(
                "{kind} `{name}` ran {cases} case(s); {needed} were requested{}",
                if finite {
                    " (its inputs are finite, so at least one)"
                } else {
                    ""
                }
            ),
        ));
    }
    if !e.ci {
        return;
    }
    if all_discarded {
        out.push(problem(
            "E_REPORT_VACUOUS",
            format!("{kind} `{name}` never ran: every generated case was discarded, so nothing was checked"),
        ));
    }
    if kind == "function" {
        match entry["returned"].as_u64() {
            None => out.push(problem(
                "E_REPORT_FIELD",
                format!("function `{name}` has no `returned` count, so the CLI cannot tell whether its postconditions were evaluated"),
            )),
            Some(r) if r > cases => out.push(problem(
                "E_REPORT_INVALID",
                format!("function `{name}` says {r} cases returned normally out of {cases}"),
            )),
            Some(0) if has_ensures(e.ir, name) && cases > 0 => out.push(problem(
                "E_REPORT_NO_RETURN",
                format!(
                    "no generated case returned normally from `{name}` (all {cases} raised), so its `ensures` clauses were never evaluated"
                ),
            )),
            _ => {}
        }
    }
}

fn has_ensures(ir: &Value, function: &str) -> bool {
    ir["fns"][function]["ensures"]
        .as_array()
        .is_some_and(|a| !a.is_empty())
}

/// An upper bound on the distinct argument tuples of `function`, when its parameters are all
/// finite types (`bool`, `none`, enums without fields, optionals and tuples of those). Refinements
/// only shrink it. `None` for anything that can be unbounded, including port parameters.
fn finite_domain(ir: &Value, function: &str) -> Option<u64> {
    let params = ir["fns"][function]["params"].as_array()?;
    params
        .iter()
        .try_fold(1u64, |acc, p| acc.checked_mul(type_size(ir, &p["ty"], 0)?))
}

fn type_size(ir: &Value, t: &Value, depth: u32) -> Option<u64> {
    if depth > 8 {
        return None;
    }
    match t["t"].as_str()? {
        "named" => {
            let name = t["name"]["name"].as_str()?;
            let args = t["args"].as_array().map_or(0, Vec::len);
            match (name, args) {
                ("bool", 0) => Some(2),
                ("none", 0) => Some(1),
                (n, 0) => {
                    if let Some(variants) = ir["enums"][n]["variants"].as_array() {
                        variants
                            .iter()
                            .all(|v| v["fields"].as_array().is_none_or(Vec::is_empty))
                            .then_some(variants.len() as u64)
                    } else {
                        let body = &ir["types"][n]["body"];
                        match body["kind"].as_str()? {
                            "alias" => type_size(ir, &body["ty"], depth + 1),
                            _ => None,
                        }
                    }
                }
                _ => None,
            }
        }
        "optional" => type_size(ir, &t["inner"], depth + 1)?.checked_add(1),
        "tuple" => t["items"]
            .as_array()?
            .iter()
            .try_fold(1u64, |acc, i| acc.checked_mul(type_size(ir, i, depth + 1)?)),
        "refined" => type_size(ir, &t["base"], depth + 1),
        _ => None,
    }
}

fn failed_run(failure: RunFailure, lang: Lang, impl_display: &str) -> Value {
    json!({
        "lang": lang.as_str(),
        "impl": impl_display,
        "overridden": false,
        "runtime": Value::Null,
        "seed": Value::Null,
        "functions": [],
        "laws": [],
        "errors": [],
        "failure": {"code": failure.code, "message": failure.message, "fix": failure.fix},
    })
}

#[derive(Default)]
struct Totals {
    runs: u32,
    functions: u32,
    laws: u32,
    passed: u32,
    failed: u32,
    errors: u32,
    violations: u32,
    warnings: u32,
    run_failures: u32,
    env_failures: u32,
    by_code: BTreeMap<String, u32>,
}

impl Totals {
    fn add_run(&mut self, run: &Value) {
        self.runs += 1;
        if let Some(f) = run.get("failure").filter(|f| !f.is_null()) {
            self.run_failures += 1;
            // A runtime that could not start or answer is an environment problem, not a verdict.
            self.env_failures += 1;
            *self
                .by_code
                .entry(
                    f.get("code")
                        .and_then(Value::as_str)
                        .unwrap_or("E_RUNTIME")
                        .to_string(),
                )
                .or_default() += 1;
            return;
        }
        for (key, is_law) in [("functions", false), ("laws", true)] {
            for e in run.get(key).and_then(Value::as_array).into_iter().flatten() {
                if is_law {
                    self.laws += 1;
                } else {
                    self.functions += 1;
                }
                match e.get("status").and_then(Value::as_str) {
                    Some("pass") => self.passed += 1,
                    Some("error") => self.errors += 1,
                    _ => self.failed += 1,
                }
                self.warnings += e
                    .get("warnings")
                    .and_then(Value::as_array)
                    .map_or(0, Vec::len) as u32;
                for v in e
                    .get("violations")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    self.violations += 1;
                    let code = v.get("code").and_then(Value::as_str).unwrap_or("V_UNKNOWN");
                    *self.by_code.entry(code.to_string()).or_default() += 1;
                }
            }
        }
        for e in run
            .get("errors")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            self.errors += 1;
            let code = e.get("code").and_then(Value::as_str).unwrap_or("E_RUNTIME");
            *self.by_code.entry(code.to_string()).or_default() += 1;
        }
    }

    fn to_json(&self, contracts: usize, duration_ms: u64) -> Value {
        json!({
            "contracts": contracts,
            "runs": self.runs,
            "functions": self.functions,
            "laws": self.laws,
            "passed": self.passed,
            "failed": self.failed,
            "errors": self.errors,
            "violations": self.violations,
            "warnings": self.warnings,
            "duration_ms": duration_ms,
            "by_code": self.by_code,
        })
    }
}

// ---------------------------------------------------------------------------------------------
// Human output

/// A copy of a JSON document with every string made safe to print: control and direction
/// characters escaped, and each line after the first of a multi-line string marked with `    | `,
/// so a value can never start a line that looks like the CLI's own (a forged "ok" summary).
pub fn display_doc(v: &Value) -> Value {
    match v {
        Value::String(t) => Value::String(sanitize(t).replace('\n', "\n    | ")),
        Value::Array(a) => Value::Array(a.iter().map(display_doc).collect()),
        Value::Object(o) => Value::Object(
            o.iter()
                .map(|(k, x)| (one_line(k), display_doc(x)))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn s(v: &Value) -> String {
    match v {
        Value::String(t) => t.clone(),
        other => other.to_string(),
    }
}

fn obj_str(v: &Value, key: &str) -> Option<String> {
    v.get(key).filter(|x| !x.is_null()).map(s)
}

pub fn render_text(doc: &Value) -> String {
    let mut out = String::new();
    let ci = doc["ci"].as_bool().unwrap_or(false);

    // Diagnostics from checking and refusals.
    let diags: Vec<Diagnostic> =
        serde_json::from_value(doc["diagnostics"].clone()).unwrap_or_default();
    let errors: Vec<Diagnostic> = diags.iter().filter(|d| d.is_error()).cloned().collect();
    for d in &errors {
        out.push_str(&format_diag(d));
    }

    for c in doc["contracts"].as_array().into_iter().flatten() {
        let module = c["module"].as_str().unwrap_or("?");
        for run in c["runs"].as_array().into_iter().flatten() {
            render_run(&mut out, module, run);
        }
    }

    // Warnings last, so failures come first.
    let mut warnings: Vec<String> = Vec::new();
    for d in diags.iter().filter(|d| !d.is_error()) {
        warnings.push(format_diag(d).trim_end().to_string());
    }
    for c in doc["contracts"].as_array().into_iter().flatten() {
        let module = c["module"].as_str().unwrap_or("?");
        for run in c["runs"].as_array().into_iter().flatten() {
            for key in ["functions", "laws"] {
                for e in run[key].as_array().into_iter().flatten() {
                    for w in e["warnings"].as_array().into_iter().flatten() {
                        warnings.push(format!(
                            "{module}.{}  {}  {}",
                            e["name"].as_str().unwrap_or("?"),
                            w["code"].as_str().unwrap_or("W"),
                            w["message"].as_str().unwrap_or("")
                        ));
                    }
                }
            }
        }
    }
    let seal = &doc["seal"];
    if !seal.is_null() {
        let sd = seal["diagnostics"].as_array().cloned().unwrap_or_default();
        if ci {
            for d in &sd {
                out.push_str(&format!(
                    "FAIL seal  {}  {}\n  {}\n",
                    obj_str(d, "code").unwrap_or_default(),
                    obj_str(d, "file").unwrap_or_default(),
                    obj_str(d, "message").unwrap_or_default()
                ));
                if let Some(fix) = obj_str(d, "fix") {
                    out.push_str(&format!("  fix: {fix}\n"));
                }
            }
        } else if !sd.is_empty() {
            let unsealed = sd.iter().filter(|d| d["code"] == "E_SEAL_UNSEALED").count();
            let others: Vec<&Value> = sd
                .iter()
                .filter(|d| d["code"] != "E_SEAL_UNSEALED")
                .collect();
            if unsealed > 0 && seal["signature"] == "no_lock" {
                warnings.push(format!(
                    "seal: {unsealed} contract(s) not sealed yet; a human approves them with `writ seal`"
                ));
            } else if unsealed > 0 {
                warnings.push(format!(
                    "seal: {unsealed} contract(s) not in writ.lock; ask the human to run `writ seal`"
                ));
            }
            for d in others {
                warnings.push(format!(
                    "seal: {}  {}  {}",
                    obj_str(d, "code").unwrap_or_default(),
                    obj_str(d, "file").unwrap_or_default(),
                    obj_str(d, "message").unwrap_or_default()
                ));
            }
        }
    }
    for n in doc["notes"].as_array().into_iter().flatten() {
        warnings.push(format!("note: {}", s(n)));
    }
    if !warnings.is_empty() {
        out.push_str("warnings:\n");
        for w in warnings {
            out.push_str(&format!("  {w}\n"));
        }
    }
    out.push_str(&summary_line(doc));
    out
}

pub fn format_diag(d: &Diagnostic) -> String {
    let sev = if d.is_error() { "" } else { " (warning)" };
    let mut t = format!(
        "{}:{}:{} {}{sev} {}\n",
        d.file, d.line, d.col, d.code, d.message
    );
    if let (Some(e), Some(f)) = (&d.expected, &d.found) {
        t.push_str(&format!("    expected {e}, found {f}\n"));
    }
    if let Some(fix) = &d.fix {
        t.push_str(&format!("    fix: {fix}\n"));
    }
    t
}

fn render_run(out: &mut String, module: &str, run: &Value) {
    let lang = run["lang"].as_str().unwrap_or("?");
    let imp = run["impl"].as_str().unwrap_or("?");
    if let Some(f) = run.get("failure").filter(|f| !f.is_null()) {
        out.push_str(&format!(
            "ERROR {module} [{lang} {imp}]  {}\n  {}\n",
            f["code"].as_str().unwrap_or("E_RUNTIME"),
            f["message"].as_str().unwrap_or("")
        ));
        if let Some(fix) = obj_str(f, "fix") {
            out.push_str(&format!("  fix: {fix}\n"));
        }
        return;
    }
    let entries: Vec<&Value> = ["functions", "laws"]
        .iter()
        .flat_map(|k| run[*k].as_array().into_iter().flatten())
        .collect();
    let bad = entries
        .iter()
        .filter(|e| e["status"].as_str() != Some("pass"))
        .count();
    let run_errors = run["errors"].as_array().map_or(0, Vec::len);
    let head_status = if bad == 0 && run_errors == 0 {
        "ok"
    } else {
        "FAIL"
    };
    out.push_str(&format!(
        "{head_status} {module} [{lang} {imp}]  {} function(s) and law(s), {bad} failing\n",
        entries.len()
    ));
    for e in run["errors"].as_array().into_iter().flatten() {
        out.push_str(&format!(
            "  ERROR  {}  {}\n",
            e["code"].as_str().unwrap_or("E_RUNTIME"),
            e["message"].as_str().unwrap_or("")
        ));
        if let Some(d) = e.get("detail").filter(|d| !d.is_null()) {
            out.push_str(&format!("    detail: {}\n", s(d)));
        }
    }
    for e in entries {
        let status = e["status"].as_str().unwrap_or("?");
        if status == "pass" {
            continue;
        }
        let name = e["name"].as_str().unwrap_or("?");
        if e["violations"].as_array().is_none_or(Vec::is_empty) {
            out.push_str(&format!("  {} {module}.{name}\n", status.to_uppercase()));
        }
        for v in e["violations"].as_array().into_iter().flatten() {
            render_violation(out, module, name, v);
        }
    }
}

fn render_violation(out: &mut String, module: &str, name: &str, v: &Value) {
    out.push_str(&format!(
        "  FAIL {module}.{name}  {}\n",
        v["code"].as_str().unwrap_or("V_UNKNOWN")
    ));
    let where_ = match (obj_str(v, "file"), v.get("line").and_then(Value::as_u64)) {
        (Some(f), Some(l)) => Some(format!("{f}:{l}")),
        (Some(f), None) => Some(f),
        _ => None,
    };
    let clause = v.get("clause").filter(|c| !c.is_null());
    match (where_, clause) {
        (Some(w), Some(c)) => out.push_str(&format!(
            "    contract: {w}  {}: {}\n",
            c["kind"].as_str().unwrap_or("clause"),
            c["text"].as_str().unwrap_or("")
        )),
        (Some(w), None) => out.push_str(&format!("    contract: {w}\n")),
        _ => {}
    }
    if let Some(m) = obj_str(v, "message") {
        out.push_str(&format!("    {m}\n"));
    }
    if let Some(call) = obj_str(v, "call") {
        out.push_str(&format!("    call: {call}\n"));
    }
    if let Some(o) = v.get("observed").filter(|o| o.is_object()) {
        let mut lines: Vec<String> = Vec::new();
        if let Some(r) = obj_str(o, "result") {
            lines.push(format!("result = {r}"));
        }
        if let Some(r) = obj_str(o, "raised") {
            lines.push(format!("raised {r}"));
        }
        let pcs: Vec<String> = o["port_calls"]
            .as_array()
            .into_iter()
            .flatten()
            .map(s)
            .collect();
        if !pcs.is_empty() {
            lines.push(format!("port calls: {}", pcs.join("; ")));
        }
        if let Some(t) = obj_str(o, "stdout").filter(|t| !t.is_empty()) {
            lines.push(format!("stdout: {t:?}"));
        }
        if !lines.is_empty() {
            out.push_str(&format!("    observed: {}\n", lines.join(" | ")));
        }
    }
    if let Some(d) = v.get("detail").and_then(Value::as_object) {
        let parts: Vec<String> = d.iter().map(|(k, x)| format!("{k} = {}", s(x))).collect();
        if !parts.is_empty() {
            out.push_str(&format!("    detail: {}\n", parts.join("; ")));
        }
    }
    if let Some(trace) = v
        .get("trace")
        .and_then(Value::as_array)
        .filter(|t| !t.is_empty())
    {
        out.push_str("    trace:\n");
        for t in trace {
            let locals: Vec<String> = t["locals"]
                .as_object()
                .map(|m| m.iter().map(|(k, x)| format!("{k}={}", s(x))).collect())
                .unwrap_or_default();
            out.push_str(&format!(
                "      {}:{}  {}{}\n",
                t["file"].as_str().unwrap_or("?"),
                t["line"].as_u64().unwrap_or(0),
                t["code"].as_str().unwrap_or(""),
                if locals.is_empty() {
                    String::new()
                } else {
                    format!("   [{}]", locals.join(", "))
                }
            ));
        }
    }
}

fn summary_line(doc: &Value) -> String {
    let sm = &doc["summary"];
    let n = |k: &str| sm[k].as_u64().unwrap_or(0);
    let ok = doc["ok"].as_bool().unwrap_or(false);
    let seed = doc["seed"].as_u64().unwrap_or(0);
    let ms = n("duration_ms");
    let time = format!("{:.1}s", ms as f64 / 1000.0);
    let mut by_code: Vec<String> = Vec::new();
    if let Some(m) = sm["by_code"].as_object() {
        for (k, v) in m {
            by_code.push(format!("{k} x{}", v.as_u64().unwrap_or(0)));
        }
    }
    let ci = if doc["ci"].as_bool().unwrap_or(false) {
        " (ci)"
    } else {
        ""
    };
    let warn = match n("warnings") {
        0 => String::new(),
        w => format!(", {w} warning(s)"),
    };
    if ok {
        format!(
            "writ verify{ci}: ok. {} function(s) and {} law(s) passed in {} contract(s){warn}; seed {seed}; {time}\n",
            n("functions"),
            n("laws"),
            n("contracts")
        )
    } else {
        let what = if by_code.is_empty() {
            "not verified".to_string()
        } else {
            by_code.join(", ")
        };
        format!(
            "writ verify{ci}: FAILED. {what}; {} passed, {} failed, {} error(s){warn}; seed {seed} (replay with --seed {seed}); {time}\n",
            n("passed"),
            n("failed"),
            n("errors")
        )
    }
}
