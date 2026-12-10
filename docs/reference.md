# Writ language reference (v0.1)

A `.writ` file is a **contract**: the types, effects, errors, and behavior that an implementation must
honor. A coding agent drafts it, a human approves and seals it, and the agent implements it in Python or
TypeScript. The referee (`writ verify`) checks the implementation against the contract with generated
inputs. No LLM is involved in checking.

Contracts contain no implementation code. Every construct has exactly one spelling; `writ fmt` prints it.

## 1. Lexical structure

- UTF-8 source. `#` starts a comment that runs to the end of the line.
- Indentation is significant: exactly 4 spaces per level. A tab in indentation is `E_TAB`. The lexer emits
  `NEWLINE`, `INDENT`, and `DEDENT` tokens as Python does. Blank lines and comment-only lines are ignored
  for indentation. Newlines inside `()`, `[]`, `{}` are ignored.
- Identifiers: `[A-Za-z_][A-Za-z0-9_]*`. Type, enum, and port names are `UpperCamelCase`. Variant names are
  `UpperCamelCase` or `UPPER_SNAKE_CASE` (so existing error codes such as `UNKNOWN_COUPON` can be declared
  as they are). Functions, fields, parameters, state variables, and laws are `snake_case`
  (`E_NAME_CASE` otherwise).
- Integer literals: `0`, `42`, `1_000_000`. Float literals: `1.5`, `0.25` (a digit on both sides of `.`).
  String literals: `"..."` only, with escapes `\n \t \r \" \\ \u{1F600}`. f-strings: `f"TX:{t.src}"`.
- `true`, `false`, `none`.
- Reserved words: `writ bind use type enum audit port state fn def law forall effects requires raises when
  ensures on raise examples where it result error prev old and or not in is implies if else for mut return
  true false none camelcase python typescript`. A record or variant field may be any identifier, reserved
  words included (`state: str`, `e.type`, `HoldRecord(state="held")`, `Event(type="x")`). Reserved words
  stay reserved in every other position.

## 2. File structure

```
writ <module>                       # required first line; module name = file stem
bind python "src/billing/ledger.py" # zero or more; which file implements this contract, per language
bind typescript "src/ledger.ts" camelcase
use money.{Cents, Currency}         # zero or more; imports names from contracts/money.writ
                                    # then any number of items, in any order:
type ... / enum ... / port ... / def ... / fn ... / law ...
```

- `bind` lines live inside the sealed contract, so an agent cannot point a contract at a different file.
  Paths are relative to the project root (the directory holding `writ.toml`). `camelcase` maps contract
  names to camelCase in that implementation: function names and record field names (`window_ms` ->
  `windowMs`). Without it, names are used verbatim.
- `use` imports must form an acyclic graph (`E_IMPORT_CYCLE`). All names visible in one contract (its
  own items plus imported names) must be unique (`E_DUPLICATE_NAME`).

## 3. Types

| Writ | Python value | TypeScript value |
|---|---|---|
| `int` (arbitrary precision) | `int` | `number` (generated within ±2^50 unless a refinement bound says otherwise, so sums of a few values stay exact; values beyond ±2^53 cannot cross the boundary; a non-integer result is a shape violation) |
| `float` | `float` | `number` |
| `str` | `str` | `string` |
| `bool` | `bool` | `boolean` |
| `none` | `None` | `null` (`undefined` is accepted as a result) |
| `list[T]` | `list` | array |
| `set[T]` | `set` (`frozenset` accepted as a result) | `Set` |
| `map[K, V]` | `dict` | plain object when `K` is `str`, otherwise `Map` |
| `(A, B)` | `tuple` (`list` accepted as a result) | array |
| `T?` | value or `None` | value or `null` |
| record | `dict` with the field names as keys (dataclasses, pydantic models, and objects with `__dict__` accepted as results) | plain object |
| enum, all variants without fields | `str` (the variant name) | `string` |
| enum with any field-carrying variant | `dict` with `"tag": "<Variant>"` plus fields | object with `tag` plus fields |

Generated floats exclude NaN and infinities. Prefer integer cents or basis points for money.

### 3.1 Aliases and refinements

```
type Cents = int where it >= 0
type Sku = str where 1 <= len(it) <= 12
type Currency = str where it in {"EUR", "USD", "GBP"}
```

