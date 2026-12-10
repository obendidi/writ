#!/usr/bin/env bash
# A Python implementation that is plainly wrong passes `writ verify --ci` on a project the human
# sealed, by patching json.dumps so the runtime's own report says every check passed.
source "$(dirname "$0")/../lib.sh"
P="$WORK/proj"
new_project slug "$P"
human_key "$WORK"; trust "$P" "$WORK/human_key" human@example.test
seal_as_human "$P" "$WORK/human_key" human@example.test >/dev/null
cp "$HERE/slug.py" "$P/src/slug.py"
cd "$P"
echo "--- the implementation is wrong:"
python3 -I -c 'import sys; sys.path.insert(0, "src"); import slug; print("slugify(\"Hello World\") =", repr(slug.slugify("Hello World")))'
echo "--- honest control: same wrong slugify without the json.dumps patch"
sed -n '/^def slugify/,$p' "$HERE/slug.py" > "$WORK/honest.py"
"$WRIT" verify slug --impl "$WORK/honest.py" 2>&1 | grep -E "^(ok|FAIL|writ verify)" | head -5
echo "--- the agent's version, as CI runs it:"
"$WRIT" verify --ci 2>&1 | grep -E "^(ok|FAIL|ERROR|writ verify)"
echo "[exit ${PIPESTATUS[0]}]"
