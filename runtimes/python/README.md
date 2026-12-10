# writ_runtime (Python)

The Python runtime of Writ: the deterministic referee that checks a Python implementation against a
sealed contract with generated inputs. The `writ` CLI starts it as a subprocess; `writ compile` emits
pytest files that call its API. Either way the implementation itself runs in a separate subject process
(below). Semantics are in `docs/reference.md`, the interface in `docs/runtime-protocol.md`.

## Running it

```
PYTHONPATH=runtimes/python/src python -m writ_runtime verify --ir <ir.json> --root <project> \
    [--impl <file>] [--seed N] [--cases N] [--timeout-ms N] [--only NAME]... \
    [--result-fd 3] [--nonce HEX]
python -m writ_runtime lint ...      # same flags; needs no implementation
python -m writ_runtime gaps ...      # same flags plus --max-per-fn N (default 3)
```

The interpreter needs Python 3.11+ and `hypothesis==6.170.27` (the only dependency). The runtime writes
exactly one line, `{"nonce": ..., "report": ...}`, to `--result-fd` and exits 0; any other exit code is a
runtime error. It re-executes itself with `PYTHONHASHSEED=0` when needed.

From Python (what `writ compile` uses; the implementation still runs in a subject process):

```python
from writ_runtime import api
report = api.verify(ir, root, impl=None, seed=0, cases=200, timeout_ms=1000, only=None)
report = api.lint(ir, root, seed=0, cases=200)
report = api.gaps(ir, root, seed=0, cases=200, max_per_fn=3)
```

## The referee and the subject

The process the CLI starts is the **referee**: it holds the contract, Hypothesis, the generated inputs, the
port fakes and their call logs, the snapshots of arguments, and the report. The implementation never runs
in it. The referee starts a **subject** process (`subject.py`, run as `python -s -P -` with its source on
stdin, the same interpreter, `PYTHONHASHSEED=0`, no `PYTHONPATH`, and no `WRIT*`/`HYPOTHESIS*` variables)
that imports the bound file and runs one call at a time over two private pipes (4-byte length + JSON).

- The subject never has the runtime package or Hypothesis loaded, and never sees the nonce or the result
  descriptor. Patching `json.dumps` or the fakes' call logs in the subject changes nothing the referee
  writes (adversarial cases 01, 02); `"writ_runtime" in sys.modules` is false there (case 04).
- Port arguments are proxies: each method call is sent to the referee, which records it in its own fake and
  answers sources and models; sink calls are sent without waiting for an answer.
- Results, raised errors and their fields, and the arguments after the call come back in a tagged encoding
  (`encode`/`decode` in `subject.py`, with size and depth limits) and are decoded against the contract's
  types as before. A subject that exits, sends something malformed or oversized, or stays silent past the
  per-call deadline is killed and restarted; the call is `V_CRASH` or `V_TIMEOUT`, never a pass. The
  deadline does not count time the referee spends answering port calls.
- After the generated cases, every case that returned or raised a declared error is replayed in a new
  subject process, in reverse order, with the same port responses. A different outcome is
  `V_NONDETERMINISTIC`: the answer depends on earlier calls, which repeating one case in the same process
  cannot reveal when a memo makes repeated calls agree (case 06).
- Some facts are only observable inside the subject: whether it mutated an argument it holds, and which
  clocks, files, or randomness it touched. The subject reports them and the referee checks what it gets,
  so `V_INPUT_MUTATED` and `V_AMBIENT` catch honest mistakes, but **an implementation that wants to hide an
  input mutation or an ambient access can do so**: it controls what its process sends back. The same goes
  for anything else measured inside the subject (stdout, the execution slice). Containment is the OS
  sandbox (`docs/trust.md`).

Per-call overhead is one round trip on the pipes plus one per source or model port call (sink calls are
sent without waiting). Verifying ledger at 200 cases takes 1.6-2.0 s (measured, Apple M4 Pro), of which
the fresh-process replay is about 0.1 s.

## How a function is verified

