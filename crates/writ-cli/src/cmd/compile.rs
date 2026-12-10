//! `writ compile <module> --lang python --out <dir>`: a pytest file that runs the contract as
//! visible property tests. The IR is embedded, so the file runs without the `.writ` source; it
//! calls `writ_runtime.api.verify` once per function and law and fails with the rendered
//! violations. It is a readable baseline beside the sealed contract, not a replacement for
//! `writ verify`.

use std::path::{Component, Path, PathBuf};

use serde_json::json;
use writ_syntax::diag::{Diagnostic, nearest};

use super::Ctx;
use super::check::{absolute, print_diagnostics};
use super::project::{WRIT_VERSION, load_project, rel_to_root};

#[derive(clap::Args, Clone, Debug)]
pub struct Args {
    /// Contract module name (the file stem, e.g. `ledger`).
    pub module: String,
    /// Language of the generated tests. Only `python` (pytest + Hypothesis) exists in v0.1.
    #[arg(long, default_value = "python")]
    pub lang: String,
    /// Directory for the generated file.
    #[arg(long, default_value = "tests", value_name = "DIR")]
    pub out: PathBuf,
}

pub fn run(ctx: &Ctx, args: Args) -> u8 {
    if args.lang != "python" {
        let d = Diagnostic::global(
            "E_USE",
            "writ compile",
            format!("cannot compile tests for `{}`", args.lang),
        )
        .with_fix("only `--lang python` is supported in v0.1");
        print_diagnostics(ctx, &[d]);
        return 2;
    }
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
            Some(s) => format!("did you mean `writ compile {s}`?"),
            None => format!("available modules: {}", modules.join(", ")),
        };
        let d = Diagnostic::global(
            "E_USE",
            "writ compile",
            format!("no contract module `{}`", args.module),
        )
        .with_fix(hint);
        print_diagnostics(ctx, &[d]);
        return 2;
    }
    if loaded.blocked(std::slice::from_ref(&args.module)) {
        print_diagnostics(ctx, &loaded.diagnostics);
        return 1;
    }

    let root = &loaded.config.root;
    let out_dir = absolute(&args.out);
    if let Err(e) = std::fs::create_dir_all(&out_dir) {
        eprintln!("writ compile: cannot create {}: {e}", out_dir.display());
        return 2;
    }
    let ir = writ_check::emit_ir(&loaded.project, &args.module);
    let source_rel = loaded
        .project
        .source_path(&args.module)
        .map(|p| rel_to_root(root, &p))
        .unwrap_or_default();
    let mut targets: Vec<(&str, String)> = loaded
        .project
        .functions(&args.module)
        .into_iter()
        .map(|n| ("fn", n))
        .collect();
    targets.extend(
        loaded
            .project
            .laws(&args.module)
            .into_iter()
            .map(|n| ("law", n)),
    );

    let text = python_tests(
        &args.module,
        &source_rel,
        &serde_json::to_string(&ir).unwrap_or_default(),
        &relative_path(&out_dir, root),
        &targets,
        loaded.config.cases,
        loaded.config.timeout_ms,
    );
    let file = out_dir.join(format!("test_writ_{}.py", args.module));
    if let Err(e) = std::fs::write(&file, &text) {
        eprintln!("writ compile: cannot write {}: {e}", file.display());
        return 2;
    }
    let has_python = loaded
        .project
        .binds(&args.module)
        .iter()
        .any(|b| b.lang == writ_syntax::ast::BindLang::Python);
    if ctx.json {
        let doc = json!({
            "writ": WRIT_VERSION, "command": "compile", "ok": true, "module": args.module,
            "file": file.display().to_string(), "tests": targets.len(), "python_bind": has_python,
        });
        println!("{}", serde_json::to_string_pretty(&doc).unwrap_or_default());
    } else {
        println!(
            "wrote {} ({} test(s)). Run it with PYTHONPATH=<writ>/runtimes/python/src pytest {}",
            file.display(),
            targets.len(),
            file.display()
        );
        if !has_python {
            println!(
                "note: the contract has no `bind python`; set WRIT_IMPL=<file> to say what to test"
            );
        }
    }
    0
}

/// `to` relative to the directory `from`, with `/` separators; absolute when there is no common
/// root (different drives).
pub fn relative_path(from: &Path, to: &Path) -> String {
    let from: Vec<Component> = from.components().collect();
    let to_c: Vec<Component> = to.components().collect();
    let common = from.iter().zip(&to_c).take_while(|(a, b)| a == b).count();
    if common == 0 {
        return to.display().to_string();
    }
    let mut parts: Vec<String> = vec!["..".to_string(); from.len() - common];
    parts.extend(
        to_c[common..]
            .iter()
            .map(|c| c.as_os_str().to_string_lossy().into_owned()),
    );
    if parts.is_empty() {
        ".".to_string()
    } else {
        parts.join("/")
    }
}

