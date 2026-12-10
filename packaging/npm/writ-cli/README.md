# Writ CLI (`writ-cli`)

**Review the contract, not the code.**

Writ is a contract language and deterministic referee for Python and TypeScript implementations.
This package installs the platform-specific `writ` binary and bundled Python/Node.js runtimes via
`optionalDependencies`, so `writ` finds its runtimes automatically without setting
`WRIT_RUNTIME_DIR`.

## Install

```sh
npx writ-cli --version
# or install globally
npm install -g writ-cli
writ --version
```

## Runtime requirements

- **TypeScript contracts**: Node.js 26+ (`fast-check` is vendored in the platform package; no
  extra `npm install` is needed).
- **Python contracts**: Python 3.11+ and `uv` (Writ provisions a managed Python environment with
  its pinned Hypothesis version under your user cache directory).
- **Supported platforms**: macOS (`arm64`, `x64`) and Linux glibc 2.28+ (`x64`, `arm64`). Windows
  is not supported because Writ requires an OS sandbox (`sandbox-exec` on macOS, `bwrap` on Linux).

## Documentation

- [Install guide](https://github.com/obendidi/writ/blob/main/docs/install.md)
- [CLI reference](https://github.com/obendidi/writ/blob/main/docs/cli.md)
- [Trust model](https://github.com/obendidi/writ/blob/main/docs/trust.md)

Licensed under Apache-2.0. Vendored Node.js runtime dependencies (`fast-check`, `pure-rand`) are
MIT-licensed; their license files are bundled inside each platform package under
`share/writ/runtimes/node/`.
