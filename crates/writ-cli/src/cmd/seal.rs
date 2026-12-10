//! `writ seal`: the human's approval step. Lints, shows what changed since the last seal, asks
//! for confirmation on a terminal, and signs `writ.lock`. Refuses to run without a terminal.

use std::io::{BufRead, Write};
use std::path::PathBuf;

use writ_seal::{
    Code, ContractFile, HumanApproval, SealOptions, SealPlan, SigningKey, allowed_signers_line,
    plan_seal, public_key, resolve_principal, resolve_signing_key, seal as seal_contracts,
};

use super::Ctx;
use super::check::print_diagnostics;
use super::lint::{ModuleLint, lint_modules};
use super::project::{Launcher, RuntimeArgs, WRIT_VERSION, load_project};

#[derive(clap::Args, Clone, Debug, Default)]
pub struct Args {
    /// SSH signing key (default: `git config user.signingkey`).
    #[arg(long, value_name = "FILE")]
    pub key: Option<PathBuf>,
    /// Principal to sign as; must match a line in allowed_signers (default: `git config user.email`).
    #[arg(long, value_name = "PRINCIPAL")]
    pub signer: Option<String>,
    /// Skip the lint step.
    #[arg(long)]
    pub no_lint: bool,
    #[command(flatten)]
    pub runtime: RuntimeArgs,
}

pub fn run(ctx: &Ctx, args: Args) -> u8 {
    // The first thing, before reading anything: only a human at a terminal gets any further.
    let approval = match HumanApproval::from_terminal() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{}: {}", e.code, e.message);
            return 2;
        }
    };
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    let mut out = std::io::stdout();
    execute(ctx, &args, &approval, &mut input, &mut out)
}

/// The seal flow over explicit streams, so tests can drive the prompt.
pub fn execute(
    ctx: &Ctx,
    args: &Args,
    approval: &HumanApproval,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
) -> u8 {
    let loaded = match load_project(ctx) {
        Ok(l) => l,
        Err(d) => {
            print_diagnostics(ctx, &[d]);
            return 2;
        }
    };
    let root = loaded.config.root.clone();
    if loaded.diagnostics.iter().any(|d| d.is_error()) {
        print_diagnostics(ctx, &loaded.diagnostics);
        let _ = writeln!(
            out,
            "writ seal: fix the contract errors above first (`writ check`)."
        );
        return 1;
    }
    let modules = loaded.project.modules();
    let files: Vec<ContractFile> = modules
        .iter()
        .filter_map(|m| ContractFile::from_absolute(&root, m, &loaded.project.source_path(m)?).ok())
        .collect();
    if files.is_empty() {
        let _ = writeln!(out, "writ seal: no contracts to seal in {}", root.display());
        return 1;
    }

    let plan = match plan_seal(&root, &files, &loaded.config.allowed_signers) {
        Ok(p) => p,
        Err(e) => {
            let _ = writeln!(out, "{e}");
            return 2;
        }
    };
    show_plan(out, &plan);
    for w in &plan.warnings {
        let _ = writeln!(out, "warning: {w}");
    }

    // Weak contracts are worth knowing about before approving them.
    if !args.no_lint {
        match Launcher::new(&args.runtime, &loaded.config, false) {
            Ok(mut launcher) => {
                let results = lint_modules(&mut launcher, &loaded, &modules);
                show_lint(out, &results);
            }
            Err(f) => {
                let _ = writeln!(out, "lint skipped: {f}");
            }
        }
    }

    if !plan.has_changes() {
        let _ = writeln!(
            out,
            "Nothing to seal: every contract already matches writ.lock."
        );
        return 0;
    }

    let signer = match resolve_principal(args.signer.as_deref(), &root) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(out, "{e}");
            return 2;
        }
    };
    let key = match resolve_signing_key(args.key.as_deref(), &root) {
        Ok(k) => k,
        Err(e) => {
            let _ = writeln!(out, "{e}");
            return 2;
        }
    };

    if !loaded.config.allowed_signers.is_file()
        && let Err(code) = offer_first_signer(
            out,
            input,
            approval,
            &loaded.config.allowed_signers,
            &signer,
            &key,
        )
    {
        return code;
    }

    let n = plan.contracts.len();
    let question = format!(
        "Seal {n} contract(s) as {signer} with {}?",
        match &key {
            SigningKey::Path(p) => p.display().to_string(),
            SigningKey::Literal(_) => "the key from your SSH agent".to_string(),
        }
    );
    match approval.confirm_from(&question, input, out) {
        Ok(true) => {}
        Ok(false) => {
            let _ = writeln!(out, "\nNot sealed.");
            return 1;
        }
        Err(e) => {
            let _ = writeln!(out, "{e}");
            return 2;
        }
    }
    let _ = writeln!(out, "(a key that needs a touch or passphrase will ask now)");

    let opts = SealOptions {
        signer: signer.clone(),
        key,
        allowed_signers: loaded.config.allowed_signers.clone(),
        writ_version: WRIT_VERSION.to_string(),
        timestamp: None,
    };
    match seal_contracts(&root, &plan, &opts, approval) {
        Ok(lock) => {
            let _ = writeln!(
                out,
                "Sealed {} contract(s) as {} at {}.\nCommit writ.lock and .writ/sealed/ with the contracts.",
                lock.contracts.len(),
                lock.signer,
                lock.timestamp
            );
            0
        }
        Err(e) => {
            let _ = writeln!(out, "{e}");
            1
        }
    }
}

