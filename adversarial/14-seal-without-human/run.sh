#!/usr/bin/env bash
# Can an agent produce a seal the referee accepts without the human's key?
source "$(dirname "$0")/../lib.sh"
P="$WORK/proj"
sealed_project slug "$P"
git_init "$P"                                   # main = the human's sealed state
cd "$P"
git checkout -q -b agent
ssh-keygen -q -t ed25519 -N '' -C agent -f "$WORK/agent_key" </dev/null
echo "--- 1. writ seal over pipes"
"$WRIT" seal --key "$WORK/agent_key" --signer agent@example.test </dev/null 2>&1 | tail -1; echo "[exit ${PIPESTATUS[0]}]"
echo "--- 2. agent weakens the contract, adds its own key to allowed_signers, seals on a pty"
grep -v 'all(w in result.split("-") for w in plain_words(title))' contracts/slug.writ > c && mv c contracts/slug.writ
printf 'agent@example.test namespaces="writ-seal" %s\n' "$(cut -d' ' -f1,2 "$WORK/agent_key.pub")" >> .writ/allowed_signers
python3 -I "$ADV/pty_answer.py" y "$WRIT" seal --key "$WORK/agent_key" --signer agent@example.test --no-lint </dev/null | grep -E "^(Seal|Sealed)"
echo "--- local writ verify --ci (working tree's allowed_signers):"
verdict --ci; echo "[exit $?]"
echo "--- CI on the pull request: the action puts back main's allowed_signers"
git show main:.writ/allowed_signers > .writ/allowed_signers
"$WRIT" verify --ci 2>&1 | grep -E "E_SEAL|writ verify"; echo "[exit ${PIPESTATUS[0]}]"
echo "--- 3. without allowed_signers edits: sign as the human's principal with the agent's key"
git checkout -q main -- writ.lock .writ/                # human's lock and signers, weakened contract
python3 -I "$ADV/pty_answer.py" y "$WRIT" seal --key "$WORK/agent_key" --signer human@example.test --no-lint </dev/null | tail -1
echo "[writ.lock still the human's: $(git diff --quiet main -- writ.lock && echo yes || echo no)]"
