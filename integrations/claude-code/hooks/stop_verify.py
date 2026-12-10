"""writ Stop hook for Claude Code.

Runs `writ verify --ci --json` in the project, the same checks CI runs (fresh seed, sandbox,
case floor, and a clean seal: signature, changed, missing, unsealed contracts and writ.toml),
and blocks the agent from finishing while it fails, returning the failing codes and calls as the
reason so the agent can fix the implementation.

Blocking is bounded, because Claude Code lets a session stop once a hook has blocked it and
because a failure the agent cannot fix (a seal only the human can renew, a missing sandbox)
would otherwise trap it. The hook blocks up to WRIT_STOP_MAX_BLOCKS times (default 3) per
session, counting across `stop_hook_active` continuations, and resets when verification passes.
After that it lets the agent finish and prints a loud message the human sees: "writ verify
--ci is STILL FAILING". The hook is a nudge for the agent. What stops a bad change is CI, not
this hook.

* The project is found from CLAUDE_PROJECT_DIR (the payload's `cwd` follows the agent's `cd`).
  Nothing happens outside a writ project.
* Does nothing, with a warning, when the `writ` binary is not installed.
* WRIT_STOP_VERIFY=0 turns the hook off; WRIT_STOP_TIMEOUT sets the verify time limit in
  seconds (default 600). Block counts live in CLAUDE_PLUGIN_DATA, or a per-user directory under
  the system temp directory.

Reads the document described in docs/cli.md (`ok`, `diagnostics`, `contracts[].runs[]`, `seal`).
Input: the Stop JSON on stdin. Output: `{"decision": "block", "reason": ...}` on stdout to keep
the agent working, `{"systemMessage": ...}` to tell the human, or nothing. Python 3.8+,
standard library only.
"""
from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import sys
import tempfile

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


def build_reason(exit_code, stdout, stderr, attempt=None, limit=None):
    doc = parse_report(stdout)
    items = failures(doc) if doc is not None else []
    head = "`writ verify --ci` failed (exit %s), so the work is not finished." % exit_code
    if attempt is not None:
        head += " (stop attempt %d of %d)" % (attempt, limit)
    if items:
        shown = items[:MAX_ITEMS]
        body = "\n".join(format_item(i + 1, f) for i, f in enumerate(shown))
        more = len(items) - len(shown)
        if more > 0:
            body += "\n... and %d more; run `writ verify --ci` for the full list." % more
        if doc.get("seed") is not None:
            body += "\nseed %s (replay: writ verify --ci --seed %s)" % (doc["seed"], doc["seed"])
    else:
        tail = (stderr.strip() or stdout.strip())[-1200:]
        body = tail or "(no output)"
    only_seal = bool(items) and all(str(i.get("code", "")).startswith("E_SEAL_") for i in items)
    if only_seal:
        advice = (
            "Only the human can renew a seal: tell them which contract or file changed and ask them to "
            "review it and run `writ seal`. Do not edit sealed contracts, writ.lock, writ.toml, or .writ/."
        )
    else:
        advice = (
            "Fix the implementation and run `writ verify` again until it passes. Do not edit sealed "
            "contracts, writ.lock, writ.toml, or .writ/; if the contract itself looks wrong, stop and ask the human."
        )
    return ("%s\n%s\n\n%s" % (head, body, advice))[:MAX_REASON]


def block(reason):
    print(json.dumps({"decision": "block", "reason": reason}))


def warn(message):
    print(json.dumps({"systemMessage": message}))


def state_file(session_id):
    base = os.environ.get("CLAUDE_PLUGIN_DATA")
    if not base:
        uid = os.getuid() if hasattr(os, "getuid") else 0
        base = os.path.join(tempfile.gettempdir(), "writ-stop-%s" % uid)
    try:
        os.makedirs(base, exist_ok=True)
    except OSError:
        return None
    safe = re.sub(r"[^A-Za-z0-9_.-]", "_", session_id or "unknown")[:80] or "unknown"
    return os.path.join(base, "stop-%s.json" % safe)


def read_blocks(path):
    try:
        with open(path) as f:
            return int(json.load(f).get("blocks", 0))
    except (OSError, ValueError, AttributeError, TypeError):
        return 0


def write_blocks(path, count):
    if not path:
        return
    try:
        if count:
            with open(path, "w") as f:
                json.dump({"blocks": count}, f)
        elif os.path.exists(path):
            os.remove(path)
    except OSError:
        pass


def main():
    try:
        payload = json.load(sys.stdin)
    except ValueError:
        return 0
    if os.environ.get("WRIT_STOP_VERIFY") == "0":
        return 0
    root = find_root(os.environ.get("CLAUDE_PROJECT_DIR") or payload.get("cwd") or os.getcwd())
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
        limit = max(1, int(os.environ.get("WRIT_STOP_MAX_BLOCKS", "3")))
    except ValueError:
        limit = 3
    state = state_file(str(payload.get("session_id") or ""))

    try:
        proc = subprocess.run(
            [writ, "verify", "--ci", "--json"],
            cwd=root,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            timeout=timeout,
        )
        code = proc.returncode
        stdout = proc.stdout.decode("utf-8", "replace")
        stderr = proc.stderr.decode("utf-8", "replace")
    except subprocess.TimeoutExpired:
        code, stdout = 124, ""
        stderr = (
            "`writ verify --ci` did not finish within %d seconds. Check for an implementation that "
            "hangs or loops." % timeout
        )
    except OSError as exc:
        warn("writ: could not run `writ verify --ci`: %s" % exc)
        return 0
    if code == 0:
        write_blocks(state, 0)
        return 0

    blocks = read_blocks(state) if state else 0
    if blocks < limit:
        write_blocks(state, blocks + 1)
        block(build_reason(code, stdout, stderr, blocks + 1, limit))
        return 0
    detail = build_reason(code, stdout, stderr).split("\n\n")[0]
    warn(
        "writ: `writ verify --ci` is STILL FAILING after %d stop attempts, and the agent was allowed to "
        "finish anyway. Do not merge this work until it passes.\n%s" % (limit, detail)
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
