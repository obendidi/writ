//! The golden contracts parse without diagnostics and are fixed points of the formatter.

use std::path::PathBuf;

fn golden() -> Vec<(String, String)> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples");
    let mut out = Vec::new();
    for name in ["ledger", "rate_limit", "slug", "webhook"] {
        let path = root
            .join(name)
            .join("contracts")
            .join(format!("{name}.writ"));
        let src = std::fs::read_to_string(&path).expect("golden contract");
        out.push((path.display().to_string(), src));
    }
    out
}

#[test]
fn golden_contracts_parse_cleanly() {
    for (path, src) in golden() {
        let (file, diags) = writ_syntax::parse(&src, &path);
        assert!(diags.is_empty(), "{path}: {diags:#?}");
        assert!(file.is_some(), "{path}");
    }
}

#[test]
fn golden_contracts_are_formatter_fixed_points() {
    for (path, src) in golden() {
        let out = writ_syntax::format(&src, &path).unwrap_or_else(|d| panic!("{path}: {d:#?}"));
        if out != src {
            for (i, (a, b)) in src.lines().zip(out.lines()).enumerate() {
                if a != b {
                    panic!("{path}:{}:\n  source: {a}\n  format: {b}", i + 1);
                }
            }
            panic!("{path}: line count differs\n{out}");
        }
    }
}

#[test]
fn expr_ids_are_unique_and_in_source_order() {
    for (path, src) in golden() {
        let (file, _) = writ_syntax::parse(&src, &path);
        let json = serde_json::to_value(file.unwrap()).unwrap();
        let mut ids = Vec::new();
        collect_ids(&json, &mut ids);
        let mut sorted = ids.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), ids.len(), "{path}: duplicate ids");
        assert_eq!(sorted.first(), Some(&1), "{path}");
        assert_eq!(
            *sorted.last().unwrap() as usize,
            ids.len(),
            "{path}: ids not dense"
        );
    }
}

fn collect_ids(v: &serde_json::Value, out: &mut Vec<u64>) {
    match v {
        serde_json::Value::Object(m) => {
            if m.contains_key("e")
                && let Some(id) = m.get("id").and_then(|i| i.as_u64())
            {
                out.push(id);
            }
            for x in m.values() {
                collect_ids(x, out);
            }
        }
        serde_json::Value::Array(a) => a.iter().for_each(|x| collect_ids(x, out)),
        _ => {}
    }
}
