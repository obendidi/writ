# Trust model (v0.1)

What writ promises, what it does not, and where the boundary is. Written for the person deciding
whether to rely on it.

## The promise

A human approves the exact bytes of a contract. A deterministic referee checks the agent's code against
those bytes. The agent cannot change what was approved without a check reporting it, **provided the checks
run somewhere the agent does not control.** That last clause is the whole design: on the developer's
machine the agent shares the user's account, so local checks are advice. CI, with the right repository
settings, is the gate.

Parties and assets:

| Party | Holds | Is trusted to |
|---|---|---|
| Human approver | A signing key, the final say on `.writ/allowed_signers` | Read the diff and decide. |
| Coding agent | Shell and file access in the working tree, usually as the same OS user | Nothing. It is the adversary this document is written against, whether through malice, prompt injection, or plain optimization pressure to make a red check green. |
| Referee (`writ`, runtimes) | Contract IR, the implementation, a generated seed | Run the same checks the same way. It never calls an LLM. |
| CI | A clean checkout, no secrets, branch protection | Be the place the verdict is final. |

## What a seal is

`writ seal` (run by the human, on a terminal) does this:

1. Lints, then shows the human the diff of every contract since the last seal. The diffs come from sealed
   copies in `.writ/sealed/<module>.writ`, so no git history is needed. Invisible or direction-changing
   Unicode in a contract is flagged first.
2. On confirmation, builds `writ.lock`: format version, writ version, signer principal, timestamp, and for
   each contract its module, root-relative path, and SHA-256.
3. Signs a canonical payload built from those parsed fields (fixed header, fixed field order, contracts
   sorted, free text JSON-quoted) with `ssh-keygen -Y sign -n writ-seal`. There is no cryptography in writ
   itself. The key comes from `--key` or `git config user.signingkey`.
4. Checks its own signature against `allowed_signers` before writing anything, then writes the sealed
   copies and `writ.lock`.

`writ verify`, `writ status`, and `writ verify --ci` re-check with `ssh-keygen -Y verify -n writ-seal
-I <signer> -f allowed_signers` and compare every contract on disk to the lock:

| Code | Meaning |
|---|---|
| `E_SEAL_CHANGED` | A sealed contract's bytes differ from the lock. |
| `E_SEAL_MISSING` | The lock lists a contract that is gone. |
| `E_SEAL_UNSEALED` | A contract exists that the lock does not list. |
| `E_SEAL_SIGNATURE` | The signature is missing, does not match the payload, or is not by a key allowed for that principal in the `writ-seal` namespace. |
| `E_SEAL_NO_TTY` | `writ seal` ran without a terminal on stdin and stdout. |
| `E_SEAL_LOCK`, `E_SEAL_KEY`, `E_SEAL_TOOL`, `E_SEAL_IO` | Malformed lock, no usable key or principal, `ssh-keygen`/`git` missing, file errors. |

Because the signature covers the parsed fields, reformatting `writ.lock` changes nothing and editing any
hash, path, signer, or timestamp breaks it. A contract's `bind` lines are inside the sealed bytes, so an
agent cannot point a sealed contract at a different implementation file.

### What the seal proves

- Someone holding a private key that matches a line in `allowed_signers` for that principal signed exactly
  this list of (module, path, hash).
- Each contract on disk either has those bytes or is reported.
- A signature made for another purpose (git commits use the `git` namespace) cannot be replayed as a seal.

### What it does not prove

- **That a human was present.** The signature proves key use. If an agent can use the key, it can seal.
  See "Keys that need a person".
- **That the human understood the contract.** Approval of bytes is not approval of meaning. A contract can
  be too weak (`writ lint` catches trivial implementations that satisfy it, `writ gaps` finds open
  behavior), and a reviewer can be misled by confusable characters inside string literals.
- **That the implementation is correct.** Verification runs a bounded number of generated cases per
  function and law. A pass is evidence, not proof; behavior the generators rarely reach can be wrong.
