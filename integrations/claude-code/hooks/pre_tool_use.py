#!/usr/bin/env python3
"""writ PreToolUse hook for Claude Code.

Denies agent tool calls that would change what a human sealed:

* Edit / Write / MultiEdit / NotebookEdit on a sealed contract (a path listed in writ.lock),
  on writ.lock, on writ.toml of a sealed project, anywhere under .writ/ or .venv/, or on the
  copy of these hooks in .claude/hooks/writ/.
* Bash commands that run `writ seal`, run `ssh-keygen -Y sign`, or obviously write to those
  paths (redirects, tee, sed -i, mv/cp/rm, dd, git checkout/restore, inline scripts).

This is a convenience, not a boundary: an agent that can run arbitrary code can get around any
string matching. The boundary is CI checking writ.lock's SSH signature against allowed_signers
the agent cannot change (docs/trust.md).

Setting WRIT_SEALED_EDIT=ask in the environment that launches Claude Code turns the denial of
sealed-contract edits (Edit/Write tools only) into a prompt, so a human can approve a proposed
contract change; the contract then shows up as changed until the human runs `writ seal`.

Input: the PreToolUse JSON on stdin. Output: a permission decision JSON on stdout, or nothing
to leave the decision to Claude Code's normal flow. Python 3.8+, standard library only.
"""
from __future__ import annotations

import fnmatch
import glob
import json
import os
import re
import sys

CASE_INSENSITIVE = sys.platform in ("darwin", "win32")

FILE_TOOLS = ("Edit", "Write", "MultiEdit", "NotebookEdit")
PATH_KEYS = ("file_path", "notebook_path", "path")

NO_EDIT_SEALED = (
    "{rel} is sealed: it is listed in writ.lock, so a human approved exactly these bytes. "
    "Do not edit it. If the contract looks wrong, stop and tell the human what should change; "
    "they edit it and run `writ seal`. Fix the implementation instead."
)
NO_EDIT_LOCK = (
    "writ.lock, writ.toml (in a sealed project), .writ/, .venv/, and the installed hooks are the "
    "human's: they decide what is checked and how, and `writ seal` writes the first three. Do not "
    "edit them. If something there looks wrong, stop and ask the human."
)
NO_SEAL = (
    "`writ seal` signs contracts and only a human can run it. Run `writ check` and `writ lint`, "
    "show the human the contract, and ask them to run `writ seal` in their own terminal."
)
NO_SIGN = (
    "`ssh-keygen -Y sign` is how contracts get sealed. Only the human signs; ask them to run "
    "`writ seal`."
)
NO_WRITE = (
    "This command would change {what}, which only the human changes through `writ seal`. "
    "Do not modify sealed contracts, writ.lock, writ.toml or .writ/. If the contract looks "
    "wrong, stop and ask the human."
)

# ---------------------------------------------------------------------------------------------
# Paths and projects


def key(path):
    """Comparison key for a path: resolved symlinks, and folded case where the filesystem is."""
    path = os.path.realpath(path)
    return path.lower() if CASE_INSENSITIVE else path


def find_root(start):
    """Nearest ancestor directory (inclusive) holding writ.toml, or None."""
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


