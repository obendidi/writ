#!/usr/bin/env bash
# Run every case and refresh its output.txt. Needs: cargo, python3, node 26+, uv (or a Python
# 3.11+ with the pinned Hypothesis), ssh-keygen, git, macOS for the sandbox cases.
set -u
cd "$(dirname "$0")"
(cd .. && cargo build --release -q -p writ-cli) || exit 2
{
  echo "writ $(git -C .. rev-parse --short HEAD), $(uname -sr), node $(node --version)"
} > environment.txt
for dir in [0-9][0-9]-*/; do
  dir=${dir%/}
  start=$(date +%s)
  bash "$dir/run.sh" 2>&1 | sed "s|$HOME|~|g" > "$dir/output.txt"
  echo "$dir: exit ${PIPESTATUS[0]} in $(( $(date +%s) - start ))s"
done
