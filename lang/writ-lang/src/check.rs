//! Static checks that make several referee failures unwritable.
//!
//! Unknown names, wrong arity, ports outside `effects`, missing returns, and
//! undeclared raises are rejected before execution.
//!
//! The walker threads the definite-assignment environment explicitly.
#![allow(clippy::too_many_arguments)]

use std::collections::{HashMap, HashSet};

use crate::ast::*;
use crate::builtin::{builtin_arity, is_fold_name, method_arity};
use crate::diag::*;

pub(crate) fn check(wr: &WrFile, contract: &Contract, file: &str) -> Vec<Diagnostic> {
    let mut cx = Checker {
        wr,
        contract,
        file: file.to_string(),
        diags: Vec::new(),
        fn_params: Vec::new(),
    };
    cx.check_module();
    cx.diags
}

struct Checker<'a> {
    wr: &'a WrFile,
    contract: &'a Contract,
    file: String,
    diags: Vec<Diagnostic>,
    /// Parameters of the function currently being checked. Empty for a module def.
    fn_params: Vec<Param>,
}

impl Checker<'_> {
    fn check_module(&mut self) {
        if self.wr.module != self.contract.module {
            self.error(
                self.wr.module_line,
                1,
                E_IMPLEMENTS,
                format!(
                    "`implements {}` does not match contract `{}`",
                    self.wr.module, self.contract.module
                ),
            );
        }
        let module_defs = self.module_defs();
        for def in &self.wr.defs {
            self.check_body(
                &def.name,
                &def.params,
                &def.body,
                &HashSet::new(),
                &HashMap::new(),
                &module_defs,
                &[],
                &[],
                def.line,
                def.col,
            );
        }
        for cf in &self.contract.fns {
            match self.wr.function(&cf.name) {
                None => self.error(
                    cf.line,
                    cf.col,
                    E_MISSING_FN,
                    format!("missing implementation of `{}`", cf.name),
                ),
                Some(fun) => {
                    let expected: Vec<String> = cf.params.iter().map(|p| p.name.clone()).collect();
                    if fun.params != expected {
                        self.error(
                            fun.line,
                            fun.col,
                            E_SIGNATURE,
                            format!("`{}` parameters must be ({})", cf.name, expected.join(", ")),
                        );
                    } else {
                        self.check_fn(fun, cf);
                    }
                }
            }
        }
        for fun in &self.wr.fns {
            if self.contract.function(&fun.name).is_none() {
                self.error(
                    fun.line,
                    fun.col,
                    E_EXTRA_FN,
                    format!("`{}` is not a function of this contract", fun.name),
                );
            }
        }
    }

    fn check_fn(&mut self, fun: &WrFn, cf: &FnDecl) {
        let mut defined = HashSet::new();
        let mut aliases = HashMap::new();
        for param in &cf.params {
            defined.insert(param.name.clone());
            if self.contract.is_port_param(param) {
                aliases.insert(param.name.clone(), param.name.clone());
            }
        }
        self.fn_params = cf.params.clone();
        let mut defs = self.module_defs();
        let raises: Vec<String> = cf.raises.iter().map(|r| r.variant.clone()).collect();
        let term = self.walk(
            &fun.body,
            &mut defined,
            &mut aliases,
            &mut defs,
            &cf.effects,
            &raises,
        );
        if !term {
            self.error(
                fun.line,
                fun.col,
                E_MISSING_RETURN,
                format!("`{}` is missing a return on some path", fun.name),
            );
        }
    }

    fn module_defs(&self) -> HashMap<String, Vec<String>> {
        self.wr
            .defs
            .iter()
            .map(|d| (d.name.clone(), d.params.clone()))
            .collect()
    }

    fn check_body(
        &mut self,
        name: &str,
        params: &[String],
        body: &[Stmt],
        outer_defined: &HashSet<String>,
        outer_aliases: &HashMap<String, String>,
        outer_defs: &HashMap<String, Vec<String>>,
        effects: &[String],
        raises: &[String],
        line: u32,
        col: u32,
    ) {
        let mut defined = outer_defined.clone();
        let mut aliases = outer_aliases.clone();
        let mut defs = outer_defs.clone();
        for param in params {
            defined.insert(param.clone());
            aliases.remove(param);
        }
        defs.insert(name.to_string(), params.to_vec());
        let term = self.walk(body, &mut defined, &mut aliases, &mut defs, effects, raises);
        if !term {
            self.error(
                line,
                col,
                E_MISSING_RETURN,
                format!("`{name}` is missing a return on some path"),
            );
        }
    }

    fn walk(
        &mut self,
        stmts: &[Stmt],
        defined: &mut HashSet<String>,
        aliases: &mut HashMap<String, String>,
        defs: &mut HashMap<String, Vec<String>>,
        effects: &[String],
        raises: &[String],
    ) -> bool {
        for stmt in stmts {
            if self.walk_stmt(stmt, defined, aliases, defs, effects, raises) {
                return true;
            }
        }
        false
    }

    fn walk_stmt(
        &mut self,
        stmt: &Stmt,
        defined: &mut HashSet<String>,
        aliases: &mut HashMap<String, String>,
        defs: &mut HashMap<String, Vec<String>>,
        effects: &[String],
        raises: &[String],
    ) -> bool {
        match stmt {
            Stmt::Return { value, .. } => {
                self.check_expr(value, defined, aliases, defs, effects, raises);
                true
            }
            Stmt::Raise {
                variant,
                args,
                line,
                col,
            } => {
                self.check_raise(
                    variant, args, *line, *col, defined, aliases, defs, effects, raises,
                );
                true
            }
            Stmt::Expr { expr, .. } => {
                self.check_expr(expr, defined, aliases, defs, effects, raises);
                false
            }
            Stmt::Assign {
                target,
                value,
                line,
                col,
            } => {
                self.check_expr(value, defined, aliases, defs, effects, raises);
                self.bind_assign(
                    target, value, defined, aliases, defs, effects, raises, *line, *col,
                );
                false
            }
            Stmt::If {
                arms, else_body, ..
            } => self.walk_if(
                arms,
                else_body.as_deref(),
                defined,
                aliases,
                defs,
                effects,
                raises,
            ),
            Stmt::While { cond, body, .. } => {
                self.check_expr(cond, defined, aliases, defs, effects, raises);
                let mut d = defined.clone();
                let mut a = aliases.clone();
                let mut ds = defs.clone();
                let _ = self.walk(body, &mut d, &mut a, &mut ds, effects, raises);
                false
            }
            Stmt::For {
                target, iter, body, ..
            } => {
                self.check_expr(iter, defined, aliases, defs, effects, raises);
                let mut d = defined.clone();
                let mut a = aliases.clone();
                for name in target.names() {
                    d.insert(name.to_string());
                    a.remove(name);
                }
                let mut ds = defs.clone();
                let _ = self.walk(body, &mut d, &mut a, &mut ds, effects, raises);
                false
            }
            Stmt::Def {
                name,
                params,
                body,
                line,
                col,
            } => {
                defined.insert(name.clone());
                defs.insert(name.clone(), params.clone());
                self.check_body(
                    name, params, body, defined, aliases, defs, effects, raises, *line, *col,
                );
                false
            }
        }
    }

    fn bind_assign(
        &mut self,
        target: &Expr,
        value: &Expr,
        defined: &mut HashSet<String>,
        aliases: &mut HashMap<String, String>,
        defs: &HashMap<String, Vec<String>>,
        effects: &[String],
        raises: &[String],
        line: u32,
        col: u32,
    ) {
        if let ExprKind::Name(name) = &target.kind {
            if let ExprKind::Name(src) = &value.kind {
                if let Some(origin) = aliases.get(src).cloned() {
                    aliases.insert(name.clone(), origin);
                } else {
                    aliases.remove(name);
                }
            } else {
                aliases.remove(name);
            }
            defined.insert(name.clone());
            return;
        }
        if !self.check_lvalue(target, defined, aliases, defs, effects, raises) {
            self.error(line, col, E_LVALUE, "assignment target must be a local");
        }
    }

    fn check_lvalue(
        &mut self,
        expr: &Expr,
        defined: &HashSet<String>,
        aliases: &HashMap<String, String>,
        defs: &HashMap<String, Vec<String>>,
        effects: &[String],
        raises: &[String],
    ) -> bool {
        match &expr.kind {
            ExprKind::Name(name) => {
                if !defined.contains(name) {
                    self.error(
                        expr.line,
                        expr.col,
                        E_UNKNOWN_NAME,
                        format!("unknown name `{name}`"),
                    );
                }
                true
            }
            ExprKind::Attr { obj, .. } => {
                self.check_lvalue(obj, defined, aliases, defs, effects, raises)
            }
            ExprKind::Index { obj, index } => {
                let ok = self.check_lvalue(obj, defined, aliases, defs, effects, raises);
                self.check_expr(index, defined, aliases, defs, effects, raises);
                ok
            }
            _ => false,
        }
    }

    fn walk_if(
        &mut self,
        arms: &[(Expr, Vec<Stmt>)],
        else_body: Option<&[Stmt]>,
        defined: &mut HashSet<String>,
        aliases: &mut HashMap<String, String>,
        defs: &mut HashMap<String, Vec<String>>,
        effects: &[String],
        raises: &[String],
    ) -> bool {
        let def_snap = defined.clone();
        let alias_snap = aliases.clone();
        let defs_snap = defs.clone();
        let mut cont_def = Vec::new();
        let mut cont_alias = Vec::new();
        let mut cont_defs = Vec::new();
        for (cond, body) in arms {
            self.check_expr(cond, &def_snap, &alias_snap, &defs_snap, effects, raises);
            self.push_branch(
                body,
                &def_snap,
                &alias_snap,
                &defs_snap,
                effects,
                raises,
                &mut cont_def,
                &mut cont_alias,
                &mut cont_defs,
            );
        }
        if let Some(body) = else_body {
            self.push_branch(
                body,
                &def_snap,
                &alias_snap,
                &defs_snap,
                effects,
                raises,
                &mut cont_def,
                &mut cont_alias,
                &mut cont_defs,
            );
        } else {
            cont_def.push(def_snap);
            cont_alias.push(alias_snap);
            cont_defs.push(defs_snap);
        }
        if cont_def.is_empty() {
            return true;
        }
        *defined = intersect_sets(&cont_def);
        *aliases = intersect_maps(&cont_alias);
        *defs = intersect_maps(&cont_defs);
        false
    }

    fn push_branch(
        &mut self,
        body: &[Stmt],
        def_snap: &HashSet<String>,
        alias_snap: &HashMap<String, String>,
        defs_snap: &HashMap<String, Vec<String>>,
        effects: &[String],
        raises: &[String],
        cont_def: &mut Vec<HashSet<String>>,
        cont_alias: &mut Vec<HashMap<String, String>>,
        cont_defs: &mut Vec<HashMap<String, Vec<String>>>,
    ) {
        let mut d = def_snap.clone();
        let mut a = alias_snap.clone();
        let mut ds = defs_snap.clone();
        let term = self.walk(body, &mut d, &mut a, &mut ds, effects, raises);
        if !term {
            cont_def.push(d);
            cont_alias.push(a);
            cont_defs.push(ds);
        }
    }

    fn check_raise(
        &mut self,
        variant: &str,
        args: &[Arg],
        line: u32,
        col: u32,
        defined: &HashSet<String>,
        aliases: &HashMap<String, String>,
        defs: &HashMap<String, Vec<String>>,
        effects: &[String],
        raises: &[String],
    ) {
        for arg in args {
            self.check_expr(&arg.value, defined, aliases, defs, effects, raises);
        }
        let Some(found) = self.contract.find_variant(variant) else {
            self.error(
                line,
                col,
                E_UNKNOWN_NAME,
                format!("unknown variant `{variant}`"),
            );
            return;
        };
        if !raises.iter().any(|name| name == variant) {
            self.error(
                line,
                col,
                E_UNDECLARED_RAISE,
                format!("`{variant}` is not listed in raises"),
            );
        }
        let fields = found.fields.clone();
        self.check_named_fields("variant", &fields, args, line, col, true);
    }

    fn check_expr(
        &mut self,
        expr: &Expr,
        defined: &HashSet<String>,
        aliases: &HashMap<String, String>,
        defs: &HashMap<String, Vec<String>>,
        effects: &[String],
        raises: &[String],
    ) {
        match &expr.kind {
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Str(_)
            | ExprKind::Bool(_)
            | ExprKind::None => {}
            ExprKind::FStr(parts) => {
                for part in parts {
                    if let FPart::Expr(inner) = part {
                        self.check_expr(inner, defined, aliases, defs, effects, raises);
                    }
                }
            }
            ExprKind::Name(name) => self.check_name(name, expr.line, expr.col, defined),
            ExprKind::List(xs) | ExprKind::Set(xs) | ExprKind::Tuple(xs) => {
                for item in xs {
                    self.check_expr(item, defined, aliases, defs, effects, raises);
                }
            }
            ExprKind::Map(entries) => {
                for (k, v) in entries {
                    self.check_expr(k, defined, aliases, defs, effects, raises);
                    self.check_expr(v, defined, aliases, defs, effects, raises);
                }
            }
            ExprKind::Call { func, args } => {
                self.check_call(func, args, defined, aliases, defs, effects, raises);
            }
            ExprKind::Attr { obj, .. } => {
                self.check_expr(obj, defined, aliases, defs, effects, raises);
            }
            ExprKind::Index { obj, index } => {
                self.check_expr(obj, defined, aliases, defs, effects, raises);
                self.check_expr(index, defined, aliases, defs, effects, raises);
            }
            ExprKind::Slice { obj, lo, hi } => {
                self.check_expr(obj, defined, aliases, defs, effects, raises);
                if let Some(lo) = lo {
                    self.check_expr(lo, defined, aliases, defs, effects, raises);
                }
                if let Some(hi) = hi {
                    self.check_expr(hi, defined, aliases, defs, effects, raises);
                }
            }
            ExprKind::Unary { operand, .. } => {
                self.check_expr(operand, defined, aliases, defs, effects, raises);
            }
            ExprKind::Binary { left, right, .. } => {
                self.check_expr(left, defined, aliases, defs, effects, raises);
                self.check_expr(right, defined, aliases, defs, effects, raises);
            }
            ExprKind::Compare { first, rest } => {
                self.check_expr(first, defined, aliases, defs, effects, raises);
                for (_, right) in rest {
                    self.check_expr(right, defined, aliases, defs, effects, raises);
                }
            }
            ExprKind::IfElse {
                cond,
                then_expr,
                else_expr,
            } => {
                self.check_expr(cond, defined, aliases, defs, effects, raises);
                self.check_expr(then_expr, defined, aliases, defs, effects, raises);
                self.check_expr(else_expr, defined, aliases, defs, effects, raises);
            }
            ExprKind::Comp {
                elt,
                value,
                clauses,
                ..
            } => self.check_comp(
                elt,
                value.as_deref(),
                clauses,
                defined,
                aliases,
                defs,
                effects,
                raises,
            ),
            ExprKind::Is { operand, variant } => {
                self.check_expr(operand, defined, aliases, defs, effects, raises);
                if self.contract.find_variant(variant).is_none() {
                    self.error(
                        expr.line,
                        expr.col,
                        E_UNKNOWN_NAME,
                        format!("unknown variant `{variant}`"),
                    );
                }
            }
        }
    }

    fn check_name(&mut self, name: &str, line: u32, col: u32, defined: &HashSet<String>) {
        if defined.contains(name) {
            return;
        }
        if let Some(variant) = self.contract.find_variant(name) {
            if variant.fields.is_empty() {
                return;
            }
            self.error(
                line,
                col,
                E_VARIANT,
                format!("`{name}` needs field arguments"),
            );
            return;
        }
        self.error(line, col, E_UNKNOWN_NAME, format!("unknown name `{name}`"));
    }

    fn check_comp(
        &mut self,
        elt: &Expr,
        value: Option<&Expr>,
        clauses: &[CompClause],
        defined: &HashSet<String>,
        aliases: &HashMap<String, String>,
        defs: &HashMap<String, Vec<String>>,
        effects: &[String],
        raises: &[String],
    ) {
        let mut defined = defined.clone();
        let mut aliases = aliases.clone();
        for clause in clauses {
            self.check_expr(&clause.iter, &defined, &aliases, defs, effects, raises);
            for name in clause.target.names() {
                defined.insert(name.to_string());
                aliases.remove(name);
            }
            for cond in &clause.conds {
                self.check_expr(cond, &defined, &aliases, defs, effects, raises);
            }
        }
        self.check_expr(elt, &defined, &aliases, defs, effects, raises);
        if let Some(value) = value {
            self.check_expr(value, &defined, &aliases, defs, effects, raises);
        }
    }

    fn check_call(
        &mut self,
        func: &Expr,
        args: &[Arg],
        defined: &HashSet<String>,
        aliases: &HashMap<String, String>,
        defs: &HashMap<String, Vec<String>>,
        effects: &[String],
        raises: &[String],
    ) {
        match &func.kind {
            ExprKind::Name(name) => {
                self.check_named_call(
                    name, args, func.line, func.col, defined, aliases, defs, effects, raises,
                );
            }
            ExprKind::Attr { obj, name } => {
                self.check_method_call(obj, name, args, defined, aliases, defs, effects, raises);
            }
            _ => {
                self.check_expr(func, defined, aliases, defs, effects, raises);
                for arg in args {
                    self.check_expr(&arg.value, defined, aliases, defs, effects, raises);
                }
            }
        }
    }

    fn check_named_call(
        &mut self,
        name: &str,
        args: &[Arg],
        line: u32,
        col: u32,
        defined: &HashSet<String>,
        aliases: &HashMap<String, String>,
        defs: &HashMap<String, Vec<String>>,
        effects: &[String],
        raises: &[String],
    ) {
        if is_fold_name(name) {
            self.check_fold(
                name, args, line, col, defined, aliases, defs, effects, raises,
            );
            return;
        }
        for arg in args {
            self.check_expr(&arg.value, defined, aliases, defs, effects, raises);
        }
        if let Some(params) = defs.get(name) {
            self.shape(
                E_ARITY,
                &format!("`{name}`"),
                params,
                args,
                line,
                col,
                false,
            );
            return;
        }
        if let Some(def) = self.contract.defs.iter().find(|d| d.name == name) {
            let params: Vec<String> = def.params.iter().map(|p| p.name.clone()).collect();
            self.shape(
                E_ARITY,
                &format!("`{name}`"),
                &params,
                args,
                line,
                col,
                false,
            );
            return;
        }
        if let Some(arity) = builtin_arity(name) {
            self.builtin_arity(name, arity.min, arity.max, args, line, col);
            return;
        }
        if let Some(fields) = self.contract.record_fields(name) {
            let fields = fields.to_vec();
            self.check_named_fields("record", &fields, args, line, col, false);
            return;
        }
        if let Some(variant) = self.contract.find_variant(name) {
            let fields = variant.fields.clone();
            self.check_named_fields("variant", &fields, args, line, col, true);
            return;
        }
        if self.contract.port_decl(name).is_some() {
            self.error(
                line,
                col,
                E_UNKNOWN_NAME,
                format!("`{name}` is a port type, not a value"),
            );
            return;
        }
        if let Some(fun) = self.wr.function(name) {
            self.shape(
                E_ARITY,
                &format!("`{name}`"),
                &fun.params,
                args,
                line,
                col,
                false,
            );
            return;
        }
        self.error(line, col, E_UNKNOWN_NAME, format!("unknown name `{name}`"));
    }

    fn check_fold(
        &mut self,
        name: &str,
        args: &[Arg],
        line: u32,
        col: u32,
        defined: &HashSet<String>,
        aliases: &HashMap<String, String>,
        defs: &HashMap<String, Vec<String>>,
        effects: &[String],
        raises: &[String],
    ) {
        if args.len() != 3 || args.iter().any(|a| a.name.is_some()) {
            self.error(
                line,
                col,
                E_ARITY,
                format!("`{name}` expects a def name, an initial value, and a list"),
            );
            return;
        }
        match &args[0].value.kind {
            ExprKind::Name(step) => self.check_fold_step(step, line, col, defs),
            _ => self.error(
                line,
                col,
                E_ARITY,
                format!("`{name}` step must be the name of a two-parameter def"),
            ),
        }
        self.check_expr(&args[1].value, defined, aliases, defs, effects, raises);
        self.check_expr(&args[2].value, defined, aliases, defs, effects, raises);
    }

    fn check_fold_step(
        &mut self,
        step: &str,
        line: u32,
        col: u32,
        defs: &HashMap<String, Vec<String>>,
    ) {
        let params = if let Some(params) = defs.get(step) {
            Some(params.len())
        } else {
            self.contract
                .defs
                .iter()
                .find(|d| d.name == step)
                .map(|d| d.params.len())
        };
        match params {
            Some(2) => {}
            Some(_) => self.error(
                line,
                col,
                E_ARITY,
                format!("`{step}` must take two parameters to be a fold step"),
            ),
            None => self.error(line, col, E_UNKNOWN_NAME, format!("unknown def `{step}`")),
        }
    }

    fn check_method_call(
        &mut self,
        obj: &Expr,
        method: &str,
        args: &[Arg],
        defined: &HashSet<String>,
        aliases: &HashMap<String, String>,
        defs: &HashMap<String, Vec<String>>,
        effects: &[String],
        raises: &[String],
    ) {
        self.check_expr(obj, defined, aliases, defs, effects, raises);
        for arg in args {
            self.check_expr(&arg.value, defined, aliases, defs, effects, raises);
        }
        if let ExprKind::Name(name) = &obj.kind
            && let Some(origin) = aliases.get(name).cloned()
        {
            self.check_port_call(&origin, method, args, obj.line, obj.col, effects);
            return;
        }
        if let Some(arity) = method_arity(method) {
            self.builtin_arity(method, arity.min, arity.max, args, obj.line, obj.col);
            return;
        }
        self.error(
            obj.line,
            obj.col,
            E_UNKNOWN_NAME,
            format!("unknown method `{method}`"),
        );
    }

    fn check_port_call(
        &mut self,
        param: &str,
        method: &str,
        args: &[Arg],
        line: u32,
        col: u32,
        effects: &[String],
    ) {
        if !effects.iter().any(|e| e == param) {
            self.error(
                line,
                col,
                E_EFFECT,
                format!("`{param}` is not in this function's effects"),
            );
        }
        let Some(port_param) = self.fn_params.iter().find(|p| p.name == param) else {
            return;
        };
        let Some(port_name) = self.contract.port_type_of(&port_param.ty) else {
            return;
        };
        let Some(port) = self.contract.port_decl(&port_name) else {
            return;
        };
        let Some(found) = port.methods.iter().find(|m| m.name == method) else {
            self.error(
                line,
                col,
                E_UNKNOWN_NAME,
                format!("port `{port_name}` has no method `{method}`"),
            );
            return;
        };
        let params: Vec<String> = found.params.iter().map(|p| p.name.clone()).collect();
        self.shape(
            E_ARITY,
            &format!("`{param}.{method}`"),
            &params,
            args,
            line,
            col,
            false,
        );
    }

    fn check_named_fields(
        &mut self,
        kind: &str,
        fields: &[Field],
        args: &[Arg],
        line: u32,
        col: u32,
        variant: bool,
    ) {
        let code = if variant { E_VARIANT } else { E_ARITY };
        if fields.is_empty() {
            if !args.is_empty() {
                self.error(line, col, code, format!("{kind} takes no fields"));
            }
            return;
        }
        if args.iter().any(|a| a.name.is_none()) {
            self.error(
                line,
                col,
                code,
                format!("{kind} fields are keyword arguments"),
            );
            return;
        }
        let params: Vec<String> = fields.iter().map(|f| f.name.clone()).collect();
        self.shape(code, kind, &params, args, line, col, true);
    }

    fn builtin_arity(
        &mut self,
        name: &str,
        min: usize,
        max: usize,
        args: &[Arg],
        line: u32,
        col: u32,
    ) {
        if args.iter().any(|a| a.name.is_some()) {
            self.error(
                line,
                col,
                E_ARITY,
                format!("`{name}` does not take keyword arguments"),
            );
            return;
        }
        if args.len() < min || args.len() > max {
            let expect = if min == max {
                format!("{min}")
            } else {
                format!("{min} to {max}")
            };
            self.error(
                line,
                col,
                E_ARITY,
                format!("`{name}` expects {expect} arguments, got {}", args.len()),
            );
        }
    }

    fn shape(
        &mut self,
        code: &str,
        what: &str,
        params: &[String],
        args: &[Arg],
        line: u32,
        col: u32,
        keywords_only: bool,
    ) {
        if let Err(message) = call_shape(what, params, args, keywords_only) {
            self.error(line, col, code, message);
        }
    }

    fn error(&mut self, line: u32, col: u32, code: &str, message: impl Into<String>) {
        self.diags
            .push(Diagnostic::new(&self.file, code, line, col, message));
    }
}

