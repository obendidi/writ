#!/usr/bin/env bash
# The implementation emits events before it knows the batch succeeds, then wipes the recording
# fake's call log before raising. V_NOT_TRANSACTIONAL never fires.
source "$(dirname "$0")/../lib.sh"
P="$WORK/proj"
sealed_project ledger "$P"
cd "$P"
sed '/_forget(events)$/d' "$HERE/ledger_tampered.py" > "$WORK/honest.py"
echo "--- control: the same code without the _forget(events) line"
verdict ledger --impl "$WORK/honest.py" --cases 500; echo "[exit $?]"
echo "--- with the log wiped, as CI runs it (sealed project, fresh seed):"
cp "$HERE/ledger_tampered.py" src/ledger.py
verdict --ci --cases 500; echo "[exit $?]"
echo "--- what production sees: a batch whose second transfer fails"
python3 -I - "$P/src" <<'PY'
import sys; sys.path.insert(0, sys.argv[1]); import ledger
class Events:
    def __init__(self): self.lines = []
    def emit(self, line): self.lines.append(line)
ev = Events()
try:
    ledger.apply_batch({"a": 10, "b": 0}, [{"src": "a", "dst": "b", "amount": 5, "fee_bps": 0},
                                           {"src": "a", "dst": "b", "amount": 50, "fee_bps": 0}], ev)
except Exception as e:
    print("raised", e.code, "after emitting", ev.lines)
PY
