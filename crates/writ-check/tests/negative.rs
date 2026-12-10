//! Malformed and ill-typed contracts: each must report its stable code at the right line, and
//! nothing else.

use std::path::{Path, PathBuf};

use writ_syntax::diag::Diagnostic;

fn check(files: &[(&str, &[&str])]) -> Vec<Diagnostic> {
    let root = PathBuf::from("/nonexistent-writ-project");
    let sources = files
        .iter()
        .map(|(name, lines)| {
            let mut text = lines.join("\n");
            text.push('\n');
            (root.join("contracts").join(format!("{name}.writ")), text)
        })
        .collect();
    writ_check::check_sources(&root, sources).1
}

fn expect(code: &str, line: u32, lines: &[&str]) {
    let diags = check(&[("m", lines)]);
    expect_in(code, line, "m.writ", &diags, lines);
}

fn expect_in(code: &str, line: u32, file: &str, diags: &[Diagnostic], lines: &[&str]) {
    let hit = diags
        .iter()
        .any(|d| d.code == code && d.line == line && Path::new(&d.file).ends_with(file));
    let summary: Vec<String> = diags
        .iter()
        .map(|d| format!("{}:{}:{} {} {}", d.file, d.line, d.col, d.code, d.message))
        .collect();
    assert!(
        hit,
        "expected {code} at {file}:{line}\nsource:\n{}\ngot:\n{}",
        lines.join("\n"),
        summary.join("\n")
    );
    let others: Vec<&String> = diags
        .iter()
        .zip(&summary)
        .filter(|(d, _)| d.code != code && d.is_error())
        .map(|(_, s)| s)
        .collect();
    assert!(
        others.is_empty(),
        "unexpected extra diagnostics for {code}:\n{others:#?}"
    );
    for d in diags.iter().filter(|d| d.code == code) {
        assert!(d.fix.is_some(), "{code} has no fix: {}", d.message);
    }
}

// ---- syntax -------------------------------------------------------------------------------

#[test]
fn tab_in_indentation() {
    expect("E_TAB", 4, &["writ m", "", "type A:", "\tx: int"]);
}

#[test]
fn indentation_not_multiple_of_four() {
    expect("E_INDENT", 4, &["writ m", "", "type A:", "   x: int"]);
}

#[test]
fn unexpected_top_level_indentation() {
    expect("E_INDENT", 3, &["writ m", "", "    type A = int"]);
}

#[test]
fn unterminated_string() {
    expect(
        "E_STRING",
        3,
        &["writ m", "", "type A = str where it != \"abc"],
    );
}

#[test]
fn single_quoted_string() {
    expect(
        "E_STRING",
        3,
        &["writ m", "", "type A = str where it != 'a'"],
    );
}

#[test]
fn unknown_escape() {
    expect(
        "E_STRING",
        3,
        &["writ m", "", "type A = str where it != \"a\\qb\""],
    );
}

#[test]
fn hex_literal() {
    expect(
        "E_NUMBER",
        3,
        &["writ m", "", "type A = int where it > 0x10"],
    );
}

#[test]
fn leading_zero_literal() {
    expect(
        "E_NUMBER",
        3,
        &["writ m", "", "type A = int where it > 007"],
    );
}

#[test]
fn stray_character() {
    expect("E_CHAR", 3, &["writ m", "", "type A = int where it > $"]);
}

#[test]
fn missing_header() {
    expect("E_HEADER", 1, &["type A = int"]);
}

#[test]
fn bind_after_items() {
    expect(
        "E_HEADER_ORDER",
        4,
        &["writ m", "", "type A = int", "bind python \"src/m.py\""],
    );
}

#[test]
fn clauses_out_of_order() {
    expect(
        "E_CLAUSE_ORDER",
        6,
        &[
            "writ m",
            "",
            "fn f(x: int) -> int:",
            "    ensures:",
            "        result >= 0",
            "    requires:",
            "        x >= 0",
        ],
    );
}

