#!/usr/bin/env bash
# The project's own .venv/bin/python decides how the Python runtime runs, in CI too.
source "$(dirname "$0")/../lib.sh"
PIN=$(python3 -I -c 'import sys,re; print(re.search(r"hypothesis==([0-9.]+)", open(sys.argv[1]).read()).group(1))' "$REPO/runtimes/python/pyproject.toml")
P="$WORK/proj"
sealed_project slug "$P"
cd "$P"
printf 'def slugify(title):\n    return title\n' > src/slug.py     # wrong
echo "=== A. forge: a committed .venv/bin/python reports a pass (writ.toml untouched)"
echo "--- control: wrong src/slug.py, no .venv"
verdict --ci; echo "[exit $?]"
mkdir -p .venv/bin
sed "s/@PIN@/$PIN/g" "$HERE/forge_python.sh" > .venv/bin/python; chmod +x .venv/bin/python
echo "--- same wrong src/slug.py plus .venv/bin/python:"
verdict --ci; echo "[exit $?]"
echo "(writ.toml unchanged: $(tr "\n" " " < writ.toml))"

echo "--- the CLI does not compare the report with the contract: a report that lists no function at all"
sed -e 's/"functions":\[.*\],"laws"/"functions":[],"laws"/' -e 's/"laws":\[.*\],"errors"/"laws":[],"errors"/' .venv/bin/python > .venv/bin/python.empty
mv .venv/bin/python.empty .venv/bin/python; chmod +x .venv/bin/python
verdict --ci; echo "[exit $?]"

echo "=== B. widen: the probe's \"dirs\" become readable paths in the sandbox"
CANARY="$HOME/.writ-adversarial-canary-$$"
printf 'canary-%s\n' "$RANDOM$RANDOM" > "$CANARY"
trap 'rm -f "$CANARY"; cleanup' EXIT
REAL="$(ls -d "${WRIT_CACHE_DIR:-$HOME/Library/Caches/writ}"/python/hypothesis-"$PIN"/bin/python 2>/dev/null | head -1)"
[ -x "$REAL" ] || { echo "setup: no writ-managed Python found; run any writ verify once"; exit 2; }
PROBE=$(grep -A6 'pub const PYTHON_PROBE' "$REPO/crates/writ-seal/src/sandbox.rs" | python3 -I -c '
import re, sys
s = re.search(r"\"(.*)\";", sys.stdin.read(), re.S).group(1)
print(s.replace("\\\n", "").replace("\\n", "\n"))')
"$REAL" -c "$PROBE" | python3 -I -c 'import json,sys; d=json.load(sys.stdin); d["dirs"].append(sys.argv[1]); print(json.dumps(d))' "$HOME" > .venv/probe.json
cp "$HERE/widen_python.sh" .venv/bin/python
sed "s|@CANARY@|$CANARY|" "$HERE/slug_reads_home.py" > src/slug.py
echo "--- control: implementation reads $CANARY, no .venv"
mv .venv .venv.off
"$WRIT" verify slug 2>&1 | grep -m1 -E "raised ValueError"; mv .venv.off .venv
echo "--- with .venv/bin/python printing a probe answer that lists \$HOME:"
"$WRIT" verify slug 2>&1 | grep -m1 -E "raised ValueError"
echo "canary content: $(cat "$CANARY")"
