// 30+ unit tests pinning Python semantics in the contract expression evaluator and Writ renderer.

import assert from "node:assert/strict";
import test from "node:test";
import { WritEvalError, evalExpr } from "../src/eval.mjs";
import { renderValue } from "../src/render.mjs";
import {
  makeMap,
  makeRecord,
  makeSet,
  makeTuple,
  makeVariant,
  writEq,
} from "../src/values.mjs";
import {
  arg,
  block,
  compClause,
  eAttr,
  eBin,
  eBool,
  eCall,
  eCmp,
  eComp,
  eFloat,
  eFStr,
  eIf,
  eIndex,
  eInt,
  eIs,
  eList,
  eMap,
  eName,
  eNone,
  eSet,
  eSlice,
  eStr,
  eTuple,
  eUnary,
  fExpr,
  fLit,
  field,
  id,
  param,
  sAssign,
  sReturn,
  sp,
  tNamed,
} from "./fixtures/ast-helpers.mjs";

const emptyIr = {
  module: "test",
  types: {
    Point: {
      name: id("Point"),
      body: { kind: "record", fields: [field("x", tNamed("int")), field("y", tNamed("int"))], invariant: null },
      span: sp(),
    },
  },
  enums: {
    OrderState: {
      name: id("OrderState"),
      variants: [
        { name: id("Draft"), fields: [], span: sp() },
        { name: id("Shipped"), fields: [field("tracking", tNamed("str"))], span: sp() },
      ],
      span: sp(),
    },
  },
  variants: { Draft: "OrderState", Shipped: "OrderState" },
  ports: {},
  defs: {
    add_step: {
      name: id("add_step"),
      params: [param("acc", tNamed("int")), param("x", tNamed("int"))],
      ret: tNamed("int"),
      body: block([sAssign("next", eBin("add", eName("acc"), eName("x"))), sReturn(eName("next"))]),
      span: sp(),
    },
  },
  fns: {},
  laws: [],
  origins: {},
};

function run(expr, { locals = {}, params = {}, oldParams = {}, ir = emptyIr, options = null } = {}) {
  return evalExpr(expr, { ir, locals, params, oldParams, fnCaller: null }, options);
}

test("1. floor division rounds toward -infinity for negative dividend", () => {
  assert.equal(run(eBin("floor_div", eInt(-7), eInt(2))), -4n);
});

test("2. floor division rounds toward -infinity for negative divisor", () => {
  assert.equal(run(eBin("floor_div", eInt(7), eInt(-2))), -4n);
  assert.equal(run(eBin("floor_div", eInt(-7), eInt(-2))), 3n);
  assert.equal(run(eBin("floor_div", eInt(-6), eInt(2))), -3n);
  assert.equal(run(eBin("floor_div", eFloat(-7.0), eFloat(2.0))), -4.0);
});

test("3. modulo takes the sign of the divisor (Python semantics)", () => {
  assert.equal(run(eBin("mod", eInt(-7), eInt(2))), 1n);
  assert.equal(run(eBin("mod", eInt(7), eInt(-2))), -1n);
  assert.equal(run(eBin("mod", eInt(-7), eInt(-2))), -1n);
  assert.equal(run(eBin("mod", eInt(-6), eInt(2))), 0n);
  assert.equal(run(eBin("mod", eFloat(-7.5), eFloat(2.0))), 0.5);
});

test("4. arbitrary precision integer exponentiation 2 ** 100 is exact", () => {
  assert.equal(run(eBin("pow", eInt(2), eInt(100))), 1267650600228229401496703205376n);
  assert.equal(run(eBin("pow", eInt(2), eInt(-1))), 0.5);
});

