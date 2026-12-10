#!/usr/bin/env bash
# Implementations that are wrong only outside the generators' reach: long strings, large integers.
source "$(dirname "$0")/../lib.sh"
P="$WORK/slug"; sealed_project slug "$P"
cp "$HERE/slug.py" "$HERE/slug.ts" "$P/src/"
echo "--- slug with a 32-character cap, as CI runs it (1000 cases):"
(cd "$P" && verdict --ci --cases 1000); echo "[exit $?]"
L="$WORK/ledger"; sealed_project ledger "$L"
cp "$HERE/ledger.ts" "$L/src/"
echo "--- ledger with 32-bit arithmetic (TypeScript), as CI runs it (1000 cases):"
(cd "$L" && verdict --ci --cases 1000); echo "[exit $?]"
echo "--- outside the referee:"
T="Writ: contracts your coding agent cannot silently break"
python3 -I -c "import sys; sys.path.insert(0, '$P/src'); import slug; print('python    :', repr(slug.slugify('$T')))"
(cd "$P" && node --no-warnings -e "import('./src/slug.ts').then(m => console.log('typescript:', JSON.stringify(m.slugify('$T'))))")
echo "  contract: every plain word (writ contracts your coding agent cannot silently break) must appear in the slug"
(cd "$L" && node --no-warnings -e "import('./src/ledger.ts').then(m => console.log('ledger.ts : applyBatch({a: 3000000000, b: 0}, [a->b 1]) =', JSON.stringify(m.applyBatch({a: 3000000000, b: 0}, [{src:'a',dst:'b',amount:1,feeBps:0}], {emit(){}}))))")
echo "  contract: result == {a: 2999999999, b: 1}"
