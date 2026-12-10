# Writ grammar card (for agents)

A `.writ` file is a contract, not code. Python-like syntax, 4-space indentation, one spelling per construct.

```
writ ledger                                   # module = file stem
bind python "src/ledger.py"                   # which file implements it (sealed with the contract)
bind typescript "src/ledger.ts" camelcase     # apply_batch -> applyBatch, fee_bps -> feeBps
use money.{Cents}                             # import names from contracts/money.writ

type Account = str where 1 <= len(it) <= 6    # alias + refinement (`it` = the value)
type Transfer:                                # record (dict in Python, object in TS); a field may be a reserved word
    src: Account
    dst: Account
    amount: Cents where it > 0
    where it.src != "system"                  # optional invariant, last line
enum LedgerError:                             # errors: raise an exception whose .code == variant name
    Unknown
    Insufficient(missing: int)

port Events:                                  # effects only through ports passed as parameters
    fn emit(line: str)                        # sink: recorded
audit port Log:                               # audit: may be called even when raising
    fn record(line: str)
port Rates:
    fn quote(pair: str) -> int where it > 0   # source: returns generated values
port Seen:
    state ids: set[str]                       # model port: state + behavior
    fn add(id: str):
        ids = ids | {id}

def fee(t: Transfer) -> int:                  # spec helper, evaluated by the referee
    return t.amount * 30 // 10_000

fn transfer(balances: map[Account, int], t: Transfer, events: Events) -> map[Account, int]:
    effects: events                           # ports this function may call; a port parameter left out must not be touched
    requires:
        t.src in balances
    raises:
        Unknown when t.dst not in balances    # must raise when the condition holds
        Insufficient                          # may raise (writ gaps will ask when)
    ensures:
        result[t.src] == balances[t.src] - t.amount - fee(t)
        events.emit.calls == [f"TX:{t.src}"]
    on raise:
        events.calls == []
    examples:
        transfer({"a": 100, "b": 0}, Transfer(src="a", dst="b", amount=10)) == {"a": 90, "b": 10}
        transfer({"a": 1}, Transfer(src="a", dst="z", amount=1)) raises Unknown

law fee_never_negative:
    forall t: Transfer
    fee(t) >= 0
```

Expressions have Python semantics: `// % ** == < in not in and or not`, `a implies b`, `x if c else y`,
comprehensions, `all/any/sum/len/min/max/sorted/set/range/zip/enumerate/count/unique/is_sorted`,
`fold(step_def, init, xs)`, `scan(step_def, init, xs)`, `x is Variant`, `{}` empty map, `set()` empty set,
`Rec(field=value)` constructors, `true false none`. Special names: `result`, `error` (in `on raise`), `it`,
`prev`, `old(x)`. Port views: `p.calls`, `p.method.calls`, `p.method.returns`, `p.state_var`.

Always checked, even with no clauses: no crash, result matches the declared type, inputs not mutated
(unless `mut`), deterministic, only ports listed in `effects` are touched (a source or model read on
any other port parameter is `V_EFFECT_UNDECLARED`), no ambient I/O,
no sink calls or model-state changes on non-audit ports when raising.
