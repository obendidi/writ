// Unit tests for fast-check generation: smart refinement bounds, alias pooling,
// example hints, prev-dependent source schedules, and deterministic generation.

import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import fc from "fast-check";
import { buildFnCaseArb, buildTypeArb, collectExampleHints } from "../src/generate.mjs";
import { isRecord, strLen, writEq } from "../src/values.mjs";
import {
  eBin,
  eCall,
  eCmp,
  eInt,
  eName,
  eNone,
  eSet,
  eStr,
  id,
  param,
  sp,
  tNamed,
  tRefined,
} from "./fixtures/ast-helpers.mjs";

const TEST_DIR = path.dirname(fileURLToPath(import.meta.url));
const ledgerIr = JSON.parse(fs.readFileSync(path.join(TEST_DIR, "fixtures", "ledger.ir.json"), "utf8"));
const webhookIr = JSON.parse(fs.readFileSync(path.join(TEST_DIR, "fixtures", "webhook.ir.json"), "utf8"));

test("smart bounds generate exact integer ranges without excessive filtering", () => {
  const ty = tRefined(
    tNamed("int"),
    eCmp(eInt(10), [
      ["le", eName("it")],
      ["le", eInt(20)],
    ])
  );
  const arb = buildTypeArb(ty, ledgerIr);
  const samples = fc.sample(arb, { seed: 42, numRuns: 50 });
  assert.equal(samples.length, 50);
  for (const v of samples) {
    assert.equal(typeof v, "bigint");
    assert.ok(v >= 10n && v <= 20n, `out of range: ${v}`);
  }
});

test("smart bounds generate exact string set membership and length constraints", () => {
  const kindTy = tNamed("EventKind");
  const kinds = fc.sample(buildTypeArb(kindTy, webhookIr), { seed: 7, numRuns: 40 });
  for (const k of kinds) {
    assert.ok(k === "charge.succeeded" || k === "charge.refunded", `unexpected EventKind: ${k}`);
  }
  assert.ok(kinds.includes("charge.succeeded") && kinds.includes("charge.refunded"));

  const acctTy = tNamed("Account");
  const accts = fc.sample(buildTypeArb(acctTy, ledgerIr), { seed: 7, numRuns: 40 });
  for (const a of accts) {
    const l = strLen(a);
    assert.ok(l >= 1 && l <= 6, `Account length out of bounds: ${a}`);
  }
});

test("per-case alias pooling produces account collisions across balances and txs in ledger", () => {
  const hints = collectExampleHints(ledgerIr);
  assert.ok(hints.get("Account")?.includes("a"));
  assert.ok(hints.get("Cents")?.includes(100n));

  const caseArb = buildFnCaseArb(ledgerIr.fns.apply_batch, ledgerIr, hints);
  const samples = fc.sample(caseArb, { seed: 1, numRuns: 100 });
  let knownMatches = 0;
  let totalTxs = 0;
  for (const tc of samples) {
    const [balances, txs] = tc.nonPortArgs;
    const keys = new Set(balances.entries.map(([k]) => k));
    for (const tx of txs) {
      assert.ok(isRecord(tx));
      totalTxs++;
      if (keys.has(tx.fields.src) && keys.has(tx.fields.dst)) {
        knownMatches++;
      }
    }
  }
  assert.ok(totalTxs > 50, `expected >50 generated txs, got ${totalTxs}`);
  assert.ok(
    knownMatches / totalTxs > 0.3,
    `expected >30% tx account collision rate via pooling, got ${knownMatches}/${totalTxs}`
  );
});

test("source port schedules respect prev monotonic refinement", () => {
  const clockIr = {
    module: "clock_test",
    types: {},
    enums: {},
    variants: {},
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
    defs: {},
    fns: {
      tick: {
        name: id("tick"),
        params: [param("clock", tNamed("Clock"))],
        ret: tNamed("int"),
        effects: [id("clock")],
        requires: [],
        raises: [],
        ensures: [],
        on_raise: [],
        examples: [],
        span: sp(),
      },
    },
    laws: [],
    origins: { Clock: "clock_test", tick: "clock_test" },
  };
  const arb = buildFnCaseArb(clockIr.fns.tick, clockIr, new Map());
  const samples = fc.sample(arb, { seed: 3, numRuns: 30 });
  for (const tc of samples) {
    const seq = tc.portConfigs.clock.sourceSchedules.now;
    assert.ok(seq.length >= 2);
    for (let i = 0; i < seq.length; i++) {
      assert.ok(seq[i] >= 0n);
      if (i > 0) assert.ok(seq[i] >= seq[i - 1], `non-monotonic schedule: ${seq}`);
    }
  }
});

test("generation is strictly deterministic for a fixed seed", () => {
  const hints = collectExampleHints(ledgerIr);
  const arb = buildFnCaseArb(ledgerIr.fns.apply_batch, ledgerIr, hints);
  const s1 = fc.sample(arb, { seed: 999, numRuns: 25 });
  const s2 = fc.sample(arb, { seed: 999, numRuns: 25 });
  assert.equal(s1.length, s2.length);
  for (let i = 0; i < s1.length; i++) {
    assert.equal(writEq(s1[i].nonPortArgs, s2[i].nonPortArgs), true);
  }
});