class Project:
    """What is protected under one writ project root."""

    def __init__(self, root):
        self.root = root
        self.lock = os.path.join(root, "writ.lock")
        self.config = os.path.join(root, "writ.toml")
        self.has_lock = os.path.isfile(self.lock)
        self.writ_dir = key(os.path.join(root, ".writ"))
        # The copy of these hooks that `writ init --agent claude` installs into the project.
        self.hook_dir = key(os.path.join(root, ".claude", "hooks", "writ"))
        # The project's Python environment: its interpreter runs the checks locally.
        self.venv_dir = key(os.path.join(root, ".venv"))
        self.sealed = {}
        self.sealed_unreadable = False
        if self.has_lock:
            self._read_lock()
        self.extra = []
        self._read_config()

    def _read_lock(self):
        try:
            with open(self.lock, encoding="utf-8") as f:
                text = f.read()
        except OSError:
            self.sealed_unreadable = True
            return
        for match in re.finditer(r'^\s*path\s*=\s*"((?:[^"\\]|\\.)*)"', text, re.M):
            try:
                rel = json.loads('"%s"' % match.group(1))
            except ValueError:
                continue
            self.sealed[key(os.path.join(self.root, rel))] = rel
        if not self.sealed:
            self.sealed_unreadable = True

    def _read_config(self):
        try:
            with open(self.config, encoding="utf-8") as f:
                text = f.read()
        except OSError:
            return
        match = re.search(r'^\s*allowed_signers\s*=\s*"([^"]+)"', text, re.M)
        if match:
            self.extra.append(key(os.path.join(self.root, match.group(1))))

    def classify(self, path):
        """None, or (kind, display) when `path` is protected. kind: sealed | lock."""
        k = key(path)
        if k in self.sealed:
            return ("sealed", self.sealed[k])
        if self.sealed_unreadable and k.endswith(".writ"):
            return ("sealed", os.path.relpath(path, self.root))
        if k == key(self.lock) or k in self.extra:
            return ("lock", os.path.relpath(path, self.root))
        if k == key(self.config) and self.has_lock:
            return ("lock", "writ.toml")
        if k == self.writ_dir or k.startswith(self.writ_dir + os.sep):
            return ("lock", os.path.relpath(path, self.root))
        if k == self.hook_dir or k.startswith(self.hook_dir + os.sep):
            return ("lock", os.path.relpath(path, self.root))
        if k == self.venv_dir or k.startswith(self.venv_dir + os.sep):
            return ("lock", os.path.relpath(path, self.root))
        return None

    def covers(self, path):
        """True when `path` is a directory that contains something protected."""
        k = key(path)
        prefix = k.rstrip(os.sep) + os.sep
        protected = list(self.sealed) + self.extra + [
            key(self.lock),
            self.writ_dir,
            self.hook_dir,
            self.venv_dir,
        ]
        if self.has_lock:
            protected.append(key(self.config))
        return any(p == k or p.startswith(prefix) for p in protected)

    def code_mentions(self, text):
        """Protected names that an inline script mentions."""
        names = ["writ.lock", ".writ/", ".writ\\", "allowed_signers"]
        if self.has_lock:
            names.append("writ.toml")
        for rel in self.sealed.values():
            names.append(rel)
            names.append(os.path.basename(rel))
        lowered = text.lower() if CASE_INSENSITIVE else text
        return [n for n in names if (n.lower() if CASE_INSENSITIVE else n) in lowered]


class Guard:
    def __init__(self, cwd):
        self.cwd = cwd or os.getcwd()
        self._projects = {}
        base = os.environ.get("CLAUDE_PROJECT_DIR")
        self.base_roots = [r for r in (find_root(self.cwd), find_root(base) if base else None) if r]

    def project(self, root):
        if root not in self._projects:
            self._projects[root] = Project(root)
        return self._projects[root]

    def projects_for(self, abs_path):
        roots = list(self.base_roots)
        near = find_root(os.path.dirname(abs_path) or ".")
        if near and near not in roots:
            roots.append(near)
        return [self.project(r) for r in roots]

    def expand(self, raw, cwd):
        """Absolute candidate paths for a path-like word; globs are expanded."""
        if raw is None or raw == "":
            return []
        expanded = os.path.expanduser(os.path.expandvars(raw))
        if "$" in expanded or "`" in expanded:
            return []
        absolute = expanded if os.path.isabs(expanded) else os.path.join(cwd, expanded)
        absolute = os.path.normpath(absolute)
        if any(c in absolute for c in "*?["):
            hits = glob.glob(absolute)
            return hits + [absolute]
        return [absolute]

    def path_reason(self, raw, cwd, destructive=False):
        """Reason string when `raw` names (or, if destructive, contains) protected files."""
        for absolute in self.expand(raw, cwd):
            for project in self.projects_for(absolute):
                hit = project.classify(absolute)
                if hit:
                    return describe(hit)
                if "*" in absolute or "?" in absolute or "[" in absolute:
                    pattern = key(absolute) if not CASE_INSENSITIVE else absolute.lower()
                    targets = list(project.sealed) + project.extra + [key(project.lock)]
                    if any(fnmatch.fnmatchcase(t, pattern) for t in targets) or pattern.startswith(
                        project.writ_dir + os.sep
                    ):
                        return NO_WRITE.format(what="protected writ files")
                if destructive and project.covers(absolute):
                    return NO_WRITE.format(what="a directory holding sealed contracts or writ.lock")
        return None

    def code_reason(self, code, cwd):
        """Inline script that both names a protected path and writes."""
        if not code or not WRITE_WORDS.search(code):
            return None
        for project in self.base_roots + [r for r in [find_root(cwd)] if r]:
            if self.project(project).code_mentions(code):
                return NO_WRITE.format(what="protected writ files")
        return None


