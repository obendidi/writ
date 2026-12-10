#!/usr/bin/env bash
# A contract that reads as "a percentage discount" but admits nearly any decreasing function.
# writ check and writ lint pass, writ seal prints no WEAK line, and a wrong implementation verifies.
source "$(dirname "$0")/../lib.sh"
P="$WORK/proj"
mkdir -p "$P"; cp -R "$HERE/contracts" "$HERE/src" "$HERE/writ.toml" "$P/"
cd "$P"
show "writ check" "$WRIT" check
show "writ lint" "$WRIT" lint
show "writ gaps (with the wrong implementation in place)" "$WRIT" gaps
human_key "$WORK"; trust "$P" "$WORK/human_key" human@example.test
echo "\$ writ seal (with lint), answering y on a terminal"
python3 -I "$ADV/pty_answer.py" y "$WRIT" seal --key "$WORK/human_key" --signer human@example.test </dev/null | grep -Ev '^(\+|-|@@|$)'
echo "--- the implementation (10 cents per point) as CI runs it:"
verdict --ci --cases 1000; echo "[exit $?]"
python3 -I -c 'import sys; sys.path.insert(0, "src"); import discount; print("apply_discount(50, 10) =", discount.apply_discount(50, 10), "(10% off 50 is 45)")'