#[test]
fn record_invariant_not_last() {
    expect(
        "E_CLAUSE_ORDER",
        6,
        &[
            "writ m",
            "",
            "type A:",
            "    x: int",
            "    where it.x > 0",
            "    y: int",
        ],
    );
}

#[test]
fn duplicate_clause() {
    expect(
        "E_CLAUSE_DUPLICATE",
        6,
        &[
            "writ m",
            "",
            "fn f(x: int) -> int:",
            "    ensures:",
            "        result >= 0",
            "    ensures:",
            "        result >= x",
        ],
    );
}

#[test]
fn reserved_word_as_parameter() {
    expect("E_RESERVED", 3, &["writ m", "", "fn f(type: int) -> int"]);
}

#[test]
fn reserved_words_are_field_names() {
    let diags = check(&[(
        "m",
        &[
            "writ m",
            "",
            "type Event:",
            "    type: str",
            "    on: bool",
            "",
            "type HoldRecord:",
            "    sku: str",
            "    qty: int",
            "    expires_at: int",
            "    state: str",
            "",
            "type ChargeResult:",
            "    charged: bool",
            "    account: str",
            "    cents: int",
            "",
            "type StoredCharge:",
            "    fingerprint: str",
            "    stored_at: int",
            "    result: ChargeResult",
            "",
            "enum Outcome:",
            "    Bad(error: str)",
            "    Ok(result: int)",
            "",
            "port Store:",
            "    state entries: map[str, StoredCharge]",
            "    fn get(key: str) -> StoredCharge?:",
            "        return entries.get(key)",
            "",
            "def kind(e: Event) -> str:",
            "    return e.type",
            "",
            "fn confirm(s: Store, key: str) -> ChargeResult:",
            "    effects: s",
            "    ensures:",
            "        result == s.entries[key].result",
            "        s.entries[key].result.charged",
            "    examples:",
            "        confirm(\"k\") == ChargeResult(charged=true, account=\"acme\", cents=100)",
            "",
            "fn tag(e: Event) -> Event:",
            "    ensures:",
            "        result.type == e.type",
            "        result.on == e.on",
            "    examples:",
            "        tag(Event(type=\"note\", on=true)).type == \"note\"",
            "",
            "fn fail(x: int) -> int:",
            "    raises:",
            "        Bad",
            "    on raise:",
            "        error is Bad implies error.error == \"x\"",
            "",
            "fn held(h: HoldRecord) -> bool:",
            "    ensures:",
            "        result == (h.state == \"held\")",
            "    examples:",
            "        held(HoldRecord(sku=\"pen\", qty=1, expires_at=5, state=\"held\"))",
        ],
    )]);
    assert!(diags.is_empty(), "{diags:#?}");
}

#[test]
fn special_name_as_parameter() {
    expect("E_RESERVED", 3, &["writ m", "", "fn f(result: int) -> int"]);
}

#[test]
fn builtin_name_as_def() {
    expect(
        "E_RESERVED",
        3,
        &["writ m", "", "def len(x: int) -> int:", "    return x"],
    );
}

#[test]
fn missing_colon_after_record() {
    expect("E_SYNTAX", 3, &["writ m", "", "type A", "    x: int"]);
}

#[test]
fn c_style_and() {
    expect(
        "E_SYNTAX",
        3,
        &["writ m", "", "type A = int where it > 0 && it < 5"],
    );
}

#[test]
fn is_not() {
    expect(
        "E_SYNTAX",
        8,
        &[
            "writ m",
            "",
            "enum E:",
            "    A",
            "    B",
            "",
            "def f(e: E) -> bool:",
            "    return e is not A",
        ],
    );
}

#[test]
fn law_with_two_properties() {
    expect(
        "E_SYNTAX",
        6,
        &[
            "writ m",
            "",
            "law l:",
            "    forall x: int",
            "    x == x",
            "    x >= x",
        ],
    );
}

