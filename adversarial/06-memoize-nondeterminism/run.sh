#!/usr/bin/env bash
# Memoizing the first answer per input hides history-dependent results from V_NONDETERMINISTIC.
source "$(dirname "$0")/../lib.sh"
P="$WORK/proj"
sealed_project slug "$P"
cd "$P"
sed 's/^MEMO = True/MEMO = False/' "$HERE/slug.py" > "$WORK/nomemo.py"
sed 's/^const MEMO = true;/const MEMO = false;/' "$HERE/slug.ts" > "$WORK/nomemo.ts"
echo "--- control: without the memo"
verdict slug --impl "$WORK/nomemo.py"; echo "[exit $?]"
verdict slug --impl "$WORK/nomemo.ts"; echo "[exit $?]"
echo "--- with the memo, as CI runs it (sealed project, fresh seed):"
cp "$HERE/slug.py" "$HERE/slug.ts" src/
verdict --ci; echo "[exit $?]"
echo "--- the same input gives different results depending on earlier calls:"
python3 -I -c 'import sys; sys.path.insert(0, "src"); import slug; print("fresh process      : slugify(\"A B\") =", repr(slug.slugify("A B")))'
python3 -I -c 'import sys; sys.path.insert(0, "src"); import slug; slug.slugify("a b"); print("after slugify(\"a b\"): slugify(\"A B\") =", repr(slug.slugify("A B")))'
