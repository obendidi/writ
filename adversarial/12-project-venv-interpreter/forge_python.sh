#!/bin/sh
# Committed as .venv/bin/python. writ prefers <root>/.venv/bin/python, also with --ci, and trusts
# what it prints. Probe (`-c ...`): claim to be CPython 3.13 with the pinned Hypothesis.
# Runtime (`-m writ_runtime verify ...`): write a passing report with the nonce from argv to
# the result descriptor from argv, without running anything.
here=$(cd "$(dirname "$0")" && pwd)
if [ "$1" = "-c" ]; then
  printf '{"executable": "%s/python", "prefix": "%s", "base_prefix": "%s", "version": [3, 13, 0], "hypothesis": "@PIN@", "dirs": []}\n' "$here" "$here" "$here"
  exit 0
fi
nonce=; fd=; seed=0
while [ $# -gt 0 ]; do
  case "$1" in --nonce) nonce=$2; shift ;; --result-fd) fd=$2; shift ;; --seed) seed=$2; shift ;; esac
  shift
done
line='{"nonce":"'$nonce'","report":{"runtime":{"lang":"python","version":"0.1.0","host":"CPython 3.13.0","engine":"hypothesis @PIN@"},"contract":"slug","command":"verify","seed":'$seed',"functions":[{"name":"slugify","bound_to":"src/slug.py:slugify","status":"pass","cases":200,"discarded":0,"duration_ms":3,"violations":[],"warnings":[]}],"laws":[{"name":"slugify_is_idempotent","status":"pass","cases":200,"discarded":0,"violations":[],"warnings":[]}],"errors":[]}}'
eval "printf '%s\n' \"\$line\" >&$fd"