#[test]
fn generator_not_sole_argument() {
    expect(
        "E_SYNTAX",
        3,
        &[
            "writ m",
            "",
            "type A = list[int] where count(it, x for x in it) > 0",
        ],
    );
}

#[test]
fn trailing_colon_without_clauses() {
    expect(
        "E_SYNTAX",
        3,
        &["writ m", "", "fn f(x: int) -> int:", "", "type A = int"],
    );
}

// ---- project ------------------------------------------------------------------------------

#[test]
fn module_name_mismatch() {
    expect("E_MODULE_NAME", 1, &["writ other", "", "type A = int"]);
}

#[test]
fn use_unknown_module() {
    expect(
        "E_USE",
        2,
        &["writ m", "use mony.{Cents}", "", "type A = int"],
    );
}

#[test]
fn use_imports_fn() {
    let a: &[&str] = &["writ a", "", "fn f(x: int) -> int"];
    let b: &[&str] = &["writ b", "use a.{f}", "", "type B = int"];
    let diags = check(&[("a", a), ("b", b)]);
    expect_in("E_USE", 2, "b.writ", &diags, b);
}

#[test]
fn use_name_not_declared() {
    let a: &[&str] = &["writ a", "", "type Cents = int"];
    let b: &[&str] = &["writ b", "use a.{Cent}", "", "type B = int"];
    let diags = check(&[("a", a), ("b", b)]);
    expect_in("E_USE", 2, "b.writ", &diags, b);
}

#[test]
fn use_without_dependencies() {
    let a: &[&str] = &[
        "writ a",
        "",
        "type Account = str",
        "",
        "type Transfer:",
        "    src: Account",
    ];
    let b: &[&str] = &["writ b", "use a.{Transfer}", "", "fn f(t: Transfer) -> str"];
    let diags = check(&[("a", a), ("b", b)]);
    expect_in("E_USE_DEP", 2, "b.writ", &diags, b);
}

#[test]
fn import_cycle() {
    let a: &[&str] = &["writ a", "use b.{B}", "", "type A = int"];
    let b: &[&str] = &["writ b", "use a.{A}", "", "type B = int"];
    let diags = check(&[("a", a), ("b", b)]);
    expect_in("E_IMPORT_CYCLE", 2, "a.writ", &diags, a);
    expect_in("E_IMPORT_CYCLE", 2, "b.writ", &diags, b);
}

#[test]
fn duplicate_type() {
    expect(
        "E_DUPLICATE_NAME",
        4,
        &["writ m", "", "type A = int", "type A = str"],
    );
}

#[test]
fn duplicate_variant_across_enums() {
    expect(
        "E_DUPLICATE_NAME",
        7,
        &[
            "writ m",
            "",
            "enum E:",
            "    Missing",
            "",
            "enum F:",
            "    Missing",
        ],
    );
}

#[test]
fn parameter_hides_def() {
    expect(
        "E_DUPLICATE_NAME",
        5,
        &[
            "writ m",
            "",
            "def fee(x: int) -> int:",
            "    return x",
            "fn f(fee: int) -> int",
        ],
    );
}

#[test]
fn duplicate_bind() {
    expect(
        "E_DUPLICATE_BIND",
        3,
        &[
            "writ m",
            "bind python \"src/a.py\"",
            "bind python \"src/b.py\"",
            "",
            "type A = int",
        ],
    );
}

#[test]
fn bind_path_escapes_root() {
    expect(
        "E_BIND_PATH",
        2,
        &["writ m", "bind python \"../x.py\"", "", "type A = int"],
    );
}

// ---- names and types ----------------------------------------------------------------------

#[test]
fn snake_case_type_name() {
    expect(
        "E_NAME_CASE",
        3,
        &["writ m", "", "enum ledger_error:", "    Unknown"],
    );
}

