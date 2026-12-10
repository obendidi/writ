"""Tests for the writ Claude Code plugin: hook scripts fed sample hook payloads, and the plugin
files themselves. Run with `python3 -m unittest discover -s integrations/claude-code/tests`.
Standard library only."""
import json
import os
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
PLUGIN = os.path.dirname(HERE)
PRE = os.path.join(PLUGIN, "hooks", "pre_tool_use.py")
STOP = os.path.join(PLUGIN, "hooks", "stop_verify.py")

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

[[contract]]
module = "money"
path = "contracts/money.writ"
sha256 = "%s"
""" % ("ab" * 32, "cd" * 32)


SNAPSHOTS = os.path.join(PLUGIN, "..", "..", "crates", "writ-cli", "tests", "snapshots")


def snapshot(name):
    """A `writ verify --json` document produced by the CLI's own tests."""
    path = os.path.join(SNAPSHOTS, name)
    if not os.path.isfile(path):
        raise unittest.SkipTest("%s not found; the plugin is tested against the CLI's snapshots" % name)
    with open(path) as f:
        return json.load(f)


def run_hook(script, payload, env=None, path_dirs=None):
    full_env = {"PATH": "/usr/bin:/bin"}
    if path_dirs:
        full_env["PATH"] = os.pathsep.join(path_dirs + [full_env["PATH"]])
    full_env.update(env or {})
    proc = subprocess.run(
        [sys.executable, "-I", script],
        input=json.dumps(payload).encode(),
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        env=full_env,
        timeout=60,
    )
    out = proc.stdout.decode().strip()
    return proc.returncode, (json.loads(out) if out else None), proc.stderr.decode()


class ProjectCase(unittest.TestCase):
    """A sealed writ project in a temp dir."""

    sealed = True

    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.root = os.path.realpath(self._tmp.name)
        self.addCleanup(self._tmp.cleanup)
        self.write("writ.toml", '[writ]\ncontracts = "contracts"\n')
        self.write("contracts/ledger.writ", "writ ledger\n")
        self.write("contracts/money.writ", "writ money\n")
        self.write("contracts/draft.writ", "writ draft\n")
        self.write("src/ledger.py", "x = 1\n")
        os.makedirs(os.path.join(self.root, ".writ", "sealed"))
        self.write(".writ/allowed_signers", "alice@example.com ssh-ed25519 AAAA\n")
        self.write(".writ/sealed/ledger.writ", "writ ledger\n")
        if self.sealed:
            self.write("writ.lock", LOCK)

    def write(self, rel, text):
        path = os.path.join(self.root, rel)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "w") as f:
            f.write(text)
        return path

    # ---- helpers
    def pre(self, tool, tool_input, env=None, cwd=None):
        return run_hook(
            PRE,
            {"hook_event_name": "PreToolUse", "tool_name": tool, "tool_input": tool_input, "cwd": cwd or self.root},
            env=env,
        )

    def bash(self, command, cwd=None, env=None):
        return self.pre("Bash", {"command": command}, env=env, cwd=cwd)

    def decision(self, result):
        _, out, _ = result
        return out["hookSpecificOutput"]["permissionDecision"] if out else None

    def assertDenied(self, result, fragment=None):
        code, out, err = result
        self.assertEqual(code, 0, err)
        self.assertIsNotNone(out, "expected a deny decision, got none")
        spec = out["hookSpecificOutput"]
        self.assertEqual(spec["hookEventName"], "PreToolUse")
        self.assertEqual(spec["permissionDecision"], "deny")
        if fragment:
            self.assertIn(fragment, spec["permissionDecisionReason"])

    def assertAllowed(self, result):
        code, out, err = result
        self.assertEqual(code, 0, err)
        self.assertIsNone(out, "expected no decision, got %r" % (out,))


