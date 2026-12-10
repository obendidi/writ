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
import subprocess
import sys

# Paths relative to the project root (the working directory): what decides what is checked and how.
PROJECT_PROTECTED = (
    "writ.lock",
    "writ.toml",
    ".writ/",
    ".venv/",
    "node_modules/",
    ".claude/",
    ".mcp.json",
)
# Paths relative to the repository root.
REPO_PROTECTED = (".github/workflows/", ".github/CODEOWNERS", "CODEOWNERS", "docs/CODEOWNERS")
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
    """The `writ verify --json` document (docs/cli.md), or None when stdout is not that."""
    try:
        doc = json.loads(text)
    except ValueError:
        return None
    if isinstance(doc, dict) and doc.get("command") == "verify" and "ok" in doc:
        return doc
    return None


def collect(doc):
    """(rows, failures) from the document: one row per function and law, one failure per
    violation, runtime error, runtime failure, and error diagnostic."""
    rows, failures = [], []
    for d in doc.get("diagnostics") or []:
        if d.get("severity") == "error":
            failures.append(
                {"code": d.get("code"), "where": "%s:%s" % (d.get("file"), d.get("line")), "message": d.get("message"), "fix": d.get("fix")}
            )
    for contract in doc.get("contracts") or []:
        module = contract.get("module", "")
        for run in contract.get("runs") or []:
            lang = run.get("lang", "")
            f = run.get("failure")
            if f:
                failures.append({"code": f.get("code"), "where": "%s [%s]" % (module, lang), "message": f.get("message"), "fix": f.get("fix")})
            for e in run.get("errors") or []:
                failures.append({"code": e.get("code"), "where": "%s [%s]" % (module, lang), "message": e.get("message")})
            for key, kind in (("functions", "fn"), ("laws", "law")):
                for entry in run.get(key) or []:
                    rows.append(
                        {"contract": module, "lang": lang, "kind": kind, "name": entry.get("name", ""),
                         "status": entry.get("status", ""), "cases": entry.get("cases", "")}
                    )
                    for v in entry.get("violations") or []:
                        clause = v.get("clause") or {}
                        failures.append(
                            {"code": v.get("code"), "where": "%s.%s" % (module, entry.get("name")),
                             "at": "%s:%s" % (v.get("file"), v.get("line")) if v.get("file") else None,
                             "clause": clause.get("text"), "message": v.get("message"), "call": v.get("call")}
                        )
    seal = doc.get("seal") or {}
    if seal.get("enforced"):
        for d in seal.get("diagnostics") or []:
            failures.append({"code": d.get("code"), "where": d.get("file"), "message": d.get("message"), "fix": d.get("fix")})
    return rows, failures


def git_lines(args):
    try:
        out = subprocess.run(
            ["git"] + args, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=60
        )
    except (OSError, subprocess.TimeoutExpired):
        return None
    return out.stdout.decode("utf-8", "replace") if out.returncode == 0 else None


def changed_files(diff_range):
    """Changed paths relative to the repository root, whatever directory the project is in."""
    if not diff_range:
        return []
    out = git_lines(["diff", "--name-only", diff_range])
    return [line for line in (out or "").splitlines() if line]


def project_prefix():
    """The project directory's path inside the repository (`svc/`), or "" at the repository root."""
    return (git_lines(["rev-parse", "--show-prefix"]) or "").strip()


def _matches(path, patterns):
    return any(path == p or (p.endswith("/") and path.startswith(p)) for p in patterns)


def protected_files(files, prefix):
    """The changed files a code owner must look at, as repository-relative paths."""
    hits = []
    for f in files:
        rel = f[len(prefix):] if f.startswith(prefix) else None
        in_project = rel is not None and (rel.endswith(".writ") or _matches(rel, PROJECT_PROTECTED))
        if in_project or _matches(f, REPO_PROTECTED):
            hits.append(f)
    return sorted(set(hits))


def clean(text):
    """Control and direction characters made visible, so a runtime string cannot hide or reorder
    text in the summary."""
    out = []
    for ch in str(text):
        n = ord(ch)
        if ch in "\n\t":
            out.append(ch)
        elif n < 0x20 or 0x7F <= n <= 0x9F or n in (0xAD, 0x61C, 0x180E, 0xFEFF) or 0x200B <= n <= 0x200F or 0x202A <= n <= 0x202E or 0x2060 <= n <= 0x206F:
            out.append("\\x%02x" % n if n < 0x100 else "\\u{%x}" % n)
        else:
            out.append(ch)
    return "".join(out)


