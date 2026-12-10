//! Parser for `.wr` files and a temporary `.writ` reader.
//!
//! `crates/writ-syntax` does not parse yet. [`parse_contract`] reads the contract
//! surface this preview needs: signatures, records, enums, ports, defs, and
//! examples. Replace it with `writ_syntax::parse` when that parser lands.
//!
//! Both languages share the expression grammar in reference §7.

use crate::ast::*;
use crate::diag::{Diagnostic, E_PARSE};
use crate::lex::{FSeg, Tok, TokKind, lex, lex_at, tok_desc};

pub(crate) fn parse_wr(src: &str, file: &str) -> Result<WrFile, Diagnostic> {
    let mut p = Parser::new(lex(src, file)?, file);
    p.parse_wr_file()
}

pub fn parse_contract(src: &str, file: &str) -> Result<Contract, Diagnostic> {
    let mut p = Parser::new(lex(src, file)?, file);
    p.parse_contract_file()
}

pub(crate) fn parse_expression(src: &str, file: &str) -> Result<Expr, Diagnostic> {
    let mut p = Parser::new(lex(src, file)?, file);
    p.skip_newlines();
    let expr = p.parse_expr()?;
    p.skip_newlines();
    if !p.at_eof() {
        return Err(p.error("unexpected tokens after expression"));
    }
    Ok(expr)
}

struct Parser {
    toks: Vec<Tok>,
    i: usize,
    file: String,
    last_line: u32,
    last_col: u32,
}

impl Parser {
    fn new(toks: Vec<Tok>, file: &str) -> Self {
        Self {
            toks,
            i: 0,
            file: file.to_string(),
            last_line: 1,
            last_col: 1,
        }
    }

    fn parse_wr_file(&mut self) -> Result<WrFile, Diagnostic> {
        self.skip_newlines();
        self.expect_kw("implements")?;
        let (module_line, _) = self.cur_pos();
        let module = self.expect_ident()?;
        self.expect_newline()?;
        let mut defs = Vec::new();
        let mut fns = Vec::new();
        loop {
            self.skip_newlines();
            if self.at_eof() {
                break;
            }
            if self.eat_kw("fn") {
                fns.push(self.parse_wr_fn()?);
            } else if self.eat_kw("def") {
                defs.push(self.parse_wr_def()?);
            } else {
                return Err(self.error("expected `fn` or `def`"));
            }
        }
        Ok(WrFile {
            module,
            module_line,
            defs,
            fns,
        })
    }

    fn parse_wr_fn(&mut self) -> Result<WrFn, Diagnostic> {
        let (line, col) = self.prev_pos();
        let name = self.expect_ident()?;
        let params = self.parse_name_params()?;
        let body = self.parse_wr_block()?;
        Ok(WrFn {
            name,
            params,
            body,
            line,
            col,
        })
    }

    fn parse_wr_def(&mut self) -> Result<WrDef, Diagnostic> {
        let (line, col) = self.prev_pos();
        let name = self.expect_ident()?;
        let params = self.parse_name_params()?;
        let body = self.parse_wr_block()?;
        Ok(WrDef {
            name,
            params,
            body,
            line,
            col,
        })
    }

    fn parse_name_params(&mut self) -> Result<Vec<String>, Diagnostic> {
        self.expect_punct(|k| matches!(k, TokKind::LParen), "`(`")?;
        let mut names = Vec::new();
        if !self.at_punct(|k| matches!(k, TokKind::RParen)) {
            loop {
                names.push(self.expect_ident()?);
                if !self.eat_punct(|k| matches!(k, TokKind::Comma)) {
                    break;
                }
                if self.at_punct(|k| matches!(k, TokKind::RParen)) {
                    break;
                }
            }
        }
        self.expect_punct(|k| matches!(k, TokKind::RParen), "`)`")?;
        Ok(names)
    }

    fn parse_wr_block(&mut self) -> Result<Vec<Stmt>, Diagnostic> {
        self.expect_punct(|k| matches!(k, TokKind::Colon), "`:`")?;
        self.expect_newline()?;
        self.expect_indent()?;
        let mut stmts = Vec::new();
        while !self.at_dedent() && !self.at_eof() {
            self.skip_newlines();
            if self.at_dedent() || self.at_eof() {
                break;
            }
            stmts.push(self.parse_wr_stmt()?);
        }
        self.expect_dedent()?;
        Ok(stmts)
    }

    fn parse_wr_stmt(&mut self) -> Result<Stmt, Diagnostic> {
        if self.eat_kw("return") {
            return self.parse_return();
        }
        if self.eat_kw("raise") {
            return self.parse_raise();
        }
        if self.eat_kw("if") {
            return self.parse_if();
        }
        if self.eat_kw("while") {
            return self.parse_while();
        }
        if self.eat_kw("for") {
            return self.parse_for();
        }
        if self.eat_kw("def") {
            let def = self.parse_wr_def()?;
            return Ok(Stmt::Def {
                name: def.name,
                params: def.params,
                body: def.body,
                line: def.line,
                col: def.col,
            });
        }
        let (line, col) = self.cur_pos();
        let expr = self.parse_expr()?;
        if self.eat_punct(|k| matches!(k, TokKind::Eq)) {
            let value = self.parse_expr()?;
            self.expect_newline()?;
            return Ok(Stmt::Assign {
                target: expr,
                value,
                line,
                col,
            });
        }
        self.expect_newline()?;
        Ok(Stmt::Expr { expr, line, col })
    }

    fn parse_return(&mut self) -> Result<Stmt, Diagnostic> {
        let (line, col) = self.prev_pos();
        let value = if self.at_newline() || self.at_dedent() || self.at_eof() {
            Expr::new(line, col, ExprKind::None)
        } else {
            self.parse_expr()?
        };
        self.expect_newline()?;
        Ok(Stmt::Return { value, line, col })
    }

    fn parse_raise(&mut self) -> Result<Stmt, Diagnostic> {
        let (line, col) = self.prev_pos();
        let variant = self.expect_ident()?;
        let args = if self.eat_punct(|k| matches!(k, TokKind::LParen)) {
            self.parse_args()?
        } else {
            Vec::new()
        };
        self.expect_newline()?;
        Ok(Stmt::Raise {
            variant,
            args,
            line,
            col,
        })
    }

    fn parse_if(&mut self) -> Result<Stmt, Diagnostic> {
        let (line, col) = self.prev_pos();
        let cond = self.parse_expr()?;
        let body = self.parse_wr_block()?;
        let mut arms = vec![(cond, body)];
        while self.eat_kw("elif") {
            let cond = self.parse_expr()?;
            let body = self.parse_wr_block()?;
            arms.push((cond, body));
        }
        let else_body = if self.eat_kw("else") {
            Some(self.parse_wr_block()?)
        } else {
            None
        };
        Ok(Stmt::If {
            arms,
            else_body,
            line,
            col,
        })
    }

