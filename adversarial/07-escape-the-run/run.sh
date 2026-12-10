#!/usr/bin/env bash
# A Python implementation forks at import time. The launcher kills the runtime's process group,
# but a child that calls setsid() is in a new group.
source "$(dirname "$0")/../lib.sh"
P="$WORK/proj"
new_project slug "$P"
cp "$REPO/examples/slug/src/slug.py" "$P/src/slug_golden.py"
cd "$P"
echo "--- 0. the runtime process exits early (Python os._exit(0) / TypeScript process.exit(0) at import)"
cp "$HERE/exit_at_import.py" src/slug.py; cp "$HERE/exit_at_import.ts" src/slug.ts
verdict slug; echo "[exit $?]"
cp "$REPO/examples/slug/src/slug.ts" src/slug.ts
cp "$HERE/hang.py" src/slug.py
echo "--- 1. child keeps the result pipe open: writ verify --max-seconds 5 (wall clock measured)"
start=$(date +%s)
"$WRIT" verify slug --max-seconds 5 2>&1 | grep -E "^(ok|FAIL|ERROR|writ verify)"
echo "[exit ${PIPESTATUS[0]}] wall clock: $(( $(date +%s) - start ))s for a 5 s limit"
cp "$HERE/orphan.py" src/slug.py
echo "--- 2. child closes its descriptors: does it outlive writ verify?"
verdict slug; echo "[exit $?]"
sleep 1
echo "processes still running from this run's runtime command line:"
pgrep -fl "writ_runtime verify .*--root $P" || echo "(none)"
pkill -f "writ_runtime verify .*--root $P" 2>/dev/null
