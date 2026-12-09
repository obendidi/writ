// End-to-end verification tests: golden examples, ported seeded bugs, timing budget,
// determinism, shrinking, timeouts, ambient guards, ports, laws, and CLI protocol.

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { verifyContract } from "../src/verify.mjs";
import {
  eBin,
  eCall,
  eCmp,
  eInt,
  eName,
  eNone,
  field,
  id,
  param,
  sp,
  tNamed,
  tRefined,
} from "./fixtures/ast-helpers.mjs";

const TEST_DIR = path.dirname(fileURLToPath(import.meta.url));
const RUNTIME_DIR = path.resolve(TEST_DIR, "..");
const REPO_ROOT = path.resolve(RUNTIME_DIR, "../..");
const CLI_PATH = path.join(RUNTIME_DIR, "cli.mjs");
const BUGS_DIR = path.join(TEST_DIR, "bugs");

function loadExampleIr(name) {
  const realPath = path.join(REPO_ROOT, "examples", name, "contracts", `${name}.ir.json`);
  const fixturePath = path.join(TEST_DIR, "fixtures", `${name}.ir.json`);
  const irPath = fs.existsSync(realPath) ? realPath : fixturePath;
  return {
    irPath,
    usingRealSnapshot: fs.existsSync(realPath),
    ir: JSON.parse(fs.readFileSync(irPath, "utf8")),
    root: path.join(REPO_ROOT, "examples", name),
  };
}

function stripDurations(report) {
  return {
    ...report,
    functions: report.functions.map(({ duration_ms, ...rest }) => rest),
  };
}

function runCliFd3(args) {
  const res = spawnSync(process.execPath, [CLI_PATH, ...args], {
    stdio: ["ignore", "pipe", "pipe", "pipe"],
    encoding: "utf8",
  });
  return {
    status: res.status,
    stdout: res.stdout,
    stderr: res.stderr,
    fd3: res.output[3] || "",
  };
}

// ============================================================================
// 1. Golden Examples (seeds 0..4) & Timing Budget
// ============================================================================

test("acceptance runs against real committed IR snapshots", () => {
  for (const name of ["slug", "ledger", "rate_limit", "webhook"]) {
    const { usingRealSnapshot, irPath } = loadExampleIr(name);
    assert.equal(usingRealSnapshot, true, `expected real IR snapshot for ${name}, loaded ${irPath}`);
  }
});

test("golden example: slug/src/slug.ts passes with 0 violations at seeds 0..4", async () => {
  const { ir, root } = loadExampleIr("slug");
  for (let seed = 0; seed <= 4; seed++) {
    const report = await verifyContract({ ir, root, seed, seedNumber: seed, cases: 200 });
    assert.deepEqual(report.errors, []);
    assert.equal(report.functions.length, 1);
    assert.equal(report.functions[0].status, "pass", `seed ${seed}: ${JSON.stringify(report.functions[0].violations)}`);
    assert.equal(report.functions[0].violations.length, 0);
    assert.equal(report.laws.length, 1);
    assert.equal(report.laws[0].status, "pass", `seed ${seed} law: ${JSON.stringify(report.laws[0].violations)}`);
    assert.equal(report.laws[0].violations.length, 0);
  }
});

test("golden example: ledger/src/ledger.ts passes with 0 violations at seeds 0..4 and <5s for 200 cases", async () => {
  const { ir, root } = loadExampleIr("ledger");
  for (let seed = 0; seed <= 4; seed++) {
    const t0 = performance.now();
    const report = await verifyContract({ ir, root, seed, seedNumber: seed, cases: 200 });
    const elapsed = performance.now() - t0;
    assert.deepEqual(report.errors, []);
    assert.equal(report.functions.length, 1);
    assert.equal(report.functions[0].bound_to, "src/ledger.ts:applyBatch");
    assert.equal(report.functions[0].status, "pass", `seed ${seed}: ${JSON.stringify(report.functions[0].violations)}`);
    assert.equal(report.functions[0].violations.length, 0);
    assert.ok(elapsed < 5000, `ledger verify seed ${seed} took ${elapsed.toFixed(1)}ms (> 5000ms)`);
  }
});

