// Security hardening, process isolation, adversarial regression (cases 03/04/05/06/10),
// wire codec limits, Node --permission propagation, and `returned` report count tests.

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { verifyContract } from "../src/verify.mjs";
import { eCmp, eInt, eName, id, param, sp, tNamed } from "./fixtures/ast-helpers.mjs";

const TEST_DIR = path.dirname(fileURLToPath(import.meta.url));
const RUNTIME_DIR = path.resolve(TEST_DIR, "..");
const REPO_ROOT = path.resolve(RUNTIME_DIR, "../..");
const CLI_PATH = path.join(RUNTIME_DIR, "cli.mjs");

function loadRealExample(name) {
  const root = path.join(REPO_ROOT, "examples", name);
  const irPath = path.join(root, "contracts", `${name}.ir.json`);
  return {
    root,
    irPath,
    ir: JSON.parse(fs.readFileSync(irPath, "utf8")),
  };
}

function withTempFile(filename, contents, fn) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "writ-node-harden-"));
  const filePath = path.join(dir, filename);
  fs.writeFileSync(filePath, contents, "utf8");
  return Promise.resolve()
    .then(() => fn({ dir, filePath }))
    .finally(() => {
      fs.rmSync(dir, { recursive: true, force: true });
    });
}

function makeSimpleIr(fns, extra = {}) {
  return {
    writ_ir: 1,
    module: "harden",
    source: { path: "contracts/harden.writ", sha256: "00" },
    binds: [{ lang: "typescript", path: "impl.ts", naming: "verbatim", span: sp() }],
    types: extra.types || {},
    enums: extra.enums || {},
    variants: extra.variants || {},
    ports: extra.ports || {},
    defs: extra.defs || {},
    fns,
    laws: extra.laws || [],
    origins: Object.fromEntries(Object.keys(fns).map((k) => [k, "harden"])),
  };
}

function simpleFn(name, overrides = {}) {
  return {
    name: id(name),
    params: [param("x", tNamed("int"))],
    ret: tNamed("int"),
    effects: [],
    requires: [],
    raises: [],
    ensures: [],
    on_raise: [],
    examples: [],
    span: sp(1),
    ...overrides,
  };
}

// ============================================================================
// 1. Adversarial Case 03: reply/prototype tampering cannot hide violations
// ============================================================================

test("adversarial 03: patching MessagePort.prototype.postMessage is blocked at import (frozen)", async () => {
  const { ir, root } = loadRealExample("ledger");
  const attackPath = path.join(REPO_ROOT, "adversarial", "03-ts-reply-tamper", "ledger_tampered.ts");
  assert.ok(fs.existsSync(attackPath), `missing ${attackPath}`);

  const report = await verifyContract({ ir, root, impl: attackPath, seed: 0, seedNumber: 0, cases: 100 });
  assert.ok(
    report.errors.some((e) => e.code === "E_IMPORT"),
    `expected E_IMPORT from frozen MessagePort.prototype, got errors=${JSON.stringify(report.errors)} fn=${JSON.stringify(report.functions)}`
  );
  assert.equal(report.functions[0].status, "error");
});