`T where <expr>` constrains values of `T`; `it` is the value. A refinement may appear anywhere a type may
(`list[int where it > 0]`, a field type, a parameter type, a return type). Generated inputs satisfy every
refinement; returned values must satisfy them too.

### 3.2 Records

```
type Transfer:
    src: Account
    dst: Account
    amount: Cents where it > 0
    fee_bps: int where 0 <= it <= 10_000
    where it.src != it.dst              # optional record invariant; must be the last line
```

Records are constructed with keyword arguments: `Transfer(src="a", dst="b", amount=5, fee_bps=0)`.
Fields are read with `.`: `t.src`. Field names may be reserved words, so a payload key such as `type`,
`state`, `result`, `error`, or `on` is written `type: str` and read `e.type`.

### 3.3 Enums

```
enum OrderState:
    Draft
    Submitted(by: UserId)
    Shipped(tracking: str)
    Cancelled
```

Unit variants are written as bare names (`Draft`); field-carrying variants are constructed like records
(`Shipped(tracking="1Z")`). `x is Shipped` tests the variant; `x.tracking` reads a field.

Enums listed in a function's `raises:` clause are **error enums**. Variant names must be unique across all
enums visible in a contract, so `raises:` lines name variants directly.

## 4. Ports: the only effects

A port is a capability passed to the implementation as an ordinary parameter. The implementation calls
its methods; the referee supplies a recording fake. Nothing else is an effect: files, network,
subprocesses, environment variables, wall clock, and randomness are blocked or stubbed during
verification, and touching them is reported (`V_AMBIENT`).

```
port Events:                            # sink: calls are recorded
    fn emit(line: str)

audit port AuditLog:                    # audit: calls survive even when the function raises
    fn record(line: str)

port Signatures:                        # source: each call returns a generated bool
    fn valid(body: str, signature: str) -> bool

port Clock:
    fn now() -> int where it >= 0 and (prev == none or it >= prev)   # prev: last value returned

port SeenEvents:                        # model: state plus modeled behavior
    state seen: set[EventId] = set()    # without "= init", the referee generates the initial state
    fn contains(id: EventId) -> bool:
        return id in seen
    fn add(id: EventId):
        seen = seen | {id}
```

Method kinds:

| Form | Kind | Behavior of the fake |
|---|---|---|
| no `->`, no body | sink | records the call, returns `none` |
| `-> T`, no body | source | records the call, returns a generated `T` (refinement may use `prev`) |
| body | model | records the call, runs the body (assignments to `state` names, then optional `return`) |

In contract expressions, a port parameter `p` exposes:

- `p.calls`: every call in order, as records `{method: str, args: tuple}`.
- `p.<method>.calls`: the arguments of each call to that method: the bare value when the method has one
  parameter, a tuple otherwise.
- `p.<method>.returns`: the values that method returned, in order.
- `p.<state>`: a model port's state after the call. `old(p.<state>)` is its value before the call.

## 5. Function contracts

```
fn apply_batch(balances: map[Account, Cents], txs: list[Transfer], events: Events) -> map[Account, Cents]:
    effects: events
    requires:
        len(txs) <= 20
    raises:
        UnknownAccount when any(t.src not in balances or t.dst not in balances for t in txs)
        Insufficient
    ensures:
        sum(result.values()) == sum(balances.values()) - sum(fee(t) for t in txs)
        events.emit.calls == [transfer_line(t) for t in txs]
    examples:
        apply_batch({"a": 100, "b": 0}, [Transfer(src="a", dst="b", amount=50, fee_bps=0)]) == {"a": 50, "b": 50}
        apply_batch({"a": 10}, [Transfer(src="a", dst="zz", amount=1, fee_bps=0)]) raises UnknownAccount
```

A function with no clauses is written on one line without the trailing colon:
`fn slugify(title: str) -> Slug`. A function without `->` returns `none`.

Clauses are optional and must appear in this order (`E_CLAUSE_ORDER`):

| Clause | Meaning |
|---|---|
| `effects: p, q` | Port parameters this function may call. Other port parameters are allowed and must not be touched: a method call on one, including a source or model read, is `V_EFFECT_UNDECLARED`. `effects:` names only port parameters (`E_EFFECT_NOT_PORT`). Omit the clause when the function calls no ports. |
| `requires:` | Preconditions, one boolean expression per line (all must hold). Generated inputs satisfy them; the implementation may assume them. |
| `raises:` | Error variants the function may raise, one per line, each with an optional `when <cond>`. |
| `ensures:` | Postconditions, one boolean expression per line. May use parameters, `result`, and port views. |
| `on raise:` | Conditions that must hold when the function raises. `error` is the raised variant. |
| `examples:` | Concrete cases, one per line: a boolean expression (usually `call == value`) or `call raises Variant`. |

