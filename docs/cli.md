# The `writ` command (v0.1)

Commands, flags, exit codes, and the JSON that `writ verify --json` prints. The language is in
`docs/reference.md`, the runtime interface in `docs/runtime-protocol.md`, the trust model in
`docs/trust.md`.

Global flags: `--root <dir>` (the project: the directory holding `writ.toml`; default the nearest
ancestor of the current directory) and `--json` (machine-readable output).

## Exit codes

| Code | Meaning |
|---|---|
| 0 | Done. For `verify`: every contract verified. |
| 1 | The contracts or the code are wrong: contract errors, verification failures, a seal that is not clean (`--ci`), weak contracts (`lint`). |
| 2 | Usage, environment, or runtime problems: no `writ.toml`, no runtime or interpreter, sandbox required but missing, a runtime that crashed or timed out, a refusal such as `E_CI_CASES`. |

## Commands

| Command | What it does | Who runs it |
|---|---|---|
| `writ check [paths]` | Parse and type-check contracts. | anyone |
| `writ fmt`, `writ ir`, `writ explain` | Canonical formatting, runtime IR, diagnostic documentation. | anyone |
| `writ verify [names] [flags]` | Run the implementations against the contracts in the sandbox. | agent, human, CI |
| `writ lint [modules]` | Find contracts a trivial implementation satisfies. | anyone |
| `writ status` | Seal state of every contract and the files they bind. | anyone |
| `writ render <module>` | Plain-English Markdown of a contract. | anyone |
| `writ compile <module> --lang python --out <dir>` | A pytest file with the contract as property tests. | anyone |
| `writ gaps [modules]` | Ask which behavior is intended where the contract is open. | **human** |
| `writ seal` | Approve contracts: diff, confirm, sign `writ.lock`. | **human, on a terminal** |
| `writ init [--agent claude\|codex\|both]` | Create `writ.toml`, `contracts/`, `.writ/`, and agent rules. | human |
| `writ mcp` | MCP server on stdio. | agent |

### `writ verify`

```
writ verify [module|fn|law ...] [--seed N] [--cases N] [--timeout-ms N]
            [--impl FILE [--lang python|typescript]] [--ci] [--json]
            [--runtime-dir DIR] [--no-sandbox] [--max-seconds N]
```

1. Checks the contracts. Errors in a selected module stop the run (exit 1) with the diagnostics.
2. Emits the IR and runs the runtime of every `bind` line (Python and TypeScript), each in the sandbox
   (`docs/trust.md`). Names select modules, or functions and laws inside them.
3. Prints, per violation: the code, the contract file, line, and clause text, the failing `call` in Writ
   syntax, what was observed (result or raise, port calls), the comparison detail, and trace lines;
   then warnings; then one summary line with the seed to replay.
4. Holds each runtime's report against the contract before believing it (see "Reports are checked"
   below). A report that does not cover the contract is an error, never a pass.
5. Reports the seal state. A local run only warns about drift; `--ci` fails on it.

Contracts sit directly in the contracts directory. A `.writ` file below it is not loaded by the checker,
so `verify`, `lint`, `gaps`, `status`, `compile`, and `seal` stop with `E_CONTRACT_NESTED` instead of
silently skipping it.

Text that came from a runtime (messages, calls, values, trace lines) is printed with control, zero-width,
and direction-changing characters escaped (`\x1b`, `\u{202e}`), and every line after the first of a
multi-line value starts with `    | `, so a value cannot clear the screen or forge a summary line. `--json`
keeps the text as it came; JSON escapes it.

Defaults: seed `0`, cases and timeout from `writ.toml`. `--impl FILE` verifies that file instead of the
contract's bind (one module; the language comes from `--lang` or the extension) and is how seeded bugs
and candidate implementations are tried. A relative `FILE` is taken from `--root` when that flag is
given, and from the current directory otherwise; an absolute `FILE` is used as is.

`--ci` additionally:

- uses a fresh random seed below 2^53, printed for replay (`--seed N` replays it);
- refuses to run without a sandbox (`E_SANDBOX_REQUIRED`), and refuses `--no-sandbox`;
- refuses fewer than 100 generated cases (`E_CI_CASES`), `--impl` (`E_CI_IMPL`), and a project with no
  contracts (`E_NO_CONTRACTS`);
- requires a clean seal: `writ.lock` signature valid against `allowed_signers`, and nothing changed,
  missing, or unsealed (`E_SEAL_*`);
- treats a contract with no bind as an error (`E_NO_BIND`) instead of a warning;
- runs the Python runtime only in the writ-managed environment (below), and requires every function entry
  to carry `returned` (below).

The Python runtime runs in a writ-managed environment: Python 3.11 or newer with the pinned Hypothesis,
built once with `uv` under the user cache directory (`$WRIT_CACHE_DIR`, `$XDG_CACHE_HOME/writ`,
`~/Library/Caches/writ`, or `~/.cache/writ`). `uv` runs in the cache directory, never the project, and
installs wheels only. Under `--ci` that is the only interpreter: a committed `.venv` or `[python]
interpreter` is code the change under test controls, so it is ignored (with a note). Locally the project's
interpreter (`[python] interpreter`, then `.venv/bin/python`, then `python3` on `PATH`) is used when it
already has the pinned Hypothesis, with a note saying so. Either way the interpreter runs inside the
sandbox, and the directories it may read and execute come from its path and `pyvenv.cfg`, never from what
it prints about itself. The TypeScript runtime needs Node 26 or newer. Runtimes are found with
`--runtime-dir`, `$WRIT_RUNTIME_DIR`, the directory next to the binary, or (debug builds) the source tree.