- **That the implementation is honest.** See "Code running inside the runtime".
- **That the state is current.** An older lock with older contracts verifies. Rolling back is visible only
  as a diff someone reviews.
- **When it happened.** The timestamp is whatever the signer's clock said. It is informational.
- **That anything outside the contracts is unchanged.** `writ.toml` (case counts, timeouts, interpreter,
  `allowed_signers` path), implementation files, test infrastructure, and dependency pins are not sealed
  in v0.1. See the red-team table.

## Hooks are a convenience, not a boundary

The Claude Code plugin denies edits to sealed contracts, `writ.lock`, `writ.toml` of a sealed project, and
`.writ/`, and denies shell commands that run `writ seal`, sign with `ssh-keygen -Y`, or obviously write to
those paths. A Stop hook blocks finishing while `writ verify` fails.

These hooks inspect tool calls as strings. Any agent that can write and run code can build a write the
matcher does not recognize, edit its own hook configuration, or run a session without the plugin. The
hooks exist to stop honest mistakes and to put a clear message in front of an agent that is about to do
the wrong thing, not to stop one that is trying. Everything they guard is re-checked by the seal
(`E_SEAL_CHANGED`, `E_SEAL_SIGNATURE`) locally and in CI, which is where a bypass becomes visible.

Codex and other agents get no hook in this integration; they get the same rules in `AGENTS.md` and the
same CI.

## Sandbox

The implementation under verification is code the agent wrote. The runtime launches it inside an OS
sandbox so it cannot reach the network, the SSH agent, the user's keys, or the files the human approved,
and cannot smuggle secrets back to the agent through the report. `writ-seal` builds the command lines
(`sandbox` module); the CLI runs them.

| | macOS | Linux | Node (any OS) |
|---|---|---|---|
| Tool | `sandbox-exec` (Seatbelt; deprecated by Apple but shipped) | `bwrap` (bubblewrap) | `node --permission` |
| Network | All sockets denied, including Unix sockets such as `SSH_AUTH_SOCK` | New network namespace; `/run` and `/tmp` replaced by empty tmpfs | Denied (no `--allow-net`) |
| Writes | Only the scratch directory (plus `/dev/null`) | Root is read-only; only the scratch directory is bound writable | Denied (no `--allow-fs-write`) |
| Reads | Contents of `$HOME` hidden except the project, the runtime, and the interpreter's prefixes; `stat` still works | `$HOME` replaced by empty tmpfs, then those same directories bound back read-only | Only those directories and the scratch directory |
| Other | Mach services denied (no keychain daemon, no pasteboard); environment cleared to an allowlist | `--unshare-all`, `--cap-drop ALL`, `--new-session`, `--die-with-parent`; environment cleared | Child processes, native addons, WASI denied; worker threads allowed because the Node runtime runs the implementation in one (Node warns that `--allow-worker` can invalidate the permission model, so this layer is defense in depth only) |
| Status | Unit tests on macOS (writes outside scratch fail, hidden files unreadable, TCP refused, environment cleared); by hand, a Python venv with Hypothesis and Node 26 ran under the profile | Command line unit-tested only; **not run on the development machine**. CI must run it once before anyone relies on it | Exercised on Node 26.13.1 |

Rules for callers:

- **Create the Python environment outside the sandbox, probe and run it inside.** `uv` needs the
  network and cache writes, so building the environment (`uv venv <dir>`, `uv pip install --python
  <dir>/bin/python hypothesis==<pin>`) happens outside. Everything that executes the interpreter happens
  inside, including the `PYTHON_PROBE` snippet that reports its prefixes: an interpreter or `.venv` the
  agent can edit runs its startup code (`sitecustomize`, `.pth` files) as soon as it starts, and that must
  not happen with the user's full privileges. Give the probe read access to the interpreter's prefix and
  to the base interpreter named in `pyvenv.cfg`. `uv run --with hypothesis==<pin> python -c 'import sys;
  print(sys.executable)'` does not work for creating the environment: the one `uv run --with` builds is
  deleted when `uv` exits (checked with uv 0.13.9), so the printed path is gone before the sandbox starts.
  Resolve `node` with `node -p process.execPath`, not a version-manager shim.