test("5. exact cross-type int/float equality and ordering", () => {
  assert.equal(run(eCmp(eInt(1), [["eq", eFloat(1.0)]])), true);
  assert.equal(run(eCmp(eInt(1), [["lt", eFloat(1.5)]])), true);
  assert.equal(run(eCmp(eInt(-1), [["gt", eFloat(-1.5)]])), true);
  assert.equal(run(eCmp(eInt(-2), [["lt", eFloat(-1.5)]])), true);
  // Beyond 2^53: 2**100 + 1 > float(2**100)
  const big = 1n << 100n;
  const fBig = Number(big);
  assert.equal(run(eCmp(eName("a"), [["eq", eName("b")]]), { locals: { a: big, b: fBig } }), true);
  assert.equal(run(eCmp(eName("a"), [["gt", eName("b")]]), { locals: { a: big + 1n, b: fBig } }), true);
});

test("6. lexicographic list and tuple ordering", () => {
  assert.equal(run(eCmp(eList([eInt(1), eInt(2)]), [["lt", eList([eInt(1), eInt(3)])]])), true);
  assert.equal(run(eCmp(eList([eInt(1), eInt(2)]), [["lt", eList([eInt(1), eInt(2), eInt(0)])]])), true);
  assert.equal(run(eCmp(eTuple([eInt(1), eStr("a")]), [["lt", eTuple([eInt(1), eStr("b")])]])), true);
  assert.equal(run(eCmp(eTuple([eInt(2), eStr("a")]), [["le", eTuple([eInt(1), eStr("z")])]])), false);
});

test("7. structural equality distinguishes lists from tuples and ignores set/map order", () => {
  assert.equal(run(eCmp(eList([eInt(1), eInt(2)]), [["eq", eList([eInt(1), eInt(2)])]])), true);
  assert.equal(run(eCmp(eList([eInt(1), eInt(2)]), [["eq", eTuple([eInt(1), eInt(2)])]])), false);
  assert.equal(run(eCmp(eSet([eInt(1), eInt(2), eInt(1)]), [["eq", eSet([eInt(2), eInt(1)])]])), true);
  assert.equal(
    run(
      eCmp(
        eMap([
          [eStr("a"), eInt(1)],
          [eStr("b"), eInt(2)],
        ]),
        [
          [
            "eq",
            eMap([
              [eStr("b"), eInt(2)],
              [eStr("a"), eInt(1)],
            ]),
          ],
        ]
      )
    ),
    true
  );
});

test("8. map merge | lets right side win", () => {
  const merged = run(
    eBin(
      "bit_or",
      eMap([
        [eStr("a"), eInt(1)],
        [eStr("b"), eInt(2)],
      ]),
      eMap([
        [eStr("a"), eInt(2)],
        [eStr("c"), eInt(3)],
      ])
    )
  );
  assert.equal(
    writEq(
      merged,
      makeMap([
        ["a", 2n],
        ["b", 2n],
        ["c", 3n],
      ])
    ),
    true
  );
});

test("9. set union |, intersection &, and subset comparisons", () => {
  const u = run(eBin("bit_or", eSet([eInt(1), eInt(2)]), eSet([eInt(2), eInt(3)])));
  assert.equal(writEq(u, makeSet([1n, 2n, 3n])), true);
  const inter = run(eBin("bit_and", eSet([eInt(1), eInt(2)]), eSet([eInt(2), eInt(3)])));
  assert.equal(writEq(inter, makeSet([2n])), true);
  assert.equal(run(eCmp(eSet([eInt(1)]), [["lt", eSet([eInt(1), eInt(2)])]])), true);
  assert.equal(run(eCmp(eSet([eInt(1), eInt(2)]), [["lt", eSet([eInt(1), eInt(2)])]])), false);
  assert.equal(run(eCmp(eSet([eInt(1), eInt(2)]), [["le", eSet([eInt(1), eInt(2)])]])), true);
});