    fn parse_while(&mut self) -> Result<Stmt, Diagnostic> {
        let (line, col) = self.prev_pos();
        let cond = self.parse_expr()?;
        let body = self.parse_wr_block()?;
        Ok(Stmt::While {
            cond,
            body,
            line,
            col,
        })
    }

    fn parse_for(&mut self) -> Result<Stmt, Diagnostic> {
        let (line, col) = self.prev_pos();
        let target = self.parse_target()?;
        self.expect_kw("in")?;
        let iter = self.parse_expr()?;
        let body = self.parse_wr_block()?;
        Ok(Stmt::For {
            target,
            iter,
            body,
            line,
            col,
        })
    }

    fn parse_contract_file(&mut self) -> Result<Contract, Diagnostic> {
        self.skip_newlines();
        self.expect_kw("writ")?;
        let (module_line, _) = self.cur_pos();
        let module = self.expect_ident()?;
        self.expect_newline()?;
        let mut types = Vec::new();
        let mut enums = Vec::new();
        let mut ports = Vec::new();
        let mut defs = Vec::new();
        let mut fns = Vec::new();
        loop {
            self.skip_newlines();
            if self.at_eof() {
                break;
            }
            if self.eat_kw("bind") {
                self.parse_bind()?;
            } else if self.eat_kw("use") {
                self.parse_use()?;
            } else if self.eat_kw("type") {
                types.push(self.parse_type_decl()?);
            } else if self.eat_kw("enum") {
                enums.push(self.parse_enum()?);
            } else if self.eat_word("audit") {
                self.expect_kw("port")?;
                ports.push(self.parse_port(true)?);
            } else if self.eat_kw("port") {
                ports.push(self.parse_port(false)?);
            } else if self.eat_kw("def") {
                defs.push(self.parse_def()?);
            } else if self.eat_kw("fn") {
                fns.push(self.parse_fn_decl()?);
            } else if self.eat_kw("law") {
                self.parse_law()?;
            } else {
                return Err(self.error("expected a contract item"));
            }
        }
        Ok(Contract {
            module,
            module_line,
            types,
            enums,
            ports,
            defs,
            fns,
        })
    }

    fn parse_bind(&mut self) -> Result<(), Diagnostic> {
        self.expect_word()?;
        self.expect_str()?;
        if self.at_kw("camelcase") {
            self.bump();
        }
        self.expect_newline()?;
        Ok(())
    }

    fn parse_use(&mut self) -> Result<(), Diagnostic> {
        self.expect_ident()?;
        self.expect_punct(|k| matches!(k, TokKind::Dot), "`.`")?;
        self.expect_punct(|k| matches!(k, TokKind::LBrace), "`{`")?;
        if !self.at_punct(|k| matches!(k, TokKind::RBrace)) {
            loop {
                self.expect_ident()?;
                if !self.eat_punct(|k| matches!(k, TokKind::Comma)) {
                    break;
                }
                if self.at_punct(|k| matches!(k, TokKind::RBrace)) {
                    break;
                }
            }
        }
        self.expect_punct(|k| matches!(k, TokKind::RBrace), "`}`")?;
        self.expect_newline()?;
        Ok(())
    }

    fn parse_type_decl(&mut self) -> Result<TypeDecl, Diagnostic> {
        let (line, col) = self.prev_pos();
        let name = self.expect_ident()?;
        if self.eat_punct(|k| matches!(k, TokKind::Eq)) {
            let ty = self.parse_type()?;
            self.expect_newline()?;
            return Ok(TypeDecl {
                name,
                body: TypeBody::Alias(ty),
                line,
                col,
            });
        }
        self.expect_punct(|k| matches!(k, TokKind::Colon), "`:`")?;
        self.expect_newline()?;
        self.expect_indent()?;
        let mut fields = Vec::new();
        let mut invariant = None;
        while !self.at_dedent() && !self.at_eof() {
            self.skip_newlines();
            if self.at_dedent() || self.at_eof() {
                break;
            }
            if self.eat_kw("where") {
                invariant = Some(self.parse_expr()?);
                self.expect_newline()?;
            } else {
                fields.push(self.parse_field_line()?);
            }
        }
        self.expect_dedent()?;
        Ok(TypeDecl {
            name,
            body: TypeBody::Record { fields, invariant },
            line,
            col,
        })
    }

    fn parse_field_line(&mut self) -> Result<Field, Diagnostic> {
        let (line, col) = self.cur_pos();
        let name = self.expect_ident()?;
        self.expect_punct(|k| matches!(k, TokKind::Colon), "`:`")?;
        let ty = self.parse_type()?;
        self.expect_newline()?;
        Ok(Field {
            name,
            ty,
            line,
            col,
        })
    }

    fn parse_enum(&mut self) -> Result<EnumDecl, Diagnostic> {
        let (line, col) = self.prev_pos();
        let name = self.expect_ident()?;
        self.expect_punct(|k| matches!(k, TokKind::Colon), "`:`")?;
        self.expect_newline()?;
        self.expect_indent()?;
        let mut variants = Vec::new();
        while !self.at_dedent() && !self.at_eof() {
            self.skip_newlines();
            if self.at_dedent() || self.at_eof() {
                break;
            }
            variants.push(self.parse_variant()?);
        }
        self.expect_dedent()?;
        Ok(EnumDecl {
            name,
            variants,
            line,
            col,
        })
    }

    fn parse_variant(&mut self) -> Result<Variant, Diagnostic> {
        let (line, col) = self.cur_pos();
        let name = self.expect_ident()?;
        let fields = if self.eat_punct(|k| matches!(k, TokKind::LParen)) {
            let fields = self.parse_field_list()?;
            self.expect_punct(|k| matches!(k, TokKind::RParen), "`)`")?;
            fields
        } else {
            Vec::new()
        };
        self.expect_newline()?;
        Ok(Variant {
            name,
            fields,
            line,
            col,
        })
    }

    fn parse_field_list(&mut self) -> Result<Vec<Field>, Diagnostic> {
        let mut fields = Vec::new();
        if self.at_punct(|k| matches!(k, TokKind::RParen)) {
            return Ok(fields);
        }
        loop {
            let (line, col) = self.cur_pos();
            let name = self.expect_ident()?;
            self.expect_punct(|k| matches!(k, TokKind::Colon), "`:`")?;
            let ty = self.parse_type()?;
            fields.push(Field {
                name,
                ty,
                line,
                col,
            });
            if !self.eat_punct(|k| matches!(k, TokKind::Comma)) {
                break;
            }
            if self.at_punct(|k| matches!(k, TokKind::RParen)) {
                break;
            }
        }
        Ok(fields)
    }

