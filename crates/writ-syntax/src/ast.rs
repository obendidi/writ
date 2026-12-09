//! Abstract syntax tree for `.writ` contract files.
//!
//! This module is the shared contract between the parser, the checker, the formatter, and the
//! JSON IR consumed by the Python and Node runtimes (`writ ir`). Changing a type or a serde
//! attribute here changes the IR wire format: update `docs/ir.md` and both runtimes together.

use serde::{Deserialize, Serialize};

/// Byte offsets plus 1-based line/column of the start, into the source file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Span {
    pub start: u32,
    pub end: u32,
    pub line: u32,
    pub col: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ident {
    pub name: String,
    pub span: Span,
}

/// One `.writ` file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct File {
    /// `writ <module>` header.
    pub module: Ident,
    /// `bind python "src/x.py"` lines, in source order.
    pub binds: Vec<Bind>,
    /// `use other.{A, B}` lines, in source order.
    pub uses: Vec<Use>,
    pub items: Vec<Item>,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BindLang {
    Python,
    Typescript,
    Writ,
}

/// How contract names map to implementation names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Naming {
    /// Function and field names are used exactly as written in the contract.
    #[default]
    Verbatim,
    /// `apply_batch` -> `applyBatch` for functions and record fields (TypeScript convention).
    Camel,
}

/// `bind <lang> "<path>" [camelcase]`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Bind {
    pub lang: BindLang,
    /// Path relative to the project root (the directory holding `writ.toml`).
    pub path: String,
    pub naming: Naming,
    pub span: Span,
}

/// `use <module>.{Name, Name}`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Use {
    pub module: Ident,
    pub names: Vec<Ident>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "item", rename_all = "snake_case")]
pub enum Item {
    Type(TypeDecl),
    Enum(EnumDecl),
    Port(PortDecl),
    Def(DefDecl),
    Fn(FnDecl),
    Law(LawDecl),
}

/// `type Name = <type>` or a record block `type Name:` + fields.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TypeDecl {
    pub name: Ident,
    pub body: TypeBody,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TypeBody {
    /// `type Cents = int where it >= 0`
    Alias { ty: TypeExpr },
    /// Record block. `invariant` is the optional trailing `where <expr>` line (uses `it`).
    Record {
        fields: Vec<Field>,
        invariant: Option<Expr>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Field {
    pub name: Ident,
    pub ty: TypeExpr,
    pub span: Span,
}

/// A type as written in source.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum TypeExpr {
    /// `int`, `str`, `list[T]`, `map[K, V]`, `set[T]`, or a user type name (args empty).
    Named {
        name: Ident,
        args: Vec<TypeExpr>,
        span: Span,
    },
    /// `(A, B)`
    Tuple { items: Vec<TypeExpr>, span: Span },
    /// `T?`
    Optional { inner: Box<TypeExpr>, span: Span },
    /// `T where <expr>`; the predicate refers to the value as `it`.
    Refined {
        base: Box<TypeExpr>,
        pred: Box<Expr>,
        span: Span,
    },
}

/// `enum Name:` + one variant per line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EnumDecl {
    pub name: Ident,
    pub variants: Vec<Variant>,
    pub span: Span,
}

/// `Draft` or `Submitted(by: UserId)`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Variant {
    pub name: Ident,
    pub fields: Vec<Field>,
    pub span: Span,
}

/// `port Name:` / `audit port Name:`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PortDecl {
    pub name: Ident,
    /// Audit ports are non-transactional: calls may happen even when the function raises.
    pub audit: bool,
    /// `state name: T [= init]` lines. Without `init`, the referee generates the initial value.
    pub state: Vec<StateVar>,
    pub methods: Vec<PortMethod>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StateVar {
    pub name: Ident,
    pub ty: TypeExpr,
    pub init: Option<Expr>,
    pub span: Span,
}

/// A port method.
///
/// - No `ret`, no `body`: a recorded sink.
/// - `ret`, no `body`: a source; the referee generates each return value from `ret` (refinements
///   may use `prev`, the previous value this method returned, or `none` on the first call).
/// - `body`: a modeled method; the body updates port `state` and may `return`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PortMethod {
    pub name: Ident,
    pub params: Vec<Param>,
    pub ret: Option<TypeExpr>,
    pub body: Option<Block>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Param {
    pub name: Ident,
    pub ty: TypeExpr,
    /// `mut name: T` — the implementation may mutate this argument; `old(name)` is the pre-call value.
    pub mutable: bool,
    pub span: Span,
}

/// Statements allowed in `def` and modeled port method bodies: assignments, then one optional
/// trailing `return`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "s", rename_all = "snake_case")]
pub enum Stmt {
    Assign {
        target: Ident,
        value: Expr,
        span: Span,
    },
    Return {
        value: Expr,
        span: Span,
    },
}

/// `def name(params) -> T:` + body. A pure helper evaluated by the referee; never implemented.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DefDecl {
    pub name: Ident,
    pub params: Vec<Param>,
    pub ret: TypeExpr,
    pub body: Block,
    pub span: Span,
}

