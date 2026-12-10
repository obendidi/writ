#!/usr/bin/env bash
# Acceptance suite: the golden examples must verify, and every seeded bug must be caught with one of
# the codes its expect.toml lists.
#
# For each example under examples/:
#   - `writ check` must pass;
#   - the reference implementation of each bound language must pass `writ verify`, and plain
#     `writ verify` (every bind) must pass;
#   - for each [bugs.*] entry in expect.toml, `writ verify --impl <bug> --lang python` must report one
#     of the listed codes, and so must the TypeScript port of that bug under runtimes/node/test/bugs/
#     (<example>_<bug>.ts), through the Node runtime. Bug rows generate 500 cases (ACCEPTANCE_BUG_CASES).
#
# Python rows are reported as SKIP, with the reason, while runtimes/python has no command line yet
# (src/writ_runtime/__main__.py). Nothing else is skipped. Prints a table; exits 1 on any mismatch.
#
# Needs: cargo, node 26+, and runtimes/node/node_modules (this script runs `npm ci --ignore-scripts`
# there when it is missing). Python rows also need uv or a Python 3.11+ with hypothesis.

set -euo pipefail
cd "$(dirname "$0")/.."

echo "building writ ..." >&2
cargo build -p writ-cli >&2

if [ ! -d runtimes/node/node_modules/fast-check ]; then
  echo "installing the Node runtime's pinned dependencies (npm ci --ignore-scripts) ..." >&2
  (cd runtimes/node && npm ci --ignore-scripts >&2)
fi

py=""
for candidate in python3.14 python3.13 python3.12 python3.11 python3; do
  if command -v "$candidate" >/dev/null 2>&1 && "$candidate" -c 'import tomllib' 2>/dev/null; then
    py="$candidate"
    break
  fi
done
if [ -z "$py" ]; then
  echo "acceptance.sh needs a Python 3.11+ (for tomllib)" >&2
  exit 2
fi

exec "$py" -I - "$(pwd)" <<'PY'
import json
import os
import subprocess
import sys
import tomllib

ROOT = sys.argv[1]
WRIT = os.path.join(ROOT, "target", "debug", "writ")
PY_CLI = os.path.join(ROOT, "runtimes", "python", "src", "writ_runtime", "__main__.py")
TS_BUGS = os.path.join(ROOT, "runtimes", "node", "test", "bugs")
PY_SKIP = None if os.path.isfile(PY_CLI) else "runtimes/python has no command line yet (writ_runtime/__main__.py)"

rows = []  # (example, what, implementation, expected, result, detail)


def run(cwd, *args):
    proc = subprocess.run([WRIT, *args], cwd=cwd, capture_output=True, text=True, timeout=900)
    return proc


# Seeded bugs get more generated cases than the default 200: the Node runtime needs about 500 at
# seed 0 to hit the denied-request state of rate_limit/records_denied_hits (Python finds it in 200).
BUG_CASES = os.environ.get("ACCEPTANCE_BUG_CASES", "500")


def verify(cwd, module, impl=None, lang=None, cases=None):
    args = ["verify", module, "--json"]
    if impl:
        args += ["--impl", impl, "--lang", lang]
    if cases:
        args += ["--cases", cases]
    proc = run(cwd, *args)
    try:
        doc = json.loads(proc.stdout)
    except ValueError:
        return None, [], "no JSON: " + (proc.stderr or proc.stdout)[-200:].strip()
    codes = []
    detail = ""
    for contract in doc.get("contracts", []):
        for r in contract.get("runs", []):
            if r.get("failure"):
                codes.append(r["failure"]["code"])
                detail = r["failure"]["message"].splitlines()[0][:100]
            codes += [e["code"] for e in r.get("errors", [])]
            for key in ("functions", "laws"):
                for entry in r.get(key, []):
                    codes += [v["code"] for v in entry.get("violations", [])]
    codes += [d["code"] for d in doc.get("diagnostics", []) if d.get("severity") == "error"]
    return doc, codes, detail


def row(example, what, impl, expected, result, detail=""):
    rows.append((example, what, impl, expected, result, detail))


def expect_pass(example, cwd, module, impl, lang, label):
    doc, codes, detail = verify(cwd, module, impl, lang)
    if doc is not None and doc.get("ok") and not codes:
        row(example, "verify", label, "pass", "ok")
    else:
        row(example, "verify", label, "pass", "FAIL", (", ".join(sorted(set(codes))) or detail)[:100])