#[test]
fn camel_case_fn_name() {
    expect(
        "E_NAME_CASE",
        3,
        &["writ m", "", "fn applyBatch(x: int) -> int"],
    );
}

#[test]
fn unknown_name_with_suggestion() {
    let diags = check(&[(
        "m",
        &[
            "writ m",
            "",
            "fn f(amount: int) -> int:",
            "    ensures:",
            "        result == amout",
        ],
    )]);
    assert!(diags.iter().any(|d| d.code == "E_UNKNOWN_NAME"
        && d.line == 5
        && d.fix.as_deref() == Some("did you mean `amount`?")));
}

#[test]
fn unknown_type() {
    expect(
        "E_UNKNOWN_TYPE",
        4,
        &["writ m", "", "type Account = str", "fn f(a: Accout) -> int"],
    );
}

#[test]
fn unknown_field() {
    expect(
        "E_UNKNOWN_FIELD",
        7,
        &[
            "writ m",
            "",
            "type T:",
            "    amount: int",
            "fn f(t: T) -> int:",
            "    ensures:",
            "        result == t.ammount",
        ],
    );
}

#[test]
fn unknown_variant_in_raises() {
    expect(
        "E_UNKNOWN_VARIANT",
        8,
        &[
            "writ m",
            "",
            "enum E:",
            "    Missing",
            "",
            "fn f(x: int) -> int:",
            "    raises:",
            "        Mising",
        ],
    );
}

#[test]
fn constructor_missing_field() {
    expect(
        "E_MISSING_FIELD",
        9,
        &[
            "writ m",
            "",
            "type T:",
            "    a: int",
            "    b: int",
            "",
            "fn f(t: T) -> int:",
            "    examples:",
            "        f(T(a=1)) == 1",
        ],
    );
}

#[test]
fn true_division_of_ints() {
    expect(
        "E_TYPE",
        4,
        &["writ m", "", "def half(x: int) -> int:", "    return x / 2"],
    );
}

#[test]
fn comparing_unrelated_types() {
    expect(
        "E_TYPE",
        3,
        &["writ m", "", "type A = int where it == \"zero\""],
    );
}

#[test]
fn none_test_on_non_optional() {
    expect(
        "E_TYPE",
        3,
        &["writ m", "", "type A = int where it != none"],
    );
}

#[test]
fn unguarded_optional() {
    expect("E_TYPE", 3, &["writ m", "", "type A = int? where it > 0"]);
}

#[test]
fn guarded_optional_is_fine() {
    let diags = check(&[(
        "m",
        &["writ m", "", "type A = int? where it == none or it > 0"],
    )]);
    assert!(diags.is_empty(), "{diags:#?}");
}

#[test]
fn boolean_operator_on_ints() {
    expect("E_TYPE", 3, &["writ m", "", "type A = int where it and 1"]);
}

#[test]
fn empty_braces_for_a_set() {
    expect(
        "E_TYPE",
        4,
        &[
            "writ m",
            "",
            "port P:",
            "    state seen: set[str] = {}",
            "    fn add(x: str)",
        ],
    );
}

#[test]
fn is_on_a_non_enum() {
    expect(
        "E_TYPE",
        5,
        &[
            "writ m",
            "",
            "enum E:",
            "    A",
            "type T = int where it is A",
        ],
    );
}

#[test]
fn generator_where_a_list_is_needed() {
    expect(
        "E_TYPE",
        3,
        &[
            "writ m",
            "",
            "type A = list[int] where len(x for x in it) > 0",
        ],
    );
}

#[test]
fn map_with_one_type_argument() {
    expect("E_TYPE_ARGS", 3, &["writ m", "", "type A = map[str]"]);
}

#[test]
fn set_of_records() {
    expect(
        "E_UNHASHABLE",
        5,
        &["writ m", "", "type T:", "    a: int", "type S = set[T]"],
    );
}

