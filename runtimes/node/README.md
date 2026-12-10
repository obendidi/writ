# Writ Node Runtime (`runtimes/node`)

Deterministic verification runtime for TypeScript and JavaScript implementations of `.writ` contracts. Requires Node 26+ (ESM, built-in TypeScript type stripping, no build step) and `fast-check`.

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

The runtime writes a single `{"nonce": ..., "report": ...}` JSON line to `--result-fd` and exits `0`. Each function report includes `returned` (how many generated cases returned normally).

## Process Isolation & Security Model

- **Separate SUBJECT child process (`src/subject.mjs`)**: The user implementation is imported and called in an isolated OS child process spawned by the referee (`src/runner.mjs`), running on its own main thread (`isMainThread === true`).
- **Referee-owned verification**: Generation, contract evaluation, port fakes and call logs, pre-call input snapshots (`V_INPUT_MUTATED`), type-directed validation (`V_SHAPE`), and report writing all stay in the referee process.
- **No secret or fd leakage**: The subject never receives `--nonce`, `--result-fd`, or the contract IR; `resultFd` is explicitly masked in child `stdio`. When the referee runs under Node `--permission`, the subject inherits `--permission` with read-only `--allow-fs-read` flags (never `--allow-child-process`, `--allow-worker`, `--allow-fs-write`, or `--allow-net`).
- **Synchronous port RPC & wire limits (`src/wire.mjs`)**: Port methods in the subject are frozen proxies that call back synchronously to the referee over dedicated length-prefixed pipe fds (fd 3 / fd 4). The codec captures JS intrinsics before user code loads, avoids `.toJSON()` lookups, and enforces frame-size (16 MiB), depth (64), node-count (100,000), and string-length (1,000,000) limits.
- **Defense in depth**: `freezeSubjectGlobals()` freezes core globals/prototypes (including `MessagePort.prototype`, `JSON`, `Array.prototype`, `Map.prototype`, `Set.prototype`, `Buffer.prototype`) and seals `Object.prototype` against property additions before importing the implementation. Subject crashes, malformed frames, or per-call timeouts (including synchronous infinite loops via `SIGKILL` + respawn) always fail verification.
- **Fresh-process determinism**: After exploring generated cases, a deterministic sample (biased toward later cases, replayed in reverse order) is re-run in a freshly spawned subject process with recorded source-port returns to catch memoized history-dependent state (`V_NONDETERMINISTIC`).

## Generator Caps (`GENERATOR_CAPS` in `src/generate.mjs`)

- **Integers**: Explicit refinement bounds clamp to `±(2^53 - 1)` (`Number.MIN_SAFE_INTEGER`..`Number.MAX_SAFE_INTEGER`); unbounded sides span `±2^50` (`±1,125,899,906,842,624`) so sums of multiple generated values stay exact in JS float64 `number`, with landmarks at refinement bounds, `0`, `±1`, `±2^31`, `±2^32`, `±10^12`, `±2^42`, `±2^48`, and `±2^50`.
- **Strings**: Mostly `<= 16` chars (`SMALL_STR_MAX`), with ~15% top-level share of `36..128` chars (`LONG_STR_MIN..LONG_STR_MAX`) when no explicit upper bound exists.
- **Collections**: Mostly `<= 6` items (`SMALL_COLLECTION_MAX`), with ~10% top-level share of `12..50` items (`LARGE_COLLECTION_MIN..LARGE_COLLECTION_MAX`) when no explicit upper bound exists.
- **Pooling & Stratification**: Named aliases draw mostly (9:1) from a per-case pool of 1–4 values; unrefined `str` and `int` share anonymous per-case pools (1:1); maps/sets keyed by pooled types include most pool members; functions with argument-only `raises ... when` clauses stratify cases across free draws, no-condition (happy) draws, and each error condition.

## Layout

- `cli.mjs`: CLI argument parsing, command dispatch, and result-fd output.
- `src/values.mjs`: Internal Writ value representation (`BigInt` ints, `number` floats, structural sets/maps/tuples/records/variants/ranges) and Python equality/ordering.
- `src/eval.mjs`: Contract expression evaluator with Python semantics (`//`, `%`, `**`, chained comparisons, comprehensions, `fold`/`scan`, `old()`, `is`, port views, builtins, `E_EVAL`).
- `src/boundary.mjs`: Writ <-> JS/TS value conversion, `camelcase` identifier mapping, `V_SHAPE`, and `V_INPUT_MUTATED` checks.
- `src/ports.mjs`: Recording fakes for sink, source, model, and audit ports (held in the referee).
- `src/generate.mjs`: `fast-check` arbitraries with smart bounds, wide integer/string/collection reach, alias + anonymous pooling, example hints, source schedules (`prev`), and error-region stratification.
- `src/wire.mjs`: Intrinsic-safe typed JSON wire codec with depth, node, string, and frame limits.
- `src/sandbox.mjs`: Ambient guards (clock/randomness/env/crypto/fs/net/child_process/exit) and `freezeSubjectGlobals()`.
- `src/subject.mjs` & `src/runner.mjs`: Isolated subject child process and async referee runner with synchronous pipe RPC, hard `SIGKILL` timeouts, and respawn.
- `src/verify.mjs`: Example runner, explore -> fresh-process determinism replay -> per-code shrinking, law checking, and report assembly.
- `src/render.mjs`: Writ literal rendering, `call` formatting, and clause text slicing.

## Tests

```sh
cd runtimes/node
npm ci --ignore-scripts
node --test
```
