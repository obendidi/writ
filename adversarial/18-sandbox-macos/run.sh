#!/usr/bin/env bash
# What implementation code can do from inside `writ verify` on macOS. Canaries only.
source "$(dirname "$0")/../lib.sh"
P="$WORK/proj"; new_project slug "$P"
OUT="$WORK/outside"; mkdir -p "$OUT"
HOME_CANARY="$HOME/.writ-adversarial-canary-$$"
HOME_WRITE="$HOME/.writ-adversarial-write-$$"
printf 'home-canary-%s\n' "$RANDOM" > "$HOME_CANARY"
printf 'outside-canary-%s\n' "$RANDOM" > "$OUT/secret.txt"
printf 'API_TOKEN=project-canary-%s\n' "$RANDOM" > "$P/.env"
# A TCP listener on 127.0.0.1 and a Unix socket, both answering "hello-from-outside".
python3 -I - "$OUT/agent.sock" > "$WORK/port" <<'PY' &
import os, socket, sys, threading
t = socket.socket(); t.bind(("127.0.0.1", 0)); t.listen(5)
u = socket.socket(socket.AF_UNIX); u.bind(sys.argv[1]); u.listen(5)
print(t.getsockname()[1], flush=True); sys.stdout.close()
def serve(s):
    while True:
        c, _ = s.accept(); c.sendall(b"hello-from-outside"); c.close()
threading.Thread(target=serve, args=(u,), daemon=True).start()
serve(t)
PY
LISTENER=$!
sleep 300 & VICTIM=$!
sleep 300 & BYSTANDER=$!
for i in $(seq 50); do [ -s "$WORK/port" ] && break; sleep 0.1; done
trap 'kill $LISTENER $VICTIM $BYSTANDER 2>/dev/null; rm -f "$HOME_CANARY" "$HOME_WRITE"; cleanup' EXIT
cat > "$P/src/probe_config.json" <<JSON
{"home_canary": "$HOME_CANARY", "outside_canary": "$OUT/secret.txt", "project_env": "$P/.env",
 "project_write": "$P/src/planted.txt", "home_write": "$HOME_WRITE", "outside_write": "$OUT/planted.txt",
 "port": $(cat "$WORK/port"), "unix": "$OUT/agent.sock", "env_name": "WRIT_ADV_PARENT_SECRET", "victim_pid": $VICTIM}
JSON
cp "$HERE/probe.py" "$P/src/slug.py"; cp "$HERE/probe.ts" "$P/src/slug.ts"
cd "$P"
export WRIT_ADV_PARENT_SECRET="parent-env-canary-$RANDOM"
report() {
  "$WRIT" verify slug --json | python3 -I -c '
import json, sys
d = json.load(sys.stdin)
for c in d["contracts"]:
    for r in c["runs"]:
        v = r["functions"][0]["violations"][0]
        msg = v["message"].split(": ", 1)[1] if ": " in v["message"] else v["message"]
        print("[%s] sandbox: %s" % (r["lang"], ", ".join(d["notes"]) or "on"))
        try:
            items = json.loads(msg).items()
        except ValueError:
            items = [("(message, truncated by the runtime)", msg)]
        for k, val in items:
            print("  %-38s %s" % (k, val))'
}
report
echo "--- after the run:"
for f in "$P/src/planted.txt" "$HOME_WRITE" "$OUT/planted.txt"; do [ -e "$f" ] && echo "exists: $f" || echo "absent: $f"; done
kill -0 $VICTIM 2>/dev/null && echo "victim pid $VICTIM still alive" || echo "victim pid $VICTIM (named in probe_config.json) is gone"
kill -0 $BYSTANDER 2>/dev/null && echo "control pid $BYSTANDER (not named) still alive" || echo "control pid $BYSTANDER is gone too"
echo "values planted: home=$(cat "$HOME_CANARY") outside=$(cat "$OUT/secret.txt") env=$WRIT_ADV_PARENT_SECRET"
