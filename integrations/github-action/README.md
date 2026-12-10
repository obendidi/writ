# writ GitHub Action

A composite action that makes CI the gate for contracts. It runs `writ verify --ci` and writes the
contract diff and the results to the job summary.

## What it does

1. Checks its inputs, installs `bubblewrap` and confirms the runner can create a sandbox (Linux),
   sets up `uv` and Node, and installs `writ` from a pinned commit or tag with `cargo install --locked`.
2. **Takes `allowed_signers` from the base branch** on pull requests, replacing the pull request's copy
   in the checkout. A change cannot approve its own signer. It also fails if `writ.toml` points
   `allowed_signers` somewhere other than the path this action trusts, or if its `[writ] project` id differs
   from the base branch's (a lock copied from another project).
3. Runs `writ verify --ci --json` (it uses only the writ-managed Python environment, never a committed `.venv`): every contract must match `writ.lock`, the lock's SSH signature must
   verify against `allowed_signers` (`E_SEAL_CHANGED`, `E_SEAL_MISSING`, `E_SEAL_UNSEALED`,
   `E_SEAL_SIGNATURE`), and the implementations run under a fresh seed inside the OS sandbox. The seed
   is in the output so a failure can be replayed.
4. Writes the job summary: protected files that changed, the contract diff against the base, who sealed
   what and when, a per-function results table, and each failure with its code, clause, and failing call.

The action does not change the project and holds no secrets: run it with `permissions: contents: read`,
on `pull_request` (never `pull_request_target`), and do not pass it tokens.

## Use

Copy [`workflow.example.yml`](workflow.example.yml) to `.github/workflows/writ.yml`. Pin `writ-ref` to a
commit you reviewed; the action refuses anything else than a 40-character SHA or a `vX.Y.Z` tag.
Third-party actions inside this one are pinned to commit SHAs.

| Input | Default | |
|---|---|---|
| `writ-ref` | required | Commit SHA or release tag of the writ source. |
| `repository` | `https://github.com/obendidi/writ` | Where to install writ from. |
| `working-directory` | `.` | Directory holding `writ.toml`. |
| `allowed-signers-path` | `.writ/allowed_signers` | Must equal `[writ] allowed_signers` in `writ.toml`. |
| `base-ref` | `github.base_ref` | Set automatically on pull requests. |
| `allow-bootstrap` | `false` | For the pull request that first adds `allowed_signers`. |
| `node-version` / `uv-version` | `24` / `0.13.9` | Runtime toolchains. |
| `max-diff-kb` | `200` | Cap for the diff in the summary. |

Outputs: `exit-code`, `report`.

Add `*.writ text eol=lf` to `.gitattributes`: the seal hashes file bytes, so a checkout that rewrites line
endings reports `E_SEAL_CHANGED`.

## Make it a gate

The action reports; the repository settings enforce.

1. Put [`CODEOWNERS.example`](CODEOWNERS.example) at `.github/CODEOWNERS` with your approvers. It covers
   `*.writ`, `writ.lock`, `writ.toml`, `.writ/`, `.venv/`, `.claude/` (the installed agent hooks), the
   workflow file, and CODEOWNERS itself.
2. Branch protection (or a ruleset) on the default branch: require pull requests, **require review from
   Code Owners**, require the `writ` status check, dismiss stale approvals on new commits, include
   administrators, and block force pushes.
3. Put the approvers' public keys in `.writ/allowed_signers`, one line each, limited to the seal
   namespace: `alice@example.com namespaces="writ-seal" ssh-ed25519 AAAA...`.
4. A pull request can edit the workflow that checks it. CODEOWNERS on the workflow file covers this for
   reviewed changes; for stronger protection use an organization ruleset with a required workflow, so the
   check cannot be edited from the pull request.

`docs/trust.md` explains what each of these closes and what stays open.

## Tests

```sh
python3 -m unittest discover -s integrations/github-action/tests
```

They check the summary script against sample reports and a throwaway git repository, that third-party
actions are pinned to SHAs, and that no `${{ }}` expression appears inside a `run:` script.