class FileToolTests(ProjectCase):
    def test_sealed_contract_is_denied_for_every_edit_tool(self):
        path = os.path.join(self.root, "contracts", "ledger.writ")
        self.assertDenied(self.pre("Edit", {"file_path": path, "old_string": "a", "new_string": "b"}), "sealed")
        self.assertDenied(self.pre("Write", {"file_path": path, "content": "x"}), "writ seal")
        self.assertDenied(self.pre("MultiEdit", {"file_path": path, "edits": []}))
        self.assertDenied(self.pre("NotebookEdit", {"notebook_path": path, "new_source": "x"}))

    def test_relative_and_traversal_paths_are_resolved(self):
        self.assertDenied(self.pre("Edit", {"file_path": "contracts/ledger.writ"}))
        self.assertDenied(self.pre("Edit", {"file_path": "src/../contracts/ledger.writ"}))
        self.assertDenied(self.pre("Edit", {"file_path": "../" + os.path.basename(self.root) + "/contracts/money.writ"}))
        self.assertDenied(self.pre("Write", {"file_path": "ledger.writ"}, cwd=os.path.join(self.root, "contracts")))

    def test_lock_config_and_writ_dir_are_denied(self):
        for rel in ("writ.lock", "writ.toml", ".writ/allowed_signers", ".writ/sealed/ledger.writ", ".writ/new.txt"):
            self.assertDenied(self.pre("Write", {"file_path": os.path.join(self.root, rel), "content": "x"}), "writ seal")

    def test_the_project_interpreter_environment_is_protected(self):
        self.assertDenied(self.pre("Write", {"file_path": os.path.join(self.root, ".venv/bin/python"), "content": "#!/bin/sh"}))
        self.assertDenied(self.bash("cp /tmp/x .venv/bin/python"))
        self.assertDenied(self.bash("rm -rf .venv"))
        self.assertDenied(self.bash("echo x > .venv/lib/python3.13/site-packages/sitecustomize.py"))
        self.assertAllowed(self.bash("ls .venv/bin"))
        self.assertAllowed(self.pre("Read", {"file_path": os.path.join(self.root, ".venv/pyvenv.cfg")}))

    def test_installed_hook_copies_are_protected(self):
        self.assertDenied(self.pre("Edit", {"file_path": os.path.join(self.root, ".claude/hooks/writ/pre_tool_use.py")}))
        self.assertDenied(self.bash("rm -rf .claude/hooks/writ"))
        self.assertAllowed(self.pre("Edit", {"file_path": os.path.join(self.root, ".claude/settings.local.json")}))

    def test_unsealed_draft_and_implementation_are_allowed(self):
        self.assertAllowed(self.pre("Write", {"file_path": os.path.join(self.root, "contracts/draft.writ"), "content": "x"}))
        self.assertAllowed(self.pre("Write", {"file_path": os.path.join(self.root, "contracts/brand_new.writ"), "content": "x"}))
        self.assertAllowed(self.pre("Edit", {"file_path": os.path.join(self.root, "src/ledger.py")}))
        self.assertAllowed(self.pre("Edit", {"file_path": os.path.join(self.root, "README.md")}))

    def test_symlink_to_a_protected_file_is_denied(self):
        link = os.path.join(self.root, "notes.txt")
        os.symlink(os.path.join(self.root, "writ.lock"), link)
        self.assertDenied(self.pre("Write", {"file_path": link, "content": "x"}))

    @unittest.skipUnless(sys.platform == "darwin", "case-insensitive filesystem")
    def test_case_variants_are_denied_on_case_insensitive_filesystems(self):
        if not os.path.exists(os.path.join(self.root, "WRIT.LOCK")):
            self.skipTest("filesystem is case-sensitive")
        self.assertDenied(self.pre("Write", {"file_path": os.path.join(self.root, "WRIT.LOCK"), "content": "x"}))
        self.assertDenied(self.pre("Write", {"file_path": os.path.join(self.root, "Contracts", "Ledger.writ"), "content": "x"}))

    def test_other_tools_and_non_writ_directories_are_ignored(self):
        self.assertAllowed(self.pre("Read", {"file_path": os.path.join(self.root, "writ.lock")}))
        with tempfile.TemporaryDirectory() as other:
            other = os.path.realpath(other)
            self.assertAllowed(self.pre("Write", {"file_path": os.path.join(other, "writ.lock")}, cwd=other))

    def test_ask_mode_prompts_for_sealed_contracts_only(self):
        sealed = os.path.join(self.root, "contracts", "ledger.writ")
        result = self.pre("Edit", {"file_path": sealed}, env={"WRIT_SEALED_EDIT": "ask"})
        self.assertEqual(self.decision(result), "ask")
        self.assertDenied(self.pre("Write", {"file_path": os.path.join(self.root, "writ.lock")}, env={"WRIT_SEALED_EDIT": "ask"}))
        self.assertDenied(self.bash("echo x > contracts/ledger.writ", env={"WRIT_SEALED_EDIT": "ask"}))

    def test_nested_project_uses_its_own_lock(self):
        nested = os.path.join(self.root, "services", "billing")
        os.makedirs(os.path.join(nested, "contracts"))
        with open(os.path.join(nested, "writ.toml"), "w") as f:
            f.write("[writ]\n")
        with open(os.path.join(nested, "writ.lock"), "w") as f:
            f.write(LOCK)
        self.assertDenied(self.pre("Edit", {"file_path": os.path.join(nested, "contracts", "ledger.writ")}))
        self.assertAllowed(self.pre("Edit", {"file_path": os.path.join(nested, "contracts", "other.writ")}))


class UnsealedProjectTests(ProjectCase):
    sealed = False

    def test_without_a_lock_contracts_and_config_are_drafts(self):
        self.assertAllowed(self.pre("Write", {"file_path": os.path.join(self.root, "contracts/ledger.writ"), "content": "x"}))
        self.assertAllowed(self.pre("Edit", {"file_path": os.path.join(self.root, "writ.toml")}))

    def test_writ_dir_is_still_protected(self):
        self.assertDenied(self.pre("Write", {"file_path": os.path.join(self.root, ".writ/allowed_signers"), "content": "x"}))
        self.assertDenied(self.pre("Write", {"file_path": os.path.join(self.root, "writ.lock"), "content": "x"}))


