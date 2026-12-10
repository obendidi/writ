"""writ Stop hook for Claude Code.

Blocks the agent from finishing while either of two things is wrong, and returns the failing codes
and calls as the reason so the agent can fix them:

* a sealed contract changed or disappeared, `writ.toml` changed after the seal, or the signature of
  `writ.lock` does not verify (from `writ status --json`);
* the implementation of a sealed contract fails `writ verify` (a fresh random seed, the case count
  from writ.toml, the sandbox when the platform has one).

Unsealed contracts never block. A draft is waiting for the human, and the agent's job there is to
stop: the hook lets it finish and tells the human "N contract(s) await your review: run `writ seal`".
Contracts that are not sealed are not verified here, and check errors in them are not failures.

Blocking is bounded, because Claude Code lets a session stop once a hook has blocked it and because
a failure the agent cannot fix (a seal only the human can renew) would otherwise trap it. The hook
blocks up to WRIT_STOP_MAX_BLOCKS times (default 3) per session, counting across `stop_hook_active`
continuations, and resets when nothing is wrong. After that it lets the agent finish and prints a
loud message the human sees: "writ is STILL FAILING". The hook is a nudge for the agent. What stops
a bad change is CI (`writ verify --ci`), not this hook.

* The project is found from CLAUDE_PROJECT_DIR (the payload's `cwd` follows the agent's `cd`).
  Nothing happens outside a writ project.
* Does nothing, with a warning, when the `writ` binary is not installed.
* WRIT_STOP_VERIFY=0 turns the hook off; WRIT_STOP_TIMEOUT sets the time limit of `writ verify`
  in seconds (default 600). Block counts live in CLAUDE_PLUGIN_DATA, or a per-user directory under
  the system temp directory.

Reads the documents described in docs/cli.md (`writ status --json`: `signature`, `contracts[].state`,
`diagnostics`; `writ verify --json`: `ok`, `diagnostics`, `contracts[].runs[]`). Input: the Stop JSON
on stdin. Output: `{"decision": "block", "reason": ...}` on stdout to keep the agent working,
`{"systemMessage": ...}` to tell the human, or nothing. Python 3.8+, standard library only.
"""
from __future__ import annotations

import json
import os
import random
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


def parse_doc(text, command):
    """The `writ <command> --json` document, or None when stdout is not that."""
    try:
        doc = json.loads(text)
    except ValueError:
        return None
    if isinstance(doc, dict) and doc.get("command") == command and "ok" in doc:
        return doc
    return None


def error_diagnostics(doc, skip_files=()):
    """The error diagnostics of a document as failure items, and how many were skipped because
    they belong to a file in `skip_files` (an unsealed draft)."""
    items, skipped = [], 0
    for d in doc.get("diagnostics") or []:
        if d.get("severity") != "error":
            continue
        if d.get("file") in skip_files:
            skipped += 1
            continue
        items.append(
            {
                "code": d.get("code"),
                "where": "%s:%s" % (d.get("file"), d.get("line")),
                "message": d.get("message"),
                "fix": d.get("fix"),
            }
        )
    return items, skipped


def failures(doc, skip_files=()):
    """Everything that makes a `writ verify` document fail, in the order an agent should fix it,
    and the number of diagnostics left out because they are about an unsealed draft."""
    items, skipped = error_diagnostics(doc, skip_files)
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
    return items, skipped


def seal_problems(status):
    """What is wrong with the seal in a `writ status --json` document. A contract that is not in
    the lock yet is not a problem: it waits for the human."""
    items = []
    for d in status.get("diagnostics") or []:
        if d.get("code") == "E_SEAL_UNSEALED":
            continue
        items.append({"code": d.get("code"), "where": d.get("file"), "message": d.get("message"), "fix": d.get("fix")})
    if status.get("signature") == "invalid" and not items:
        items.append({"code": "E_SEAL_SIGNATURE", "where": "writ.lock", "message": "the signature of writ.lock does not verify"})
    for d in status.get("check") or []:
        if d.get("severity") == "error" and d.get("code") == "E_CONTRACT_NESTED":
            items.append(
                {
                    "code": d.get("code"),
                    "where": "%s:%s" % (d.get("file"), d.get("line")),
                    "message": d.get("message"),
                    "fix": d.get("fix"),
                }
            )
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


