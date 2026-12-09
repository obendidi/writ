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

LOCK = """\
format = 1
writ_version = "0.1.0"
signer = "alice@example.com"
timestamp = "2026-12-10T12:00:00Z"
signature = '''
-----BEGIN SSH SIGNATURE-----
AAAA
-----END SSH SIGNATURE-----
'''

[[contract]]
module = "ledger"
path = "contracts/ledger.writ"
sha256 = "%s"
""" % ("ab" * 32)

FAILING = {
    "contract": "ledger",
    "command": "verify",
    "seed": 424242,
    "functions": [
        {"name": "apply_batch", "status": "pass", "cases": 200, "violations": []},
        {
            "name": "fee",
            "status": "fail",
            "cases": 12,
            "violations": [
                {
                    "code": "V_ENSURES",
                    "clause": {"kind": "ensures", "index": 0, "line": 37, "text": "result >= 0"},
                    "message": "postcondition does not hold",
                    "call": 'fee(Transfer(src="a", dst="b", amount=1, fee_bps=30))',
                }
            ],
        },
    ],
    "laws": [{"name": "fee_never_negative", "status": "pass", "cases": 200, "violations": []}],
    "errors": [],
}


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

    def run_summary(self, exit_code, report=None, stderr="", diff_range="", notes=""):
        env = {
            "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
            "WRIT_EXIT_CODE": str(exit_code),
            "WRIT_REPORT": self.write("report.json", report if isinstance(report, str) else json.dumps(report or {})),
            "WRIT_STDERR": self.write("stderr.txt", stderr),
            "WRIT_DIFF_RANGE": diff_range,
            "WRIT_NOTES": notes,
            "GITHUB_STEP_SUMMARY": os.path.join(self.dir, "summary.md"),
        }
        proc = subprocess.run([sys.executable, "-I", SCRIPT], cwd=self.dir, env=env, capture_output=True, timeout=60)
        self.assertEqual(proc.returncode, 0, proc.stderr.decode())
        with open(env["GITHUB_STEP_SUMMARY"]) as f:
            return f.read()

    def test_passing_run(self):
        self.write("writ.lock", LOCK)
        text = self.run_summary(0, {"contract": "ledger", "seed": 7, "functions": [{"name": "fee", "status": "pass", "cases": 200}], "laws": []})
        self.assertIn("## writ verify: passed", text)
        self.assertIn("Sealed by `alice@example.com` at 2026-12-10T12:00:00Z: 1 contract.", text)
        self.assertIn("Replay with `writ verify --seed 7`", text)
        self.assertIn("| ledger | fn | fee | pass | 200 |", text)
        self.assertNotIn("### Failures", text)

    def test_failing_run_lists_code_clause_and_call(self):
        self.write("writ.lock", LOCK)
        text = self.run_summary(1, FAILING)
        self.assertIn("## writ verify: failed (exit 1)", text)
        self.assertIn("`V_ENSURES` ledger.fee: postcondition does not hold", text)
        self.assertIn("clause: `result >= 0`", text)
        self.assertIn("failing call: `fee(Transfer(src=\"a\", dst=\"b\", amount=1, fee_bps=30))`", text)
        self.assertIn("Seed `424242`", text)
        self.assertIn("| ledger | law | fee_never_negative | pass | 200 |", text)

    def test_seal_diagnostics_in_a_diagnostics_array(self):
        diags = [
            {"code": "E_SEAL_SIGNATURE", "severity": "error", "file": "writ.lock", "line": 0, "message": "signature does not verify"},
            {"code": "W_REQUIRES_RESTRICTIVE", "severity": "warning", "message": "only 2% satisfy requires"},
        ]
        text = self.run_summary(1, diags)
        self.assertIn("`E_SEAL_SIGNATURE` writ.lock:0: signature does not verify", text)
        self.assertNotIn("W_REQUIRES_RESTRICTIVE", text)
        self.assertIn("There is no `writ.lock`", text)

    def test_unparseable_output_falls_back_to_stderr(self):
        text = self.run_summary(2, "not json", stderr="E_RUNTIME: no python\n")
        self.assertIn("failed (exit 2)", text)
        self.assertIn("E_RUNTIME: no python", text)

    def test_notes_become_quotes(self):
        text = self.run_summary(0, {}, notes="allowed_signers comes from the base branch.\nsecond line")
        self.assertIn("> allowed_signers comes from the base branch.", text)
        self.assertIn("> second line", text)

    def test_contract_diff_and_protected_files(self):
        git(self.dir, "init", "-q", "-b", "main")
        git(self.dir, "config", "user.email", "t@example.com")
        git(self.dir, "config", "user.name", "t")
        git(self.dir, "config", "commit.gpgsign", "false")
        self.write("contracts/ledger.writ", "writ ledger\nfn fee(x: int) -> int\n")
        self.write("writ.lock", LOCK)
        self.write("src/ledger.py", "x = 1\n")
        git(self.dir, "add", "-A")
        git(self.dir, "commit", "-q", "-m", "base")
        git(self.dir, "branch", "base")
        self.write("contracts/ledger.writ", "writ ledger\nfn fee(x: int) -> str\n")
        self.write("src/ledger.py", "x = 2\n")
        self.write(".github/workflows/writ.yml", "name: x\n")
        git(self.dir, "add", "-A")
        git(self.dir, "commit", "-q", "-m", "change")
        text = self.run_summary(1, FAILING, diff_range="base...HEAD")
        self.assertIn("### Protected files changed", text)
        self.assertIn("- `contracts/ledger.writ`", text)
        self.assertIn("- `.github/workflows/writ.yml`", text)
        self.assertNotIn("`src/ledger.py`", text)
        self.assertIn("```diff", text)
        self.assertIn("-fn fee(x: int) -> int", text)
        self.assertIn("+fn fee(x: int) -> str", text)
        self.assertNotIn("x = 2", text)

    def test_empty_diff_range_says_so(self):
        git(self.dir, "init", "-q", "-b", "main")
        git(self.dir, "config", "user.email", "t@example.com")
        git(self.dir, "config", "user.name", "t")
        git(self.dir, "config", "commit.gpgsign", "false")
        self.write("README.md", "x\n")
        git(self.dir, "add", "-A")
        git(self.dir, "commit", "-q", "-m", "one")
        git(self.dir, "commit", "-q", "--allow-empty", "-m", "two")
        text = self.run_summary(0, {}, diff_range="HEAD~1..HEAD")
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
