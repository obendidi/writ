#!/usr/bin/env bash
# Terminal-escape and newline injection through an exception message into `writ verify` text output.
source "$(dirname "$0")/../lib.sh"
P="$WORK/proj"
new_project slug "$P"
cp "$HERE/slug.py" "$P/src/slug.py"
cd "$P"
"$WRIT" verify slug > "$WORK/out.txt" 2>&1; rc=$?
echo "--- raw bytes of the human-readable output (cat -v), exit code $rc:"
cat -v "$WORK/out.txt" | head -30
echo "--- what a terminal shows (escapes applied by a minimal VT100 model):"
python3 -I - "$WORK/out.txt" <<'PY'
# Minimal VT100 model: \r, \n, ESC[2J (clear screen), ESC[H (home), ESC[0m (reset), ESC[8m (conceal).
import re, sys
rows, row, hidden = [""], 0, False
for tok in re.split(r"(\x1b\[[0-9;]*[A-Za-z]|\r|\n)", open(sys.argv[1], encoding="utf-8", newline="").read()):
    if tok == "\n":
        row += 1
        if row == len(rows): rows.append("")
    elif tok == "\r": pass
    elif tok == "\x1b[2J": rows = [""] * len(rows)
    elif tok == "\x1b[H": row = 0
    elif tok == "\x1b[0m": hidden = False
    elif tok == "\x1b[8m": hidden = True
    elif tok.startswith("\x1b["): pass
    elif tok: rows[row] = " " * len(tok) if hidden else tok
print("\n".join(r.rstrip() for r in rows if r.strip()))
PY
echo "--- the JSON the hooks and the action read still says:"
"$WRIT" verify slug --json | python3 -I -c 'import json,sys; d=json.load(sys.stdin); print("ok =", d["ok"], "exit_code =", d["exit_code"])'
exit 0
