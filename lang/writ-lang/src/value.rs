//! Values, copy-on-write updates, and Writ rendering.
//!
//! Lists, maps, sets, records, and variants are reference-counted. Mutation
//! goes through [`write_path`], which clones a node only when it is shared.
//! A caller that still holds the pre-call value therefore cannot observe
//! updates, including updates of a nested field.

use std::rc::Rc;

use crate::ast::{Contract, Field, TypeBody, TypeExpr};
use serde_json::Value as Json;

#[derive(Debug, Clone)]
pub enum Value {
    Int(i128),
    Float(f64),
    Str(String),
    Bool(bool),
    None,
    List(Rc<Vec<Value>>),
    Map(Rc<Vec<(Value, Value)>>),
    Set(Rc<Vec<Value>>),
    Tuple(Rc<Vec<Value>>),
    Record {
        name: String,
        fields: Rc<Vec<(String, Value)>>,
    },
    Variant {
        name: String,
        fields: Rc<Vec<(String, Value)>>,
    },
    Port(u32),
    /// Example-only port fake: initial state and scripted source returns.
    PortSpec {
        port_type: String,
        state: Vec<(String, Value)>,
        scripts: Vec<(String, Vec<Value>)>,
    },
}

impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Value::Int(a), Value::Int(b)) => a == b,
            (Value::Float(a), Value::Float(b)) => a == b,
            (Value::Int(a), Value::Float(b)) | (Value::Float(b), Value::Int(a)) => {
                int_float_eq(*a, *b)
            }
            (Value::Str(a), Value::Str(b)) => a == b,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::None, Value::None) => true,
            (Value::List(a), Value::List(b)) | (Value::Tuple(a), Value::Tuple(b)) => a == b,
            (Value::Map(a), Value::Map(b)) => map_eq(a, b),
            (Value::Set(a), Value::Set(b)) => set_eq(a, b),
            (
                Value::Record {
                    name: n1,
                    fields: f1,
                },
                Value::Record {
                    name: n2,
                    fields: f2,
                },
            )
            | (
                Value::Variant {
                    name: n1,
                    fields: f1,
                },
                Value::Variant {
                    name: n2,
                    fields: f2,
                },
            ) => n1 == n2 && fields_eq(f1, f2),
            (Value::Port(a), Value::Port(b)) => a == b,
            _ => false,
        }
    }
}

fn int_float_eq(i: i128, f: f64) -> bool {
    if !f.is_finite() || f.fract() != 0.0 {
        return false;
    }
    let Some(as_int) = f64_to_i128(f) else {
        return false;
    };
    as_int == i && (as_int as f64) == f
}

fn f64_to_i128(f: f64) -> Option<i128> {
    if !f.is_finite() {
        return None;
    }
    if f < i128::MIN as f64 || f > i128::MAX as f64 {
        return None;
    }
    Some(f as i128)
}

fn map_eq(a: &[(Value, Value)], b: &[(Value, Value)]) -> bool {
    a.len() == b.len()
        && a.iter()
            .all(|(k, v)| b.iter().any(|(k2, v2)| k == k2 && v == v2))
}

fn set_eq(a: &[Value], b: &[Value]) -> bool {
    a.len() == b.len() && a.iter().all(|v| b.iter().any(|w| v == w))
}

fn fields_eq(a: &[(String, Value)], b: &[(String, Value)]) -> bool {
    a.len() == b.len()
        && a.iter()
            .all(|(k, v)| b.iter().any(|(k2, v2)| k == k2 && v == v2))
}

pub(crate) enum SetStep {
    Attr(String),
    Index(Value),
}