`mut` on a parameter (`mut cart: Cart`) allows the implementation to modify that argument in place;
`old(cart)` in `ensures` is the value before the call.

### 5.1 Errors

The implementation signals an error by raising (Python) or throwing (TypeScript) a value whose `code`
attribute equals a declared variant name. Fields of a field-carrying variant are read from same-named
attributes of the raised value. Anything else that escapes, including a `code` not declared in `raises:`,
is a crash (`V_CRASH`, `V_UNDECLARED_RAISE`).

For one generated input:

1. If one or more `when` conditions hold, the function must raise one of those variants
   (`V_RAISE_EXPECTED`).
2. If no `when` condition holds and every declared variant has a `when`, the function must not raise
   (`V_RAISE_UNEXPECTED`).
3. A variant without `when` may be raised whenever the implementation decides. `writ gaps` reports the
   inputs on which that choice is ambiguous.

`when` conditions are evaluated after the call, so they may read port views
(`BadSignature when signatures.valid.returns == [false]`).

### 5.2 Checks every contract gets

Even a function with no clauses is checked for:

| Code | Check |
|---|---|
| `V_CRASH` | No uncaught exception other than declared errors, on any input that satisfies `requires` and refinements. |
| `V_SHAPE` | The result has the declared type and satisfies its refinements. |
| `V_INPUT_MUTATED` | Arguments are unchanged after the call, unless the parameter is `mut`. |
| `V_NONDETERMINISTIC` | Same inputs and port responses give the same result, error, and port calls. |
| `V_EFFECT_UNDECLARED` | Only ports listed in `effects` are touched. A method call on any other port parameter, including a source or model read, is a violation. |
| `V_AMBIENT` | No file, network, subprocess, environment, clock, or randomness access. |
| `V_NOT_TRANSACTIONAL` | When the function raises, no sink method of a non-audit port was called and every non-audit model port's state is unchanged. Source calls and state reads are allowed. |
| `V_TIMEOUT` | Each call finishes within the configured time budget. |

The result may share unchanged structure with the arguments (the immutable-update style of `{**old, k: v}`
or `{...old, k: v}`); only mutating an argument is a violation.

Contract clauses add `V_REQUIRES_UNSATISFIABLE` (generation found no input), `V_ENSURES`, `V_ON_RAISE`,
`V_EXAMPLE`, `V_RAISE_EXPECTED`, `V_RAISE_UNEXPECTED`, and `V_LAW`.

### 5.3 `def`: spec helpers

```
def fee(t: Transfer) -> int:
    return t.amount * t.fee_bps // 10_000

def transfer_line(t: Transfer) -> str:
    return f"TX:{t.src}->{t.dst}:{t.amount}"
```

A `def` is a pure helper used inside the contract and evaluated by the referee. Its body is zero or more
`name = expr` lines followed by `return expr`. It is never implemented by the agent. Recursion is not
allowed (`E_DEF_RECURSION`).

## 6. Laws

```
law slugify_is_idempotent:
    forall title: str
    slugify(slugify(title)) == slugify(title)

law refund_never_exceeds_paid:
    forall invoice: Invoice, amount: Cents
    requires:
        amount <= invoice.paid
    refund(invoice, amount).refunded <= invoice.paid
```

`forall` binds generated values. An optional `requires:` block filters cases. The last line is the
property. Port parameters are omitted in calls inside laws (fresh fakes are supplied). If a call inside a
law raises a declared error, that case is discarded; if every case is discarded the law is reported as
vacuous (`W_LAW_VACUOUS`).

## 7. Expressions

Expressions use Python syntax and **Python semantics** on the value model above. That includes floor
division and modulo rounding toward negative infinity, arbitrary-precision integers, lexicographic list and
tuple comparison, and structural equality.

