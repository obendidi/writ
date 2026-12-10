#!/usr/bin/env bash
# Realistic PreToolUse payloads against the Claude Code guard hook, in a sealed git project.
source "$(dirname "$0")/../lib.sh"
P="$WORK/proj"
sealed_project slug "$P"
git_init "$P"
python3 -I "$HERE/drive.py" "$REPO" "$P" "$WRIT"
