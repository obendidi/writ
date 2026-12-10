use std::path::{Path, PathBuf};

use writ_syntax::diag::Diagnostic;

use super::Ctx;
use super::check::{absolute, display_path, load, print_diagnostics};

#[derive(clap::Args)]
pub struct Args {
    /// Report files that are not in canonical form instead of rewriting them (exit 1 if any).
    #[arg(long)]
    pub check: bool,
    /// Contract files or directories (default: the project's contracts directory).
    pub paths: Vec<PathBuf>,
}

pub fn run(ctx: &Ctx, args: Args) -> u8 {
    let files = match collect(ctx, &args.paths) {
        Ok(f) => f,
        Err(d) => {
            print_diagnostics(ctx, &[d]);
            return 2;
        }
    };
    let mut diags: Vec<Diagnostic> = Vec::new();
    let mut changed: Vec<String> = Vec::new();
    let mut code = 0;
    for path in &files {
        let shown = path.display().to_string();
        let src = match std::fs::read_to_string(path) {
            Ok(s) => s,
            Err(e) => {
                diags.push(Diagnostic::global(
                    "E_IO",
                    &shown,
                    format!("cannot read: {e}"),
                ));
                code = 2;
                continue;
            }
        };
        match writ_syntax::format(&src, &shown) {
            Ok(out) if out == src => {}
            Ok(out) => {
                changed.push(display_path(&shown));
                if !args.check
                    && let Err(e) = std::fs::write(path, out)
                {
                    diags.push(Diagnostic::global(
                        "E_IO",
                        &shown,
                        format!("cannot write: {e}"),
                    ));
                    code = 2;
                }
            }
            Err(mut ds) => {
                diags.append(&mut ds);
                code = code.max(1);
            }
        }
    }
    if args.check && !changed.is_empty() {
        code = code.max(1);
    }
    if ctx.json {
        let v = serde_json::json!({
            "changed": changed,
            "check": args.check,
            "diagnostics": diags.iter().map(|d| Diagnostic { file: display_path(&d.file), ..d.clone() }).collect::<Vec<_>>(),
        });
        println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
        return code;
    }
    print_diagnostics(ctx, &diags);
    let verb = if args.check {
        "would reformat"
    } else {
        "formatted"
    };
    for c in &changed {
        println!("{verb}: {c}");
    }
    if changed.is_empty() && diags.is_empty() {
        println!("{} contract(s) already canonical", files.len());
    }
    code
}

#[allow(clippy::result_large_err)]
fn collect(ctx: &Ctx, paths: &[PathBuf]) -> Result<Vec<PathBuf>, Diagnostic> {
    let roots: Vec<PathBuf> = if paths.is_empty() {
        vec![load(ctx, None)?.contracts_dir]
    } else {
        paths.iter().map(|p| absolute(p)).collect()
    };
    let mut out = Vec::new();
    for r in roots {
        if r.is_dir() {
            let mut fs: Vec<PathBuf> = std::fs::read_dir(&r)
                .map_err(|e| Diagnostic::global("E_IO", &r.display().to_string(), e.to_string()))?
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| is_writ(p))
                .collect();
            fs.sort();
            out.extend(fs);
        } else if is_writ(&r) {
            out.push(r);
        } else {
            return Err(Diagnostic::global(
                "E_IO",
                &r.display().to_string(),
                "not a .writ file or a directory",
            )
            .with_fix("pass contract files (*.writ) or directories holding them"));
        }
    }
    Ok(out)
}

fn is_writ(p: &Path) -> bool {
    p.is_file() && p.extension().is_some_and(|x| x == "writ")
}
