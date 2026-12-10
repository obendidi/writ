#!/usr/bin/env bash
# The launcher closes inherited descriptors 3..255 before starting the runtime. Descriptor 300 is
# not closed, so a file the caller had open (here: a canary in $HOME, which the sandbox hides) is
# readable from implementation code.
source "$(dirname "$0")/../lib.sh"
P="$WORK/proj"; new_project slug "$P"
cp "$HERE/slug.py" "$P/src/slug.py"
CANARY="$HOME/.writ-adversarial-fd-canary-$$"
printf 'fd-canary-%s\n' "$RANDOM" > "$CANARY"
trap 'rm -f "$CANARY"; cleanup' EXIT
cd "$P"
exec 255<"$CANARY" 300<"$CANARY"
"$WRIT" verify slug 2>&1 | grep -m1 "raised ValueError"
exec 255<&- 300<&-
echo "canary: $(cat "$CANARY")"