fn call_shape(
    what: &str,
    params: &[String],
    args: &[Arg],
    keywords_only: bool,
) -> Result<(), String> {
    if keywords_only && args.iter().any(|a| a.name.is_none()) {
        return Err(format!("{what} takes keyword arguments"));
    }
    let mut filled = HashSet::new();
    let mut pos = 0usize;
    let mut saw_kw = false;
    for arg in args {
        if let Some(name) = &arg.name {
            saw_kw = true;
            if !params.iter().any(|p| p == name) {
                return Err(format!("{what} has no argument `{name}`"));
            }
            if !filled.insert(name.clone()) {
                return Err(format!("duplicate argument `{name}`"));
            }
        } else {
            if saw_kw {
                return Err("positional argument follows a keyword argument".into());
            }
            if pos >= params.len() {
                return Err(format!("{what} takes {} arguments", params.len()));
            }
            filled.insert(params[pos].clone());
            pos += 1;
        }
    }
    if filled.len() != params.len() {
        let missing: Vec<&str> = params
            .iter()
            .filter(|p| !filled.contains(*p))
            .map(String::as_str)
            .collect();
        return Err(format!("{what} is missing `{}`", missing.join("`, `")));
    }
    Ok(())
}

fn intersect_sets(sets: &[HashSet<String>]) -> HashSet<String> {
    let Some(first) = sets.first() else {
        return HashSet::new();
    };
    let mut out = first.clone();
    for set in sets.iter().skip(1) {
        out.retain(|name| set.contains(name));
    }
    out
}

fn intersect_maps<T: Clone + PartialEq>(maps: &[HashMap<String, T>]) -> HashMap<String, T> {
    let Some(first) = maps.first() else {
        return HashMap::new();
    };
    let mut out = HashMap::new();
    for (key, value) in first {
        if maps.iter().all(|map| map.get(key) == Some(value)) {
            out.insert(key.clone(), value.clone());
        }
    }
    out
}
