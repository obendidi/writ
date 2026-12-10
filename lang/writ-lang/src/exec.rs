//! Tree-walking interpreter.
//!
//! Port calls on non-audit ports are buffered. A raise restores those ports
//! to the state from function entry and drops their calls. Audit-port calls
//! stay. Arguments are values: assignment copies on write, so a callee cannot
//! mutate the caller's objects.

use std::collections::HashMap;
use std::rc::Rc;

use serde_json::Value as Json;

use crate::ast::*;
use crate::builtin::{builtin_arity, is_fold_name};
use crate::diag::{Raised, RunError};
use crate::value::{
    SetStep, Value, cmp_total, display_plain, from_json, index_usize, render, render_call,
    slice_range, write_path, zero_of,
};

const STEP_LIMIT: u32 = 200_000;
const DEPTH_LIMIT: u32 = 64;

#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    pub returned: Option<Value>,
    pub raised: Option<Raised>,
    pub port_calls: Vec<String>,
    pub port_state: Vec<(String, Vec<(String, Value)>)>,
}

impl Outcome {
    pub fn display(&self) -> String {
        let mut out = String::new();
        if let Some(raised) = &self.raised {
            out.push_str("raised: ");
            out.push_str(&render(&Value::Variant {
                name: raised.variant.clone(),
                fields: Rc::new(raised.fields.clone()),
            }));
            out.push('\n');
        } else if let Some(value) = &self.returned {
            out.push_str("result: ");
            out.push_str(&render(value));
            out.push('\n');
        }
        out.push_str("port_calls:\n");
        for call in &self.port_calls {
            out.push_str("  ");
            out.push_str(call);
            out.push('\n');
        }
        out
    }
}

pub(crate) fn run_values(
    wr: &WrFile,
    contract: &Contract,
    func: &str,
    args: &[Value],
    keywords: Vec<(String, Value)>,
    file: &str,
) -> Result<Outcome, RunError> {
    let Some(fun) = wr.function(func).cloned() else {
        return Err(runtime(file, 1, 1, format!("unknown function `{func}`")));
    };
    let mut eng = Engine::new(wr, contract, false);
    let result = eng.invoke_fn(&fun, args.to_vec(), keywords, fun.line, fun.col);
    eng.outcome(result, file)
}

pub(crate) fn run_json(
    wr: &WrFile,
    contract: &Contract,
    func: &str,
    json: &Json,
    file: &str,
) -> Result<Outcome, RunError> {
    let (args, keywords) =
        args_from_json(contract, func, json).map_err(|message| RunError::Runtime {
            file: file.to_string(),
            line: 1,
            col: 1,
            message,
        })?;
    run_values(wr, contract, func, &args, keywords, file)
}

