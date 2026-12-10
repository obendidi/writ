//! Canonical formatting: comments survive, clauses and header lines are reordered, spacing and
//! numbers are normalized, the output is a fixed point, and printing never changes meaning.

use serde_json::Value;

fn fmt(src: &str) -> String {
    writ_syntax::format(src, "m.writ").unwrap_or_else(|d| panic!("{d:#?}"))
}

/// The AST as JSON without spans and ids, for meaning-preserving comparisons.
fn shape(src: &str) -> Value {
    let (file, diags) = writ_syntax::parse(src, "m.writ");
    let file = file.unwrap_or_else(|| panic!("{diags:#?}\n{src}"));
    let mut v = serde_json::to_value(file).unwrap();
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

const MESSY: &str = "# header comment
writ m   
use x.{A}
bind python \"src/m.py\"

# leading comment
type   T :
    a :int   # trailing
    b: list[ int ]

    # between fields
    c: int where it>0



fn f(x:int,  t: T)->int:
    ensures:   
        result==x+1   # on ensures
    requires:
        x>=0 and (x<10)
        # end of requires
    examples:
        f(1, T(a=1,b=[],c=2,))==2
# final comment
";

const CANONICAL: &str = "# header comment
writ m
bind python \"src/m.py\"
use x.{A}

# leading comment
type T:
    a: int  # trailing
    b: list[int]
    # between fields
    c: int where it > 0

fn f(x: int, t: T) -> int:
    requires:
        x >= 0 and x < 10
        # end of requires
    ensures:
        result == x + 1  # on ensures
    examples:
        f(1, T(a=1, b=[], c=2)) == 2

# final comment
";

#[test]
fn messy_source_becomes_canonical() {
    let out = fmt(MESSY);
    assert_eq!(out, CANONICAL, "\n--- got ---\n{out}");
    assert_eq!(fmt(&out), out);
    assert_eq!(shape(&out), shape(CANONICAL));
}

#[test]
fn numbers_are_normalized() {
    let src = "writ m\n\ntype A = int where it in {1_0000, 1000, 007, 1.50, 0_1.0, 2.}\n";
    assert_eq!(
        fmt(src),
        "writ m\n\ntype A = int where it in {10_000, 1000, 7, 1.5, 1.0, 2.0}\n"
    );
}

#[test]
fn blank_lines_between_items() {
    let src = "writ m\ntype A = int\n\n\n\ntype B = int\ntype C:\n    x: int\ntype D = int\n";
    assert_eq!(
        fmt(src),
        "writ m\n\ntype A = int\n\ntype B = int\n\ntype C:\n    x: int\n\ntype D = int\n"
    );
}

#[test]
fn comments_inside_brackets_stay_with_the_expression() {
    let src = "writ m\n\ntype A = int where (\n    it > 0  # positive\n    and it < 9\n)\n";
    let want =
        "writ m\n\ntype A = int where (\n        it > 0\n        and it < 9\n)  # positive\n";
    assert_eq!(fmt(src), want);
    assert_eq!(fmt(want), want);
    assert_eq!(shape(src), shape(want));
}

#[test]
fn dedented_block_end_comments_stay_in_the_block() {
    let src = "writ m\n\nfn f(x: int) -> int:\n    ensures:\n        result > x\n        # more later\n\nlaw l:\n    forall x: int\n    x == x\n";
    assert_eq!(fmt(src), src);
}

const EXPRS: &[&str] = &[
    "-2 ** 2",
    "(-2) ** 2",
    "2 ** -1",
    "a ** b ** c",
    "(a ** b) ** c",
    "a - (b - c)",
    "a - b - c",
    "a // b * c % d",
    "-(a + b)",
    "--a",
    "not a and b",
    "not (a and b)",
    "a or b and c",
    "(a or b) and c",
    "a implies b implies c",
    "(a implies b) implies c",
    "a or b implies c",
    "a implies (b or c)",
    "x if c else y if d else z",
    "(x if c else y) if d else z",
    "0 <= x < n",
    "(a == b) == c",
    "a == (b == c)",
    "x not in xs",
    "not x in xs",
    "x is Draft",
    "not x is Draft",
    "(x is Draft) == true",
    "a | b & c",
    "(a | b) & c",
    "[x * 2 for x in xs if x > 0 if x < 9]",
    "{k: v for k, v in m.items()}",
    "{x for x in xs for y in ys}",
    "all(x > 0 for x in xs)",
    "sum([x for x in (a if c else b)])",
    "f\"{a}-{b.c}:{{x}}\"",
    "f\"{ {1: 2}[1]}\"",
    "m[k][1:]",
    "xs[:n]",
    "xs[:]",
    "(1, 2)",
    "()",
    "{}",
    "set()",
    "{1, 2}",
    "\"a\\\"b\\\\c\\n\\u{1F600}\"",
    "Transfer(src=\"a\", dst=\"b\")",
    "(-1).foo",
    "-x.y",
    "(a + b).c",
    "[] + [1]",
];

#[test]
fn printing_preserves_meaning() {
    for e in EXPRS {
        let src = format!("writ m\n\ntype A = int where {e}\n");
        let out = fmt(&src);
        assert_eq!(fmt(&out), out, "not idempotent for {e}");
        assert_eq!(shape(&out), shape(&src), "meaning changed for {e}:\n{out}");
    }
}

#[test]
fn canonical_spelling_of_expressions() {
    let cases = [
        ("a+b*c", "a + b * c"),
        ("( a )", "a"),
        ("[1,2,]", "[1, 2]"),
        ("f( x , y )", "f(x, y)"),
        ("not(a)", "not a"),
        ("- 5", "-5"),
        ("(x)if(c)else(y)", "x if c else y"),
        ("[ x for (k, v) in m.items() ]", "[x for k, v in m.items()]"),
    ];
    for (input, want) in cases {
        let out = fmt(&format!("writ m\n\ntype A = int where {input}\n"));
        assert_eq!(
            out,
            format!("writ m\n\ntype A = int where {want}\n"),
            "for {input}"
        );
    }
}

#[test]
fn parenthesized_line_breaks_are_kept() {
    let src = "writ m\n\ndef f(a: int, b: int, c1: bool, c2: bool, d: int) -> int:\n    return (\n        a if c1 else (\n            b if c2 else d\n        )\n    )\n";
    let out = fmt(src);
    assert_eq!(fmt(&out), out, "not idempotent:\n{out}");
    assert_eq!(shape(&out), shape(src), "meaning changed:\n{out}");
    let lines: Vec<&str> = out.lines().collect();
    assert!(lines.iter().any(|l| l.contains("if c1 else")), "{out}");
    assert!(lines.iter().any(|l| l.contains("if c2 else")), "{out}");
    assert!(
        lines.iter().all(|l| l.len() <= 80),
        "a continuation is still one long line:\n{out}"
    );
}

#[test]
fn reserved_field_names_round_trip() {
    let src = "writ m\n\ntype Event:\n    type: str\n    state: str\n\ndef kind(e: Event) -> str:\n    return Event(type=e.type, state=e.state).type\n";
    let out = fmt(src);
    assert_eq!(fmt(&out), out, "{out}");
    assert_eq!(shape(&out), shape(src), "{out}");
    assert!(
        out.contains("type: str\n") && out.contains("e.type"),
        "{out}"
    );
}

#[test]
fn format_refuses_broken_syntax() {
    let err = writ_syntax::format("writ m\n\ntype A = int where (\n", "m.writ").unwrap_err();
    assert!(err.iter().any(|d| d.code == "E_SYNTAX"));
}

#[test]
fn duplicate_clause_blocks_are_merged_with_their_comments() {
    let src = "writ m\n\nfn f(x: int) -> int:\n    ensures:\n        result > 0\n    # second block\n    ensures:  # merged\n        result > x\n";
    let out = fmt(src);
    assert_eq!(
        out,
        "writ m\n\nfn f(x: int) -> int:\n    ensures:\n        # second block\n        # merged\n        result > 0\n        result > x\n"
    );
    assert_eq!(fmt(&out), out);
}

#[test]
fn upper_snake_variants_round_trip() {
    let src = "writ m\n\nenum CouponError:\n    UNKNOWN_COUPON\n    LIMIT_2(left: int)\n    AlreadyUsed\n";
    assert_eq!(fmt(src), src);
}