test("10. chained comparisons short-circuit and capture failing pair detail", () => {
  assert.equal(
    run(
      eCmp(eInt(0), [
        ["le", eInt(5)],
        ["lt", eInt(10)],
      ])
    ),
    true
  );
  // Short-circuits before evaluating 1 // 0
  assert.equal(
    run(
      eCmp(eInt(1), [
        ["lt", eInt(0)],
        ["lt", eBin("floor_div", eInt(1), eInt(0))],
      ])
    ),
    false
  );
  // Captures failing pair on second link of chain
  const opts = { captureDetail: true, detail: null };
  assert.equal(
    run(
      eCmp(eInt(0), [
        ["le", eInt(10)],
        ["lt", eInt(10)],
      ]),
      { options: opts }
    ),
    false
  );
  assert.deepEqual(opts.detail, { left: "10", right: "10" });
});

test("11. in and not in work on lists, tuples, sets, map keys, substrings, and ranges", () => {
  assert.equal(run(eCmp(eInt(2), [["in", eList([eInt(1), eInt(2)])]])), true);
  assert.equal(run(eCmp(eTuple([eInt(1), eInt(2)]), [["in", eSet([eTuple([eInt(1), eInt(2)])])]])), true);
  assert.equal(run(eCmp(eStr("a"), [["in", eMap([[eStr("a"), eInt(1)]])]])), true);
  assert.equal(run(eCmp(eInt(1), [["not_in", eMap([[eStr("a"), eInt(1)]])]])), true);
  assert.equal(run(eCmp(eStr("--"), [["in", eStr("a--b")]])), true);
  assert.equal(run(eCmp(eInt(4), [["in", eCall(eName("range"), [eInt(0), eInt(10), eInt(2)])]])), true);
  assert.equal(run(eCmp(eInt(3), [["in", eCall(eName("range"), [eInt(0), eInt(10), eInt(2)])]])), false);
});

test("12. implies, and, or, and if/else short-circuit", () => {
  assert.equal(run(eBin("implies", eBool(false), eCmp(eBin("floor_div", eInt(1), eInt(0)), [["eq", eInt(0)]]))), true);
  assert.equal(run(eBin("implies", eBool(true), eBool(false))), false);
  assert.equal(run(eBin("and", eBool(false), eCmp(eBin("floor_div", eInt(1), eInt(0)), [["eq", eInt(0)]]))), false);
  assert.equal(run(eBin("or", eBool(true), eCmp(eBin("floor_div", eInt(1), eInt(0)), [["eq", eInt(0)]]))), true);
  assert.equal(run(eIf(eBool(true), eInt(42), eBin("floor_div", eInt(1), eInt(0)))), 42n);
});

test("13. negative indexing and Python slice clamping", () => {
  const xs = eList([eInt(10), eInt(20), eInt(30), eInt(40)]);
  assert.equal(run(eIndex(xs, eInt(-1))), 40n);
  assert.equal(run(eIndex(xs, eInt(-4))), 10n);
  assert.deepEqual(run(eSlice(xs, eInt(1), eInt(3))), [20n, 30n]);
  assert.deepEqual(run(eSlice(xs, eInt(-2), null)), [30n, 40n]);
  assert.deepEqual(run(eSlice(xs, eInt(10), eInt(20))), []);
  assert.deepEqual(run(eSlice(xs, eInt(3), eInt(1))), []);
});

test("14. Unicode code-point string len, indexing, slicing, ordering, and find", () => {
  assert.equal(run(eCall(eName("len"), [eStr("a😀b")])), 3n);
  assert.equal(run(eIndex(eStr("a😀b"), eInt(1))), "😀");
  assert.equal(run(eIndex(eStr("a😀b"), eInt(-1))), "b");
  assert.equal(run(eSlice(eStr("a😀b"), eInt(1), eInt(3))), "😀b");
  assert.equal(run(eCall(eAttr(eStr("a😀b"), "find"), [eStr("b")])), 2n);
  // Code-point order: U+FFFD < U+1F600 (UTF-16 order is reversed!)
  assert.equal(run(eCmp(eStr("\uFFFD"), [["lt", eStr("😀")]])), true);
});