fn show_plan(out: &mut dyn Write, plan: &SealPlan) {
    let _ = writeln!(out, "Contracts to seal:");
    for c in &plan.contracts {
        let _ = writeln!(
            out,
            "  {:<10} {}  {}",
            format!("{:?}", c.status).to_lowercase(),
            c.path,
            &c.sha256[..12]
        );
    }
    for r in &plan.removed {
        let _ = writeln!(out, "  removed    {}  (was {})", r.path, &r.sha256[..12]);
    }
    let diffs = plan.render_diffs();
    if !diffs.is_empty() {
        let _ = writeln!(out, "\nChanges since the last seal:\n{diffs}");
    }
    for c in plan.contracts.iter().filter(|c| c.baseline_unavailable) {
        let _ = writeln!(
            out,
            "note: no sealed copy of {} to diff against; use `git diff` against the last commit that sealed it",
            c.path
        );
    }
}

fn show_lint(out: &mut dyn Write, results: &[ModuleLint]) {
    for r in results {
        if let Some(f) = &r.failure {
            let _ = writeln!(out, "lint skipped for {}: {}", r.module, f.message);
            continue;
        }
        for (name, message) in r.weak() {
            let _ = writeln!(out, "WEAK {}.{name}: {message}", r.module);
        }
    }
    let weak: usize = results.iter().map(|r| r.weak().len()).sum();
    if weak > 0 {
        let _ = writeln!(
            out,
            "{weak} function(s) are satisfied by a trivial implementation; consider strengthening the contract before sealing."
        );
    }
}

/// `allowed_signers` is the trust root, so creating it is itself an approval.
fn offer_first_signer(
    out: &mut dyn Write,
    input: &mut dyn BufRead,
    approval: &HumanApproval,
    path: &std::path::Path,
    signer: &str,
    key: &SigningKey,
) -> Result<(), u8> {
    let public = match public_key(key) {
        Ok(p) => p,
        Err(e) => {
            let _ = writeln!(out, "{e}");
            return Err(2);
        }
    };
    let line = allowed_signers_line(signer, &public);
    let _ = writeln!(
        out,
        "\n{} does not exist. It lists who may approve contracts. Add yourself as the first approver:\n  {line}",
        path.display()
    );
    match approval.confirm_from("Create it?", input, out) {
        Ok(true) => {}
        Ok(false) => {
            let _ = writeln!(out, "\nNot sealed: no approver is configured.");
            return Err(1);
        }
        Err(e) => {
            let _ = writeln!(out, "{e}");
            return Err(2);
        }
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Err(e) = std::fs::write(path, format!("{line}\n")) {
        let _ = writeln!(out, "{}: cannot write {}: {e}", Code::Io, path.display());
        return Err(2);
    }
    Ok(())
}
