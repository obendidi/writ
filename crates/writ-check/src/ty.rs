//! Static types of contract values. Refinements are erased: `Cents` (`int where it >= 0`) is
//! `int` here; the referee checks refinements at run time.

use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Ty {
    Int,
    Float,
    Str,
    Bool,
    None,
    List(Box<Ty>),
    Set(Box<Ty>),
    Map(Box<Ty>, Box<Ty>),
    Tuple(Vec<Ty>),
    Opt(Box<Ty>),
    Record(String),
    Enum(String),
    /// The raised error in `on raise:` when the function's variants span several enums.
    Union(Vec<String>),
    Port(String),
    /// A generator argument `f(x for x in xs)`; only some builtins accept it.
    Gen(Box<Ty>),
    /// An element of `p.calls`: `{method: str, args: tuple}`.
    CallRec,
    /// The `args` tuple of a call record (its arity depends on the method).
    Any,
    /// Element type of an empty literal (`[]`, `{}`, `set()`); fits any type.
    Unknown,
    /// A type error was already reported for this expression.
    Err,
}

impl Ty {
    pub(crate) fn list(t: Ty) -> Ty {
        Ty::List(Box::new(t))
    }
    pub(crate) fn set(t: Ty) -> Ty {
        Ty::Set(Box::new(t))
    }
    pub(crate) fn map(k: Ty, v: Ty) -> Ty {
        Ty::Map(Box::new(k), Box::new(v))
    }
    pub(crate) fn opt(t: Ty) -> Ty {
        match t {
            Ty::Opt(_) | Ty::None => t,
            t => Ty::Opt(Box::new(t)),
        }
    }

    /// Types that silence further errors.
    pub(crate) fn is_vague(&self) -> bool {
        matches!(self, Ty::Any | Ty::Unknown | Ty::Err)
    }

    pub(crate) fn is_numeric(&self) -> bool {
        matches!(self, Ty::Int | Ty::Float)
    }

    /// `actual` can be used where `expected` is required.
    pub(crate) fn fits(actual: &Ty, expected: &Ty) -> bool {
        use Ty::*;
        if actual.is_vague() || expected.is_vague() {
            return true;
        }
        match (actual, expected) {
            (Int, Float) => true,
            (None, Opt(_)) => true,
            (Opt(a), Opt(e)) => Ty::fits(a, e),
            (a, Opt(e)) => Ty::fits(a, e),
            (List(a), List(e)) | (Set(a), Set(e)) | (Gen(a), Gen(e)) => Ty::fits(a, e),
            (Map(ak, av), Map(ek, ev)) => Ty::fits(ak, ek) && Ty::fits(av, ev),
            (Tuple(a), Tuple(e)) => {
                a.len() == e.len() && a.iter().zip(e).all(|(x, y)| Ty::fits(x, y))
            }
            (Enum(a), Union(es)) => es.contains(a),
            (Union(a), Union(e)) => a.iter().all(|x| e.contains(x)),
            (a, e) => a == e,
        }
    }

    /// The least type both fit into, if any.
    pub(crate) fn join(a: &Ty, b: &Ty) -> Option<Ty> {
        use Ty::*;
        match (a, b) {
            (Err, _) | (_, Err) => Some(Err),
            (Any, _) | (_, Any) => Some(Any),
            (Unknown, t) | (t, Unknown) => Some(t.clone()),
            (Int, Float) | (Float, Int) => Some(Float),
            (None, None) => Some(None),
            (None, Opt(t)) | (Opt(t), None) => Some(Opt(t.clone())),
            (None, t) | (t, None) => Some(Ty::opt(t.clone())),
            (Opt(x), Opt(y)) => Ty::join(x, y).map(Ty::opt),
            (Opt(x), y) | (y, Opt(x)) => Ty::join(x, y).map(Ty::opt),
            (List(x), List(y)) => Ty::join(x, y).map(Ty::list),
            (Set(x), Set(y)) => Ty::join(x, y).map(Ty::set),
            (Gen(x), Gen(y)) => Ty::join(x, y).map(|t| Gen(Box::new(t))),
            (Map(xk, xv), Map(yk, yv)) => Some(Ty::map(Ty::join(xk, yk)?, Ty::join(xv, yv)?)),
            (Tuple(xs), Tuple(ys)) if xs.len() == ys.len() => xs
                .iter()
                .zip(ys)
                .map(|(x, y)| Ty::join(x, y))
                .collect::<Option<Vec<_>>>()
                .map(Tuple),
            (Enum(x), Union(es)) | (Union(es), Enum(x)) if es.contains(x) => {
                Some(Union(es.clone()))
            }
            (x, y) if x == y => Some(x.clone()),
            _ => Option::None,
        }
    }

    /// Supports `<`, `<=`, `>`, `>=` (sets compare by inclusion).
    pub(crate) fn orderable(&self) -> bool {
        match self {
            Ty::Int | Ty::Float | Ty::Str => true,
            Ty::List(t) => t.orderable(),
            Ty::Set(_) => true,
            Ty::Tuple(ts) => ts.iter().all(Ty::orderable),
            t => t.is_vague(),
        }
    }
}

impl fmt::Display for Ty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Ty::Int => write!(f, "int"),
            Ty::Float => write!(f, "float"),
            Ty::Str => write!(f, "str"),
            Ty::Bool => write!(f, "bool"),
            Ty::None => write!(f, "none"),
            Ty::List(t) => write!(f, "list[{t}]"),
            Ty::Set(t) => write!(f, "set[{t}]"),
            Ty::Map(k, v) => write!(f, "map[{k}, {v}]"),
            Ty::Tuple(ts) => {
                let parts: Vec<String> = ts.iter().map(ToString::to_string).collect();
                write!(f, "({})", parts.join(", "))
            }
            Ty::Opt(t) => write!(f, "{t}?"),
            Ty::Record(n) | Ty::Enum(n) | Ty::Port(n) => write!(f, "{n}"),
            Ty::Union(es) => write!(f, "{}", es.join(" | ")),
            Ty::Gen(t) => write!(f, "generator of {t}"),
            Ty::CallRec => write!(f, "call record {{method: str, args: tuple}}"),
            Ty::Any => write!(f, "tuple"),
            Ty::Unknown => write!(f, "unknown"),
            Ty::Err => write!(f, "<error>"),
        }
    }
}
