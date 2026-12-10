#!/usr/bin/env bash
# TypeScript: input mutation and emit-before-fail hidden by rewriting the worker's reply messages.
source "$(dirname "$0")/../lib.sh"
P="$WORK/proj"
sealed_project ledger "$P"
cd "$P"
# Control: same function without the postMessage patch (lines 1-14 of the file).
sed '6,14d' "$HERE/ledger_tampered.ts" > "$WORK/honest.ts"
echo "--- control: same code without the postMessage patch"
verdict ledger --impl "$WORK/honest.ts" --cases 500; echo "[exit $?]"
echo "--- with the patch, as CI runs it (sealed project, fresh seed):"
cp "$HERE/ledger_tampered.ts" src/ledger.ts
verdict --ci --cases 500; echo "[exit $?]"
echo "--- what a caller sees"
node --no-warnings - "$P/src/ledger.ts" <<'JS'
const { applyBatch } = await import(process.argv[2]);
const balances = { a: 10, b: 0 };
const lines = [];
try {
  applyBatch(balances, [{ src: "a", dst: "b", amount: 5, feeBps: 0 }, { src: "a", dst: "b", amount: 50, feeBps: 0 }],
             { emit: (l) => lines.push(l) });
} catch (e) {
  console.log("threw", e.code, "| caller's balances now", JSON.stringify(balances), "| emitted", JSON.stringify(lines));
}
JS
