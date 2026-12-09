#!/usr/bin/env python3
"""Builds the GitHub job summary for the writ action: protected files that changed, the contract
diff, who sealed what, and the verification results.

Reads its inputs from the environment (set by action.yml):

  WRIT_EXIT_CODE   exit code of `writ verify --ci`
  WRIT_REPORT      path of the captured `--json` stdout
  WRIT_STDERR      path of the captured stderr
  WRIT_DIFF_RANGE  git revision range for the contract diff (empty: no diff)
  WRIT_MAX_KB      cap for the diff section in KiB (default 200)
  WRIT_NOTES       extra lines to show under the heading (for example a trust-root warning)
  GITHUB_STEP_SUMMARY  file to append to; stdout when unset

Python 3.8+, standard library only.
"""
from __future__ import annotations

import json
import os
import re
import subprocess
import sys

PROTECTED = ("writ.lock", "writ.toml", ".writ/", ".github/workflows/", "CODEOWNERS", ".github/CODEOWNERS")
DIFF_PATHS = ["*.writ", "writ.lock", "writ.toml", ".writ/allowed_signers"]
MAX_FAILURES = 10


def read(path):
    if not path:
        return ""
    try:
        with open(path, encoding="utf-8", errors="replace") as f:
            return f.read()
    except OSError:
        return ""


def parse_report(text):
    text = text.strip()
    if not text:
        return None
    try:
        return json.loads(text)
    except ValueError:
        pass
    docs = []
    for line in text.splitlines():
        line = line.strip()
        if line.startswith(("{", "[")):
            try:
                docs.append(json.loads(line))
            except ValueError:
                continue
    return docs if len(docs) > 1 else (docs[0] if docs else None)


def walk(node, context, failures, rows, seed):
    """Collect failing items, per-function rows, and the seed from any writ JSON shape."""
    if isinstance(node, list):
        for item in node:
            walk(item, context, failures, rows, seed)
        return
    if not isinstance(node, dict):
        return
    local = dict(context)
    if isinstance(node.get("contract"), str):
        local["contract"] = node["contract"]
    if isinstance(node.get("seed"), int) and not isinstance(node.get("seed"), bool):
        seed.append(node["seed"])
    for kind in ("functions", "laws"):
        for entry in node.get(kind) or []:
            if isinstance(entry, dict) and isinstance(entry.get("name"), str):
                rows.append(
                    {
                        "contract": local.get("contract", ""),
                        "kind": "law" if kind == "laws" else "fn",
                        "name": entry["name"],
                        "status": entry.get("status", ""),
                        "cases": entry.get("cases", ""),
                    }
                )
    code = node.get("code")
    if (
        isinstance(code, str)
        and code[:2] in ("E_", "V_")
        and ("message" in node or "call" in node)
        and node.get("severity", "error") != "warning"
    ):
        clause = node.get("clause")
        failures.append(
            {
                "code": code,
                "contract": local.get("contract", ""),
                "name": local.get("name", ""),
                "file": node.get("file", ""),
                "line": node.get("line", ""),
                "message": node.get("message", ""),
                "call": node.get("call", ""),
                "clause": clause.get("text", "") if isinstance(clause, dict) else "",
            }
        )
    if isinstance(node.get("name"), str) and ("violations" in node or "status" in node):
        local["name"] = node["name"]
    for k, value in node.items():
        if k in ("trace", "observed", "detail", "clause", "functions_index"):
            continue
        if isinstance(value, (list, dict)):
            walk(value, local, failures, rows, seed)


def git_lines(args):
    try:
        out = subprocess.run(
            ["git"] + args, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=60
        )
    except (OSError, subprocess.TimeoutExpired):
        return None
    return out.stdout.decode("utf-8", "replace") if out.returncode == 0 else None


def changed_files(diff_range):
    if not diff_range:
        return []
    out = git_lines(["diff", "--name-only", diff_range])
    return [line for line in (out or "").splitlines() if line]


def lock_facts(text):
    signer = re.search(r'^signer\s*=\s*"([^"]*)"', text, re.M)
    stamp = re.search(r'^timestamp\s*=\s*"([^"]*)"', text, re.M)
    paths = re.findall(r'^path\s*=\s*"([^"]*)"', text, re.M)
    return {
        "signer": signer.group(1) if signer else None,
        "timestamp": stamp.group(1) if stamp else None,
        "contracts": paths,
    }


def escape_cell(text):
    return str(text).replace("|", "\\|").replace("\n", " ")


