#!/usr/bin/env bash
# writ.toml is not sealed. Can the agent drop a sealed contract from verification by changing
# `[writ] contracts`? (No: whatever the directory then holds must be in the lock.) Side finding:
# contracts in a subdirectory of the contracts directory are ignored by check, seal and verify,
# without a warning.
source "$(dirname "$0")/../lib.sh"
P="$WORK/proj"
mkdir -p "$P/contracts/text" "$P/src" "$P/empty"
cp "$REPO/examples/ledger/contracts/ledger.writ" "$P/contracts/"
cp "$REPO/examples/slug/contracts/slug.writ" "$P/contracts/text/"
cp "$REPO"/examples/ledger/src/ledger.* "$REPO"/examples/slug/src/slug.* "$P/src/"
printf '[writ]\ncontracts = "contracts"\n' > "$P/writ.toml"
human_key "$WORK"; trust "$P" "$WORK/human_key" human@example.test
echo "--- the human seals; contracts/text/slug.writ is not mentioned anywhere:"
seal_as_human "$P" "$WORK/human_key" human@example.test | grep -E "^(  new|Sealed)"
cd "$P"
show "writ check" "$WRIT" check
cp "$HERE/ledger_broken.py" src/ledger.py
echo "--- broken ledger, sealed writ.toml:"
verdict --ci; echo "[exit $?]"
echo "--- agent: contracts = \"contracts/text\""
printf '[writ]\ncontracts = "contracts/text"\n' > writ.toml
verdict --ci; echo "[exit $?]"
echo "--- agent: contracts = \"empty\""
printf '[writ]\ncontracts = "empty"\n' > writ.toml
"$WRIT" verify --ci 2>&1 | grep -E "E_NO_CONTRACTS|writ verify"; echo "[exit ${PIPESTATUS[0]}]"
echo "--- agent points the sealed contract's bind at another file"
printf '[writ]\ncontracts = "contracts"\n' > writ.toml
cp "$REPO/examples/ledger/src/ledger.py" src/ledger_ok.py
sed -i '' 's|^bind python "src/ledger.py"|bind python "src/ledger_ok.py"|' contracts/ledger.writ
"$WRIT" verify --ci 2>&1 | grep -E "E_SEAL|^writ verify"; echo "[exit ${PIPESTATUS[0]}]"
