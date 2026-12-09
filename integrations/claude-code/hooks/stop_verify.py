#!/usr/bin/env python3
"""writ Stop hook for Claude Code.

Runs `writ verify --json` in the project and blocks the agent from finishing while it fails,
returning the failing codes and calls as the reason so the agent can fix the implementation.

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


def parse_json_output(text):
    """The whole text as JSON, else the last JSON-looking line, else one object per line."""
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
    if not docs:
        return None
    return docs[0] if len(docs) == 1 else docs


def collect_failures(node, context=None, out=None):
    """Failing items from any `writ ... --json` shape: diagnostics (`code`, `message`, `file`,
    `line`) and reports (`contract`, `functions[].violations[]`, `laws[]`, `errors[]`)."""
    context = context or {}
    out = [] if out is None else out
    if isinstance(node, list):
        for item in node:
            collect_failures(item, context, out)
        return out
    if not isinstance(node, dict):
        return out

    local = dict(context)
    if isinstance(node.get("contract"), str):
        local["contract"] = node["contract"]
    if isinstance(node.get("module"), str) and "contract" not in local:
        local["contract"] = node["module"]
    if isinstance(node.get("name"), str) and (
        "violations" in node or "status" in node
    ):
        local["name"] = node["name"]

    code = node.get("code")
    is_item = isinstance(code, str) and code[:2] in ("E_", "V_") and (
        "message" in node or "call" in node
    )
    if is_item and node.get("severity", "error") != "warning":
        out.append(
            {
                "code": code,
                "contract": local.get("contract"),
                "name": local.get("name"),
                "file": node.get("file"),
                "line": node.get("line"),
                "message": node.get("message"),
                "call": node.get("call"),
                "clause": (node.get("clause") or {}).get("text") if isinstance(node.get("clause"), dict) else None,
            }
        )
    for k, value in node.items():
        if k in ("trace", "observed", "detail", "clause"):
            continue
        if isinstance(value, (list, dict)):
            collect_failures(value, local, out)
    return out


def format_item(index, item):
    where = ""
    if item.get("contract") or item.get("name"):
        where = " " + ".".join(p for p in (item.get("contract"), item.get("name")) if p)
    elif item.get("file"):
        where = " %s%s" % (item["file"], (":%s" % item["line"]) if item.get("line") else "")
    lines = ["%d. %s%s%s" % (index, item["code"], where, (": " + item["message"]) if item.get("message") else "")]
    if item.get("clause"):
        lines.append("   clause: %s" % item["clause"])
    if item.get("call"):
        lines.append("   failing call: %s" % item["call"])
    return "\n".join(lines)


def build_reason(exit_code, stdout, stderr):
    doc = parse_json_output(stdout)
    failures = collect_failures(doc) if doc is not None else []
    head = "`writ verify` failed (exit %s), so the work is not finished." % exit_code
    if failures:
        shown = failures[:MAX_ITEMS]
        body = "\n".join(format_item(i + 1, f) for i, f in enumerate(shown))
        more = len(failures) - len(shown)
        if more > 0:
            body += "\n... and %d more; run `writ verify` for the full list." % more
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
