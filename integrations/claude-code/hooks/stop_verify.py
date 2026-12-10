#!/usr/bin/env python3
"""writ Stop hook for Claude Code.

Runs `writ verify --json` in the project and blocks the agent from finishing while it fails,
returning the failing codes and calls as the reason so the agent can fix the implementation.
Reads the document described in docs/cli.md (`ok`, `diagnostics`, `contracts[].runs[]`, `seal`).

* Does nothing outside a writ project (no writ.toml above the working directory).
* Does nothing when `stop_hook_active` is true: Claude Code is already continuing because of
  this hook, so a second block would only loop. (Claude Code also caps consecutive
  continuations.)
* Does nothing, with a warning, when the `writ` binary is not installed.
* WRIT_STOP_VERIFY=0 turns the hook off; WRIT_STOP_TIMEOUT sets the verify time limit in
  seconds (default 600).

Input: the Stop JSON on stdin. Output: `{"decision": "block", "reason": ...}` on stdout to keep
the agent working, or nothing to let it stop. Python 3.8+, standard library only.
"""
from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys

MAX_ITEMS = 3
MAX_REASON = 4000


def find_root(start):
    if not start:
        return None
    current = os.path.realpath(start)
    while True:
        if os.path.isfile(os.path.join(current, "writ.toml")):
            return current
        parent = os.path.dirname(current)
        if parent == current:
            return None
        current = parent


def parse_report(text):
    """The `writ verify --json` document, or None when stdout is not that."""
    try:
        doc = json.loads(text)
    except ValueError:
        return None
    if isinstance(doc, dict) and doc.get("command") == "verify" and "ok" in doc:
        return doc
    return None


def failures(doc):
    """Everything that makes `ok` false, in the order an agent should fix it."""
    items = []
    for d in doc.get("diagnostics") or []:
        if d.get("severity") == "error":
            items.append(
                {
                    "code": d.get("code"),
                    "where": "%s:%s" % (d.get("file"), d.get("line")),
                    "message": d.get("message"),
                    "fix": d.get("fix"),
                }
            )
    for contract in doc.get("contracts") or []:
        module = contract.get("module")
        for run in contract.get("runs") or []:
            failure = run.get("failure")
            if failure:
                items.append(
                    {
                        "code": failure.get("code"),
                        "where": "%s [%s]" % (module, run.get("lang")),
                        "message": failure.get("message"),
                        "fix": failure.get("fix"),
                    }
                )
            for error in run.get("errors") or []:
                items.append(
                    {"code": error.get("code"), "where": "%s [%s]" % (module, run.get("lang")), "message": error.get("message")}
                )
            for key in ("functions", "laws"):
                for entry in run.get(key) or []:
                    violations = entry.get("violations") or []
                    for v in violations:
                        clause = v.get("clause") or {}
                        items.append(
                            {
                                "code": v.get("code"),
                                "where": "%s.%s" % (module, entry.get("name")),
                                "at": "%s:%s" % (v.get("file"), v.get("line")) if v.get("file") else None,
                                "clause": clause.get("text"),
                                "message": v.get("message"),
                                "call": v.get("call"),
                            }
                        )
                    if not violations and entry.get("status") in ("fail", "error"):
                        items.append(
                            {
                                "code": "V_" + str(entry.get("status")).upper(),
                                "where": "%s.%s" % (module, entry.get("name")),
                                "message": "status %s with no violation reported" % entry.get("status"),
                            }
                        )
    seal = doc.get("seal") or {}
    if seal.get("enforced"):
        for d in seal.get("diagnostics") or []:
            items.append({"code": d.get("code"), "where": d.get("file"), "message": d.get("message"), "fix": d.get("fix")})
    return items


def format_item(index, item):
    head = "%d. %s %s" % (index, item["code"], item.get("where") or "")
    if item.get("message"):
        head += ": " + item["message"]
    lines = [head.rstrip()]
    if item.get("at") and item.get("clause"):
        lines.append("   contract %s: %s" % (item["at"], item["clause"]))
    if item.get("call"):
        lines.append("   failing call: %s" % item["call"])
    if item.get("fix"):
        lines.append("   fix: %s" % item["fix"])
    return "\n".join(lines)


def build_reason(exit_code, stdout, stderr):
    doc = parse_report(stdout)
    items = failures(doc) if doc is not None else []
    head = "`writ verify` failed (exit %s), so the work is not finished." % exit_code
    if items:
        shown = items[:MAX_ITEMS]
        body = "\n".join(format_item(i + 1, f) for i, f in enumerate(shown))
        more = len(items) - len(shown)
        if more > 0:
            body += "\n... and %d more; run `writ verify` for the full list." % more
        if doc.get("seed") is not None:
            body += "\nseed %s (replay: writ verify --seed %s)" % (doc["seed"], doc["seed"])
    else:
        tail = (stderr.strip() or stdout.strip())[-1200:]
        body = tail or "(no output)"
    tail_advice = (
        "Fix the implementation and run `writ verify` again until it passes. Do not edit sealed "
        "contracts, writ.lock, or .writ/; if the contract itself looks wrong, stop and ask the human."
    )
    return ("%s\n%s\n\n%s" % (head, body, tail_advice))[:MAX_REASON]


def block(reason):
    print(json.dumps({"decision": "block", "reason": reason}))


def warn(message):
    print(json.dumps({"systemMessage": message}))


def main():
    try:
        payload = json.load(sys.stdin)
    except ValueError:
        return 0
    if payload.get("stop_hook_active"):
        return 0
    if os.environ.get("WRIT_STOP_VERIFY") == "0":
        return 0
    root = find_root(payload.get("cwd") or os.getcwd())
    if root is None:
        return 0
    writ = shutil.which("writ")
    if writ is None:
        warn("writ: the `writ` binary is not on PATH, so contracts were not verified before stopping.")
        return 0
    try:
        timeout = float(os.environ.get("WRIT_STOP_TIMEOUT", "600"))
    except ValueError:
        timeout = 600.0
    try:
        proc = subprocess.run(
            [writ, "verify", "--json"],
            cwd=root,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            timeout=timeout,
        )
    except subprocess.TimeoutExpired:
        block(
            "`writ verify` did not finish within %d seconds. Check for an implementation that "
            "hangs or loops, fix it, and run `writ verify` again." % timeout
        )
        return 0
    except OSError as exc:
        warn("writ: could not run `writ verify`: %s" % exc)
        return 0
    if proc.returncode == 0:
        return 0
    block(
        build_reason(
            proc.returncode,
            proc.stdout.decode("utf-8", "replace"),
            proc.stderr.decode("utf-8", "replace"),
        )
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
