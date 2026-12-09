use std::path::PathBuf;

use writ_syntax::diag::{Diagnostic, nearest};

use super::Ctx;
use super::check::{load, print_diagnostics};

#[derive(clap::Args)]
pub struct Args {
    /// Contract module name (the file stem, e.g. `ledger`).
    pub module: String,
    /// Write the IR to this file instead of stdout.
    #[arg(long)]
    pub out: Option<PathBuf>,
}

pub fn run(ctx: &Ctx, args: Args) -> u8 {
    let config = match load(ctx, None) {
        Ok(c) => c,
        Err(d) => {
            print_diagnostics(ctx, &[d]);
            return 2;
        }
    };
    let (project, diags) = writ_check::check_project(&config);
    let modules = project.modules();
    if !modules.contains(&args.module) {
        let mut d = Diagnostic::global(
            "E_USE",
            &config.contracts_dir.display().to_string(),
            format!("no contract module `{}`", args.module),
        );
        d = match nearest(&args.module, modules.iter().map(String::as_str)) {
            Some(s) => d.with_fix(format!("did you mean `writ ir {s}`?")),
            None => d.with_fix(format!("available modules: {}", modules.join(", "))),
        };
        print_diagnostics(ctx, &[d]);
        return 2;
    }
    if !project.is_clean(&args.module) {
        let errors: Vec<Diagnostic> = diags.into_iter().filter(Diagnostic::is_error).collect();
        print_diagnostics(ctx, &errors);
        eprintln!(
            "writ ir: `{}` has contract errors; fix them first (`writ check`)",
            args.module
        );
        return 1;
    }
    let ir = writ_check::emit_ir(&project, &args.module);
    let mut text = serde_json::to_string_pretty(&ir).unwrap_or_default();
    text.push('\n');
    match &args.out {
        Some(path) => {
            if let Err(e) = std::fs::write(path, text) {
                eprintln!("writ ir: cannot write {}: {e}", path.display());
                return 2;
            }
            0
        }
        None => {
            print!("{text}");
            0
        }
    }
}
