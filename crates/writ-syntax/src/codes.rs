//! Documentation of every diagnostic code, used by `writ explain`. One entry per code: `E_*`
//! contract and tool errors, `W_*` warnings, `V_*` verification failures.

/// One diagnostic code and its documentation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CodeDoc {
    pub code: &'static str,
    /// One line.
    pub summary: &'static str,
    /// A few sentences: what triggers it and how to fix it.
    pub detail: &'static str,
}

const fn doc(code: &'static str, summary: &'static str, detail: &'static str) -> CodeDoc {
    CodeDoc {
        code,
        summary,
        detail,
    }
}

/// Every code, grouped: syntax, project, names and types, clauses, runtime, seal, warnings,
/// verification.
pub const CODES: &[CodeDoc] = &[
    // ---- syntax ----
    doc(
        "E_SYNTAX",
        "The text does not match the Writ grammar.",
        "The message names what the parser expected and what it found at that position; the fix says which edit makes the line parse. Common causes: a missing `:` before a block, `=` where `==` was meant, a positional argument after a keyword argument, a generator that is not the sole argument of a call, or Python syntax Writ does not have (`&&`, `!`, `is not`, slice steps, single-element tuples).",
    ),
    doc(
        "E_TAB",
        "A tab character in indentation.",
        "Writ indents with exactly 4 spaces per level. Replace the tabs at the start of the line with spaces.",
    ),
    doc(
        "E_INDENT",
        "Indentation does not follow the 4-space block structure.",
        "Each block is indented exactly 4 spaces deeper than its header, indentation is a multiple of 4, a dedent returns to an enclosing level, and top-level items start at column 1. To continue a long expression on the next line, wrap it in parentheses; newlines inside brackets are ignored.",
    ),
    doc(
        "E_CHAR",
        "A character that cannot start any token.",
        "Identifiers use ASCII letters, digits, and `_`. Writ has no `;`, `$`, `@`, or backslash line continuations; put statements on separate lines and wrap long expressions in parentheses.",
    ),
    doc(
        "E_STRING",
        "A malformed string literal.",
        "Strings use double quotes and stay on one line. Supported escapes: \\n \\t \\r \\\" \\\\ and \\u{1F600}. In f-strings, `{expr}` interpolates one expression (no format specs); write `{{` and `}}` for literal braces.",
    ),
    doc(
        "E_NUMBER",
        "A malformed numeric literal.",
        "Integers are decimal digits with optional `_` between digits (`1_000`) and no leading zeros; floats have a digit on both sides of `.` (`0.25`). Hex, octal, binary, and exponents are not supported. `writ fmt` rewrites leading zeros, misplaced underscores, and `1.`.",
    ),
    doc(
        "E_HEADER",
        "The file does not start with `writ <module>`.",
        "Every contract starts with exactly one `writ <module>` line, where `<module>` is the file stem.",
    ),
    doc(
        "E_HEADER_ORDER",
        "`bind` or `use` lines after other lines.",
        "A contract is `writ <module>`, then `bind` lines, then `use` lines, then items in any order. `writ fmt` moves the lines into place.",
    ),
    doc(
        "E_CLAUSE_ORDER",
        "Clauses are out of order.",
        "Function clauses appear in the order effects, requires, raises, ensures, on raise, examples, and a record's `where` invariant is its last line. Move the block as the fix says, or run `writ fmt`, which reorders clauses.",
    ),
    doc(
        "E_CLAUSE_DUPLICATE",
        "A function has two blocks of the same clause.",
        "Each clause appears at most once per function. Merge the lines into one block; `writ fmt` does it.",
    ),
    doc(
        "E_RESERVED",
        "A reserved word used as a name.",
        "Keywords, the special names `it result error prev old`, builtin function and type names (for items), and the port view name `calls` cannot be declared. Record and variant field names are the exception: any identifier is allowed there, reserved words included (`state: str`, `e.type`, `Event(type=\"x\")`). Rename any other declaration as the fix suggests.",
    ),
    // ---- project ----
    doc(
        "E_CONFIG",
        "writ.toml is missing or invalid, or the contracts directory cannot be read.",
        "Run inside a project with a writ.toml (or pass `--root`). Its `[writ] contracts` names the directory of `.writ` files (default `contracts`); `[verify] cases` and `timeout_ms` are positive integers.",
    ),
    doc(
        "E_IO",
        "A contract file could not be read.",
        "Check the file's permissions and encoding (UTF-8).",
    ),
    doc(
        "E_MODULE_NAME",
        "The module name does not match the file name.",
        "`writ <module>` must equal the file stem, and the stem must be snake_case: `contracts/rate_limit.writ` starts with `writ rate_limit`.",
    ),
    doc(
        "E_USE",
        "A `use` line cannot be resolved.",
        "`use money.{Cents}` imports names declared in `contracts/money.writ`. The module must exist and check without errors; each name must be declared in that module (import a name from the module that declares it); only types, enums, ports, and defs can be imported. Importing an enum brings its variants.",
    ),
    doc(
        "E_USE_DEP",
        "An imported declaration depends on names that are not imported.",
        "When you import `Transfer` and its fields use `Account` from the same module, import `Account` too, so every declaration in the contract IR can be resolved. The fix lists the full `use` line.",
    ),
    doc(
        "E_IMPORT_CYCLE",
        "`use` imports form a cycle.",
        "Contract modules must import each other acyclically. Move the shared declarations into a new module that both import.",
    ),
    doc(
        "E_DUPLICATE_NAME",
        "Two declarations share a name.",
        "Names visible in one contract are unique: items, enum variants (across all visible enums, so `raises:` can name variants directly), and imports. Parameters, fields, binders, and def locals are unique within their declaration, and a parameter, binder, or local may not hide an item.",
    ),
    doc(
        "E_DUPLICATE_BIND",
        "Two `bind` lines for the same language.",
        "A contract binds at most one implementation file per language. Keep one line.",
    ),
    doc(
        "E_BIND_PATH",
        "A `bind` path leaves the project.",
        "Bind paths are relative to the directory holding writ.toml, use forward slashes, and contain no `..`.",
    ),
    // ---- names and types ----
    doc(
        "E_NAME_CASE",
        "A name does not follow the naming convention.",
        "Types, enums, and ports are UpperCamelCase; variants are UpperCamelCase or UPPER_SNAKE_CASE (so existing error codes like `UNKNOWN_COUPON` keep their spelling); modules, functions, defs, laws, fields, parameters, state variables, binders, and locals are snake_case. The fix gives the converted name.",
    ),
    doc(
        "E_UNKNOWN_NAME",
        "A name in an expression is not defined.",
        "Names resolve to comprehension variables, def parameters and locals, law binders, function parameters, defs, functions, records, variants, and builtins. The fix suggests the closest visible name. Writ spells booleans and none as `true`, `false`, `none`.",
    ),
    doc(
        "E_UNKNOWN_TYPE",
        "A type name is not defined.",
        "Builtin types are int, float, str, bool, none, list[T], set[T], map[K, V], (A, B), and T?. Other names must be declared with `type`, `enum`, or `port`, or imported with `use`. A variant is not a type; use its enum.",
    ),
    doc(
        "E_UNKNOWN_FIELD",
        "A field, method, or keyword does not exist on that value.",
        "Records have their declared fields, enum values the fields of their variants, call records `method` and `args`. Methods: str lower upper strip startswith endswith split join replace find isdigit isalpha; map keys values items get; list index count. Port constructors accept state variables and source methods.",
    ),
    doc(
        "E_UNKNOWN_VARIANT",
        "A variant name is not defined.",
        "`raises:` lines, `raises` examples, and `x is V` name variants of a visible enum. Declare the variant in an enum or import its enum.",
    ),
    doc(
        "E_MISSING_FIELD",
        "A constructor omits fields.",
        "Records and field-carrying variants are constructed with every field as a keyword argument: `Transfer(src=\"a\", dst=\"b\", amount=5, fee_bps=0)`.",
    ),
    doc(
        "E_TYPE",
        "An expression has the wrong type for its position.",
        "Expressions follow Python semantics on the Writ value model with static rules: `/` divides floats only (use `//` for ints); `|` is set union or map merge and `&` set intersection; `and`/`or`/`not`/`implies` take booleans; `+` concatenates str, list, and tuple values of one type; `==` compares values of compatible types; `x == none` needs an optional `x`; an optional value is used only after a guard narrows it (`x != none and ...`, `x != none implies ...`, or `... if x != none else ...`, where `x` may be a name, field, index, or call such as `m.get(k)`); generators are only the sole argument of all, any, sum, min, max, sorted, list, or set.",
    ),
    doc(
        "E_TYPE_ARGS",
        "A type has the wrong number of type arguments.",
        "`list[T]` and `set[T]` take one argument, `map[K, V]` two, every other type none.",
    ),
    doc(
        "E_UNHASHABLE",
        "A set element or map key type is not hashable.",
        "Set elements and map keys are int, float, str, bool, none, tuples of those, optional versions, or enums whose variants carry no fields. Key records by an id field instead.",
    ),
    doc(
        "E_RECURSIVE_TYPE",
        "A type refers to itself.",
        "Types, records, and enums cannot be recursive, directly or through other types. Flatten the structure or refer to nested values by id.",
    ),
    doc(
        "E_ARITY",
        "A call has the wrong number of arguments.",
        "Defs and builtins take exactly their parameters. A function call in an example or law passes every non-port parameter positionally; port parameters are omitted (the referee supplies fakes).",
    ),
    doc(
        "E_KEYWORD_ARG",
        "Keyword arguments used where they are not allowed, or repeated.",
        "Records, variants, and port constructors take keyword arguments only; defs, builtins, and methods take positional arguments only; function calls take keywords only for port parameters in examples.",
    ),
    // ---- clauses ----
    doc(
        "E_EFFECT_NOT_PORT",
        "`effects:` lists something that is not a port parameter.",
        "`effects: events, log` names the function's own port-typed parameters.",
    ),
    doc(
        "E_PORT_PARAM",
        "A port type is used outside a function parameter.",
        "Ports are capabilities passed to the implementation: they appear only as the whole type of a `fn` parameter, never in records, collections, optionals, defs, laws, state, or return types.",
    ),
    doc(
        "E_PORT_VIEW",
        "A port is used other than through its views.",
        "A port parameter `p` is read as `p.calls`, `p.<method>.calls`, `p.<method>.returns` (methods with `->`), and `p.<state>`. Calls are only meaningful after the call (`ensures:`, `on raise:`, `when`); `requires:` may read state. Contracts never call port methods themselves.",
    ),
    doc(
        "E_SPECIAL_NAME",
        "A special name is used outside its clause.",
        "`result` is available in `ensures:`, `error` in `on raise:` (when the function declares `raises:`), `it` in `where` refinements, and `prev` in the return refinement of a source port method.",
    ),
    doc(
        "E_OLD",
        "`old()` is misused.",
        "`old(x)` is the pre-call value of a `mut` parameter or of a model port's state (`old(p.state)`). It is available in `ensures:`, `on raise:`, and `when` conditions.",
    ),
    doc(
        "E_MUT",
        "`mut` is misused.",
        "`mut` marks a fn parameter of a list, set, map, or record type that the implementation may modify in place. Defs, port methods, ports, and immutable types take no `mut`.",
    ),
    doc(
        "E_DUPLICATE_RAISE",
        "A variant is listed twice in `raises:`.",
        "List each variant once; combine conditions with `or`: `Unknown when a or b`.",
    ),
    doc(
        "E_FN_CALL",
        "A function is called outside examples and laws.",
        "Functions are what the agent implements; clauses describe them directly. Call functions only in `examples:` and laws, and put logic shared by clauses in a `def`.",
    ),
    doc(
        "E_EXAMPLE",
        "An example is malformed.",
        "An example is a boolean expression that calls a function of this module (usually `f(...) == value`) or `f(...) raises Variant` with a variant from `f`'s `raises:`. Port parameters are omitted, or passed by keyword with a port constructor that sets state variables and scripts source methods: `seen=SeenEvents(seen={\"e1\"})`, `signatures=Signatures(valid=[true])`.",
    ),
    doc(
        "E_FOLD_STEP",
        "The step of `fold`/`scan` is not a two-parameter def.",
        "`fold(step, init, xs)` and `scan(step, init, xs)` name a `def step(acc: A, x: X) -> A` as their first argument.",
    ),
    doc(
        "E_DEF_RECURSION",
        "A def calls itself, directly or through other defs.",
        "Defs are evaluated by the referee and must terminate. Express repetition with comprehensions, `fold`, or `scan`.",
    ),
    doc(
        "E_MODEL_ASSIGN",
        "A model method body assigns something other than state.",
        "The body of a modeled port method assigns each of the port's `state` variables at most once, then optionally returns a value.",
    ),
    doc(
        "E_BODY",
        "A def or method body is not `assignments, then return`.",
        "A def body is `name = expr` lines followed by exactly one `return expr`. A model method returns a value only when it declares `-> T`, and then must.",
    ),
    // ---- runtime ----
    doc(
        "E_EVAL",
        "A contract expression failed to evaluate.",
        "Evaluating a contract line raised, for example `m[k]` with a missing key or division by zero. This is a contract bug, never blamed on the implementation: guard the expression (`k in m and m[k] > 0`) and re-seal.",
    ),
    doc(
        "E_IMPORT",
        "The implementation could not be imported.",
        "The runtime failed to load the bound implementation file. Fix the import error shown in the detail (syntax error, missing dependency, wrong bind path).",
    ),
    doc(
        "E_MISSING_FN",
        "The implementation lacks a contract function.",
        "The bound file does not define a function the contract declares (with `camelcase`, under its camelCase name). Add it.",
    ),
    doc(
        "E_RUNTIME",
        "The language runtime failed.",
        "The Python or Node runtime exited abnormally or wrote no report. The message carries its stderr tail.",
    ),
    doc(
        "E_RUNTIME_SETUP",
        "The language runtime could not be located or started.",
        "Install the runtime for the bound language and make sure the configured interpreter exists.",
    ),
    doc(
        "E_UNSUPPORTED",
        "The runtime does not support this command.",
        "`lint` and `gaps` run on the Python runtime only.",
    ),
    doc(
        "E_SANDBOX_REQUIRED",
        "A sandbox is required but unavailable.",
        "Verification in CI requires the OS sandbox. Install the platform sandbox tool or run where it is available.",
    ),
    doc(
        "E_SANDBOX_POLICY",
        "The sandbox policy is invalid.",
        "The directories granted to the sandboxed runtime must be absolute and must not include the filesystem root.",
    ),
    // ---- seal ----
    doc(
        "E_SEAL_CHANGED",
        "A sealed contract changed since it was sealed.",
        "Its bytes no longer match the hash in writ.lock. A human reviews the diff and runs `writ seal`.",
    ),
    doc(
        "E_SEAL_MISSING",
        "writ.lock lists a contract whose file is gone.",
        "Restore the file, or have a human re-seal to drop it from the lock.",
    ),
    doc(
        "E_SEAL_UNSEALED",
        "A contract is not sealed.",
        "The contract exists on disk but writ.lock does not list it. A human runs `writ seal`.",
    ),
    doc(
        "E_SEAL_SIGNATURE",
        "writ.lock's signature is missing or not trusted.",
        "The signature is absent, malformed, or not made by a key in allowed_signers. A human re-seals with an allowed key.",
    ),
    doc(
        "E_SEAL_NO_TTY",
        "`writ seal` ran without a human at a terminal.",
        "Sealing requires an interactive terminal; agents cannot seal.",
    ),
    doc(
        "E_SEAL_LOCK",
        "writ.lock is unreadable or malformed.",
        "The lock could not be parsed or has an unsupported format version. Re-seal to rewrite it.",
    ),
    doc(
        "E_SEAL_KEY",
        "No usable signing key.",
        "Configure an SSH signing key and signer principal for `writ seal`.",
    ),
    doc(
        "E_SEAL_TOOL",
        "`ssh-keygen` or `git` could not be run.",
        "Install the tool and make sure it is on PATH.",
    ),
    doc(
        "E_SEAL_IO",
        "A seal file could not be read or written.",
        "Check permissions on writ.lock and the contracts directory.",
    ),
    // ---- warnings ----
    doc(
        "W_BIND_MISSING",
        "The bound implementation file does not exist yet.",
        "The contract binds a file that is not on disk. Verification of that language fails until the file exists.",
    ),
    doc(
        "W_LAW_VACUOUS",
        "Every case of a law was discarded.",
        "Each generated case raised a declared error or failed the law's `requires:`, so the law checked nothing. Loosen its `requires:` or the generated types.",
    ),
    doc(
        "W_REQUIRES_RESTRICTIVE",
        "Few generated inputs satisfy `requires:`.",
        "Under 5% of generated inputs pass the preconditions, so verification sees few cases. Tighten the parameter types with refinements instead of filtering in `requires:`.",
    ),
    doc(
        "W_TIMEOUT_LARGE",
        "Calls timed out, but only on very large generated values.",
        "Every timeout came from a large-value case (integers near 2^31 to 2^64, strings of up to 120 characters, collections of up to 40 elements) while all normal-size cases finished, so a parameter is probably used as a size or a count; the warning names it and its value. Bound it in the contract, e.g. `n: int where it <= 10000` or `items: list[Item] where len(it) <= 1000`, or make the implementation handle large values. A timeout on a normal-size case is still `V_TIMEOUT`.",
    ),
    // ---- verification ----
    doc(
        "V_CRASH",
        "The implementation raised an undeclared exception.",
        "No uncaught exception other than declared errors may escape on any input that satisfies `requires` and refinements.",
    ),
    doc(
        "V_SHAPE",
        "The result does not have the declared type.",
        "The result must have the declared type and satisfy its refinements.",
    ),
    doc(
        "V_INPUT_MUTATED",
        "An argument changed during the call.",
        "Arguments are unchanged after the call, unless the parameter is `mut`.",
    ),
    doc(
        "V_NONDETERMINISTIC",
        "Same inputs gave different outcomes.",
        "Same inputs and port responses give the same result, error, and port calls.",
    ),
    doc(
        "V_EFFECT_UNDECLARED",
        "A port not listed in `effects` was touched.",
        "Only ports listed in `effects` may be touched. A method call on any other port parameter, including a source or model read, is a violation. A port parameter left out of `effects:` must not be touched at all.",
    ),
    doc(
        "V_AMBIENT",
        "The implementation touched ambient effects.",
        "No file, network, subprocess, environment, clock, or randomness access.",
    ),
    doc(
        "V_NOT_TRANSACTIONAL",
        "The function raised after making effects.",
        "When the function raises, no sink method of a non-audit port was called and every non-audit model port's state is unchanged. Source calls and state reads are allowed.",
    ),
    doc(
        "V_TIMEOUT",
        "A call exceeded the time budget.",
        "Each call finishes within the configured time budget (`[verify] timeout_ms`).",
    ),
    doc(
        "V_UNDECLARED_RAISE",
        "The implementation raised a code not in `raises:`.",
        "A raised value whose `code` is not a variant declared in `raises:` is a crash. Declare the variant or stop raising it.",
    ),
    doc(
        "V_REQUIRES_UNSATISFIABLE",
        "No generated input satisfied `requires:`.",
        "Generation found no input that satisfies the preconditions and refinements. Check them for contradictions.",
    ),
    doc(
        "V_ENSURES",
        "A postcondition does not hold.",
        "An `ensures:` line evaluated to false for the shown input; `detail` holds both sides of the failing comparison.",
    ),
    doc(
        "V_ON_RAISE",
        "An `on raise:` condition does not hold.",
        "When the function raised, an `on raise:` line evaluated to false.",
    ),
    doc(
        "V_EXAMPLE",
        "An example does not hold.",
        "A line of `examples:` evaluated to false, or did not raise the named variant.",
    ),
    doc(
        "V_RAISE_EXPECTED",
        "The function should have raised.",
        "A `when` condition held but the function did not raise one of those variants.",
    ),
    doc(
        "V_RAISE_UNEXPECTED",
        "The function raised when it should not have.",
        "No `when` condition held and every declared variant has a `when`, but the function raised.",
    ),
    doc(
        "V_LAW",
        "A law does not hold.",
        "The law's property evaluated to false for the shown generated values.",
    ),
];

/// The documentation of `code`, if it exists.
pub fn lookup(code: &str) -> Option<&'static CodeDoc> {
    CODES.iter().find(|c| c.code.eq_ignore_ascii_case(code))
}
