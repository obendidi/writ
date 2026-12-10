use std::rc::Rc;

use writ_lang::{Outcome, Value, check_sources, eval_expression, render, run_call, run_examples};

fn check(wr: &str, contract: &str) -> Vec<writ_lang::Diagnostic> {
    check_sources("impl.wr", wr, "contract.writ", contract)
}

fn run(wr: &str, contract: &str, func: &str, args: &[Value]) -> Outcome {
    run_call("impl.wr", wr, "contract.writ", contract, func, args)
        .unwrap_or_else(|err| panic!("{err}"))
}

fn codes(wr: &str, contract: &str) -> Vec<String> {
    check(wr, contract).into_iter().map(|d| d.code).collect()
}

#[test]
fn parameter_update_does_not_change_the_caller() {
    let contract = r#"
writ touch
fn touch(balances: map[str, int]) -> map[str, int]:
    examples:
        touch({"a": 1}) == {"a": 0}
"#;
    let wr = r#"
implements touch
fn touch(balances):
    balances["a"] = 0
    return balances
"#;
    let input = eval_expression(r#"{"a": 1}"#).unwrap();
    let outcome = run(wr, contract, "touch", std::slice::from_ref(&input));
    assert_eq!(render(&input), r#"{"a": 1}"#);
    assert_eq!(render(outcome.returned.as_ref().unwrap()), r#"{"a": 0}"#);
    run_examples("impl.wr", wr, "contract.writ", contract).unwrap();
}

#[test]
fn field_copy_does_not_alias_the_record() {
    let contract = r#"
writ aliasing
type Item:
    hits: map[str, list[int]]
fn path(item: Item) -> Item:
    examples:
        path(Item(hits={})) == Item(hits={"k": [1]})
fn local(item: Item) -> Item:
    examples:
        local(Item(hits={"k": [0]})) == Item(hits={"k": [0]})
"#;
    let wr = r#"
implements aliasing
fn path(item):
    item.hits["k"] = [1]
    return item
fn local(item):
    hits = item.hits
    hits["k"] = [1]
    return item
"#;
    let input = Value::Record {
        name: "Item".into(),
        fields: Rc::new(vec![(
            "hits".into(),
            Value::Map(Rc::new(vec![(
                Value::Str("k".into()),
                Value::List(Rc::new(vec![Value::Int(0)])),
            )])),
        )]),
    };
    let outcome = run(wr, contract, "local", std::slice::from_ref(&input));
    assert_eq!(render(&input), r#"Item(hits={"k": [0]})"#);
    assert_eq!(
        render(outcome.returned.as_ref().unwrap()),
        r#"Item(hits={"k": [0]})"#
    );
    run_examples("impl.wr", wr, "contract.writ", contract).unwrap();
}

#[test]
fn ambient_io_cannot_be_written() {
    let contract = r#"
writ touch
fn touch(balances: map[str, int]) -> map[str, int]:
    examples:
        touch({}) == {}
"#;
    let clock = r#"
implements touch
fn touch(balances):
    return time.time()
"#;
    assert!(codes(clock, contract).contains(&"E_UNKNOWN_NAME".to_string()));
    let open = r#"
implements touch
fn touch(balances):
    open("x")
    return balances
"#;
    assert!(codes(open, contract).contains(&"E_UNKNOWN_NAME".to_string()));
    let import = r#"
implements touch
fn touch(balances):
    import time
    return balances
"#;
    assert!(codes(import, contract).iter().any(|c| c == "E_PARSE"));
}

#[test]
fn only_declared_ports_can_be_called() {
    let contract = r#"
writ eff
port Events:
    fn emit(line: str)
port Other:
    fn ping()
fn go(events: Events, other: Other) -> int:
    effects: events
    examples:
        go() == 1
"#;
    let bad = r#"
implements eff
fn go(events, other):
    other.ping()
    return 1
"#;
    assert!(codes(bad, contract).contains(&"E_EFFECT".to_string()));
    let good = r#"
implements eff
fn go(events, other):
    events.emit("ok")
    return 1
"#;
    let outcome = run(good, contract, "go", &[]);
    assert_eq!(outcome.port_calls, vec![r#"events.emit("ok")"#]);
}

#[test]
fn non_audit_calls_roll_back_and_audit_calls_stay() {
    let contract = r#"
writ demo
enum DemoError:
    Boom
port Counter:
    state n: int = 0
    fn add(x: int):
        n = n + x
    fn get() -> int:
        return n
audit port Log:
    fn record(line: str)
port Events:
    fn emit(line: str)
fn go(counter: Counter, log: Log, events: Events):
    effects: counter, log, events
    raises:
        Boom
    examples:
        go() raises Boom
fn inc(counter: Counter) -> int:
    effects: counter
    examples:
        inc() == 1
"#;
    let wr = r#"
implements demo
fn go(counter, log, events):
    counter.add(1)
    if counter.get() != 1:
        return 0
    log.record("kept")
    events.emit("dropped")
    raise Boom
fn inc(counter):
    counter.add(1)
    return counter.get()
"#;
    run_examples("impl.wr", wr, "contract.writ", contract).unwrap();
    let raised = run(wr, contract, "go", &[]);
    assert_eq!(raised.raised.as_ref().unwrap().variant, "Boom");
    assert_eq!(raised.port_calls, vec![r#"log.record("kept")"#]);
    let n = &raised
        .port_state
        .iter()
        .find(|(name, _)| name == "counter")
        .unwrap()
        .1
        .iter()
        .find(|(name, _)| name == "n")
        .unwrap()
        .1;
    assert_eq!(*n, Value::Int(0));
    let inc = run(wr, contract, "inc", &[]);
    assert_eq!(render(inc.returned.as_ref().unwrap()), "1");
    assert_eq!(
        inc.port_calls,
        vec!["counter.add(1)".to_string(), "counter.get()".to_string()]
    );
}

#[test]
fn source_calls_are_dropped_when_the_function_raises() {
    let contract = r#"
writ flag
enum DemoError:
    Boom
port Flag:
    fn ready() -> bool
fn go(flag: Flag):
    effects: flag
    raises:
        Boom
    examples:
        go() raises Boom
"#;
    let wr = r#"
implements flag
fn go(flag):
    seen = flag.ready()
    if not seen:
        raise Boom
    return 1
"#;
    let outcome = run(wr, contract, "go", &[]);
    assert_eq!(outcome.raised.as_ref().unwrap().variant, "Boom");
    assert!(outcome.port_calls.is_empty());
}

#[test]
fn static_checks_reject_the_other_illegal_programs() {
    let contract = r#"
writ demo
enum DemoError:
    Boom
    Other
fn go(x: int) -> int:
    raises:
        Boom
    examples:
        go(1) == 1
"#;
    assert!(
        codes("implements demo\nfn go(x):\n    return y\n", contract)
            .contains(&"E_UNKNOWN_NAME".into())
    );
    assert!(
        codes("implements demo\nfn go(x):\n    return len()\n", contract)
            .contains(&"E_ARITY".into())
    );
    assert!(
        codes(
            "implements demo\nfn go(x):\n    def add(n):\n        return n\n    return add(1, 2)\n",
            contract
        )
        .contains(&"E_ARITY".into())
    );
    assert!(
        codes(
            "implements demo\nfn go(x):\n    if x == 1:\n        return 1\n",
            contract
        )
        .contains(&"E_MISSING_RETURN".into())
    );
    assert!(
        codes("implements demo\nfn go(x):\n    raise Other\n", contract)
            .contains(&"E_UNDECLARED_RAISE".into())
    );
    assert!(
        codes("implements demo\nfn go(x):\n    raise Missing\n", contract)
            .contains(&"E_UNKNOWN_NAME".into())
    );
    assert!(
        check(
            "implements demo\nfn go(x):\n    if x == 1:\n        y = 1\n    else:\n        y = 2\n    return y\n",
            contract
        )
        .is_empty(),
        "{:?}",
        check(
            "implements demo\nfn go(x):\n    if x == 1:\n        y = 1\n    else:\n        y = 2\n    return y\n",
            contract
        )
    );
}

#[test]
fn control_flow_defs_and_fold_run() {
    let contract = r#"
writ ctrl
fn classify(x: int) -> str:
    examples:
        classify(1) == "a"
        classify(2) == "b"
        classify(9) == "c"
fn sum_to(n: int) -> int:
    examples:
        sum_to(4) == 6
fn dbl(n: int) -> int:
    examples:
        dbl(3) == 6
fn total(xs: list[int]) -> int:
    examples:
        total([1, 2, 3]) == 6
"#;
    let wr = r#"
implements ctrl
fn classify(x):
    if x == 1:
        return "a"
    elif x == 2:
        return "b"
    else:
        return "c"
fn sum_to(n):
    i = 0
    acc = 0
    while i < n:
        acc = acc + i
        i = i + 1
    return acc
fn dbl(n):
    def twice(x):
        return x * 2
    return twice(n)
fn total(xs):
    def add(acc, x):
        return acc + x
    return fold(add, 0, xs)
"#;
    run_examples("impl.wr", wr, "contract.writ", contract).unwrap();
}

#[test]
fn step_limit_stops_a_loop() {
    let contract = r#"
writ spin
fn spin() -> int:
    examples:
        spin() == 0
"#;
    let wr = r#"
implements spin
fn spin():
    while true:
        x = 1
    return 0
"#;
    let err = run_call("impl.wr", wr, "contract.writ", contract, "spin", &[]).unwrap_err();
    assert!(err.to_string().contains("step limit"), "{err}");
}
