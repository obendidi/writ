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
4. Reports the seal state. A local run only warns about drift; `--ci` fails on it.

Defaults: seed `0`, cases and timeout from `writ.toml`. `--impl FILE` verifies that file instead of the
contract's bind (one module; the language comes from `--lang` or the extension) and is how seeded bugs
and candidate implementations are tried.

`--ci` additionally:

- uses a fresh random seed below 2^53, printed for replay (`--seed N` replays it);
- refuses to run without a sandbox (`E_SANDBOX_REQUIRED`), and refuses `--no-sandbox`;
- refuses fewer than 100 generated cases (`E_CI_CASES`), `--impl` (`E_CI_IMPL`), and a project with no
  contracts (`E_NO_CONTRACTS`);
- requires a clean seal: `writ.lock` signature valid against `allowed_signers`, and nothing changed,
  missing, or unsealed (`E_SEAL_*`);
- treats a contract with no bind as an error (`E_NO_BIND`) instead of a warning.

The Python runtime uses the project's interpreter (`[python] interpreter`, then `.venv/bin/python`, then
`python3`) when it has the Hypothesis version the runtime pins; otherwise a writ-managed environment built
once with `uv` under the user cache directory (`$WRIT_CACHE_DIR`, `$XDG_CACHE_HOME/writ`,
`~/Library/Caches/writ`, or `~/.cache/writ`). The TypeScript runtime needs Node 26 or newer. Runtimes are
found with `--runtime-dir`, `$WRIT_RUNTIME_DIR`, the directory next to the binary, or (debug builds) the
source tree.

### `writ lint`

Asks the Python runtime for trivial implementations (always raise, return an argument, zero, none) that
satisfy each contract, and for preconditions that accept under 5% of generated inputs. Works on contracts
with no bind. Exit 1 when a function is satisfied by a trivial implementation.

### `writ gaps`

`writ gaps` prints questions, each with options A and B and the `examples:` line each would add, and saves
them to `.writ/gaps.json` (ignored by git). `writ gaps --answer <gap-id>=A|B` (repeatable) appends the
chosen example under the right function's `examples:` block with a minimal text edit, checks that the
contract still parses, and tells the human to re-seal. It refuses when stdin is not a terminal
(`E_GAPS_NO_TTY`) and when the contract changed since the questions were asked (`E_GAPS_STALE`).

### `writ seal`

Needs a terminal on stdin and stdout (`E_SEAL_NO_TTY`: only a human can seal; ask them to run `writ seal`).
Then: check the contracts, show what changed since the last seal (diffs come from `.writ/sealed/`, no git
needed), print warnings (invisible characters, an unverifiable previous seal) and weak-contract lint
findings, offer to create `.writ/allowed_signers` with your key the first time, ask for confirmation, and
sign. `--key FILE` and `--signer PRINCIPAL` override `git config user.signingkey` and `user.email`;
`--no-lint` skips the linter.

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
  runtime reported itself (`E_IMPORT`, `E_MISSING_FN`, `E_EVAL`).
- `seal.signature` is `valid`, `invalid`, or `no_lock`; `seal.state` per contract is `sealed`, `changed`,
  `missing`, or `unsealed`. `seal.enforced` is true with `--ci`; only then do seal diagnostics make `ok`
  false.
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
| `E_GAPS_NO_TTY`, `E_GAPS_NONE`, `E_GAPS_STALE`, `E_GAPS_EDIT` | `writ gaps --answer` refusals. |
| `E_SEAL_*` | See `docs/trust.md`. |
| `E_USE` | A name that is no module, function, or law (with the nearest suggestion). |
