## Writ contracts

This project keeps behavior in `.writ` contracts (`contracts/*.writ`). A human approves a contract and
seals it with `writ seal`, which signs it into `writ.lock`. You implement the contract in Python or
TypeScript, and `writ verify` checks your code with generated inputs and returns the smallest failing
case. No model is involved in checking.

### Rules

- Never edit a sealed contract (one listed in `writ.lock`), `writ.lock`, `writ.toml`, or anything under
  `.writ/`, or `.venv/`. Never change a `bind` line.
- Never run `writ seal` or `ssh-keygen -Y sign`. Only the human seals.
- If a sealed contract looks wrong, stop and ask the human. Name the clause, show the failing case, and
  propose the contract change. Do not work around it in the implementation or special-case the
  counterexample.
- `examples:` in a contract are samples, not the specification. Implement the whole contract.
- `writ gaps` asks the human which behavior is intended; do not answer for them.

### Drafting a contract

1. Read `docs/grammar-card.md` (or `writ explain <code>` for a diagnostic) and an existing contract
   for style.
2. Write or edit an unsealed `contracts/<module>.writ`, including the `bind` lines.
3. Run `writ check`, then `writ lint`. If a trivial implementation satisfies the contract, strengthen
   it.
4. Show the human the contract (`writ render <module>` gives plain English) and ask them to review it
   and run `writ seal` in their own terminal. Stop there. Do not implement against an unsealed
   contract unless the human says to.

### Implementing

1. Run `writ status` to see which contracts are sealed, changed, or unsealed.
2. Run `writ verify` (`--json` for structured output). Read each violation's code and `call`; `call` is
   valid Writ source and is already minimal.
3. Fix the implementation, in the file the contract binds, until `writ verify` passes.
4. Only declared ports may have effects. No files, network, subprocesses, environment variables,
   clocks, or randomness inside a contracted function; do not mutate arguments unless declared `mut`.

Seal diagnostics: `E_SEAL_CHANGED` (a sealed contract differs from `writ.lock`), `E_SEAL_MISSING`,
`E_SEAL_UNSEALED` (a contract nobody sealed), `E_SEAL_SIGNATURE` (the lock was edited or signed by
someone not allowed), `E_SEAL_NO_TTY` (something ran `writ seal` without a human). For all of them,
stop and tell the human; do not repair the lock yourself.