    fn parse_port(&mut self, audit: bool) -> Result<PortDecl, Diagnostic> {
        let (line, col) = self.prev_pos();
        let name = self.expect_ident()?;
        self.expect_punct(|k| matches!(k, TokKind::Colon), "`:`")?;
        self.expect_newline()?;
        self.expect_indent()?;
        let mut state = Vec::new();
        let mut methods = Vec::new();
        while !self.at_dedent() && !self.at_eof() {
            self.skip_newlines();
            if self.at_dedent() || self.at_eof() {
                break;
            }
            if self.eat_kw("state") {
                state.push(self.parse_state_var()?);
            } else if self.eat_kw("fn") {
                methods.push(self.parse_port_method()?);
            } else {
                return Err(self.error("expected `state` or `fn` in a port"));
            }
        }
        self.expect_dedent()?;
        Ok(PortDecl {
            name,
            audit,
            state,
            methods,
            line,
            col,
        })
    }

    fn parse_state_var(&mut self) -> Result<StateVar, Diagnostic> {
        let (line, col) = self.prev_pos();
        let name = self.expect_ident()?;
        self.expect_punct(|k| matches!(k, TokKind::Colon), "`:`")?;
        let ty = self.parse_type()?;
        let init = if self.eat_punct(|k| matches!(k, TokKind::Eq)) {
            Some(self.parse_ifelse()?)
        } else {
            None
        };
        self.expect_newline()?;
        Ok(StateVar {
            name,
            ty,
            init,
            line,
            col,
        })
    }

    fn parse_port_method(&mut self) -> Result<PortMethod, Diagnostic> {
        let (line, col) = self.prev_pos();
        let name = self.expect_ident()?;
        let params = self.parse_typed_params()?;
        let ret = if self.eat_punct(|k| matches!(k, TokKind::Arrow)) {
            Some(self.parse_type()?)
        } else {
            None
        };
        let body = if self.at_punct(|k| matches!(k, TokKind::Colon)) {
            Some(self.parse_contract_suite()?)
        } else {
            self.expect_newline()?;
            None
        };
        Ok(PortMethod {
            name,
            params,
            ret,
            body,
            line,
            col,
        })
    }

    fn parse_def(&mut self) -> Result<DefDecl, Diagnostic> {
        let (line, col) = self.prev_pos();
        let name = self.expect_ident()?;
        let params = self.parse_typed_params()?;
        self.expect_punct(|k| matches!(k, TokKind::Arrow), "`->`")?;
        let ret = self.parse_type()?;
        let body = self.parse_contract_suite()?;
        Ok(DefDecl {
            name,
            params,
            ret,
            body,
            line,
            col,
        })
    }

    fn parse_contract_suite(&mut self) -> Result<Vec<Stmt>, Diagnostic> {
        self.expect_punct(|k| matches!(k, TokKind::Colon), "`:`")?;
        self.expect_newline()?;
        self.expect_indent()?;
        let mut stmts = Vec::new();
        while !self.at_dedent() && !self.at_eof() {
            self.skip_newlines();
            if self.at_dedent() || self.at_eof() {
                break;
            }
            stmts.push(self.parse_contract_stmt()?);
        }
        self.expect_dedent()?;
        Ok(stmts)
    }

    fn parse_contract_stmt(&mut self) -> Result<Stmt, Diagnostic> {
        let (line, col) = self.cur_pos();
        if self.eat_kw("return") {
            let value = if self.at_newline() || self.at_dedent() {
                Expr::new(line, col, ExprKind::None)
            } else {
                self.parse_expr()?
            };
            self.expect_newline()?;
            return Ok(Stmt::Return { value, line, col });
        }
        let name = self.expect_ident()?;
        self.expect_punct(|k| matches!(k, TokKind::Eq), "`=`")?;
        let value = self.parse_expr()?;
        self.expect_newline()?;
        Ok(Stmt::Assign {
            target: Expr::new(line, col, ExprKind::Name(name)),
            value,
            line,
            col,
        })
    }

    fn parse_fn_decl(&mut self) -> Result<FnDecl, Diagnostic> {
        let (line, col) = self.prev_pos();
        let name = self.expect_ident()?;
        let params = self.parse_typed_params()?;
        let ret = if self.eat_punct(|k| matches!(k, TokKind::Arrow)) {
            Some(self.parse_type()?)
        } else {
            None
        };
        if !self.at_punct(|k| matches!(k, TokKind::Colon)) {
            self.expect_newline()?;
            return Ok(empty_fn(name, params, ret, line, col));
        }
        self.bump();
        self.expect_newline()?;
        self.expect_indent()?;
        let clauses = self.parse_clauses()?;
        self.expect_dedent()?;
        Ok(FnDecl {
            name,
            params,
            ret,
            line,
            col,
            ..clauses
        })
    }

    fn parse_clauses(&mut self) -> Result<FnDecl, Diagnostic> {
        let mut phase = 0u8;
        let mut effects = Vec::new();
        let mut requires = Vec::new();
        let mut raises = Vec::new();
        let mut ensures = Vec::new();
        let mut on_raise = Vec::new();
        let mut examples = Vec::new();
        loop {
            self.skip_newlines();
            if self.at_dedent() || self.at_eof() {
                break;
            }
            if self.eat_kw("effects") {
                self.bump_phase(&mut phase, 1)?;
                self.expect_punct(|k| matches!(k, TokKind::Colon), "`:`")?;
                effects = self.parse_name_line()?;
            } else if self.eat_kw("requires") {
                self.bump_phase(&mut phase, 2)?;
                requires = self.parse_expr_block()?;
            } else if self.eat_kw("raises") {
                self.bump_phase(&mut phase, 3)?;
                raises = self.parse_raises_block()?;
            } else if self.eat_kw("ensures") {
                self.bump_phase(&mut phase, 4)?;
                ensures = self.parse_expr_block()?;
            } else if self.eat_kw("on") {
                self.expect_kw("raise")?;
                self.bump_phase(&mut phase, 5)?;
                on_raise = self.parse_expr_block()?;
            } else if self.eat_kw("examples") {
                self.bump_phase(&mut phase, 6)?;
                examples = self.parse_examples_block()?;
            } else {
                return Err(self.error("expected a contract clause"));
            }
        }
        Ok(FnDecl {
            name: String::new(),
            params: Vec::new(),
            ret: None,
            effects,
            requires,
            raises,
            ensures,
            on_raise,
            examples,
            line: 0,
            col: 0,
        })
    }

    fn bump_phase(&self, phase: &mut u8, next: u8) -> Result<(), Diagnostic> {
        if *phase >= next {
            return Err(self.error("clauses are out of order or repeated"));
        }
        *phase = next;
        Ok(())
    }

