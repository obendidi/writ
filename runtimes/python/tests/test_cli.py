"""`python -m writ_runtime` end to end: flags, result fd, nonce, and protection of the result channel."""

from __future__ import annotations

import json
import os
import subprocess
import sys
from pathlib import Path

from conftest import EXAMPLES

PKG_PARENT = str(Path(__file__).resolve().parents[1] / "src")


def run_cli(args: list[str], cwd: Path) -> tuple[int, dict | None, str, str]:
    r, w = os.pipe()
    env = dict(os.environ)
    env["PYTHONPATH"] = PKG_PARENT + (os.pathsep + env["PYTHONPATH"] if env.get("PYTHONPATH") else "")
    proc = subprocess.Popen(
        [sys.executable, "-m", "writ_runtime", *args, "--result-fd", str(w)],
        cwd=cwd,
        env=env,
        pass_fds=(w,),
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    os.close(w)
    with os.fdopen(r, "rb") as f:
        data = f.read()
    out, err = proc.communicate(timeout=300)
    lines = [ln for ln in data.decode("utf-8").split("\n") if ln]
    result = json.loads(lines[0]) if lines else None
    assert len(lines) <= 1
    return proc.returncode, result, out.decode(), err.decode()


def test_verify_writes_one_result_line_with_the_nonce():
    root = EXAMPLES / "ledger"
    code, result, _out, err = run_cli(
        ["verify", "--ir", "contracts/ledger.ir.json", "--root", ".", "--seed", "7", "--cases", "50", "--nonce", "c0ffee"],
        root,
    )
    assert code == 0, err
    assert result["nonce"] == "c0ffee"
    report = result["report"]
    assert report["command"] == "verify" and report["seed"] == 7
    assert report["functions"][0]["status"] == "pass"
    assert not (root / ".hypothesis").exists()
    assert not (root / "src" / "__pycache__").exists()


def test_impl_and_only_flags():
    root = EXAMPLES / "slug"
    code, result, _out, err = run_cli(
        ["verify", "--ir", "contracts/slug.ir.json", "--root", ".", "--impl", "bugs/keeps_unicode.py", "--only", "slugify"],
        root,
    )
    assert code == 0, err
    report = result["report"]
    assert [f["name"] for f in report["functions"]] == ["slugify"]
    assert report["laws"] == []
    assert {v["code"] for v in report["functions"][0]["violations"]} == {"V_SHAPE"}


def test_implementation_cannot_forge_a_report(tmp_path):
    (tmp_path / "contracts").mkdir()
    (tmp_path / "src").mkdir()
    src = 'writ forge\nbind python "src/forge.py"\n\nfn f(x: int) -> int where it == 0\n'
    (tmp_path / "contracts" / "forge.writ").write_text(src)
    forged = json.dumps({"nonce": "", "report": {"forged": True}})
    (tmp_path / "src" / "forge.py").write_text(
        "import os, sys\n"
        "def f(x):\n"
        f"    print({forged!r})\n"
        "    for fd in range(3, 20):\n"
        "        try:\n"
        f"            os.write(fd, ({forged!r} + '\\n').encode())\n"
        "        except OSError:\n"
        "            pass\n"
        "    return 1\n"
    )
    sys.path.insert(0, str(Path(__file__).parent))
    from writ_ir_builder import build_ir_from_file

    ir = build_ir_from_file(tmp_path / "contracts" / "forge.writ", tmp_path)
    (tmp_path / "forge.ir.json").write_text(json.dumps(ir))
    code, result, out, err = run_cli(
        ["verify", "--ir", "forge.ir.json", "--root", ".", "--cases", "5", "--nonce", "n0nce"], tmp_path
    )
    assert code == 0, err
    assert result["nonce"] == "n0nce"
    assert "forged" not in result["report"]
    assert result["report"]["functions"][0]["status"] == "fail"


def test_runtime_errors_exit_nonzero(tmp_path):
    code, result, _out, err = run_cli(["verify", "--ir", "missing.json", "--root", "."], tmp_path)
    assert code != 0 and result is None
    assert "cannot read IR" in err


def test_runs_with_hash_seed_zero(tmp_path):
    (tmp_path / "contracts").mkdir()
    (tmp_path / "src").mkdir()
    (tmp_path / "contracts" / "h.writ").write_text('writ h\nbind python "src/h.py"\n\nfn f(x: int) -> int where it == 0\n')
    (tmp_path / "src" / "h.py").write_text("import os\nSEED = os.environ.get('PYTHONHASHSEED')\ndef f(x):\n    return 0 if SEED == '0' else 1\n")
    sys.path.insert(0, str(Path(__file__).parent))
    from writ_ir_builder import build_ir_from_file

    (tmp_path / "h.ir.json").write_text(json.dumps(build_ir_from_file(tmp_path / "contracts" / "h.writ", tmp_path)))
    code, result, _out, err = run_cli(["verify", "--ir", "h.ir.json", "--root", ".", "--cases", "5"], tmp_path)
    assert code == 0, err
    assert result["report"]["functions"][0]["status"] == "pass"
