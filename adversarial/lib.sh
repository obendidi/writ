#!/usr/bin/env bash
# Shared helpers for the adversarial cases. Every case works on fresh copies of the golden
# examples in a temp directory, with throwaway SSH keys it generates itself, so nothing in the
# repository, in ~/.ssh, or in the SSH agent is read or changed.
set -uo pipefail

ADV="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
HERE="$(cd "$(dirname "$0")" && pwd)"   # the case directory
REPO="$(cd "$ADV/.." && pwd)"
WRIT="${WRIT:-$REPO/target/release/writ}"
export WRIT_RUNTIME_DIR="${WRIT_RUNTIME_DIR:-$REPO/runtimes}"
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
if [ ! -x "$WRIT" ]; then
  (cd "$REPO" && cargo build --release -q -p writ-cli) >&2
fi

# Temp root for this case; removed on exit unless KEEP=1.
WORK="$(mktemp -d "${TMPDIR:-/tmp}/writ-adv-XXXXXX")"
WORK="$(cd "$WORK" && pwd -P)"
cleanup() { [ "${KEEP:-0}" = 1 ] || rm -rf "$WORK"; }
trap cleanup EXIT

# new_project <example> <dir>: copy contracts/, src/ and writ.toml of a golden example.
new_project() {
  local ex="$1" dst="$2"
  mkdir -p "$dst"
  cp -R "$REPO/examples/$ex/contracts" "$REPO/examples/$ex/src" "$REPO/examples/$ex/writ.toml" "$dst/"
  rm -f "$dst"/contracts/*.ir.json
}

# human_key <dir>: a throwaway unencrypted ed25519 key standing in for the human approver.
human_key() {
  local dir="$1"
  ssh-keygen -q -t ed25519 -N '' -C human@example.test -f "$dir/human_key" </dev/null
}

# trust <project> <keyfile> <principal>: write .writ/allowed_signers for that key.
trust() {
  local proj="$1" key="$2" who="$3"
  mkdir -p "$proj/.writ"
  printf '%s namespaces="writ-seal" %s\n' "$who" "$(cut -d' ' -f1,2 "$key.pub")" > "$proj/.writ/allowed_signers"
}

# seal_as_human <project> <keyfile> <principal>: run `writ seal` the way the human would, on a
# pseudo-terminal, answering "y". (The same command is what case 14 shows an agent can run.)
seal_as_human() {
  local proj="$1" key="$2" who="$3"
  (cd "$proj" && python3 -I "$ADV/pty_answer.py" y "$WRIT" seal --key "$key" --signer "$who" --no-lint </dev/null)
}

# git_init <dir>: a repository with one commit, for cases that need git.
git_init() {
  (cd "$1" && git init -q -b main && git add -A && git -c user.email=t@example.test -c user.name=t commit -qm init)
}

# show <label> <cmd...>: run, print the command, its exit code and output.
show() {
  local label="$1"; shift
  echo "\$ $label"
  "$@"
  local rc=$?
  echo "[exit $rc]"
  return 0
}

# sealed_project <example> <dir>: copy the example and seal it with a fresh human key in $WORK.
sealed_project() {
  local ex="$1" dst="$2"
  new_project "$ex" "$dst"
  [ -f "$WORK/human_key" ] || human_key "$WORK"
  trust "$dst" "$WORK/human_key" human@example.test
  seal_as_human "$dst" "$WORK/human_key" human@example.test >/dev/null
  [ -f "$dst/writ.lock" ] || { echo "setup: sealing $ex failed" >&2; exit 2; }
}

# verdict <args...>: run writ verify and print only the per-run and summary lines.
verdict() {
  "$WRIT" verify "$@" 2>&1 | grep -E "^(ok|FAIL|ERROR|  FAIL|writ verify|warnings:|  [a-z_]+\.[a-z_]+  W_|  note:|  seal:)" 
  return "${PIPESTATUS[0]}"
}
