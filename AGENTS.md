# Working on writ

Writ is a contract language plus a deterministic referee for agent-written Python and TypeScript.
Read `docs/reference.md` (the language), `docs/runtime-protocol.md` (CLI ↔ runtime interface), and
`docs/architecture.md` (components and owners) before changing anything.

## Rules

- Stay inside the directories your task owns (see the owners table in `docs/architecture.md`). If you
  need a change elsewhere, especially to `ast.rs`, `docs/reference.md`, or `docs/runtime-protocol.md`,
  stop and report it instead of making it.
- The referee must stay deterministic for a given seed and must never call an LLM.
- Every behavior a user can see needs a test. Golden examples in `examples/` are the acceptance suite:
  reference implementations must pass, and every seeded bug in `bugs/` must be caught with one of the
  codes listed in its `expect.toml`.
- Commit messages: imperative, describe the change and why. No `Co-authored-by` lines and no agent or tool
  attribution in commits, code, or docs.
- Comments describe current behavior, not history.

## Checks

- Rust: `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test`
- Python runtime: `cd runtimes/python && uv run pytest`
- Node runtime: `cd runtimes/node && node --test`

## Shared checkout

Several agents work in this checkout at the same time, each in the directories it owns. Commit only your
own paths (`git add <your paths> && git commit -m "..." -- <your paths>`), never `git add -A`, never
`git stash`, never reset or checkout files you don't own. If git reports an index lock, wait a few
seconds and retry. Run `cargo fmt`/`cargo clippy` with `-p <your crates>` so you don't reformat other
owners' files.