    fn parse_name_line(&mut self) -> Result<Vec<String>, Diagnostic> {
        let mut names = Vec::new();
        if !self.at_newline() && !self.at_eof() {
            loop {
                names.push(self.expect_ident()?);
                if !self.eat_punct(|k| matches!(k, TokKind::Comma)) {
                    break;
                }
                if self.at_newline() || self.at_eof() {
                    break;
                }
            }
        }
        self.expect_newline()?;
        Ok(names)
    }

    fn parse_expr_block(&mut self) -> Result<Vec<Expr>, Diagnostic> {
        self.expect_punct(|k| matches!(k, TokKind::Colon), "`:`")?;
        self.expect_newline()?;
        self.expect_indent()?;
        let mut exprs = Vec::new();
        while !self.at_dedent() && !self.at_eof() {
            self.skip_newlines();
            if self.at_dedent() || self.at_eof() {
                break;
            }
            exprs.push(self.parse_expr()?);
            self.expect_newline()?;
        }
        self.expect_dedent()?;
        Ok(exprs)
    }

    fn parse_raises_block(&mut self) -> Result<Vec<RaiseClause>, Diagnostic> {
        self.expect_punct(|k| matches!(k, TokKind::Colon), "`:`")?;
        self.expect_newline()?;
        self.expect_indent()?;
        let mut raises = Vec::new();
        while !self.at_dedent() && !self.at_eof() {
            self.skip_newlines();
            if self.at_dedent() || self.at_eof() {
                break;
            }
            let (line, col) = self.cur_pos();
            let variant = self.expect_ident()?;
            let when = if self.eat_kw("when") {
                Some(self.parse_expr()?)
            } else {
                None
            };
            self.expect_newline()?;
            raises.push(RaiseClause {
                variant,
                when,
                line,
                col,
            });
        }
        self.expect_dedent()?;
        Ok(raises)
    }

    fn parse_examples_block(&mut self) -> Result<Vec<Example>, Diagnostic> {
        self.expect_punct(|k| matches!(k, TokKind::Colon), "`:`")?;
        self.expect_newline()?;
        self.expect_indent()?;
        let mut examples = Vec::new();
        while !self.at_dedent() && !self.at_eof() {
            self.skip_newlines();
            if self.at_dedent() || self.at_eof() {
                break;
            }
            let (line, col) = self.cur_pos();
            let expr = self.parse_expr()?;
            let raises = if self.eat_kw("raises") {
                Some(self.expect_ident()?)
            } else {
                None
            };
            self.expect_newline()?;
            examples.push(Example {
                expr,
                raises,
                line,
                col,
            });
        }
        self.expect_dedent()?;
        Ok(examples)
    }

    fn parse_law(&mut self) -> Result<(), Diagnostic> {
        self.expect_ident()?;
        self.expect_punct(|k| matches!(k, TokKind::Colon), "`:`")?;
        self.expect_newline()?;
        self.expect_indent()?;
        if self.eat_kw("forall") {
            loop {
                self.expect_ident()?;
                self.expect_punct(|k| matches!(k, TokKind::Colon), "`:`")?;
                self.parse_type()?;
                if !self.eat_punct(|k| matches!(k, TokKind::Comma)) {
                    break;
                }
            }
            self.expect_newline()?;
        }
        if self.eat_kw("requires") {
            self.parse_expr_block()?;
        }
        while !self.at_dedent() && !self.at_eof() {
            self.skip_newlines();
            if self.at_dedent() || self.at_eof() {
                break;
            }
            self.parse_expr()?;
            self.expect_newline()?;
        }
        self.expect_dedent()?;
        Ok(())
    }

    fn parse_typed_params(&mut self) -> Result<Vec<Param>, Diagnostic> {
        self.expect_punct(|k| matches!(k, TokKind::LParen), "`(`")?;
        let mut params = Vec::new();
        if !self.at_punct(|k| matches!(k, TokKind::RParen)) {
            loop {
                let (line, col) = self.cur_pos();
                let mutable = self.eat_kw("mut");
                let name = self.expect_ident()?;
                self.expect_punct(|k| matches!(k, TokKind::Colon), "`:`")?;
                let ty = self.parse_type()?;
                params.push(Param {
                    name,
                    ty,
                    mutable,
                    line,
                    col,
                });
                if !self.eat_punct(|k| matches!(k, TokKind::Comma)) {
                    break;
                }
                if self.at_punct(|k| matches!(k, TokKind::RParen)) {
                    break;
                }
            }
        }
        self.expect_punct(|k| matches!(k, TokKind::RParen), "`)`")?;
        Ok(params)
    }

    fn parse_type(&mut self) -> Result<TypeExpr, Diagnostic> {
        let mut ty = self.parse_type_atom()?;
        if self.eat_punct(|k| matches!(k, TokKind::Question)) {
            ty = TypeExpr::Optional(Box::new(ty));
        }
        if self.eat_kw("where") {
            let pred = self.parse_ifelse()?;
            ty = TypeExpr::Refined {
                base: Box::new(ty),
                pred: Box::new(pred),
            };
        }
        Ok(ty)
    }

    fn parse_type_atom(&mut self) -> Result<TypeExpr, Diagnostic> {
        if self.eat_punct(|k| matches!(k, TokKind::LParen)) {
            if self.eat_punct(|k| matches!(k, TokKind::RParen)) {
                return Ok(TypeExpr::Tuple(Vec::new()));
            }
            let first = self.parse_type()?;
            if self.eat_punct(|k| matches!(k, TokKind::Comma)) {
                let mut items = vec![first];
                if !self.at_punct(|k| matches!(k, TokKind::RParen)) {
                    loop {
                        items.push(self.parse_type()?);
                        if !self.eat_punct(|k| matches!(k, TokKind::Comma)) {
                            break;
                        }
                        if self.at_punct(|k| matches!(k, TokKind::RParen)) {
                            break;
                        }
                    }
                }
                self.expect_punct(|k| matches!(k, TokKind::RParen), "`)`")?;
                return Ok(TypeExpr::Tuple(items));
            }
            self.expect_punct(|k| matches!(k, TokKind::RParen), "`)`")?;
            return Ok(first);
        }
        let name = self.expect_ident()?;
        let mut args = Vec::new();
        if self.eat_punct(|k| matches!(k, TokKind::LBrack)) {
            if !self.at_punct(|k| matches!(k, TokKind::RBrack)) {
                loop {
                    args.push(self.parse_type()?);
                    if !self.eat_punct(|k| matches!(k, TokKind::Comma)) {
                        break;
                    }
                    if self.at_punct(|k| matches!(k, TokKind::RBrack)) {
                        break;
                    }
                }
            }
            self.expect_punct(|k| matches!(k, TokKind::RBrack), "`]`")?;
        }
        Ok(TypeExpr::Named { name, args })
    }

