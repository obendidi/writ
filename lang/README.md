# `.wr` preview

`lang/writ-lang` is a standalone interpreter for a native implementation language. A `.wr` file starts with `implements <module>` and defines that contract's functions. Parameter and return types come from the `.writ` file and are not repeated. The crate is not a member of the root workspace; build and test it from this directory:

```
cd lang/writ-lang
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
```

```
writ-lang check <file.wr> <contract.writ>
writ-lang run <file.wr> <contract.writ> <fn> <args.json>
```

`args.json` is a JSON array of the non-port arguments, in parameter order. Ports receive fresh fakes. To script a source or set model state, pass an object:

```json
{"args": ["body", "sig"], "ports": {"signatures": {"valid": [true]}}}
```

`run` prints the returned value or the raised variant, then the port calls that were kept.

`lang/examples/*.wr` are the four golden reference implementations. `cargo test` runs every `examples:` line of each contract against them.

## What holds by construction

These are the reference §5.2 checks the preview makes true without a second observation of the call:

| Check | How |
|---|---|
| `V_INPUT_MUTATED`, `V_ALIASED` | Assignment is copy-on-write. Updating a parameter, or a local that was copied from one, does not change the caller's value or any other local that still shares structure. |
| `V_AMBIENT` | The language has no files, network, process, clock, or random operations. `import`, `open`, and `time` do not parse or do not resolve. |
| `V_EFFECT_UNDECLARED` | The only effects are method calls on port parameters, and only those listed in the function's `effects`. |
| `V_NOT_TRANSACTIONAL` | Calls on non-audit ports, including source calls and model-state updates, are buffered and dropped if the function raises. Audit-port calls are kept. |
| Undeclared raises, missing returns, unknown names, bad arity | Rejected by `writ-lang check` before execution. A name assigned in only one branch of `if`, or only inside a loop, is not definite afterward. |

Integers use Python floor division and modulo. `and`, `or`, `not`, and `if` require bools. Conditions short-circuit. Map and set equality ignore order; map updates keep insertion order.

## What is deliberately missing

The preview does not replace `writ verify`.

- It does not check `requires`, `ensures`, `on raise`, laws, or refinements, and it does not generate inputs. A `.wr` program can still return the wrong value.
- It does not run a call twice, so `V_NONDETERMINISTIC` is not measured. There is no clock or RNG to sample.
- The step limit (200000 steps) is not `V_TIMEOUT`. A call that finishes inside the limit can still be too slow for the referee.
- Integers are `i128`, not arbitrary precision. `/` on integers is a runtime error; use `//`.
- `mut` parameters are parsed and ignored. Every argument is a value, so in-place mutation of a caller object cannot be expressed.
- One module, no `use`. The `.writ` reader in this crate is temporary and only covers the declarations the preview executes. Replace it with `crates/writ-syntax` when that parser lands.
- `slugify` keeps ASCII letters and digits and treats every other character as a separator. It does not apply NFKD, so a title such as `Café` does not match the Python reference.
- A source script is a list of return values, consumed in order. After the list is empty the method returns the zero value of its type (`false`, `0`, `""`, `[]`, `set()`, `{}`, `none`).
- Nested calls from one contract function to another are rejected at runtime.

## Plugging into the referee later

`docs/runtime-protocol.md` is the CLI-to-runtime interface. `BindLang::Writ` is already a bind language. A later runtime would:

1. Read one contract IR document (`writ ir <module> --json`, `writ_ir` version 1) instead of the temporary reader.
2. Accept the same flags as the Python and Node runtimes: `--ir`, `--root`, `--impl`, `--seed`, `--cases`, `--timeout-ms`, `--only`, `--result-fd`, `--nonce`.
3. For each generated case, evaluate the implementation and write one result line to the result fd: `{"nonce": "...", "report": {...}}` with `runtime.lang` of `writ`.
4. Report `result`, `raised`, and `port_calls` in the violation `observed` object. The CLI still evaluates `ensures`, `requires`, `on raise`, and laws; this interpreter only executes.
5. Treat the checks in the table above as passed for a program that `writ-lang check` accepts, and keep reporting `V_ENSURES`, `V_SHAPE`, `V_EXAMPLE`, `V_RAISE_EXPECTED`, `V_RAISE_UNEXPECTED`, and `V_LAW` from the referee. `seed` does not affect execution. The same IR, `.wr` file, and arguments produce the same result and the same port log.
