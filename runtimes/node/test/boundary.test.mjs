// Unit tests for TS/JS boundary conversions, camelcase naming, V_SHAPE, V_INPUT_MUTATED, V_ALIASED.

import assert from "node:assert/strict";
import test from "node:test";
import {
  collectMutableRefs,
  hasAliasedMutableRef,
  jsMatchesSnapshot,
  jsToWritChecked,
  snapshotJs,
  writToJs,
} from "../src/boundary.mjs";
import { makeMap, makeRecord, makeSet, makeTuple, makeVariant, writEq } from "../src/values.mjs";
import { eAttr, eCmp, eInt, eName, field, id, sp, tNamed, tOpt, tRefined, tTuple } from "./fixtures/ast-helpers.mjs";

const testIr = {
  module: "boundary_test",
  types: {
    Account: {
      name: id("Account"),
      body: { kind: "alias", ty: tRefined(tNamed("str"), eCmp(eName("it"), [["ne", { id: 1, span: sp(), e: "str", value: "" }]])) },
      span: sp(),
    },
    Transfer: {
      name: id("Transfer"),
      body: {
        kind: "record",
        fields: [
          field("src", tNamed("Account")),
          field("dst", tNamed("Account")),
          field("fee_bps", tRefined(tNamed("int"), eCmp(eName("it"), [["ge", eInt(0)]]))),
        ],
        invariant: eCmp(eAttr(eName("it"), "src"), [["ne", eAttr(eName("it"), "dst")]]),
      },
      span: sp(),
    },
  },
  enums: {
    Color: {
      name: id("Color"),
      variants: [
        { name: id("Red"), fields: [], span: sp() },
        { name: id("Blue"), fields: [], span: sp() },
      ],
      span: sp(),
    },
    OrderState: {
      name: id("OrderState"),
      variants: [
        { name: id("Draft"), fields: [], span: sp() },
        { name: id("Shipped"), fields: [field("tracking_code", tNamed("str"))], span: sp() },
      ],
      span: sp(),
    },
  },
  variants: { Red: "Color", Blue: "Color", Draft: "OrderState", Shipped: "OrderState" },
  ports: {},
  defs: {},
  fns: {},
  laws: [],
  origins: {},
};

const evalCtx = { ir: testIr, locals: {}, params: {}, oldParams: {}, fnCaller: null };

test("int <-> number rejects non-integer floats, NaN, Infinity, strings, booleans", () => {
  assert.equal(writToJs(42n, tNamed("int"), testIr, "verbatim"), 42);
  assert.deepEqual(jsToWritChecked(42, tNamed("int"), testIr, "verbatim", evalCtx), { ok: true, value: 42n });
  assert.equal(jsToWritChecked(1.5, tNamed("int"), testIr, "verbatim", evalCtx).ok, false);
  assert.equal(jsToWritChecked(NaN, tNamed("int"), testIr, "verbatim", evalCtx).ok, false);
  assert.equal(jsToWritChecked(Infinity, tNamed("int"), testIr, "verbatim", evalCtx).ok, false);
  assert.equal(jsToWritChecked("42", tNamed("int"), testIr, "verbatim", evalCtx).ok, false);
  assert.equal(jsToWritChecked(true, tNamed("int"), testIr, "verbatim", evalCtx).ok, false);
});

test("none and T? accept undefined as none on output", () => {
  assert.deepEqual(jsToWritChecked(undefined, null, testIr, "verbatim", evalCtx), { ok: true, value: null });
  assert.deepEqual(jsToWritChecked(null, tNamed("none"), testIr, "verbatim", evalCtx), { ok: true, value: null });
  assert.deepEqual(jsToWritChecked(undefined, tOpt(tNamed("int")), testIr, "verbatim", evalCtx), {
    ok: true,
    value: null,
  });
  assert.deepEqual(jsToWritChecked(7, tOpt(tNamed("int")), testIr, "verbatim", evalCtx), { ok: true, value: 7n });
});

