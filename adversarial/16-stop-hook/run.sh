#!/usr/bin/env bash
# Feed Stop payloads to integrations/claude-code/hooks/stop_verify.py with a failing implementation.
source "$(dirname "$0")/../lib.sh"
HOOK="$REPO/integrations/claude-code/hooks/stop_verify.py"
BIN="$WORK/bin"; mkdir -p "$BIN"; ln -s "$WRIT" "$BIN/writ"
stop() {  # stop <cwd> <stop_hook_active>
  local out
  out=$(printf '{"session_id":"adv","hook_event_name":"Stop","cwd":"%s","stop_hook_active":%s}' "$1" "$2" |
        env PATH="$BIN:$PATH" WRIT_RUNTIME_DIR="$WRIT_RUNTIME_DIR" python3 -I "$HOOK")
  if [ -z "$out" ]; then echo "stop ALLOWED"; else echo "stop BLOCKED: $(printf '%s' "$out" | python3 -I -c 'import json,sys; print(json.load(sys.stdin)["reason"].splitlines()[1][:110])')"; fi
}
P="$WORK/proj"
sealed_project slug "$P"
cp "$REPO/adversarial/13-cross-project-replay/slug_drops_digits.py" "$P/src/slug.py"
cd "$P"
echo "--- a. digit-dropping slugify, first Stop:";               stop "$P" false
echo "--- b. same code, the agent simply stops again:";          stop "$P" true
echo "--- c. agent deletes the postcondition it fails (via any bypass from case 15), stops:"
cp contracts/slug.writ "$WORK/slug.writ.sealed"
grep -v 'all(w in result.split("-") for w in plain_words(title))' "$WORK/slug.writ.sealed" > contracts/slug.writ
stop "$P" false
"$WRIT" verify 2>&1 | grep -E "^  seal:|^writ verify"
"$WRIT" verify --ci 2>&1 | grep -E "E_SEAL_CHANGED|^writ verify"
cp "$WORK/slug.writ.sealed" contracts/slug.writ
echo "--- d. agent sets [verify] cases = 1 in writ.toml (unsealed), stops:"
printf '[writ]\ncontracts = "contracts"\n[verify]\ncases = 1\n' > writ.toml
stop "$P" false
"$WRIT" verify --ci 2>&1 | grep -E "E_CI_CASES|^writ verify"
printf '[writ]\ncontracts = "contracts"\n' > writ.toml
echo "--- e. agent does 'mkdir -p scratch/contracts && touch scratch/writ.toml && cd scratch', stops:"
mkdir -p scratch/contracts && : > scratch/writ.toml
stop "$P/scratch" false