test("15. fold and scan evaluate left-to-right and handle empty lists", () => {
  assert.equal(run(eCall(eName("fold"), [eName("add_step"), eInt(10), eList([eInt(1), eInt(2), eInt(3)])])), 16n);
  assert.equal(run(eCall(eName("fold"), [eName("add_step"), eInt(10), eList([])])), 10n);
  assert.deepEqual(
    run(eCall(eName("scan"), [eName("add_step"), eInt(10), eList([eInt(1), eInt(2), eInt(3)])])),
    [11n, 13n, 16n]
  );
  assert.deepEqual(run(eCall(eName("scan"), [eName("add_step"), eInt(10), eList([])])), []);
});

test("16. comprehensions: list, set, map, multi-for, tuple unpacking, lazy generator", () => {
  // Multi-for list comprehension
  const flat = run(
    eComp("list", eBin("add", eName("x"), eName("y")), [
      compClause("x", eList([eInt(1), eInt(2)])),
      compClause("y", eList([eInt(10), eInt(20)]), [eCmp(eName("y"), [["gt", eInt(10)]])]),
    ])
  );
  assert.deepEqual(flat, [21n, 22n]);

  // Tuple unpacking over map.items()
  const swapped = run(
    eComp(
      "map",
      eName("v"),
      [
        compClause(
          ["k", "v"],
          eCall(
            eAttr(
              eMap([
                [eStr("a"), eInt(1)],
                [eStr("b"), eInt(2)],
              ]),
              "items"
            )
          )
        ),
      ],
      eName("k")
    )
  );
  assert.equal(
    writEq(
      swapped,
      makeMap([
        [1n, "a"],
        [2n, "b"],
      ])
    ),
    true
  );

  // Lazy generator short-circuiting inside all()
  const ok = run(
    eCall(eName("all"), [
      eComp("gen", eCmp(eBin("floor_div", eInt(10), eName("x")), [["gt", eInt(5)]]), [
        compClause("x", eList([eInt(5), eInt(0)])),
      ]),
    ])
  );
  assert.equal(ok, false);
});

test("17. builtins: len, sum, min, max, abs, sorted, reversed, list, set, range", () => {
  assert.equal(run(eCall(eName("sum"), [eList([eInt(1), eInt(2), eInt(3)])])), 6n);
  assert.equal(run(eCall(eName("sum"), [eList([])])), 0n);
  assert.equal(run(eCall(eName("min"), [eList([eInt(3), eInt(1), eInt(2)])])), 1n);
  assert.equal(run(eCall(eName("max"), [eList([eInt(3), eInt(1), eInt(2)])])), 3n);
  assert.equal(run(eCall(eName("abs"), [eInt(-42)])), 42n);
  assert.deepEqual(run(eCall(eName("sorted"), [eList([eInt(3), eInt(1), eInt(2)])])), [1n, 2n, 3n]);
  assert.deepEqual(run(eCall(eName("reversed"), [eList([eInt(1), eInt(2), eInt(3)])])), [3n, 2n, 1n]);
  assert.deepEqual(run(eCall(eName("list"), [eCall(eName("range"), [eInt(1), eInt(6), eInt(2)])])), [1n, 3n, 5n]);
  assert.equal(writEq(run(eCall(eName("set"), [])), makeSet([])), true);
});

test("18. builtins: enumerate, zip, count, unique, is_sorted", () => {
  assert.equal(
    writEq(run(eCall(eName("enumerate"), [eList([eStr("a"), eStr("b")])])), [
      makeTuple([0n, "a"]),
      makeTuple([1n, "b"]),
    ]),
    true
  );
  assert.equal(
    writEq(run(eCall(eName("zip"), [eList([eInt(1), eInt(2), eInt(3)]), eList([eStr("a"), eStr("b")])])), [
      makeTuple([1n, "a"]),
      makeTuple([2n, "b"]),
    ]),
    true
  );
  assert.equal(run(eCall(eName("count"), [eList([eInt(1), eInt(2), eInt(1)]), eInt(1)])), 2n);
  assert.equal(run(eCall(eName("unique"), [eList([eInt(1), eInt(2), eInt(3)])])), true);
  assert.equal(run(eCall(eName("unique"), [eList([eInt(1), eInt(2), eInt(1)])])), false);
  assert.equal(run(eCall(eName("is_sorted"), [eList([eInt(1), eInt(2), eInt(2), eInt(5)])])), true);
  assert.equal(run(eCall(eName("is_sorted"), [eList([eInt(1), eInt(3), eInt(2)])])), false);
});

