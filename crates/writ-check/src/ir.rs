//! Runtime IR emission (`docs/runtime-protocol.md` §1).

use serde_json::{Map, Value, json};
use writ_syntax::ast::Item;

use crate::Project;
use crate::project::{SymKind, item_name};

pub(crate) fn emit(project: &Project, module: &str) -> Value {
    let Some(m) = project.modules.get(module) else {
        return Value::Null;
    };
    let Some(file) = &m.file else {
        return Value::Null;
    };
    let mut types = Map::new();
    let mut enums = Map::new();
    let mut variants = Map::new();
    let mut ports = Map::new();
    let mut defs = Map::new();
    let mut fns = Map::new();
    let mut origins = Map::new();
    for (name, sym) in &m.scope {
        if let SymKind::Variant { enum_name } = &sym.kind {
            variants.insert(name.clone(), Value::String(enum_name.clone()));
            origins.insert(name.clone(), Value::String(sym.origin.clone()));
            continue;
        }
        let Some(origin_file) = project
            .modules
            .get(&sym.origin)
            .and_then(|o| o.file.as_ref())
        else {
            continue;
        };
        let Some(item) = origin_file.items.iter().find(|i| item_name(i) == name) else {
            continue;
        };
        let (table, decl) = match item {
            Item::Type(d) => (&mut types, serde_json::to_value(d)),
            Item::Enum(d) => (&mut enums, serde_json::to_value(d)),
            Item::Port(d) => (&mut ports, serde_json::to_value(d)),
            Item::Def(d) => (&mut defs, serde_json::to_value(d)),
            Item::Fn(d) => (&mut fns, serde_json::to_value(d)),
            Item::Law(_) => continue,
        };
        table.insert(name.clone(), decl.unwrap_or(Value::Null));
        origins.insert(name.clone(), Value::String(sym.origin.clone()));
    }
    let laws: Vec<Value> = file
        .items
        .iter()
        .filter_map(|i| match i {
            Item::Law(l) => serde_json::to_value(l).ok(),
            _ => None,
        })
        .collect();
    json!({
        "writ_ir": 1,
        "module": module,
        "source": {"path": m.rel_path, "sha256": m.sha256},
        "binds": file.binds,
        "types": types,
        "enums": enums,
        "variants": variants,
        "ports": ports,
        "defs": defs,
        "fns": fns,
        "laws": laws,
        "origins": origins,
    })
}
