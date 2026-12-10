use std::path::{Path, PathBuf};

use writ_check::{Config, Project};
use writ_syntax::diag::{Diagnostic, Severity};

use super::Ctx;
use super::project::nested_contracts;

#[derive(clap::Args)]
pub struct Args {
    /// Contract files or directories to report on (default: every contract in the project).
    pub paths: Vec<PathBuf>,
}

pub fn run(ctx: &Ctx, args: Args) -> u8 {
    let start = args.paths.first().map(PathBuf::as_path);
    let config = match load(ctx, start) {
        Ok(c) => c,
        Err(d) => {
            print_diagnostics(ctx, &[d]);
            return 2;
        }
    };
    let (project, mut diags) = writ_check::check_project(&config);
    diags.extend(nested_contracts(&config, &project));
    let wanted: Vec<PathBuf> = args.paths.iter().map(|p| absolute(p)).collect();
    let diags: Vec<Diagnostic> = diags
        .into_iter()
        .filter(|d| wanted.is_empty() || wanted.iter().any(|w| Path::new(&d.file).starts_with(w)))
        .collect();
    print_diagnostics(ctx, &diags);
    if !ctx.json {
        let errors = diags.iter().filter(|d| d.is_error()).count();
        let warnings = diags.len() - errors;
        if diags.is_empty() {
            println!(
                "checked {} contract(s): ok",
                count_modules(&project, &wanted)
            );
        } else {
            println!("{errors} error(s), {warnings} warning(s)");
        }
    }
    u8::from(diags.iter().any(Diagnostic::is_error))
}

fn count_modules(project: &Project, wanted: &[PathBuf]) -> usize {
    project
        .modules()
        .iter()
        .filter(|m| {
            wanted.is_empty()
                || project
                    .source_path(m)
                    .is_some_and(|p| wanted.iter().any(|w| p.starts_with(w)))
        })
        .count()
}

/// The project configuration: `--root`, else the nearest `writ.toml` above `start` (or the current
/// directory).
#[allow(clippy::result_large_err)]
pub fn load(ctx: &Ctx, start: Option<&Path>) -> Result<Config, Diagnostic> {
    let root = match &ctx.root {
        Some(r) => absolute(r),
        None => {
            let from = start.map_or_else(|| PathBuf::from("."), Path::to_path_buf);
            match writ_check::find_root(&from) {
                Some(r) => r,
                None => {
                    return Err(Diagnostic::global(
                        "E_CONFIG",
                        "writ.toml",
                        format!("no writ.toml found in {} or any parent directory", absolute(&from).display()),
                    )
                    .with_fix("run inside a writ project, pass `--root <dir>`, or create one with `writ init`"));
                }
            }
        }
    };
    writ_check::load_config(&root)
}

pub fn absolute(p: &Path) -> PathBuf {
    let p = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|d| d.join(p))
            .unwrap_or_else(|_| p.to_path_buf())
    };
    p.canonicalize().unwrap_or(p)
}

/// A path relative to the current directory when it lies below it.
pub fn display_path(file: &str) -> String {
    let p = Path::new(file);
    match std::env::current_dir() {
        Ok(cwd) => {
            let cwd = cwd.canonicalize().unwrap_or(cwd);
            p.strip_prefix(&cwd)
                .map(|r| r.display().to_string())
                .unwrap_or_else(|_| file.to_string())
        }
        Err(_) => file.to_string(),
    }
}

/// Print diagnostics: a JSON array with `--json`, otherwise `file:line:col code message` plus a
/// fix line.
pub fn print_diagnostics(ctx: &Ctx, diags: &[Diagnostic]) {
    let shown: Vec<Diagnostic> = diags
        .iter()
        .map(|d| Diagnostic {
            file: display_path(&d.file),
            ..d.clone()
        })
        .collect();
    if ctx.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&shown).unwrap_or_else(|_| "[]".into())
        );
        return;
    }
    for d in &shown {
        let sev = match d.severity {
            Severity::Error => "",
            Severity::Warning => " (warning)",
        };
        println!(
            "{}:{}:{} {}{sev} {}",
            d.file, d.line, d.col, d.code, d.message
        );
        if let (Some(e), Some(f)) = (&d.expected, &d.found) {
            println!("    expected {e}, found {f}");
        }
        if let Some(fix) = &d.fix {
            println!("    fix: {fix}");
        }
    }
}
