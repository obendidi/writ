# Installing Writ

Writ ships the compiled `writ` binary together with its Python and Node.js runtimes laid out at
`<prefix>/share/writ/runtimes` next to the binary, so `writ` finds its runtimes without setting
`WRIT_RUNTIME_DIR`.

## Supported platforms

| Platform | Prebuilt wheel (`writ-cli`) | Prebuilt npm package | OS sandbox (`writ verify --ci`) |
|---|---|---|---|
| macOS arm64 (macOS 11+) | `macosx_11_0_arm64` | `writ-cli-darwin-arm64` | `sandbox-exec` (built in) |
| macOS x86_64 (macOS 11+) | `macosx_11_0_x86_64` | `writ-cli-darwin-x64` | `sandbox-exec` (built in) |
| Linux x86_64 (glibc 2.28+) | `manylinux_2_28_x86_64` | `writ-cli-linux-x64` | `bwrap` (`bubblewrap`) |
| Linux aarch64 (glibc 2.28+) | `manylinux_2_28_aarch64` | `writ-cli-linux-arm64` | `bwrap` (`bubblewrap`) |
| Linux musl (Alpine) | Not prebuilt; build from source | Not prebuilt; build from source | `bwrap` (`bubblewrap`) |
| Windows | **Unsupported** | **Unsupported** | None (`crates/writ-cli` uses Unix process/fd APIs and Windows has no supported OS sandbox) |

### Runtime prerequisites

- **Python contracts**: Python 3.11 or newer and `uv`. On the first Python verification run, Writ
  creates an isolated Python environment with its pinned Hypothesis version (wheels only) under your
  user cache directory.
- **TypeScript contracts**: Node.js 26 or newer. `fast-check` (and its dependency `pure-rand`) are
  vendored inside the installed Node runtime with their MIT licenses; no `npm install` is needed at
  run time.
- **Linux sandbox**: Install `bubblewrap` (`bwrap`). On Ubuntu 24.04+, unprivileged user namespaces
  must be permitted for `bwrap` (see `integrations/github-action/action.yml`).
- **Sealing (`writ seal`)**: OpenSSH (`ssh-keygen`) and an SSH signing key (see `docs/trust.md`).

## Install with Python tooling (`uv` / `pipx`)

Run without installing persistently:

```sh
uvx writ-cli --version
uvx writ-cli check
# or explicitly select the `writ` executable:
uvx --from writ-cli writ verify
```

Install `writ` persistently with `uv`:

```sh
uv tool install writ-cli
writ --version
```

Or with `pipx`:

```sh
pipx install writ-cli
writ --version
```

You can also install a downloaded release wheel directly:

```sh
uv tool install ./writ_cli-0.1.0-py3-none-macosx_11_0_arm64.whl
```

## Install with Node tooling (`npx` / `npm`)

Run without installing persistently:

```sh
npx writ-cli --version
npx writ-cli verify
```

Install globally with `npm`:

```sh
npm install -g writ-cli
writ --version
```

The `writ-cli` npm package is a thin wrapper that pulls the matching per-platform binary package
(`writ-cli-darwin-arm64`, `writ-cli-darwin-x64`, `writ-cli-linux-x64`, or `writ-cli-linux-arm64`)
via `optionalDependencies`. Do not pass `--omit=optional` or `--no-optional`.

To install from downloaded release tarballs offline (matching your platform):

```sh
npm install --offline --prefix ./writ-prefix \
  ./writ-cli-darwin-arm64-0.1.0.tgz \
  ./writ-cli-0.1.0.tgz
./writ-prefix/node_modules/.bin/writ --version
```

## Install from source

Requires Rust 1.85 or newer (`edition = "2024"`), Node.js 26+ (to install the Node runtime's locked
dependencies), and `uv` (for Python contracts):

```sh
git clone https://github.com/obendidi/writ && cd writ
cargo install --locked --path crates/writ-cli --root "$HOME/.local"
python3 packaging/stage_runtimes.py \
  --install-node-deps \
  --dest "$HOME/.local/share/writ/runtimes"
```

Ensure `$HOME/.local/bin` is on your `PATH`. Because the runtimes live at
`~/.local/share/writ/runtimes` next to `~/.local/bin/writ`, `WRIT_RUNTIME_DIR` does not need to be
set.

To build the wheel or npm tarballs locally from a checkout without publishing:

```sh
# Python wheel (uses uvx maturin==1.16.0 in an isolated environment)
python3 packaging/pypi/build_wheel.py --install-node-deps

# npm wrapper and current-platform tarball (reusing the wheel's stripped binary)
python3 packaging/npm/build_npm.py \
  --wrapper \
  --target darwin-arm64 \
  --from-wheel packaging/dist/wheels/writ_cli-0.1.0-*.whl
```

## What gets installed where

`writ` discovers runtimes in this order (`crates/writ-cli/src/cmd/project.rs`):

1. `--runtime-dir <dir>`
2. `$WRIT_RUNTIME_DIR`
3. Repository-relative `runtimes/` (debug builds only)
4. Relative to the canonicalized `writ` executable: `./runtimes`, `../share/writ/runtimes`, or
   `../../share/writ/runtimes`

Installed file layout per method:

- **`uv tool install writ-cli`**:
  - Tool environment: `$UV_TOOL_DIR/writ-cli/` (default `~/.local/share/uv/tools/writ-cli/`)
    - `bin/writ` (compiled binary) and `bin/writ-cli` (POSIX shim to `writ`)
    - `share/writ/runtimes/python/` (`pyproject.toml`, `src/writ_runtime/*.py`)
    - `share/writ/runtimes/node/` (`package.json`, `cli.mjs`, `src/*.mjs`, vendored
      `node_modules/{fast-check,pure-rand}` with MIT `LICENSE` files, `THIRD_PARTY_LICENSES.txt`)
  - Executables on `PATH`: symlinks in `$UV_TOOL_BIN_DIR` (default `~/.local/bin/{writ,writ-cli}`)
    pointing into the tool environment. `writ` canonicalizes its executable path and resolves
    `../share/writ/runtimes`.
- **`pipx install writ-cli`**:
  - Same layout under `~/.local/pipx/venvs/writ-cli/`, with symlinks in `~/.local/bin/`.
- **`npm install -g writ-cli`** (or `npx writ-cli`):
  - Wrapper package in `<prefix>/lib/node_modules/writ-cli/` (`bin/writ.mjs`), linked as `writ` and
    `writ-cli` in `<prefix>/bin/` (or `node_modules/.bin/` for local installs).
  - Platform package in `<prefix>/lib/node_modules/writ-cli-<os>-<arch>/` containing `bin/writ` and
    `share/writ/runtimes/{python,node}`.
- **Managed Python runtime cache** (created on first Python `writ verify` / `writ lint` / `writ gaps`):
  - `$WRIT_CACHE_DIR/python/hypothesis-<pin>` (default `~/Library/Caches/writ/python/...` on macOS,
    `$XDG_CACHE_HOME/writ/python/...` or `~/.cache/writ/python/...` on Linux).

## Verifying checksums and build provenance

Every GitHub Release attaches `SHA256SUMS.txt` alongside all `.whl` and `.tgz` artifacts, and signs
SLSA v1 build provenance attestations via GitHub Actions (`actions/attest-build-provenance`).

### 1. Verify SHA-256 checksums

Download the artifact and `SHA256SUMS.txt` from the release page, then check the digest:

```sh
# macOS
shasum -a 256 --ignore-missing -c SHA256SUMS.txt

# Linux
sha256sum --ignore-missing -c SHA256SUMS.txt
```

### 2. Verify build provenance attestations

With the GitHub CLI (`gh`), verify that an artifact (or `SHA256SUMS.txt`) was built by this
repository's release workflow:

```sh
gh attestation verify writ_cli-0.1.0-py3-none-macosx_11_0_arm64.whl \
  --repo obendidi/writ \
  --signer-workflow obendidi/writ/.github/workflows/release.yml
```

The same command works for `.tgz` npm tarballs and `SHA256SUMS.txt`:

```sh
gh attestation verify writ-cli-darwin-arm64-0.1.0.tgz \
  --repo obendidi/writ \
  --signer-workflow obendidi/writ/.github/workflows/release.yml
```

## Uninstall

Remove the installed CLI:

```sh
# uv
uv tool uninstall writ-cli

# pipx
pipx uninstall writ-cli

# npm (global)
npm uninstall -g writ-cli

# Source install under ~/.local
rm -rf "$HOME/.local/bin/writ" "$HOME/.local/share/writ"
```

Optionally remove Writ's cached managed Python environment:

```sh
# macOS
rm -rf "$HOME/Library/Caches/writ"

# Linux (or $XDG_CACHE_HOME/writ if set)
rm -rf "${XDG_CACHE_HOME:-$HOME/.cache}/writ"
```