1. **Generation** (`strategies.py`). Hypothesis strategies come from the contract types. Refinements of
   common shapes become bounds (`a <= it <= b`, `len(it)` bounds, `it in {...}`, conjunctions, and
   `prev` bounds resolved per call); anything else is a filter. Collections hold at most 8 elements,
   unrefined strings 12 characters, and integers stay within 2^16 of their bounds (of 0 when unbounded),
   except in **large mode**: one input attempt in 16 draws unrefined strings of 60-120 characters,
   unrefined collections of 20-40 elements, integers over their whole range mixed with values near 2^31,
   2^32, 2^53, 2^63, and 2^64, and refined values at their bounds (`LARGE_*`, `NORMAL_INT`, and `BIG_INTS`
   in `strategies.py`). Shrinking leaves large mode when the failure does not need it.
   Strings mix a short ASCII alphabet, a wider alphabet with non-ASCII characters, and, one draw in three
   when the contract has string literals, text built from those literals (examples included), whole and
   character by character, which gives parser contracts inputs in their own syntax.
   Values of a named alias come mostly from a per-attempt pool of 1-4 values, and unrefined `str`/`int`
   share an anonymous pool, so map keys and lookups collide. Maps keyed by a pooled type include most
   pool members. Values written in `examples:` seed the pools and parameters, and the contract's string
   literals seed the `str` pool.
2. **Error regions.** When a function has `raises ... when` conditions that depend only on its
   arguments, each case either draws freely, targets "no condition holds" (the only region where
   `ensures` runs, which gets an extra quarter of the cases), or targets one condition, retrying up to
   30 times and preferring non-empty collections. A `requires` clause that bounds one argument alone
   (`len(txs) <= 8`) narrows that argument's generator; the clause is still checked. This is what lets
   200 cases reach both the `ensures` path and every error path of `ledger`.
3. **The call** (`runner.py`, `ports.py`, `subjects.py`). Arguments are converted to native values
   (reference §3) and sent to the subject. Ports get recording fakes in the referee: sinks record, sources
   draw from Hypothesis (respecting `prev`), models run the contract's bodies. The subject captures stdout
   and stderr, arms the ambient guards, and runs async implementations on a private event loop.
4. **Checks** (`session.py`). Every check of reference §5.2 plus `requires`, `raises` (`when` evaluated
   after the call), `ensures`, `on raise`, examples, and laws. Determinism is checked by re-running the
   case with the recorded port responses in the same subject, and by the fresh-process replay above.
   Each function entry reports `returned`: the generated cases that returned normally on an input other
   than an example's own (an implementation that memorizes the examples returns on those and raises
   elsewhere). When it is 0 for a function with `ensures`, the entry warns `W_NO_RETURN`; the CLI fails
   `--ci` on it, since the postconditions never ran on a generated input.
   The bound file is also read statically for code that inspects its environment (`sys.modules`, frames,
   `gc`, closures, `os.environ`, `/proc`, names like `writ` or `hypothesis`); each line found is a
   `W_INTROSPECTION` warning on the functions it belongs to (`introspection.py`).
5. **Shrinking** (`engine.py`). A first pass runs all cases and records the first case per violation
   code. Each code is then searched again with the same seed and shrunk by Hypothesis, so a report has
   at most one violation per code per function, each minimal. Timeouts and nondeterminism are reported
   unshrunk. When every timeout of a function or law came from large mode and all normal-size cases
   finished, the timeout is the warning `W_TIMEOUT_LARGE` instead of `V_TIMEOUT`: it names the argument
   most likely used as a size or a count (the integer of largest magnitude, else the longest string or
   collection) and suggests bounding it with `where it <= N`. The shrunk case is re-run under `sys.settrace` for the `trace` slice (last 12 lines of the
   bound file, changed locals).

Contract expressions are compiled once to closures (`evaluator.py`) with Python semantics. A contract
expression that fails to evaluate is reported as `E_EVAL` against its contract line, never as a
violation.

## Ambient effects (`ambient.py`)