test("golden example: rate_limit clean deep-copy impl passes with 0 violations at seeds 0..4", async () => {
  const { ir, root } = loadExampleIr("rate_limit");
  const cleanImpl = path.join(BUGS_DIR, "rate_limit_clean.ts");
  for (let seed = 0; seed <= 4; seed++) {
    const report = await verifyContract({ ir, root, impl: cleanImpl, seed, seedNumber: seed, cases: 200 });
    assert.deepEqual(report.errors, []);
    assert.equal(report.functions[0].status, "pass", `seed ${seed}: ${JSON.stringify(report.functions[0].violations)}`);
    assert.equal(report.functions[0].violations.length, 0);
  }
});

test("golden example: examples/rate_limit/src/rate_limit.ts status check", async () => {
  const { ir, root } = loadExampleIr("rate_limit");
  const report = await verifyContract({ ir, root, seed: 0, seedNumber: 0, cases: 200 });
  assert.deepEqual(report.errors, []);
  // If examples/rate_limit/src/rate_limit.ts shallow-copies `limiter.hits`, deep V_ALIASED catches
  // the shared inner hit arrays; all other checks (V_SHAPE, V_ENSURES, V_EXAMPLE, V_INPUT_MUTATED) pass.
  const nonAliasViolations = report.functions[0].violations.filter((v) => v.code !== "V_ALIASED");
  assert.deepEqual(nonAliasViolations, []);
});

test("golden example: webhook reference TS impl passes with 0 violations (source, model, audit ports)", async () => {
  const { ir, root } = loadExampleIr("webhook");
  const refImpl = path.join(BUGS_DIR, "webhook_ref.ts");
  for (let seed = 0; seed <= 4; seed++) {
    const report = await verifyContract({ ir, root, impl: refImpl, seed, seedNumber: seed, cases: 200 });
    assert.deepEqual(report.errors, []);
    assert.equal(report.functions[0].status, "pass", `seed ${seed}: ${JSON.stringify(report.functions[0].violations)}`);
    assert.equal(report.functions[0].violations.length, 0);
  }
});

// ============================================================================
// 2. TypeScript Ports of Seeded Python Bugs (matching expect.toml codes)
// ============================================================================

const SEEDED_BUG_CASES = [
  { example: "slug", file: "slug_drops_digits.ts", expectedCodes: ["V_EXAMPLE", "V_ENSURES"] },
  { example: "slug", file: "slug_keeps_unicode.ts", expectedCodes: ["V_SHAPE"] },
  { example: "slug", file: "slug_keeps_trailing_dash.ts", expectedCodes: ["V_ENSURES"] },
  { example: "ledger", file: "ledger_emits_before_failing.ts", expectedCodes: ["V_NOT_TRANSACTIONAL"] },
  { example: "ledger", file: "ledger_mutates_input.ts", expectedCodes: ["V_INPUT_MUTATED", "V_ALIASED"] },
  { example: "ledger", file: "ledger_rounds_fee_up.ts", expectedCodes: ["V_ENSURES", "V_EXAMPLE"] },
  { example: "ledger", file: "ledger_key_error_on_unknown.ts", expectedCodes: ["V_CRASH", "V_RAISE_EXPECTED"] },
  { example: "ledger", file: "ledger_reads_clock.ts", expectedCodes: ["V_AMBIENT", "V_ENSURES"] },
  { example: "rate_limit", file: "rate_limit_inclusive_window.ts", expectedCodes: ["V_ENSURES", "V_EXAMPLE"] },
  { example: "rate_limit", file: "rate_limit_mutates_hits.ts", expectedCodes: ["V_INPUT_MUTATED", "V_ALIASED"] },
  { example: "rate_limit", file: "rate_limit_records_denied_hits.ts", expectedCodes: ["V_ENSURES"] },
  { example: "webhook", file: "webhook_marks_seen_before_verifying.ts", expectedCodes: ["V_NOT_TRANSACTIONAL"] },
  { example: "webhook", file: "webhook_dedup_before_signature.ts", expectedCodes: ["V_ENSURES", "V_RAISE_EXPECTED"] },
  { example: "webhook", file: "webhook_refund_credits.ts", expectedCodes: ["V_ENSURES"] },
];