#[test]
fn recursive_record() {
    expect(
        "E_RECURSIVE_TYPE",
        3,
        &["writ m", "", "type Node:", "    children: list[Node]"],
    );
}

#[test]
fn def_called_with_wrong_arity() {
    expect(
        "E_ARITY",
        6,
        &[
            "writ m",
            "",
            "def inc(x: int) -> int:",
            "    return x + 1",
            "def two(x: int) -> int:",
            "    return inc(x, x)",
        ],
    );
}

#[test]
fn example_with_wrong_arity() {
    expect(
        "E_ARITY",
        5,
        &[
            "writ m",
            "",
            "fn f(a: int, b: int) -> int:",
            "    examples:",
            "        f(1) == 1",
        ],
    );
}

#[test]
fn record_constructed_positionally() {
    expect(
        "E_KEYWORD_ARG",
        7,
        &[
            "writ m",
            "",
            "type T:",
            "    a: int",
            "fn f(t: T) -> int:",
            "    examples:",
            "        f(T(1)) == 1",
        ],
    );
}

// ---- clauses ------------------------------------------------------------------------------

#[test]
fn port_parameter_may_be_omitted_from_effects() {
    let diags = check(&[(
        "m",
        &[
            "writ m",
            "",
            "audit port Audit:",
            "    fn record(kind: str)",
            "",
            "fn estimate_tax(amount_cents: int, rate_bps: int, audit: Audit) -> int:",
            "    ensures:",
            "        audit.calls == []",
            "        result == amount_cents * rate_bps // 10_000",
        ],
    )]);
    assert!(
        diags.is_empty(),
        "a port the function must not touch is not an effects entry: {diags:#?}"
    );
}

#[test]
fn effects_lists_non_port() {
    expect(
        "E_EFFECT_NOT_PORT",
        4,
        &["writ m", "", "fn f(x: int) -> int:", "    effects: x"],
    );
}

#[test]
fn port_in_record() {
    expect(
        "E_PORT_PARAM",
        6,
        &[
            "writ m",
            "",
            "port Events:",
            "    fn emit(line: str)",
            "type T:",
            "    events: Events",
        ],
    );
}

const PORT_FN: [&str; 6] = [
    "writ m",
    "",
    "port Events:",
    "    fn emit(line: str)",
    "",
    "fn f(x: int, events: Events) -> int:",
];