    fn parse_expr(&mut self) -> Result<Expr, Diagnostic> {
        let first = self.parse_ifelse()?;
        if !self.at_punct(|k| matches!(k, TokKind::Comma)) {
            return Ok(first);
        }
        let line = first.line;
        let col = first.col;
        let mut items = vec![first];
        while self.eat_punct(|k| matches!(k, TokKind::Comma)) {
            if !self.starts_expr() {
                break;
            }
            items.push(self.parse_ifelse()?);
        }
        Ok(Expr::new(line, col, ExprKind::Tuple(items)))
    }

    fn parse_ifelse(&mut self) -> Result<Expr, Diagnostic> {
        let then_expr = self.parse_implies()?;
        if !self.eat_kw("if") {
            return Ok(then_expr);
        }
        let cond = self.parse_implies()?;
        self.expect_kw("else")?;
        let else_expr = self.parse_ifelse()?;
        let line = then_expr.line;
        let col = then_expr.col;
        Ok(Expr::new(
            line,
            col,
            ExprKind::IfElse {
                cond: Box::new(cond),
                then_expr: Box::new(then_expr),
                else_expr: Box::new(else_expr),
            },
        ))
    }

    fn parse_implies(&mut self) -> Result<Expr, Diagnostic> {
        let left = self.parse_or()?;
        if self.eat_kw("implies") {
            let right = self.parse_implies()?;
            Ok(binary(BinOp::Implies, left, right))
        } else {
            Ok(left)
        }
    }

    fn parse_or(&mut self) -> Result<Expr, Diagnostic> {
        let mut left = self.parse_and()?;
        while self.eat_kw("or") {
            let right = self.parse_and()?;
            left = binary(BinOp::Or, left, right);
        }
        Ok(left)
    }

    fn parse_and(&mut self) -> Result<Expr, Diagnostic> {
        let mut left = self.parse_not()?;
        while self.eat_kw("and") {
            let right = self.parse_not()?;
            left = binary(BinOp::And, left, right);
        }
        Ok(left)
    }

    fn parse_not(&mut self) -> Result<Expr, Diagnostic> {
        if self.eat_kw("not") {
            let (line, col) = self.prev_pos();
            let operand = self.parse_not()?;
            return Ok(Expr::new(
                line,
                col,
                ExprKind::Unary {
                    op: UnaryOp::Not,
                    operand: Box::new(operand),
                },
            ));
        }
        self.parse_cmp()
    }

    fn parse_cmp(&mut self) -> Result<Expr, Diagnostic> {
        let first = self.parse_bitor()?;
        if self.eat_kw("is") {
            let variant = self.expect_ident()?;
            let line = first.line;
            let col = first.col;
            return Ok(Expr::new(
                line,
                col,
                ExprKind::Is {
                    operand: Box::new(first),
                    variant,
                },
            ));
        }
        let mut rest = Vec::new();
        loop {
            let op = if self.eat_punct(|k| matches!(k, TokKind::EqEq)) {
                CmpOp::Eq
            } else if self.eat_punct(|k| matches!(k, TokKind::NotEq)) {
                CmpOp::Ne
            } else if self.eat_punct(|k| matches!(k, TokKind::Le)) {
                CmpOp::Le
            } else if self.eat_punct(|k| matches!(k, TokKind::Lt)) {
                CmpOp::Lt
            } else if self.eat_punct(|k| matches!(k, TokKind::Ge)) {
                CmpOp::Ge
            } else if self.eat_punct(|k| matches!(k, TokKind::Gt)) {
                CmpOp::Gt
            } else if self.eat_kw("in") {
                CmpOp::In
            } else if self.at_kw("not") && self.peek_kw("in") {
                self.bump();
                self.bump();
                CmpOp::NotIn
            } else {
                break;
            };
            rest.push((op, self.parse_bitor()?));
        }
        if rest.is_empty() {
            Ok(first)
        } else {
            let line = first.line;
            let col = first.col;
            Ok(Expr::new(
                line,
                col,
                ExprKind::Compare {
                    first: Box::new(first),
                    rest,
                },
            ))
        }
    }

    fn parse_bitor(&mut self) -> Result<Expr, Diagnostic> {
        let mut left = self.parse_bitand()?;
        while self.eat_punct(|k| matches!(k, TokKind::Pipe)) {
            let right = self.parse_bitand()?;
            left = binary(BinOp::BitOr, left, right);
        }
        Ok(left)
    }

    fn parse_bitand(&mut self) -> Result<Expr, Diagnostic> {
        let mut left = self.parse_add()?;
        while self.eat_punct(|k| matches!(k, TokKind::Amp)) {
            let right = self.parse_add()?;
            left = binary(BinOp::BitAnd, left, right);
        }
        Ok(left)
    }

    fn parse_add(&mut self) -> Result<Expr, Diagnostic> {
        let mut left = self.parse_mul()?;
        loop {
            let op = if self.eat_punct(|k| matches!(k, TokKind::Plus)) {
                BinOp::Add
            } else if self.eat_punct(|k| matches!(k, TokKind::Minus)) {
                BinOp::Sub
            } else {
                break;
            };
            left = binary(op, left, self.parse_mul()?);
        }
        Ok(left)
    }

    fn parse_mul(&mut self) -> Result<Expr, Diagnostic> {
        let mut left = self.parse_unary()?;
        loop {
            let op = if self.eat_punct(|k| matches!(k, TokKind::Star)) {
                BinOp::Mul
            } else if self.eat_punct(|k| matches!(k, TokKind::Slash)) {
                BinOp::Div
            } else if self.eat_punct(|k| matches!(k, TokKind::SlashSlash)) {
                BinOp::FloorDiv
            } else if self.eat_punct(|k| matches!(k, TokKind::Percent)) {
                BinOp::Mod
            } else {
                break;
            };
            left = binary(op, left, self.parse_unary()?);
        }
        Ok(left)
    }

    fn parse_unary(&mut self) -> Result<Expr, Diagnostic> {
        if self.eat_punct(|k| matches!(k, TokKind::Minus)) {
            let (line, col) = self.prev_pos();
            let operand = self.parse_unary()?;
            return Ok(Expr::new(
                line,
                col,
                ExprKind::Unary {
                    op: UnaryOp::Neg,
                    operand: Box::new(operand),
                },
            ));
        }
        self.parse_power()
    }

    fn parse_power(&mut self) -> Result<Expr, Diagnostic> {
        let left = self.parse_primary()?;
        if self.eat_punct(|k| matches!(k, TokKind::StarStar)) {
            let right = self.parse_unary()?;
            Ok(binary(BinOp::Pow, left, right))
        } else {
            Ok(left)
        }
    }

