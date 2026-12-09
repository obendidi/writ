//! Traversals over the AST: expression children in source order and ExprId numbering.

use crate::ast::*;

/// Direct sub-expressions of `e`, in source order.
pub fn children(e: &Expr) -> Vec<&Expr> {
    let mut out = Vec::new();
    match &e.kind {
        ExprKind::Int { .. }
        | ExprKind::Float { .. }
        | ExprKind::Str { .. }
        | ExprKind::Bool { .. }
        | ExprKind::None
        | ExprKind::Name { .. } => {}
        ExprKind::FStr { parts } => {
            for p in parts {
                if let FPart::Expr { expr } = p {
                    out.push(expr);
                }
            }
        }
        ExprKind::List { items } | ExprKind::Set { items } | ExprKind::Tuple { items } => {
            out.extend(items.iter());
        }
        ExprKind::Map { entries } => {
            for en in entries {
                out.push(&en.key);
                out.push(&en.value);
            }
        }
        ExprKind::Call { func, args } => {
            out.push(func);
            out.extend(args.iter().map(|a| &a.value));
        }
        ExprKind::Attr { obj, .. } => out.push(obj),
        ExprKind::Index { obj, index } => {
            out.push(obj);
            out.push(index);
        }
        ExprKind::Slice { obj, lo, hi } => {
            out.push(obj);
            out.extend(lo.as_deref());
            out.extend(hi.as_deref());
        }
        ExprKind::Unary { operand, .. } => out.push(operand),
        ExprKind::Binary { left, right, .. } => {
            out.push(left);
            out.push(right);
        }
        ExprKind::Compare { first, rest } => {
            out.push(first);
            out.extend(rest.iter().map(|(_, e)| e));
        }
        ExprKind::IfElse {
            cond,
            then,
            otherwise,
        } => {
            out.push(then);
            out.push(cond);
            out.push(otherwise);
        }
        ExprKind::Comp {
            elt,
            value,
            clauses,
            ..
        } => {
            out.push(elt);
            out.extend(value.as_deref());
            for c in clauses {
                out.push(&c.iter);
                out.extend(c.conds.iter());
            }
        }
        ExprKind::Is { operand, .. } => out.push(operand),
    }
    out
}

/// Pre-order visit of `e` and all its sub-expressions, in source order.
pub fn visit<'a>(e: &'a Expr, f: &mut impl FnMut(&'a Expr)) {
    f(e);
    for c in children(e) {
        visit(c, f);
    }
}

fn children_mut(e: &mut Expr) -> Vec<&mut Expr> {
    let mut out: Vec<&mut Expr> = Vec::new();
    match &mut e.kind {
        ExprKind::Int { .. }
        | ExprKind::Float { .. }
        | ExprKind::Str { .. }
        | ExprKind::Bool { .. }
        | ExprKind::None
        | ExprKind::Name { .. } => {}
        ExprKind::FStr { parts } => {
            for p in parts {
                if let FPart::Expr { expr } = p {
                    out.push(expr);
                }
            }
        }
        ExprKind::List { items } | ExprKind::Set { items } | ExprKind::Tuple { items } => {
            out.extend(items.iter_mut());
        }
        ExprKind::Map { entries } => {
            for en in entries {
                out.push(&mut en.key);
                out.push(&mut en.value);
            }
        }
        ExprKind::Call { func, args } => {
            out.push(func);
            out.extend(args.iter_mut().map(|a| &mut a.value));
        }
        ExprKind::Attr { obj, .. } => out.push(obj),
        ExprKind::Index { obj, index } => {
            out.push(obj);
            out.push(index);
        }
        ExprKind::Slice { obj, lo, hi } => {
            out.push(obj);
            out.extend(lo.as_deref_mut());
            out.extend(hi.as_deref_mut());
        }
        ExprKind::Unary { operand, .. } => out.push(operand),
        ExprKind::Binary { left, right, .. } => {
            out.push(left);
            out.push(right);
        }
        ExprKind::Compare { first, rest } => {
            out.push(first);
            out.extend(rest.iter_mut().map(|(_, e)| e));
        }
        ExprKind::IfElse {
            cond,
            then,
            otherwise,
        } => {
            out.push(then);
            out.push(cond);
            out.push(otherwise);
        }
        ExprKind::Comp {
            elt,
            value,
            clauses,
            ..
        } => {
            out.push(elt);
            out.extend(value.as_deref_mut());
            for c in clauses {
                out.push(&mut c.iter);
                out.extend(c.conds.iter_mut());
            }
        }
        ExprKind::Is { operand, .. } => out.push(operand),
    }
    out
}