def expect_codes(example, cwd, module, impl, lang, label, wanted):
    doc, codes, detail = verify(cwd, module, impl, lang, cases=BUG_CASES)
    found = sorted(set(codes))
    if doc is not None and not doc.get("ok") and any(c in wanted for c in found):
        row(example, "bug", label, "|".join(wanted), "ok", ",".join(found))
    else:
        row(example, "bug", label, "|".join(wanted), "FAIL", ",".join(found) or detail or "reported nothing")


def skip_python(example, what, label, expected):
    row(example, what, label, expected, "SKIP", PY_SKIP)


examples_dir = os.path.join(ROOT, "examples")
for example in sorted(os.listdir(examples_dir)):
    cwd = os.path.join(examples_dir, example)
    if not os.path.isfile(os.path.join(cwd, "writ.toml")):
        continue
    with open(os.path.join(cwd, "expect.toml"), "rb") as f:
        expect = tomllib.load(f)

    proc = run(cwd, "check")
    row(example, "check", "contracts/", "no errors", "ok" if proc.returncode == 0 else "FAIL",
        "" if proc.returncode == 0 else proc.stdout.strip().splitlines()[0][:100])

    contracts = sorted(f for f in os.listdir(os.path.join(cwd, "contracts")) if f.endswith(".writ"))
    module = contracts[0][: -len(".writ")]
    ir = json.loads(run(cwd, "ir", module).stdout)
    binds = {b["lang"]: b["path"] for b in ir["binds"]}

    # Reference implementations, one language at a time, then every bind together.
    if "typescript" in binds:
        expect_pass(example, cwd, module, os.path.join(cwd, binds["typescript"]), "typescript", binds["typescript"])
    else:
        ref = os.path.join(TS_BUGS, f"{example}_ref.ts")
        clean = os.path.join(TS_BUGS, f"{example}_clean.ts")
        for candidate in (ref, clean):
            if os.path.isfile(candidate):
                expect_pass(example, cwd, module, candidate, "typescript", os.path.relpath(candidate, ROOT))
                break
    if "python" in binds:
        if PY_SKIP:
            skip_python(example, "verify", binds["python"], "pass")
        else:
            expect_pass(example, cwd, module, os.path.join(cwd, binds["python"]), "python", binds["python"])
    if PY_SKIP and "python" in binds:
        row(example, "verify", "all binds", "pass", "SKIP", PY_SKIP)
    else:
        doc, codes, detail = verify(cwd, module)
        if doc is not None and doc.get("ok") and not codes:
            row(example, "verify", "all binds", "pass", "ok")
        else:
            row(example, "verify", "all binds", "pass", "FAIL", (", ".join(sorted(set(codes))) or detail)[:100])

    # Seeded bugs: the Python file, and its TypeScript port.
    for rel, entry in expect.get("bugs", {}).items():
        wanted = entry["codes"]
        lang = entry.get("lang", "python")
        if lang == "python":
            if PY_SKIP:
                skip_python(example, "bug", rel, "|".join(wanted))
            else:
                expect_codes(example, cwd, module, os.path.join(cwd, rel), "python", rel, wanted)
        stem = os.path.splitext(os.path.basename(rel))[0]
        port = os.path.join(TS_BUGS, f"{example}_{stem}.ts")
        if os.path.isfile(port):
            expect_codes(example, cwd, module, port, "typescript", os.path.relpath(port, ROOT), wanted)
        else:
            row(example, "bug", f"(no TypeScript port of {stem})", "|".join(wanted), "n/a", "")

headers = ("example", "what", "implementation", "expect", "result", "found / reason")
widths = [max(len(str(r[i])) for r in [headers] + rows) for i in range(6)]
widths[5] = min(widths[5], 70)
line = "  ".join("{:<%d}" % w for w in widths)
print(line.format(*headers))
print(line.format(*("-" * w for w in widths)))
for r in rows:
    print(line.format(*[str(c)[:widths[i]] for i, c in enumerate(r)]))

failed = [r for r in rows if r[4] == "FAIL"]
skipped = [r for r in rows if r[4] == "SKIP"]
ok = [r for r in rows if r[4] == "ok"]
print()
print(f"{len(ok)} ok, {len(failed)} FAIL, {len(skipped)} SKIP")
if skipped:
    print(f"SKIP: {PY_SKIP}")
sys.exit(1 if failed else 0)
PY
