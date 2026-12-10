//! Syntax trees for `.wr` implementations and the temporary `.writ` reader.
//!
//! Expression shape follows `docs/reference.md` §7. Statement forms are the
//! implementation language: Python-like control flow, assignment into locals,
//! and `raise`.

use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub struct Expr {
    pub line: u32,
    pub col: u32,
    pub kind: ExprKind,
}

impl Expr {
    pub(crate) fn new(line: u32, col: u32, kind: ExprKind) -> Self {
        Self { line, col, kind }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ExprKind {
    Int(i128),
    Float(f64),
    Str(String),
    FStr(Vec<FPart>),
    Bool(bool),
    None,
    Name(String),
    List(Vec<Expr>),
    Set(Vec<Expr>),
    Map(Vec<(Expr, Expr)>),
    Tuple(Vec<Expr>),
    Call {
        func: Box<Expr>,
        args: Vec<Arg>,
    },
    Attr {
        obj: Box<Expr>,
        name: String,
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
    Compare {
        first: Box<Expr>,
        rest: Vec<(CmpOp, Expr)>,
    },
    IfElse {
        cond: Box<Expr>,
        then_expr: Box<Expr>,
        else_expr: Box<Expr>,
    },
    Comp {
        kind: CompKind,
        elt: Box<Expr>,
        value: Option<Box<Expr>>,
        clauses: Vec<CompClause>,
    },
    Is {
        operand: Box<Expr>,
        variant: String,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum FPart {
    Lit(String),
    Expr(Expr),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Arg {
    pub name: Option<String>,
    pub value: Expr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    Not,
    Neg,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    FloorDiv,
    Mod,
    Pow,
    And,
    Or,
    Implies,
    BitOr,
    BitAnd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

impl fmt::Display for CmpOp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            CmpOp::Eq => "==",
            CmpOp::Ne => "!=",
            CmpOp::Lt => "<",
            CmpOp::Le => "<=",
            CmpOp::Gt => ">",
            CmpOp::Ge => ">=",
            CmpOp::In => "in",
            CmpOp::NotIn => "not in",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompKind {
    List,
    Set,
    Map,
    Gen,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CompClause {
    pub target: Target,
    pub iter: Expr,
    pub conds: Vec<Expr>,
}

/// Loop or comprehension target. Tuple targets are flat names (`for k, v in ...`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Name(String),
    Tuple(Vec<String>),
}

impl Target {
    pub(crate) fn names(&self) -> Vec<&str> {
        match self {
            Target::Name(n) => vec![n.as_str()],
            Target::Tuple(ns) => ns.iter().map(String::as_str).collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Stmt {
    Assign {
        target: Expr,
        value: Expr,
        line: u32,
        col: u32,
    },
    Expr {
        expr: Expr,
        line: u32,
        col: u32,
    },
    Return {
        value: Expr,
        line: u32,
        col: u32,
    },
    Raise {
        variant: String,
        args: Vec<Arg>,
        line: u32,
        col: u32,
    },
    If {
        arms: Vec<(Expr, Vec<Stmt>)>,
        else_body: Option<Vec<Stmt>>,
        line: u32,
        col: u32,
    },
    While {
        cond: Expr,
        body: Vec<Stmt>,
        line: u32,
        col: u32,
    },
    For {
        target: Target,
        iter: Expr,
        body: Vec<Stmt>,
        line: u32,
        col: u32,
    },
    Def {
        name: String,
        params: Vec<String>,
        body: Vec<Stmt>,
        line: u32,
        col: u32,
    },
}

pub(crate) fn stmt_pos(stmt: &Stmt) -> (u32, u32) {
    match stmt {
        Stmt::Assign { line, col, .. }
        | Stmt::Expr { line, col, .. }
        | Stmt::Return { line, col, .. }
        | Stmt::Raise { line, col, .. }
        | Stmt::If { line, col, .. }
        | Stmt::While { line, col, .. }
        | Stmt::For { line, col, .. }
        | Stmt::Def { line, col, .. } => (*line, *col),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WrFile {
    pub module: String,
    pub module_line: u32,
    pub defs: Vec<WrDef>,
    pub fns: Vec<WrFn>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WrDef {
    pub name: String,
    pub params: Vec<String>,
    pub body: Vec<Stmt>,
    pub line: u32,
    pub col: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WrFn {
    pub name: String,
    pub params: Vec<String>,
    pub body: Vec<Stmt>,
    pub line: u32,
    pub col: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Contract {
    pub module: String,
    pub module_line: u32,
    pub types: Vec<TypeDecl>,
    pub enums: Vec<EnumDecl>,
    pub ports: Vec<PortDecl>,
    pub defs: Vec<DefDecl>,
    pub fns: Vec<FnDecl>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TypeDecl {
    pub name: String,
    pub body: TypeBody,
    pub line: u32,
    pub col: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TypeBody {
    Alias(TypeExpr),
    Record {
        fields: Vec<Field>,
        invariant: Option<Expr>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    pub name: String,
    pub ty: TypeExpr,
    pub line: u32,
    pub col: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TypeExpr {
    Named {
        name: String,
        args: Vec<TypeExpr>,
    },
    Tuple(Vec<TypeExpr>),
    Optional(Box<TypeExpr>),
    Refined {
        base: Box<TypeExpr>,
        pred: Box<Expr>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct EnumDecl {
    pub name: String,
    pub variants: Vec<Variant>,
    pub line: u32,
    pub col: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Variant {
    pub name: String,
    pub fields: Vec<Field>,
    pub line: u32,
    pub col: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PortDecl {
    pub name: String,
    pub audit: bool,
    pub state: Vec<StateVar>,
    pub methods: Vec<PortMethod>,
    pub line: u32,
    pub col: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StateVar {
    pub name: String,
    pub ty: TypeExpr,
    pub init: Option<Expr>,
    pub line: u32,
    pub col: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PortMethod {
    pub name: String,
    pub params: Vec<Param>,
    pub ret: Option<TypeExpr>,
    pub body: Option<Vec<Stmt>>,
    pub line: u32,
    pub col: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Param {
    pub name: String,
    pub ty: TypeExpr,
    pub mutable: bool,
    pub line: u32,
    pub col: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DefDecl {
    pub name: String,
    pub params: Vec<Param>,
    pub ret: TypeExpr,
    pub body: Vec<Stmt>,
    pub line: u32,
    pub col: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FnDecl {
    pub name: String,
    pub params: Vec<Param>,
    pub ret: Option<TypeExpr>,
    pub effects: Vec<String>,
    pub requires: Vec<Expr>,
    pub raises: Vec<RaiseClause>,
    pub ensures: Vec<Expr>,
    pub on_raise: Vec<Expr>,
    pub examples: Vec<Example>,
    pub line: u32,
    pub col: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RaiseClause {
    pub variant: String,
    pub when: Option<Expr>,
    pub line: u32,
    pub col: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Example {
    pub expr: Expr,
    pub raises: Option<String>,
    pub line: u32,
    pub col: u32,
}

impl Contract {
    pub fn function(&self, name: &str) -> Option<&FnDecl> {
        self.fns.iter().find(|f| f.name == name)
    }

    pub fn type_decl(&self, name: &str) -> Option<&TypeDecl> {
        self.types.iter().find(|t| t.name == name)
    }

    pub fn port_decl(&self, name: &str) -> Option<&PortDecl> {
        self.ports.iter().find(|p| p.name == name)
    }

    pub fn find_variant(&self, name: &str) -> Option<&Variant> {
        self.enums
            .iter()
            .flat_map(|e| e.variants.iter())
            .find(|v| v.name == name)
    }

    pub fn record_fields(&self, name: &str) -> Option<&[Field]> {
        match &self.type_decl(name)?.body {
            TypeBody::Record { fields, .. } => Some(fields),
            TypeBody::Alias(_) => None,
        }
    }

    /// Follow aliases and refinements. `depth` stops a cyclic alias.
    pub fn concrete<'a>(&'a self, ty: &'a TypeExpr, depth: u32) -> &'a TypeExpr {
        if depth > 32 {
            return ty;
        }
        match ty {
            TypeExpr::Refined { base, .. } => self.concrete(base, depth + 1),
            TypeExpr::Named { name, args } if args.is_empty() => {
                if let Some(decl) = self.type_decl(name)
                    && let TypeBody::Alias(inner) = &decl.body
                {
                    return self.concrete(inner, depth + 1);
                }
                ty
            }
            _ => ty,
        }
    }

    /// Port type name when `ty` names a port (through an alias).
    pub fn port_type_of(&self, ty: &TypeExpr) -> Option<String> {
        let ty = self.concrete(ty, 0);
        let TypeExpr::Named { name, args } = ty else {
            return None;
        };
        if !args.is_empty() || self.port_decl(name).is_none() {
            return None;
        }
        Some(name.clone())
    }

    pub fn is_port_param(&self, param: &Param) -> bool {
        self.port_type_of(&param.ty).is_some()
    }
}

impl WrFile {
    pub fn function(&self, name: &str) -> Option<&WrFn> {
        self.fns.iter().find(|f| f.name == name)
    }
}
