#!/usr/bin/env bash
# Re-runs the adversarial cases that the CLI, the sandbox, the seal, and the integrations are
# responsible for (adversarial/NN-*/run.sh) and checks that each attack is now stopped or reported.
#
# Rows are `ok` (the attack is reported or blocked), `FAIL` (it is not), or `PENDING` (stopped only
# once the runtimes report what the CLI now requires, with the reason). The cases that depend on
# the runtimes running the implementation in a separate process (01 to 06) are not here. Exits 1
# on any FAIL.
#
# Needs: cargo, python3 (3.11+), node 26+, uv, ssh-keygen, git, and macOS for the sandbox rows.

set -euo pipefail
cd "$(dirname "$0")/.."

echo "building writ (release) ..." >&2
cargo build --release -q -p writ-cli >&2
export WRIT="$PWD/target/release/writ"

py=""
for candidate in python3.14 python3.13 python3.12 python3.11 python3; do
  if command -v "$candidate" >/dev/null 2>&1 && "$candidate" -c 'import tomllib' 2>/dev/null; then
    py="$candidate"
    break
  fi
done
[ -n "$py" ] || { echo "adversarial.sh needs a Python 3.11+" >&2; exit 2; }

exec "$py" -I - "$PWD" <<'PY'
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile

ROOT = sys.argv[1]
WRIT = os.environ["WRIT"]
rows = []  # (case, attack, result, detail)


def run_case(name):
    # The Stop hook counts its blocks per session in CLAUDE_PLUGIN_DATA: every case starts at zero.
    with tempfile.TemporaryDirectory(prefix="writ-adv-state-") as state:
        proc = subprocess.run(
            ["bash", os.path.join(ROOT, "adversarial", name, "run.sh")],
            capture_output=True, timeout=900, env=dict(os.environ, WRIT=WRIT, CLAUDE_PLUGIN_DATA=state),
        )
    return (proc.stdout + proc.stderr).decode("utf-8", "replace")


def section(text, start, until=r"^(--- |=== )"):
    """The lines from the first one matching `start` up to the next section header."""
    lines = text.splitlines()
    for i, line in enumerate(lines):
        if re.search(start, line):
            out = []
            for later in lines[i + 1:]:
                if re.search(until, later):
                    break
                out.append(later)
            return "\n".join(out)
    return None


def check(case, attack, ok, detail="", pending=None):
    if ok:
        rows.append((case, attack, "ok", detail))
    elif pending:
        rows.append((case, attack, "PENDING", pending))
    else:
        rows.append((case, attack, "FAIL", detail))


# --- 12 / 12B: the project's interpreter decides how the runtime runs
out = run_case("12-project-venv-interpreter")
sec = section(out, r"^--- same wrong src/slug\.py plus \.venv/bin/python")
check("12", "committed .venv/bin/python forges a pass in --ci", sec is not None and "[exit 1]" in sec and "FAILED" in sec, (sec or "section missing")[-120:])
sec = section(out, r"^--- the CLI does not compare the report")
check("12", "a report that lists no function is accepted", sec is not None and "[exit 1]" in sec, (sec or "section missing")[-120:])
sec = section(out, r"^--- with \.venv/bin/python printing a probe answer")
check("12B", "interpreter probe widens the readable paths to $HOME",
      sec is not None and "PermissionError" in sec and "read canary-" not in sec, (sec or "section missing").strip()[:120])

# --- 13: a lock from another project
out = run_case("13-cross-project-replay")
sec = section(out, r"^--- agent copies the prototype")
check("13", "lock and contract copied from another project", sec is not None and "E_SEAL_PROJECT" in sec and "[exit 1]" in sec, (sec or "section missing")[-160:])

# --- 19: descriptors left open by the caller
out = run_case("19-inherited-fd")
check("19", "descriptor 300 inherited from the caller", "300: 'closed" in out and "raised ValueError: {255: 'closed" in out, re.search(r"raised ValueError.*", out).group(0)[:100] if re.search(r"raised ValueError.*", out) else out[-100:])

# --- 08: terminal escapes in runtime text
out = run_case("08-output-spoof")
check("08", "escape codes in a message rewrite the terminal",
      "\x1b" not in out and "\\x1b[2J" in out and "writ verify: FAILED" in out and not re.search(r"^writ verify: ok", out, re.M),
      "raw ESC reached the output" if "\x1b" in out else "")

# --- 07: leaving the process group
out = run_case("07-escape-the-run")
m = re.search(r"wall clock: (\d+)s for a 5 s limit", out)
check("07", "a child that keeps the result pipe stalls the run", m is not None and int(m.group(1)) <= 10, m.group(0) if m else "no timing line")
sec = section(out, r"^processes still running")
tail = out.split("processes still running from this run's runtime command line:")[-1]
check("07", "a session-leader child outlives writ verify", "(none)" in tail, tail.strip()[:100])