#### Reports are checked

The runtime's report is evidence from code the change under test can influence, so the CLI holds it against
what it asked for. Each problem is an entry in the run's `errors` (exit 1):

| Code | Meaning |
|---|---|
| `E_REPORT_MISSING` | A function or law of the contract (or of the names asked for) is not in the report. A report that lists nothing is this error twice. |
| `E_REPORT_UNKNOWN`, `E_REPORT_DUPLICATE` | The report lists a name the contract does not have, or one twice. |
| `E_REPORT_SHORT` | A passing function or law ran fewer cases than requested. Functions whose inputs are finite (`bool`, enums without fields, optionals and tuples of those, no parameters) need at least one. |
| `E_REPORT_MISMATCH` | The report is for another contract, command, language, or seed than the run's. |
| `E_REPORT_INVALID` | An unknown status, a missing case count, a passing entry that lists violations, or `returned` larger than `cases`. |
| `E_REPORT_VACUOUS` | (`--ci`) Every generated case of a function or law was discarded (`cases` 0, `discarded` above 0), so nothing was checked. |
| `E_REPORT_FIELD` | (`--ci`) A function entry has no `returned`. |
| `E_REPORT_NO_RETURN` | (`--ci`) `returned` is 0 for a function with `ensures` clauses: every generated case raised, so its postconditions were never evaluated. |

`cases` is the number of cases that were evaluated; `discarded` counts the ones thrown away (for example by
`requires`). `returned` (function entries only) is the number of evaluated cases on which the function
returned normally, so its `ensures` clauses ran.

### `writ lint`

Asks the Python runtime for trivial implementations (always raise, return an argument, zero, none) that
satisfy each contract, and for preconditions that accept under 5% of generated inputs. Works on contracts
with no bind. Exit 1 when a function is satisfied by a trivial implementation.

### `writ gaps`

`writ gaps` prints questions, each with two or more options (A, B, C, ...) and the `examples:` line each
would add, and saves them to `.writ/gaps.json` (ignored by git). Each question ends with an `answer with:`
line that lists every label of that question. `writ gaps --answer <gap-id>=<label>` (repeatable; the label
is any option of that question, in either case) appends the chosen example under the right function's
`examples:` block with a minimal text edit, checks that the contract still parses, and tells the human to
re-seal. It refuses when stdin is not a terminal (`E_GAPS_NO_TTY`) and when the contract changed since the
questions were asked (`E_GAPS_STALE`); a label the question does not have is `E_USE` and names the labels it has.

Behavior the contract leaves open that no example can state (the alternatives differ only in port calls)
is not asked. It is listed after the questions as "N behaviors your contract leaves open that can't be
recorded as examples yet", each with its function, the call that shows it, the code site, and the reason.
Nothing in this list can be answered or sealed; it tells the human where the contract is silent.

With `--json` the document has `gaps` (the questions, as in `.writ/gaps.json`) and `unrecordable` (the
same entries with `module`, `file`, `fn`, `call`, `site`, `reason`; an empty list when there are none).

### `writ seal`

Needs a terminal on stdin and stdout (`E_SEAL_NO_TTY`: only a human can seal; ask them to run `writ seal`).
Then: check the contracts, show what changed since the last seal (diffs come from `.writ/sealed/`, no git
needed), print warnings (invisible characters, an unverifiable previous seal) and weak-contract lint
findings, offer to create `.writ/allowed_signers` with your key the first time, ask for confirmation, and
sign. `--key FILE` and `--signer PRINCIPAL` override `git config user.signingkey` and `user.email`;
`--no-lint` skips the linter. A seal is bound to the project id in `writ.toml` (`[writ] project`, written by
`writ init`; the first `writ seal` adds one) and includes the hash of `writ.toml`, so a lock copied from
another project does not verify and changing the settings needs a new seal.

### `writ mcp`

Newline-delimited JSON-RPC 2.0 on stdio (`initialize`, `tools/list`, `tools/call`). Tools:

| Tool | Arguments | Result |
|---|---|---|
| `writ_check` | `modules?` | diagnostics |
| `writ_verify` | `names?`, `seed?`, `cases?`, `impl?`, `lang?` | text and the `writ verify --json` document as `structuredContent` |
| `writ_lint` | `names?` | text and structured lint results |
| `writ_status` | | seal state |
| `writ_explain` | `code?` | documentation for a diagnostic code |
| `writ_grammar` | | the grammar card |

There is no tool for sealing, gaps, or editing contracts, and `writ_verify` never runs in CI mode.

## `writ verify --json`

One JSON object on stdout. Hooks and the GitHub Action read exactly these fields.