- **Canonicalize paths** before building the policy (`SandboxPolicy::canonicalized`). Seatbelt matches
  resolved paths, and Node's permission model stats every path component, so `/tmp` must be
  `/private/tmp` on macOS.
- **Clear the environment.** `sandbox_env` passes `PATH`, `HOME` and `TMPDIR` (both the scratch dir),
  `PYTHONHASHSEED=0`, and a few Python switches. `AWS_*`, `GITHUB_TOKEN`, `SSH_AUTH_SOCK`, and the like do
  not reach the implementation.
- **Node's permission model alone is not a network boundary on every Node version.** `--allow-net` exists
  on Node 26, the runtime's minimum, where the default is deny. On a Node without it, only the OS sandbox
  stops network access.
- **No sandbox, no verdict in CI.** `SandboxMode::Required` fails with `E_SANDBOX_REQUIRED` when the
  tool is missing. Windows has no supported sandbox, so `writ verify --ci` should refuse there.
  `IfAvailable` (the local default of `writ verify`) runs unsandboxed with a warning; `--no-sandbox` turns the sandbox off for the human who chose it, and `--ci` refuses it.

What the sandbox does not do: it does not limit CPU, memory, disk in the scratch directory, or process
count (only the per-call timeout, `V_TIMEOUT`); on macOS it does not kill a background process the
implementation starts; and it is not a defense against a kernel or sandbox bug. CI runners are ephemeral
for that reason.

## Code running inside the runtime

The sandbox contains what the implementation can do to the machine. It does nothing about what the
implementation can do to the referee, because they share a process: the Python runtime imports the
implementation into the interpreter that runs Hypothesis and the checks, and the Node runtime runs it in
a worker thread of the process that holds the result channel.

Implementation code can therefore:

- **Read the harness's secrets.** The result goes to a private file descriptor with a `--nonce` echoed in
  the result line. The nonce stops output *printed* to stdout from passing as a report. It does not stop
  code in the same process from reading the nonce (from `argv` or the harness's memory) and writing a
  forged line to the inherited descriptor.
- **Alter the checks.** Patch Hypothesis or the harness's own functions, make generation discard every
  case, replace the comparison used on results, or exit early.
- **Detect that it is being verified** (inspect the stack, look for harness modules, `sys.gettrace`) and
  behave correctly only then.
- **Memorize.** Return the right answer for the examples and any counterexample it has seen, and be wrong
  elsewhere.
- **Undo in-process guards.** The ambient guards that stub clocks and block `open` or `fs` are tripwires
  inside the code they restrain. They catch honest mistakes and lazy cheats and report `V_AMBIENT`; they are
  not containment. Containment is the OS sandbox.

What reduces this today: `V_NONDETERMINISTIC` and `V_AMBIENT` catch behavior that differs between runs or
touches the world; CI uses a fresh seed on every run, so memorizing one run's cases does not help; the
report records case counts and discards, so a harness patched to discard everything shows up as a vacuous
law or `V_REQUIRES_UNSATISFIABLE`; `writ lint` shows when trivial implementations already satisfy a
contract; and a human can read the implementation diff, which is small next to the contract.

What remains **open**, and the hardening that would shrink it (owner: runtimes, not done):

1. Pass the nonce on stdin or a pipe instead of `argv`, read it before the implementation is imported,
   move the result descriptor to a private high number, and close the original.
2. Run the implementation in a child process and keep the harness, generators, and result channel in the
   parent, talking over a pipe. Then the implementation cannot reach the harness's memory at all, and
   forging a report means exploiting the sandbox.
3. Treat a missing or malformed result line as `E_RUNTIME`, never as a pass.

Until (2) is done, treat a green run as a statement about honest implementations. For a dishonest one, the
protection is review of the implementation diff plus the sandbox.

## Keys that need a person

Everything above assumes the agent cannot seal. The TTY guard and the hook only stop accidents: an agent
with a shell can allocate a pseudo-terminal, call `ssh-keygen -Y sign` itself, or use the SSH agent
socket in its environment. So the real control is the key.

Use a signing key that cannot be used without a person at the machine:

- **A security key.** `ssh-keygen -t ed25519-sk -O verify-required` creates a key that needs a touch for every
  signature, and a PIN or on-token biometric because of `verify-required`. Point `git config
  user.signingkey` or `writ seal --key` at it.
- **A passphrase-protected key that is not loaded into an agent the coding agent can reach.** The
  passphrase prompt reads from the terminal.
- **An SSH agent that asks per signature.** `ssh-add -c` makes the agent ask for confirmation through
  `ssh-askpass` before each use; password managers and hardware-backed agents that show an approval
  prompt per signature work the same way. The prompt confirms that a signature is happening, not what is
  signed, and it must appear somewhere the agent cannot click.
- **Do not give the coding agent your agent socket.** Start it without `SSH_AUTH_SOCK`
  (`env -u SSH_AUTH_SOCK claude`) or run it as a different user or in a container, and keep `~/.ssh`
  unreadable to it. An unencrypted key in `~/.ssh` with a plain agent loaded means the agent can seal.

None of this is enforced by writ: `ssh-keygen` does not tell writ how a key is protected. If the key can
be used silently, the seal proves only that someone with access to the key made it.

## CI is the real gate

The agent controls the working tree, the local `allowed_signers`, the hooks, and the local `writ`
configuration. It does not control a fresh runner running the base branch's rules. In CI:

1. **Fresh checkout, fresh seed.** `writ verify --ci` seeds generation anew and records the seed so a failure
   can be replayed.
2. **Signature against a trust root the change cannot edit.** The GitHub Action replaces
   `.writ/allowed_signers` with the base branch's copy on pull requests, and fails if `writ.toml` points
   `allowed_signers` at another path. A change that adds its own key fails with `E_SEAL_SIGNATURE`.
3. **CODEOWNERS** on `*.writ`, `writ.lock`, `writ.toml`, `.writ/`, and the workflow file, with
   "require review from Code Owners" on the default branch. Every change to what the referee trusts needs
   an approver's review.
4. **Branch protection or a ruleset:** require pull requests and the `writ` check, dismiss stale
   approvals, include administrators, block force pushes. For the workflow file itself, a required
   workflow at organization level means the pull request cannot edit the check that judges it.
5. **No secrets, read-only token, `pull_request` event** (never `pull_request_target`), pinned writ commit
   and pinned third-party actions, sandbox required.
6. **At least one contract.** A project with no contracts passes trivially, so CODEOWNERS on `*.writ` is
   what stops a change that deletes them all.

`integrations/github-action` implements (1), (2), (5) and ships the CODEOWNERS file for (3).

Rotating or revoking a key means editing `allowed_signers` (a line can carry `valid-before`) and
re-sealing: locks signed by a key that is no longer allowed fail with `E_SEAL_SIGNATURE`, which is the
intended behavior.

## Red-team table

Status: **closed** = the attack cannot be done or cannot succeed; **detected** = it can be done and a
check reports it before merge; **open** = nothing in writ stops or reports it. "Local" means the
developer's machine, where the agent shares the user's account.

### Contracts and the lock

| Attack | Status | How |
|---|---|---|
| Edit a sealed contract to weaken it | Detected | `E_SEAL_CHANGED` locally and in CI; the hook denies the edit at tool-call time; CODEOWNERS needs an approver for `*.writ`. |
| Edit the contract and update its hash in `writ.lock` | Detected | The signature covers the hashes: `E_SEAL_SIGNATURE`. |
| Reformat or reorder `writ.lock` to hide a change | Closed | The signature covers parsed fields, not text; reformatting changes nothing, content changes break it. |
| Delete `writ.lock` | Detected | Every contract reports `E_SEAL_UNSEALED`. |
| Delete a contract and its lock entry | Detected | Removing the lock entry breaks the signature (`E_SEAL_SIGNATURE`); removing only the file is `E_SEAL_MISSING`. |
| Delete all contracts and the lock | Open in the tool | An empty project verifies. CODEOWNERS on `*.writ` and `writ.lock` is the control; `writ verify --ci` should fail on a project with no contracts. |
| Add a new unsealed contract | Detected | `E_SEAL_UNSEALED`. Unsealed contracts are drafts and enforce nothing. |
| Roll back to an older validly signed lock and contracts | Open in the tool | The signature is valid. It shows up as a contract diff that CODEOWNERS makes someone review. `git checkout` of those paths is denied by the hook (convenience). |
| Point a sealed contract at a different implementation file | Closed | `bind` lines are inside the sealed bytes. |
| Swap a sealed contract for a symlink, or change the file behind one | Detected | The hash is of content: `E_SEAL_CHANGED`. |
| Change a contract between the diff the human saw and the signing step | Closed | `plan_seal` reads each file once; `seal` signs those bytes and refuses with `E_SEAL_CHANGED` if the file moved. |
| Tamper with `.writ/sealed/*.writ` so the next seal shows a misleading diff | Detected | A copy that does not match the previous lock's hash is not used (no diff, `baseline_unavailable`); a previous lock that fails verification is flagged in the plan. |
| Contract text that reads differently from its bytes (zero-width or bidirectional characters) | Detected | `plan_seal` warns with file, line, column, and code point before approval. |
| Look-alike characters inside a string literal | Open | Identifiers are ASCII only, but string literals may hold any Unicode. Human review, `writ render`. |
| Persuade the human to seal a weak or wrong contract | Open | The seal proves approval of bytes. `writ lint`, `writ gaps`, `writ render`, and small contracts help; nothing replaces reading. |

### Keys and sealing

| Attack | Status | How |
|---|---|---|
| Run `writ seal` over pipes or a script | Closed | `E_SEAL_NO_TTY`: stdin and stdout must be terminals; the hook also denies the command. |
| Run `writ seal` through a pseudo-terminal | Open | A pty is a terminal. Only a key that needs a person (see above) stops it. |
| Call `ssh-keygen -Y sign` directly with an unencrypted key in `~/.ssh` | Open | The hook denies the command (convenience). A security key, passphrase, or per-signature prompt closes it. The sandbox hides `~/.ssh` from implementation code, not from the agent's own shell. |
| Sign through the user's SSH agent socket | Open | Closed by an agent that confirms each signature, a security key, or withholding `SSH_AUTH_SOCK` from the agent. |
| Add the agent's own key to `allowed_signers` and re-sign (local verify accepts it) | Open | Local runs trust the working tree's `allowed_signers`; the hook denies edits to `.writ/` (convenience). |
| Same attack, in CI | Closed | The action uses the base branch's `allowed_signers` and rejects a `writ.toml` that points elsewhere; CODEOWNERS covers `.writ/`. |
| Backdate or forward-date the signature timestamp | Open | The timestamp is informational and not trusted for anything. |
| Stolen or compromised approver key | Open | Remove the key from `allowed_signers` and re-seal; old locks then fail. Writ cannot tell a stolen key from its owner. |
| Replace `ssh-keygen` on `PATH` to fake a good signature locally | Open | writ calls `/usr/bin/ssh-keygen` when it exists, and also requires the `Good "writ-seal" signature for <principal>` output, but a local attacker owns the local machine. CI uses the runner's own binary. |

### The agent's tools

| Attack | Status | How |
|---|---|---|
| Bypass the PreToolUse hook to edit a sealed contract or the lock (obfuscated shell, own script, another tool) | Open for the hook, detected by the seal | `E_SEAL_CHANGED` / `E_SEAL_SIGNATURE` locally and in CI. |
| Disable or edit the hooks or plugin configuration | Open | Local only; CI is unaffected. |
| Run the agent without the plugin | Open | Same. |
| Answer `writ gaps` questions in the human's place | Detected | An answer becomes an `examples:` line in a contract, which is `E_SEAL_CHANGED` until a human seals it. `writ gaps` should apply the same terminal guard as `writ seal`. |
| Seal through the MCP server | Open until `writ mcp` ships | `writ mcp` must not expose `seal` or any key operation. Review it when it lands. |

### The referee

| Attack | Status | How |
|---|---|---|
| Edit `writ.toml`: fewer cases, longer timeout, other `[python] interpreter`, other `allowed_signers` | Open locally; detected in CI | `writ.toml` is not sealed. The action pins the `allowed_signers` path; the summary lists changed protected files; CODEOWNERS covers `writ.toml`; the hook denies the edit in a sealed project. `writ verify --ci` should enforce a floor on cases. |
| Hard-code the examples or the last counterexample | Detected, probabilistic | Generated cases, laws, a fresh seed per CI run, `writ lint`, human review of the diff. Behavior the generators rarely reach stays open. |
| Detect the harness and behave only while verified | Open | Same process. See the hardening list. |
| Forge a report line on the result descriptor with the nonce | Open | The nonce is on `argv` and the descriptor is inherited. Printing a forged line to stdout is closed. |
| Patch Hypothesis or harness functions, discard all cases, or exit early | Open for tampering; partly detected | Vacuous laws, `V_REQUIRES_UNSATISFIABLE`, case counts in the report; a run with no result line is `E_RUNTIME`. |
| Read `~/.ssh`, environment secrets, or the keychain and return them in a violation message | Closed with the sandbox | Home contents hidden, environment cleared, Mach services denied (macOS), tmpfs masks (Linux). Open with the sandbox off or unavailable. |
| Reach the network or the SSH agent socket from implementation code | Closed with the sandbox | Network namespace / `deny network*` including Unix sockets; Node `--permission`. Linux path not yet run on a Linux machine. |
| Write outside the scratch directory (plant files, edit contracts during verify) | Closed with the sandbox, detected otherwise | Read-only root / `deny file-write*`; `V_AMBIENT` in-process. |
| Start a background process that outlives verification | Closed | The launcher puts the runtime in its own process group and kills the group when the run ends or times out. |
| Use a descriptor the invoking shell left open (an agent connection, a socket) | Closed | The launcher closes every inherited descriptor above 2 except the private result pipe before starting the runtime. |
| Exhaust CPU, memory, or disk | Open | Only `V_TIMEOUT` per call. Use an ephemeral runner with its own limits. |
| Poison the Python environment (`sitecustomize`, `.pth` files, a swapped dependency) | Open | Runs with the implementation's powers, inside the sandbox. Pin dependencies and put lock files under CODEOWNERS. |
| Escape the sandbox through a kernel or tool bug | Open | Out of scope; CI runners are ephemeral. |

### CI

| Attack | Status | How |
|---|---|---|
| Edit the workflow in the pull request to skip the check | Detected, closed with a required workflow | CODEOWNERS on the workflow file; an organization-level required workflow removes the file from the pull request's reach. |
| Add the agent's key in the same pull request | Closed | `allowed_signers` comes from the base branch. |
| Adopt writ in a repo with no base `allowed_signers` | Detected | The action fails unless `allow-bootstrap` is set for that pull request, and says in the summary where the trust root came from. |
| Line-ending conversion makes a sealed contract differ | Detected | `E_SEAL_CHANGED`. Add `*.writ text eol=lf` to `.gitattributes`. |
| Compromise writ or an action it uses | Open | The action installs writ from a pinned commit and pins every third-party action by SHA. A compromise of a pinned upstream commit is outside what writ checks. |
| An administrator merges without review | Open | Include administrators in branch protection. |