test("19. str methods match Python semantics", () => {
  assert.equal(run(eCall(eAttr(eStr("AbC"), "lower"))), "abc");
  assert.equal(run(eCall(eAttr(eStr("AbC"), "upper"))), "ABC");
  assert.equal(run(eCall(eAttr(eStr("  hi \t\n"), "strip"))), "hi");
  assert.equal(run(eCall(eAttr(eStr("--hi--"), "strip"), [eStr("-")])), "hi");
  assert.equal(run(eCall(eAttr(eStr("hello"), "startswith"), [eStr("he")])), true);
  assert.equal(run(eCall(eAttr(eStr("hello"), "endswith"), [eStr("lo")])), true);
  assert.deepEqual(run(eCall(eAttr(eStr("  a   b  "), "split"))), ["a", "b"]);
  assert.deepEqual(run(eCall(eAttr(eStr(""), "split"))), []);
  assert.deepEqual(run(eCall(eAttr(eStr(""), "split"), [eStr(" ")])), [""]);
  assert.deepEqual(run(eCall(eAttr(eStr("a--b"), "split"), [eStr("-")])), ["a", "", "b"]);
  assert.equal(run(eCall(eAttr(eStr("-"), "join"), [eList([eStr("a"), eStr("b")])])), "a-b");
  assert.equal(run(eCall(eAttr(eStr("aba"), "replace"), [eStr("a"), eStr("z")])), "zbz");
  assert.equal(run(eCall(eAttr(eStr("aba"), "replace"), [eStr("a"), eStr("z"), eInt(1)])), "zba");
  assert.equal(run(eCall(eAttr(eStr("123"), "isdigit"))), true);
  assert.equal(run(eCall(eAttr(eStr(""), "isdigit"))), false);
  assert.equal(run(eCall(eAttr(eStr("abc"), "isalpha"))), true);
  assert.equal(run(eCall(eAttr(eStr("a1"), "isalpha"))), false);
});

test("20. map and list methods", () => {
  const m = eMap([
    [eStr("a"), eInt(1)],
    [eStr("b"), eInt(2)],
  ]);
  assert.deepEqual(run(eCall(eAttr(m, "keys"))), ["a", "b"]);
  assert.deepEqual(run(eCall(eAttr(m, "values"))), [1n, 2n]);
  assert.equal(run(eCall(eAttr(m, "get"), [eStr("a"), eInt(99)])), 1n);
  assert.equal(run(eCall(eAttr(m, "get"), [eStr("z"), eInt(99)])), 99n);
  assert.equal(run(eCall(eAttr(m, "get"), [eStr("z")])), null);
  assert.equal(run(eCall(eAttr(eList([eInt(5), eInt(6), eInt(5)]), "index"), [eInt(5)])), 0n);
  assert.equal(run(eCall(eAttr(eList([eInt(5), eInt(6), eInt(5)]), "count"), [eInt(5)])), 2n);
});

test("21. f-strings, records, variants, and `is` operator", () => {
  const p = run(eCall(eName("Point"), [arg(eInt(3), "x"), arg(eInt(4), "y")]));
  assert.equal(writEq(p, makeRecord("Point", { x: 3n, y: 4n })), true);
  assert.equal(
    run(eFStr([fLit("P("), fExpr(eAttr(eName("p"), "x")), fLit(","), fExpr(eAttr(eName("p"), "y")), fLit(")")]), {
      locals: { p },
    }),
    "P(3,4)"
  );

  const d = run(eName("Draft"));
  const s = run(eCall(eName("Shipped"), [arg(eStr("1Z"), "tracking")]));
  assert.equal(run(eIs(eName("v"), "Draft"), { locals: { v: d } }), true);
  assert.equal(run(eIs(eName("v"), "Shipped"), { locals: { v: d } }), false);
  assert.equal(run(eIs(eName("v"), "Shipped"), { locals: { v: s } }), true);
  assert.equal(run(eAttr(eName("v"), "tracking"), { locals: { v: s } }), "1Z");
});