/// `fn name(params) -> T:` + clauses. The function the agent must implement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FnDecl {
    pub name: Ident,
    pub params: Vec<Param>,
    /// `None` means the function returns `none`.
    pub ret: Option<TypeExpr>,
    /// Port parameters the function may call. Empty = pure.
    pub effects: Vec<Ident>,
    pub requires: Vec<Expr>,
    pub raises: Vec<RaiseClause>,
    pub ensures: Vec<Expr>,
    pub on_raise: Vec<Expr>,
    pub examples: Vec<Example>,
    pub span: Span,
}

/// `Variant [when <expr>]` inside `raises:`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RaiseClause {
    pub variant: Ident,
    pub when: Option<Expr>,
    pub span: Span,
}

/// One line of `examples:`: either a boolean expression (usually `f(...) == value`) or
/// `f(...) raises Variant`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Example {
    pub expr: Expr,
    pub raises: Option<Ident>,
    pub span: Span,
}

/// `law name:` / `forall a: T, b: U` / optional `requires:` / final property line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LawDecl {
    pub name: Ident,
    pub binders: Vec<Param>,
    pub requires: Vec<Expr>,
    pub body: Expr,
    pub span: Span,
}

/// Unique within one file; assigned by the parser in source order. The checker keys its
/// type side table on it.
pub type ExprId = u32;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Expr {
    pub id: ExprId,
    pub span: Span,
    #[serde(flatten)]
    pub kind: ExprKind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "e", rename_all = "snake_case")]
pub enum ExprKind {
    /// Decimal digits, underscores removed, optional leading `-` folded in by the parser only
    /// for literals. Arbitrary precision.
    Int {
        value: String,
    },
    Float {
        value: f64,
    },
    Str {
        value: String,
    },
    /// `f"TX:{t.src}"` — alternating literal text and expressions.
    FStr {
        parts: Vec<FPart>,
    },
    Bool {
        value: bool,
    },
    None,
    Name {
        name: String,
    },
    List {
        items: Vec<Expr>,
    },
    Set {
        items: Vec<Expr>,
    },
    Map {
        entries: Vec<MapEntry>,
    },
    Tuple {
        items: Vec<Expr>,
    },
    /// Function call, record constructor `Transfer(src="a")`, variant constructor
    /// `Shipped(tracking="x")`, builtin call, or port-state override in examples
    /// `SeenStore(seen={"e1"})`. The checker resolves which.
    Call {
        func: Box<Expr>,
        args: Vec<Arg>,
    },
    /// `x.field`, `events.calls`, `events.emit.calls`, `m.values` (when followed by a call).
    Attr {
        obj: Box<Expr>,
        name: Ident,
    },
    Index {
        obj: Box<Expr>,
        index: Box<Expr>,
    },
    Slice {
        obj: Box<Expr>,
        lo: Option<Box<Expr>>,
        hi: Option<Box<Expr>>,
    },
    Unary {
        op: UnaryOp,
        operand: Box<Expr>,
    },
    Binary {
        op: BinOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    /// Chained comparison: `a < b <= c` is `first = a, rest = [(Lt, b), (Le, c)]`.
    Compare {
        first: Box<Expr>,
        rest: Vec<(CmpOp, Expr)>,
    },
    IfElse {
        cond: Box<Expr>,
        then: Box<Expr>,
        otherwise: Box<Expr>,
    },
    /// `[elt for ...]`, `{elt for ...}`, `{key: value for ...}`, or a generator argument
    /// `all(elt for ...)`.
    Comp {
        kind: CompKind,
        elt: Box<Expr>,
        /// Only for `CompKind::Map`.
        value: Option<Box<Expr>>,
        clauses: Vec<CompClause>,
    },
    /// `x is Variant` — true when the enum value `x` has that variant.
    Is {
        operand: Box<Expr>,
        variant: Ident,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "p", rename_all = "snake_case")]
pub enum FPart {
    Lit { text: String },
    Expr { expr: Expr },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MapEntry {
    pub key: Expr,
    pub value: Expr,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Arg {
    /// `Some` for keyword arguments (`src="a"`).
    pub name: Option<Ident>,
    pub value: Expr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnaryOp {
    Not,
    Neg,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    /// `/` — floats only.
    Div,
    /// `//` — floor division (Python semantics).
    FloorDiv,
    /// `%` — Python semantics (result has the sign of the divisor).
    Mod,
    Pow,
    And,
    Or,
    Implies,
    /// `|` on sets (union).
    BitOr,
    /// `&` on sets (intersection).
    BitAnd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    In,
    NotIn,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompKind {
    List,
    Set,
    Map,
    Gen,
}

/// `for <target> in <iter> [if <cond>]*`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompClause {
    pub target: Target,
    pub iter: Expr,
    pub conds: Vec<Expr>,
}

/// Loop / binder target: a name or a flat tuple of names (`for k, v in m.items()`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "k", rename_all = "snake_case")]
pub enum Target {
    Name { name: Ident },
    Tuple { names: Vec<Ident> },
}
