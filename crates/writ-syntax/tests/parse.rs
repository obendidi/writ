//! Parser structure: precedence, associativity, chained comparisons, literals, and errors with
//! positions, expected/found, and fixes.

use serde_json::{Value, json};

/// The expression of `type A = int where <expr>` as JSON without spans and ids.
fn expr(e: &str) -> Value {
    let src = format!("writ m\n\ntype A = int where {e}\n");
    let (file, diags) = writ_syntax::parse(&src, "m.writ");
    let file = file.unwrap_or_else(|| panic!("{diags:#?}"));
    let mut v = serde_json::to_value(&file.items[0]).unwrap()["body"]["ty"]["pred"].take();
    strip(&mut v);
    v
}

fn strip(v: &mut Value) {
    match v {
        Value::Object(m) => {
            m.remove("span");
            m.remove("id");
            for x in m.values_mut() {
                strip(x);
            }
        }
        Value::Array(a) => a.iter_mut().for_each(strip),
        _ => {}
    }
}

fn name(n: &str) -> Value {
    json!({"e": "name", "name": n})
}

fn int(v: &str) -> Value {
    json!({"e": "int", "value": v})
}

#[test]
fn unary_minus_binds_looser_than_power() {
    assert_eq!(
        expr("-2 ** 2"),
        json!({"e": "unary", "op": "neg", "operand": {"e": "binary", "op": "pow", "left": int("2"), "right": int("2")}})
    );
    assert_eq!(expr("-7"), int("-7"));
    assert_eq!(
        expr("2 ** -1"),
        json!({"e": "binary", "op": "pow", "left": int("2"), "right": int("-1")})
    );
}

#[test]
fn implies_is_right_associative_and_loosest_after_if() {
    assert_eq!(
        expr("a implies b implies c"),
        json!({"e": "binary", "op": "implies", "left": name("a"),
               "right": {"e": "binary", "op": "implies", "left": name("b"), "right": name("c")}})
    );
    assert_eq!(expr("a or b implies c")["left"]["op"], json!("or"));
}

#[test]
fn comparisons_chain() {
    assert_eq!(
        expr("0 <= x < n"),
        json!({"e": "compare", "first": int("0"), "rest": [["le", name("x")], ["lt", name("n")]]})
    );
    assert_eq!(expr("x not in xs")["rest"][0][0], json!("not_in"));
    assert_eq!(expr("not x in xs")["e"], json!("unary"));
}

#[test]
fn is_tests_a_variant() {
    assert_eq!(
        expr("e is Shipped"),
        json!({"e": "is", "operand": name("e"), "variant": {"name": "Shipped"}})
    );
}

#[test]
fn generator_argument_and_keyword_arguments() {
    let g = expr("all(x > 0 for x in xs)");
    assert_eq!(g["args"][0]["value"]["kind"], json!("gen"));
    let r = expr("T(a=1, b=\"x\")");
    assert_eq!(r["args"][0]["name"]["name"], json!("a"));
    assert_eq!(r["args"][1]["value"], json!({"e": "str", "value": "x"}));
}

#[test]
fn literals() {
    assert_eq!(expr("{}"), json!({"e": "map", "entries": []}));
    assert_eq!(expr("{1}")["e"], json!("set"));
    assert_eq!(expr("()"), json!({"e": "tuple", "items": []}));
    assert_eq!(expr("1_000_000"), int("1000000"));
    assert_eq!(expr("0.25"), json!({"e": "float", "value": 0.25}));
    assert_eq!(
        expr("f\"TX:{t.src}{{\""),
        json!({"e": "f_str", "parts": [
            {"p": "lit", "text": "TX:"},
            {"p": "expr", "expr": {"e": "attr", "obj": name("t"), "name": {"name": "src"}}},
            {"p": "lit", "text": "{"}
        ]})
    );
    assert_eq!(
        expr("\"\\u{1F600}\\t\""),
        json!({"e": "str", "value": "\u{1F600}\t"})
    );
}

#[test]
fn slices_and_conditionals() {
    assert_eq!(expr("xs[1:]")["e"], json!("slice"));
    assert_eq!(expr("xs[1:]")["hi"], Value::Null);
    let c = expr("a if c else b");
    assert_eq!(c["cond"], name("c"));
    assert_eq!(c["then"], name("a"));
}

#[test]
fn implicit_line_joining_inside_brackets() {
    let src = "writ m\n\ntype A = int where it in [\n    1,\n    2,\n]\n";
    let (file, diags) = writ_syntax::parse(src, "m.writ");
    assert!(diags.is_empty(), "{diags:#?}");
    assert!(file.is_some());
}

fn first_error(src: &str) -> writ_syntax::diag::Diagnostic {
    let (_, diags) = writ_syntax::parse(src, "m.writ");
    diags.into_iter().find(|d| d.is_error()).expect("an error")
}

#[test]
fn errors_carry_position_expected_found_and_fix() {
    let d = first_error("writ m\n\ntype A = int where it = 3\n");
    assert_eq!((d.code.as_str(), d.line, d.col), ("E_SYNTAX", 3, 23));
    assert_eq!(d.found.as_deref(), Some("`=`"));
    assert_eq!(d.fix.as_deref(), Some("use `==` to compare values"));

    let d = first_error(
        "writ m\n\nfn f(x: int) -> int:\n    ensures:\n        result > 0\n    requires:\n        x > 0\n",
    );
    assert_eq!((d.code.as_str(), d.line, d.col), ("E_CLAUSE_ORDER", 6, 5));
    assert_eq!(
        d.fix.as_deref(),
        Some(
            "move the `requires:` block (line 6) above the `ensures:` block (line 4), or run `writ fmt`"
        )
    );

    let d = first_error("writ m\n\nfn f(x: int) -> int:\n    ensure:\n        x > 0\n");
    assert_eq!(d.fix.as_deref(), Some("did you mean `ensures:`?"));

    let d = first_error("writ m\n\nstruct A:\n    x: int\n");
    assert_eq!(d.fix.as_deref(), Some("declare records with `type Name:`"));
}

#[test]
fn soft_errors_keep_the_ast() {
    let (file, diags) = writ_syntax::parse(
        "writ m\n\nfn f(x: int) -> int:\n    ensures:\n        result > 0\n    requires:\n        x > 0\n",
        "m.writ",
    );
    assert_eq!(diags.len(), 1);
    let file = file.expect("clause order keeps the AST");
    let writ_syntax::ast::Item::Fn(f) = &file.items[0] else {
        panic!()
    };
    assert_eq!((f.requires.len(), f.ensures.len()), (1, 1));
}

#[test]
fn recovery_reports_errors_in_several_items() {
    let (file, diags) = writ_syntax::parse(
        "writ m\n\ntype A = int where it >\n\ntype B = [int]\n\nfn f(x: int) -> int:\n    ensures:\n        result >\n",
        "m.writ",
    );
    assert!(file.is_none());
    let lines: Vec<u32> = diags.iter().map(|d| d.line).collect();
    assert!(
        lines.contains(&3) && lines.contains(&5) && lines.contains(&9),
        "{diags:#?}"
    );
}
