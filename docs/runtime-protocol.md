# Runtime protocol (v0.1)

The `writ` CLI (Rust) parses and checks contracts. Language runtimes run the implementation and the
generated cases. This document is the interface between them. `crates/writ-syntax/src/ast.rs` is the
source of truth for the IR declaration shapes.

## 1. Contract IR (`writ ir <module> --json`)

One JSON object per contract module:

```json
{
  "writ_ir": 1,
  "module": "ledger",
  "source": {"path": "contracts/ledger.writ", "sha256": "<hex of the file bytes>"},
  "binds": [{"lang": "python", "path": "src/ledger.py", "naming": "verbatim", "span": {}}],
  "types":    {"Account": "<TypeDecl>", "Transfer": "<TypeDecl>"},
  "enums":    {"LedgerError": "<EnumDecl>"},
  "variants": {"UnknownAccount": "LedgerError", "SelfTransfer": "LedgerError", "Insufficient": "LedgerError"},
  "ports":    {"Events": "<PortDecl>"},
  "defs":     {"fee": "<DefDecl>", "step": "<DefDecl>"},
  "fns":      {"apply_batch": "<FnDecl>"},
  "laws":     ["<LawDecl>"],
  "origins":  {"Account": "ledger", "Cents": "ledger"}
}
```

- Declarations are the serde serialization of the AST types (`TypeDecl`, `EnumDecl`, `PortDecl`, `DefDecl`,
  `FnDecl`, `LawDecl`). Tables include every name visible in the module, imported ones included; `origins`
  says which module each came from. Names are unique within a module's scope (the checker guarantees it).
- Declarations imported from another module keep the spans and ExprIds of their own file. ExprIds are
  unique only within one source file, so runtimes must not key caches on ExprId alone (use the object, or
  `origins[name]` plus the id); a span's line refers to the file of the module in `origins`.
- The IR is only emitted for contracts that pass `writ check` with no errors, so runtimes may assume names
  resolve, arities match, and expressions are well typed.
- Serde encodings to know:
  - `Expr` is flattened: `{"id": 7, "span": {...}, "e": "binary", "op": "add", "left": {...}, "right": {...}}`.
  - `Compare.rest` is a list of `[op, expr]` pairs: `{"e": "compare", "first": {...}, "rest": [["lt", {...}]]}`.
  - `TypeExpr` is tagged with `"t"`: `{"t": "named", "name": {"name": "list", "span": {}}, "args": [...]}`;
    `{"t": "refined", "base": {...}, "pred": {...}}`; `{"t": "optional", "inner": {...}}`; `{"t": "tuple", "items": [...]}`.
  - `Item`s are not used in the IR tables (each table holds the inner declaration directly).
  - `Stmt` is tagged with `"s"` (`assign` / `return`), `FPart` with `"p"` (`lit` / `expr`), `Target` with `"k"`.
- Name resolution inside expressions (runtimes do this dynamically, in this order): local binders
  (comprehension targets, `def` params and assignments, `forall` binders, `it`, `result`, `error`, `prev`),
  function parameters, `defs`, `fns`, record `types` (as constructors), `variants`, `ports` (as constructors in
  examples), builtins.

## 2. Invocation

The CLI starts a runtime as a subprocess, inside an OS sandbox when available (see `docs/trust.md`):

```
<python> -m writ_runtime <command> [flags]
node <runtime_dir>/cli.mjs <command> [flags]
```

| Flag | Meaning |
|---|---|
| `--ir <path>` | IR JSON file for one contract module. |
| `--root <dir>` | Project root; bind paths are relative to it. |
| `--impl <path>` | Optional: implementation file overriding the contract's bind for this language (used to verify seeded bugs and benchmark candidates). |
| `--seed <u64>` | Seed for all generation. The same seed, IR, and implementation must give the same report. |
| `--cases <n>` | Generated cases per function and per law (default 200). |
| `--timeout-ms <n>` | Per-call time budget (default 1000). |
| `--only <name>` | Repeatable: restrict to these functions or laws. |
| `--result-fd <n>` | File descriptor to write the result to (default 3). |
| `--nonce <hex>` | Echoed in the result so output forged on stdout by the implementation cannot pass as a report. |

Commands: `verify` (both runtimes), `lint` and `gaps` (Python runtime only). `lint` and `gaps` take the
same flags; `gaps` adds `--max-per-fn <n>` (default 3) and needs a Python bind.

Exit code 0 means the runtime finished and wrote a report (which may contain failures). Any other exit
code is a runtime error; the CLI reports `E_RUNTIME` with the stderr tail.

## 3. Result

The runtime writes exactly one line to the result fd and closes it:

```json
{"nonce": "<hex>", "report": { ... }}
```

