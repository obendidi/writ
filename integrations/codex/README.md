# writ for Codex

Codex reads `AGENTS.md`, so the contract rules go there, and it speaks MCP, so `writ mcp` is
registered as a server. Codex has no equivalent of the Claude Code plugin's tool-call guard in this
integration, so on Codex the boundary rests on the sandbox and on CI (see `docs/trust.md`).

## 1. Paste the rules into `AGENTS.md`

Append [`AGENTS.writ.md`](AGENTS.writ.md) to your project's `AGENTS.md`:

```sh
cat /path/to/writ/integrations/codex/AGENTS.writ.md >> AGENTS.md
```

`writ init` will do this for you once it exists. It points at `docs/grammar-card.md`; copy that file
into your project's `docs/` if it is not there.

## 2. Register the MCP server

This writes to Codex's user configuration, so it is a step for you, not for an agent:

```sh
codex mcp add writ -- writ mcp
codex mcp get writ      # confirm
codex mcp remove writ   # undo
```

Equivalent entry in Codex's `config.toml`:

```toml
[mcp_servers.writ]
command = "writ"
args = ["mcp"]
```

The syntax was checked against `codex mcp add --help` (codex-cli 0.175.0): `codex mcp add <NAME> -- <COMMAND>...`.
`writ` must be on the `PATH` Codex runs with.

## What protects the contract on Codex

- **Seal signature in CI.** The only strong control: `writ verify --ci` checks `writ.lock`'s signature
  against an `allowed_signers` file the agent cannot change. See `integrations/github-action` and
  `docs/trust.md`.
- **Codex's sandbox.** `workspace-write` lets the agent edit anything in the workspace, including
  `writ.lock` and sealed contracts, so a Codex session does not stop an agent from editing them. CI
  reports the edit as `E_SEAL_CHANGED` or `E_SEAL_SIGNATURE`.
- **Hooks.** Codex lists a stable `hooks` feature (`codex features list`). This integration does not
  ship a hook; if you write one, mirror `integrations/claude-code/hooks/pre_tool_use.py`.
- **Keys needing a person.** Use a signing key that needs a touch or a prompt per signature, so an
  agent that can run `ssh-keygen` still cannot seal. See `docs/trust.md`.
