# writ for Claude Code

A Claude Code plugin that makes the agent work inside the contract boundary:

- **Skill `writ`**: when to draft a contract (plan mode: write it, `writ check`, `writ lint`, show the
  human, ask them to run `writ seal`) and when to implement (loop on `writ verify` until green). It
  states the rules: never edit sealed contracts, `writ.lock`, or `.writ/`; if a contract looks wrong,
  stop and ask. The grammar card is bundled as `skills/writ/references/grammar-card.md`.
- **PreToolUse hook** (`hooks/pre_tool_use.py`): denies Edit, Write, MultiEdit, and NotebookEdit on
  sealed contracts (paths listed in `writ.lock`), `writ.lock`, `writ.toml` of a sealed project,
  `.writ/**`, `.venv/**`, and the installed copy of these hooks. Denies Bash commands that run `writ seal` or `ssh-keygen -Y sign`, or that obviously write
  to those paths: redirects, `tee`, `sed -i`, `mv`/`cp`/`rm`/`ln`/`dd`, `git checkout|restore|rm` of them,
  and inline or just-written scripts that name them next to a write.
- **Stop hook** (`hooks/stop_verify.py`): blocks the agent from finishing while a sealed contract
  changed or disappeared, `writ.toml` changed after the seal, the `writ.lock` signature does not
  verify (`writ status`), or a sealed contract's implementation fails `writ verify` (fresh seed,
  `[verify] cases` from writ.toml, the sandbox when the platform has one). The reason lists the failing
  codes and calls. Unsealed contracts never block: a draft waits for the human, so the hook lets the
  agent stop and tells the human "N contract(s) await your review: run `writ seal`". It blocks up to
  three times per session (a count that survives `stop_hook_active` and resets when nothing is wrong),
  then lets the agent finish and prints "STILL FAILING" for the human. It finds the project from
  `CLAUDE_PROJECT_DIR`.
- **MCP server** (`.mcp.json`): registers `writ mcp`.

## Install

Needs the `writ` binary on `PATH` and Python 3.8+ as `python3` (standard library only).

```sh
claude --plugin-dir /path/to/writ/integrations/claude-code
```

Check the plugin files with `claude plugin validate integrations/claude-code`. The validator's
missing-icon warning only matters for directory listings.

## Settings

Read from the environment that launches Claude Code:

| Variable | Effect |
|---|---|
| `WRIT_SEALED_EDIT=ask` | Edits to sealed contracts through the Edit/Write tools prompt the human instead of being denied, so the agent can propose a contract change that the human approves in the UI. The contract then reports `E_SEAL_CHANGED` until the human runs `writ seal`. `writ.lock`, `writ.toml`, `.writ/`, and Bash writes stay denied. |
| `WRIT_STOP_VERIFY=0` | Turn the Stop hook off. |
| `WRIT_STOP_MAX_BLOCKS=<n>` | How many times the Stop hook blocks per session before it lets the agent finish (default 3). |
| `WRIT_STOP_TIMEOUT=<seconds>` | Time limit for `writ verify` in the Stop hook (default 600). |

## What this is not

The hooks stop an agent that is trying to do the right thing from doing the wrong thing by accident.
They do not stop one that is trying to get around them: any string matcher can be bypassed by code the
agent writes and runs, and an agent can finish with failing code by stopping until the Stop hook's
bound runs out (the human then sees the warning). The boundary is CI checking `writ.lock`'s SSH signature against an
`allowed_signers` file the agent cannot change. See `docs/trust.md`.

## Tests

```sh
python3 -m unittest discover -s integrations/claude-code/tests
```

The tests feed sample hook payloads to both scripts, check that `plugin.json`, `hooks.json`, and
`.mcp.json` are consistent, and check that the bundled grammar card equals `docs/grammar-card.md`. After
changing the card, refresh the copy:

```sh
cp docs/grammar-card.md integrations/claude-code/skills/writ/references/grammar-card.md
```