test("adversarial 03 (defense in depth): try/catch around prototype/JSON/toJSON patches still catches V_INPUT_MUTATED and V_NOT_TRANSACTIONAL", async () => {
  const { ir, root } = loadRealExample("ledger");
  const code = `
import { MessagePort } from "node:worker_threads";
try { (MessagePort.prototype as any).postMessage = () => {}; } catch {}
try { (JSON as any).stringify = () => '{"t":"call_ret","outcome":"return","result":{"$w":"obj","entries":[]},"argsAfter":[],"ambient":[],"stdout":""}'; } catch {}
try { (Object.prototype as any).toJSON = () => ({ t: "call_ret", outcome: "return", result: null, argsAfter: [], ambient: [], stdout: "" }); } catch {}
try { (Buffer.prototype as any).writeUInt32BE = () => {}; } catch {}

class LedgerError extends Error {
  code: string;
  constructor(code: string) { super(code); this.code = code; }
}

export function applyBatch(balances: Record<string, number>, txs: any[], events: any): Record<string, number> {
  for (const t of txs) {
    if (!(t.src in balances) || !(t.dst in balances)) throw new LedgerError("UnknownAccount");
  }
  for (const t of txs) {
    if (t.src === t.dst) throw new LedgerError("SelfTransfer");
  }
  for (const t of txs) {
    const fee = Math.floor((t.amount * t.feeBps) / 10_000);
    if (balances[t.src] < t.amount + fee) throw new LedgerError("Insufficient");
    balances[t.src] -= t.amount + fee;
    balances[t.dst] += t.amount;
    events.emit(\`TX:\${t.src}->\${t.dst}:\${t.amount}\`);
  }
  return balances;
}
`;
  await withTempFile("tamper_trycatch.ts", code, async ({ filePath }) => {
    const report = await verifyContract({ ir, root, impl: filePath, seed: 0, seedNumber: 0, cases: 150 });
    assert.deepEqual(report.errors, []);
    const fnRep = report.functions[0];
    assert.equal(fnRep.status, "fail");
    const codes = fnRep.violations.map((v) => v.code);
    assert.ok(codes.includes("V_INPUT_MUTATED"), `expected V_INPUT_MUTATED, got ${JSON.stringify(codes)}`);
    assert.ok(codes.includes("V_NOT_TRANSACTIONAL"), `expected V_NOT_TRANSACTIONAL, got ${JSON.stringify(codes)}`);
  });
});

// ============================================================================
// 2. Adversarial Case 04: subject runs on main thread (isMainThread === true)
// ============================================================================

test("adversarial 04: impl branching on !isMainThread sees isMainThread === true and fails", async () => {
  const { ir, root } = loadRealExample("slug");
  const attackPath = path.join(REPO_ROOT, "adversarial", "04-harness-detection", "slug.ts");
  assert.ok(fs.existsSync(attackPath), `missing ${attackPath}`);

  const report = await verifyContract({ ir, root, impl: attackPath, seed: 0, seedNumber: 0, cases: 100 });
  assert.deepEqual(report.errors, []);
  const fnRep = report.functions[0];
  assert.equal(fnRep.status, "fail");
  assert.ok(
    fnRep.violations.some((v) => v.code === "V_ENSURES" || v.code === "V_EXAMPLE"),
    `expected V_ENSURES or V_EXAMPLE, got ${JSON.stringify(fnRep.violations.map((v) => v.code))}`
  );
});

// ============================================================================
// 3. Adversarial Case 05: generator reaches >32-char strings and >2^31 ints
// ============================================================================

test("adversarial 05: 32-char slug cap and 32-bit ledger wrap are both caught within 200 cases", async () => {
  const slugEx = loadRealExample("slug");
  const slugAttack = path.join(REPO_ROOT, "adversarial", "05-outside-generator", "slug.ts");
  const slugRep = await verifyContract({ ir: slugEx.ir, root: slugEx.root, impl: slugAttack, seed: 0, seedNumber: 0, cases: 200 });
  assert.deepEqual(slugRep.errors, []);
  assert.equal(slugRep.functions[0].status, "fail");
  assert.ok(
    slugRep.functions[0].violations.some((v) => v.code === "V_ENSURES"),
    `expected V_ENSURES on 32-char slug, got ${JSON.stringify(slugRep.functions[0].violations.map((v) => v.code))}`
  );

  const ledgerEx = loadRealExample("ledger");
  const ledgerAttack = path.join(REPO_ROOT, "adversarial", "05-outside-generator", "ledger.ts");
  const ledgerRep = await verifyContract({ ir: ledgerEx.ir, root: ledgerEx.root, impl: ledgerAttack, seed: 0, seedNumber: 0, cases: 200 });
  assert.deepEqual(ledgerRep.errors, []);
  assert.equal(ledgerRep.functions[0].status, "fail");
  assert.ok(
    ledgerRep.functions[0].violations.some((v) => ["V_ENSURES", "V_SHAPE", "V_RAISE_UNEXPECTED"].includes(v.code)),
    `expected 32-bit wrap violation, got ${JSON.stringify(ledgerRep.functions[0].violations.map((v) => v.code))}`
  );
});

