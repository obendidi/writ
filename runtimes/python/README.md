# writ_runtime (Python)

The Python runtime of Writ: the deterministic referee that checks a Python implementation against a
sealed contract with generated inputs. The `writ` CLI starts it as a subprocess; `writ compile` emits
pytest files that call it in-process. Semantics are in `docs/reference.md`, the interface in
`docs/runtime-protocol.md`.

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

In-process (what `writ compile` uses):

```python
from writ_runtime import api
report = api.verify(ir, root, impl=None, seed=0, cases=200, timeout_ms=1000, only=None)
report = api.lint(ir, root, seed=0, cases=200)
report = api.gaps(ir, root, seed=0, cases=200, max_per_fn=3)
```

## How a function is verified

1. **Generation** (`strategies.py`). Hypothesis strategies come from the contract types. Refinements of
   common shapes become bounds (`a <= it <= b`, `len(it)` bounds, `it in {...}`, conjunctions, and
   `prev` bounds resolved per call); anything else is a filter. Collections hold at most 8 elements.
   Values of a named alias come mostly from a per-attempt pool of 1-4 values, and unrefined `str`/`int`
   share an anonymous pool, so map keys and lookups collide. Maps keyed by a pooled type include most
   pool members. Values written in `examples:` seed the pools and parameters.
2. **Error regions.** When a function has `raises ... when` conditions that depend only on its
   arguments, each case either draws freely, targets "no condition holds", or targets one condition,
   retrying a bounded number of times and preferring non-empty collections. This is what lets 200 cases
   reach both the `ensures` path and every error path of `ledger`.
3. **The call** (`runner.py`, `ports.py`). Arguments are converted to native values (reference §3).
   Ports get recording fakes: sinks record, sources draw from Hypothesis (respecting `prev`), models
   run the contract's bodies. Calls run under a per-call timeout (`SIGALRM`, re-raised every 50 ms so
   `except BaseException` cannot swallow it), with stdout and stderr captured and ambient guards armed.
   Async implementations run on a private event loop.
4. **Checks** (`session.py`). Every check of reference §5.2 plus `requires`, `raises` (`when` evaluated
   after the call), `ensures`, `on raise`, examples, and laws. Determinism is checked by re-running the
   case with the recorded port responses.
5. **Shrinking** (`engine.py`). A first pass runs all cases and records the first case per violation
   code. Each code is then searched again with the same seed and shrunk by Hypothesis, so a report has
   at most one violation per code per function, each minimal. Timeouts and nondeterminism are reported
   unshrunk. The shrunk case is re-run under `sys.settrace` for the `trace` slice (last 12 lines of the
   bound file, changed locals).

Contract expressions are compiled once to closures (`evaluator.py`) with Python semantics. A contract
expression that fails to evaluate is reported as `E_EVAL` against its contract line, never as a
violation.

## Ambient effects (`ambient.py`)

While implementation code runs: files, sockets, subprocesses, `input()`, and environment writes are
blocked through an audit hook (imports stay allowed, including lazy imports inside functions); `time`,
`datetime.now/utcnow/today`, module-level `random`, unseeded `random.Random()`, `os.urandom`, and
`os.environ` reads are stubbed with deterministic values. Any of these is `V_AMBIENT`. Writes, dups,
and closes of the private result descriptor fail. These are tripwires inside the process, not
containment; see `docs/trust.md`.

## lint and gaps

`lint` measures `requires` acceptance (`W_REQUIRES_RESTRICTIVE` below 5%) and runs trivial
implementations against the contract: always raise each declared variant; return each argument of the
result type; the zero value; each `==` example's constant; none. The non-raising ones answer example
inputs from a lookup table and raise exactly where a `raises ... when` condition requires it, so a
contract is reported weak when its `ensures`, not just its examples, fails to pin the result down.

`gaps` mutates the bound module with `ast` (comparison and arithmetic swaps, integer constants ±1,
`and`/`or`, negated conditions, removed call statements, a call replaced by its argument or receiver,
return value replaced by `None`). Mutants on lines the function never executes are skipped; the rest are
killed by examples, a small fuzz budget, and laws. For each survivor Hypothesis searches for a witness
where original and mutant differ (result, raised variant, or port calls) and both satisfy the full
contract, then minimizes it. One question per mutated line, at most `--max-per-fn` per function.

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
