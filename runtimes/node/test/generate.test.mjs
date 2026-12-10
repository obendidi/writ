// Unit tests for fast-check generation: smart refinement bounds, alias pooling,
// example hints, prev-dependent source schedules, and deterministic generation.

import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import fc from "fast-check";
import { GENERATOR_CAPS, buildFnCaseArb, buildTypeArb, collectExampleHints } from "../src/generate.mjs";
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

test("integer generator reaches ±2^31, ±2^32, and ~2^53 magnitudes plus explicit near-2^53 bounds", () => {
  const samples = fc.sample(buildTypeArb(tNamed("int"), ledgerIr), { seed: 7, numRuns: 400 });
  assert.ok(samples.some((v) => v > 2_147_483_647n), "expected positive int > 2^31 - 1");
  assert.ok(samples.some((v) => v < -2_147_483_648n), "expected negative int < -2^31");
  assert.ok(samples.some((v) => v > 4_294_967_295n), "expected int > 2^32 - 1");
  assert.ok(samples.some((v) => v >= 2n ** 48n || v <= -(2n ** 48n)), "expected int reaching >= 2^48 magnitude");
  for (const v of samples) {
    assert.ok(v >= BigInt(GENERATOR_CAPS.INT_MIN) && v <= BigInt(GENERATOR_CAPS.INT_MAX));
  }

  // Explicit refinement near Number.MAX_SAFE_INTEGER still reaches 2^53 - 1
  const nearMaxTy = tRefined(tNamed("int"), eCmp(eName("it"), [["ge", eInt(2 ** 52)]]));
  const highSamples = fc.sample(buildTypeArb(nearMaxTy, ledgerIr), { seed: 3, numRuns: 60 });
  assert.ok(highSamples.every((v) => v >= BigInt(2 ** 52) && v <= BigInt(Number.MAX_SAFE_INTEGER)));
  assert.ok(highSamples.some((v) => v > BigInt(2 ** 52) + 1_000_000n), "expected spread above 2^52 up to 2^53 - 1");
});

test("string and collection generators produce a small share of long strings and large collections", () => {
  const strs = fc.sample(buildTypeArb(tNamed("str"), ledgerIr), { seed: 11, numRuns: 200 });
  const longStrs = strs.filter((s) => strLen(s) >= GENERATOR_CAPS.LONG_STR_MIN);
  assert.ok(longStrs.length >= 5, `expected at least 5 long strings (>=${GENERATOR_CAPS.LONG_STR_MIN} chars), got ${longStrs.length}`);
  assert.ok(strs.every((s) => strLen(s) <= GENERATOR_CAPS.LONG_STR_MAX));

  const lists = fc.sample(buildTypeArb(tNamed("list", [tNamed("int")]), ledgerIr), { seed: 11, numRuns: 200 });
  const largeLists = lists.filter((a) => a.length >= GENERATOR_CAPS.LARGE_COLLECTION_MIN);
  assert.ok(largeLists.length >= 5, `expected at least 5 large lists (>=${GENERATOR_CAPS.LARGE_COLLECTION_MIN}), got ${largeLists.length}`);
  assert.ok(lists.every((a) => a.length <= GENERATOR_CAPS.LARGE_COLLECTION_MAX));
});

test("anonymous pooling creates collisions between plain unrefined str params and map[str, int] keys", () => {
  const plainIr = {
    module: "plain",
    types: {},
    enums: {},
    variants: {},
    ports: {},
    defs: {},
    fns: {
      lookup: {
        name: id("lookup"),
        params: [param("table", tNamed("map", [tNamed("str"), tNamed("int")])), param("key", tNamed("str"))],
        ret: tNamed("int"),
        effects: [],
        requires: [],
        raises: [],
        ensures: [],
        on_raise: [],
        examples: [],
        span: sp(),
      },
    },
    laws: [],
    origins: { lookup: "plain" },
  };
  const arb = buildFnCaseArb(plainIr.fns.lookup, plainIr, new Map());
  const samples = fc.sample(arb, { seed: 5, numRuns: 100 });
  let hits = 0;
  for (const tc of samples) {
    const [table, key] = tc.nonPortArgs;
    if (table.entries.some(([k]) => k === key)) hits++;
  }
  assert.ok(hits >= 25, `expected >=25/100 map key collisions via anonymous str pooling, got ${hits}`);
});

test("error-region stratification reaches both happy path and every raises-when region of ledger", () => {
  const realLedgerIr = JSON.parse(
    fs.readFileSync(path.resolve(TEST_DIR, "../../../examples/ledger/contracts/ledger.ir.json"), "utf8")
  );
  const hints = collectExampleHints(realLedgerIr);
  const arb = buildFnCaseArb(realLedgerIr.fns.apply_batch, realLedgerIr, hints);
  const samples = fc.sample(arb, { seed: 0, numRuns: 100 });
  let nonEmptyKnownDistinct = 0;
  let hasUnknown = 0;
  let hasSelf = 0;
  for (const tc of samples) {
    const [bal, txs] = tc.nonPortArgs;
    const keys = new Set(bal.entries.map(([k]) => k));
    if (txs.some((t) => !keys.has(t.fields.src) || !keys.has(t.fields.dst))) hasUnknown++;
    else if (txs.some((t) => t.fields.src === t.fields.dst)) hasSelf++;
    else if (txs.length > 0) nonEmptyKnownDistinct++;
  }
  assert.ok(nonEmptyKnownDistinct >= 15, `expected >=15 non-empty known-distinct batches, got ${nonEmptyKnownDistinct}`);
  assert.ok(hasUnknown >= 10, `expected >=10 UnknownAccount batches, got ${hasUnknown}`);
  assert.ok(hasSelf >= 10, `expected >=10 SelfTransfer batches, got ${hasSelf}`);
});
