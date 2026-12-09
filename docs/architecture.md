# Architecture (v0.1)

```
  human ──approves──▶ contracts/*.writ ──writ seal (SSH-signed)──▶ writ.lock
                            │
  agent ──writes──▶ src/*.py | src/*.ts          CI: writ verify --ci (fresh seed, checks signature)
                            │
                  writ verify / gaps / lint
                            │
          ┌─────────────────┴──────────────────┐
     Rust CLI (writ)                       runtimes (subprocess, OS sandbox)
     parse · check · fmt · lint rules      Python: verify · lint · gaps (Hypothesis)
     IR emission · seal · MCP · render     Node:   verify (fast-check)
     sandbox launch · report formatting    implementation runs here; results on a private fd
```

## Components and owners

| Path | Owner | What it does |
|---|---|---|
| `crates/writ-syntax` | frontend | Lexer, parser, AST (`ast.rs` is the shared IR contract), canonical formatter that keeps comments, diagnostics type. |
| `crates/writ-check` | frontend | Imports, name resolution, type checking, contract-level rules, IR emission. |
| `crates/writ-cli/src/cmd/{check,fmt,ir,explain}.rs` | frontend | Those subcommands. |
| `runtimes/python` | python-runtime | `writ_runtime` package: IR loading, expression evaluator with Python semantics, Hypothesis strategies from types, port fakes, the checks in reference §5.2, shrinking via Hypothesis, execution slices, lint, gaps (mutation schemata + witness search), report writing. |
| `runtimes/node` | node-runtime | Same `verify` contract for TypeScript/JavaScript with fast-check; Python semantics for contract expressions. |
| `crates/writ-cli/src/cmd/{verify,gaps,lint,seal,status,init,compile,render,mcp}.rs`, `crates/writ-seal`, `integrations/` | orchestration | Runtime discovery and sandboxed launch, report formatting, seal/lock/signatures, agent integrations (Claude Code plugin, Codex), GitHub Action, MCP server. |
| `examples/` | coordinator | Golden contracts, reference implementations, seeded bugs with expected codes (`expect.toml`). |
| `lang/` | native side track | Preview native implementation language (`.wr`). Not part of v0.1 launch. |

## Contract between components

- `docs/reference.md`: the language. Any behavior change starts there.
- `crates/writ-syntax/src/ast.rs`: AST and IR shape. Changing it changes the wire format for both runtimes.
- `docs/runtime-protocol.md`: IR document layout, runtime invocation flags, report schema.

## Key flows

**Agent loop.** The agent drafts or edits implementation code, calls `writ verify` (CLI or MCP tool
`writ_verify`), reads the shrunk counterexample, and repeats until green. It cannot change sealed
contracts. In Claude Code, a Stop hook runs `writ verify` and blocks the agent from finishing while
contracts fail.

**Plan mode.** The agent drafts or changes a contract, runs `writ check` and `writ lint`, and presents
the contract diff to the human. The human runs `writ seal`, which lints, shows the diff since the last
seal, asks for confirmation on a TTY, and signs.

**Gap interview.** After verification passes, `writ gaps` asks the human (never the agent) which
behavior is intended on concrete inputs the contract leaves open. Each answer becomes an example in the
contract, which then needs a new seal.

**CI.** `writ verify --ci` checks every sealed contract against `writ.lock`, checks the lock's signature
against `allowed_signers`, runs verification with a fresh seed (recorded in the output for replay), and
writes the contract diff and results to the job summary.

## Determinism

The same IR, implementation, seed, and runtime version give the same report. Python runs with
`PYTHONHASHSEED=0`; Hypothesis runs derandomized from the given seed with its database disabled;
fast-check runs with the given seed. Wall-clock time only affects `V_TIMEOUT`.
