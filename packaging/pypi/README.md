# Writ CLI (`writ-cli`)

**Review the contract, not the code.**

Writ is a contract language and deterministic referee for Python and TypeScript implementations.
This package ships the compiled `writ` binary along with the Python and Node.js runtimes laid out
so `writ` finds them automatically with no `WRIT_RUNTIME_DIR` configuration.

## Install

```sh
uv tool install writ-cli
# or
pipx install writ-cli
# or run without installing
uvx writ-cli --version
```

## Runtime requirements

- **Python contracts**: Python 3.11+ and `uv` (Writ creates a managed Python environment with its
  pinned Hypothesis version under your user cache directory).
- **TypeScript contracts**: Node.js 26+ (`fast-check` is vendored in this package; no `npm install`
  is needed).
- **Supported platforms**: macOS (arm64, x86_64) and Linux glibc 2.28+ (x86_64, aarch64). Windows is
  not supported because Writ requires an OS sandbox (`sandbox-exec` on macOS, `bwrap` on Linux).

## Documentation

- [Install guide](https://github.com/obendidi/writ/blob/main/docs/install.md)
- [CLI reference](https://github.com/obendidi/writ/blob/main/docs/cli.md)
- [Trust model](https://github.com/obendidi/writ/blob/main/docs/trust.md)

Licensed under Apache-2.0. Vendored Node.js runtime dependencies (`fast-check`, `pure-rand`) are
MIT-licensed; their license files are bundled under `share/writ/runtimes/node/`.
