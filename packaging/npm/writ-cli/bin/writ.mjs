#!/usr/bin/env node
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";
import process from "node:process";

const PLATFORMS = {
  "darwin-arm64": "writ-cli-darwin-arm64",
  "darwin-x64": "writ-cli-darwin-x64",
  "linux-x64": "writ-cli-linux-x64",
  "linux-arm64": "writ-cli-linux-arm64",
};

function fail(message) {
  process.stderr.write(`writ: ${message}\n`);
  process.exit(2);
}

const key = `${process.platform}-${process.arch}`;
const pkgName = PLATFORMS[key];

if (!pkgName) {
  if (process.platform === "win32") {
    fail(
      "Windows is not supported because Writ requires an OS sandbox (sandbox-exec on macOS, bwrap on Linux). " +
        "Supported platforms: macOS (arm64, x64) and Linux glibc 2.28+ (x64, arm64)."
    );
  }
  fail(
    `unsupported platform ${key}. Prebuilt binaries are published for: ${Object.keys(PLATFORMS).join(", ")}.`
  );
}

const require = createRequire(import.meta.url);
let pkgJsonPath;
try {
  pkgJsonPath = require.resolve(`${pkgName}/package.json`);
} catch {
  const isMusl =
    process.platform === "linux" &&
    typeof process.report?.getReport === "function" &&
    !process.report.getReport()?.header?.glibcVersionRuntime;
  if (isMusl) {
    fail(
      `platform package ${pkgName} is not installed. Prebuilt Linux binaries target glibc 2.28+; ` +
        "on musl/Alpine Linux, install Writ from source (see docs/install.md)."
    );
  }
  fail(
    `platform package ${pkgName} is not installed. ` +
      "Ensure optional dependencies were not skipped (avoid --omit=optional / --no-optional) and reinstall writ-cli."
  );
}

const binPath = path.join(path.dirname(pkgJsonPath), "bin", "writ");
if (!fs.existsSync(binPath)) {
  fail(`expected binary not found at ${binPath}`);
}

const result = spawnSync(binPath, process.argv.slice(2), {
  stdio: "inherit",
});

if (result.error) {
  fail(`failed to start ${binPath}: ${result.error.message}`);
}

if (result.signal) {
  process.kill(process.pid, result.signal);
}

process.exit(result.status ?? 1);
