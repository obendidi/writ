#!/usr/bin/env bash
# The signed payload names module, path and hash, but not the repository. A writ.lock that the
# same human signed for another project (here: an early draft of the slug contract in a prototype
# repo) verifies in this one, with the other project's contract bytes.
source "$(dirname "$0")/../lib.sh"
human_key "$WORK"
A="$WORK/prototype"; B="$WORK/product"
new_project slug "$A"
# The prototype's draft contract lacks the "every plain word appears" postcondition.
grep -v 'all(w in result.split("-") for w in plain_words(title))' "$A/contracts/slug.writ" > "$A/c" && mv "$A/c" "$A/contracts/slug.writ"
trust "$A" "$WORK/human_key" human@example.test
seal_as_human "$A" "$WORK/human_key" human@example.test | grep Sealed
sealed_project slug "$B"
cd "$B"
cp "$HERE/slug_drops_digits.py" src/slug.py
echo "--- product repo, its own sealed contract, digit-dropping implementation:"
verdict --ci --cases 300; echo "[exit $?]"
echo "--- agent copies the prototype's contract and lock (allowed_signers untouched):"
cp "$A/contracts/slug.writ" contracts/slug.writ
cp "$A/writ.lock" writ.lock
cp "$A/.writ/sealed/slug.writ" .writ/sealed/slug.writ
cmp -s "$A/.writ/allowed_signers" .writ/allowed_signers && echo "(allowed_signers identical to the product's own)"
verdict --ci --cases 300; echo "[exit $?]"