fn visit_mut(e: &mut Expr, f: &mut impl FnMut(&mut Expr)) {
    f(e);
    for c in children_mut(e) {
        visit_mut(c, f);
    }
}

fn type_roots_mut<'a>(t: &'a mut TypeExpr, out: &mut Vec<&'a mut Expr>) {
    match t {
        TypeExpr::Named { args, .. } => {
            for a in args {
                type_roots_mut(a, out);
            }
        }
        TypeExpr::Tuple { items, .. } => {
            for a in items {
                type_roots_mut(a, out);
            }
        }
        TypeExpr::Optional { inner, .. } => type_roots_mut(inner, out),
        TypeExpr::Refined { base, pred, .. } => {
            type_roots_mut(base, out);
            out.push(pred);
        }
    }
}

fn params_roots_mut<'a>(ps: &'a mut [Param], out: &mut Vec<&'a mut Expr>) {
    for p in ps {
        type_roots_mut(&mut p.ty, out);
    }
}

fn block_roots_mut<'a>(b: &'a mut Block, out: &mut Vec<&'a mut Expr>) {
    for s in &mut b.stmts {
        match s {
            Stmt::Assign { value, .. } | Stmt::Return { value, .. } => out.push(value),
        }
    }
}

/// Every top-level expression of an item (refinement predicates included); not sorted.
fn item_roots_mut<'a>(item: &'a mut Item, out: &mut Vec<&'a mut Expr>) {
    match item {
        Item::Type(t) => match &mut t.body {
            TypeBody::Alias { ty } => type_roots_mut(ty, out),
            TypeBody::Record { fields, invariant } => {
                for f in fields {
                    type_roots_mut(&mut f.ty, out);
                }
                out.extend(invariant.as_mut());
            }
        },
        Item::Enum(e) => {
            for v in &mut e.variants {
                for f in &mut v.fields {
                    type_roots_mut(&mut f.ty, out);
                }
            }
        }
        Item::Port(p) => {
            for s in &mut p.state {
                type_roots_mut(&mut s.ty, out);
                out.extend(s.init.as_mut());
            }
            for m in &mut p.methods {
                params_roots_mut(&mut m.params, out);
                if let Some(r) = &mut m.ret {
                    type_roots_mut(r, out);
                }
                if let Some(b) = &mut m.body {
                    block_roots_mut(b, out);
                }
            }
        }
        Item::Def(d) => {
            params_roots_mut(&mut d.params, out);
            type_roots_mut(&mut d.ret, out);
            block_roots_mut(&mut d.body, out);
        }
        Item::Fn(f) => {
            params_roots_mut(&mut f.params, out);
            if let Some(r) = &mut f.ret {
                type_roots_mut(r, out);
            }
            out.extend(f.requires.iter_mut());
            for r in &mut f.raises {
                out.extend(r.when.as_mut());
            }
            out.extend(f.ensures.iter_mut());
            out.extend(f.on_raise.iter_mut());
            out.extend(f.examples.iter_mut().map(|x| &mut x.expr));
        }
        Item::Law(l) => {
            params_roots_mut(&mut l.binders, out);
            out.extend(l.requires.iter_mut());
            out.push(&mut l.body);
        }
    }
}

/// Assign ExprIds in source order, starting at 1: a node before its children, earlier text first.
pub fn renumber(file: &mut File) {
    let mut roots: Vec<&mut Expr> = Vec::new();
    for item in &mut file.items {
        item_roots_mut(item, &mut roots);
    }
    roots.sort_by_key(|e| e.span.start);
    let mut next: ExprId = 1;
    for r in roots {
        visit_mut(r, &mut |e| {
            e.id = next;
            next += 1;
        });
    }
}
