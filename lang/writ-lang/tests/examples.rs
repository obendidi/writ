use std::fs;
use std::path::Path;

fn pair(name: &str) -> (String, String) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let wr = fs::read_to_string(root.join(format!("../examples/{name}.wr"))).unwrap();
    let contract =
        fs::read_to_string(root.join(format!("../../examples/{name}/contracts/{name}.writ")))
            .unwrap();
    (wr, contract)
}

#[test]
fn golden_examples_pass() {
    for name in ["slug", "ledger", "webhook", "rate_limit"] {
        let (wr, contract) = pair(name);
        let diags = writ_lang::check_sources(
            &format!("{name}.wr"),
            &wr,
            &format!("{name}.writ"),
            &contract,
        );
        if let Some(diag) = diags.first() {
            panic!("{name}: {diag}");
        }
        writ_lang::run_examples(
            &format!("{name}.wr"),
            &wr,
            &format!("{name}.writ"),
            &contract,
        )
        .unwrap_or_else(|errs| panic!("{name}: {}", errs.join("\n")));
    }
}