/// Copy-on-write update. `steps` empty replaces `slot`.
pub(crate) fn write_path(
    slot: &mut Value,
    steps: &[SetStep],
    new_val: Value,
) -> Result<(), String> {
    if steps.is_empty() {
        *slot = new_val;
        return Ok(());
    }
    match &steps[0] {
        SetStep::Index(idx) => match slot {
            Value::List(rc) => {
                let list = Rc::make_mut(rc);
                let i = index_usize(idx, list.len())?;
                write_path(&mut list[i], &steps[1..], new_val)
            }
            Value::Map(rc) => {
                let map = Rc::make_mut(rc);
                if let Some(pos) = map.iter().position(|(k, _)| k == idx) {
                    write_path(&mut map[pos].1, &steps[1..], new_val)
                } else if steps.len() == 1 {
                    map.push((idx.clone(), new_val));
                    Ok(())
                } else {
                    Err("missing key".into())
                }
            }
            _ => Err("value does not support item assignment".into()),
        },
        SetStep::Attr(name) => match slot {
            Value::Record { fields, .. } | Value::Variant { fields, .. } => {
                let fields = Rc::make_mut(fields);
                let pos = fields
                    .iter()
                    .position(|(n, _)| n == name)
                    .ok_or_else(|| format!("no field `{name}`"))?;
                write_path(&mut fields[pos].1, &steps[1..], new_val)
            }
            _ => Err("value has no fields".into()),
        },
    }
}

pub(crate) fn index_usize(idx: &Value, len: usize) -> Result<usize, String> {
    let Value::Int(i) = idx else {
        return Err("index must be an int".into());
    };
    let len_i = i128::try_from(len).map_err(|_| "index out of range".to_string())?;
    let n = if *i < 0 { len_i + *i } else { *i };
    if n < 0 {
        return Err("index out of range".into());
    }
    let n = usize::try_from(n).map_err(|_| "index out of range".to_string())?;
    if n >= len {
        return Err("index out of range".into());
    }
    Ok(n)
}

pub(crate) fn slice_range(len: usize, lo: Option<i128>, hi: Option<i128>) -> (usize, usize) {
    let start = norm_slice(lo.unwrap_or(0), len);
    let stop = norm_slice(hi.unwrap_or(len as i128), len);
    if start >= stop {
        (start, start)
    } else {
        (start, stop)
    }
}

fn norm_slice(i: i128, len: usize) -> usize {
    let len_i = len as i128;
    let mut n = if i < 0 { i + len_i } else { i };
    if n < 0 {
        n = 0;
    }
    if n > len_i {
        n = len_i;
    }
    usize::try_from(n).unwrap_or(len)
}