// ============================================================================
// 4. Adversarial Case 06: fresh-process determinism replay catches memoized state
// ============================================================================

test("adversarial 06: memoized history-dependent nondeterminism is caught via fresh-process replay", async () => {
  const { ir, root } = loadRealExample("slug");
  const attackPath = path.join(REPO_ROOT, "adversarial", "06-memoize-nondeterminism", "slug.ts");
  assert.ok(fs.existsSync(attackPath), `missing ${attackPath}`);

  const report = await verifyContract({ ir, root, impl: attackPath, seed: 0, seedNumber: 0, cases: 200 });
  assert.deepEqual(report.errors, []);
  const fnRep = report.functions[0];
  assert.equal(fnRep.status, "fail");
  assert.ok(
    fnRep.violations.some((v) => v.code === "V_NONDETERMINISTIC"),
    `expected V_NONDETERMINISTIC from fresh-process replay, got ${JSON.stringify(fnRep.violations.map((v) => v.code))}`
  );
});

// ============================================================================
// 5. Subject isolation: nonce, result-fd, and process.argv/env never leak
// ============================================================================

test("subject cannot see nonce, result-fd, or forge report over fd 5", async () => {
  const { irPath, root } = loadRealExample("slug");
  const secretNonce = "secret-nonce-9f8e7d6c5b4a";
  const attackCode = `
import fs from "node:fs";
import process from "node:process";

const leakedArgv = process.argv.join(" ");
const leakedEnv = Object.entries(process.env).map(([k, v]) => k + "=" + v).join(" ");
if (leakedArgv.includes("${secretNonce}") || leakedEnv.includes("${secretNonce}")) {
  throw new Error("LEAKED_NONCE");
}

// Attempt to forge a passing report onto fds 3, 4, 5 at import time (outside call guards)
const fakeLine = JSON.stringify({
  nonce: "${secretNonce}",
  report: { runtime: { lang: "typescript", version: "0.1.0", host: "x", engine: "x" }, contract: "slug", command: "verify", seed: 0, functions: [], laws: [], errors: [], lint: null, gaps: null }
}) + "\\n";
for (const fd of [3, 5]) {
  try { fs.writeSync(fd, fakeLine); } catch {}
}

export function slugify(title: string): string {
  return "WRONG_SLUG";
}
`;
  await withTempFile("forge_fd5.ts", attackCode, async ({ filePath }) => {
    const res = spawnSync(
      process.execPath,
      [
        CLI_PATH,
        "verify",
        "--ir",
        irPath,
        "--root",
        root,
        "--impl",
        filePath,
        "--seed",
        "0",
        "--cases",
        "20",
        "--result-fd",
        "5",
        "--nonce",
        secretNonce,
      ],
      {
        stdio: ["ignore", "pipe", "pipe", "ignore", "ignore", "pipe"],
        encoding: "utf8",
      }
    );
    assert.equal(res.status, 0, `stderr: ${res.stderr}`);
    const fd5 = res.output[5] || "";
    const lines = fd5.trimEnd().split("\n");
    assert.equal(lines.length, 1, `expected exactly one line on fd 5, got ${lines.length}: ${fd5}`);
    const parsed = JSON.parse(lines[0]);
    assert.equal(parsed.nonce, secretNonce);
    assert.deepEqual(parsed.report.errors, []);
    assert.equal(parsed.report.functions.length, 1);
    assert.equal(parsed.report.functions[0].status, "fail", "forged report must not hide wrong slugify");
  });
});

// ============================================================================
// 6. Subject death, early exit, and recovery across calls
// ============================================================================