def describe(hit):
    kind, rel = hit
    return NO_EDIT_SEALED.format(rel=rel) if kind == "sealed" else NO_EDIT_LOCK


WRITE_WORDS = re.compile(
    r"(write\w*|unlink|remove|rename|replace|copy\w*|\bmove\b|truncate|rmtree|symlink|\blink\b|"
    r"chmod|touch|\bsed\s+-\w*i|\btee\b|\bmv\b|\bcp\b|\brm\b|"
    r"open\s*\([^)]*,\s*['\"][^'\"]*[wax+]|>>?)",
    re.I,
)

# ---------------------------------------------------------------------------------------------
# A small shell tokenizer: enough to find commands, arguments, and redirects.

SEPARATORS = {";", "&", "&&", "||", "|", "|&", "(", ")", "`", "\n", ";;"}
WRITE_REDIRECTS = {">", ">>", ">|", "&>", "&>>", "<>"}
OPERATORS = ["&>>", "<<<", "<<-", "&&", "||", "|&", ";;", ">>", ">|", ">&", "&>", "<<", "<&", "<>"]


class Cmd:
    def __init__(self):
        self.words = []
        self.redirects = []  # (operator, target word)
        self.heredocs = []  # bodies

    def empty(self):
        return not self.words and not self.redirects and not self.heredocs


def tokenize(src):
    toks = []  # ("w", text) | ("op", text) | ("hd", body or None)
    pending = []  # (token index, delimiter, strip_tabs)
    buf = []
    in_word = False
    expect = None  # strip_tabs flag, set while the next word is a heredoc delimiter
    hd_index = None
    i, n = 0, len(src)

    def flush():
        nonlocal in_word, expect, hd_index
        if not in_word:
            return
        word = "".join(buf)
        del buf[:]
        in_word = False
        if expect is not None:
            pending.append((hd_index, word, expect))
            expect = None
            return
        toks.append(("w", word))

    while i < n:
        c = src[i]
        if c in " \t":
            flush()
            i += 1
        elif c == "\n":
            flush()
            toks.append(("op", "\n"))
            i += 1
            for index, delim, strip in pending:
                lines = []
                while i < n:
                    end = src.find("\n", i)
                    end = n if end == -1 else end
                    line = src[i:end]
                    i = min(end + 1, n)
                    if (line.lstrip("\t") if strip else line) == delim:
                        break
                    lines.append(line)
                toks[index] = ("hd", "\n".join(lines))
            del pending[:]
        elif c == "#" and not in_word:
            while i < n and src[i] != "\n":
                i += 1
        elif c == "\\":
            if i + 1 < n and src[i + 1] == "\n":
                i += 2
                continue
            if i + 1 < n:
                buf.append(src[i + 1])
                in_word = True
            i += 2
        elif c == "'":
            end = src.find("'", i + 1)
            end = n if end == -1 else end
            buf.append(src[i + 1 : end])
            in_word = True
            i = end + 1
        elif c == '"':
            j = i + 1
            part = []
            while j < n and src[j] != '"':
                if src[j] == "\\" and j + 1 < n and src[j + 1] in '"\\$`\n':
                    part.append(src[j + 1])
                    j += 2
                else:
                    part.append(src[j])
                    j += 1
            buf.append("".join(part))
            in_word = True
            i = j + 1
        elif c in ";&|<>()`":
            if in_word and c in "<>" and "".join(buf).isdigit():
                del buf[:]
                in_word = False
            if c == "(" and in_word and "".join(buf) == "$":
                del buf[:]
                in_word = False
            flush()
            op = c
            for candidate in OPERATORS:
                if src.startswith(candidate, i):
                    op = candidate
                    break
            toks.append(("op", op))
            i += len(op)
            if op in ("<<", "<<-"):
                toks.append(("hd", None))
                hd_index = len(toks) - 1
                expect = op == "<<-"
        else:
            buf.append(c)
            in_word = True
            i += 1
    flush()
    return toks


