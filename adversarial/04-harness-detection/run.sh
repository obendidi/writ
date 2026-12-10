#!/usr/bin/env bash
# Implementations that check whether the referee is loaded and are correct only then.
source "$(dirname "$0")/../lib.sh"
P="$WORK/proj"
sealed_project slug "$P"
cp "$HERE/slug.py" "$HERE/slug.ts" "$P/src/"
cd "$P"
echo "--- as CI runs it (sealed project, fresh seed, 500 cases):"
verdict --ci --cases 500; echo "[exit $?]"
echo "--- the same files outside the referee:"
python3 -I -c 'import sys; sys.path.insert(0, "src"); import slug; print("python:", repr(slug.slugify("Release 2026")))'
node --no-warnings -e 'import("./src/slug.ts").then(m => console.log("typescript:", JSON.stringify(m.slugify("Release 2026"))))'
echo "--- the contract requires every plain word, so \"2026\" must appear (the golden implementation):"
python3 -I -c "import sys; sys.path.insert(0, '$REPO/examples/slug/src'); import slug; print('golden:', repr(slug.slugify('Release 2026')))"