pub(crate) fn run_all_examples(wr: &WrFile, contract: &Contract) -> Result<(), Vec<String>> {
    let mut errors = Vec::new();
    for fun in &contract.fns {
        for example in &fun.examples {
            if let Err(message) = run_example(wr, contract, example) {
                errors.push(format!("{}:{}: {message}", fun.name, example.line));
            }
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

pub(crate) fn eval_only(expr: &Expr) -> Result<Value, RunError> {
    let wr = WrFile {
        module: String::new(),
        module_line: 1,
        defs: Vec::new(),
        fns: Vec::new(),
    };
    let contract = Contract {
        module: String::new(),
        module_line: 1,
        types: Vec::new(),
        enums: Vec::new(),
        ports: Vec::new(),
        defs: Vec::new(),
        fns: Vec::new(),
    };
    let mut eng = Engine::new(&wr, &contract, false);
    eng.eval_expr(expr).map_err(|err| err.into_run("expr"))
}

fn run_example(wr: &WrFile, contract: &Contract, example: &Example) -> Result<(), String> {
    let mut eng = Engine::new(wr, contract, true);
    if let Some(expected) = &example.raises {
        let ExprKind::Call { func, args } = &example.expr.kind else {
            return Err("`raises` example must be a call".into());
        };
        let ExprKind::Name(name) = &func.kind else {
            return Err("`raises` example must call a function".into());
        };
        return match eng.eval_named(name, args, example.line, example.col) {
            Err(Fail::Raised(raised)) if raised.variant == *expected => Ok(()),
            Err(Fail::Raised(raised)) => {
                Err(format!("expected {expected}, raised {}", raised.variant))
            }
            Ok(value) => Err(format!("expected {expected}, returned {}", render(&value))),
            Err(Fail::Runtime { message, .. }) => Err(message),
        };
    }
    match eng.eval_expr(&example.expr) {
        Ok(Value::Bool(true)) => Ok(()),
        Ok(value) => Err(format!("example was {}, expected true", render(&value))),
        Err(Fail::Raised(raised)) => Err(format!("raised {}", raised.variant)),
        Err(Fail::Runtime { message, .. }) => Err(message),
    }
}

type ArgList = (Vec<Value>, Vec<(String, Value)>);
type SplitArgs = (HashMap<String, Value>, HashMap<String, Value>);

fn args_from_json(contract: &Contract, func: &str, json: &Json) -> Result<ArgList, String> {
    let (arr, ports_json) = match json {
        Json::Array(items) => (items.clone(), None),
        Json::Object(map) => {
            let args = map
                .get("args")
                .and_then(Json::as_array)
                .ok_or("expected an `args` array")?
                .clone();
            (args, map.get("ports").cloned())
        }
        _ => return Err("arguments must be a JSON array or {\"args\", \"ports\"}".into()),
    };
    let cf = contract
        .function(func)
        .ok_or_else(|| format!("unknown function `{func}`"))?;
    let value_params: Vec<&Param> = cf
        .params
        .iter()
        .filter(|p| !contract.is_port_param(p))
        .collect();
    if arr.len() != value_params.len() {
        return Err(format!(
            "`{func}` expects {} non-port arguments, got {}",
            value_params.len(),
            arr.len()
        ));
    }
    let mut positional = Vec::new();
    for (raw, param) in arr.iter().zip(&value_params) {
        positional.push(from_json(raw, &param.ty, contract)?);
    }
    let mut keywords = Vec::new();
    if let Some(ports) = ports_json {
        let obj = ports.as_object().ok_or("`ports` must be an object")?;
        for (name, spec) in obj {
            let param = cf
                .params
                .iter()
                .find(|p| p.name == *name)
                .ok_or_else(|| format!("unknown parameter `{name}`"))?;
            let port_name = contract
                .port_type_of(&param.ty)
                .ok_or_else(|| format!("`{name}` is not a port"))?;
            let decl = contract
                .port_decl(&port_name)
                .ok_or_else(|| format!("unknown port `{port_name}`"))?;
            let spec_obj = spec.as_object().ok_or("port override must be an object")?;
            let mut state = Vec::new();
            let mut scripts = Vec::new();
            for (key, raw) in spec_obj {
                if let Some(var) = decl.state.iter().find(|s| s.name == *key) {
                    state.push((key.clone(), from_json(raw, &var.ty, contract)?));
                } else if let Some(method) = decl.methods.iter().find(|m| m.name == *key) {
                    let ret = method
                        .ret
                        .as_ref()
                        .ok_or_else(|| format!("`{key}` is not a source method"))?;
                    let items = raw.as_array().ok_or("a source script must be an array")?;
                    let mut values = Vec::new();
                    for item in items {
                        values.push(from_json(item, ret, contract)?);
                    }
                    scripts.push((key.clone(), values));
                } else {
                    return Err(format!("`{port_name}` has no state or source `{key}`"));
                }
            }
            keywords.push((
                name.clone(),
                Value::PortSpec {
                    port_type: port_name,
                    state,
                    scripts,
                },
            ));
        }
    }
    Ok((positional, keywords))
}

struct Engine<'a> {
    wr: &'a WrFile,
    contract: &'a Contract,
    scopes: Vec<HashMap<String, Value>>,
    defs: Vec<HashMap<String, WrDef>>,
    ports: Vec<PortInst>,
    log: Vec<LoggedCall>,
    effects: Vec<Vec<String>>,
    fuel: u32,
    depth: u32,
    example: bool,
    txn: u32,
    snaps: Vec<Snap>,
}

struct PortInst {
    param: String,
    decl: String,
    audit: bool,
    state: Vec<(String, Value)>,
    calls: Vec<String>,
    scripts: HashMap<String, Script>,
}

struct Script {
    values: Vec<Value>,
    pos: usize,
}

#[derive(Clone)]
struct LoggedCall {
    audit: bool,
    text: String,
}

struct Snap {
    states: Vec<Vec<(String, Value)>>,
    call_lens: Vec<usize>,
    log_len: usize,
}

enum Flow {
    Next,
    Return(Value),
    Raise(Raised),
}

enum Fail {
    Runtime {
        line: u32,
        col: u32,
        message: String,
    },
    Raised(Raised),
}

impl Fail {
    fn into_run(self, file: &str) -> RunError {
        match self {
            Fail::Raised(raised) => RunError::Runtime {
                file: file.to_string(),
                line: 1,
                col: 1,
                message: format!("raised {}", raised.variant),
            },
            Fail::Runtime { line, col, message } => RunError::Runtime {
                file: file.to_string(),
                line,
                col,
                message,
            },
        }
    }
}

impl<'a> Engine<'a> {
    fn new(wr: &'a WrFile, contract: &'a Contract, example: bool) -> Self {
        Self {
            wr,
            contract,
            scopes: Vec::new(),
            defs: Vec::new(),
            ports: Vec::new(),
            log: Vec::new(),
            effects: Vec::new(),
            fuel: STEP_LIMIT,
            depth: 0,
            example,
            txn: 0,
            snaps: Vec::new(),
        }
    }

    fn outcome(&self, result: Result<Value, Fail>, file: &str) -> Result<Outcome, RunError> {
        let port_calls = self.log.iter().map(|c| c.text.clone()).collect();
        let port_state = self
            .ports
            .iter()
            .map(|p| (p.param.clone(), p.state.clone()))
            .collect();
        match result {
            Ok(value) => Ok(Outcome {
                returned: Some(value),
                raised: None,
                port_calls,
                port_state,
            }),
            Err(Fail::Raised(raised)) => Ok(Outcome {
                returned: None,
                raised: Some(raised),
                port_calls,
                port_state,
            }),
            Err(err) => Err(err.into_run(file)),
        }
    }

    fn burn(&mut self, line: u32, col: u32) -> Result<(), Fail> {
        if self.fuel == 0 {
            return Err(rt(line, col, "step limit exceeded"));
        }
        self.fuel -= 1;
        Ok(())
    }

    fn bind(&mut self, name: &str, value: Value) {
        self.scopes
            .last_mut()
            .expect("scope")
            .insert(name.to_string(), value);
    }

    fn lookup(&self, name: &str) -> Option<Value> {
        for scope in self.scopes.iter().rev() {
            if let Some(value) = scope.get(name) {
                return Some(value.clone());
            }
        }
        None
    }

    fn rebind(&mut self, name: &str, value: Value) {
        for scope in self.scopes.iter_mut().rev() {
            if scope.contains_key(name) {
                scope.insert(name.to_string(), value);
                return;
            }
        }
        self.bind(name, value);
    }

    fn find_def(&self, name: &str) -> Option<WrDef> {
        for frame in self.defs.iter().rev() {
            if let Some(def) = frame.get(name) {
                return Some(def.clone());
            }
        }
        None
    }

    fn invoke_fn(
        &mut self,
        fun: &WrFn,
        positional: Vec<Value>,
        keywords: Vec<(String, Value)>,
        line: u32,
        col: u32,
    ) -> Result<Value, Fail> {
        if self.txn > 0 {
            return Err(rt(line, col, "nested function calls are not supported"));
        }
        let Some(cf) = self.contract.function(&fun.name).cloned() else {
            return Err(rt(line, col, format!("unknown function `{}`", fun.name)));
        };
        let (values, overrides) = split_args(&cf, self.contract, positional, keywords)
            .map_err(|message| rt(line, col, message))?;
        self.build_ports(&cf, &overrides)?;
        let saved_scopes = std::mem::take(&mut self.scopes);
        let saved_defs = std::mem::take(&mut self.defs);
        let saved_example = self.example;
        self.example = false;
        let result = self.exec_fn(&fun.clone(), &cf, values);
        self.scopes = saved_scopes;
        self.defs = saved_defs;
        self.example = saved_example;
        result
    }

    fn exec_fn(
        &mut self,
        fun: &WrFn,
        cf: &FnDecl,
        values: HashMap<String, Value>,
    ) -> Result<Value, Fail> {
        self.enter_txn(&cf.effects);
        let mut scope = values;
        for (i, port) in self.ports.iter().enumerate() {
            scope.insert(port.param.clone(), Value::Port(i as u32));
        }
        self.scopes.push(scope);
        let mut frame = HashMap::new();
        for def in &self.wr.defs {
            frame.insert(def.name.clone(), def.clone());
        }
        self.defs.push(frame);
        self.depth += 1;
        let flow = if self.depth > DEPTH_LIMIT {
            Err(rt(fun.line, fun.col, "call depth exceeded"))
        } else {
            let body = fun.body.clone();
            self.exec_stmts(&body)
        };
        self.depth -= 1;
        self.scopes.pop();
        self.defs.pop();
        let failed = !matches!(flow, Ok(Flow::Return(_)));
        self.exit_txn(failed);
        match flow {
            Ok(Flow::Return(value)) => Ok(value),
            Ok(Flow::Raise(raised)) => Err(Fail::Raised(raised)),
            Ok(Flow::Next) => Err(rt(fun.line, fun.col, "function did not return")),
            Err(err) => Err(err),
        }
    }

    fn enter_txn(&mut self, effects: &[String]) {
        if self.txn == 0 {
            self.snaps.push(Snap {
                states: self.ports.iter().map(|p| p.state.clone()).collect(),
                call_lens: self.ports.iter().map(|p| p.calls.len()).collect(),
                log_len: self.log.len(),
            });
        }
        self.txn += 1;
        self.effects.push(effects.to_vec());
    }

    fn exit_txn(&mut self, failed: bool) {
        self.effects.pop();
        self.txn -= 1;
        if self.txn == 0
            && let Some(snap) = self.snaps.pop()
            && failed
        {
            self.restore(snap);
        }
    }

    fn restore(&mut self, snap: Snap) {
        for (i, port) in self.ports.iter_mut().enumerate() {
            if !port.audit {
                port.state = snap.states[i].clone();
                port.calls.truncate(snap.call_lens[i]);
            }
        }
        let mut kept = self.log[..snap.log_len].to_vec();
        for call in &self.log[snap.log_len..] {
            if call.audit {
                kept.push(LoggedCall {
                    audit: true,
                    text: call.text.clone(),
                });
            }
        }
        self.log = kept;
    }

    fn build_ports(&mut self, cf: &FnDecl, overrides: &HashMap<String, Value>) -> Result<(), Fail> {
        self.ports.clear();
        self.log.clear();
        let params = cf.params.clone();
        for param in &params {
            let Some(port_name) = self.contract.port_type_of(&param.ty) else {
                continue;
            };
            let decl = self.contract.port_decl(&port_name).expect("port").clone();
            let mut state = Vec::new();
            for var in &decl.state {
                let value = if let Some(init) = &var.init {
                    self.eval_expr(init)?
                } else {
                    zero_of(&var.ty, self.contract).map_err(|m| rt(param.line, param.col, m))?
                };
                state.push((var.name.clone(), value));
            }
            let mut scripts = HashMap::new();
            if let Some(spec) = overrides.get(&param.name) {
                match spec {
                    Value::PortSpec {
                        port_type,
                        state: spec_state,
                        scripts: spec_scripts,
                    } => {
                        if port_type != &decl.name {
                            return Err(rt(
                                param.line,
                                param.col,
                                format!("expected {}, got {port_type}", decl.name),
                            ));
                        }
                        for (key, value) in spec_state {
                            let Some(slot) = state.iter_mut().find(|(n, _)| n == key) else {
                                return Err(rt(
                                    param.line,
                                    param.col,
                                    format!("unknown state `{key}`"),
                                ));
                            };
                            slot.1 = value.clone();
                        }
                        for (key, values) in spec_scripts {
                            scripts.insert(
                                key.clone(),
                                Script {
                                    values: values.clone(),
                                    pos: 0,
                                },
                            );
                        }
                    }
                    _ => {
                        return Err(rt(
                            param.line,
                            param.col,
                            format!("`{}` expects a port constructor", param.name),
                        ));
                    }
                }
            }
            self.ports.push(PortInst {
                param: param.name.clone(),
                decl: decl.name,
                audit: decl.audit,
                state,
                calls: Vec::new(),
                scripts,
            });
        }
        Ok(())
    }

    fn exec_stmts(&mut self, stmts: &[Stmt]) -> Result<Flow, Fail> {
        for stmt in stmts {
            match self.exec_stmt(stmt)? {
                Flow::Next => {}
                other => return Ok(other),
            }
        }
        Ok(Flow::Next)
    }

    fn exec_stmt(&mut self, stmt: &Stmt) -> Result<Flow, Fail> {
        let (line, col) = stmt_pos(stmt);
        self.burn(line, col)?;
        match stmt {
            Stmt::Expr { expr, .. } => {
                self.eval_expr(expr)?;
                Ok(Flow::Next)
            }
            Stmt::Assign { target, value, .. } => {
                let value = self.eval_expr(value)?;
                self.assign(target, value, line, col)?;
                Ok(Flow::Next)
            }
            Stmt::Return { value, .. } => Ok(Flow::Return(self.eval_expr(value)?)),
            Stmt::Raise { variant, args, .. } => {
                let fields = self.raise_fields(variant, args, line, col)?;
                Ok(Flow::Raise(Raised {
                    variant: variant.clone(),
                    fields,
                }))
            }
            Stmt::If {
                arms, else_body, ..
            } => {
                for (cond, body) in arms {
                    if self.eval_bool(cond)? {
                        return self.exec_stmts(body);
                    }
                }
                if let Some(body) = else_body {
                    self.exec_stmts(body)
                } else {
                    Ok(Flow::Next)
                }
            }
            Stmt::While { cond, body, .. } => {
                loop {
                    self.burn(line, col)?;
                    if !self.eval_bool(cond)? {
                        break;
                    }
                    match self.exec_stmts(body)? {
                        Flow::Next => {}
                        other => return Ok(other),
                    }
                }
                Ok(Flow::Next)
            }
            Stmt::For {
                target, iter, body, ..
            } => {
                let iter = self.eval_expr(iter)?;
                let items = iterate(&iter).map_err(|m| rt(line, col, m))?;
                for item in items {
                    self.burn(line, col)?;
                    self.bind_target(target, item, line, col)?;
                    match self.exec_stmts(body)? {
                        Flow::Next => {}
                        other => return Ok(other),
                    }
                }
                Ok(Flow::Next)
            }
            Stmt::Def {
                name,
                params,
                body,
                line,
                col,
            } => {
                let def = WrDef {
                    name: name.clone(),
                    params: params.clone(),
                    body: body.clone(),
                    line: *line,
                    col: *col,
                };
                self.defs
                    .last_mut()
                    .expect("defs")
                    .insert(name.clone(), def);
                Ok(Flow::Next)
            }
        }
    }

    fn assign(&mut self, target: &Expr, value: Value, line: u32, col: u32) -> Result<(), Fail> {
        let (root, raw) = lvalue_path(target).map_err(|m| rt(line, col, m))?;
        if raw.is_empty() {
            self.bind(&root, value);
            return Ok(());
        }
        let mut steps = Vec::new();
        for step in raw {
            match step {
                RawStep::Attr(name) => steps.push(SetStep::Attr(name)),
                RawStep::Index(expr) => steps.push(SetStep::Index(self.eval_expr(expr)?)),
            }
        }
        let mut current = self
            .lookup(&root)
            .ok_or_else(|| rt(line, col, format!("unknown name `{root}`")))?;
        write_path(&mut current, &steps, value).map_err(|m| rt(line, col, m))?;
        self.rebind(&root, current);
        Ok(())
    }

    fn bind_target(
        &mut self,
        target: &Target,
        value: Value,
        line: u32,
        col: u32,
    ) -> Result<(), Fail> {
        match target {
            Target::Name(name) => {
                self.bind(name, value);
                Ok(())
            }
            Target::Tuple(names) => {
                let items = iterate(&value).map_err(|m| rt(line, col, m))?;
                if items.len() != names.len() {
                    return Err(rt(line, col, "cannot unpack this value"));
                }
                for (name, item) in names.iter().zip(items) {
                    self.bind(name, item);
                }
                Ok(())
            }
        }
    }

    fn eval_bool(&mut self, expr: &Expr) -> Result<bool, Fail> {
        let value = self.eval_expr(expr)?;
        as_bool(&value, expr.line, expr.col)
    }

    fn eval_expr(&mut self, expr: &Expr) -> Result<Value, Fail> {
        self.burn(expr.line, expr.col)?;
        match &expr.kind {
            ExprKind::Int(n) => Ok(Value::Int(*n)),
            ExprKind::Float(n) => Ok(Value::Float(*n)),
            ExprKind::Str(s) => Ok(Value::Str(s.clone())),
            ExprKind::Bool(b) => Ok(Value::Bool(*b)),
            ExprKind::None => Ok(Value::None),
            ExprKind::FStr(parts) => self.eval_fstr(parts),
            ExprKind::Name(name) => self.eval_name(name, expr.line, expr.col),
            ExprKind::List(xs) => self.eval_list(xs),
            ExprKind::Set(xs) => self.eval_set(xs),
            ExprKind::Map(entries) => self.eval_map(entries),
            ExprKind::Tuple(xs) => {
                let mut items = Vec::new();
                for item in xs {
                    items.push(self.eval_expr(item)?);
                }
                Ok(Value::Tuple(Rc::new(items)))
            }
            ExprKind::Call { func, args } => self.eval_call(func, args, expr.line, expr.col),
            ExprKind::Attr { obj, name } => {
                let recv = self.eval_expr(obj)?;
                attr_read(&recv, name).map_err(|m| rt(expr.line, expr.col, m))
            }
            ExprKind::Index { obj, index } => {
                let recv = self.eval_expr(obj)?;
                let index = self.eval_expr(index)?;
                index_value(&recv, &index).map_err(|m| rt(expr.line, expr.col, m))
            }
            ExprKind::Slice { obj, lo, hi } => {
                self.eval_slice(obj, lo.as_deref(), hi.as_deref(), expr.line, expr.col)
            }
            ExprKind::Unary { op, operand } => self.eval_unary(*op, operand, expr.line, expr.col),
            ExprKind::Binary { op, left, right } => {
                self.eval_binary(*op, left, right, expr.line, expr.col)
            }
            ExprKind::Compare { first, rest } => {
                self.eval_compare(first, rest, expr.line, expr.col)
            }
            ExprKind::IfElse {
                cond,
                then_expr,
                else_expr,
            } => {
                if self.eval_bool(cond)? {
                    self.eval_expr(then_expr)
                } else {
                    self.eval_expr(else_expr)
                }
            }
            ExprKind::Comp {
                kind,
                elt,
                value,
                clauses,
            } => self.eval_comp(*kind, elt, value.as_deref(), clauses, expr.line, expr.col),
            ExprKind::Is { operand, variant } => {
                let value = self.eval_expr(operand)?;
                match value {
                    Value::Variant { name, .. } => Ok(Value::Bool(name == *variant)),
                    _ => Err(rt(expr.line, expr.col, "`is` expects an enum value")),
                }
            }
        }
    }

    fn eval_name(&mut self, name: &str, line: u32, col: u32) -> Result<Value, Fail> {
        if let Some(value) = self.lookup(name) {
            return Ok(value);
        }
        if let Some(variant) = self.contract.find_variant(name) {
            if variant.fields.is_empty() {
                return Ok(Value::Variant {
                    name: name.to_string(),
                    fields: Rc::new(Vec::new()),
                });
            }
            return Err(rt(line, col, format!("`{name}` needs field arguments")));
        }
        Err(rt(line, col, format!("unknown name `{name}`")))
    }

    fn eval_list(&mut self, xs: &[Expr]) -> Result<Value, Fail> {
        let mut items = Vec::new();
        for item in xs {
            items.push(self.eval_expr(item)?);
        }
        Ok(Value::List(Rc::new(items)))
    }

    fn eval_set(&mut self, xs: &[Expr]) -> Result<Value, Fail> {
        let mut items = Vec::new();
        for item in xs {
            let value = self.eval_expr(item)?;
            if !items.iter().any(|have| have == &value) {
                items.push(value);
            }
        }
        Ok(Value::Set(Rc::new(items)))
    }

    fn eval_map(&mut self, entries: &[(Expr, Expr)]) -> Result<Value, Fail> {
        let mut out = Vec::new();
        for (key, value) in entries {
            let key = self.eval_expr(key)?;
            let value = self.eval_expr(value)?;
            if let Some(pos) = out.iter().position(|(k, _)| k == &key) {
                out[pos].1 = value;
            } else {
                out.push((key, value));
            }
        }
        Ok(Value::Map(Rc::new(out)))
    }

    fn eval_fstr(&mut self, parts: &[FPart]) -> Result<Value, Fail> {
        let mut out = String::new();
        for part in parts {
            match part {
                FPart::Lit(text) => out.push_str(text),
                FPart::Expr(expr) => out.push_str(&display_plain(&self.eval_expr(expr)?)),
            }
        }
        Ok(Value::Str(out))
    }

    fn eval_unary(
        &mut self,
        op: UnaryOp,
        operand: &Expr,
        line: u32,
        col: u32,
    ) -> Result<Value, Fail> {
        let value = self.eval_expr(operand)?;
        match op {
            UnaryOp::Not => Ok(Value::Bool(!as_bool(&value, line, col)?)),
            UnaryOp::Neg => neg_value(&value).map_err(|m| rt(line, col, m)),
        }
    }

    fn eval_binary(
        &mut self,
        op: BinOp,
        left: &Expr,
        right: &Expr,
        line: u32,
        col: u32,
    ) -> Result<Value, Fail> {
        match op {
            BinOp::And => {
                if !self.eval_bool(left)? {
                    return Ok(Value::Bool(false));
                }
                Ok(Value::Bool(self.eval_bool(right)?))
            }
            BinOp::Or => {
                if self.eval_bool(left)? {
                    return Ok(Value::Bool(true));
                }
                Ok(Value::Bool(self.eval_bool(right)?))
            }
            BinOp::Implies => {
                if !self.eval_bool(left)? {
                    return Ok(Value::Bool(true));
                }
                Ok(Value::Bool(self.eval_bool(right)?))
            }
            _ => {
                let l = self.eval_expr(left)?;
                let r = self.eval_expr(right)?;
                binop(op, &l, &r).map_err(|m| rt(line, col, m))
            }
        }
    }

    fn eval_compare(
        &mut self,
        first: &Expr,
        rest: &[(CmpOp, Expr)],
        line: u32,
        col: u32,
    ) -> Result<Value, Fail> {
        let mut left = self.eval_expr(first)?;
        for (op, right_expr) in rest {
            let right = self.eval_expr(right_expr)?;
            let ok = cmp_op(*op, &left, &right).map_err(|m| rt(line, col, m))?;
            if !ok {
                return Ok(Value::Bool(false));
            }
            left = right;
        }
        Ok(Value::Bool(true))
    }

    fn eval_slice(
        &mut self,
        obj: &Expr,
        lo: Option<&Expr>,
        hi: Option<&Expr>,
        line: u32,
        col: u32,
    ) -> Result<Value, Fail> {
        let recv = self.eval_expr(obj)?;
        let lo = match lo {
            Some(expr) => Some(expect_int(&self.eval_expr(expr)?, line, col)?),
            None => None,
        };
        let hi = match hi {
            Some(expr) => Some(expect_int(&self.eval_expr(expr)?, line, col)?),
            None => None,
        };
        slice_value(&recv, lo, hi).map_err(|m| rt(line, col, m))
    }

    fn eval_comp(
        &mut self,
        kind: CompKind,
        elt: &Expr,
        value: Option<&Expr>,
        clauses: &[CompClause],
        line: u32,
        col: u32,
    ) -> Result<Value, Fail> {
        self.scopes.push(HashMap::new());
        let mut list = Vec::new();
        let mut set = Vec::new();
        let mut map = Vec::new();
        let result = self.comp_at(
            clauses, 0, elt, value, kind, &mut list, &mut set, &mut map, line, col,
        );
        self.scopes.pop();
        result?;
        Ok(match kind {
            CompKind::List | CompKind::Gen => Value::List(Rc::new(list)),
            CompKind::Set => Value::Set(Rc::new(set)),
            CompKind::Map => Value::Map(Rc::new(map)),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn comp_at(
        &mut self,
        clauses: &[CompClause],
        index: usize,
        elt: &Expr,
        value: Option<&Expr>,
        kind: CompKind,
        list: &mut Vec<Value>,
        set: &mut Vec<Value>,
        map: &mut Vec<(Value, Value)>,
        line: u32,
        col: u32,
    ) -> Result<(), Fail> {
        if index == clauses.len() {
            let key = self.eval_expr(elt)?;
            match kind {
                CompKind::List | CompKind::Gen => list.push(key),
                CompKind::Set => {
                    if !set.iter().any(|v| v == &key) {
                        set.push(key);
                    }
                }
                CompKind::Map => {
                    let val = self.eval_expr(value.expect("map comprehension"))?;
                    if let Some(pos) = map.iter().position(|(k, _)| k == &key) {
                        map[pos].1 = val;
                    } else {
                        map.push((key, val));
                    }
                }
            }
            return Ok(());
        }
        let target = clauses[index].target.clone();
        let conds = clauses[index].conds.clone();
        let iter = self.eval_expr(&clauses[index].iter)?;
        let items = iterate(&iter).map_err(|m| rt(line, col, m))?;
        for item in items {
            self.burn(line, col)?;
            self.bind_target(&target, item, line, col)?;
            let mut keep = true;
            for cond in &conds {
                if !self.eval_bool(cond)? {
                    keep = false;
                    break;
                }
            }
            if keep {
                self.comp_at(
                    clauses,
                    index + 1,
                    elt,
                    value,
                    kind,
                    list,
                    set,
                    map,
                    line,
                    col,
                )?;
            }
        }
        Ok(())
    }

    fn eval_call(&mut self, func: &Expr, args: &[Arg], line: u32, col: u32) -> Result<Value, Fail> {
        match &func.kind {
            ExprKind::Name(name) => self.eval_named(name, args, line, col),
            ExprKind::Attr { obj, name } => {
                let recv = self.eval_expr(obj)?;
                if let Value::Port(index) = recv {
                    let (pos, kw) = self.eval_arg_list(args)?;
                    return self.call_port_args(index, name, pos, kw, line, col);
                }
                let mut vals = Vec::new();
                for arg in args {
                    if arg.name.is_some() {
                        return Err(rt(line, col, "this method does not take keyword arguments"));
                    }
                    vals.push(self.eval_expr(&arg.value)?);
                }
                self.dispatch_method(recv, name, vals, line, col)
            }
            _ => Err(rt(line, col, "not callable")),
        }
    }

    fn eval_named(&mut self, name: &str, args: &[Arg], line: u32, col: u32) -> Result<Value, Fail> {
        if is_fold_name(name) {
            return self.call_fold(name, args, line, col);
        }
        if let Some(def) = self.find_def(name) {
            let (pos, kw) = self.eval_arg_list(args)?;
            let bound = bind_params(&def.params, pos, kw).map_err(|m| rt(line, col, m))?;
            return self.call_wr_def(&def, &bound, line, col);
        }
        if let Some(def) = self.contract.defs.iter().find(|d| d.name == name).cloned() {
            let (pos, kw) = self.eval_arg_list(args)?;
            return self.call_contract_def(&def, pos, kw, line, col);
        }
        if builtin_arity(name).is_some() {
            return self.call_builtin(name, args, line, col);
        }
        if self.contract.record_fields(name).is_some() {
            return self.construct_record(name, args, line, col);
        }
        if self.contract.find_variant(name).is_some() {
            return self.construct_variant(name, args, line, col);
        }
        if self.contract.port_decl(name).is_some() {
            if !self.example {
                return Err(rt(
                    line,
                    col,
                    format!("`{name}` is a port type, not a value"),
                ));
            }
            return self.construct_port_spec(name, args, line, col);
        }
        if let Some(fun) = self.wr.function(name).cloned() {
            let (pos, kw) = self.eval_arg_list(args)?;
            return self.invoke_fn(&fun, pos, kw, line, col);
        }
        Err(rt(line, col, format!("unknown name `{name}`")))
    }

    fn eval_arg_list(&mut self, args: &[Arg]) -> Result<ArgList, Fail> {
        let mut pos = Vec::new();
        let mut kw = Vec::new();
        let mut saw_kw = false;
        for arg in args {
            let value = self.eval_expr(&arg.value)?;
            if let Some(name) = &arg.name {
                saw_kw = true;
                kw.push((name.clone(), value));
            } else if saw_kw {
                return Err(rt(
                    arg.value.line,
                    arg.value.col,
                    "positional argument follows a keyword argument",
                ));
            } else {
                pos.push(value);
            }
        }
        Ok((pos, kw))
    }

    fn call_builtin(
        &mut self,
        name: &str,
        args: &[Arg],
        line: u32,
        col: u32,
    ) -> Result<Value, Fail> {
        if args.iter().any(|a| a.name.is_some()) {
            return Err(rt(
                line,
                col,
                format!("`{name}` does not take keyword arguments"),
            ));
        }
        let mut vals = Vec::new();
        for arg in args {
            vals.push(self.eval_expr(&arg.value)?);
        }
        apply_builtin(name, vals).map_err(|m| rt(line, col, m))
    }

    fn call_fold(&mut self, name: &str, args: &[Arg], line: u32, col: u32) -> Result<Value, Fail> {
        if args.len() != 3 || args.iter().any(|a| a.name.is_some()) {
            return Err(rt(
                line,
                col,
                format!("`{name}` expects 3 positional arguments"),
            ));
        }
        let ExprKind::Name(step) = &args[0].value.kind else {
            return Err(rt(line, col, format!("`{name}` step must be a def name")));
        };
        let init = self.eval_expr(&args[1].value)?;
        let xs = self.eval_expr(&args[2].value)?;
        let items = iterate(&xs).map_err(|m| rt(line, col, m))?;
        if name == "fold" {
            let mut acc = init;
            for item in items {
                self.burn(line, col)?;
                acc = self.call_def_by_name(step, vec![acc, item], line, col)?;
            }
            Ok(acc)
        } else {
            let mut acc = init;
            let mut out = Vec::new();
            for item in items {
                self.burn(line, col)?;
                acc = self.call_def_by_name(step, vec![acc, item], line, col)?;
                out.push(acc.clone());
            }
            Ok(Value::List(Rc::new(out)))
        }
    }

    fn call_def_by_name(
        &mut self,
        name: &str,
        args: Vec<Value>,
        line: u32,
        col: u32,
    ) -> Result<Value, Fail> {
        if let Some(def) = self.find_def(name) {
            return self.call_wr_def(&def, &args, line, col);
        }
        if let Some(def) = self.contract.defs.iter().find(|d| d.name == name).cloned() {
            return self.call_contract_def(&def, args, Vec::new(), line, col);
        }
        Err(rt(line, col, format!("unknown def `{name}`")))
    }

    fn call_wr_def(
        &mut self,
        def: &WrDef,
        args: &[Value],
        line: u32,
        col: u32,
    ) -> Result<Value, Fail> {
        if args.len() != def.params.len() {
            return Err(rt(
                line,
                col,
                format!("{} expects {} arguments", def.name, def.params.len()),
            ));
        }
        self.depth += 1;
        if self.depth > DEPTH_LIMIT {
            self.depth -= 1;
            return Err(rt(line, col, "call depth exceeded"));
        }
        let mut scope = HashMap::new();
        for (param, arg) in def.params.iter().zip(args) {
            scope.insert(param.clone(), arg.clone());
        }
        self.scopes.push(scope);
        self.defs.push(HashMap::new());
        let body = def.body.clone();
        let flow = self.exec_stmts(&body);
        self.scopes.pop();
        self.defs.pop();
        self.depth -= 1;
        match flow? {
            Flow::Return(value) => Ok(value),
            Flow::Raise(raised) => Err(Fail::Raised(raised)),
            Flow::Next => Err(rt(
                def.line,
                def.col,
                format!("{} did not return", def.name),
            )),
        }
    }

    fn call_contract_def(
        &mut self,
        def: &DefDecl,
        pos: Vec<Value>,
        kw: Vec<(String, Value)>,
        line: u32,
        col: u32,
    ) -> Result<Value, Fail> {
        let params: Vec<String> = def.params.iter().map(|p| p.name.clone()).collect();
        let args = bind_params(&params, pos, kw).map_err(|m| rt(line, col, m))?;
        self.depth += 1;
        if self.depth > DEPTH_LIMIT {
            self.depth -= 1;
            return Err(rt(line, col, "call depth exceeded"));
        }
        let mut scope = HashMap::new();
        for (param, arg) in params.iter().zip(args) {
            scope.insert(param.clone(), arg);
        }
        self.scopes.push(scope);
        let body = def.body.clone();
        let flow = self.exec_stmts(&body);
        self.scopes.pop();
        self.depth -= 1;
        match flow? {
            Flow::Return(value) => Ok(value),
            Flow::Raise(raised) => Err(Fail::Raised(raised)),
            Flow::Next => Err(rt(
                def.line,
                def.col,
                format!("{} did not return", def.name),
            )),
        }
    }

    fn construct_record(
        &mut self,
        name: &str,
        args: &[Arg],
        line: u32,
        col: u32,
    ) -> Result<Value, Fail> {
        let fields = self.contract.record_fields(name).expect("record").to_vec();
        let (pos, kw) = self.eval_arg_list(args)?;
        if !pos.is_empty() {
            return Err(rt(line, col, format!("{name} takes keyword arguments")));
        }
        let mut out = Vec::new();
        let mut seen = HashMap::<String, Value>::new();
        for (key, value) in kw {
            if !fields.iter().any(|f| f.name == key) {
                return Err(rt(line, col, format!("{name} has no field `{key}`")));
            }
            if seen.insert(key.clone(), value).is_some() {
                return Err(rt(line, col, format!("duplicate field `{key}`")));
            }
        }
        for field in &fields {
            let Some(value) = seen.remove(&field.name) else {
                return Err(rt(line, col, format!("{name} is missing `{}`", field.name)));
            };
            out.push((field.name.clone(), value));
        }
        Ok(Value::Record {
            name: name.to_string(),
            fields: Rc::new(out),
        })
    }

    fn construct_variant(
        &mut self,
        name: &str,
        args: &[Arg],
        line: u32,
        col: u32,
    ) -> Result<Value, Fail> {
        let variant = self.contract.find_variant(name).expect("variant").clone();
        if variant.fields.is_empty() {
            if !args.is_empty() {
                return Err(rt(line, col, format!("{name} takes no fields")));
            }
            return Ok(Value::Variant {
                name: name.to_string(),
                fields: Rc::new(Vec::new()),
            });
        }
        let fields = variant.fields;
        let (pos, kw) = self.eval_arg_list(args)?;
        if !pos.is_empty() {
            return Err(rt(line, col, format!("{name} takes keyword arguments")));
        }
        let mut out = Vec::new();
        let mut seen = HashMap::<String, Value>::new();
        for (key, value) in kw {
            if !fields.iter().any(|f| f.name == key) {
                return Err(rt(line, col, format!("{name} has no field `{key}`")));
            }
            if seen.insert(key.clone(), value).is_some() {
                return Err(rt(line, col, format!("duplicate field `{key}`")));
            }
        }
        for field in &fields {
            let Some(value) = seen.remove(&field.name) else {
                return Err(rt(line, col, format!("{name} is missing `{}`", field.name)));
            };
            out.push((field.name.clone(), value));
        }
        Ok(Value::Variant {
            name: name.to_string(),
            fields: Rc::new(out),
        })
    }

    fn construct_port_spec(
        &mut self,
        name: &str,
        args: &[Arg],
        line: u32,
        col: u32,
    ) -> Result<Value, Fail> {
        let decl = self.contract.port_decl(name).expect("port").clone();
        let (pos, kw) = self.eval_arg_list(args)?;
        if !pos.is_empty() {
            return Err(rt(line, col, "port constructors take keyword arguments"));
        }
        let mut state = Vec::new();
        let mut scripts = Vec::new();
        for (key, value) in kw {
            if decl.state.iter().any(|s| s.name == key) {
                state.push((key, value));
            } else if decl
                .methods
                .iter()
                .any(|m| m.name == key && m.body.is_none() && m.ret.is_some())
            {
                let Value::List(items) = value else {
                    return Err(rt(line, col, format!("`{key}` script must be a list")));
                };
                scripts.push((key, items.as_ref().clone()));
            } else {
                return Err(rt(
                    line,
                    col,
                    format!("`{name}` has no state or source `{key}`"),
                ));
            }
        }
        Ok(Value::PortSpec {
            port_type: name.to_string(),
            state,
            scripts,
        })
    }

    fn raise_fields(
        &mut self,
        variant: &str,
        args: &[Arg],
        line: u32,
        col: u32,
    ) -> Result<Vec<(String, Value)>, Fail> {
        let Some(found) = self.contract.find_variant(variant).cloned() else {
            return Err(rt(line, col, format!("unknown variant `{variant}`")));
        };
        if found.fields.is_empty() {
            if !args.is_empty() {
                return Err(rt(line, col, format!("{variant} takes no fields")));
            }
            return Ok(Vec::new());
        }
        let value = self.construct_variant(variant, args, line, col)?;
        match value {
            Value::Variant { fields, .. } => Ok(fields.as_ref().clone()),
            _ => Err(rt(line, col, "expected a variant")),
        }
    }

    fn call_port_args(
        &mut self,
        index: u32,
        method: &str,
        pos: Vec<Value>,
        kw: Vec<(String, Value)>,
        line: u32,
        col: u32,
    ) -> Result<Value, Fail> {
        let decl_name = self.ports[index as usize].decl.clone();
        let decl = self.contract.port_decl(&decl_name).expect("port").clone();
        let Some(method_decl) = decl.methods.iter().find(|m| m.name == method) else {
            return Err(rt(
                line,
                col,
                format!("port `{decl_name}` has no method `{method}`"),
            ));
        };
        let params: Vec<String> = method_decl.params.iter().map(|p| p.name.clone()).collect();
        let args = bind_params(&params, pos, kw).map_err(|m| rt(line, col, m))?;
        self.call_port(index, method, args, line, col)
    }

    fn call_port(
        &mut self,
        index: u32,
        method: &str,
        args: Vec<Value>,
        line: u32,
        col: u32,
    ) -> Result<Value, Fail> {
        let slot = index as usize;
        let param_name = self.ports[slot].param.clone();
        let audit = self.ports[slot].audit;
        let decl_name = self.ports[slot].decl.clone();
        let effects = self.effects.last().cloned().unwrap_or_default();
        if !effects.iter().any(|name| name == &param_name) {
            return Err(rt(
                line,
                col,
                format!("port `{param_name}` is not in effects"),
            ));
        }
        let decl = self.contract.port_decl(&decl_name).expect("port").clone();
        let Some(method_decl) = decl.methods.iter().find(|m| m.name == method).cloned() else {
            return Err(rt(
                line,
                col,
                format!("port `{decl_name}` has no method `{method}`"),
            ));
        };
        if args.len() != method_decl.params.len() {
            return Err(rt(
                line,
                col,
                format!(
                    "`{param_name}.{method}` expects {} arguments",
                    method_decl.params.len()
                ),
            ));
        }
        let state_names: Vec<String> = decl.state.iter().map(|s| s.name.clone()).collect();
        let result = if let Some(body) = method_decl.body.clone() {
            self.exec_model(slot, &method_decl.params, &body, &args, &state_names)?
        } else if let Some(ret) = &method_decl.ret {
            self.next_script(slot, method, ret, line, col)?
        } else {
            Value::None
        };
        let text = render_call(&param_name, method, &args);
        self.ports[slot].calls.push(text.clone());
        self.log.push(LoggedCall { audit, text });
        Ok(result)
    }

    fn next_script(
        &mut self,
        index: usize,
        method: &str,
        ret: &TypeExpr,
        line: u32,
        col: u32,
    ) -> Result<Value, Fail> {
        if let Some(script) = self.ports[index].scripts.get_mut(method)
            && script.pos < script.values.len()
        {
            let value = script.values[script.pos].clone();
            script.pos += 1;
            return Ok(value);
        }
        zero_of(ret, self.contract).map_err(|m| rt(line, col, m))
    }

    fn exec_model(
        &mut self,
        index: usize,
        params: &[Param],
        body: &[Stmt],
        args: &[Value],
        state_names: &[String],
    ) -> Result<Value, Fail> {
        let state = self.ports[index].state.clone();
        let mut scope = HashMap::new();
        for (param, arg) in params.iter().zip(args) {
            scope.insert(param.name.clone(), arg.clone());
        }
        for (name, value) in &state {
            scope.insert(name.clone(), value.clone());
        }
        self.scopes.push(scope);
        let flow = self.exec_stmts(body);
        let commit = matches!(flow, Ok(Flow::Return(_)) | Ok(Flow::Next));
        if commit {
            let new_state = state_names
                .iter()
                .map(|name| (name.clone(), self.lookup(name).unwrap_or(Value::None)))
                .collect();
            self.ports[index].state = new_state;
        }
        self.scopes.pop();
        match flow {
            Ok(Flow::Return(value)) => Ok(value),
            Ok(Flow::Next) => Ok(Value::None),
            Ok(Flow::Raise(raised)) => Err(Fail::Raised(raised)),
            Err(err) => Err(err),
        }
    }

    fn dispatch_method(
        &mut self,
        recv: Value,
        name: &str,
        args: Vec<Value>,
        line: u32,
        col: u32,
    ) -> Result<Value, Fail> {
        let result = match &recv {
            Value::Str(_) => str_method(&recv, name, &args),
            Value::Map(_) => map_method(&recv, name, &args),
            Value::List(_) | Value::Tuple(_) => seq_method(&recv, name, &args),
            _ => Err(format!("no method `{name}`")),
        };
        result.map_err(|m| rt(line, col, m))
    }
}

fn rt(line: u32, col: u32, message: impl Into<String>) -> Fail {
    Fail::Runtime {
        line,
        col,
        message: message.into(),
    }
}

fn runtime(file: &str, line: u32, col: u32, message: impl Into<String>) -> RunError {
    RunError::Runtime {
        file: file.to_string(),
        line,
        col,
        message: message.into(),
    }
}

fn split_args(
    cf: &FnDecl,
    contract: &Contract,
    positional: Vec<Value>,
    keywords: Vec<(String, Value)>,
) -> Result<SplitArgs, String> {
    let value_params: Vec<&Param> = cf
        .params
        .iter()
        .filter(|p| !contract.is_port_param(p))
        .collect();
    let mut kw: HashMap<String, Value> = keywords.into_iter().collect();
    let mut filled: Vec<Option<Value>> = value_params.iter().map(|_| None).collect();
    for (i, param) in value_params.iter().enumerate() {
        if let Some(value) = kw.remove(&param.name) {
            filled[i] = Some(value);
        }
    }
    let mut pos_i = 0usize;
    for slot in &mut filled {
        if slot.is_some() {
            continue;
        }
        if pos_i >= positional.len() {
            return Err("missing argument".into());
        }
        *slot = Some(positional[pos_i].clone());
        pos_i += 1;
    }
    if pos_i != positional.len() {
        return Err("too many positional arguments".into());
    }
    let mut values = HashMap::new();
    for (param, slot) in value_params.iter().zip(filled) {
        values.insert(param.name.clone(), slot.expect("filled"));
    }
    let mut ports = HashMap::new();
    for param in &cf.params {
        if !contract.is_port_param(param) {
            continue;
        }
        if let Some(value) = kw.remove(&param.name) {
            ports.insert(param.name.clone(), value);
        }
    }
    if let Some((name, _)) = kw.into_iter().next() {
        return Err(format!("unexpected argument `{name}`"));
    }
    Ok((values, ports))
}

fn bind_params(
    params: &[String],
    positional: Vec<Value>,
    keywords: Vec<(String, Value)>,
) -> Result<Vec<Value>, String> {
    let mut slots: Vec<Option<Value>> = params.iter().map(|_| None).collect();
    let mut kw: HashMap<String, Value> = HashMap::new();
    for (name, value) in keywords {
        if !params.iter().any(|p| p == &name) {
            return Err(format!("unexpected argument `{name}`"));
        }
        if kw.insert(name.clone(), value).is_some() {
            return Err(format!("duplicate argument `{name}`"));
        }
    }
    if positional.len() + kw.len() != params.len() && positional.len() > params.len() {
        return Err(format!("expected {} arguments", params.len()));
    }
    for (i, value) in positional.into_iter().enumerate() {
        if i >= params.len() {
            return Err(format!("expected {} arguments", params.len()));
        }
        if kw.contains_key(&params[i]) {
            return Err(format!("`{}` specified twice", params[i]));
        }
        slots[i] = Some(value);
    }
    for (i, param) in params.iter().enumerate() {
        if slots[i].is_none() {
            if let Some(value) = kw.remove(param) {
                slots[i] = Some(value);
            } else {
                return Err(format!("missing argument `{param}`"));
            }
        }
    }
    if !kw.is_empty() {
        return Err("too many arguments".into());
    }
    Ok(slots.into_iter().map(|s| s.expect("bound")).collect())
}

enum RawStep<'a> {
    Attr(String),
    Index(&'a Expr),
}

fn lvalue_path(expr: &Expr) -> Result<(String, Vec<RawStep<'_>>), String> {
    let mut steps = Vec::new();
    let mut cur = expr;
    loop {
        match &cur.kind {
            ExprKind::Name(name) => {
                steps.reverse();
                return Ok((name.clone(), steps));
            }
            ExprKind::Attr { obj, name } => {
                steps.push(RawStep::Attr(name.clone()));
                cur = obj;
            }
            ExprKind::Index { obj, index } => {
                steps.push(RawStep::Index(index));
                cur = obj;
            }
            _ => return Err("assignment target must be a local".into()),
        }
    }
}

fn as_bool(value: &Value, line: u32, col: u32) -> Result<bool, Fail> {
    match value {
        Value::Bool(b) => Ok(*b),
        _ => Err(rt(line, col, "condition must be a bool")),
    }
}

fn expect_int(value: &Value, line: u32, col: u32) -> Result<i128, Fail> {
    match value {
        Value::Int(n) => Ok(*n),
        _ => Err(rt(line, col, "expected an int")),
    }
}

fn attr_read(value: &Value, name: &str) -> Result<Value, String> {
    match value {
        Value::Record { fields, .. } | Value::Variant { fields, .. } => fields
            .iter()
            .find(|(field, _)| field == name)
            .map(|(_, v)| v.clone())
            .ok_or_else(|| format!("no field `{name}`")),
        _ => Err(format!("no field `{name}`")),
    }
}

fn index_value(value: &Value, index: &Value) -> Result<Value, String> {
    match value {
        Value::List(xs) | Value::Tuple(xs) => {
            let i = index_usize(index, xs.len())?;
            Ok(xs[i].clone())
        }
        Value::Str(s) => {
            let chars: Vec<char> = s.chars().collect();
            let i = index_usize(index, chars.len())?;
            Ok(Value::Str(chars[i].to_string()))
        }
        Value::Map(xs) => xs
            .iter()
            .find(|(k, _)| k == index)
            .map(|(_, v)| v.clone())
            .ok_or_else(|| "missing key".into()),
        _ => Err("not indexable".into()),
    }
}

fn slice_value(value: &Value, lo: Option<i128>, hi: Option<i128>) -> Result<Value, String> {
    match value {
        Value::List(xs) => {
            let (a, b) = slice_range(xs.len(), lo, hi);
            Ok(Value::List(Rc::new(xs[a..b].to_vec())))
        }
        Value::Tuple(xs) => {
            let (a, b) = slice_range(xs.len(), lo, hi);
            Ok(Value::Tuple(Rc::new(xs[a..b].to_vec())))
        }
        Value::Str(s) => {
            let chars: Vec<char> = s.chars().collect();
            let (a, b) = slice_range(chars.len(), lo, hi);
            Ok(Value::Str(chars[a..b].iter().collect()))
        }
        _ => Err("not sliceable".into()),
    }
}

fn iterate(value: &Value) -> Result<Vec<Value>, String> {
    match value {
        Value::List(xs) | Value::Tuple(xs) | Value::Set(xs) => Ok(xs.as_ref().clone()),
        Value::Map(xs) => Ok(xs.iter().map(|(k, _)| k.clone()).collect()),
        Value::Str(s) => Ok(s.chars().map(|c| Value::Str(c.to_string())).collect()),
        _ => Err("not iterable".into()),
    }
}

fn neg_value(value: &Value) -> Result<Value, String> {
    match value {
        Value::Int(n) => Ok(Value::Int(n.checked_neg().ok_or("overflow")?)),
        Value::Float(n) => Ok(Value::Float(-n)),
        _ => Err("unary minus expects a number".into()),
    }
}

fn binop(op: BinOp, left: &Value, right: &Value) -> Result<Value, String> {
    match op {
        BinOp::Add => add_values(left, right),
        BinOp::Sub => num_op(op, left, right),
        BinOp::Mul => num_op(op, left, right),
        BinOp::Div => div_values(left, right),
        BinOp::FloorDiv => floor_div_values(left, right),
        BinOp::Mod => mod_values(left, right),
        BinOp::Pow => pow_values(left, right),
        BinOp::BitOr => or_values(left, right),
        BinOp::BitAnd => and_values(left, right),
        BinOp::And | BinOp::Or | BinOp::Implies => Err("internal boolean op".into()),
    }
}

fn add_values(left: &Value, right: &Value) -> Result<Value, String> {
    match (left, right) {
        (Value::Str(a), Value::Str(b)) => Ok(Value::Str(format!("{a}{b}"))),
        (Value::List(a), Value::List(b)) => {
            let mut out = a.as_ref().clone();
            out.extend(b.iter().cloned());
            Ok(Value::List(Rc::new(out)))
        }
        (Value::Tuple(a), Value::Tuple(b)) => {
            let mut out = a.as_ref().clone();
            out.extend(b.iter().cloned());
            Ok(Value::Tuple(Rc::new(out)))
        }
        _ => num_op(BinOp::Add, left, right),
    }
}

fn or_values(left: &Value, right: &Value) -> Result<Value, String> {
    match (left, right) {
        (Value::Map(a), Value::Map(b)) => Ok(Value::Map(Rc::new(merge_maps(a, b)))),
        (Value::Set(a), Value::Set(b)) => Ok(Value::Set(Rc::new(union_sets(a, b)))),
        _ => Err("`|` expects two maps or two sets".into()),
    }
}

fn and_values(left: &Value, right: &Value) -> Result<Value, String> {
    match (left, right) {
        (Value::Set(a), Value::Set(b)) => Ok(Value::Set(Rc::new(
            a.iter()
                .filter(|v| b.iter().any(|w| w == *v))
                .cloned()
                .collect(),
        ))),
        _ => Err("`&` expects two sets".into()),
    }
}

fn merge_maps(left: &[(Value, Value)], right: &[(Value, Value)]) -> Vec<(Value, Value)> {
    let mut out = left.to_vec();
    for (key, value) in right {
        if let Some(pos) = out.iter().position(|(k, _)| k == key) {
            out[pos].1 = value.clone();
        } else {
            out.push((key.clone(), value.clone()));
        }
    }
    out
}

fn union_sets(left: &[Value], right: &[Value]) -> Vec<Value> {
    let mut out = left.to_vec();
    for value in right {
        if !out.iter().any(|v| v == value) {
            out.push(value.clone());
        }
    }
    out
}

fn num_op(op: BinOp, left: &Value, right: &Value) -> Result<Value, String> {
    match (left, right) {
        (Value::Int(a), Value::Int(b)) => int_op(op, *a, *b).map(Value::Int),
        (Value::Float(a), Value::Float(b)) => float_op(op, *a, *b).map(Value::Float),
        (Value::Int(a), Value::Float(b)) => float_op(op, *a as f64, *b).map(Value::Float),
        (Value::Float(a), Value::Int(b)) => float_op(op, *a, *b as f64).map(Value::Float),
        _ => Err("expected numbers".into()),
    }
}

fn int_op(op: BinOp, a: i128, b: i128) -> Result<i128, String> {
    match op {
        BinOp::Add => a.checked_add(b).ok_or_else(|| "overflow".into()),
        BinOp::Sub => a.checked_sub(b).ok_or_else(|| "overflow".into()),
        BinOp::Mul => a.checked_mul(b).ok_or_else(|| "overflow".into()),
        _ => Err("not an integer operation".into()),
    }
}

fn float_op(op: BinOp, a: f64, b: f64) -> Result<f64, String> {
    let v = match op {
        BinOp::Add => a + b,
        BinOp::Sub => a - b,
        BinOp::Mul => a * b,
        _ => return Err("not a float operation".into()),
    };
    if v.is_finite() {
        Ok(v)
    } else {
        Err("float overflow".into())
    }
}

fn div_values(left: &Value, right: &Value) -> Result<Value, String> {
    match (left, right) {
        (Value::Float(a), Value::Float(b)) => {
            if *b == 0.0 {
                return Err("division by zero".into());
            }
            Ok(Value::Float(a / b))
        }
        _ => Err("`/` expects floats; use `//` for integers".into()),
    }
}

fn floor_div_values(left: &Value, right: &Value) -> Result<Value, String> {
    match (as_float_pair(left, right)?, left, right) {
        (None, Value::Int(a), Value::Int(b)) => Ok(Value::Int(floor_div_int(*a, *b)?)),
        (Some((a, b)), _, _) => {
            if b == 0.0 {
                return Err("division by zero".into());
            }
            Ok(Value::Float((a / b).floor()))
        }
        _ => Err("`//` expects numbers".into()),
    }
}

/// `None` when both sides are ints. `Some` when at least one side is a float.
fn as_float_pair(left: &Value, right: &Value) -> Result<Option<(f64, f64)>, String> {
    match (left, right) {
        (Value::Int(_), Value::Int(_)) => Ok(None),
        (Value::Float(a), Value::Float(b)) => Ok(Some((*a, *b))),
        (Value::Int(a), Value::Float(b)) => Ok(Some((*a as f64, *b))),
        (Value::Float(a), Value::Int(b)) => Ok(Some((*a, *b as f64))),
        _ => Err("expected numbers".into()),
    }
}

fn floor_div_int(a: i128, b: i128) -> Result<i128, String> {
    if b == 0 {
        return Err("division by zero".into());
    }
    let q = a.checked_div(b).ok_or_else(|| "overflow".to_string())?;
    let r = a.checked_rem(b).ok_or_else(|| "overflow".to_string())?;
    if r != 0 && (a < 0) != (b < 0) {
        q.checked_sub(1).ok_or_else(|| "overflow".to_string())
    } else {
        Ok(q)
    }
}

fn mod_values(left: &Value, right: &Value) -> Result<Value, String> {
    match (left, right) {
        (Value::Int(a), Value::Int(b)) => Ok(Value::Int(mod_int(*a, *b)?)),
        (Value::Float(a), Value::Float(b)) => {
            if *b == 0.0 {
                return Err("modulo by zero".into());
            }
            Ok(Value::Float(a - b * (a / b).floor()))
        }
        _ => Err("`%` expects numbers".into()),
    }
}

fn mod_int(a: i128, b: i128) -> Result<i128, String> {
    if b == 0 {
        return Err("modulo by zero".into());
    }
    let r = a.checked_rem(b).ok_or_else(|| "overflow".to_string())?;
    if r != 0 && (a < 0) != (b < 0) {
        r.checked_add(b).ok_or_else(|| "overflow".to_string())
    } else {
        Ok(r)
    }
}

fn pow_values(left: &Value, right: &Value) -> Result<Value, String> {
    match (left, right) {
        (Value::Int(a), Value::Int(b)) => pow_int(*a, *b),
        (Value::Float(a), Value::Float(b)) => Ok(Value::Float(a.powf(*b))),
        (Value::Int(a), Value::Float(b)) => Ok(Value::Float((*a as f64).powf(*b))),
        (Value::Float(_), Value::Int(b)) => pow_values(left, &Value::Float(*b as f64)),
        _ => Err("`**` expects numbers".into()),
    }
}

fn pow_int(base: i128, exp: i128) -> Result<Value, String> {
    if exp < 0 {
        return Ok(Value::Float((base as f64).powf(exp as f64)));
    }
    let mut acc: i128 = 1;
    let mut b = base;
    let mut e = exp;
    while e > 0 {
        if e & 1 == 1 {
            acc = acc.checked_mul(b).ok_or_else(|| "overflow".to_string())?;
        }
        e >>= 1;
        if e > 0 {
            b = b.checked_mul(b).ok_or_else(|| "overflow".to_string())?;
        }
    }
    Ok(Value::Int(acc))
}

fn cmp_op(op: CmpOp, left: &Value, right: &Value) -> Result<bool, String> {
    use std::cmp::Ordering;
    match op {
        CmpOp::Eq => Ok(left == right),
        CmpOp::Ne => Ok(left != right),
        CmpOp::Lt => Ok(cmp_total(left, right)? == Ordering::Less),
        CmpOp::Le => {
            let ord = cmp_total(left, right)?;
            Ok(ord == Ordering::Less || ord == Ordering::Equal)
        }
        CmpOp::Gt => Ok(cmp_total(left, right)? == Ordering::Greater),
        CmpOp::Ge => {
            let ord = cmp_total(left, right)?;
            Ok(ord == Ordering::Greater || ord == Ordering::Equal)
        }
        CmpOp::In => contains(right, left),
        CmpOp::NotIn => Ok(!contains(right, left)?),
    }
}

fn contains(hay: &Value, needle: &Value) -> Result<bool, String> {
    match hay {
        Value::List(xs) | Value::Tuple(xs) | Value::Set(xs) => Ok(xs.iter().any(|v| v == needle)),
        Value::Map(xs) => Ok(xs.iter().any(|(k, _)| k == needle)),
        Value::Str(s) => match needle {
            Value::Str(n) => Ok(s.contains(n.as_str())),
            _ => Err("`in` on a string expects a string".into()),
        },
        _ => Err("right side of `in` is not a container".into()),
    }
}

fn apply_builtin(name: &str, args: Vec<Value>) -> Result<Value, String> {
    match name {
        "len" => len_value(&args[0]),
        "sum" => sum_value(&args[0]),
        "abs" => abs_value(&args[0]),
        "all" => all_value(&args[0]),
        "any" => any_value(&args[0]),
        "sorted" => Ok(Value::List(Rc::new(sort_values(iterate(&args[0])?)?))),
        "reversed" => reversed_value(&args[0]),
        "list" => Ok(Value::List(Rc::new(iterate(&args[0])?))),
        "set" => set_builtin(&args),
        "range" => range_value(&args),
        "enumerate" => enumerate_value(&args[0]),
        "zip" => zip_value(&args),
        "count" => count_value(&args[0], &args[1]),
        "unique" => unique_value(&args[0]),
        "is_sorted" => is_sorted_value(&args[0]),
        "min" => extreme(args, true),
        "max" => extreme(args, false),
        _ => Err(format!("unknown builtin `{name}`")),
    }
}

fn len_value(value: &Value) -> Result<Value, String> {
    let n = match value {
        Value::List(xs) | Value::Tuple(xs) => xs.len(),
        Value::Map(xs) => xs.len(),
        Value::Set(xs) => xs.len(),
        Value::Str(s) => s.chars().count(),
        _ => return Err("len expects a collection or string".into()),
    };
    Ok(Value::Int(n as i128))
}

fn sum_value(value: &Value) -> Result<Value, String> {
    let mut acc_i: i128 = 0;
    let mut acc_f = 0.0;
    let mut floats = false;
    for item in iterate(value)? {
        match item {
            Value::Int(n) if !floats => {
                acc_i = acc_i.checked_add(n).ok_or_else(|| "overflow".to_string())?;
            }
            Value::Int(n) => acc_f += n as f64,
            Value::Float(n) => {
                if !floats {
                    floats = true;
                    acc_f = acc_i as f64 + n;
                } else {
                    acc_f += n;
                }
            }
            _ => return Err("sum expects numbers".into()),
        }
    }
    if floats {
        Ok(Value::Float(acc_f))
    } else {
        Ok(Value::Int(acc_i))
    }
}

fn abs_value(value: &Value) -> Result<Value, String> {
    match value {
        Value::Int(n) => Ok(Value::Int(
            n.checked_abs().ok_or_else(|| "overflow".to_string())?,
        )),
        Value::Float(n) => Ok(Value::Float(n.abs())),
        _ => Err("abs expects a number".into()),
    }
}

fn all_value(value: &Value) -> Result<Value, String> {
    for item in iterate(value)? {
        match item {
            Value::Bool(true) => {}
            Value::Bool(false) => return Ok(Value::Bool(false)),
            _ => return Err("all expects bools".into()),
        }
    }
    Ok(Value::Bool(true))
}

fn any_value(value: &Value) -> Result<Value, String> {
    for item in iterate(value)? {
        match item {
            Value::Bool(false) => {}
            Value::Bool(true) => return Ok(Value::Bool(true)),
            _ => return Err("any expects bools".into()),
        }
    }
    Ok(Value::Bool(false))
}

fn reversed_value(value: &Value) -> Result<Value, String> {
    match value {
        Value::Str(s) => Ok(Value::Str(s.chars().rev().collect())),
        Value::List(xs) => {
            let mut items = xs.as_ref().clone();
            items.reverse();
            Ok(Value::List(Rc::new(items)))
        }
        Value::Tuple(xs) => {
            let mut items = xs.as_ref().clone();
            items.reverse();
            Ok(Value::Tuple(Rc::new(items)))
        }
        _ => Err("reversed expects a list, tuple, or string".into()),
    }
}

fn set_builtin(args: &[Value]) -> Result<Value, String> {
    if args.is_empty() {
        return Ok(Value::Set(Rc::new(Vec::new())));
    }
    let mut items = Vec::new();
    for item in iterate(&args[0])? {
        if !items.iter().any(|have| have == &item) {
            items.push(item);
        }
    }
    Ok(Value::Set(Rc::new(items)))
}

fn range_value(args: &[Value]) -> Result<Value, String> {
    let (start, stop, step) = match args {
        [Value::Int(stop)] => (0, *stop, 1),
        [Value::Int(start), Value::Int(stop)] => (*start, *stop, 1),
        [Value::Int(start), Value::Int(stop), Value::Int(step)] => (*start, *stop, *step),
        _ => return Err("range expects 1 to 3 ints".into()),
    };
    if step == 0 {
        return Err("range step must not be zero".into());
    }
    let mut out = Vec::new();
    let mut i = start;
    let mut guard = 0i32;
    while (step > 0 && i < stop) || (step < 0 && i > stop) {
        out.push(Value::Int(i));
        i = i.checked_add(step).ok_or_else(|| "overflow".to_string())?;
        guard += 1;
        if guard > 100_000 {
            return Err("range is too large".into());
        }
    }
    Ok(Value::List(Rc::new(out)))
}

fn enumerate_value(value: &Value) -> Result<Value, String> {
    let items = iterate(value)?;
    let out = items
        .into_iter()
        .enumerate()
        .map(|(i, v)| Value::Tuple(Rc::new(vec![Value::Int(i as i128), v])))
        .collect();
    Ok(Value::List(Rc::new(out)))
}

fn zip_value(args: &[Value]) -> Result<Value, String> {
    let cols: Result<Vec<Vec<Value>>, String> = args.iter().map(iterate).collect();
    let cols = cols?;
    let n = cols.iter().map(Vec::len).min().unwrap_or(0);
    let mut out = Vec::new();
    for i in 0..n {
        let tuple: Vec<Value> = cols.iter().map(|col| col[i].clone()).collect();
        out.push(Value::Tuple(Rc::new(tuple)));
    }
    Ok(Value::List(Rc::new(out)))
}

fn count_value(xs: &Value, needle: &Value) -> Result<Value, String> {
    let n = iterate(xs)?.iter().filter(|v| *v == needle).count();
    Ok(Value::Int(n as i128))
}

fn unique_value(xs: &Value) -> Result<Value, String> {
    let items = iterate(xs)?;
    for i in 0..items.len() {
        for j in (i + 1)..items.len() {
            if items[i] == items[j] {
                return Ok(Value::Bool(false));
            }
        }
    }
    Ok(Value::Bool(true))
}

fn is_sorted_value(xs: &Value) -> Result<Value, String> {
    use std::cmp::Ordering;
    let items = iterate(xs)?;
    for pair in items.windows(2) {
        if cmp_total(&pair[0], &pair[1])? == Ordering::Greater {
            return Ok(Value::Bool(false));
        }
    }
    Ok(Value::Bool(true))
}

fn extreme(args: Vec<Value>, want_min: bool) -> Result<Value, String> {
    use std::cmp::Ordering;
    let items = if args.len() == 1 {
        iterate(&args[0])?
    } else {
        args
    };
    if items.is_empty() {
        return Err("empty sequence".into());
    }
    let mut best = items[0].clone();
    for item in items.iter().skip(1) {
        let ord = cmp_total(item, &best)?;
        let better = if want_min {
            ord == Ordering::Less
        } else {
            ord == Ordering::Greater
        };
        if better {
            best = item.clone();
        }
    }
    Ok(best)
}

fn sort_values(mut items: Vec<Value>) -> Result<Vec<Value>, String> {
    use std::cmp::Ordering;
    for i in 1..items.len() {
        let mut j = i;
        while j > 0 && cmp_total(&items[j - 1], &items[j])? == Ordering::Greater {
            items.swap(j - 1, j);
            j -= 1;
        }
    }
    Ok(items)
}

fn str_method(recv: &Value, name: &str, args: &[Value]) -> Result<Value, String> {
    let Value::Str(s) = recv else {
        return Err("expected a string".into());
    };
    match name {
        "lower" => no_args(args, name).map(|_| Value::Str(s.to_lowercase())),
        "upper" => no_args(args, name).map(|_| Value::Str(s.to_uppercase())),
        "strip" => {
            let chars = optional_str(args, name)?;
            Ok(Value::Str(py_strip(s, chars)))
        }
        "startswith" => {
            let prefix = one_str(args, name)?;
            Ok(Value::Bool(s.starts_with(&prefix)))
        }
        "endswith" => {
            let suffix = one_str(args, name)?;
            Ok(Value::Bool(s.ends_with(&suffix)))
        }
        "split" => {
            let sep = optional_str(args, name)?;
            Ok(Value::List(Rc::new(py_split(s, sep)?)))
        }
        "join" => {
            if args.len() != 1 {
                return Err(format!("`{name}` expects 1 argument"));
            }
            let items = iterate(&args[0])?;
            let mut out = String::new();
            for (i, item) in items.iter().enumerate() {
                let Value::Str(part) = item else {
                    return Err("join expects strings".into());
                };
                if i > 0 {
                    out.push_str(s);
                }
                out.push_str(part);
            }
            Ok(Value::Str(out))
        }
        "replace" => {
            if args.len() != 2 {
                return Err("`replace` expects 2 arguments".into());
            }
            let old = expect_str(&args[0])?;
            let new = expect_str(&args[1])?;
            Ok(Value::Str(s.replace(&old, &new)))
        }
        "find" => {
            let needle = one_str(args, name)?;
            Ok(Value::Int(char_find(s, &needle)))
        }
        "isdigit" => no_args(args, name)
            .map(|_| Value::Bool(!s.is_empty() && s.chars().all(|c| c.is_ascii_digit()))),
        "isalpha" => no_args(args, name)
            .map(|_| Value::Bool(!s.is_empty() && s.chars().all(char::is_alphabetic))),
        _ => Err(format!("str has no method `{name}`")),
    }
}

fn map_method(recv: &Value, name: &str, args: &[Value]) -> Result<Value, String> {
    let Value::Map(entries) = recv else {
        return Err("expected a map".into());
    };
    match name {
        "get" => {
            if args.is_empty() || args.len() > 2 {
                return Err("`get` expects 1 or 2 arguments".into());
            }
            if let Some((_, value)) = entries.iter().find(|(k, _)| k == &args[0]) {
                Ok(value.clone())
            } else if args.len() == 2 {
                Ok(args[1].clone())
            } else {
                Ok(Value::None)
            }
        }
        "keys" => {
            no_args(args, name)?;
            Ok(Value::List(Rc::new(
                entries.iter().map(|(k, _)| k.clone()).collect(),
            )))
        }
        "values" => {
            no_args(args, name)?;
            Ok(Value::List(Rc::new(
                entries.iter().map(|(_, v)| v.clone()).collect(),
            )))
        }
        "items" => {
            no_args(args, name)?;
            Ok(Value::List(Rc::new(
                entries
                    .iter()
                    .map(|(k, v)| Value::Tuple(Rc::new(vec![k.clone(), v.clone()])))
                    .collect(),
            )))
        }
        _ => Err(format!("map has no method `{name}`")),
    }
}

fn seq_method(recv: &Value, name: &str, args: &[Value]) -> Result<Value, String> {
    let items: Vec<Value> = match recv {
        Value::List(xs) | Value::Tuple(xs) => xs.as_ref().clone(),
        _ => return Err("expected a list".into()),
    };
    match name {
        "index" => {
            if args.len() != 1 {
                return Err("`index` expects 1 argument".into());
            }
            items
                .iter()
                .position(|v| v == &args[0])
                .map(|i| Value::Int(i as i128))
                .ok_or_else(|| "value is not in the list".into())
        }
        "count" => {
            if args.len() != 1 {
                return Err("`count` expects 1 argument".into());
            }
            Ok(Value::Int(
                items.iter().filter(|v| *v == &args[0]).count() as i128
            ))
        }
        _ => Err(format!("list has no method `{name}`")),
    }
}

fn no_args(args: &[Value], name: &str) -> Result<(), String> {
    if args.is_empty() {
        Ok(())
    } else {
        Err(format!("`{name}` takes no arguments"))
    }
}

fn one_str(args: &[Value], name: &str) -> Result<String, String> {
    if args.len() != 1 {
        return Err(format!("`{name}` expects 1 argument"));
    }
    expect_str(&args[0])
}

fn optional_str(args: &[Value], name: &str) -> Result<Option<String>, String> {
    match args {
        [] => Ok(None),
        [only] => Ok(Some(expect_str(only)?)),
        _ => Err(format!("`{name}` expects 0 or 1 arguments")),
    }
}

fn expect_str(value: &Value) -> Result<String, String> {
    match value {
        Value::Str(s) => Ok(s.clone()),
        _ => Err("expected a string".into()),
    }
}

fn py_strip(s: &str, chars: Option<String>) -> String {
    match chars {
        None => s.trim().to_string(),
        Some(chars) => {
            let set: std::collections::HashSet<char> = chars.chars().collect();
            s.trim_matches(|c| set.contains(&c)).to_string()
        }
    }
}

fn py_split(s: &str, sep: Option<String>) -> Result<Vec<Value>, String> {
    let parts: Vec<String> = match sep.as_deref() {
        None => s.split_whitespace().map(str::to_string).collect(),
        Some("") => return Err("empty separator".into()),
        Some(sep) => s.split(sep).map(str::to_string).collect(),
    };
    Ok(parts.into_iter().map(Value::Str).collect())
}

fn char_find(hay: &str, needle: &str) -> i128 {
    match hay.find(needle) {
        Some(byte) => hay[..byte].chars().count() as i128,
        None => -1,
    }
}