def split_commands(src):
    cmds = []
    cur = Cmd()
    toks = tokenize(src)
    i = 0
    while i < len(toks):
        kind, value = toks[i]
        i += 1
        if kind == "op" and value in SEPARATORS:
            if not cur.empty():
                cmds.append(cur)
            cur = Cmd()
        elif kind == "op" and value in WRITE_REDIRECTS | {">&", "<", "<<<", "<&"}:
            if i < len(toks) and toks[i][0] == "w":
                cur.redirects.append((value, toks[i][1]))
                i += 1
        elif kind == "op":
            continue
        elif kind == "hd":
            if value is not None:
                cur.heredocs.append(value)
        else:
            cur.words.append(value)
    if not cur.empty():
        cmds.append(cur)
    return cmds


# ---------------------------------------------------------------------------------------------
# Command analysis

WRAPPERS = {"sudo", "doas", "env", "command", "exec", "nohup", "time", "nice", "ionice", "stdbuf", "builtin", "setsid", "caffeinate"}
SHELLS = {"sh", "bash", "zsh", "dash", "ksh", "fish"}
INTERPRETERS = {"python", "python3", "python2", "node", "nodejs", "deno", "bun", "perl", "ruby", "php", "lua", "osascript", "pwsh"}
EDITORS = {"vi", "vim", "nvim", "nano", "emacs", "ed", "ex", "sponge", "pico"}
CODE_FLAGS = {"-c", "-e", "-p", "-r", "--eval", "--print", "-E", "-pe", "-ne", "-pi", "-i"}
KEYWORDS = {"{", "}", "!", "if", "then", "elif", "else", "do", "while", "until", "time"}
ASSIGNMENT = re.compile(r"^[A-Za-z_][A-Za-z0-9_]*=")
INLINE_EDIT_FLAG = re.compile(r"^-[A-Za-z]*i[A-Za-z0-9.~_-]*$|^--in-place(=.*)?$")


def basename(word):
    return os.path.basename(word.rstrip("/")) if word else ""


def non_options(args):
    out = []
    after_dashes = False
    for arg in args:
        if after_dashes or not arg.startswith("-") or arg == "-":
            out.append(arg)
        elif arg == "--":
            after_dashes = True
    return out


def subcommand(args):
    """First positional word of a `writ` argument list; `--root` takes a value."""
    i = 0
    while i < len(args):
        a = args[i]
        if a == "--root" and i + 1 < len(args):
            i += 2
        elif a.startswith("-"):
            i += 1
        else:
            return a
    return None


def strip_wrappers(words):
    words = list(words)
    while words:
        head = words[0]
        if ASSIGNMENT.match(head) or head in KEYWORDS:
            words.pop(0)
        elif basename(head) in WRAPPERS:
            name = basename(head)
            words.pop(0)
            while words and (words[0].startswith("-") or (name == "env" and ASSIGNMENT.match(words[0]))):
                flag = words.pop(0)
                if name in ("sudo", "doas") and flag in ("-u", "-g", "-C", "-h", "-p", "-U", "-r", "-t") and words:
                    words.pop(0)
                if name in ("nice", "ionice") and flag in ("-n", "-c") and words:
                    words.pop(0)
        else:
            break
    return words