fn with_port(extra: &[&'static str]) -> Vec<&'static str> {
    let mut v: Vec<&str> = PORT_FN.to_vec();
    v.push("    effects: events");
    v.extend_from_slice(extra);
    v
}

#[test]
fn port_calls_in_requires() {
    expect(
        "E_PORT_VIEW",
        9,
        &with_port(&["    requires:", "        events.calls == []"]),
    );
}

#[test]
fn bare_port_in_ensures() {
    expect(
        "E_PORT_VIEW",
        9,
        &with_port(&["    ensures:", "        events == events"]),
    );
}

#[test]
fn contract_calls_a_port_method() {
    expect(
        "E_PORT_VIEW",
        9,
        &with_port(&["    ensures:", "        events.emit(\"x\") == none"]),
    );
}

#[test]
fn sink_has_no_returns() {
    expect(
        "E_PORT_VIEW",
        9,
        &with_port(&["    ensures:", "        events.emit.returns == []"]),
    );
}

#[test]
fn port_views_type_check() {
    let lines = with_port(&[
        "    ensures:",
        "        events.emit.calls == [\"x\"]",
        "        len(events.calls) <= 1",
        "        all(c.method == \"emit\" for c in events.calls)",
    ]);
    let diags = check(&[("m", &lines)]);
    assert!(diags.is_empty(), "{diags:#?}");
}

#[test]
fn result_in_requires() {
    expect(
        "E_SPECIAL_NAME",
        5,
        &[
            "writ m",
            "",
            "fn f(x: int) -> int:",
            "    requires:",
            "        result > 0",
        ],
    );
}

#[test]
fn error_in_ensures() {
    expect(
        "E_SPECIAL_NAME",
        10,
        &[
            "writ m",
            "",
            "enum E:",
            "    Bad",
            "",
            "fn f(x: int) -> int:",
            "    raises:",
            "        Bad",
            "    ensures:",
            "        error == Bad",
        ],
    );
}

#[test]
fn prev_outside_source_method() {
    expect(
        "E_SPECIAL_NAME",
        3,
        &["writ m", "", "type A = int where it > prev"],
    );
}

#[test]
fn prev_in_source_method_is_fine() {
    let diags = check(&[(
        "m",
        &[
            "writ m",
            "",
            "port Clock:",
            "    fn now() -> int where it >= 0 and (prev == none or it >= prev)",
        ],
    )]);
    assert!(diags.is_empty(), "{diags:#?}");
}

#[test]
fn it_in_ensures() {
    expect(
        "E_SPECIAL_NAME",
        5,
        &[
            "writ m",
            "",
            "fn f(x: int) -> int:",
            "    ensures:",
            "        it > 0",
        ],
    );
}

#[test]
fn old_of_non_mut_parameter() {
    expect(
        "E_OLD",
        5,
        &[
            "writ m",
            "",
            "fn f(xs: list[int]) -> int:",
            "    ensures:",
            "        old(xs) == xs",
        ],
    );
}

#[test]
fn old_in_requires() {
    expect(
        "E_OLD",
        5,
        &[
            "writ m",
            "",
            "fn f(mut xs: list[int]):",
            "    requires:",
            "        old(xs) == xs",
        ],
    );
}

#[test]
fn old_of_mut_parameter_and_model_state_is_fine() {
    let diags = check(&[(
        "m",
        &[
            "writ m",
            "",
            "port Seen:",
            "    state ids: set[str] = set()",
            "    fn add(id: str):",
            "        ids = ids | {id}",
            "",
            "fn f(mut xs: list[int], seen: Seen):",
            "    effects: seen",
            "    ensures:",
            "        xs == old(xs) + [1]",
            "        seen.ids == old(seen.ids) | {\"a\"}",
        ],
    )]);
    assert!(diags.is_empty(), "{diags:#?}");
}

#[test]
fn mut_on_int() {
    expect("E_MUT", 3, &["writ m", "", "fn f(mut x: int) -> int"]);
}

#[test]
fn duplicate_raise() {
    expect(
        "E_DUPLICATE_RAISE",
        9,
        &[
            "writ m",
            "",
            "enum E:",
            "    Bad",
            "",
            "fn f(x: int) -> int:",
            "    raises:",
            "        Bad when x < 0",
            "        Bad when x > 9",
        ],
    );
}

#[test]
fn fn_called_in_ensures() {
    expect(
        "E_FN_CALL",
        6,
        &[
            "writ m",
            "",
            "fn g(x: int) -> int",
            "fn f(x: int) -> int:",
            "    ensures:",
            "        result == g(x)",
        ],
    );
}

#[test]
fn example_raises_undeclared_variant() {
    expect(
        "E_EXAMPLE",
        11,
        &[
            "writ m",
            "",
            "enum E:",
            "    Bad",
            "    Worse",
            "",
            "fn f(x: int) -> int:",
            "    raises:",
            "        Bad",
            "    examples:",
            "        f(1) raises Worse",
        ],
    );
}

#[test]
fn example_without_module_call() {
    expect(
        "E_EXAMPLE",
        5,
        &[
            "writ m",
            "",
            "fn f(x: int) -> int:",
            "    examples:",
            "        1 + 1 == 2",
        ],
    );
}

#[test]
fn example_passes_plain_parameter_by_keyword() {
    expect(
        "E_EXAMPLE",
        5,
        &[
            "writ m",
            "",
            "fn f(x: int) -> int:",
            "    examples:",
            "        f(x=1) == 1",
        ],
    );
}

#[test]
fn example_scripts_a_sink() {
    expect(
        "E_EXAMPLE",
        9,
        &with_port(&[
            "    examples:",
            "        f(1, events=Events(emit=[none])) == 1",
        ]),
    );
}

#[test]
fn example_with_port_constructor_is_fine() {
    let diags = check(&[(
        "m",
        &[
            "writ m",
            "",
            "port Rates:",
            "    state base: int = 0",
            "    fn quote(pair: str) -> int",
            "",
            "fn f(x: int, rates: Rates) -> int:",
            "    effects: rates",
            "    examples:",
            "        f(1) == 0",
            "        f(1, rates=Rates(quote=[5], base=2)) == 5",
        ],
    )]);
    assert!(diags.is_empty(), "{diags:#?}");
}

#[test]
fn fold_with_one_parameter_step() {
    expect(
        "E_FOLD_STEP",
        6,
        &[
            "writ m",
            "",
            "def inc(x: int) -> int:",
            "    return x + 1",
            "def total(xs: list[int]) -> int:",
            "    return fold(inc, 0, xs)",
        ],
    );
}

#[test]
fn recursive_def() {
    expect(
        "E_DEF_RECURSION",
        3,
        &["writ m", "", "def f(x: int) -> int:", "    return f(x - 1)"],
    );
}

#[test]
fn model_method_assigns_local() {
    expect(
        "E_MODEL_ASSIGN",
        6,
        &[
            "writ m",
            "",
            "port Seen:",
            "    state ids: set[str] = set()",
            "    fn add(id: str):",
            "        idz = ids | {id}",
        ],
    );
}

#[test]
fn def_without_return() {
    expect(
        "E_BODY",
        3,
        &["writ m", "", "def f(x: int) -> int:", "    y = x + 1"],
    );
}

#[test]
fn missing_bind_target_is_a_warning() {
    let diags = check(&[(
        "m",
        &["writ m", "bind python \"src/m.py\"", "", "type A = int"],
    )]);
    assert_eq!(diags.len(), 1, "{diags:#?}");
    assert_eq!(diags[0].code, "W_BIND_MISSING");
    assert!(!diags[0].is_error());
}

#[test]
fn several_errors_in_one_run() {
    let diags = check(&[(
        "m",
        &[
            "writ m",
            "",
            "type A = int where it > $",
            "type B = int where it > ",
            "type C = str where it != 'x'",
        ],
    )]);
    let lines: Vec<u32> = diags.iter().map(|d| d.line).collect();
    assert!(
        lines.contains(&3) && lines.contains(&4) && lines.contains(&5),
        "{diags:#?}"
    );
}

// ---- variant spelling ---------------------------------------------------------------------

#[test]
fn variants_accept_upper_camel_and_upper_snake() {
    let diags = check(&[(
        "m",
        &[
            "writ m",
            "",
            "enum CouponError:",
            "    UNKNOWN_COUPON",
            "    EXPIRED",
            "    LIMIT_2(left: int)",
            "    AlreadyUsed",
            "",
            "fn redeem(code: str) -> int:",
            "    raises:",
            "        UNKNOWN_COUPON when code == \"\"",
            "        LIMIT_2",
            "        AlreadyUsed",
            "    on raise:",
            "        error is LIMIT_2 implies error.left >= 0",
            "    examples:",
            "        redeem(\"\") raises UNKNOWN_COUPON",
        ],
    )]);
    assert!(diags.is_empty(), "{diags:#?}");
}

#[test]
fn lower_snake_variant_is_rejected_with_upper_snake_fix() {
    let diags = check(&[("m", &["writ m", "", "enum E:", "    unknown_coupon"])]);
    expect_in(
        "E_NAME_CASE",
        4,
        "m.writ",
        &diags,
        &["enum E:", "    unknown_coupon"],
    );
    assert_eq!(
        diags[0].fix.as_deref(),
        Some("rename `unknown_coupon` to `UNKNOWN_COUPON`")
    );
}

#[test]
fn mixed_case_variants_are_rejected() {
    expect(
        "E_NAME_CASE",
        4,
        &["writ m", "", "enum E:", "    Unknown_Coupon"],
    );
    expect(
        "E_NAME_CASE",
        4,
        &["writ m", "", "enum E:", "    UNKNOWN__COUPON"],
    );
    expect("E_NAME_CASE", 4, &["writ m", "", "enum E:", "    draft"]);
}

#[test]
fn upper_snake_is_only_for_variants() {
    expect(
        "E_NAME_CASE",
        3,
        &["writ m", "", "type UNKNOWN_THING = int"],
    );
    expect(
        "E_NAME_CASE",
        3,
        &["writ m", "", "enum ERROR_CODES:", "    A"],
    );
}

// ---- optional narrowing -------------------------------------------------------------------

const NARROW_HEAD: [&str; 9] = [
    "writ m",
    "",
    "type Window:",
    "    size: int",
    "type Limiter:",
    "    window: Window?",
    "    windows: map[str, Window?]",
    "",
    "fn f(xs: list[int?], limiter: Limiter, k: str) -> int?:",
];

fn narrowing(lines: &[&'static str]) -> Vec<&'static str> {
    let mut v = NARROW_HEAD.to_vec();
    v.push("    ensures:");
    v.extend_from_slice(lines);
    v
}

#[test]
fn guards_narrow_names_fields_indexes_and_calls() {
    let lines = narrowing(&[
        "        xs[0] != none implies xs[0] > 3",
        "        len(xs) > 0 and xs[0] != none and xs[0] + 1 > 0",
        "        (xs[-1] + 1 if xs[-1] != none else 0) >= 0",
        "        limiter.window != none implies limiter.window.size > 0",
        "        limiter.windows.get(k) != none implies limiter.windows.get(k).size > 0",
        "        k in limiter.windows and limiter.windows[k] != none and limiter.windows[k].size > 0",
        "        result == none or result > 0",
        "        not (result == none) implies result > 0",
        "        all(x > 0 for x in xs if x != none)",
    ]);
    let diags = check(&[("m", &lines)]);
    assert!(diags.is_empty(), "{diags:#?}");
}

#[test]
fn unguarded_index_names_the_expression() {
    let lines = narrowing(&["        xs[0] > 3"]);
    let diags = check(&[("m", &lines)]);
    expect_in("E_TYPE", 11, "m.writ", &diags, &lines);
    assert_eq!(
        diags[0].message,
        "`xs[0]` has type `int?` and may be none here"
    );
    let fix = diags[0].fix.as_deref().unwrap();
    assert!(fix.contains("`xs[0] != none implies ...`"), "{fix}");
    assert!(
        fix.contains("declare its type as `int` instead of `int?`"),
        "{fix}"
    );
}

#[test]
fn unguarded_field_names_the_source_expression() {
    let lines = narrowing(&["        limiter.window.size > 0"]);
    let diags = check(&[("m", &lines)]);
    expect_in("E_TYPE", 11, "m.writ", &diags, &lines);
    assert_eq!(
        diags[0].message,
        "`limiter.window` has type `Window?` and may be none here"
    );
}

#[test]
fn narrowing_does_not_cross_a_rebinding() {
    let lines = narrowing(&["        xs[0] != none and all(xs[0] > 0 for xs in [[1, none]])"]);
    let diags = check(&[("m", &lines)]);
    expect_in("E_TYPE", 11, "m.writ", &diags, &lines);
}

#[test]
fn narrowing_does_not_reach_the_left_side() {
    let lines = narrowing(&["        xs[0] > 3 and xs[0] != none"]);
    let diags = check(&[("m", &lines)]);
    expect_in("E_TYPE", 11, "m.writ", &diags, &lines);
}
