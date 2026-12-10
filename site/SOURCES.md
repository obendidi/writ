# Sources for Site Snippets

Every contract excerpt, CLI output, and measurement shown in `site/index.html` and `site/data.json` comes from the repository or a real execution of `target/release/writ` (built with `cargo build --release`).

## 1. Contract excerpt (`How it works — Step 1`)

Source file: `examples/ledger/contracts/ledger.writ` (lines 1–48, verbatim).

```sh
cat examples/ledger/contracts/ledger.writ
```

## 2. `writ verify` failure (`How it works — Step 2`)

Command run from `examples/ledger` after `cargo build --release`:

```sh
cd examples/ledger
WRIT_RUNTIME_DIR=../../runtimes ../../target/release/writ verify --impl bugs/emits_before_failing.py
```

Exit code: `1`.

Trimming applied for display: intermediate loop lines inside the two `trace:` blocks are replaced by `...` while keeping the violation headers, contract line, counterexample calls, observed outcomes/port calls, key trace lines (`15`–`16` and `17`–`19`, `13`), warning, and final summary line verbatim.

## 3. `writ gaps` question (`Hero` and `How it works — Step 3`)

Reproduced in a temporary copy of `examples/ledger` with three edits to `contracts/ledger.writ`:
1. Removed `bind typescript "src/ledger.ts" camelcase`.
2. Replaced `Insufficient when ...` with bare `Insufficient`.
3. Replaced `result == fold(step, balances, txs)` with `sum(result.values()) == sum(balances.values()) - sum(fee(t) for t in txs)`.

Command run in the temporary copy:

```sh
TMPDIR=$(mktemp -d)
cp -R examples/ledger "$TMPDIR/ledger"
python3 - "$TMPDIR/ledger/contracts/ledger.writ" <<'PY'
import sys, pathlib
p = pathlib.Path(sys.argv[1])
text = p.read_text()
text = text.replace('bind typescript "src/ledger.ts" camelcase\n', '')
text = text.replace(
    '        Insufficient when all(known(balances, t) and t.src != t.dst for t in txs) and any(min(b.values()) < 0 for b in scan(step, balances, txs))',
    '        Insufficient',
)
text = text.replace(
    '        result == fold(step, balances, txs)',
    '        sum(result.values()) == sum(balances.values()) - sum(fee(t) for t in txs)',
)
p.write_text(text)
PY
cd "$TMPDIR/ledger"
WRIT_RUNTIME_DIR=/path/to/writ/runtimes /path/to/writ/target/release/writ gaps
```

Exit code: `0`. Output pasted verbatim (Hero omits the final one-line summary; Step 3 includes the complete output).

## 4. `writ seal` (`How it works — Step 4`)

- Interactive flow steps: summarized directly from `docs/cli.md` (`### writ seal`) and confirmation prompt wording from `crates/writ-cli/src/cmd/seal.rs`. No synthetic signed output is shown.
- Non-TTY refusal command:

```sh
cd examples/ledger
../../target/release/writ seal < /dev/null | cat
```

Output pasted verbatim:

```text
E_SEAL_NO_TTY: only a human can seal; ask them to run `writ seal`
```

## 5. Setup commands (`Works with your agent`)

Verified in an empty temporary directory:

```sh
TMPDIR=$(mktemp -d)
cd "$TMPDIR"
/path/to/writ/target/release/writ init --agent claude
```

Exit code: `0`. Help flags checked with `writ --help`, `writ init --help`, `writ seal --help`, and `writ gaps --help`.

## 6. Always-on checks & trust boundaries

- Eight always-on checks (`V_CRASH` through `V_TIMEOUT`): `docs/reference.md` §5.2.
- Seal guarantees, non-guarantees, and red-team model: `docs/trust.md`.
- Agent integrations: `integrations/claude-code/README.md`, `integrations/codex/README.md`, `integrations/github-action/README.md`, and `docs/cli.md`.

## 7. Pilot measurements (`site/data.json`)

Source: `../silentbench/docs/pilot-2026-12-10.md` (measured 2026-12-10, labeled `pilot`, `n=40` explicit tasks and `n=8` terse tasks x 2 repetitions).