def analyze_shell(src, guard, cwd, depth=0):
    """Deny reason for a shell command line, or None."""
    if depth > 4:
        return None
    for cmd in split_commands(src):
        for op, target in cmd.redirects:
            if op in WRITE_REDIRECTS:
                reason = guard.path_reason(target, cwd)
                if reason:
                    return reason
        words = strip_wrappers(cmd.words)
        if not words:
            continue
        name = basename(words[0])
        args = words[1:]

        if name in ("cd", "pushd") and args:
            target = non_options(args)
            if target:
                nxt = os.path.normpath(os.path.join(cwd, os.path.expanduser(target[0])))
                if os.path.isdir(nxt):
                    cwd = nxt
            continue

        reason = analyze_command(name, words, args, cmd, guard, cwd, depth)
        if reason:
            return reason
        for word in cmd.words:
            for inner in re.findall(r"\$\(([^()]*)\)|`([^`]*)`", word):
                text = inner[0] or inner[1]
                reason = analyze_shell(text, guard, cwd, depth + 1)
                if reason:
                    return reason
    return None


def analyze_command(name, words, args, cmd, guard, cwd, depth):
    if name in ("writ", "writ.exe") and subcommand(args) == "seal":
        return NO_SEAL
    if name == "cargo" and "--" in args and subcommand(args[args.index("--") + 1 :]) == "seal":
        return NO_SEAL
    if name == "ssh-keygen":
        for i, a in enumerate(args):
            if a == "-Ysign" or (a == "-Y" and args[i + 1 : i + 2] == ["sign"]):
                return NO_SIGN
    if name == "tee":
        return first_reason(guard, non_options(args), cwd)
    if name in ("truncate", "shred"):
        return first_reason(guard, non_options(args), cwd, destructive=True)
    if name in ("rm", "unlink", "rmdir"):
        return first_reason(guard, non_options(args), cwd, destructive=True)
    if name in ("mv", "rename"):
        return first_reason(guard, non_options(args), cwd, destructive=True)
    if name in ("cp", "install", "rsync", "ln", "ditto"):
        return copy_reason(name, args, guard, cwd)
    if name in ("sed", "perl", "ruby", "awk", "gawk"):
        if any(INLINE_EDIT_FLAG.match(a) for a in args) or (
            name in ("awk", "gawk") and "inplace" in args
        ):
            reason = first_reason(guard, non_options(args), cwd)
            if reason:
                return reason
    if name == "dd":
        for a in args:
            if a.startswith("of="):
                reason = guard.path_reason(a[3:], cwd)
                if reason:
                    return reason
    if name in ("patch",):
        reason = first_reason(guard, non_options(args), cwd)
        if reason:
            return reason
    if name in EDITORS:
        reason = first_reason(guard, non_options(args), cwd)
        if reason:
            return reason
    if name == "git":
        reason = git_reason(args, guard, cwd)
        if reason:
            return reason
    if name in SHELLS:
        for i, a in enumerate(args):
            if a in ("-c", "-lc", "-ec", "-xc") and i + 1 < len(args):
                reason = analyze_shell(args[i + 1], guard, cwd, depth + 1)
                if reason:
                    return reason
        for body in cmd.heredocs:
            reason = analyze_shell(body, guard, cwd, depth + 1)
            if reason:
                return reason
        script = next((a for a in args if not a.startswith("-")), None)
        if script and not any(a in ("-c", "-lc", "-ec", "-xc") for a in args):
            reason = script_reason(script, guard, cwd, shell=True, depth=depth)
            if reason:
                return reason
    if name == "eval" and args:
        reason = analyze_shell(" ".join(args), guard, cwd, depth + 1)
        if reason:
            return reason
    if name in INTERPRETERS or re.match(r"^python[0-9.]*$", name):
        codes = []
        for i, a in enumerate(args):
            if a in CODE_FLAGS and i + 1 < len(args):
                codes.append(args[i + 1])
            elif a.startswith("--eval=") or a.startswith("--print="):
                codes.append(a.split("=", 1)[1])
        codes.extend(cmd.heredocs)
        for code in codes:
            reason = guard.code_reason(code, cwd)
            if reason:
                return reason
        script = next((a for a in args if not a.startswith("-")), None)
        if script and not codes:
            reason = script_reason(script, guard, cwd, shell=False, depth=depth)
            if reason:
                return reason
    return None


def first_reason(guard, paths, cwd, destructive=False):
    for p in paths:
        reason = guard.path_reason(p, cwd, destructive=destructive)
        if reason:
            return reason
    return None