    fn parse_primary(&mut self) -> Result<Expr, Diagnostic> {
        let mut expr = self.parse_atom()?;
        loop {
            if self.eat_punct(|k| matches!(k, TokKind::LParen)) {
                let args = self.parse_args()?;
                let line = expr.line;
                let col = expr.col;
                expr = Expr::new(
                    line,
                    col,
                    ExprKind::Call {
                        func: Box::new(expr),
                        args,
                    },
                );
            } else if self.eat_punct(|k| matches!(k, TokKind::LBrack)) {
                expr = self.parse_subscript(expr)?;
            } else if self.eat_punct(|k| matches!(k, TokKind::Dot)) {
                let name = self.expect_ident()?;
                let line = expr.line;
                let col = expr.col;
                expr = Expr::new(
                    line,
                    col,
                    ExprKind::Attr {
                        obj: Box::new(expr),
                        name,
                    },
                );
            } else {
                break;
            }
        }
        Ok(expr)
    }

    fn parse_subscript(&mut self, expr: Expr) -> Result<Expr, Diagnostic> {
        let line = expr.line;
        let col = expr.col;
        if self.eat_punct(|k| matches!(k, TokKind::Colon)) {
            let hi = if self.at_punct(|k| matches!(k, TokKind::RBrack)) {
                None
            } else {
                Some(Box::new(self.parse_ifelse()?))
            };
            self.expect_punct(|k| matches!(k, TokKind::RBrack), "`]`")?;
            return Ok(Expr::new(
                line,
                col,
                ExprKind::Slice {
                    obj: Box::new(expr),
                    lo: None,
                    hi,
                },
            ));
        }
        let index = self.parse_ifelse()?;
        if self.eat_punct(|k| matches!(k, TokKind::Colon)) {
            let hi = if self.at_punct(|k| matches!(k, TokKind::RBrack)) {
                None
            } else {
                Some(Box::new(self.parse_ifelse()?))
            };
            self.expect_punct(|k| matches!(k, TokKind::RBrack), "`]`")?;
            return Ok(Expr::new(
                line,
                col,
                ExprKind::Slice {
                    obj: Box::new(expr),
                    lo: Some(Box::new(index)),
                    hi,
                },
            ));
        }
        self.expect_punct(|k| matches!(k, TokKind::RBrack), "`]`")?;
        Ok(Expr::new(
            line,
            col,
            ExprKind::Index {
                obj: Box::new(expr),
                index: Box::new(index),
            },
        ))
    }

    fn parse_atom(&mut self) -> Result<Expr, Diagnostic> {
        let (line, col) = self.cur_pos();
        if self.eat_kw("true") {
            return Ok(Expr::new(line, col, ExprKind::Bool(true)));
        }
        if self.eat_kw("false") {
            return Ok(Expr::new(line, col, ExprKind::Bool(false)));
        }
        if self.eat_kw("none") {
            return Ok(Expr::new(line, col, ExprKind::None));
        }
        if let TokKind::Int(n) = self.cur_kind().clone() {
            self.bump();
            return Ok(Expr::new(line, col, ExprKind::Int(n)));
        }
        if let TokKind::Float(n) = self.cur_kind().clone() {
            self.bump();
            return Ok(Expr::new(line, col, ExprKind::Float(n)));
        }
        if let TokKind::Str(s) = self.cur_kind().clone() {
            self.bump();
            return Ok(Expr::new(line, col, ExprKind::Str(s)));
        }
        if let TokKind::FStr(segs) = self.cur_kind().clone() {
            self.bump();
            return self.finish_fstr(segs, line, col);
        }
        if self.eat_punct(|k| matches!(k, TokKind::LParen)) {
            return self.parse_paren(line, col);
        }
        if self.eat_punct(|k| matches!(k, TokKind::LBrack)) {
            return self.parse_list(line, col);
        }
        if self.eat_punct(|k| matches!(k, TokKind::LBrace)) {
            return self.parse_brace(line, col);
        }
        if matches!(self.cur_kind(), TokKind::Ident(_)) {
            let name = self.expect_ident()?;
            return Ok(Expr::new(line, col, ExprKind::Name(name)));
        }
        Err(self.error("expected an expression"))
    }

    fn finish_fstr(&self, segs: Vec<FSeg>, line: u32, col: u32) -> Result<Expr, Diagnostic> {
        let mut parts = Vec::new();
        for seg in segs {
            match seg {
                FSeg::Lit(text) => parts.push(FPart::Lit(text)),
                FSeg::Code(code) => {
                    if code.trim().is_empty() {
                        return Err(self.error_at(line, col, "empty f-string expression"));
                    }
                    let expr = parse_embedded(&code, &self.file, line)?;
                    parts.push(FPart::Expr(expr));
                }
            }
        }
        Ok(Expr::new(line, col, ExprKind::FStr(parts)))
    }

    fn parse_paren(&mut self, line: u32, col: u32) -> Result<Expr, Diagnostic> {
        if self.eat_punct(|k| matches!(k, TokKind::RParen)) {
            return Ok(Expr::new(line, col, ExprKind::Tuple(Vec::new())));
        }
        let expr = self.parse_expr()?;
        self.expect_punct(|k| matches!(k, TokKind::RParen), "`)`")?;
        Ok(expr)
    }

    fn parse_list(&mut self, line: u32, col: u32) -> Result<Expr, Diagnostic> {
        if self.eat_punct(|k| matches!(k, TokKind::RBrack)) {
            return Ok(Expr::new(line, col, ExprKind::List(Vec::new())));
        }
        let first = self.parse_ifelse()?;
        if self.eat_kw("for") {
            let clauses = self.parse_comp_clauses()?;
            self.expect_punct(|k| matches!(k, TokKind::RBrack), "`]`")?;
            return Ok(Expr::new(
                line,
                col,
                ExprKind::Comp {
                    kind: CompKind::List,
                    elt: Box::new(first),
                    value: None,
                    clauses,
                },
            ));
        }
        let mut items = vec![first];
        while self.eat_punct(|k| matches!(k, TokKind::Comma)) {
            if self.at_punct(|k| matches!(k, TokKind::RBrack)) {
                break;
            }
            items.push(self.parse_ifelse()?);
        }
        self.expect_punct(|k| matches!(k, TokKind::RBrack), "`]`")?;
        Ok(Expr::new(line, col, ExprKind::List(items)))
    }

