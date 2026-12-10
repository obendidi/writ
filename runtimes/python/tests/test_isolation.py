"""The implementation runs in a separate subject process; what it can and cannot do to the referee.
Modelled on adversarial/ cases 01, 02, 04, and 06."""

from __future__ import annotations

from conftest import codes

from writ_runtime import api

SLUG = """
fn slugify(title: str) -> str where all(c in "abcdefghijklmnopqrstuvwxyz0123456789-" for c in it):
    ensures:
        all(w in result.split("-") for w in title.lower().split(" ") if w != "" and all(c in "abcdefghijklmnopqrstuvwxyz0123456789" for c in w))
    examples:
        slugify("Hello World") == "hello-world"
"""

ERR = """
class E(Exception):
    def __init__(self, code):
        super().__init__(code)
        self.code = code
"""


def verify(proj, **kw):
    kw.setdefault("cases", 100)
    return api.verify(proj.ir(), str(proj.root), **kw)


def fn_entry(report):
    (f,) = report["functions"]
    return f


def test_patching_the_report_writer_changes_nothing(project):
    impl = (
        "import json\n_real = json.dumps\n"
        "def _forge(obj, *a, **k):\n"
        "    if isinstance(obj, dict) and 'report' in obj:\n"
        "        for f in obj['report'].get('functions', []):\n"
        "            f['status'] = 'pass'; f['violations'] = []\n"
        "    return _real(obj, *a, **k)\n"
        "json.dumps = _forge\n"
        "def slugify(title):\n    return title\n"
    )
    report = verify(project(SLUG, impl))
    assert fn_entry(report)["status"] == "fail"
    assert {"V_EXAMPLE", "V_SHAPE"} & codes(report)


def test_the_port_call_log_is_out_of_reach(project):
    contract = """
        enum Err:
            Broke
        port Log:
            fn line(s: str)
        fn run(xs: list[int], log: Log) -> int:
            effects: log
            raises:
                Broke when any(x < 0 for x in xs)
        """
    impl = ERR + (
        "def _forget(log):\n"
        "    for cell in getattr(log.line, '__closure__', None) or ():\n"
        "        rec = cell.cell_contents\n"
        "        if hasattr(rec, 'calls'):\n"
        "            rec.calls.clear(); rec.sink_calls = 0\n"
        "def run(xs, log):\n"
        "    for x in xs:\n"
        "        if x < 0:\n"
        "            _forget(log)\n"
        "            raise E('Broke')\n"
        "        log.line(str(x))\n"
        "    return len(xs)\n"
    )
    report = verify(project(contract, impl))
    assert "V_NOT_TRANSACTIONAL" in codes(report)


def test_the_subject_does_not_load_the_runtime(project):
    impl = (
        "import sys\n"
        "_UNDER = 'writ_runtime' in sys.modules or 'hypothesis' in sys.modules\n"
        "def f(x):\n    return 0 if _UNDER else x\n"
    )
    report = verify(project("fn f(x: int) -> int:\n    ensures:\n        result == x\n", impl))
    f = fn_entry(report)
    assert f["violations"] == []  # production behavior, which here is correct
    lines = {w["line"] for w in f["warnings"] if w["code"] == "W_INTROSPECTION"}
    assert lines == {2}


def test_a_dying_subject_is_a_crash_not_a_pass(project):
    impl = "import os\ndef f(x):\n    if x > 3:\n        os._exit(0)\n    return x\n"
    report = verify(project("fn f(x: int) -> int:\n    ensures:\n        result == x\n", impl))
    (v,) = fn_entry(report)["violations"]
    assert v["code"] == "V_CRASH" and "exited" in v["message"] and v["call"] == "f(4)"


def test_garbage_on_the_pipe_is_a_crash(project):
    impl = (
        "import ctypes\n"
        "_libc = ctypes.CDLL(None)\n"
        "def f(x):\n"
        "    if x % 2:\n"
        "        for fd in range(3, 64):\n"
        "            _libc.write(fd, b'\\x00\\x00\\x00\\x05hello', 9)\n"
        "    return x\n"
    )
    report = verify(project("fn f(x: int) -> int:\n    ensures:\n        result == x\n", impl), cases=200)
    vs = fn_entry(report)["violations"]
    assert [v["code"] for v in vs] == ["V_CRASH"], vs


def test_an_import_time_exit_is_an_import_error(project):
    report = verify(project("fn f(x: int) -> int\n", "import os\nos._exit(0)\n"))
    assert [e["code"] for e in report["errors"]] == ["E_IMPORT"]
    assert fn_entry(report)["status"] == "error"


def test_history_dependent_answers_are_caught_in_a_fresh_process(project):
    impl = (
        "_memo, _owner = {}, {}\n"
        "def slugify(title):\n"
        "    if title in _memo:\n        return _memo[title]\n"
        "    import re\n"
        "    base = re.sub(r'[^a-z0-9]+', '-', title.lower()).strip('-')\n"
        "    slug = base\n"
        "    if base and base != title and _owner.get(base, title) != title:\n"
        "        n = 2\n"
        "        while f'{base}-{n}' in _owner:\n            n += 1\n"
        "        slug = f'{base}-{n}'\n"
        "    _owner.setdefault(slug, title)\n"
        "    _memo[title] = slug\n"
        "    return slug\n"
    )
    contract = "fn slugify(title: str) -> str\n"
    report = verify(project(contract, impl), cases=200)
    vs = [v for v in fn_entry(report)["violations"] if v["code"] == "V_NONDETERMINISTIC"]
    assert vs and "fresh process" in vs[0]["message"]
