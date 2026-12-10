//! End-to-end behavior of `writ check`, `writ fmt`, `writ ir`, and `writ explain`.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn writ(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_writ"))
        .args(args)
        .current_dir(dir)
        .output()
        .expect("run writ")
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn examples() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples")
        .canonicalize()
        .unwrap()
}

/// A fresh project directory holding the given contracts.
fn project(name: &str, contracts: &[(&str, &str)]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("writ-frontend-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("contracts")).unwrap();
    std::fs::write(dir.join("writ.toml"), "[writ]\ncontracts = \"contracts\"\n").unwrap();
    for (file, text) in contracts {
        std::fs::write(dir.join("contracts").join(file), text).unwrap();
    }
    dir.canonicalize().unwrap()
}

#[test]
fn check_passes_on_golden_examples() {
    for name in ["ledger", "rate_limit", "slug", "webhook"] {
        let o = writ(&examples().join(name), &["check"]);
        assert!(o.status.success(), "{name}: {}", stdout(&o));
        assert_eq!(stdout(&o), "checked 1 contract(s): ok\n");
    }
}

#[test]
fn check_reports_human_and_json_diagnostics() {
    let dir = project(
        "check",
        &[(
            "m.writ",
            "writ m\n\ndef half(x: int) -> int:\n    return x / 2\n",
        )],
    );
    let o = writ(&dir, &["check"]);
    assert_eq!(o.status.code(), Some(1));
    let text = stdout(&o);
    assert!(text.starts_with("contracts/m.writ:4:12 E_TYPE "), "{text}");
    assert!(
        text.contains("\n    fix: `/` divides floats only; use `//` for integer division\n"),
        "{text}"
    );

    let o = writ(&dir, &["check", "--json"]);
    assert_eq!(o.status.code(), Some(1));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v[0]["code"], "E_TYPE");
    assert_eq!(v[0]["file"], "contracts/m.writ");
    assert_eq!(v[0]["severity"], "error");
    assert_eq!(
        (v[0]["line"].as_u64(), v[0]["col"].as_u64()),
        (Some(4), Some(12))
    );
    assert!(v[0]["fix"].is_string());
}

#[test]
fn check_reports_a_contract_nested_under_the_contracts_directory() {
    let dir = project("nested", &[("m.writ", "writ m\n\ntype A = int\n")]);
    std::fs::create_dir_all(dir.join("contracts/text")).unwrap();
    std::fs::write(dir.join("contracts/text/extra.writ"), "writ extra\n").unwrap();
    let o = writ(&dir, &["check"]);
    assert_eq!(o.status.code(), Some(1));
    let text = stdout(&o);
    assert!(text.contains("E_CONTRACT_NESTED"), "{text}");
    assert!(
        text.contains("contracts/text/extra.writ is below the contracts directory"),
        "{text}"
    );
    let o = writ(&dir, &["check", "--json"]);
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert!(
        v.as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "E_CONTRACT_NESTED")
    );
}

#[test]
fn check_filters_by_path() {
    let dir = project(
        "paths",
        &[
            ("a.writ", "writ a\n\ntype A = int where it > \"x\"\n"),
            ("b.writ", "writ b\n\ntype B = int\n"),
        ],
    );
    let o = writ(&dir, &["check", "contracts/b.writ"]);
    assert!(o.status.success(), "{}", stdout(&o));
    let o = writ(&dir, &["check", "contracts/a.writ"]);
    assert_eq!(o.status.code(), Some(1));
}

#[test]
fn fmt_check_then_rewrite() {
    let messy = "writ m\ntype A=int\nfn f(x:int)->int:\n    ensures:\n        result>x\n    requires:\n        x>0\n";
    let dir = project("fmt", &[("m.writ", messy)]);
    let o = writ(&dir, &["fmt", "--check"]);
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(stdout(&o), "would reformat: contracts/m.writ\n");
    assert_eq!(
        std::fs::read_to_string(dir.join("contracts/m.writ")).unwrap(),
        messy
    );

    let o = writ(&dir, &["fmt"]);
    assert!(o.status.success());
    assert_eq!(
        std::fs::read_to_string(dir.join("contracts/m.writ")).unwrap(),
        "writ m\n\ntype A = int\n\nfn f(x: int) -> int:\n    requires:\n        x > 0\n    ensures:\n        result > x\n"
    );
    let o = writ(&dir, &["fmt", "--check", "contracts/m.writ"]);
    assert!(o.status.success(), "{}", stdout(&o));
    let o = writ(&dir, &["check"]);
    assert!(o.status.success(), "{}", stdout(&o));
}

#[test]
fn fmt_reports_syntax_errors() {
    let dir = project("fmt-bad", &[("m.writ", "writ m\n\ntype A = int where (\n")]);
    let o = writ(&dir, &["fmt"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(stdout(&o).contains("E_SYNTAX"), "{}", stdout(&o));
}

#[test]
fn ir_prints_the_snapshot() {
    let root = examples().join("slug");
    let o = writ(&root, &["ir", "slug"]);
    assert!(o.status.success());
    let snapshot = std::fs::read_to_string(root.join("contracts/slug.ir.json")).unwrap();
    assert_eq!(stdout(&o), snapshot);
}

#[test]
fn ir_refuses_contracts_with_errors_and_unknown_modules() {
    let dir = project(
        "ir",
        &[("m.writ", "writ m\n\ntype A = int where it > \"x\"\n")],
    );
    let o = writ(&dir, &["ir", "m"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(stdout(&o).contains("E_TYPE"));
    let o = writ(&dir, &["ir", "n"]);
    assert_eq!(o.status.code(), Some(2));
    let out = dir.join("m.ir.json");
    let dir2 = project("ir-ok", &[("m.writ", "writ m\n\ntype A = int\n")]);
    let o = writ(&dir2, &["ir", "m", "--out", out.to_str().unwrap()]);
    assert!(o.status.success());
    let v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap();
    assert_eq!(v["writ_ir"], 1);
}

#[test]
fn explain_documents_codes() {
    let o = writ(&examples(), &["explain", "E_CLAUSE_ORDER"]);
    assert!(o.status.success());
    assert!(stdout(&o).starts_with("E_CLAUSE_ORDER: Clauses are out of order."));
    let o = writ(&examples(), &["explain", "V_ENSURES", "--json"]);
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["code"], "V_ENSURES");
    let o = writ(&examples(), &["explain"]);
    assert!(stdout(&o).lines().count() > 60);
    let o = writ(&examples(), &["explain", "E_NOPE"]);
    assert_eq!(o.status.code(), Some(2));
}

#[test]
fn missing_project_is_a_config_error() {
    let dir = std::env::temp_dir().join(format!("writ-frontend-{}-none", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let o = writ(&dir, &["check", "--root", dir.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(2));
    assert!(stdout(&o).contains("E_CONFIG"));
}