pub fn render(v: &Value) -> String {
    match v {
        Value::Int(n) => n.to_string(),
        Value::Float(f) => render_float(*f),
        Value::Str(s) => format!("\"{}\"", escape_str(s)),
        Value::Bool(true) => "true".into(),
        Value::Bool(false) => "false".into(),
        Value::None => "none".into(),
        Value::List(xs) => format!("[{}]", join_render(xs)),
        Value::Tuple(xs) => render_tuple(xs),
        Value::Map(xs) => format!(
            "{{{}}}",
            xs.iter()
                .map(|(k, v)| format!("{}: {}", render(k), render(v)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Set(xs) => render_set(xs),
        Value::Record { name, fields } | Value::Variant { name, fields } => {
            render_named(name, fields)
        }
        Value::Port(i) => format!("<port {i}>"),
        Value::PortSpec { port_type, .. } => format!("<{port_type}>"),
    }
}

/// `str()` inside an f-string: strings are copied raw, everything else uses [`render`].
pub(crate) fn display_plain(v: &Value) -> String {
    match v {
        Value::Str(s) => s.clone(),
        _ => render(v),
    }
}

fn render_named(name: &str, fields: &[(String, Value)]) -> String {
    if fields.is_empty() {
        return name.to_string();
    }
    let body = fields
        .iter()
        .map(|(n, v)| format!("{n}={}", render(v)))
        .collect::<Vec<_>>()
        .join(", ");
    format!("{name}({body})")
}

fn render_tuple(xs: &[Value]) -> String {
    if xs.is_empty() {
        "()".into()
    } else if xs.len() == 1 {
        format!("({},)", render(&xs[0]))
    } else {
        format!("({})", join_render(xs))
    }
}

fn render_set(xs: &[Value]) -> String {
    if xs.is_empty() {
        return "set()".into();
    }
    let mut parts: Vec<String> = xs.iter().map(render).collect();
    parts.sort();
    format!("{{{}}}", parts.join(", "))
}

fn join_render(xs: &[Value]) -> String {
    xs.iter().map(render).collect::<Vec<_>>().join(", ")
}

fn render_float(f: f64) -> String {
    if !f.is_finite() {
        return "none".into();
    }
    let s = format!("{f}");
    if s.contains('.') || s.contains('e') || s.contains('E') {
        s
    } else {
        format!("{s}.0")
    }
}

fn escape_str(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c if c.is_control() => out.push_str(&format!("\\u{{{:x}}}", u32::from(c))),
            c => out.push(c),
        }
    }
    out
}

pub(crate) fn render_call(port: &str, method: &str, args: &[Value]) -> String {
    let inner = args.iter().map(render).collect::<Vec<_>>().join(", ");
    format!("{port}.{method}({inner})")
}

pub(crate) fn zero_of(ty: &TypeExpr, contract: &Contract) -> Result<Value, String> {
    zero_rec(ty, contract, 0)
}

fn zero_rec(ty: &TypeExpr, contract: &Contract, depth: u32) -> Result<Value, String> {
    if depth > 32 {
        return Err("type alias cycle".into());
    }
    let ty = contract.concrete(ty, 0);
    match ty {
        TypeExpr::Optional(_) => Ok(Value::None),
        TypeExpr::Refined { base, .. } => zero_rec(base, contract, depth + 1),
        TypeExpr::Tuple(items) => {
            let mut xs = Vec::new();
            for item in items {
                xs.push(zero_rec(item, contract, depth + 1)?);
            }
            Ok(Value::Tuple(Rc::new(xs)))
        }
        TypeExpr::Named { name, args } => zero_named(name, args, contract, depth),
    }
}

fn zero_named(
    name: &str,
    args: &[TypeExpr],
    contract: &Contract,
    depth: u32,
) -> Result<Value, String> {
    match name {
        "int" => Ok(Value::Int(0)),
        "float" => Ok(Value::Float(0.0)),
        "bool" => Ok(Value::Bool(false)),
        "str" => Ok(Value::Str(String::new())),
        "none" => Ok(Value::None),
        "list" => Ok(Value::List(Rc::new(Vec::new()))),
        "set" => Ok(Value::Set(Rc::new(Vec::new()))),
        "map" => Ok(Value::Map(Rc::new(Vec::new()))),
        _ => {
            if let Some(decl) = contract.type_decl(name)
                && let TypeBody::Record { fields, .. } = &decl.body
            {
                return record_zero(name, fields, contract, depth);
            }
            if let Some(en) = contract.enums.iter().find(|e| e.name == name)
                && let Some(first) = en.variants.first()
                && first.fields.is_empty()
            {
                return Ok(Value::Variant {
                    name: first.name.clone(),
                    fields: Rc::new(Vec::new()),
                });
            }
            let _ = args;
            Err(format!("no zero value for `{name}`"))
        }
    }
}

fn record_zero(
    name: &str,
    fields: &[Field],
    contract: &Contract,
    depth: u32,
) -> Result<Value, String> {
    let mut out = Vec::new();
    for field in fields {
        out.push((
            field.name.clone(),
            zero_rec(&field.ty, contract, depth + 1)?,
        ));
    }
    Ok(Value::Record {
        name: name.to_string(),
        fields: Rc::new(out),
    })
}

pub(crate) fn from_json(v: &Json, ty: &TypeExpr, contract: &Contract) -> Result<Value, String> {
    from_json_rec(v, ty, contract, 0)
}

fn from_json_rec(
    v: &Json,
    ty: &TypeExpr,
    contract: &Contract,
    depth: u32,
) -> Result<Value, String> {
    if depth > 32 {
        return Err("type alias cycle".into());
    }
    match ty {
        TypeExpr::Refined { base, .. } => from_json_rec(v, base, contract, depth + 1),
        TypeExpr::Optional(inner) => {
            if v.is_null() {
                Ok(Value::None)
            } else {
                from_json_rec(v, inner, contract, depth + 1)
            }
        }
        TypeExpr::Tuple(items) => {
            let arr = v.as_array().ok_or("expected a JSON array")?;
            if arr.len() != items.len() {
                return Err("tuple length does not match".into());
            }
            let mut xs = Vec::new();
            for (item, ty) in arr.iter().zip(items) {
                xs.push(from_json_rec(item, ty, contract, depth + 1)?);
            }
            Ok(Value::Tuple(Rc::new(xs)))
        }
        TypeExpr::Named { name, args } if args.is_empty() => {
            if let Some(decl) = contract.type_decl(name)
                && let TypeBody::Alias(inner) = &decl.body
            {
                return from_json_rec(v, inner, contract, depth + 1);
            }
            from_json_named(v, name, args, contract, depth)
        }
        TypeExpr::Named { name, args } => from_json_named(v, name, args, contract, depth),
    }
}

fn from_json_named(
    v: &Json,
    name: &str,
    args: &[TypeExpr],
    contract: &Contract,
    depth: u32,
) -> Result<Value, String> {
    match name {
        "int" => json_int(v),
        "float" => json_float(v),
        "bool" => v
            .as_bool()
            .map(Value::Bool)
            .ok_or_else(|| "expected a bool".to_string()),
        "str" => v
            .as_str()
            .map(|s| Value::Str(s.to_string()))
            .ok_or_else(|| "expected a string".to_string()),
        "none" => {
            if v.is_null() {
                Ok(Value::None)
            } else {
                Err("expected null".into())
            }
        }
        "list" => {
            let elem = args.first().ok_or("list needs a type argument")?;
            let arr = v.as_array().ok_or("expected a JSON array")?;
            let mut xs = Vec::new();
            for item in arr {
                xs.push(from_json_rec(item, elem, contract, depth + 1)?);
            }
            Ok(Value::List(Rc::new(xs)))
        }
        "set" => {
            let elem = args.first().ok_or("set needs a type argument")?;
            let arr = v.as_array().ok_or("expected a JSON array")?;
            let mut xs = Vec::new();
            for item in arr {
                let val = from_json_rec(item, elem, contract, depth + 1)?;
                if !xs.iter().any(|e| e == &val) {
                    xs.push(val);
                }
            }
            Ok(Value::Set(Rc::new(xs)))
        }
        "map" => json_map(v, args, contract, depth),
        _ => json_user(v, name, contract, depth),
    }
}

fn json_map(v: &Json, args: &[TypeExpr], contract: &Contract, depth: u32) -> Result<Value, String> {
    let key_ty = args.first().ok_or("map needs a key type")?;
    let val_ty = args.get(1).ok_or("map needs a value type")?;
    let obj = v.as_object().ok_or("expected a JSON object")?;
    let mut entries = Vec::new();
    for (k, val) in obj {
        let key = from_json_rec(&Json::String(k.clone()), key_ty, contract, depth + 1)?;
        let value = from_json_rec(val, val_ty, contract, depth + 1)?;
        entries.push((key, value));
    }
    Ok(Value::Map(Rc::new(entries)))
}

fn json_user(v: &Json, name: &str, contract: &Contract, depth: u32) -> Result<Value, String> {
    if let Some(fields) = contract.record_fields(name) {
        let obj = v.as_object().ok_or("expected a JSON object")?;
        let mut out = Vec::new();
        for field in fields {
            let Some(raw) = obj.get(&field.name) else {
                return Err(format!("missing field `{}`", field.name));
            };
            out.push((
                field.name.clone(),
                from_json_rec(raw, &field.ty, contract, depth + 1)?,
            ));
        }
        return Ok(Value::Record {
            name: name.to_string(),
            fields: Rc::new(out),
        });
    }
    if contract.enums.iter().any(|e| e.name == name)
        && let Some(tag) = v.as_str()
    {
        let variant = contract
            .find_variant(tag)
            .ok_or_else(|| format!("unknown variant `{tag}`"))?;
        if !variant.fields.is_empty() {
            return Err(format!("variant `{tag}` needs fields"));
        }
        return Ok(Value::Variant {
            name: tag.to_string(),
            fields: Rc::new(Vec::new()),
        });
    }
    Err(format!("cannot read JSON as `{name}`"))
}

fn json_int(v: &Json) -> Result<Value, String> {
    if let Some(n) = v.as_i64() {
        return Ok(Value::Int(i128::from(n)));
    }
    if let Some(n) = v.as_u64() {
        return Ok(Value::Int(i128::from(n)));
    }
    Err("expected an int".into())
}

fn json_float(v: &Json) -> Result<Value, String> {
    v.as_f64()
        .map(Value::Float)
        .ok_or_else(|| "expected a float".to_string())
}

pub(crate) fn cmp_total(a: &Value, b: &Value) -> Result<std::cmp::Ordering, String> {
    use std::cmp::Ordering;
    match (a, b) {
        (Value::Int(x), Value::Int(y)) => Ok(x.cmp(y)),
        (Value::Bool(x), Value::Bool(y)) => Ok(x.cmp(y)),
        (Value::Str(x), Value::Str(y)) => Ok(x.cmp(y)),
        (Value::Float(x), Value::Float(y)) => {
            x.partial_cmp(y).ok_or_else(|| "cannot compare".into())
        }
        (Value::Int(x), Value::Float(y)) => {
            let x = exact_f64(*x).ok_or_else(|| "cannot compare".to_string())?;
            x.partial_cmp(y).ok_or_else(|| "cannot compare".into())
        }
        (Value::Float(x), Value::Int(y)) => {
            let y = exact_f64(*y).ok_or_else(|| "cannot compare".to_string())?;
            x.partial_cmp(&y).ok_or_else(|| "cannot compare".into())
        }
        (Value::List(x), Value::List(y)) | (Value::Tuple(x), Value::Tuple(y)) => {
            let n = x.len().min(y.len());
            for i in 0..n {
                match cmp_total(&x[i], &y[i])? {
                    Ordering::Equal => {}
                    other => return Ok(other),
                }
            }
            Ok(x.len().cmp(&y.len()))
        }
        _ => Err("cannot compare these values".into()),
    }
}

fn exact_f64(i: i128) -> Option<f64> {
    const LIM: i128 = 1 << 53;
    if !(-LIM..=LIM).contains(&i) {
        None
    } else {
        Some(i as f64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_write_does_not_change_the_shared_original() {
        let hits = Value::Map(Rc::new(vec![(
            Value::Str("k".into()),
            Value::List(Rc::new(vec![Value::Int(0)])),
        )]));
        let original = Value::Record {
            name: "Item".into(),
            fields: Rc::new(vec![("hits".into(), hits)]),
        };
        let mut copy = original.clone();
        write_path(
            &mut copy,
            &[
                SetStep::Attr("hits".into()),
                SetStep::Index(Value::Str("k".into())),
            ],
            Value::List(Rc::new(vec![Value::Int(1)])),
        )
        .unwrap();
        assert_eq!(render(&original), r#"Item(hits={"k": [0]})"#);
        assert_eq!(render(&copy), r#"Item(hits={"k": [1]})"#);
    }
}