def clean_doc(node):
    """The report with every string cleaned and newlines flattened, so a value cannot start a
    heading or a list item of its own in the summary."""
    if isinstance(node, str):
        return clean(node).replace("\n", " \u21b5 ")
    if isinstance(node, list):
        return [clean_doc(x) for x in node]
    if isinstance(node, dict):
        return {clean(k): clean_doc(v) for k, v in node.items()}
    return node


def escape_cell(text):
    return clean(text).replace("|", "\\|").replace("\n", " ")


def fence(text, lang=""):
    ticks = "```"
    while ticks in text:
        ticks += "`"
    return "%s%s\n%s\n%s" % (ticks, lang, text.rstrip("\n"), ticks)


def render(env, diff_text, changed, prefix=""):
    exit_code = env.get("WRIT_EXIT_CODE", "")
    report_text = read(env.get("WRIT_REPORT"))
    stderr_text = read(env.get("WRIT_STDERR")).strip()
    doc = parse_report(report_text)
    if doc is not None:
        doc = clean_doc(doc)
    rows, failures = collect(doc) if doc else ([], [])
    passed = bool(doc["ok"]) if doc else exit_code == "0"
    code = doc.get("exit_code", exit_code) if doc else exit_code
    lines = ["## writ verify: %s" % ("passed" if passed else "failed (exit %s)" % (code if code != "" else "unknown")), ""]

    notes = [clean(n) for n in (env.get("WRIT_NOTES") or "").split("\n") if n.strip()]
    notes += [str(n) for n in (doc or {}).get("notes") or []]
    for note in notes:
        lines.append("> %s" % note)
    if notes:
        lines.append("")

    seal = (doc or {}).get("seal") or {}
    n_contracts = len(seal.get("contracts") or [])
    if seal.get("signer"):
        verdict = "signature valid" if seal.get("signature") == "valid" else "SIGNATURE DOES NOT VERIFY"
        lines.append(
            "Sealed by `%s` at %s: %d contract%s; %s."
            % (seal["signer"], seal.get("timestamp") or "an unknown time", n_contracts, "" if n_contracts == 1 else "s", verdict)
        )
    elif doc:
        lines.append("There is no `writ.lock`: nothing is sealed.")
    seed = (doc or {}).get("seed")
    if seed is not None:
        lines.append("")
        lines.append("Seed `%s`%s. Replay with `writ verify --seed %s`." % (seed, " (fresh for this run)" if doc.get("ci") else "", seed))
    lines.append("")

    touched = protected_files(changed, prefix)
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
        lines.append("| Contract | Language | | Name | Status | Cases |")
        lines.append("|---|---|---|---|---|---|")
        for r in rows:
            lines.append(
                "| %s |" % " | ".join(escape_cell(x) for x in (r["contract"], r["lang"], r["kind"], r["name"], r["status"], r["cases"]))
            )
        lines.append("")

    if failures:
        lines.append("### Failures")
        lines.append("")
        for f in failures[:MAX_FAILURES]:
            lines.append("- `%s` %s%s" % (f["code"], f.get("where") or "", (": " + f["message"]) if f.get("message") else ""))
            if f.get("clause"):
                lines.append("  - contract %s: `%s`" % (f.get("at") or "", f["clause"].replace("`", "'")))
            if f.get("call"):
                lines.append("  - failing call: `%s`" % f["call"].replace("`", "'"))
            if f.get("fix"):
                lines.append("  - fix: %s" % f["fix"])
        if len(failures) > MAX_FAILURES:
            lines.append("- ... and %d more" % (len(failures) - MAX_FAILURES))
        lines.append("")
    elif not passed:
        tail = clean((stderr_text or report_text.strip())[-2000:])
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
    text = render(env, diff_text, changed_files(diff_range), project_prefix())
    target = env.get("GITHUB_STEP_SUMMARY")
    if target:
        with open(target, "a", encoding="utf-8") as f:
            f.write(text + "\n")
    else:
        sys.stdout.write(text + "\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