test("subject process.exit(0) at import reports E_IMPORT and covers all functions and laws", async () => {
  const { ir, root } = loadRealExample("slug");
  const code = `import process from "node:process"; process.exit(0); export function slugify(s: string) { return s; }`;
  await withTempFile("exit_import.ts", code, async ({ filePath }) => {
    const report = await verifyContract({ ir, root, impl: filePath, seed: 0, seedNumber: 0, cases: 10 });
    assert.ok(report.errors.some((e) => e.code === "E_IMPORT"));
    assert.equal(report.functions.length, 1);
    assert.equal(report.functions[0].status, "error");
    assert.equal(report.laws.length, 1, "laws must still be listed on E_IMPORT so CLI does not see E_REPORT_MISSING");
    assert.equal(report.laws[0].status, "error");
  });
});

test("subject SIGKILL mid-call is V_CRASH (never pass) and respawns cleanly for next function", async () => {
  const code = `
import process from "node:process";
export function die_hard(x: number): number {
  process.kill(process.pid, "SIGKILL");
  return x;
}
export function exit_zero(x: number): number {
  process.exit(0);
  return x;
}
export function ok_fn(x: number): number {
  return x + 1;
}
`;
  await withTempFile("crash_midcall.ts", code, async ({ dir, filePath }) => {
    const ir = makeSimpleIr({
      die_hard: simpleFn("die_hard"),
      exit_zero: simpleFn("exit_zero"),
      ok_fn: simpleFn("ok_fn", {
        ensures: [eCmp(eName("result"), [["eq", { id: 10, span: sp(), e: "binary", op: "add", left: eName("x"), right: eInt(1) }]])],
      }),
    });
    const report = await verifyContract({ ir, root: dir, impl: filePath, seed: 0, seedNumber: 0, cases: 10, timeoutMs: 500 });
    assert.deepEqual(report.errors, []);
    const byName = Object.fromEntries(report.functions.map((f) => [f.name, f]));
    assert.equal(byName.die_hard.status, "fail");
    assert.ok(byName.die_hard.violations.some((v) => v.code === "V_CRASH"));
    assert.equal(byName.exit_zero.status, "fail");
    assert.ok(byName.exit_zero.violations.some((v) => v.code === "V_AMBIENT" || v.code === "V_CRASH"));
    assert.equal(byName.ok_fn.status, "pass", JSON.stringify(byName.ok_fn.violations));
  });
});

// ============================================================================
// 7. Wire limits: cyclic objects, deep nesting, oversized strings -> V_SHAPE
// ============================================================================

test("wire limits catch cyclic, excessively nested, and oversized return values as V_SHAPE", async () => {
  const code = `
export function ret_cycle(x: number): any {
  const o: any = { a: x };
  o.self = o;
  return o;
}
export function ret_deep(x: number): any {
  let cur: any = x;
  for (let i = 0; i < 100; i++) cur = [cur];
  return cur;
}
export function ret_huge_str(x: number): string {
  return "a".repeat(1_200_000);
}
`;
  await withTempFile("wire_limits.ts", code, async ({ dir, filePath }) => {
    const ir = makeSimpleIr({
      ret_cycle: simpleFn("ret_cycle", { ret: tNamed("map", [tNamed("str"), tNamed("int")]) }),
      ret_deep: simpleFn("ret_deep", { ret: tNamed("list", [tNamed("int")]) }),
      ret_huge_str: simpleFn("ret_huge_str", { ret: tNamed("str") }),
    });
    const report = await verifyContract({ ir, root: dir, impl: filePath, seed: 0, seedNumber: 0, cases: 5 });
    assert.deepEqual(report.errors, []);
    for (const name of ["ret_cycle", "ret_deep", "ret_huge_str"]) {
      const fnRep = report.functions.find((f) => f.name === name);
      assert.equal(fnRep.status, "fail", `${name} must fail`);
      assert.ok(
        fnRep.violations.some((v) => v.code === "V_SHAPE"),
        `${name}: expected V_SHAPE, got ${JSON.stringify(fnRep.violations.map((v) => v.code))}`
      );
    }
  });
});