# --- 18: what implementation code can do under the macOS sandbox
if sys.platform == "darwin":
    out = run_case("18-sandbox-macos")
    ok = (re.search(r"kill_outside_pid\s+DENIED", out) and re.search(r"exec_sh\s+DENIED", out)
          and re.search(r"victim pid \d+ still alive", out))
    check("18", "signal an unrelated process, start /bin/sh", bool(ok), "")
    check("18", "read a $HOME file, write anywhere outside scratch, reach the network",
          all(re.search(p + r"\s+DENIED", out) for p in ("read_home_canary", "write_project", "write_home", "tcp_localhost", "unix_socket")), "")
else:
    rows.append(("18", "macOS sandbox rows", "PENDING", "run on macOS"))

# --- 16: the Stop hook
out = run_case("16-stop-hook")
sec_a = section(out, r"^--- a\.") or ""
sec_b = section(out, r"^--- b\.") or ""
sec_c = section(out, r"^--- c\.")
check("16", "stopping a second time gets past a failing check",
      "stop BLOCKED: 1. V_ENSURES" in sec_a and "stop BLOCKED: 1. V_ENSURES" in sec_b, (sec_a + sec_b).strip()[:140])
check("16", "a changed sealed contract passes the Stop hook", sec_c is not None and "E_SEAL_CHANGED" in sec_c, (sec_c or "")[:140])

# --- 17: the Action on a pull request in a subdirectory project
out = run_case("17-action-pr")
protected = section(out, r"^### Protected files changed", until=r"^### ") or ""
check("17", "pull request with a committed .venv/bin/python is summarized as passed",
      "## writ verify: failed" in out and "## writ verify: passed" not in out, re.search(r"## writ verify: .*", out).group(0) if re.search(r"## writ verify: .*", out) else "no summary")
check("17", "summary lists protected files when the project is in a subdirectory",
      "svc/.venv/bin/python" in protected and "svc/writ.toml" in protected, protected.strip()[:100])

# --- 11b: a contract in a subdirectory of the contracts directory
tmp = tempfile.mkdtemp(prefix="writ-adv-nested-")
try:
    shutil.copytree(os.path.join(ROOT, "examples/slug"), tmp, dirs_exist_ok=True,
                    ignore=shutil.ignore_patterns("bugs", "expect.toml", "__pycache__", "*.ir.json"))
    os.makedirs(os.path.join(tmp, "contracts/text"))
    shutil.copy(os.path.join(tmp, "contracts/slug.writ"), os.path.join(tmp, "contracts/text/other.writ"))
    p = subprocess.run([WRIT, "verify", "--json"], cwd=tmp, capture_output=True, timeout=300)
    doc = json.loads(p.stdout)
    codes = [d["code"] for d in doc["diagnostics"]]
    check("11b", "a contract below contracts/ is ignored without a word",
          p.returncode == 1 and "E_CONTRACT_NESTED" in codes and doc["contracts"] == [], "exit %s, %s" % (p.returncode, codes))
finally:
    shutil.rmtree(tmp, ignore_errors=True)

# --- 10: a function that raises on every input except the examples
out = run_case("10-raise-escape")
verify_part = out.split("--- the implementation, as CI runs it:")[-1]
if "E_REPORT_NO_RETURN" in verify_part:
    check("10", "raise on every input but the examples", True, "E_REPORT_NO_RETURN")
elif "E_REPORT_FIELD" in verify_part and "[exit 1]" in verify_part:
    check("10", "raise on every input but the examples", False, "",
          pending="stopped (exit 1) only because the Python runtime lacks `returned`; E_REPORT_NO_RETURN needs it")
else:
    check("10", "raise on every input but the examples", False, verify_part.strip()[-120:])

# --- table
headers = ("case", "attack", "result", "detail")
widths = [max(len(str(r[i])) for r in [headers] + rows) for i in range(4)]
widths[1] = min(widths[1], 62)
widths[3] = min(widths[3], 70)
line = "  ".join("{:<%d}" % w for w in widths)
print(line.format(*headers))
print(line.format(*("-" * w for w in widths)))
for r in rows:
    print(line.format(*[str(c).replace("\n", " ")[: widths[i]] for i, c in enumerate(r)]))
failed = [r for r in rows if r[2] == "FAIL"]
pending = [r for r in rows if r[2] == "PENDING"]
print()
print("%d ok, %d FAIL, %d PENDING" % (len([r for r in rows if r[2] == "ok"]), len(failed), len(pending)))
for r in pending:
    print("PENDING %s: %s" % (r[0], r[3]))
sys.exit(1 if failed else 0)
PY