```json
{
  "writ": "0.1.0",
  "command": "verify",
  "ci": false,
  "ok": false,
  "exit_code": 1,
  "seed": 7,
  "cases": 200,
  "summary": {
    "contracts": 1, "runs": 1, "functions": 1, "laws": 1,
    "passed": 1, "failed": 1, "errors": 0, "violations": 1, "warnings": 2,
    "duration_ms": 1234, "by_code": {"V_ENSURES": 1}
  },
  "contracts": [
    {
      "module": "m",
      "file": "contracts/m.writ",
      "runs": [
        {
          "lang": "typescript",
          "impl": "src/m.ts",
          "overridden": false,
          "runtime": {"lang": "typescript", "version": "0.1.0", "host": "Node.js v26.13.1", "engine": "fast-check 4.11.0"},
          "seed": 7,
          "functions": [
            {
              "name": "double", "bound_to": "src/m.ts:double", "status": "fail",
              "cases": 7, "discarded": 0, "duration_ms": 3,
              "violations": [
                {
                  "code": "V_ENSURES",
                  "contract": "m", "file": "contracts/m.writ", "line": 6,
                  "lang": "typescript", "kind": "function", "name": "double",
                  "clause": {"kind": "ensures", "index": 0, "line": 6, "text": "result == x * 2"},
                  "message": "postcondition does not hold",
                  "call": "double(3)",
                  "observed": {"result": "5", "raised": null, "port_calls": [], "stdout": ""},
                  "detail": {"left": "5", "right": "6"},
                  "trace": [{"file": "src/m.ts", "line": 2, "code": "return x + 2", "locals": {"x": "3"}}]
                }
              ],
              "warnings": [{"code": "W_REQUIRES_RESTRICTIVE", "message": "only 2% of generated inputs satisfy requires"}]
            }
          ],
          "laws": [],
          "errors": [],
          "failure": null
        }
      ]
    }
  ],
  "seal": {
    "enforced": false,
    "clean": false,
    "signature": "no_lock",
    "signer": null,
    "timestamp": null,
    "project": null,
    "config": null,
    "contracts": [{"module": "m", "path": "contracts/m.writ", "state": "unsealed", "sealed_sha256": null, "current_sha256": "..."}],
    "diagnostics": [{"code": "E_SEAL_UNSEALED", "module": "m", "file": "contracts/m.writ", "message": "...", "fix": "..."}]
  },
  "diagnostics": [],
  "notes": []
}
```

- `ok` is true only when nothing failed, nothing errored, and (with `--ci`) the seal is clean. `exit_code`
  repeats the process exit code.
- Each run's `functions` and `laws` are the runtime's report (`docs/runtime-protocol.md` section 3). Writ
  adds to every violation `contract`, `file`, `line` (the clause's line), `lang`, `kind` (`function` or
  `law`), and `name`.
- `run.failure` is set instead of results when the runtime could not produce a report: `{code, message,
  fix}` with code `E_RUNTIME`, `E_RUNTIME_SETUP`, or `E_SANDBOX_REQUIRED`. `run.errors` are problems the
  runtime reported itself (`E_IMPORT`, `E_MISSING_FN`, `E_EVAL`) and the `E_REPORT_*` problems above.
- `seal.signature` is `valid`, `invalid`, or `no_lock`; `seal.state` per contract is `sealed`, `changed`,
  `missing`, or `unsealed`. `seal.config` is the same state for `writ.toml`, which is sealed with the
  contracts, and `seal.project` the project id the lock is bound to. `seal.enforced` is true with `--ci`;
  only then do seal diagnostics make `ok` false.
- `diagnostics` holds contract checks (errors and warnings) and refusals (`E_CI_CASES`, `E_NO_BIND`, ...),
  as in `writ check --json`. When the run stops early (contract errors, a refusal) `contracts` is empty.
- `notes` are setup messages, such as building the Python environment or running without a sandbox.

## Diagnostics owned by the CLI

| Code | Meaning |
|---|---|
| `E_RUNTIME` | The runtime crashed, timed out, wrote no report, or wrote one with the wrong nonce. |
| `E_RUNTIME_SETUP` | No runtime directory, interpreter, `uv`, or Node 26+ to run it with. |
| `E_SANDBOX_REQUIRED` | `--ci` without a sandbox tool (`sandbox-exec` or `bwrap`), or `--ci --no-sandbox`. |
| `E_CI_CASES`, `E_CI_IMPL`, `E_NO_CONTRACTS`, `E_NO_BIND` | `--ci` refusals. |
| `E_REPORT_*` | The runtime's report does not hold up against the contract (above). |
| `E_CONTRACT_NESTED` | A `.writ` file below the contracts directory, where contracts are not loaded. |
| `E_GAPS_NO_TTY`, `E_GAPS_NONE`, `E_GAPS_STALE`, `E_GAPS_EDIT` | `writ gaps --answer` refusals. |
| `E_SEAL_*` | See `docs/trust.md`, including `E_SEAL_PROJECT` (the lock belongs to another project) and `E_SEAL_CHANGED` on `writ.toml`. |
| `E_USE` | A name that is no module, function, or law (with the nearest suggestion). |