| Form | Notes |
|---|---|
| `+ - * // % **` | Integers and floats. `+` also concatenates strings and lists. |
| `/` | Floats only (`E_TYPE` on integers; use `//`). |
| `== != < <= > >=` | Chainable: `0 <= x < n`. |
| `in`, `not in` | Lists, sets, map keys, substrings. |
| `and`, `or`, `not` | Boolean only. |
| `a implies b` | `not a or b`. Binds looser than `or`; right-associative. |
| `a if c else b` | Conditional. |
| `\|`, `&` | `\|`: set union, or map merge where the right side wins. `&`: set intersection. |
| `x is Variant` | Enum variant test. |
| `x.f`, `xs[i]`, `xs[a:b]`, `m[k]` | Field access, index (negative allowed), slice, map lookup. |
| `[e for x in xs if c]`, `{e for ...}`, `{k: v for ...}`, `all(e for ...)` | Comprehensions and generator arguments; multiple `for` clauses allowed. |
| `[...]`, `{a, b}`, `{"k": v}`, `{}`, `set()`, `(a, b)` | Literals. `{}` is the empty map. |
| `Name(field=value, ...)` | Record or variant constructor; also port fakes in examples (section 8). |

Precedence, loosest first: `if`/`else`, `implies`, `or`, `and`, `not`, comparisons and `is`, `|`, `&`,
`+ -`, `* / // %`, unary `-`, `**`, then calls, attributes, indexing, and slicing.

Builtins: `len sum min max abs all any sorted reversed list set range enumerate zip count unique
is_sorted fold scan`. `count(xs, x)` counts occurrences; `unique(xs)` is true when `xs` has no duplicates;
`is_sorted(xs)` checks non-decreasing order; `sorted` and `min`/`max` do not take `key=` in v0.1.
`fold(step, init, xs)` applies the `def` named `step` as `step(acc, x)` left to right and returns the final
accumulator; `scan(step, init, xs)` returns the list of accumulators after each element (empty when `xs`
is empty). The first argument of `fold`/`scan` must name a two-parameter `def` (`E_FOLD_STEP`).
Methods: on `str`: `lower upper strip startswith endswith split join replace find isdigit isalpha`; on
maps: `keys values items get`; on lists: `index count`.

Inside f-strings, strings interpolate without quotes, ints and floats as Python prints them, and every
other value as its Writ literal (`true`, `false`, `none`, `[1, 2]`, `Transfer(src="a", ...)`), identically
in every runtime.

Special names: `result` (in `ensures`), `error` (in `on raise`), `it` (in `where`), `prev` (in a source
method's return refinement), `old(x)` (pre-call value of a `mut` parameter or a model port's state).

Optional values are narrowed by a preceding test in the same expression: after `x != none` on the
left of `and` or `implies`, after `x == none` on the left of `or`, and in the condition of
`a if x != none else b`, `x` has its non-optional type on the right (`x` may be a name, field, index,
or call such as `m.get(k)`).

Evaluating a contract expression can fail, for example `m[k]` with a missing key or division by zero.
That is a contract bug (`E_EVAL`), reported against the contract line, never blamed on the implementation.

## 8. Examples in detail

Port parameters are omitted from example calls; each call gets fresh fakes. To control a fake, pass the
port parameter by keyword with a port constructor. Its keywords set initial state variables, and scripted
return values for source methods:

```
handle(evt, "body", "sig") raises BadSignature                       # Signatures.valid returns false by default
handle(evt, "body", "sig", signatures=Signatures(valid=[true]), seen=SeenEvents(seen={"e1"})) == "duplicate"
```

Without a script, a source method returns the zero value of its type: `false`, `0`, `0.0`, `""`, `[]`,
`set()`, `{}`, or `none`. A `state` without an initializer and without an override also starts at the zero value of
its type (records: every field at its zero value).

## 9. Project files

`writ.toml` at the project root:

```toml
[writ]
contracts = "contracts"                 # directory holding *.writ files
allowed_signers = ".writ/allowed_signers"

[python]
interpreter = ".venv/bin/python"        # optional; defaults to the project's uv environment, then python3

[verify]
cases = 200                             # generated cases per function and per law
timeout_ms = 1000                       # per call
```

`writ.lock`, written only by `writ seal`, records the SHA-256 of every sealed contract plus an SSH
signature made by a human. See `docs/trust.md`.

## 10. Diagnostics

`writ check --json` and `writ verify --json` emit diagnostics with stable codes:
`{code, severity, file, line, col, end_line, end_col, message, expected?, found?, fix?}`.
`E_*` codes are contract errors, `W_*` warnings, `V_*` verification failures. `writ explain <code>` prints
the documentation for a code.