```json
{
  "runtime": {"lang": "python", "version": "0.1.0", "host": "CPython 3.12.7", "engine": "hypothesis 6.122.0"},
  "contract": "ledger",
  "command": "verify",
  "seed": 42,
  "functions": [
    {
      "name": "apply_batch",
      "bound_to": "src/ledger.py:apply_batch",
      "status": "pass",
      "cases": 200,
      "discarded": 3,
      "returned": 141,
      "duration_ms": 812,
      "violations": [],
      "warnings": []
    }
  ],
  "laws": [{"name": "slugify_is_idempotent", "status": "pass", "cases": 200, "discarded": 0, "violations": [], "warnings": []}],
  "errors": [],
  "lint": null,
  "gaps": null
}
```

- `returned`: how many executed cases returned normally (did not raise). `writ verify --ci` fails a function
  that has `ensures` clauses when `returned` is 0, because its postconditions were never evaluated, and
  treats a missing `returned` as a malformed report.
- `warnings`: `{"code", "message"}` entries that do not fail the run, e.g. `W_LAW_VACUOUS` (every case
  discarded) or `W_REQUIRES_RESTRICTIVE`. A function or law with only warnings has status `pass`.
- `status`: `pass`, `fail` (one or more violations), or `error` (could not run: missing function, import
  error, contract evaluation error).
- `errors`: problems not tied to one case: `{"code": "E_IMPORT" | "E_MISSING_FN" | "E_EVAL" | "E_RUNTIME", "message", "detail"}`.
  `E_EVAL` carries the contract line that failed to evaluate.

### 3.1 Violation

At most one violation per code per function: the first found, shrunk to a minimal case.

```json
{
  "code": "V_ENSURES",
  "clause": {"kind": "ensures", "index": 0, "line": 37, "text": "result == fold(step, balances, txs)"},
  "message": "postcondition does not hold",
  "call": "apply_batch({\"a\": 10, \"b\": 0}, [Transfer(src=\"a\", dst=\"b\", amount=10, fee_bps=30)])",
  "observed": {
    "result": "{\"a\": 0, \"b\": 10}",
    "raised": null,
    "port_calls": ["events.emit(\"TX:a->b:10\")"],
    "stdout": ""
  },
  "detail": {"left": "{\"a\": 0, \"b\": 10}", "right": "{\"a\": -1, \"b\": 10}"},
  "trace": [
    {"file": "src/ledger.py", "line": 16, "code": "fee = t[\"amount\"] * t[\"fee_bps\"] // 10_000", "locals": {"fee": "0"}}
  ]
}
```

- `call` is valid Writ source, so the human or agent can paste it into `examples:`. Port arguments are
  shown as port constructors when their scripted returns or state matter, and omitted otherwise.
- All values in reports are rendered as Writ literals (records as `Transfer(src="a", ...)`, unit
  variants as bare names, sets as `{1, 2}` / `set()`).
- `detail` is present for failed comparisons: the evaluated left and right sides (for chains, the
  failing pair).
- `trace` (Python only): a bounded execution slice of the failing call, at most 12 lines from the bound
  implementation file, each with the locals that changed on that line (values truncated to 80 chars).

### 3.2 Lint (`lint` command)

```json
{
  "requires_acceptance": {"apply_batch": 0.94},
  "weak": [{"fn": "apply_batch", "impl": "always raises Insufficient", "message": "a function that always raises Insufficient satisfies this contract"}],
  "warnings": [{"code": "W_REQUIRES_RESTRICTIVE", "fn": "apply_batch", "message": "only 2% of generated inputs satisfy requires"}]
}
```

Trivial implementations the linter tries for each function: always raise each declared variant; return
each argument whose type matches the return type; return the zero value of the return type; return the
result of each `==` example (constant); return `none`. Any of them passing all checks is a `weak` entry.
`W_REQUIRES_RESTRICTIVE` fires below 5% acceptance.

### 3.3 Gaps (`gaps` command)

```json
[
  {
    "id": "slugify-1",
    "fn": "slugify",
    "call": "slugify(\"Café\")",
    "question": "Your contract allows two different results for this input. Which is right?",
    "options": [
      {"label": "A", "source": "current implementation", "outcome": "returns \"cafe\""},
      {"label": "B", "source": "mutant: src/slug.py:6 normalize(...) replaced by its argument", "outcome": "returns \"caf\""}
    ],
    "examples": {"A": "slugify(\"Café\") == \"cafe\"", "B": "slugify(\"Café\") == \"caf\""}
  }
]
```

A gap is reported only with a witness: an input on which the current implementation and a surviving
mutant produce different observable outcomes (result, raised variant, or port calls) while both satisfy
the full contract on that input. Mutants with no witness within budget are treated as equivalent and
dropped. Gaps are clustered by mutated line; at most `--max-per-fn` per function.