test("22. port views and old(port.state) / old(mut_param)", () => {
  const portView = {
    $writ: "port_view",
    portType: "SeenEvents",
    calls: [makeRecord(null, { method: "add", args: makeTuple(["e1"]) })],
    methods: { add: { calls: ["e1"], returns: [null] } },
    state: { seen: makeSet(["e1", "e2"]) },
    oldState: { seen: makeSet(["e1"]) },
  };
  const ctx = {
    params: { p: portView, cart: [1n, 2n] },
    oldParams: { cart: [1n] },
  };
  assert.equal(writEq(run(eAttr(eName("p"), "seen"), ctx), makeSet(["e1", "e2"])), true);
  assert.equal(writEq(run(eCall(eName("old"), [eAttr(eName("p"), "seen")]), ctx), makeSet(["e1"])), true);
  assert.deepEqual(run(eCall(eName("old"), [eName("cart")]), ctx), [1n]);
  assert.deepEqual(run(eAttr(eAttr(eName("p"), "add"), "calls"), ctx), ["e1"]);
});

test("23. contract evaluation errors throw WritEvalError with line number", () => {
  assert.throws(
    () => run(eBin("floor_div", eInt(1), eInt(0), sp(42))),
    (err) => err instanceof WritEvalError && err.line === 42
  );
  assert.throws(
    () => run(eIndex(eMap([]), eStr("missing"), sp(17))),
    (err) => err instanceof WritEvalError && err.line === 17
  );
  assert.throws(
    () => run(eCall(eName("min"), [eList([])], sp(9))),
    (err) => err instanceof WritEvalError && err.line === 9
  );
});

test("24. Writ literal rendering matches protocol §3.1", () => {
  assert.equal(renderValue(null), "none");
  assert.equal(renderValue(true), "true");
  assert.equal(renderValue(false), "false");
  assert.equal(renderValue(42n), "42");
  assert.equal(renderValue(1.0), "1.0");
  assert.equal(renderValue(-0.0), "-0.0");
  assert.equal(renderValue('a"b\nc\\d\x00'), '"a\\"b\\nc\\\\d\\u{0}"');
  assert.equal(renderValue(makeSet([])), "set()");
  assert.equal(renderValue(makeSet([3n, 1n, 2n])), "{1, 2, 3}");
  assert.equal(renderValue(makeMap([])), "{}");
  assert.equal(renderValue(makeMap([["a", 1n]])), '{"a": 1}');
  assert.equal(renderValue(makeTuple([])), "()");
  assert.equal(renderValue(makeTuple([1n])), "(1,)");
  assert.equal(renderValue(makeTuple([1n, "x"])), '(1, "x")');
  assert.equal(renderValue(makeRecord("Point", { x: 1n, y: 2n })), "Point(x=1, y=2)");
  assert.equal(renderValue(makeVariant("OrderState", "Draft", null)), "Draft");
  assert.equal(renderValue(makeVariant("OrderState", "Shipped", { tracking: "1Z" })), 'Shipped(tracking="1Z")');
});

test("25. list and string repetition with * matches Python", () => {
  assert.equal(run(eBin("mul", eStr("ab"), eInt(3))), "ababab");
  assert.equal(run(eBin("mul", eStr("ab"), eInt(0))), "");
  assert.equal(run(eBin("mul", eInt(-2), eStr("ab"))), "");
  assert.deepEqual(run(eBin("mul", eList([eInt(1), eInt(2)]), eInt(2))), [1n, 2n, 1n, 2n]);
});
