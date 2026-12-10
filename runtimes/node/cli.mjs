#!/usr/bin/env node
// CLI entrypoint for the Writ Node.js runtime (runtime-protocol §2 & §3).

import fs from "node:fs";
import path from "node:path";
import process from "node:process";
import { makeRuntimeMeta, verifyContract } from "./src/verify.mjs";

function parseArgs(argv) {
  const args = argv.slice(2);
  if (args.length === 0) {
    throw new Error("Usage: node cli.mjs <verify|lint|gaps> --ir <path> --root <dir> [flags]");
  }
  const command = args[0];
  const opts = {
    command,
    ir: null,
    root: process.cwd(),
    impl: null,
    seedBigInt: 0n,
    seedNumber: 0,
    cases: 200,
    timeoutMs: 1000,
    only: new Set(),
    resultFd: 3,
    nonce: "",
    maxPerFn: 3,
  };

  let i = 1;
  while (i < args.length) {
    let flag = args[i++];
    let val = null;
    const eqIdx = flag.indexOf("=");
    if (eqIdx > 0) {
      val = flag.slice(eqIdx + 1);
      flag = flag.slice(0, eqIdx);
    }

    const nextVal = () => {
      if (val !== null) return val;
      if (i >= args.length) throw new Error(`Missing value for ${flag}`);
      return args[i++];
    };

    switch (flag) {
      case "--ir":
        opts.ir = nextVal();
        break;
      case "--root":
        opts.root = nextVal();
        break;
      case "--impl":
        opts.impl = nextVal();
        break;
      case "--seed": {
        const raw = nextVal();
        if (!/^\d+$/.test(raw)) throw new Error(`Invalid --seed value: ${raw}`);
        opts.seedBigInt = BigInt(raw);
        opts.seedNumber = Number(opts.seedBigInt);
        break;
      }
      case "--cases": {
        const n = Number(nextVal());
        if (!Number.isInteger(n) || n < 0) throw new Error(`Invalid --cases value`);
        opts.cases = n;
        break;
      }
      case "--timeout-ms": {
        const n = Number(nextVal());
        if (!Number.isInteger(n) || n <= 0) throw new Error(`Invalid --timeout-ms value`);
        opts.timeoutMs = n;
        break;
      }
      case "--only":
        opts.only.add(nextVal());
        break;
      case "--result-fd": {
        const n = Number(nextVal());
        if (!Number.isInteger(n) || n < 0) throw new Error(`Invalid --result-fd value`);
        opts.resultFd = n;
        break;
      }
      case "--nonce":
        opts.nonce = nextVal();
        break;
      case "--max-per-fn":
        opts.maxPerFn = Number(nextVal());
        break;
      default:
        throw new Error(`Unknown flag: ${flag}`);
    }
  }

  return opts;
}

function writeResultLine(fd, payload) {
  const buf = Buffer.from(`${JSON.stringify(payload)}\n`, "utf8");
  let offset = 0;
  while (offset < buf.length) {
    offset += fs.writeSync(fd, buf, offset, buf.length - offset);
  }
  if (fd > 2) {
    fs.closeSync(fd);
  }
}

async function main() {
  const opts = parseArgs(process.argv);

  if (!opts.ir) {
    throw new Error("Missing required flag --ir <path>");
  }

  const irRaw = fs.readFileSync(opts.ir, "utf8");
  const ir = JSON.parse(irRaw);

  if (opts.command === "lint" || opts.command === "gaps") {
    const report = {
      runtime: makeRuntimeMeta(),
      contract: ir.module || "",
      command: opts.command,
      seed: opts.seedNumber,
      functions: [],
      laws: [],
      errors: [
        {
          code: "E_UNSUPPORTED",
          message: `The Node runtime does not implement '${opts.command}'; only 'verify' is supported.`,
          detail: { command: opts.command },
        },
      ],
      lint: null,
      gaps: null,
    };
    writeResultLine(opts.resultFd, { nonce: opts.nonce, report });
    return;
  }

  if (opts.command !== "verify") {
    throw new Error(`Unknown command: ${opts.command}`);
  }

  const report = await verifyContract({
    ir,
    root: path.resolve(opts.root),
    impl: opts.impl,
    seed: opts.seedBigInt,
    seedNumber: opts.seedNumber,
    cases: opts.cases,
    timeoutMs: opts.timeoutMs,
    only: opts.only.size > 0 ? opts.only : null,
    resultFd: opts.resultFd,
  });

  writeResultLine(opts.resultFd, { nonce: opts.nonce, report });
}

main().catch((err) => {
  process.stderr.write(`${err?.stack || err?.message || String(err)}\n`);
  process.exit(1);
});