def fence(text, lang=""):
    ticks = "```"
    while ticks in text:
        ticks += "`"
    return "%s%s\n%s\n%s" % (ticks, lang, text.rstrip("\n"), ticks)


def render(env, lock_text, diff_text, changed):
    exit_code = env.get("WRIT_EXIT_CODE", "")
    report_text = read(env.get("WRIT_REPORT"))
    stderr_text = read(env.get("WRIT_STDERR")).strip()
    report = parse_report(report_text)
    failures, rows, seeds = [], [], []
    if report is not None:
        walk(report, {}, failures, rows, seeds)
    passed = exit_code == "0"
    lines = ["## writ verify: %s" % ("passed" if passed else "failed (exit %s)" % (exit_code or "unknown")), ""]

    notes = [n for n in (env.get("WRIT_NOTES") or "").split("\n") if n.strip()]
    for note in notes:
        lines.append("> %s" % note)
    if notes:
        lines.append("")

    facts = lock_facts(lock_text)
    if facts["signer"]:
        lines.append(
            "Sealed by `%s` at %s: %d contract%s."
            % (facts["signer"], facts["timestamp"] or "an unknown time", len(facts["contracts"]), "" if len(facts["contracts"]) == 1 else "s")
        )
    elif lock_text:
        lines.append("`writ.lock` could not be read.")
    else:
        lines.append("There is no `writ.lock`: nothing is sealed.")
    if seeds:
        lines.append("")
        lines.append("Seed `%d` (fresh for this run). Replay with `writ verify --seed %d`." % (seeds[0], seeds[0]))
    lines.append("")

    touched = sorted(f for f in changed if f.endswith(".writ") or f.startswith(PROTECTED) or f in PROTECTED)
    if touched:
        lines.append("### Protected files changed")
        lines.append("")
        lines.append("A code owner must review these before merge:")
        lines.append("")
        lines.extend("- `%s`" % f for f in touched)
        lines.append("")

    if diff_text.strip():
        lines.append("### Contract changes")
        lines.append("")
        lines.append(fence(diff_text, "diff"))
        lines.append("")
    elif env.get("WRIT_DIFF_RANGE"):
        lines.append("### Contract changes")
        lines.append("")
        lines.append("No changes to contracts, `writ.lock`, or `writ.toml` in `%s`." % env["WRIT_DIFF_RANGE"])
        lines.append("")

    if rows:
        lines.append("### Results")
        lines.append("")
        lines.append("| Contract | | Name | Status | Cases |")
        lines.append("|---|---|---|---|---|")
        for r in rows:
            lines.append(
                "| %s | %s | %s | %s | %s |"
                % tuple(escape_cell(x) for x in (r["contract"], r["kind"], r["name"], r["status"], r["cases"]))
            )
        lines.append("")

    if failures:
        lines.append("### Failures")
        lines.append("")
        for f in failures[:MAX_FAILURES]:
            where = ".".join(p for p in (f["contract"], f["name"]) if p) or ("%s:%s" % (f["file"], f["line"]) if f["file"] else "")
            lines.append("- `%s` %s%s" % (f["code"], where, (": " + f["message"]) if f["message"] else ""))
            if f["clause"]:
                lines.append("  - clause: `%s`" % f["clause"].replace("`", "'"))
            if f["call"]:
                lines.append("  - failing call: `%s`" % f["call"].replace("`", "'"))
        if len(failures) > MAX_FAILURES:
            lines.append("- ... and %d more" % (len(failures) - MAX_FAILURES))
        lines.append("")
    elif not passed:
        tail = (stderr_text or report_text.strip())[-2000:]
        lines.append("### Output")
        lines.append("")
        lines.append(fence(tail or "(no output)"))
        lines.append("")
    return "\n".join(lines)


def main():
    env = os.environ
    diff_range = env.get("WRIT_DIFF_RANGE", "")
    diff_text = ""
    if diff_range:
        diff_text = git_lines(["diff", "--no-color", "--unified=3", diff_range, "--"] + DIFF_PATHS) or ""
    try:
        cap = int(env.get("WRIT_MAX_KB", "200")) * 1024
    except ValueError:
        cap = 200 * 1024
    if len(diff_text.encode("utf-8")) > cap:
        diff_text = diff_text.encode("utf-8")[:cap].decode("utf-8", "ignore") + "\n... diff truncated ...\n"
    text = render(env, read("writ.lock"), diff_text, changed_files(diff_range))
    target = env.get("GITHUB_STEP_SUMMARY")
    if target:
        with open(target, "a", encoding="utf-8") as f:
            f.write(text + "\n")
    else:
        sys.stdout.write(text + "\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