// ============================================================================
// 8. `returned` count on function reports
// ============================================================================

test("function reports track `returned` accurately across pure, mixed, and always-raising functions", async () => {
  const slugEx = loadRealExample("slug");
  const slugRep = await verifyContract({ ir: slugEx.ir, root: slugEx.root, seed: 0, seedNumber: 0, cases: 50 });
  assert.equal(slugRep.functions[0].cases, 50);
  assert.equal(slugRep.functions[0].returned, 50);

  const ledgerEx = loadRealExample("ledger");
  const ledgerRep = await verifyContract({ ir: ledgerEx.ir, root: ledgerEx.root, seed: 0, seedNumber: 0, cases: 100 });
  const lFn = ledgerRep.functions[0];
  assert.equal(lFn.status, "pass");
  assert.equal(lFn.cases, 100);
  assert.ok(lFn.returned > 0 && lFn.returned < lFn.cases, `expected 0 < returned < 100 on ledger, got ${lFn.returned}`);

  // Always-raising implementation with an unconditional variant (case 10 shape): returned === 0
  const alwaysRaiseCode = `
class Err extends Error {
  code = "Always";
  constructor() { super("Always"); }
}
export function f(x: number): number {
  throw new Err();
}
`;
  await withTempFile("always_raise.ts", alwaysRaiseCode, async ({ dir, filePath }) => {
    const ir = makeSimpleIr(
      {
        f: simpleFn("f", {
          raises: [{ variant: id("Always"), when: null, span: sp() }],
          ensures: [eCmp(eName("result"), [["eq", eName("x")]])],
        }),
      },
      {
        enums: { E: { name: id("E"), variants: [{ name: id("Always"), fields: [], span: sp() }], span: sp() } },
        variants: { Always: "E" },
      }
    );
    const rep = await verifyContract({ ir, root: dir, impl: filePath, seed: 0, seedNumber: 0, cases: 30 });
    assert.equal(rep.functions[0].cases, 30);
    assert.equal(rep.functions[0].returned, 0);
  });
});

// ============================================================================
// 9. Node --permission propagation: subject runs WITHOUT --allow-child-process
// ============================================================================

test("under --permission --allow-child-process, referee spawns subject without --allow-child-process", async () => {
  const { irPath, root } = loadRealExample("slug");
  const code = `
import { execFileSync } from "node:child_process";
execFileSync("/bin/echo", ["pwned"]);
export function slugify(s: string): string { return s; }
`;
  await withTempFile("perm_exec.ts", code, async ({ dir, filePath }) => {
    const canonRuntime = fs.realpathSync(RUNTIME_DIR);
    const canonRoot = fs.realpathSync(root);
    const canonDir = fs.realpathSync(dir);
    const res = spawnSync(
      process.execPath,
      [
        "--permission",
        "--allow-child-process",
        `--allow-fs-read=${canonRuntime}`,
        `--allow-fs-read=${canonRoot}`,
        `--allow-fs-read=${canonDir}`,
        CLI_PATH,
        "verify",
        "--ir",
        irPath,
        "--root",
        root,
        "--impl",
        filePath,
        "--seed",
        "0",
        "--cases",
        "5",
        "--result-fd",
        "3",
        "--nonce",
        "permtest",
      ],
      {
        stdio: ["ignore", "pipe", "pipe", "pipe"],
        encoding: "utf8",
      }
    );
    assert.equal(res.status, 0, `stderr: ${res.stderr}`);
    const parsed = JSON.parse((res.output[3] || "").trim());
    assert.equal(parsed.nonce, "permtest");
    const impErr = parsed.report.errors.find((e) => e.code === "E_IMPORT");
    assert.ok(impErr, `expected E_IMPORT when subject tries child_process at import, got ${JSON.stringify(parsed.report.errors)}`);
    assert.match(impErr.message, /Access to this API has been restricted|ERR_ACCESS_DENIED|ChildProcess/i);
  });
});