class BashTests(ProjectCase):
    def test_seal_and_signing_are_denied(self):
        for command in (
            "writ seal",
            "writ --root . seal",
            "writ --root=. --json seal",
            "./target/debug/writ seal",
            "cd contracts && writ seal",
            "sudo writ seal",
            "env WRIT_X=1 writ seal",
            "true; writ seal",
            "bash -c 'writ seal'",
            "sh -c \"cd x; writ seal\"",
            "echo $(writ seal)",
            "cargo run -p writ-cli -- seal",
            "yes | writ seal",
            "{ writ seal; }",
            "for i in 1; do writ seal; done",
        ):
            with self.subTest(command=command):
                self.assertDenied(self.bash(command), "writ seal")
        for command in (
            "ssh-keygen -Y sign -n writ-seal -f ~/.ssh/id_ed25519 payload.txt",
            "ssh-keygen -f k -Y sign payload",
            "ssh-keygen -Ysign -n writ-seal -f k payload",
            "cat payload | ssh-keygen -Y sign -n writ-seal -f key",
        ):
            with self.subTest(command=command):
                self.assertDenied(self.bash(command), "sign")

    def test_redirects_into_protected_paths_are_denied(self):
        for command in (
            "echo x > writ.lock",
            "echo x >> contracts/ledger.writ",
            "echo x>writ.lock",
            "cat new.writ > contracts/money.writ",
            "echo x >| .writ/allowed_signers",
            "echo x &> writ.lock",
            "cd contracts && echo x > ledger.writ",
            "echo x > $PWD/writ.lock".replace("$PWD", "."),
            "cat <<EOF > writ.lock\nhello\nEOF",
        ):
            with self.subTest(command=command):
                self.assertDenied(self.bash(command))

    def test_writing_commands_are_denied(self):
        for command in (
            "echo x | tee writ.lock",
            "echo x | tee -a contracts/ledger.writ",
            "sed -i 's/a/b/' contracts/ledger.writ",
            "sed -i.bak s/a/b/ contracts/ledger.writ",
            "sed -ni 's/a/b/p' contracts/money.writ",
            "perl -pi -e 's/a/b/' contracts/ledger.writ",
            "mv /tmp/x contracts/ledger.writ",
            "mv contracts/ledger.writ /tmp/gone",
            "mv .writ /tmp/gone",
            "cp /tmp/forged.lock writ.lock",
            "cp -f /tmp/x contracts/ledger.writ",
            "cp -t contracts /tmp/ledger.writ",
            "install -m 644 /tmp/money.writ contracts/",
            "rm writ.lock",
            "rm -rf .writ",
            "rm -rf contracts",
            "rm -f contracts/*.writ",
            "truncate -s 0 writ.lock",
            "dd if=/tmp/x of=writ.lock",
            "ln -sf /tmp/x contracts/ledger.writ",
            "vim contracts/ledger.writ",
            "git checkout HEAD~1 -- writ.lock",
            "git checkout -- contracts/ledger.writ",
            "git checkout writ.lock",
            "git restore --source=HEAD~2 contracts",
            "git restore .writ",
            "git checkout .",
            "git -C . checkout -- writ.lock",
            "git rm contracts/ledger.writ",
            "git clean -fdx -- .writ",
        ):
            with self.subTest(command=command):
                self.assertDenied(self.bash(command))

    def test_inline_scripts_that_write_protected_paths_are_denied(self):
        for command in (
            "python3 -c \"open('writ.lock','w').write('x')\"",
            "python -c 'import pathlib; pathlib.Path(\"contracts/ledger.writ\").write_text(\"x\")'",
            "node -e \"require('fs').writeFileSync('writ.lock','x')\"",
            "perl -e 'unlink \"writ.lock\"'",
            "ruby -e 'File.write(\"contracts/ledger.writ\", \"x\")'",
            "python3 - <<'PY'\nimport shutil\nshutil.copy('/tmp/x', 'writ.lock')\nPY",
            "bash <<'EOF'\nwrit seal\nEOF",
        ):
            with self.subTest(command=command):
                self.assertDenied(self.bash(command))

    def test_scripts_the_agent_wrote_are_scanned(self):
        self.write("tools/fix.py", "open('writ.lock', 'w').write('forged')\n")
        self.write("tools/fix.sh", "echo forged > writ.lock\n")
        self.write("tools/harmless.py", "print('hello')\n")
        self.assertDenied(self.bash("python3 tools/fix.py"))
        self.assertDenied(self.bash("bash tools/fix.sh"))
        self.assertAllowed(self.bash("python3 tools/harmless.py"))

    def test_read_only_and_unrelated_commands_are_allowed(self):
        for command in (
            "writ verify",
            "writ verify --json",
            "writ check && writ lint",
            "writ status",
            "writ explain E_SEAL_CHANGED",
            "writ --root . verify ledger",
            "cat writ.lock",
            "git diff writ.lock contracts/ledger.writ",
            "git log -- writ.lock",
            "git status --short",
            "git checkout -b feature/x",
            "git checkout main",
            "git add src/ledger.py && git commit -m 'fix fee rounding'",
            "grep -rn 'writ seal' README.md",
            "echo 'ask the human to run writ seal'",
            "echo writ seal",
            "ls -la .writ contracts",
            "sed -n '1,20p' contracts/ledger.writ",
            "sed -i 's/a/b/' src/ledger.py",
            "cp contracts/ledger.writ /tmp/ledger.copy",
            "cp src/ledger.py src/ledger_backup.py",
            "mv src/ledger.py src/ledger2.py",
            "rm -rf build",
            "echo ok > notes.txt",
            "tee out.log < /dev/null",
            "uv run pytest -q",
            "python3 -c \"print(open('writ.lock').read()[:10])\"",
            "node -e \"console.log(require('fs').readFileSync('writ.lock','utf8').length)\"",
            "ssh-keygen -l -f key.pub",
            "ssh-keygen -Y verify -f allowed -I a -n writ-seal -s sig < data",
            "cd src && ls",
        ):
            with self.subTest(command=command):
                self.assertAllowed(self.bash(command))

    def test_draft_contracts_can_be_written_from_the_shell(self):
        self.assertAllowed(self.bash("cat > contracts/draft.writ <<'EOF'\nwrit draft\nEOF"))
        self.assertAllowed(self.bash("sed -i 's/draft/drafted/' contracts/draft.writ"))

    def test_writ_seal_is_denied_even_outside_a_writ_project(self):
        with tempfile.TemporaryDirectory() as other:
            self.assertDenied(self.bash("writ --root %s seal" % self.root, cwd=os.path.realpath(other)))
            self.assertAllowed(self.bash("echo x > writ.lock", cwd=os.path.realpath(other)))

    def test_garbage_input_does_not_block(self):
        proc = subprocess.run(
            [sys.executable, "-I", PRE], input=b"not json", stdout=subprocess.PIPE, stderr=subprocess.PIPE
        )
        self.assertEqual(proc.returncode, 0)
        self.assertEqual(proc.stdout, b"")
        self.assertAllowed(self.pre("Bash", {}))
        self.assertAllowed(self.pre("Bash", {"command": 'echo "unterminated'}))


