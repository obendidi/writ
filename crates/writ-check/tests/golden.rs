//! The golden contracts check without diagnostics and their IR matches the committed snapshots
//! (`examples/<name>/contracts/<name>.ir.json`, runtime fixtures). Set `WRIT_UPDATE_SNAPSHOTS=1` to
//! rewrite the snapshots after an intended IR change.

use std::path::PathBuf;

const EXAMPLES: [&str; 4] = ["ledger", "rate_limit", "slug", "webhook"];

fn example_root(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples")
        .join(name)
        .canonicalize()
        .expect("example directory")
}

#[test]
fn golden_contracts_check_clean() {
    for name in EXAMPLES {
        let config = writ_check::load_config(&example_root(name)).expect("writ.toml");
        let (project, diags) = writ_check::check_project(&config);
        assert!(diags.is_empty(), "{name}: {diags:#?}");
        assert_eq!(project.modules(), vec![name.to_string()]);
        assert!(project.is_clean(name));
    }
}

#[test]
fn golden_ir_matches_snapshots() {
    let update = std::env::var_os("WRIT_UPDATE_SNAPSHOTS").is_some();
    for name in EXAMPLES {
        let root = example_root(name);
        let config = writ_check::load_config(&root).expect("writ.toml");
        let (project, _) = writ_check::check_project(&config);
        let ir = writ_check::emit_ir(&project, name);
        let path = root.join("contracts").join(format!("{name}.ir.json"));
        let mut text = serde_json::to_string_pretty(&ir).unwrap();
        text.push('\n');
        if update {
            std::fs::write(&path, &text).unwrap();
            continue;
        }
        let committed = std::fs::read_to_string(&path).expect("snapshot");
        assert!(
            committed == text,
            "{name}: IR differs from {}; rerun with WRIT_UPDATE_SNAPSHOTS=1 if the change is intended",
            path.display()
        );
    }
}

#[test]
fn ir_has_the_protocol_layout() {
    let root = example_root("ledger");
    let config = writ_check::load_config(&root).unwrap();
    let (project, _) = writ_check::check_project(&config);
    let ir = writ_check::emit_ir(&project, "ledger");
    assert_eq!(ir["writ_ir"], 1);
    assert_eq!(ir["module"], "ledger");
    assert_eq!(ir["source"]["path"], "contracts/ledger.writ");
    assert_eq!(ir["source"]["sha256"].as_str().unwrap().len(), 64);
    assert_eq!(ir["binds"][1]["naming"], "camel");
    assert_eq!(ir["variants"]["Insufficient"], "LedgerError");
    assert_eq!(ir["origins"]["Transfer"], "ledger");
    assert!(ir["types"]["Transfer"]["body"]["kind"] == "record");
    assert!(ir["fns"]["apply_batch"]["effects"][0]["name"] == "events");
    let rest = &ir["fns"]["apply_batch"]["ensures"][0]["rest"][0];
    assert_eq!(rest[0], "eq");
    assert_eq!(rest[1]["e"], "call");
    assert_eq!(project.functions("ledger"), vec!["apply_batch".to_string()]);
    assert_eq!(project.laws("slug_missing"), Vec::<String>::new());
}

#[test]
fn imported_names_appear_with_their_origin() {
    let root = PathBuf::from("/project");
    let money = "writ money\n\ntype Cents = int where it >= 0\n\nenum MoneyError:\n    Negative\n";
    let shop = "writ shop\nuse money.{Cents, MoneyError}\n\nfn total(xs: list[Cents]) -> Cents:\n    raises:\n        Negative\n    ensures:\n        result == sum(xs)\n";
    let (project, diags) = writ_check::check_sources(
        &root,
        vec![
            (root.join("contracts/money.writ"), money.to_string()),
            (root.join("contracts/shop.writ"), shop.to_string()),
        ],
    );
    assert!(diags.is_empty(), "{diags:#?}");
    let ir = writ_check::emit_ir(&project, "shop");
    assert_eq!(ir["origins"]["Cents"], "money");
    assert_eq!(ir["origins"]["Negative"], "money");
    assert_eq!(ir["variants"]["Negative"], "MoneyError");
    assert!(ir["types"]["Cents"].is_object());
    assert!(ir["enums"]["MoneyError"].is_object());
    assert!(ir["fns"]["total"].is_object());
    assert_eq!(ir["source"]["path"], "contracts/shop.writ");
}
