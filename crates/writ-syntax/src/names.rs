//! Reserved words, builtin names, and naming conventions shared by the parser and the checker.

/// Words that can never be used as names.
pub const KEYWORDS: &[&str] = &[
    "writ",
    "bind",
    "use",
    "type",
    "enum",
    "port",
    "state",
    "fn",
    "def",
    "law",
    "forall",
    "effects",
    "requires",
    "raises",
    "when",
    "ensures",
    "on",
    "raise",
    "examples",
    "where",
    "and",
    "or",
    "not",
    "in",
    "is",
    "implies",
    "if",
    "else",
    "for",
    "mut",
    "return",
    "true",
    "false",
    "none",
    "camelcase",
    "python",
    "typescript",
];

/// A keyword only where it starts a declaration (`audit port`); usable as a name elsewhere.
pub const SOFT_KEYWORDS: &[&str] = &["audit"];

/// Names with a fixed meaning in some clauses; they cannot be declared.
pub const SPECIAL_NAMES: &[&str] = &["it", "result", "error", "prev", "old"];

/// Builtin functions.
pub const BUILTINS: &[&str] = &[
    "len",
    "sum",
    "min",
    "max",
    "abs",
    "all",
    "any",
    "sorted",
    "reversed",
    "list",
    "set",
    "range",
    "enumerate",
    "zip",
    "count",
    "unique",
    "is_sorted",
    "fold",
    "scan",
];

/// Builtin type names.
pub const BUILTIN_TYPES: &[&str] = &["int", "float", "str", "bool", "none", "list", "set", "map"];

pub fn is_keyword(w: &str) -> bool {
    KEYWORDS.contains(&w)
}

pub fn is_special(w: &str) -> bool {
    SPECIAL_NAMES.contains(&w)
}

pub fn is_builtin(w: &str) -> bool {
    BUILTINS.contains(&w)
}

/// `snake_case`: a lowercase letter, then lowercase letters, digits, and single underscores.
pub fn is_snake(w: &str) -> bool {
    let b = w.as_bytes();
    !b.is_empty()
        && b[0].is_ascii_lowercase()
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_')
        && !w.contains("__")
        && !w.ends_with('_')
}

/// `UpperCamelCase`: an uppercase letter, then letters and digits.
pub fn is_upper_camel(w: &str) -> bool {
    let b = w.as_bytes();
    !b.is_empty() && b[0].is_ascii_uppercase() && b.iter().all(|c| c.is_ascii_alphanumeric())
}

/// `UPPER_SNAKE_CASE`: an uppercase letter, then uppercase letters, digits, and single underscores.
pub fn is_upper_snake(w: &str) -> bool {
    let b = w.as_bytes();
    !b.is_empty()
        && b[0].is_ascii_uppercase()
        && b.iter()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == b'_')
        && !w.contains("__")
        && !w.ends_with('_')
}

/// Variant names: `UpperCamelCase` or `UPPER_SNAKE_CASE` (existing error codes such as
/// `UNKNOWN_COUPON` keep their spelling).
pub fn is_variant_case(w: &str) -> bool {
    is_upper_camel(w) || is_upper_snake(w)
}

/// Split a name into lowercase words at underscores and case changes.
fn words(w: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = w.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if c == '_' {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            continue;
        }
        let boundary = c.is_ascii_uppercase()
            && !cur.is_empty()
            && (chars[i - 1].is_ascii_lowercase()
                || chars[i - 1].is_ascii_digit()
                || chars.get(i + 1).is_some_and(|n| n.is_ascii_lowercase()));
        if boundary {
            out.push(std::mem::take(&mut cur));
        }
        cur.push(c.to_ascii_lowercase());
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

pub fn to_snake(w: &str) -> String {
    let s = words(w).join("_");
    if s.is_empty() || !s.as_bytes()[0].is_ascii_lowercase() {
        format!("x_{s}")
    } else {
        s
    }
}

pub fn to_upper_camel(w: &str) -> String {
    let s: String = words(w)
        .iter()
        .map(|p| {
            let mut cs = p.chars();
            match cs.next() {
                Some(f) => f.to_ascii_uppercase().to_string() + cs.as_str(),
                None => String::new(),
            }
        })
        .collect();
    if s.is_empty() || !s.as_bytes()[0].is_ascii_uppercase() {
        format!("X{s}")
    } else {
        s
    }
}

pub fn to_upper_snake(w: &str) -> String {
    let s = words(w).join("_").to_ascii_uppercase();
    if s.is_empty() || !s.as_bytes()[0].is_ascii_uppercase() {
        format!("X_{s}")
    } else {
        s
    }
}

/// A non-reserved replacement suggestion for a reserved word used as a name.
pub fn rename_reserved(w: &str) -> String {
    match w {
        "type" => "kind".into(),
        "state" => "status".into(),
        "result" => "res".into(),
        "error" => "err".into(),
        "in" => "inp".into(),
        "it" => "item".into(),
        _ => format!("{w}_value"),
    }
}
