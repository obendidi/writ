"""Exceptions shared across the runtime."""

from __future__ import annotations


class EvalError(Exception):
    """A contract expression failed to evaluate (`E_EVAL`): a contract bug, never the implementation's."""

    def __init__(self, line: int, message: str, text: str | None = None, file: str | None = None):
        super().__init__(message)
        self.line = line
        self.message = message
        self.text = text
        self.file = file  # contract file the line refers to; None means the verified module


class ImplSignal(Exception):
    """Raised through contract evaluation when an implementation call inside an expression (an example,
    a law, or an `ensures` that calls a `fn`) did not return normally. Never converted to `E_EVAL`."""

    def __init__(self, outcome):
        super().__init__(outcome.kind)
        self.outcome = outcome


class RuntimeProblem(Exception):
    """A problem that prevents a function or law from running (`E_IMPORT`, `E_MISSING_FN`, `E_RUNTIME`)."""

    def __init__(self, code: str, message: str, detail: str = ""):
        super().__init__(message)
        self.code = code
        self.message = message
        self.detail = detail


class Interrupt(BaseException):
    """Internal control flow that must pass through `except Exception` in implementation code."""


class CallTimeout(Interrupt):
    pass


class ContractFault(Interrupt):
    """A port model body failed to evaluate while the implementation was running."""

    def __init__(self, error: EvalError):
        super().__init__(error.message)
        self.error = error


class PortMisuse(Interrupt):
    """The implementation called a port method with arguments of the wrong shape."""

    def __init__(self, message: str):
        super().__init__(message)
        self.message = message
