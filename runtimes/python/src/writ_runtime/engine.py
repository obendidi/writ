"""Driving Hypothesis: derandomized from the seed, database off, health checks off."""

from __future__ import annotations

import io
from contextlib import redirect_stderr, redirect_stdout

from hypothesis import HealthCheck, Phase, Verbosity, given, settings
from hypothesis import seed as hyp_seed
from hypothesis import strategies as st
from hypothesis.errors import Flaky, Unsatisfiable


def _disable_local_constants():
    """Hypothesis mixes in literals scanned from every non-library module in `sys.modules`. That makes
    generation depend on what the process happened to import (test files, other implementations), so
    the same seed could give different reports in-process and from the CLI. Generation here depends
    only on the contract, the seed, and the implementation's behavior."""
    try:
        from hypothesis.internal.conjecture import providers
    except ImportError:  # pragma: no cover - layout differs in other Hypothesis versions
        return
    if not hasattr(providers, "_get_local_constants") or not hasattr(providers, "Constants"):
        return
    empty = providers.Constants()
    providers._get_local_constants = lambda: empty


_disable_local_constants()


class Found(Exception):
    """Raised from a test body to make Hypothesis shrink toward it; carries the case's payload."""

    def __init__(self, payload):
        super().__init__("found")
        self.payload = payload


class Unsatisfied(Exception):
    pass


def run(body, cases: int, seed: int, shrink: bool, targeting: bool = False):
    """Run `body(data)` up to `cases` valid times. Returns the payload of the minimal `Found`, or `None`.
    Raises `Unsatisfied` when no generated input was accepted. With `targeting`, scores the body reports
    through `hypothesis.target` steer generation."""
    phases = [Phase.generate] + ([Phase.target] if targeting else []) + ([Phase.shrink] if shrink else [])

    @settings(
        max_examples=max(1, cases),
        database=None,
        deadline=None,
        derandomize=False,
        phases=phases,
        suppress_health_check=list(HealthCheck),
        report_multiple_bugs=False,
        verbosity=Verbosity.quiet,
        print_blob=False,
    )
    @hyp_seed(seed)
    @given(st.data())
    def test(data):
        body(data)

    sink = io.StringIO()
    try:
        with redirect_stdout(sink), redirect_stderr(sink):
            test()
    except Found as f:
        return f.payload
    except Unsatisfiable:
        raise Unsatisfied() from None
    except BaseExceptionGroup as g:  # noqa: F821 - builtin in 3.11
        for e in g.exceptions:
            if isinstance(e, Found):
                return e.payload
        if isinstance(g, Flaky):
            return None
        raise
    except Flaky:
        return None
    return None
