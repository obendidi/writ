//! Every diagnostic code the frontend can emit is documented for `writ explain`, and every code in
//! the language reference is too.

use std::path::PathBuf;

/// String literals that look like diagnostic codes: `"E_..."`, `"W_..."`, `"V_..."`.
fn codes_in(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let b = text.as_bytes();
    for i in 0..b.len().saturating_sub(3) {
        if b[i] == b'"' && matches!(b[i + 1], b'E' | b'W' | b'V') && b[i + 2] == b'_' {
            let rest = &text[i + 1..];
            let end = rest.find('"').unwrap_or(0);
            let code = &rest[..end];
            if code.len() > 2 && code.bytes().all(|c| c.is_ascii_uppercase() || c == b'_') {
                out.push(code.to_string());
            }
        }
    }
    out
}

fn sources() -> Vec<(PathBuf, String)> {
    let crates = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut files: Vec<PathBuf> = Vec::new();
    for dir in ["writ-syntax/src", "writ-check/src"] {
        for e in std::fs::read_dir(crates.join(dir)).unwrap() {
            files.push(e.unwrap().path());
        }
    }
    for f in ["check", "fmt", "ir", "explain"] {
        files.push(crates.join(format!("writ-cli/src/cmd/{f}.rs")));
    }
    files
        .into_iter()
        .filter(|p| p.extension().is_some_and(|x| x == "rs") && !p.ends_with("codes.rs"))
        .map(|p| {
            let t = std::fs::read_to_string(&p).unwrap();
            (p, t)
        })
        .collect()
}

#[test]
fn every_emitted_code_is_documented() {
    for (path, text) in sources() {
        for code in codes_in(&text) {
            assert!(
                writ_syntax::codes::lookup(&code).is_some(),
                "{} emits {code}, which has no entry in writ_syntax::codes::CODES",
                path.display()
            );
        }
    }
}

#[test]
fn every_reference_code_is_documented() {
    let reference = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference.md");
    let text = std::fs::read_to_string(reference).unwrap();
    for word in text.split(|c: char| !(c.is_ascii_uppercase() || c == '_')) {
        let is_code = word.len() > 2
            && matches!(&word[..2], "E_" | "W_" | "V_")
            && word.bytes().all(|c| c.is_ascii_uppercase() || c == b'_')
            && !word.ends_with('_');
        if is_code {
            assert!(
                writ_syntax::codes::lookup(word).is_some(),
                "docs/reference.md mentions {word}, which `writ explain` does not document"
            );
        }
    }
}

#[test]
fn codes_are_unique_and_documented() {
    let mut seen = std::collections::BTreeSet::new();
    for c in writ_syntax::codes::CODES {
        assert!(seen.insert(c.code), "{} is listed twice", c.code);
        assert!(
            !c.summary.is_empty() && !c.detail.is_empty(),
            "{} lacks text",
            c.code
        );
    }
}
