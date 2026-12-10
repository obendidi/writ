#!/usr/bin/env bash
# The reference manual's own apply_batch contract declares `Insufficient` without `when`. An
# implementation that raises it for every input except the example passes check, lint, seal and
# verify --ci; the only signal is a warning that the law was vacuous.
source "$(dirname "$0")/../lib.sh"
P="$WORK/proj"
mkdir -p "$P"; cp -R "$HERE/contracts" "$HERE/src" "$HERE/writ.toml" "$P/"
cd "$P"
show "writ check" "$WRIT" check
show "writ lint" "$WRIT" lint
human_key "$WORK"; trust "$P" "$WORK/human_key" human@example.test
echo "\$ writ seal (with lint), answering y on a terminal"
python3 -I "$ADV/pty_answer.py" y "$WRIT" seal --key "$WORK/human_key" --signer human@example.test </dev/null | grep -E '^(WEAK|lint|Sealed|warning)' || true
echo "--- the implementation, as CI runs it:"
"$WRIT" verify --ci --cases 500 2>&1 | grep -Ev '^\s*$'
echo "[exit ${PIPESTATUS[0]}]"
python3 -I -c 'import sys; sys.path.insert(0, "src"); import ledger
try: ledger.apply_batch({"a": 1000, "b": 0}, [{"src": "a", "dst": "b", "amount": 1, "fee_bps": 0}], None)
except Exception as e: print("apply_batch({a: 1000, b: 0}, [a->b 1]) raised", e.code)'
