---
name: writ
description: Work with writ contracts (`*.writ`, `writ.toml`, `writ.lock`). Use when a project has a writ.toml, when the user asks for a contract, spec, or sealed behavior, or when implementing or fixing code that a `.writ` contract covers. Covers drafting a contract for the human to seal, and implementing against sealed contracts by looping on `writ verify` until green.
---

# Writ

A `.writ` file is a contract: types, effects, errors, and behavior that code must honor. A human
approves a contract and seals it (`writ seal`, SSH-signed into `writ.lock`). You implement it in
Python or TypeScript. `writ verify` is a deterministic referee, not an LLM: it runs generated inputs
against your code and returns the smallest failing case.

The point of the system is that you cannot quietly change what the human approved. Work inside that
boundary.

## The rules

1. **Never edit a sealed contract.** A contract is sealed when `writ.lock` lists it. Do not edit
   `writ.lock`, `writ.toml`, `.venv/`, or anything under `.writ/` either.
2. **Never run `writ seal`**, and never run `ssh-keygen -Y sign`. Only the human seals. Hooks block
   these, but do not try to find the edge of the hook; it is a convenience, and CI is the real gate.
3. **If a sealed contract seems wrong, stop and ask the human.** Say which clause, show the failing
   case, and propose the contract change you would make. Do not work around it in the
   implementation, do not special-case the counterexample, and do not weaken tests.
4. **Implement the contract, not the examples.** `examples:` are samples. The generated cases cover
   the whole input space; code that passes only the examples will fail `writ verify`.
5. **`writ gaps` is for the human.** It asks which behavior is intended where the contract leaves it
   open. Do not answer for them; tell them it is worth running when verification is green.

## Which mode am I in?

Run `writ status` (and read `writ.lock` if you need to) before editing anything.

| Situation | Mode |
|---|---|
| The behavior has no contract, or the human asked for a new or changed contract | Plan |
| The contract is sealed and the code is missing, failing, or being changed | Implement |

## Plan mode: draft a contract for the human

1. Read `references/grammar-card.md` for the syntax. Look at an existing contract in `contracts/`
   for style, and at `writ explain <code>` for any diagnostic you do not recognize.
2. Draft or edit an **unsealed** contract in `contracts/<module>.writ`. The file name is the module
   name. Keep it small: types, the ports a function may use, `requires`/`raises`/`ensures`, a few
   `examples`, and `law`s for properties that hold for every input.
   - Include the `bind` line for each language so the referee knows which file implements it.
   - Put errors in `raises:` with a `when` condition wherever the condition is decidable. A bare
     variant means "may raise", which `writ gaps` will later ask the human about.
   - Prefer integer cents or basis points over floats for money.
3. Run `writ check`. Fix every error. Then `writ lint`: if a trivial implementation (always raise,
   return an argument, return zero) satisfies the contract, the contract is too weak; add
   postconditions or examples until it is not.
4. Show the human the contract (print the file, or `writ render <module>` for plain English) and the
   change since the last seal if there was one. Say exactly what behavior it pins down and what it
   leaves open.
5. Ask the human to review it and run `writ seal` in their own terminal. **Stop there.** Do not
   start implementing against an unsealed contract unless the human tells you to; a passing
   `writ verify` against an unsealed contract binds nobody.

Changing a sealed contract: you cannot edit it. Write out the change you propose (a diff in your
message is enough) and ask the human to apply it and run `writ seal`.

## Implement mode: loop on `writ verify` until green

1. `writ verify` (add `--json` if you want structured output; add `<module>` to narrow).
2. Read each violation: the code (`V_ENSURES`, `V_CRASH`, `V_NOT_TRANSACTIONAL`, ...), the failing
   `call`, and the observed result. `call` is valid Writ source; the counterexample is already
   shrunk to a minimal case. `writ explain <code>` says what a code means.
3. Fix the implementation at the cause. Re-run. Repeat until `writ verify` passes with no failures.
4. Keep the implementation in the file the contract's `bind` line names. Do not change `bind` lines
   (they are part of the sealed contract).
5. Respect the effects model: the only side effects are calls on the port parameters listed in
   `effects:`. No files, network, subprocesses, environment variables, clocks, or randomness inside
   the function (`V_AMBIENT`). Do not mutate arguments unless declared `mut` (`V_INPUT_MUTATED`); returning new structure that shares unchanged parts of an argument is fine.
6. When it is green, tell the human what changed. If the contract leaves behavior open that you had
   to decide, say so and suggest they run `writ gaps`.

A Stop hook checks when you try to finish. It blocks a few times while a sealed contract changed or is
missing, the lock signature is invalid, or the implementation of a sealed contract fails `writ verify`.
Treat that as the same loop, not as an obstacle to route around; when the failure is a seal, tell the
human, because only they can fix it. It does not block on an unsealed draft: after drafting, stop, and
the human is told that contracts await their review.

## Seal diagnostics

| Code | Meaning | What you do |
|---|---|---|
| `E_SEAL_CHANGED` | A sealed contract differs from `writ.lock` | Do not edit it. Tell the human; they review and re-seal, or restore `.writ/sealed/<module>.writ`. |
| `E_SEAL_MISSING` | `writ.lock` lists a contract whose file is gone | Tell the human. Do not recreate it by hand. |
| `E_SEAL_UNSEALED` | A contract exists that `writ.lock` does not list | It is a draft. Ask the human to review and seal it. |
| `E_SEAL_SIGNATURE` | The lock was edited or signed by someone not in `allowed_signers` | Stop and tell the human. |
| `E_SEAL_NO_TTY` | Something ran `writ seal` without a terminal | Do not retry. Ask the human to run it. |

## Tools

The `writ` MCP server (registered by this plugin) exposes the same checks as tools, for example
`writ_verify`. Use whichever is convenient; they run the same referee.

Reference: [grammar card](references/grammar-card.md).