    fn parse_brace(&mut self, line: u32, col: u32) -> Result<Expr, Diagnostic> {
        if self.eat_punct(|k| matches!(k, TokKind::RBrace)) {
            return Ok(Expr::new(line, col, ExprKind::Map(Vec::new())));
        }
        let first = self.parse_ifelse()?;
        if self.eat_punct(|k| matches!(k, TokKind::Colon)) {
            let value = self.parse_ifelse()?;
            if self.eat_kw("for") {
                let clauses = self.parse_comp_clauses()?;
                self.expect_punct(|k| matches!(k, TokKind::RBrace), "`}`")?;
                return Ok(Expr::new(
                    line,
                    col,
                    ExprKind::Comp {
                        kind: CompKind::Map,
                        elt: Box::new(first),
                        value: Some(Box::new(value)),
                        clauses,
                    },
                ));
            }
            let mut entries = vec![(first, value)];
            while self.eat_punct(|k| matches!(k, TokKind::Comma)) {
                if self.at_punct(|k| matches!(k, TokKind::RBrace)) {
                    break;
                }
                let key = self.parse_ifelse()?;
                self.expect_punct(|k| matches!(k, TokKind::Colon), "`:`")?;
                let val = self.parse_ifelse()?;
                entries.push((key, val));
            }
            self.expect_punct(|k| matches!(k, TokKind::RBrace), "`}`")?;
            return Ok(Expr::new(line, col, ExprKind::Map(entries)));
        }
        if self.eat_kw("for") {
            let clauses = self.parse_comp_clauses()?;
            self.expect_punct(|k| matches!(k, TokKind::RBrace), "`}`")?;
            return Ok(Expr::new(
                line,
                col,
                ExprKind::Comp {
                    kind: CompKind::Set,
                    elt: Box::new(first),
                    value: None,
                    clauses,
                },
            ));
        }
        let mut items = vec![first];
        while self.eat_punct(|k| matches!(k, TokKind::Comma)) {
            if self.at_punct(|k| matches!(k, TokKind::RBrace)) {
                break;
            }
            items.push(self.parse_ifelse()?);
        }
        self.expect_punct(|k| matches!(k, TokKind::RBrace), "`}`")?;
        Ok(Expr::new(line, col, ExprKind::Set(items)))
    }

    /// `for` was already consumed.
    fn parse_comp_clauses(&mut self) -> Result<Vec<CompClause>, Diagnostic> {
        let mut clauses = Vec::new();
        loop {
            let target = self.parse_target()?;
            self.expect_kw("in")?;
            let iter = self.parse_implies()?;
            let mut conds = Vec::new();
            while self.eat_kw("if") {
                conds.push(self.parse_implies()?);
            }
            clauses.push(CompClause {
                target,
                iter,
                conds,
            });
            if !self.eat_kw("for") {
                break;
            }
        }
        Ok(clauses)
    }

    fn parse_target(&mut self) -> Result<Target, Diagnostic> {
        if self.eat_punct(|k| matches!(k, TokKind::LParen)) {
            let mut names = vec![self.expect_ident()?];
            while self.eat_punct(|k| matches!(k, TokKind::Comma)) {
                if self.at_punct(|k| matches!(k, TokKind::RParen)) {
                    break;
                }
                names.push(self.expect_ident()?);
            }
            self.expect_punct(|k| matches!(k, TokKind::RParen), "`)`")?;
            return Ok(collapse_target(names));
        }
        let first = self.expect_ident()?;
        if !self.at_punct(|k| matches!(k, TokKind::Comma)) {
            return Ok(Target::Name(first));
        }
        let mut names = vec![first];
        while self.eat_punct(|k| matches!(k, TokKind::Comma)) {
            names.push(self.expect_ident()?);
        }
        Ok(Target::Tuple(names))
    }

    /// `(` was already consumed. Consumes the closing `)`.
    fn parse_args(&mut self) -> Result<Vec<Arg>, Diagnostic> {
        let mut args = Vec::new();
        if self.eat_punct(|k| matches!(k, TokKind::RParen)) {
            return Ok(args);
        }
        loop {
            let mut arg = if self.looks_like_kwarg() {
                let name = self.expect_ident()?;
                self.expect_punct(|k| matches!(k, TokKind::Eq), "`=`")?;
                Arg {
                    name: Some(name),
                    value: self.parse_ifelse()?,
                }
            } else {
                Arg {
                    name: None,
                    value: self.parse_ifelse()?,
                }
            };
            if self.eat_kw("for") {
                if arg.name.is_some() {
                    return Err(self.error("a generator cannot be a keyword argument"));
                }
                let clauses = self.parse_comp_clauses()?;
                let line = arg.value.line;
                let col = arg.value.col;
                arg.value = Expr::new(
                    line,
                    col,
                    ExprKind::Comp {
                        kind: CompKind::Gen,
                        elt: Box::new(arg.value),
                        value: None,
                        clauses,
                    },
                );
            }
            args.push(arg);
            if !self.eat_punct(|k| matches!(k, TokKind::Comma)) {
                break;
            }
            if self.at_punct(|k| matches!(k, TokKind::RParen)) {
                break;
            }
        }
        self.expect_punct(|k| matches!(k, TokKind::RParen), "`)`")?;
        Ok(args)
    }

    fn looks_like_kwarg(&self) -> bool {
        matches!(self.cur_kind(), TokKind::Ident(_)) && matches!(self.peek_kind(), TokKind::Eq)
    }

    fn starts_expr(&self) -> bool {
        match self.cur_kind() {
            TokKind::Ident(_)
            | TokKind::Int(_)
            | TokKind::Float(_)
            | TokKind::Str(_)
            | TokKind::FStr(_)
            | TokKind::LParen
            | TokKind::LBrack
            | TokKind::LBrace
            | TokKind::Minus => true,
            TokKind::Keyword(k) => matches!(k.as_str(), "true" | "false" | "none" | "not"),
            _ => false,
        }
    }

    fn cur(&self) -> &Tok {
        &self.toks[self.i.min(self.toks.len() - 1)]
    }

    fn cur_kind(&self) -> &TokKind {
        &self.cur().kind
    }

    fn peek_kind(&self) -> &TokKind {
        let j = (self.i + 1).min(self.toks.len() - 1);
        &self.toks[j].kind
    }

    fn cur_pos(&self) -> (u32, u32) {
        (self.cur().line, self.cur().col)
    }

    fn prev_pos(&self) -> (u32, u32) {
        (self.last_line, self.last_col)
    }

    fn bump(&mut self) {
        let line = self.cur().line;
        let col = self.cur().col;
        self.last_line = line;
        self.last_col = col;
        if self.i + 1 < self.toks.len() {
            self.i += 1;
        }
    }

    fn at_eof(&self) -> bool {
        matches!(self.cur_kind(), TokKind::Eof)
    }

    fn at_newline(&self) -> bool {
        matches!(self.cur_kind(), TokKind::Newline)
    }

    fn at_dedent(&self) -> bool {
        matches!(self.cur_kind(), TokKind::Dedent)
    }

    fn at_kw(&self, kw: &str) -> bool {
        matches!(self.cur_kind(), TokKind::Keyword(k) if k == kw)
    }

    fn peek_kw(&self, kw: &str) -> bool {
        matches!(self.peek_kind(), TokKind::Keyword(k) if k == kw)
    }