for (const tc of SEEDED_BUG_CASES) {
  test(`seeded bug caught: ${tc.file} -> one of [${tc.expectedCodes.join(", ")}]`, async () => {
    const { ir, root } = loadExampleIr(tc.example);
    const implPath = path.join(BUGS_DIR, tc.file);
    const report = await verifyContract({ ir, root, impl: implPath, seed: 42, seedNumber: 42, cases: 200 });
    assert.deepEqual(report.errors, []);
    const fnRep = report.functions[0];
    assert.equal(fnRep.status, "fail", `expected ${tc.file} to fail`);
    const foundCodes = fnRep.violations.map((v) => v.code);
    // At most one violation per code per function
    assert.equal(new Set(foundCodes).size, foundCodes.length, "duplicate violation codes reported");
    assert.ok(
      foundCodes.some((c) => tc.expectedCodes.includes(c)),
      `expected one of ${JSON.stringify(tc.expectedCodes)}, got ${JSON.stringify(foundCodes)}`
    );
  });
}

// ============================================================================
// 3. Determinism, Shrinking, Violation Rendering & Detail
// ============================================================================

test("same IR + implementation + seed produces identical report (excluding durations)", async () => {
  const { ir, root } = loadExampleIr("ledger");
  const impl = path.join(BUGS_DIR, "ledger_rounds_fee_up.ts");
  const r1 = await verifyContract({ ir, root, impl, seed: 12345n, seedNumber: 12345, cases: 100 });
  const r2 = await verifyContract({ ir, root, impl, seed: 12345n, seedNumber: 12345, cases: 100 });
  assert.deepEqual(stripDurations(r1), stripDurations(r2));

  // Verify failed comparison includes detail { left, right } and Writ call syntax
  const ensuresV = r1.functions[0].violations.find((v) => v.code === "V_ENSURES");
  assert.ok(ensuresV, "expected V_ENSURES violation");
  assert.ok(ensuresV.call.startsWith("apply_batch("), `unexpected call: ${ensuresV.call}`);
  assert.ok(ensuresV.detail && typeof ensuresV.detail.left === "string" && typeof ensuresV.detail.right === "string");
  assert.deepEqual(ensuresV.trace, []);
});

test("shrinking produces minimal counterexample on trailing dash bug", async () => {
  const { ir, root } = loadExampleIr("slug");
  const impl = path.join(BUGS_DIR, "slug_keeps_trailing_dash.ts");
  const report = await verifyContract({ ir, root, impl, seed: 0, seedNumber: 0, cases: 200 });
  const v = report.functions[0].violations.find((x) => x.code === "V_ENSURES");
  assert.ok(v, "expected V_ENSURES");
  // Minimal failing title for keeps_trailing_dash is 1 non-alphanumeric char (e.g. " " or "!")
  assert.ok(v.call.length <= 'slugify("ab")'.length + 4, `expected shrunk call, got: ${v.call}`);
});

// ============================================================================
// 4. Timeouts, Ambient Effects, Nondeterminism, Errors, mut/old, prev Source
// ============================================================================