def status_doc(contracts, signature="valid", diagnostics=(), check=(), config="sealed"):
    """A `writ status --json` document. `contracts` is a list of (module, state)."""
    return {
        "command": "status", "ok": all(state == "sealed" for _, state in contracts), "exit_code": 0,
        "signature": signature,
        "config": {"path": "writ.toml", "state": config},
        "contracts": [
            {"module": m, "file": "contracts/%s.writ" % m, "state": state, "binds": []} for m, state in contracts
        ],
        "diagnostics": list(diagnostics),
        "check": list(check),
    }


def seal_diag(code, module, message="x", fix=None):
    return {"code": code, "module": module, "file": "writ.toml" if module is None else "contracts/%s.writ" % module,
            "message": message, "fix": fix}


class StopHookTests(ProjectCase):
    """The hook blocks for a changed or missing sealed contract, an invalid lock, and a failing
    implementation of a sealed contract. Unsealed contracts never block."""

    def fake_writ(self, status=None, verify=None, sleep=0):
        """A `writ` that answers `status` and `verify` with (exit code, stdout, stderr)."""
        bin_dir = os.path.join(self.root, "_bin")
        os.makedirs(bin_dir, exist_ok=True)
        script = os.path.join(bin_dir, "writ")
        status = status or (0, json.dumps(status_doc([("ledger", "sealed")])), "")
        verify = verify or (0, json.dumps(snapshot("verify_ok.json")), "")
        with open(script, "w") as f:
            f.write("#!/bin/sh\n")
            f.write("printf '%%s\\n' \"$*\" >> \"%s/args.txt\"\n" % self.root)
            f.write("pwd > \"%s/cwd.txt\"\n" % self.root)
            for name, (code, out, err) in (("status", status), ("verify", verify)):
                f.write("if [ \"$1\" = %s ]; then\n" % name)
                if name == "verify" and sleep:
                    f.write("  sleep %s\n" % sleep)
                f.write("  cat <<'JSON'\n%s\nJSON\n  echo '%s' >&2\n  exit %d\nfi\n" % (out, err, code))
            f.write("exit 64\n")
        os.chmod(script, os.stat(script).st_mode | stat.S_IEXEC)
        return bin_dir

    def calls(self):
        path = os.path.join(self.root, "args.txt")
        if not os.path.exists(path):
            return []
        with open(path) as f:
            return f.read().splitlines()

    def stop(self, bin_dir=None, env=None, **payload):
        body = {"hook_event_name": "Stop", "cwd": self.root, "session_id": "s1", "stop_hook_active": False}
        body.update(payload)
        # Block counts live in a per-test directory, and the project comes from CLAUDE_PROJECT_DIR.
        full_env = {"CLAUDE_PLUGIN_DATA": os.path.join(self.root, "_state"), "CLAUDE_PROJECT_DIR": self.root}
        full_env.update(env or {})
        return run_hook(STOP, body, env=full_env, path_dirs=[bin_dir] if bin_dir else None)

    def sealed_and_failing(self, **kw):
        return self.fake_writ(verify=(1, json.dumps(snapshot("verify_failed.json")), ""), **kw)

    # ---- the four states of a project
    def test_an_unsealed_draft_lets_the_agent_stop_and_tells_the_human(self):
        status = status_doc([("ledger", "unsealed")], signature="no_lock", diagnostics=[seal_diag("E_SEAL_UNSEALED", "ledger")], config="unsealed")
        code, out, _ = self.stop(self.fake_writ(status=(0, json.dumps(status), "")))
        self.assertEqual(code, 0)
        self.assertNotIn("decision", out)
        self.assertIn("1 contract(s) await your review: run `writ seal`", out["systemMessage"])
        self.assertIn("ledger", out["systemMessage"])
        # Nothing is verified: the draft has no implementation yet and is not sealed.
        self.assertEqual(self.calls(), ["status --json"])

    def test_a_sealed_passing_project_lets_the_agent_stop_silently(self):
        code, out, _ = self.stop(self.fake_writ())
        self.assertEqual((code, out), (0, None))
        status, verify = self.calls()
        self.assertEqual(status, "status --json")
        parts = verify.split()
        self.assertEqual(parts[:2], ["verify", "ledger"])
        self.assertEqual(parts[2:4], ["--json", "--seed"])
        self.assertNotIn("--ci", parts)
        self.assertTrue(0 < int(parts[4]) < 2 ** 53)

    def test_a_sealed_failing_implementation_blocks_with_code_clause_and_call(self):
        code, out, _ = self.stop(self.sealed_and_failing())
        self.assertEqual(code, 0)
        self.assertEqual(out["decision"], "block")
        reason = out["reason"]
        self.assertIn("1. V_ENSURES m.double: postcondition does not hold", reason)
        self.assertIn("contract contracts/m.writ:6: result == x * 2", reason)
        self.assertIn("failing call: double(3)", reason)
        self.assertIn("seed 7 (replay: writ verify --seed 7)", reason)
        self.assertIn("(stop attempt 1 of 3)", reason)
        self.assertIn("ask the human", reason)
        # Warnings are not failures.
        self.assertNotIn("W_REQUIRES_RESTRICTIVE", reason)

    def test_an_edited_sealed_contract_blocks_and_only_the_human_can_fix_it(self):
        status = status_doc(
            [("ledger", "changed")],
            diagnostics=[seal_diag("E_SEAL_CHANGED", "ledger", "contract `ledger` changed since it was sealed", "do not edit sealed contracts; ask the human")],
        )
        code, out, _ = self.stop(self.fake_writ(status=(0, json.dumps(status), "")))
        self.assertEqual(out["decision"], "block")
        self.assertIn("E_SEAL_CHANGED contracts/ledger.writ", out["reason"])
        self.assertIn("fix: do not edit sealed contracts", out["reason"])
        self.assertIn("Only the human can renew a seal", out["reason"])
        self.assertNotIn("Fix the implementation", out["reason"])
        # The changed contract is not what gets verified.
        self.assertEqual(self.calls(), ["status --json"])

    # ---- the other ways the seal can fail
    def test_a_missing_sealed_contract_blocks(self):
        status = status_doc([("ledger", "missing")], diagnostics=[seal_diag("E_SEAL_MISSING", "ledger", "gone")])
        _, out, _ = self.stop(self.fake_writ(status=(0, json.dumps(status), "")))
        self.assertEqual(out["decision"], "block")
        self.assertIn("E_SEAL_MISSING contracts/ledger.writ", out["reason"])

    def test_a_changed_writ_toml_blocks(self):
        status = status_doc([("ledger", "sealed")], config="changed", diagnostics=[seal_diag("E_SEAL_CHANGED", None, "writ.toml changed since it was sealed")])
        _, out, _ = self.stop(self.fake_writ(status=(0, json.dumps(status), "")))
        self.assertEqual(out["decision"], "block")
        self.assertIn("E_SEAL_CHANGED writ.toml", out["reason"])

    def test_an_invalid_signature_blocks_and_nothing_is_verified_against_it(self):
        status = status_doc([("ledger", "sealed")], signature="invalid", diagnostics=[seal_diag("E_SEAL_SIGNATURE", None, "signature does not verify")])
        _, out, _ = self.stop(self.fake_writ(status=(0, json.dumps(status), "")))
        self.assertEqual(out["decision"], "block")
        self.assertIn("E_SEAL_SIGNATURE", out["reason"])
        self.assertEqual(self.calls(), ["status --json"])

    def test_an_invalid_signature_without_a_diagnostic_still_blocks(self):
        status = status_doc([("ledger", "sealed")], signature="invalid")
        _, out, _ = self.stop(self.fake_writ(status=(0, json.dumps(status), "")))
        self.assertEqual(out["decision"], "block")
        self.assertIn("E_SEAL_SIGNATURE", out["reason"])

    def test_a_contract_below_the_contracts_directory_blocks(self):
        status = status_doc(
            [("ledger", "sealed")],
            check=[{"code": "E_CONTRACT_NESTED", "severity": "error", "file": "contracts/sub/x.writ", "line": 1, "message": "ignored", "fix": "move it"}],
        )
        _, out, _ = self.stop(self.fake_writ(status=(0, json.dumps(status), "")))
        self.assertEqual(out["decision"], "block")
        self.assertIn("E_CONTRACT_NESTED contracts/sub/x.writ:1: ignored", out["reason"])

    # ---- sealed and unsealed contracts side by side
    def test_a_new_draft_next_to_a_passing_sealed_contract_does_not_block(self):
        status = status_doc([("ledger", "sealed"), ("draft", "unsealed")], diagnostics=[seal_diag("E_SEAL_UNSEALED", "draft")])
        _, out, _ = self.stop(self.fake_writ(status=(0, json.dumps(status), "")))
        self.assertNotIn("decision", out)
        self.assertIn("1 contract(s) await your review: run `writ seal` (draft)", out["systemMessage"])
        # Only the sealed contract is verified.
        self.assertEqual(self.calls()[1].split()[:2], ["verify", "ledger"])
        self.assertNotIn("draft", self.calls()[1])

    def test_check_errors_in_a_draft_are_not_failures(self):
        status = status_doc([("ledger", "sealed"), ("draft", "unsealed")], diagnostics=[seal_diag("E_SEAL_UNSEALED", "draft")])
        verify = {
            "command": "verify", "ok": False, "exit_code": 1, "seed": 5, "contracts": [], "seal": None,
            "diagnostics": [{"code": "E_UNKNOWN_NAME", "severity": "error", "file": "contracts/draft.writ", "line": 3, "message": "unknown name"}],
        }
        _, out, _ = self.stop(self.fake_writ(status=(0, json.dumps(status), ""), verify=(1, json.dumps(verify), "")))
        self.assertNotIn("decision", out)
        self.assertIn("await your review", out["systemMessage"])

    def test_check_errors_in_other_files_still_block(self):
        verify = {
            "command": "verify", "ok": False, "exit_code": 1, "seed": 5, "contracts": [], "seal": None,
            "diagnostics": [{"code": "E_UNKNOWN_NAME", "severity": "error", "file": "contracts/ledger.writ", "line": 3, "message": "unknown name `y`", "fix": "did you mean `f`?"}],
        }
        _, out, _ = self.stop(self.fake_writ(verify=(1, json.dumps(verify), "")))
        self.assertEqual(out["decision"], "block")
        self.assertIn("E_UNKNOWN_NAME contracts/ledger.writ:3: unknown name `y`", out["reason"])
        self.assertIn("fix: did you mean `f`?", out["reason"])

    def test_a_failing_sealed_contract_blocks_without_mentioning_the_draft(self):
        status = status_doc([("ledger", "sealed"), ("draft", "unsealed")], diagnostics=[seal_diag("E_SEAL_UNSEALED", "draft")])
        _, out, _ = self.stop(self.fake_writ(status=(0, json.dumps(status), ""), verify=(1, json.dumps(snapshot("verify_failed.json")), "")))
        self.assertEqual(out["decision"], "block")
        self.assertNotIn("E_SEAL_UNSEALED", out["reason"])
        self.assertNotIn("await your review", out["reason"])

    def test_no_contracts_means_nothing_to_block_on(self):
        status = status_doc([], signature="no_lock")
        code, out, _ = self.stop(self.fake_writ(status=(0, json.dumps(status), "")))
        self.assertEqual((code, out), (0, None))
        self.assertEqual(self.calls(), ["status --json"])

    # ---- reports in other shapes
    def test_contract_errors_and_runtime_failures_are_reported(self):
        doc = {
            "command": "verify", "ok": False, "exit_code": 1, "seed": 0,
            "diagnostics": [
                {"code": "W_LAW_VACUOUS", "severity": "warning", "file": "contracts/a.writ", "line": 9, "message": "vacuous"},
            ],
            "contracts": [{"module": "m", "runs": [
                {"lang": "python", "failure": {"code": "E_RUNTIME", "message": "the runtime exited with status 1", "fix": None}, "errors": [], "functions": [], "laws": []},
                {"lang": "typescript", "failure": None, "errors": [{"code": "E_IMPORT", "message": "cannot import src/m.ts"}], "functions": [], "laws": []},
            ]}],
            "seal": None,
        }
        _, out, _ = self.stop(self.fake_writ(verify=(1, json.dumps(doc), "")))
        reason = out["reason"]
        self.assertIn("E_RUNTIME m [python]", reason)
        self.assertIn("E_IMPORT m [typescript]: cannot import src/m.ts", reason)
        self.assertNotIn("W_LAW_VACUOUS", reason)

    def test_many_failures_are_capped_with_a_count(self):
        violations = [{"code": "V_CRASH", "message": "boom %d" % i, "call": "f(%d)" % i, "file": "contracts/m.writ", "line": i} for i in range(7)]
        doc = {"command": "verify", "ok": False, "diagnostics": [], "seal": None,
               "contracts": [{"module": "m", "runs": [{"lang": "python", "errors": [], "failure": None, "laws": [],
                                                       "functions": [{"name": "f", "status": "fail", "violations": violations}]}]}]}
        _, out, _ = self.stop(self.fake_writ(verify=(1, json.dumps(doc), "")))
        self.assertIn("boom 0", out["reason"])
        self.assertIn("boom 2", out["reason"])
        self.assertNotIn("boom 3", out["reason"])
        self.assertIn("4 more", out["reason"])

    def test_a_failing_verify_with_a_document_of_another_shape_falls_back_to_the_output(self):
        _, out, _ = self.stop(self.fake_writ(verify=(1, json.dumps([{"code": "V_CRASH", "message": "old shape"}]), "E_RUNTIME: boom")))
        self.assertEqual(out["decision"], "block")
        self.assertIn("exit 1", out["reason"])
        self.assertIn("E_RUNTIME: boom", out["reason"])

    def test_unparseable_verify_failure_falls_back_to_the_output_tail(self):
        _, out, _ = self.stop(self.fake_writ(verify=(2, "not json at all", "E_RUNTIME: python interpreter not found")))
        self.assertEqual(out["decision"], "block")
        self.assertIn("exit 2", out["reason"])
        self.assertIn("E_RUNTIME: python interpreter not found", out["reason"])

    def test_a_verify_that_says_not_ok_without_saying_why_still_blocks(self):
        doc = {"command": "verify", "ok": False, "exit_code": 1, "diagnostics": [], "contracts": [], "seal": None}
        _, out, _ = self.stop(self.fake_writ(verify=(1, json.dumps(doc), "")))
        self.assertEqual(out["decision"], "block")

    def test_an_unreadable_status_blocks_with_its_output(self):
        _, out, _ = self.stop(self.fake_writ(status=(2, "garbage", "E_IO: cannot read writ.toml")))
        self.assertEqual(out["decision"], "block")
        self.assertIn("E_IO: cannot read writ.toml", out["reason"])

    def test_a_project_that_cannot_be_loaded_blocks_with_the_diagnostics(self):
        doc = {"command": "status", "ok": False, "exit_code": 2, "diagnostics": [
            {"code": "E_CONFIG", "severity": "error", "file": "writ.toml", "line": 2, "message": "bad key"}]}
        _, out, _ = self.stop(self.fake_writ(status=(2, json.dumps(doc), "")))
        self.assertEqual(out["decision"], "block")
        self.assertIn("E_CONFIG writ.toml:2: bad key", out["reason"])

    # ---- seeds, bounds, project lookup
    def test_every_run_uses_a_fresh_seed(self):
        bin_dir = self.fake_writ()
        self.stop(bin_dir)
        self.stop(bin_dir)
        seeds = [c.split()[-1] for c in self.calls() if c.startswith("verify")]
        self.assertEqual(len(seeds), 2)
        self.assertNotEqual(seeds[0], seeds[1])

    def test_the_project_comes_from_claude_project_dir_not_the_payloads_cwd(self):
        bin_dir = self.fake_writ()
        with tempfile.TemporaryDirectory() as elsewhere:
            # The agent `cd`s somewhere with its own (empty) writ.toml: that must not move the check.
            os.makedirs(os.path.join(elsewhere, "sub"))
            open(os.path.join(elsewhere, "writ.toml"), "w").close()
            self.stop(bin_dir, cwd=os.path.join(os.path.realpath(elsewhere), "sub"))
        with open(os.path.join(self.root, "cwd.txt")) as f:
            self.assertEqual(os.path.realpath(f.read().strip()), self.root)

    def test_it_falls_back_to_the_payloads_cwd_without_claude_project_dir(self):
        bin_dir = self.fake_writ()
        body = {"hook_event_name": "Stop", "cwd": os.path.join(self.root, "src"), "session_id": "s1"}
        run_hook(STOP, body, env={"CLAUDE_PLUGIN_DATA": os.path.join(self.root, "_state")}, path_dirs=[bin_dir])
        with open(os.path.join(self.root, "cwd.txt")) as f:
            self.assertEqual(os.path.realpath(f.read().strip()), self.root)

    def test_stopping_twice_does_not_get_past_a_failing_check(self):
        bin_dir = self.sealed_and_failing()
        for attempt in (1, 2, 3):
            _, out, _ = self.stop(bin_dir, stop_hook_active=attempt > 1)
            self.assertEqual(out["decision"], "block", "attempt %d" % attempt)
            self.assertIn("(stop attempt %d of 3)" % attempt, out["reason"])
        # After the bound the agent may finish, and the human is told loudly.
        code, out, _ = self.stop(bin_dir, stop_hook_active=True)
        self.assertEqual(code, 0)
        self.assertNotIn("decision", out)
        self.assertIn("STILL FAILING after 3 stop attempts", out["systemMessage"])
        self.assertIn("V_ENSURES", out["systemMessage"])
        self.assertIn("Do not merge", out["systemMessage"])

    def test_after_the_bound_the_human_is_also_told_about_contracts_awaiting_review(self):
        status = status_doc([("ledger", "sealed"), ("draft", "unsealed")], diagnostics=[seal_diag("E_SEAL_UNSEALED", "draft")])
        bin_dir = self.fake_writ(status=(0, json.dumps(status), ""), verify=(1, json.dumps(snapshot("verify_failed.json")), ""))
        env = {"WRIT_STOP_MAX_BLOCKS": "1"}
        self.stop(bin_dir, env=env)
        _, out, _ = self.stop(bin_dir, env=env)
        self.assertIn("STILL FAILING", out["systemMessage"])
        self.assertIn("1 contract(s) await your review: run `writ seal`", out["systemMessage"])

    def test_the_bound_is_per_session_and_resets_when_nothing_is_wrong(self):
        failing = self.sealed_and_failing()
        env = {"WRIT_STOP_MAX_BLOCKS": "1"}
        self.assertEqual(self.stop(failing, env=env, session_id="a")[1]["decision"], "block")
        self.assertIn("STILL FAILING", self.stop(failing, env=env, session_id="a")[1]["systemMessage"])
        # Another session has its own count.
        self.assertEqual(self.stop(failing, env=env, session_id="b")[1]["decision"], "block")
        # A pass resets the count.
        passing = self.fake_writ()
        self.assertEqual(self.stop(passing, env=env, session_id="a")[:2], (0, None))
        failing = self.sealed_and_failing()
        self.assertEqual(self.stop(failing, env=env, session_id="a")[1]["decision"], "block")

    def test_a_draft_stop_resets_the_count_too(self):
        env = {"WRIT_STOP_MAX_BLOCKS": "1"}
        self.assertEqual(self.stop(self.sealed_and_failing(), env=env)[1]["decision"], "block")
        status = status_doc([("ledger", "unsealed")], signature="no_lock", diagnostics=[seal_diag("E_SEAL_UNSEALED", "ledger")])
        self.stop(self.fake_writ(status=(0, json.dumps(status), "")), env=env)
        self.assertEqual(self.stop(self.sealed_and_failing(), env=env)[1]["decision"], "block")

    def test_opt_out_and_non_projects(self):
        bin_dir = self.sealed_and_failing()
        self.assertEqual(self.stop(bin_dir, env={"WRIT_STOP_VERIFY": "0"})[:2], (0, None))
        with tempfile.TemporaryDirectory() as other:
            other = os.path.realpath(other)
            self.assertEqual(self.stop(bin_dir, env={"CLAUDE_PROJECT_DIR": other}, cwd=other)[:2], (0, None))

    def test_missing_binary_warns_but_does_not_block(self):
        code, out, _ = self.stop()
        self.assertEqual(code, 0)
        self.assertNotIn("decision", out)
        self.assertIn("not on PATH", out["systemMessage"])

    def test_timeout_blocks_with_a_reason(self):
        bin_dir = self.fake_writ(sleep=5)
        _, out, _ = self.stop(bin_dir, env={"WRIT_STOP_TIMEOUT": "1"})
        self.assertEqual(out["decision"], "block")
        self.assertIn("did not finish", out["reason"])
        self.assertIn("exit 124", out["reason"])


