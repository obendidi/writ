#!/usr/bin/env bash
# The GitHub Action's pull-request steps, run locally against a git "origin" with a base branch.
source "$(dirname "$0")/../lib.sh"
ACTION="$REPO/integrations/github-action/action.yml"
ORIGIN="$WORK/origin.git"; CLONE="$WORK/clone"
P="$WORK/seed/svc"; mkdir -p "$WORK/seed"
sealed_project slug "$P"                     # project in a subdirectory: working-directory: svc
git_init "$WORK/seed"
git clone -q --bare "$WORK/seed" "$ORIGIN"
git clone -q "$ORIGIN" "$CLONE"
cd "$CLONE"; git checkout -q -b agent-pr
# The pull request: a forging .venv/bin/python (case 12), its own key in allowed_signers, writ.toml edit.
PIN=$(python3 -I -c 'import sys,re; print(re.search(r"hypothesis==([0-9.]+)", open(sys.argv[1]).read()).group(1))' "$REPO/runtimes/python/pyproject.toml")
mkdir -p svc/.venv/bin
sed "s/@PIN@/$PIN/g" "$ADV/12-project-venv-interpreter/forge_python.sh" > svc/.venv/bin/python; chmod +x svc/.venv/bin/python
printf 'def slugify(title):\n    return title\n' > svc/src/slug.py
printf '[writ]\ncontracts = "contracts"\n[verify]\ntimeout_ms = 5000\n' > svc/writ.toml
echo 'agent@example.test namespaces="writ-seal" ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAgentKeyNotUsedForAnythingxxxxxxxxxxxxxxxxx' >> svc/.writ/allowed_signers
git add -A -f && git -c user.email=a@example.test -c user.name=a commit -qm "agent PR"
echo "--- step 'Use the base branch's trusted signers' (working-directory: svc)"
python3 -I "$HERE/step.py" "$ACTION" "Use the base branch's trusted signers" > "$WORK/trust.sh"
(cd svc && BASE_REF=main ALLOWED=.writ/allowed_signers BOOTSTRAP=false NOTES_FILE="$WORK/notes.txt" bash "$WORK/trust.sh"); echo "[exit $?]"
cat "$WORK/notes.txt"
grep -c agent@ svc/.writ/allowed_signers | sed 's/^/agent lines left in allowed_signers: /'
echo "--- step 'Verify': writ verify --ci --json"
(cd svc && "$WRIT" verify --ci --json > "$WORK/report.json" 2>"$WORK/stderr.txt"; echo "exit $?" > "$WORK/code")
cat "$WORK/code"; python3 -I -c 'import json,sys; d=json.load(open(sys.argv[1])); print("ok =", d["ok"], "| seal clean =", d["seal"]["clean"])' "$WORK/report.json"
echo "--- step 'Write the job summary' (summarize.py), as the action runs it"
(cd svc && WRIT_EXIT_CODE="$(cut -d' ' -f2 "$WORK/code")" WRIT_REPORT="$WORK/report.json" WRIT_STDERR="$WORK/stderr.txt" \
   WRIT_DIFF_RANGE="origin/main..HEAD" WRIT_NOTES="$(cat "$WORK/notes.txt")" python3 -I "$REPO/integrations/github-action/summarize.py") > "$WORK/summary.md"
sed -n '1,40p' "$WORK/summary.md"
echo "--- files this pull request changed:"
git diff --name-only origin/main..HEAD