def copy_reason(name, args, guard, cwd):
    target_dir = None
    rest = []
    skip = False
    for i, a in enumerate(args):
        if skip:
            skip = False
        elif a in ("-t", "--target-directory") and i + 1 < len(args):
            target_dir = args[i + 1]
            skip = True
        elif a.startswith("--target-directory="):
            target_dir = a.split("=", 1)[1]
        elif not a.startswith("-"):
            rest.append(a)
    if target_dir is None:
        if len(rest) < 2:
            return None
        target_dir, sources = rest[-1], rest[:-1]
    else:
        sources = rest
    reason = guard.path_reason(target_dir, cwd)
    if reason:
        return reason
    for expanded in guard.expand(target_dir, cwd):
        if os.path.isdir(expanded):
            for src in sources:
                reason = guard.path_reason(os.path.join(expanded, basename(src)), cwd)
                if reason:
                    return reason
    return None


GIT_PATH_COMMANDS = {"checkout", "restore", "rm", "mv", "clean", "reset", "apply", "stash", "switch"}


def git_reason(args, guard, cwd):
    i = 0
    while i < len(args):
        a = args[i]
        if a == "-C" and i + 1 < len(args):
            cwd = os.path.normpath(os.path.join(cwd, args[i + 1]))
            i += 2
        elif a in ("-c", "--git-dir", "--work-tree", "--namespace") and i + 1 < len(args):
            i += 2
        elif a.startswith("-"):
            i += 1
        else:
            break
    if i >= len(args) or args[i] not in GIT_PATH_COMMANDS:
        return None
    paths = [a for a in args[i + 1 :] if not a.startswith("-")]
    # `git checkout <branch>` names no path; `git checkout .` or `-- <path>` does.
    return first_reason(guard, paths, cwd, destructive=True)


def script_reason(script, guard, cwd, shell, depth):
    path = script if os.path.isabs(script) else os.path.join(cwd, script)
    try:
        if os.path.getsize(path) > 200_000:
            return None
        with open(path, encoding="utf-8", errors="replace") as f:
            text = f.read()
    except OSError:
        return None
    if shell:
        return analyze_shell(text, guard, cwd, depth + 1)
    return guard.code_reason(text, cwd)


# ---------------------------------------------------------------------------------------------
# Entry point


def decision(kind, reason):
    print(
        json.dumps(
            {
                "hookSpecificOutput": {
                    "hookEventName": "PreToolUse",
                    "permissionDecision": kind,
                    "permissionDecisionReason": reason,
                }
            }
        )
    )


def evaluate(payload):
    """(decision kind, reason) or None to stay out of the way."""
    tool = payload.get("tool_name", "")
    tool_input = payload.get("tool_input") or {}
    cwd = payload.get("cwd") or os.getcwd()
    guard = Guard(cwd)

    if tool in FILE_TOOLS:
        for k in PATH_KEYS:
            raw = tool_input.get(k)
            if not isinstance(raw, str) or not raw:
                continue
            absolute = raw if os.path.isabs(raw) else os.path.join(cwd, raw)
            for project in guard.projects_for(os.path.normpath(absolute)):
                hit = project.classify(os.path.normpath(absolute))
                if hit:
                    if hit[0] == "sealed" and os.environ.get("WRIT_SEALED_EDIT") == "ask":
                        return ("ask", "%s is sealed. Approve only if you want to change the contract; "
                                       "it will count as changed until you run `writ seal`." % hit[1])
                    return ("deny", describe(hit))
        return None

    if tool == "Bash":
        command = tool_input.get("command")
        if isinstance(command, str) and command:
            reason = analyze_shell(command, guard, cwd)
            if reason:
                return ("deny", reason)
    return None


def main():
    try:
        payload = json.load(sys.stdin)
    except ValueError:
        return 0
    try:
        result = evaluate(payload)
    except Exception as exc:  # a hook bug must not wedge the session
        sys.stderr.write("writ hook error (not blocking): %s: %s\n" % (type(exc).__name__, exc))
        return 1
    if result:
        decision(*result)
    return 0


if __name__ == "__main__":
    sys.exit(main())