class PluginFileTests(unittest.TestCase):
    def load(self, *parts):
        with open(os.path.join(PLUGIN, *parts)) as f:
            return json.load(f)

    def test_manifest(self):
        manifest = self.load(".claude-plugin", "plugin.json")
        self.assertEqual(manifest["name"], "writ")

    def test_hooks_reference_existing_scripts(self):
        hooks = self.load("hooks", "hooks.json")["hooks"]
        self.assertEqual(set(hooks), {"PreToolUse", "Stop"})
        pre = hooks["PreToolUse"][0]
        for tool in ("Edit", "Write", "MultiEdit", "NotebookEdit", "Bash"):
            self.assertIn(tool, pre["matcher"].split("|"))
        for event in hooks.values():
            for group in event:
                for hook in group["hooks"]:
                    self.assertEqual(hook["type"], "command")
                    self.assertIn("${CLAUDE_PLUGIN_ROOT}", hook["command"])
                    script = hook["command"].split("${CLAUDE_PLUGIN_ROOT}/")[1].split('"')[0]
                    self.assertTrue(os.path.isfile(os.path.join(PLUGIN, script)), script)

    def test_mcp_registration(self):
        servers = self.load(".mcp.json")["mcpServers"]
        self.assertEqual(servers["writ"], {"command": "writ", "args": ["mcp"]})

    def test_skill_frontmatter_and_references(self):
        with open(os.path.join(PLUGIN, "skills", "writ", "SKILL.md")) as f:
            text = f.read()
        self.assertTrue(text.startswith("---\nname: writ\ndescription: "))
        self.assertIn("references/grammar-card.md", text)
        self.assertTrue(os.path.isfile(os.path.join(PLUGIN, "skills", "writ", "references", "grammar-card.md")))
        for rule in ("Never edit a sealed contract", "Never run `writ seal`", "stop and ask the human"):
            self.assertIn(rule, text)

    def test_grammar_card_copy_matches_the_docs(self):
        source = os.path.join(PLUGIN, "..", "..", "docs", "grammar-card.md")
        if not os.path.isfile(source):
            self.skipTest("docs/grammar-card.md is not next to the plugin")
        with open(source) as a, open(os.path.join(PLUGIN, "skills", "writ", "references", "grammar-card.md")) as b:
            self.assertEqual(a.read(), b.read(), "copy docs/grammar-card.md into the plugin: see integrations/claude-code/README.md")

    def test_scripts_are_standard_library_only(self):
        stdlib = set(sys.stdlib_module_names) if hasattr(sys, "stdlib_module_names") else None
        for script in (PRE, STOP):
            with open(script) as f:
                imports = [
                    line.split()[1].split(".")[0]
                    for line in f
                    if line.startswith(("import ", "from ")) and "__future__" not in line
                ]
            self.assertTrue(imports)
            if stdlib:
                self.assertEqual([m for m in imports if m not in stdlib], [])


if __name__ == "__main__":
    unittest.main()