In the subject, while implementation code runs: files, sockets, subprocesses, `input()`, and environment writes are
blocked through an audit hook (imports stay allowed, including lazy imports inside functions); `time`,
`datetime.now/utcnow/today`, module-level `random`, unseeded `random.Random()`, `os.urandom`, and
`os.environ` reads are stubbed with deterministic values. Any of these is `V_AMBIENT`. Writes, dups,
and closes of the subject's pipe descriptors (and, in the referee, of the result descriptor) fail. These
are tripwires inside the subject, not containment; see `docs/trust.md`.

## lint and gaps

`lint` measures `requires` acceptance (`W_REQUIRES_RESTRICTIVE` below 5%) and runs trivial
implementations against the contract: programs with no logic of their own. They always raise one
declared variant, or answer the examples from a lookup table and otherwise return an argument of the
result type, the zero value, an `==` example's constant, or none, or raise a variant that has no `when`.
They never evaluate the contract, not even its `raises ... when` conditions, so a state machine or a
validator whose examples and conditions pin every outcome is not called weak. `weak` has one entry per
function (the first trivial program that passes; `also` lists the others).

`gaps` mutates the bound module with `ast` and asks about the behavior the contract leaves open
(`gaps.py`, `mutate.py`, `conventions.py`).

- **Sites.** Single-token edits (comparison and arithmetic swaps, integer constants ±1, `and`/`or`,
  negated conditions, removed call statements, a call replaced by its argument or receiver, return value
  replaced by `None`) are one-alternative sites. Convention sites hold the alternatives a careful engineer
  would ask about: rounding (`a // b`, `int()`, `round()`, `math.floor/ceil/trunc`, `decimal.ROUND_*`
  under floor, ceiling, truncation, half up, half away from zero, half to even, computed exactly),
  inclusive or exclusive range ends, sorted / input / reverse order, string parameters stripped or
  lowercased on entry, and sequencing (adjacent statements swapped, two loops over the same items merged
  into one pass, a check-and-apply loop split into a checking pass first).
- **Kill.** Alternatives on lines the function never executes are skipped; the rest are killed by
  examples, a small fuzz budget, and laws. The fuzz also runs the current implementation, so a site
  whose survivors never differed from it gets only a short witness search.
- **One decision per question.** A question focuses on one pair of behaviors nothing has told apart (the
  current implementation against the most plausible alternative first; for rounding: half up, half away
  from zero, half to even, then the directed modes). Hypothesis searches for an input where the two
  differ while both satisfy the full contract, steered by a probe (a copy of the code that counts
  fractional and exact-half quotients or operands equal to a range end) and shrunk onto the pair's
  decision boundary, e.g. an exact `x.5`. Then the witness is made readable: collection elements
  deleted, integers replaced by natural values (0, 1, 2, 5, 10, ..., the code's constants and their
  halves), strings renamed to `"a"`, `"b"`, ... or to readable or accented words when the content
  matters (`slugify("Café")`). Each change is re-run and kept only while the two still differ.
- **Options.** Every surviving alternative runs on the witness; the question has one option per
  recordable outcome (A is the current implementation's, naming the alternatives that agree with it), so
  one answer can rule out several conventions. Convention sites come first, then token sites by line
  (one question per line); a convention site may get a follow-up for a pair the first question left
  together. At most `--max-per-fn` questions per function.
- **Unrecordable.** Differences that show only in port calls cannot be written as an example, so they
  are not asked; the report lists them under `unrecordable` (`fn`, readable `call`, `site`, `reason`).

`verify` counterexamples get the same readability passes after Hypothesis shrinks them (collection
elements, then strings), each re-run and kept only when the same check still fails the same way. Maps are
rendered with sorted keys.

## Development

```
cd runtimes/python
uv sync
uv run pytest
```

`tests/test_examples.py` is the acceptance suite: every reference implementation passes at seeds 0-4 and
every seeded bug is caught with a code its `expect.toml` lists, using the committed IR snapshots.
`tests/writ_ir_builder.py` is a test-only helper that builds IR from small `.writ` sources for unit
tests; it is not a parser.
