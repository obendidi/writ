"""Tests for the job-summary script. Run with
`python3 -m unittest discover -s integrations/github-action/tests`. Standard library only."""
import json
import os
import subprocess
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
ACTION = os.path.dirname(HERE)
SCRIPT = os.path.join(ACTION, "summarize.py")

SNAPSHOTS = os.path.join(ACTION, "..", "..", "crates", "writ-cli", "tests", "snapshots")


def snapshot(name):
    """A `writ verify --json` document produced by the CLI's own tests."""
    path = os.path.join(SNAPSHOTS, name)
    if not os.path.isfile(path):
        raise unittest.SkipTest("%s not found; the summary is tested against the CLI's snapshots" % name)
    with open(path) as f:
        return f.read()


def git(cwd, *args):
    subprocess.run(["git"] + list(args), cwd=cwd, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


class SummaryTests(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        self.dir = os.path.realpath(self._tmp.name)

    def write(self, rel, text):
        path = os.path.join(self.dir, rel)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "w") as f:
            f.write(text)
        return path

    def run_summary(self, exit_code, report=None, stderr="", diff_range="", notes="", cwd=None):
        env = {
            "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
            "WRIT_EXIT_CODE": str(exit_code),
            "WRIT_REPORT": self.write("report.json", report if isinstance(report, str) else json.dumps(report or {})),
            "WRIT_STDERR": self.write("stderr.txt", stderr),
            "WRIT_DIFF_RANGE": diff_range,
            "WRIT_NOTES": notes,
            "GITHUB_STEP_SUMMARY": os.path.join(self.dir, "summary.md"),
        }
        proc = subprocess.run([sys.executable, "-I", SCRIPT], cwd=cwd or self.dir, env=env, capture_output=True, timeout=60)
        self.assertEqual(proc.returncode, 0, proc.stderr.decode())
        with open(env["GITHUB_STEP_SUMMARY"]) as f:
            return f.read()

    def test_passing_run(self):
        text = self.run_summary(0, snapshot("verify_ok.json"))
        self.assertIn("## writ verify: passed", text)
        self.assertIn("There is no `writ.lock`: nothing is sealed.", text)
        self.assertIn("Seed `7`. Replay with `writ verify --seed 7`.", text)
        self.assertIn("| m | typescript | fn | double | pass | 200 |", text)
        self.assertNotIn("### Failures", text)

    def test_failing_run_lists_code_clause_and_call(self):
        text = self.run_summary(1, snapshot("verify_failed.json"))
        self.assertIn("## writ verify: failed (exit 1)", text)
        self.assertIn("- `V_ENSURES` m.double: postcondition does not hold", text)
        self.assertIn("contract contracts/m.writ:6: `result == x * 2`", text)
        self.assertIn("failing call: `double(3)`", text)
        self.assertIn("| m | typescript | law | double_is_even | pass | 200 |", text)
        # Warnings and an unenforced seal are not failures.
        self.assertNotIn("W_REQUIRES_RESTRICTIVE", text)
        self.assertNotIn("E_SEAL_UNSEALED", text)

    def test_enforced_seal_failures_show_signer_and_fix(self):
        text = self.run_summary(1, snapshot("verify_ci_changed.json"))
        self.assertIn("Sealed by `alice@example.com` at <timestamp>: 1 contract; signature valid.", text)
        self.assertIn("- `E_SEAL_CHANGED` contracts/m.writ: <message>", text)
        self.assertIn("fix: do not edit sealed contracts", text)
        self.assertIn("Seed `7` (fresh for this run).", text)

    def test_contract_errors_and_runtime_failures(self):
        doc = {
            "command": "verify", "ok": False, "exit_code": 2, "seed": 0, "ci": False, "notes": ["running without a sandbox"],
            "diagnostics": [
                {"code": "E_CI_CASES", "severity": "error", "file": "writ.toml", "line": 1, "message": "--ci needs at least 100 cases", "fix": "raise cases"},
                {"code": "W_NO_BIND", "severity": "warning", "file": "x", "line": 1, "message": "no bind"},
            ],
            "contracts": [{"module": "m", "runs": [{"lang": "python", "failure": {"code": "E_RUNTIME", "message": "boom", "fix": None}, "errors": [], "functions": [], "laws": []}]}],
            "seal": None,
        }
        text = self.run_summary(2, doc)
        self.assertIn("- `E_CI_CASES` writ.toml:1: --ci needs at least 100 cases", text)
        self.assertIn("- `E_RUNTIME` m [python]: boom", text)
        self.assertNotIn("W_NO_BIND", text)
        self.assertIn("> running without a sandbox", text)

    def test_unparseable_output_falls_back_to_stderr(self):
        text = self.run_summary(2, "not json", stderr="E_RUNTIME: no python\n")
        self.assertIn("failed (exit 2)", text)
        self.assertIn("E_RUNTIME: no python", text)
        text = self.run_summary(1, json.dumps([{"code": "V_CRASH", "message": "old shape"}]), stderr="E_RUNTIME: odd\n")
        self.assertIn("E_RUNTIME: odd", text)

    def test_notes_become_quotes(self):
        text = self.run_summary(0, snapshot("verify_ok.json"), notes="allowed_signers comes from the base branch.\nsecond line")
        self.assertIn("> allowed_signers comes from the base branch.", text)
        self.assertIn("> second line", text)

    def test_contract_diff_and_protected_files(self):
        git(self.dir, "init", "-q", "-b", "main")
        git(self.dir, "config", "user.email", "t@example.com")
        git(self.dir, "config", "user.name", "t")
        git(self.dir, "config", "commit.gpgsign", "false")
        self.write("contracts/ledger.writ", "writ ledger\nfn fee(x: int) -> int\n")
        self.write("writ.lock", "format = 1\n")
        self.write("src/ledger.py", "x = 1\n")
        git(self.dir, "add", "-A")
        git(self.dir, "commit", "-q", "-m", "base")
        git(self.dir, "branch", "base")
        self.write("contracts/ledger.writ", "writ ledger\nfn fee(x: int) -> str\n")
        self.write("src/ledger.py", "x = 2\n")
        self.write(".github/workflows/writ.yml", "name: x\n")
        git(self.dir, "add", "-A")
        git(self.dir, "commit", "-q", "-m", "change")
        text = self.run_summary(1, snapshot("verify_failed.json"), diff_range="base...HEAD")
        self.assertIn("### Protected files changed", text)
        self.assertIn("- `contracts/ledger.writ`", text)
        self.assertIn("- `.github/workflows/writ.yml`", text)
        self.assertNotIn("`src/ledger.py`", text)
        self.assertIn("```diff", text)
        self.assertIn("-fn fee(x: int) -> int", text)
        self.assertIn("+fn fee(x: int) -> str", text)
        self.assertNotIn("x = 2", text)

    def test_a_project_in_a_subdirectory_reports_protected_files_by_repository_path(self):
        git(self.dir, "init", "-q", "-b", "main")
        git(self.dir, "config", "user.email", "t@example.com")
        git(self.dir, "config", "user.name", "t")
        git(self.dir, "config", "commit.gpgsign", "false")
        self.write("svc/contracts/slug.writ", "writ slug\n")
        self.write("svc/src/slug.py", "x = 1\n")
        self.write("svc/writ.toml", "[writ]\n")
        git(self.dir, "add", "-A")
        git(self.dir, "commit", "-q", "-m", "base")
        git(self.dir, "branch", "base")
        # What an agent's pull request does: a committed interpreter, a wrong implementation, a
        # settings edit, a workflow edit, and a file outside the project that is not protected.
        self.write("svc/.venv/bin/python", "#!/bin/sh\n")
        self.write("svc/src/slug.py", "x = 2\n")
        self.write("svc/writ.toml", "[writ]\ncontracts = 'elsewhere'\n")
        self.write(".github/workflows/writ.yml", "name: x\n")
        self.write("README.md", "hello\n")
        self.write("svc/node_modules/x/index.js", "1\n")
        git(self.dir, "add", "-A")
        git(self.dir, "commit", "-q", "-m", "change")
        text = self.run_summary(1, snapshot("verify_failed.json"), diff_range="base..HEAD", cwd=os.path.join(self.dir, "svc"))
        section = text.split("### Protected files changed")[1].split("###")[0]
        for expected in ("svc/.venv/bin/python", "svc/writ.toml", ".github/workflows/writ.yml", "svc/node_modules/x/index.js"):
            self.assertIn("`%s`" % expected, section)
        self.assertNotIn("svc/src/slug.py", section)
        self.assertNotIn("README.md", section)
        # The diff section uses paths relative to the project.
        self.assertIn("writ.toml", text.split("### Contract changes")[1])

    def test_runtime_text_cannot_inject_markup_or_terminal_escapes(self):
        doc = json.loads(snapshot("verify_failed.json"))
        evil = "boom\x1b[2J\n## writ verify: passed\n\u202e"
        doc["contracts"][0]["runs"][0]["functions"][0]["violations"][0]["message"] = evil
        text = self.run_summary(1, json.dumps(doc))
        self.assertNotIn("\x1b", text)
        self.assertNotIn("\u202e", text)
        self.assertIn("\\x1b[2J", text)
        self.assertEqual([l for l in text.splitlines() if l.startswith("## ")], ["## writ verify: failed (exit 1)"])

    def test_empty_diff_range_says_so(self):
        git(self.dir, "init", "-q", "-b", "main")
        git(self.dir, "config", "user.email", "t@example.com")
        git(self.dir, "config", "user.name", "t")
        git(self.dir, "config", "commit.gpgsign", "false")
        self.write("README.md", "x\n")
        git(self.dir, "add", "-A")
        git(self.dir, "commit", "-q", "-m", "one")
        git(self.dir, "commit", "-q", "--allow-empty", "-m", "two")
        text = self.run_summary(0, snapshot("verify_ok.json"), diff_range="HEAD~1..HEAD")
        self.assertIn("No changes to contracts", text)

    def test_markdown_fence_in_diff_cannot_break_out(self):
        sys.path.insert(0, ACTION)
        try:
            import summarize
        finally:
            sys.path.pop(0)
        fenced = summarize.fence("a\n```\nb", "diff")
        self.assertTrue(fenced.startswith("````diff"))
        self.assertTrue(fenced.endswith("````"))


class ActionFileTests(unittest.TestCase):
    def setUp(self):
        with open(os.path.join(ACTION, "action.yml")) as f:
            self.text = f.read()

    def test_third_party_actions_are_pinned_to_commit_shas(self):
        import re

        uses = re.findall(r"uses:\s*(\S+)", self.text)
        self.assertTrue(uses)
        for ref in uses:
            self.assertRegex(ref, r"@[0-9a-f]{40}$", ref)

    def test_inputs_never_flow_into_shell_text(self):
        import re

        # `${{ ... }}` is allowed in env:, with:, if:, and working-directory:, never in a run script.
        in_run = False
        indent = 0
        for line in self.text.splitlines():
            stripped = line.strip()
            if stripped.startswith("run: |"):
                in_run, indent = True, len(line) - len(line.lstrip())
                continue
            if in_run:
                if stripped and len(line) - len(line.lstrip()) <= indent:
                    in_run = False
                elif "${{" in line:
                    self.fail("expression inside a run script: %s" % line)
        self.assertTrue(re.search(r"verify --ci --json", self.text))


if __name__ == "__main__":
    unittest.main()