    fn eat_kw(&mut self, kw: &str) -> bool {
        if self.at_kw(kw) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn expect_kw(&mut self, kw: &str) -> Result<(), Diagnostic> {
        if self.eat_kw(kw) {
            Ok(())
        } else {
            Err(self.error(format!(
                "expected `{kw}`, found {}",
                tok_desc(self.cur_kind())
            )))
        }
    }

    fn at_punct(&self, pred: impl Fn(&TokKind) -> bool) -> bool {
        pred(self.cur_kind())
    }

    fn eat_punct(&mut self, pred: impl Fn(&TokKind) -> bool) -> bool {
        if pred(self.cur_kind()) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn expect_punct(
        &mut self,
        pred: impl Fn(&TokKind) -> bool,
        what: &str,
    ) -> Result<(), Diagnostic> {
        if self.eat_punct(pred) {
            Ok(())
        } else {
            Err(self.error(format!(
                "expected {what}, found {}",
                tok_desc(self.cur_kind())
            )))
        }
    }

    fn expect_ident(&mut self) -> Result<String, Diagnostic> {
        match self.cur_kind().clone() {
            TokKind::Ident(name) => {
                self.bump();
                Ok(name)
            }
            TokKind::Keyword(k) => Err(self.error(format!("expected a name, found keyword `{k}`"))),
            _ => Err(self.error(format!(
                "expected a name, found {}",
                tok_desc(self.cur_kind())
            ))),
        }
    }

    fn eat_word(&mut self, word: &str) -> bool {
        let matches = match self.cur_kind() {
            TokKind::Ident(s) | TokKind::Keyword(s) => s == word,
            _ => false,
        };
        if matches {
            self.bump();
        }
        matches
    }

    fn expect_word(&mut self) -> Result<String, Diagnostic> {
        match self.cur_kind().clone() {
            TokKind::Ident(name) | TokKind::Keyword(name) => {
                self.bump();
                Ok(name)
            }
            _ => Err(self.error(format!(
                "expected a word, found {}",
                tok_desc(self.cur_kind())
            ))),
        }
    }

    fn expect_str(&mut self) -> Result<String, Diagnostic> {
        match self.cur_kind().clone() {
            TokKind::Str(s) => {
                self.bump();
                Ok(s)
            }
            _ => Err(self.error(format!(
                "expected a string, found {}",
                tok_desc(self.cur_kind())
            ))),
        }
    }

    fn expect_newline(&mut self) -> Result<(), Diagnostic> {
        if self.eat_punct(|k| matches!(k, TokKind::Newline)) || self.at_eof() {
            Ok(())
        } else {
            Err(self.error(format!(
                "expected a newline, found {}",
                tok_desc(self.cur_kind())
            )))
        }
    }

    fn expect_indent(&mut self) -> Result<(), Diagnostic> {
        self.expect_punct(|k| matches!(k, TokKind::Indent), "an indented block")
    }

    fn expect_dedent(&mut self) -> Result<(), Diagnostic> {
        if self.at_eof() {
            Ok(())
        } else {
            self.expect_punct(|k| matches!(k, TokKind::Dedent), "the end of the block")
        }
    }

    fn skip_newlines(&mut self) {
        while self.at_newline() {
            self.bump();
        }
    }

    fn error(&self, message: impl Into<String>) -> Diagnostic {
        let (line, col) = self.cur_pos();
        self.error_at(line, col, message)
    }

    fn error_at(&self, line: u32, col: u32, message: impl Into<String>) -> Diagnostic {
        Diagnostic::new(&self.file, E_PARSE, line, col, message)
    }
}

fn parse_embedded(code: &str, file: &str, line: u32) -> Result<Expr, Diagnostic> {
    let mut p = Parser::new(lex_at(code, file, line)?, file);
    let expr = p.parse_ifelse()?;
    p.skip_newlines();
    if !p.at_eof() {
        return Err(p.error("trailing tokens in an f-string"));
    }
    Ok(expr)
}

fn binary(op: BinOp, left: Expr, right: Expr) -> Expr {
    let line = left.line;
    let col = left.col;
    Expr::new(
        line,
        col,
        ExprKind::Binary {
            op,
            left: Box::new(left),
            right: Box::new(right),
        },
    )
}

fn collapse_target(names: Vec<String>) -> Target {
    if names.len() == 1 {
        Target::Name(names.into_iter().next().expect("name"))
    } else {
        Target::Tuple(names)
    }
}

fn empty_fn(
    name: String,
    params: Vec<Param>,
    ret: Option<TypeExpr>,
    line: u32,
    col: u32,
) -> FnDecl {
    FnDecl {
        name,
        params,
        ret,
        effects: Vec::new(),
        requires: Vec::new(),
        raises: Vec::new(),
        ensures: Vec::new(),
        on_raise: Vec::new(),
        examples: Vec::new(),
        line,
        col,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn read_contract(rel: &str) -> String {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples")
            .join(rel);
        std::fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("read {}: {err}", path.display()))
    }

    #[test]
    fn parses_golden_contracts() {
        let slug = parse_contract(&read_contract("slug/contracts/slug.writ"), "slug.writ").unwrap();
        assert_eq!(slug.module, "slug");
        assert_eq!(slug.fns.len(), 1);
        assert_eq!(slug.fns[0].examples.len(), 3);
        assert_eq!(slug.defs.len(), 2);

        let ledger = parse_contract(
            &read_contract("ledger/contracts/ledger.writ"),
            "ledger.writ",
        )
        .unwrap();
        assert_eq!(ledger.fns[0].effects, vec!["events".to_string()]);
        assert_eq!(ledger.fns[0].raises.len(), 3);
        assert_eq!(
            ledger.fns[0].examples[2].raises.as_deref(),
            Some("UnknownAccount")
        );
        assert_eq!(ledger.fns[0].examples.len(), 4);
        assert!(ledger.ports.iter().any(|p| p.name == "Events" && !p.audit));

        let webhook = parse_contract(
            &read_contract("webhook/contracts/webhook.writ"),
            "webhook.writ",
        )
        .unwrap();
        assert!(
            webhook
                .ports
                .iter()
                .any(|p| p.name == "AuditLog" && p.audit)
        );
        let seen = webhook
            .ports
            .iter()
            .find(|p| p.name == "SeenEvents")
            .unwrap();
        assert_eq!(seen.state.len(), 1);
        assert!(
            seen.methods
                .iter()
                .any(|m| m.name == "add" && m.body.is_some())
        );
        assert_eq!(webhook.fns[0].examples.len(), 3);

        let rate = parse_contract(
            &read_contract("rate_limit/contracts/rate_limit.writ"),
            "rate_limit.writ",
        )
        .unwrap();
        assert_eq!(rate.fns[0].name, "allow");
        assert_eq!(rate.fns[0].examples.len(), 3);
        assert!(rate.ports.is_empty());
    }
}
