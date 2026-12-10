# writ_runtime (Python)

The Python runtime of Writ: checks a Python implementation against a sealed contract with generated
inputs. See `docs/runtime-protocol.md` for the interface.

```
PYTHONPATH=runtimes/python/src python -m writ_runtime verify --ir <ir.json> --root <project> [flags]
```

Development: `cd runtimes/python && uv sync && uv run pytest`.