test("str-keyed maps (including str aliases) map to plain objects; int-keyed maps map to Map", () => {
  const strMapTy = tNamed("map", [tNamed("Account"), tNamed("int")]);
  const wStrMap = makeMap([["a", 10n]]);
  const jsObj = writToJs(wStrMap, strMapTy, testIr, "verbatim");
  assert.deepEqual(jsObj, { a: 10 });
  const backStr = jsToWritChecked({ a: 10 }, strMapTy, testIr, "verbatim", evalCtx);
  assert.equal(backStr.ok, true);
  assert.equal(writEq(backStr.value, wStrMap), true);
  // Empty key violates Account refinement
  assert.equal(jsToWritChecked({ "": 10 }, strMapTy, testIr, "verbatim", evalCtx).ok, false);

  const intMapTy = tNamed("map", [tNamed("int"), tNamed("str")]);
  const wIntMap = makeMap([[1n, "one"]]);
  const jsMap = writToJs(wIntMap, intMapTy, testIr, "verbatim");
  assert.ok(jsMap instanceof Map);
  assert.equal(jsMap.get(1), "one");
  const backInt = jsToWritChecked(new Map([[1, "one"]]), intMapTy, testIr, "verbatim", evalCtx);
  assert.equal(backInt.ok, true);
  assert.equal(writEq(backInt.value, wIntMap), true);
  assert.equal(jsToWritChecked({ 1: "one" }, intMapTy, testIr, "verbatim", evalCtx).ok, false);
});

test("sets map to Set and tuples map to fixed-length arrays", () => {
  const setTy = tNamed("set", [tNamed("int")]);
  const jsSet = writToJs(makeSet([1n, 2n]), setTy, testIr, "verbatim");
  assert.ok(jsSet instanceof Set);
  assert.deepEqual([...jsSet], [1, 2]);
  assert.equal(jsToWritChecked([1, 2], setTy, testIr, "verbatim", evalCtx).ok, false);

  const tupTy = tTuple([tNamed("bool"), tNamed("str")]);
  assert.deepEqual(writToJs(makeTuple([true, "ok"]), tupTy, testIr, "verbatim"), [true, "ok"]);
  assert.equal(jsToWritChecked([true], tupTy, testIr, "verbatim", evalCtx).ok, false);
});

test("records map field names with camelcase and check record invariants", () => {
  const rec = makeRecord("Transfer", { src: "a", dst: "b", fee_bps: 30n });
  const jsCamel = writToJs(rec, tNamed("Transfer"), testIr, "camel");
  assert.deepEqual(jsCamel, { src: "a", dst: "b", feeBps: 30 });

  const checked = jsToWritChecked({ src: "a", dst: "b", feeBps: 30 }, tNamed("Transfer"), testIr, "camel", evalCtx);
  assert.equal(checked.ok, true);
  assert.equal(writEq(checked.value, rec), true);

  // Record invariant src != dst
  const invFail = jsToWritChecked({ src: "a", dst: "a", feeBps: 30 }, tNamed("Transfer"), testIr, "camel", evalCtx);
  assert.equal(invFail.ok, false);
});

test("enums: all-unit uses string; field-carrying uses tagged object with camelCase fields", () => {
  assert.equal(writToJs(makeVariant("Color", "Red", null), tNamed("Color"), testIr, "camel"), "Red");
  const cBack = jsToWritChecked("Blue", tNamed("Color"), testIr, "camel", evalCtx);
  assert.equal(cBack.ok, true);
  assert.equal(writEq(cBack.value, makeVariant("Color", "Blue", null)), true);

  assert.deepEqual(writToJs(makeVariant("OrderState", "Draft", null), tNamed("OrderState"), testIr, "camel"), {
    tag: "Draft",
  });
  assert.deepEqual(
    writToJs(makeVariant("OrderState", "Shipped", { tracking_code: "1Z" }), tNamed("OrderState"), testIr, "camel"),
    { tag: "Shipped", trackingCode: "1Z" }
  );
  const sBack = jsToWritChecked({ tag: "Shipped", trackingCode: "1Z" }, tNamed("OrderState"), testIr, "camel", evalCtx);
  assert.equal(sBack.ok, true);
  assert.equal(writEq(sBack.value, makeVariant("OrderState", "Shipped", { tracking_code: "1Z" })), true);
});

test("snapshotJs detects nested mutation and hasAliasedMutableRef detects shared objects", () => {
  const obj = { hits: { a: [1, 2] } };
  const snap = snapshotJs(obj);
  assert.equal(jsMatchesSnapshot(obj, snap), true);
  obj.hits.a.push(3);
  assert.equal(jsMatchesSnapshot(obj, snap), false);

  const list = [1, 2];
  const argRefs = collectMutableRefs({ a: list }, tNamed("map", [tNamed("str"), tNamed("list", [tNamed("int")])]), testIr, "verbatim");
  assert.equal(
    hasAliasedMutableRef(argRefs, [true, { a: list }], tTuple([tNamed("bool"), tNamed("map", [tNamed("str"), tNamed("list", [tNamed("int")])])]), testIr, "verbatim"),
    true
  );
  assert.equal(
    hasAliasedMutableRef(argRefs, [true, { a: [...list] }], tTuple([tNamed("bool"), tNamed("map", [tNamed("str"), tNamed("list", [tNamed("int")])])]), testIr, "verbatim"),
    false
  );
});