fn py_string(s: &str) -> String {
    // A JSON string literal is a valid Python string literal for the characters serde_json emits.
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
}

/// The generated test module. Pure and deterministic.
pub fn python_tests(
    module: &str,
    source: &str,
    ir_json: &str,
    root_rel: &str,
    targets: &[(&str, String)],
    cases: u32,
    timeout_ms: u32,
) -> String {
    let list: Vec<String> = targets
        .iter()
        .map(|(kind, name)| format!("    ({}, {}),", py_string(kind), py_string(name)))
        .collect();
    format!(
        r#""""Property tests for the contract {source}, generated by `writ compile {module}`.

Do not edit; regenerate with `writ compile {module} --lang python --out <dir>`. Each test
generates inputs from the contract and fails with the violations `writ verify` would report.
The sealed contract and `writ verify` stay the authority.

Needs `writ_runtime` on the path (PYTHONPATH=<writ>/runtimes/python/src) and hypothesis.
Environment: WRIT_SEED (default 0), WRIT_CASES (default {cases}), WRIT_TIMEOUT_MS (default
{timeout_ms}), WRIT_IMPL (verify this file instead of the contract's bind).
"""
import json
import os
import pathlib

import pytest
from writ_runtime import api

ROOT = (pathlib.Path(__file__).resolve().parent / {root}).resolve()
IR_JSON = {ir}
IR = json.loads(IR_JSON)
SEED = int(os.environ.get("WRIT_SEED", "0"))
CASES = int(os.environ.get("WRIT_CASES", "{cases}"))
TIMEOUT_MS = int(os.environ.get("WRIT_TIMEOUT_MS", "{timeout_ms}"))
IMPL = os.environ.get("WRIT_IMPL") or None

TARGETS = [
{targets}
]


def _problems(report):
    lines = []
    for error in report.get("errors", []):
        lines.append("%s: %s" % (error.get("code"), error.get("message")))
    for entry in report.get("functions", []) + report.get("laws", []):
        if entry.get("status") == "pass":
            continue
        for v in entry.get("violations", []):
            lines.append("%s in %s" % (v.get("code"), entry.get("name")))
            clause = v.get("clause")
            if clause:
                lines.append("  contract line %s, %s: %s" % (clause.get("line"), clause.get("kind"), clause.get("text")))
            if v.get("message"):
                lines.append("  " + v["message"])
            if v.get("call"):
                lines.append("  call: " + v["call"])
            observed = v.get("observed") or {{}}
            for key in ("result", "raised"):
                if observed.get(key) not in (None, ""):
                    lines.append("  %s: %s" % (key, observed[key]))
            for call in observed.get("port_calls") or []:
                lines.append("  port call: " + call)
            for key, value in (v.get("detail") or {{}}).items():
                lines.append("  %s: %s" % (key, value))
            for step in v.get("trace") or []:
                lines.append("  %s:%s  %s" % (step.get("file"), step.get("line"), step.get("code")))
        if entry.get("status") != "pass" and not entry.get("violations"):
            lines.append("%s: %s" % (entry.get("name"), entry.get("status")))
    return lines


@pytest.mark.parametrize(("kind", "name"), TARGETS, ids=[name for _, name in TARGETS])
def test_contract(kind, name):
    report = api.verify(
        IR, str(ROOT), impl=IMPL, seed=SEED, cases=CASES, timeout_ms=TIMEOUT_MS, only=[name]
    )
    problems = _problems(report)
    assert not problems, "\n" + "\n".join(problems)
"#,
        source = source,
        module = module,
        cases = cases,
        timeout_ms = timeout_ms,
        root = py_string(root_rel),
        ir = py_string(ir_json),
        targets = list.join("\n"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_paths() {
        assert_eq!(relative_path(Path::new("/p/tests"), Path::new("/p")), "..");
        assert_eq!(relative_path(Path::new("/p"), Path::new("/p")), ".");
        assert_eq!(
            relative_path(Path::new("/p/a/b"), Path::new("/p/c")),
            "../../c"
        );
        assert_eq!(relative_path(Path::new("/p"), Path::new("/p/x/y")), "x/y");
    }

    #[test]
    fn generated_module_embeds_the_ir_and_every_target() {
        let text = python_tests(
            "demo",
            "contracts/demo.writ",
            r#"{"module":"demo","s":"a\"b"}"#,
            "..",
            &[("fn", "pay".into()), ("law", "ok".into())],
            200,
            1000,
        );
        assert!(
            text.contains(r#"IR_JSON = "{\"module\":\"demo\",\"s\":\"a\\\"b\"}""#),
            "{text}"
        );
        assert!(text.contains("    (\"fn\", \"pay\"),\n    (\"law\", \"ok\"),"));
        assert!(
            text.contains("ROOT = (pathlib.Path(__file__).resolve().parent / \"..\").resolve()")
        );
        assert!(text.contains("api.verify("));
    }
}