def build_reason(items, fallback, seed, attempt=None, limit=None):
    """The text the agent sees. `items` are the structured failures; `fallback` is
    (exit code, stdout, stderr) of the command that failed when there are none."""
    if items:
        head = "`writ` found problems, so the work is not finished."
    else:
        head = "`writ verify` failed (exit %s), so the work is not finished." % fallback[0]
    if attempt is not None:
        head += " (stop attempt %d of %d)" % (attempt, limit)
    if items:
        shown = items[:MAX_ITEMS]
        body = "\n".join(format_item(i + 1, f) for i, f in enumerate(shown))
        more = len(items) - len(shown)
        if more > 0:
            body += "\n... and %d more; run `writ verify` for the full list." % more
        if seed is not None:
            body += "\nseed %s (replay: writ verify --seed %s)" % (seed, seed)
    else:
        tail = (fallback[2].strip() or fallback[1].strip())[-1200:]
        body = tail or "(no output)"
    seal_items = [i for i in items if str(i.get("code", "")).startswith("E_SEAL_") or i.get("code") == "E_CONTRACT_NESTED"]
    if items and len(seal_items) == len(items):
        advice = (
            "Only the human can renew a seal: tell them which contract or file changed and ask them to "
            "review it and run `writ seal`. Do not edit sealed contracts, writ.lock, writ.toml, or .writ/."
        )
    else:
        advice = (
            "Fix the implementation and run `writ verify` again until it passes. Do not edit sealed "
            "contracts, writ.lock, writ.toml, or .writ/; if the contract itself looks wrong, stop and ask the human."
        )
        if seal_items:
            advice += " The seal problems above are the human's to fix: tell them."
    return ("%s\n%s\n\n%s" % (head, body, advice))[:MAX_REASON]


def review_message(unsealed):
    shown = ", ".join(unsealed[:5]) + (", ..." if len(unsealed) > 5 else "")
    return "writ: %d contract(s) await your review: run `writ seal` (%s)." % (len(unsealed), shown)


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


def run_writ(writ, root, args, timeout):
    """(exit code, stdout, stderr) of `writ <args>` in the project; 124 when it ran out of time."""
    try:
        proc = subprocess.run(
            [writ] + args,
            cwd=root,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            timeout=timeout,
        )
    except subprocess.TimeoutExpired:
        return (
            124,
            "",
            "`writ %s` did not finish within %d seconds. Check for an implementation that hangs or "
            "loops." % (args[0], timeout),
        )
    return proc.returncode, proc.stdout.decode("utf-8", "replace"), proc.stderr.decode("utf-8", "replace")


class Assessment(object):
    """What stops the agent from finishing (`items`, or `fallback` output when nothing structured
    could be read), the seed the verification used, and the contracts waiting for the human."""

    def __init__(self):
        self.items = []
        self.fallback = None
        self.seed = None
        self.unsealed = []

    @property
    def failing(self):
        return bool(self.items) or self.fallback is not None


def assess(writ, root, timeout):
    a = Assessment()
    code, out, err = run_writ(writ, root, ["status", "--json"], min(timeout, 120))
    status = parse_doc(out, "status")
    if status is None:
        a.fallback = (code, out, err)
        return a
    contracts = status.get("contracts")
    if contracts is None:
        # The project cannot be read at all (writ.toml): the diagnostics say why.
        a.items, _ = error_diagnostics(status)
        if not a.items:
            a.fallback = (code, out, err)
        return a
    unsealed_rows = [c for c in contracts if c.get("state") == "unsealed"]
    a.unsealed = [c.get("module") for c in unsealed_rows]
    a.items = seal_problems(status)
    sealed = [c.get("module") for c in contracts if c.get("state") == "sealed"]
    if not sealed or status.get("signature") != "valid":
        return a
    seed = random.SystemRandom().randrange(1, 1 << 53)
    code, out, err = run_writ(writ, root, ["verify"] + sealed + ["--json", "--seed", str(seed)], timeout)
    doc = parse_doc(out, "verify")
    if doc is None:
        if code != 0:
            a.fallback = (code, out, err)
        return a
    found, skipped = failures(doc, set(c.get("file") for c in unsealed_rows))
    a.items += found
    a.seed = doc.get("seed", seed)
    if not found and not skipped and (doc.get("ok") is False or code != 0):
        a.fallback = (code, out, err)
    return a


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
        a = assess(writ, root, timeout)
    except OSError as exc:
        warn("writ: could not run `writ`: %s" % exc)
        return 0
    if not a.failing:
        write_blocks(state, 0)
        if a.unsealed:
            warn(review_message(a.unsealed))
        return 0

    blocks = read_blocks(state) if state else 0
    if blocks < limit:
        write_blocks(state, blocks + 1)
        block(build_reason(a.items, a.fallback, a.seed, blocks + 1, limit))
        return 0
    detail = build_reason(a.items, a.fallback, a.seed).split("\n\n")[0]
    message = (
        "writ: the checks are STILL FAILING after %d stop attempts, and the agent was allowed to "
        "finish anyway. Do not merge this work until they pass.\n%s" % (limit, detail)
    )
    if a.unsealed:
        message += "\n" + review_message(a.unsealed)
    warn(message)
    return 0


if __name__ == "__main__":
    sys.exit(main())
