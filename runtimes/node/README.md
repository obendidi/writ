# Writ Node Runtime (`runtimes/node`)

Deterministic verification runtime for TypeScript and JavaScript implementations of `.writ` contracts. Requires Node 26+ (ESM, no build step) and `fast-check`.

## Invocation

Implements `verify` per `docs/runtime-protocol.md` (`lint` and `gaps` return a report with `E_UNSUPPORTED`):

```sh
node runtimes/node/cli.mjs verify \
  --ir path/to/module.ir.json \
  --root path/to/project \
  --seed 0 \
  --cases 200 \
  --timeout-ms 1000 \
  --result-fd 3 \
  --nonce <hex>
```

Optional flags: `--impl <path>` (overrides the contract's `typescript` bind) and repeatable `--only <name>`.

The runtime writes a single `{"nonce": ..., "report": ...}` JSON line to `--result-fd` and exits `0`.

## Layout

- `cli.mjs`: CLI argument parsing, command dispatch, and result-fd output.
- `src/values.mjs`: Internal Writ value representation (`BigInt` ints, `number` floats, structural sets/maps/tuples/records/variants/ranges) and Python equality/ordering.
- `src/eval.mjs`: Contract expression evaluator with Python semantics (`//`, `%`, `**`, chained comparisons, comprehensions, `fold`/`scan`, `old()`, `is`, port views, builtins, `E_EVAL`).
- `src/boundary.mjs`: Writ <-> JS/TS value conversion, `camelcase` identifier mapping, `V_SHAPE`, `V_INPUT_MUTATED`, and `V_ALIASED` checks.
- `src/ports.mjs`: Recording fakes for sink, source, model, and audit ports.
- `src/generate.mjs`: `fast-check` arbitraries from Writ types with smart refinement bounds, per-case alias pooling, example value hints, source schedules (including `prev`), and model states.
- `src/sandbox.mjs`: Ambient guards inside the worker thread (stubs clock/randomness/env; blocks `fs`, `net`, `http`, `child_process`, etc. in CJS and ESM via `module.syncBuiltinESMExports()`).
- `src/worker.mjs` & `src/runner.mjs`: Persistent worker thread executing calls synchronously over `SharedArrayBuffer` + `Atomics.wait`, terminating and respawning on per-call timeouts (including synchronous infinite loops).
- `src/verify.mjs`: Example runner, `fast-check` property loop with per-code shrinking, determinism re-run, law checking, and report assembly.
- `src/render.mjs`: Writ literal rendering, `call` formatting, and clause text slicing.

## Tests

```sh
cd runtimes/node
npm install --ignore-scripts
node --test
```
