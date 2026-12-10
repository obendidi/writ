use writ_lang::{eval_expression, render};

fn ev(src: &str) -> String {
    match eval_expression(src) {
        Ok(value) => render(&value),
        Err(err) => panic!("{src}: {err}"),
    }
}

#[test]
fn python_floor_div_and_mod() {
    assert_eq!(ev("-7 // 3"), "-3");
    assert_eq!(ev("-7 % 3"), "2");
    assert_eq!(ev("7 // -3"), "-3");
    assert_eq!(ev("7 % -3"), "-2");
    assert_eq!(ev("-7 // -3"), "2");
    assert_eq!(ev("7 // 3"), "2");
}

#[test]
fn chained_compare_and_booleans() {
    assert_eq!(ev("1 < 2 <= 2"), "true");
    assert_eq!(ev("1 < 2 <= 1"), "false");
    assert_eq!(ev("false implies true"), "true");
    assert_eq!(ev("true implies false"), "false");
    assert_eq!(ev("not false"), "true");
    assert_eq!(ev("false and unknown_name"), "false");
    assert_eq!(ev("true or unknown_name"), "true");
}

#[test]
fn collections_and_strings() {
    assert_eq!(ev(r#"{"a": 1} | {"a": 2, "b": 3}"#), r#"{"a": 2, "b": 3}"#);
    assert_eq!(ev("[1, 2] + [3]"), "[1, 2, 3]");
    assert_eq!(ev(r#""ab" + "c""#), r#""abc""#);
    assert_eq!(ev(r#""hello"[1:4]"#), r#""ell""#);
    assert_eq!(ev("[1, 2, 3][-1]"), "3");
    assert_eq!(ev(r#"[x * 2 for x in [1, 2, 3] if x > 1]"#), "[4, 6]");
    assert_eq!(ev(r#"f"n={1 + 2}""#), r#""n=3""#);
    assert_eq!(ev(r#""-ab-".strip("-")"#), r#""ab""#);
    assert_eq!(ev(r#"" ".join(["a", "b"])"#), r#""a b""#);
    assert_eq!(ev(r#"{1, 2} | {2, 3}"#), "{1, 2, 3}");
    assert_eq!(ev("set()"), "set()");
}

#[test]
fn integer_division_is_rejected() {
    let err = eval_expression("1 / 2").unwrap_err();
    let text = err.to_string();
    assert!(text.contains("`/`"), "{text}");
}