function makeSyntheticIr(fns, extra = {}) {
  return {
    writ_ir: 1,
    module: "synth",
    source: { path: "contracts/synth.writ", sha256: "00" },
    binds: [{ lang: "typescript", path: "runtime_checks.ts", naming: "verbatim", span: sp() }],
    types: extra.types || {},
    enums: extra.enums || {},
    variants: extra.variants || {},
    ports: extra.ports || {},
    defs: extra.defs || {},
    fns,
    laws: extra.laws || [],
    origins: Object.fromEntries(Object.keys(fns).map((k) => [k, "synth"])),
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

test("V_TIMEOUT catches synchronous infinite loop and recovers for next function", async () => {
  const ir = makeSyntheticIr({
    infinite_loop: simpleFn("infinite_loop"),
    fast_ok: simpleFn("fast_ok", {
      ensures: [eCmp(eName("result"), [["eq", eBin("add", eName("x"), eInt(1))]])],
    }),
  });
  const report = await verifyContract({
    ir,
    root: BUGS_DIR,
    seed: 0,
    seedNumber: 0,
    cases: 20,
    timeoutMs: 120,
  });
  assert.deepEqual(report.errors, []);
  const loopRep = report.functions.find((f) => f.name === "infinite_loop");
  const okRep = report.functions.find((f) => f.name === "fast_ok");
  assert.equal(loopRep.status, "fail");
  assert.equal(loopRep.violations[0].code, "V_TIMEOUT");
  assert.equal(okRep.status, "pass");
});

test("V_AMBIENT catches clock, randomness, env, fs (ESM+CJS), child_process, and net", async () => {
  const ambientFns = [
    "touch_date_now",
    "touch_new_date",
    "touch_perf_now",
    "touch_math_random",
    "touch_env",
    "touch_fs_esm",
    "touch_fs_cjs",
    "touch_child_process",
    "touch_net",
  ];
  const fns = Object.fromEntries(ambientFns.map((n) => [n, simpleFn(n)]));
  const ir = makeSyntheticIr(fns);
  const report = await verifyContract({ ir, root: BUGS_DIR, seed: 0, seedNumber: 0, cases: 5 });
  assert.deepEqual(report.errors, []);
  for (const name of ambientFns) {
    const fnRep = report.functions.find((f) => f.name === name);
    assert.equal(fnRep.status, "fail", `${name} should fail`);
    assert.ok(
      fnRep.violations.some((v) => v.code === "V_AMBIENT"),
      `${name}: expected V_AMBIENT, got ${JSON.stringify(fnRep.violations.map((v) => v.code))}`
    );
  }
});

test("V_NONDETERMINISTIC, V_SHAPE, V_CRASH, V_UNDECLARED_RAISE, V_RAISE_UNEXPECTED, field error, mut+old, Clock prev, undefined->none", async () => {
  const ir = makeSyntheticIr(
    {
      nondet: simpleFn("nondet"),
      bad_shape_float: simpleFn("bad_shape_float"),
      throw_undeclared: simpleFn("throw_undeclared"),
      throw_plain_error: simpleFn("throw_plain_error"),
      throw_unexpected: simpleFn("throw_unexpected", {
        raises: [{ variant: id("BadInput"), when: eCmp(eInt(1), [["eq", eInt(2)]]), span: sp(5) }],
      }),
      throw_field_error: simpleFn("throw_field_error", {
        raises: [{ variant: id("TooSmall"), when: eCmp(eName("x"), [["lt", eInt(0)]]), span: sp(6) }],
        on_raise: [eCmp(eName("error"), [["eq", eCall(eName("TooSmall"), [eBin("sub", eInt(0), eName("x"))])]])],
        ensures: [eCmp(eName("result"), [["eq", eName("x")]])],
      }),
      push_mut: simpleFn("push_mut", {
        params: [param("items", tNamed("list", [tNamed("int")]), true), param("v", tNamed("int"))],
        ensures: [
          eCmp(eName("items"), [["eq", eBin("add", eCall(eName("old"), [eName("items")]), { id: 99, span: sp(), e: "list", items: [eName("v")] })]]),
          eCmp(eName("result"), [["eq", eCall(eName("len"), [eName("items")])]]),
        ],
      }),
      elapsed_monotonic: simpleFn("elapsed_monotonic", {
        params: [param("clock", tNamed("Clock"))],
        effects: [id("clock")],
        ensures: [eCmp(eName("result"), [["ge", eInt(0)]])],
      }),
      return_undefined: simpleFn("return_undefined", {
        params: [],
        ret: null,
      }),
    },
    {
      enums: {
        TestErr: {
          name: id("TestErr"),
          variants: [
            { name: id("SecretError"), fields: [], span: sp() },
            { name: id("BadInput"), fields: [], span: sp() },
            { name: id("TooSmall"), fields: [field("missing", tNamed("int"))], span: sp() },
          ],
          span: sp(),
        },
      },
      variants: { SecretError: "TestErr", BadInput: "TestErr", TooSmall: "TestErr" },
      ports: {
        Clock: {
          name: id("Clock"),
          audit: false,
          state: [],
          methods: [
            {
              name: id("now"),
              params: [],
              ret: tRefined(
                tNamed("int"),
                eBin(
                  "and",
                  eCmp(eName("it"), [["ge", eInt(0)]]),
                  eBin("or", eCmp(eName("prev"), [["eq", eNone()]]), eCmp(eName("it"), [["ge", eName("prev")]]))
                )
              ),
              body: null,
              span: sp(),
            },
          ],
          span: sp(),
        },
      },
    }
  );

  const report = await verifyContract({ ir, root: BUGS_DIR, seed: 1, seedNumber: 1, cases: 40 });
  assert.deepEqual(report.errors, []);

  const byName = Object.fromEntries(report.functions.map((f) => [f.name, f]));
  assert.ok(byName.nondet.violations.some((v) => v.code === "V_NONDETERMINISTIC"));
  assert.ok(byName.bad_shape_float.violations.some((v) => v.code === "V_SHAPE"));
  assert.ok(byName.throw_undeclared.violations.some((v) => v.code === "V_UNDECLARED_RAISE"));
  assert.ok(byName.throw_plain_error.violations.some((v) => v.code === "V_CRASH"));
  assert.ok(byName.throw_unexpected.violations.some((v) => v.code === "V_RAISE_UNEXPECTED"));
  assert.equal(byName.throw_field_error.status, "pass", JSON.stringify(byName.throw_field_error.violations));
  assert.equal(byName.push_mut.status, "pass", JSON.stringify(byName.push_mut.violations));
  assert.equal(byName.elapsed_monotonic.status, "pass", JSON.stringify(byName.elapsed_monotonic.violations));
  assert.equal(byName.return_undefined.status, "pass", JSON.stringify(byName.return_undefined.violations));
});

test("V_REQUIRES_UNSATISFIABLE, W_LAW_VACUOUS, E_EVAL, E_MISSING_FN, and E_IMPORT", async () => {
  // 1. V_REQUIRES_UNSATISFIABLE + W_LAW_VACUOUS + E_EVAL + E_MISSING_FN
  const ir = makeSyntheticIr(
    {
      fast_ok: simpleFn("fast_ok", {
        requires: [eCmp(eName("x"), [["gt", eInt(10)]]), eCmp(eName("x"), [["lt", eInt(5)]])],
      }),
      throw_unexpected: simpleFn("throw_unexpected", {
        raises: [{ variant: id("BadInput"), when: null, span: sp() }],
      }),
      touch_date_now: simpleFn("touch_date_now", {
        ensures: [eCmp(eBin("floor_div", eInt(1), eInt(0), sp(77)), [["eq", eInt(0)]], sp(77))],
      }),
      nonexistent_fn: simpleFn("nonexistent_fn"),
    },
    {
      enums: {
        TestErr: { name: id("TestErr"), variants: [{ name: id("BadInput"), fields: [], span: sp() }], span: sp() },
      },
      variants: { BadInput: "TestErr" },
      laws: [
        {
          name: id("always_raises_law"),
          binders: [param("x", tNamed("int"))],
          requires: [],
          body: eCmp(eCall(eName("throw_unexpected"), [eName("x")]), [["eq", eName("x")]]),
          span: sp(90),
        },
      ],
    }
  );
  const report = await verifyContract({ ir, root: BUGS_DIR, seed: 0, seedNumber: 0, cases: 20 });
  const byName = Object.fromEntries(report.functions.map((f) => [f.name, f]));
  assert.ok(byName.fast_ok.violations.some((v) => v.code === "V_REQUIRES_UNSATISFIABLE"));
  assert.equal(byName.touch_date_now.status, "error");
  assert.ok(report.errors.some((e) => e.code === "E_EVAL" && e.detail.line === 77));
  assert.equal(byName.nonexistent_fn.status, "error");
  assert.ok(report.errors.some((e) => e.code === "E_MISSING_FN"));
  assert.ok(report.laws[0].violations.some((v) => v.code === "W_LAW_VACUOUS"));

  // 2. E_IMPORT on missing file
  const importReport = await verifyContract({
    ir,
    root: BUGS_DIR,
    impl: path.join(BUGS_DIR, "does_not_exist.ts"),
    seed: 0,
    seedNumber: 0,
    cases: 5,
  });
  assert.ok(importReport.errors.some((e) => e.code === "E_IMPORT"));
});

// ============================================================================
// 5. CLI Protocol: fd 3, nonce, stdout isolation, .mjs impl, --only, E_UNSUPPORTED
// ============================================================================

test("CLI writes exactly one {nonce, report} line to fd 3, supports .mjs and --only, isolates stdout", () => {
  const { irPath, root } = loadExampleIr("slug");
  const nonce = "deadbeef01234567";
  const plainMjs = path.join(BUGS_DIR, "plain_slug.mjs");
  const res = runCliFd3([
    "verify",
    "--ir",
    irPath,
    "--root",
    root,
    "--impl",
    plainMjs,
    "--seed",
    "7",
    "--cases",
    "30",
    "--only",
    "slugify",
    "--result-fd",
    "3",
    "--nonce",
    nonce,
  ]);
  assert.equal(res.status, 0, `stderr: ${res.stderr}`);
  assert.equal(res.stdout, "", "nothing should be written to stdout");
  const lines = res.fd3.trimEnd().split("\n");
  assert.equal(lines.length, 1, "fd 3 must contain exactly one JSON line");
  const parsed = JSON.parse(lines[0]);
  assert.equal(parsed.nonce, nonce);
  assert.equal(parsed.report.contract, "slug");
  assert.equal(parsed.report.command, "verify");
  assert.equal(parsed.report.seed, 7);
  assert.equal(parsed.report.functions.length, 1);
  assert.equal(parsed.report.functions[0].status, "pass");
  assert.equal(parsed.report.laws.length, 0, "--only slugify should omit law");
});

test("CLI lint and gaps return valid report on fd 3 with E_UNSUPPORTED and exit 0", () => {
  const { irPath, root } = loadExampleIr("slug");
  for (const cmd of ["lint", "gaps"]) {
    const res = runCliFd3([
      cmd,
      "--ir",
      irPath,
      "--root",
      root,
      "--seed",
      "0",
      "--result-fd",
      "3",
      "--nonce",
      "cafebabe",
    ]);
    assert.equal(res.status, 0, `${cmd} stderr: ${res.stderr}`);
    const parsed = JSON.parse(res.fd3.trim());
    assert.equal(parsed.nonce, "cafebabe");
    assert.equal(parsed.report.command, cmd);
    assert.ok(parsed.report.errors.some((e) => e.code === "E_UNSUPPORTED"));
  }
});
