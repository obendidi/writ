//! Lexer for `.wr` and `.writ` sources.
//!
//! Indentation follows the contract language: 4 spaces per level, no tabs.
//! Newlines inside `()`, `[]`, and `{}` are ignored. `#` comments run to
//! end of line and do not affect indentation.

use crate::diag::{Diagnostic, E_INDENT, E_PARSE, E_TAB};

const KEYWORDS: &[&str] = &[
    "and",
    "bind",
    "camelcase",
    "def",
    "effects",
    "elif",
    "else",
    "enum",
    "ensures",
    "examples",
    "false",
    "fn",
    "for",
    "forall",
    "if",
    "implements",
    "implies",
    "in",
    "is",
    "law",
    "mut",
    "none",
    "not",
    "on",
    "or",
    "port",
    "python",
    "raise",
    "raises",
    "requires",
    "return",
    "state",
    "true",
    "type",
    "typescript",
    "use",
    "when",
    "where",
    "while",
    "writ",
];

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Tok {
    pub kind: TokKind,
    pub line: u32,
    pub col: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum TokKind {
    Newline,
    Indent,
    Dedent,
    Eof,
    Ident(String),
    Keyword(String),
    Int(i128),
    Float(f64),
    Str(String),
    FStr(Vec<FSeg>),
    LParen,
    RParen,
    LBrack,
    RBrack,
    LBrace,
    RBrace,
    Comma,
    Colon,
    Dot,
    Eq,
    EqEq,
    NotEq,
    Lt,
    Le,
    Gt,
    Ge,
    Plus,
    Minus,
    Star,
    StarStar,
    Slash,
    SlashSlash,
    Percent,
    Pipe,
    Amp,
    Arrow,
    Question,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum FSeg {
    Lit(String),
    Code(String),
}

pub(crate) fn lex(src: &str, file: &str) -> Result<Vec<Tok>, Diagnostic> {
    lex_at(src, file, 1)
}

pub(crate) fn lex_at(src: &str, file: &str, start_line: u32) -> Result<Vec<Tok>, Diagnostic> {
    let normalized = src.replace("\r\n", "\n").replace('\r', "\n");
    let mut lx = Lexer {
        chars: normalized.chars().collect(),
        i: 0,
        line: start_line,
        col: 1,
        file: file.to_string(),
        paren: 0,
        at_bol: true,
        indents: vec![0],
        tokens: Vec::new(),
    };
    lx.run()?;
    Ok(lx.tokens)
}

struct Lexer {
    chars: Vec<char>,
    i: usize,
    line: u32,
    col: u32,
    file: String,
    paren: i32,
    at_bol: bool,
    indents: Vec<usize>,
    tokens: Vec<Tok>,
}

impl Lexer {
    fn run(&mut self) -> Result<(), Diagnostic> {
        while self.i < self.chars.len() {
            if self.at_bol && self.paren == 0 {
                self.scan_indent()?;
                if self.i >= self.chars.len() {
                    break;
                }
                if self.at_bol {
                    continue;
                }
            }
            self.scan_token()?;
        }
        if !self.at_bol {
            self.push(TokKind::Newline, self.line, self.col);
        }
        while self.indents.len() > 1 {
            self.indents.pop();
            self.push(TokKind::Dedent, self.line, self.col);
        }
        self.push(TokKind::Eof, self.line, self.col);
        Ok(())
    }

    fn scan_indent(&mut self) -> Result<(), Diagnostic> {
        let line = self.line;
        let col = self.col;
        let mut spaces = 0usize;
        let mut saw_tab = false;
        while matches!(self.peek(), Some(' ' | '\t')) {
            if self.peek() == Some('\t') {
                saw_tab = true;
            }
            self.bump();
            spaces += 1;
        }
        if saw_tab {
            return Err(self.err(E_TAB, line, col, "tab in indentation"));
        }
        match self.peek() {
            None => {
                self.i = self.chars.len();
            }
            Some('\n') => {
                self.bump();
                self.at_bol = true;
            }
            Some('#') => {
                self.skip_to_eol();
                if self.peek() == Some('\n') {
                    self.bump();
                }
                self.at_bol = true;
            }
            _ => {
                let current = *self.indents.last().expect("indent stack");
                if spaces > current {
                    if spaces != current + 4 {
                        return Err(self.err(
                            E_INDENT,
                            line,
                            col,
                            "indentation must increase by exactly 4 spaces",
                        ));
                    }
                    self.indents.push(spaces);
                    self.push(TokKind::Indent, line, col);
                } else if spaces < current {
                    while spaces < *self.indents.last().expect("indent stack") {
                        self.indents.pop();
                        self.push(TokKind::Dedent, line, col);
                    }
                    if spaces != *self.indents.last().expect("indent stack") {
                        return Err(self.err(
                            E_INDENT,
                            line,
                            col,
                            "indentation does not match an outer block",
                        ));
                    }
                }
                self.at_bol = false;
            }
        }
        Ok(())
    }

    fn scan_token(&mut self) -> Result<(), Diagnostic> {
        let line = self.line;
        let col = self.col;
        let Some(c) = self.peek() else {
            return Ok(());
        };
        match c {
            ' ' | '\t' => {
                self.bump();
            }
            '#' => self.skip_to_eol(),
            '\n' => {
                self.bump();
                if self.paren == 0 {
                    self.push(TokKind::Newline, line, col);
                    self.at_bol = true;
                }
            }
            '(' => self.punct(TokKind::LParen, 1),
            ')' => self.punct(TokKind::RParen, -1),
            '[' => self.punct(TokKind::LBrack, 1),
            ']' => self.punct(TokKind::RBrack, -1),
            '{' => self.punct(TokKind::LBrace, 1),
            '}' => self.punct(TokKind::RBrace, -1),
            ',' => self.simple(TokKind::Comma),
            ':' => self.simple(TokKind::Colon),
            '?' => self.simple(TokKind::Question),
            '|' => self.simple(TokKind::Pipe),
            '&' => self.simple(TokKind::Amp),
            '+' => self.simple(TokKind::Plus),
            '%' => self.simple(TokKind::Percent),
            '.' => self.simple(TokKind::Dot),
            '-' => {
                self.bump();
                if self.peek() == Some('>') {
                    self.bump();
                    self.push(TokKind::Arrow, line, col);
                } else {
                    self.push(TokKind::Minus, line, col);
                }
            }
            '*' => {
                self.bump();
                if self.peek() == Some('*') {
                    self.bump();
                    self.push(TokKind::StarStar, line, col);
                } else {
                    self.push(TokKind::Star, line, col);
                }
            }
            '/' => {
                self.bump();
                if self.peek() == Some('/') {
                    self.bump();
                    self.push(TokKind::SlashSlash, line, col);
                } else {
                    self.push(TokKind::Slash, line, col);
                }
            }
            '=' => {
                self.bump();
                if self.peek() == Some('=') {
                    self.bump();
                    self.push(TokKind::EqEq, line, col);
                } else {
                    self.push(TokKind::Eq, line, col);
                }
            }
            '!' => {
                self.bump();
                if self.peek() == Some('=') {
                    self.bump();
                    self.push(TokKind::NotEq, line, col);
                } else {
                    return Err(self.err(E_PARSE, line, col, "expected `!=`"));
                }
            }
            '<' => {
                self.bump();
                if self.peek() == Some('=') {
                    self.bump();
                    self.push(TokKind::Le, line, col);
                } else {
                    self.push(TokKind::Lt, line, col);
                }
            }
            '>' => {
                self.bump();
                if self.peek() == Some('=') {
                    self.bump();
                    self.push(TokKind::Ge, line, col);
                } else {
                    self.push(TokKind::Gt, line, col);
                }
            }
            '"' => {
                let s = self.lex_string(line, col)?;
                self.push(TokKind::Str(s), line, col);
            }
            c if is_ident_start(c) => {
                if c == 'f' && self.peek_at(1) == Some('"') {
                    let segs = self.lex_fstr(line, col)?;
                    self.push(TokKind::FStr(segs), line, col);
                } else {
                    let word = self.lex_word();
                    let kind = if KEYWORDS.contains(&word.as_str()) {
                        TokKind::Keyword(word)
                    } else {
                        TokKind::Ident(word)
                    };
                    self.push(kind, line, col);
                }
            }
            c if c.is_ascii_digit() => {
                let kind = self.lex_number(line, col)?;
                self.push(kind, line, col);
            }
            other => {
                return Err(self.err(
                    E_PARSE,
                    line,
                    col,
                    format!("unexpected character `{other}`"),
                ));
            }
        }
        Ok(())
    }

    fn punct(&mut self, kind: TokKind, delta: i32) {
        let line = self.line;
        let col = self.col;
        self.bump();
        self.paren += delta;
        if self.paren < 0 {
            self.paren = 0;
        }
        self.push(kind, line, col);
    }

    fn simple(&mut self, kind: TokKind) {
        let line = self.line;
        let col = self.col;
        self.bump();
        self.push(kind, line, col);
    }

    fn lex_word(&mut self) -> String {
        let mut s = String::new();
        while let Some(c) = self.peek() {
            if is_ident_continue(c) {
                s.push(c);
                self.bump();
            } else {
                break;
            }
        }
        s
    }

    fn lex_number(&mut self, line: u32, col: u32) -> Result<TokKind, Diagnostic> {
        let mut raw = String::new();
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() || c == '_' {
                raw.push(c);
                self.bump();
            } else {
                break;
            }
        }
        let mut is_float = false;
        if self.peek() == Some('.') && self.peek_at(1).is_some_and(|c| c.is_ascii_digit()) {
            is_float = true;
            raw.push(self.bump());
            while let Some(c) = self.peek() {
                if c.is_ascii_digit() || c == '_' {
                    raw.push(c);
                    self.bump();
                } else {
                    break;
                }
            }
        }
        if raw.ends_with('_') || raw.contains("__") || raw.contains("._") || raw.contains("_.") {
            return Err(self.err(E_PARSE, line, col, "invalid numeric literal"));
        }
        let clean: String = raw.chars().filter(|c| *c != '_').collect();
        if is_float {
            let v: f64 = clean
                .parse()
                .map_err(|_| self.err(E_PARSE, line, col, "invalid float"))?;
            Ok(TokKind::Float(v))
        } else {
            let v: i128 = clean
                .parse()
                .map_err(|_| self.err(E_PARSE, line, col, "integer does not fit in i128"))?;
            Ok(TokKind::Int(v))
        }
    }

    fn lex_string(&mut self, line: u32, col: u32) -> Result<String, Diagnostic> {
        self.bump();
        let mut out = String::new();
        loop {
            let Some(c) = self.peek() else {
                return Err(self.err(E_PARSE, line, col, "unterminated string"));
            };
            if c == '"' {
                self.bump();
                break;
            }
            if c == '\n' {
                return Err(self.err(E_PARSE, line, col, "unterminated string"));
            }
            if c == '\\' {
                self.bump();
                out.push(self.lex_escape(line, col)?);
            } else {
                out.push(self.bump());
            }
        }
        Ok(out)
    }

    fn lex_fstr(&mut self, line: u32, col: u32) -> Result<Vec<FSeg>, Diagnostic> {
        self.bump(); // f
        self.bump(); // "
        let mut segs = Vec::new();
        let mut lit = String::new();
        loop {
            let Some(c) = self.peek() else {
                return Err(self.err(E_PARSE, line, col, "unterminated f-string"));
            };
            if c == '"' {
                self.bump();
                break;
            }
            if c == '\n' {
                return Err(self.err(E_PARSE, line, col, "unterminated f-string"));
            }
            if c == '{' {
                if !lit.is_empty() {
                    segs.push(FSeg::Lit(std::mem::take(&mut lit)));
                }
                self.bump();
                let code = self.lex_fstr_code(line, col)?;
                segs.push(FSeg::Code(code));
            } else if c == '\\' {
                self.bump();
                lit.push(self.lex_escape(line, col)?);
            } else {
                lit.push(self.bump());
            }
        }
        if !lit.is_empty() {
            segs.push(FSeg::Lit(lit));
        }
        Ok(segs)
    }

    fn lex_fstr_code(&mut self, line: u32, col: u32) -> Result<String, Diagnostic> {
        let mut code = String::new();
        let mut depth = 1i32;
        let mut in_str = false;
        let mut escape = false;
        while let Some(c) = self.peek() {
            if in_str {
                code.push(c);
                self.bump();
                if escape {
                    escape = false;
                } else if c == '\\' {
                    escape = true;
                } else if c == '"' {
                    in_str = false;
                }
                continue;
            }
            if c == '"' {
                in_str = true;
                code.push(c);
                self.bump();
                continue;
            }
            if c == '{' {
                depth += 1;
                code.push(c);
                self.bump();
                continue;
            }
            if c == '}' {
                depth -= 1;
                self.bump();
                if depth == 0 {
                    return Ok(code);
                }
                code.push('}');
                continue;
            }
            if c == '\n' {
                return Err(self.err(E_PARSE, line, col, "unterminated f-string expression"));
            }
            code.push(c);
            self.bump();
        }
        Err(self.err(E_PARSE, line, col, "unterminated f-string expression"))
    }

    fn lex_escape(&mut self, line: u32, col: u32) -> Result<char, Diagnostic> {
        let Some(c) = self.peek() else {
            return Err(self.err(E_PARSE, line, col, "unterminated escape"));
        };
        self.bump();
        match c {
            'n' => Ok('\n'),
            't' => Ok('\t'),
            'r' => Ok('\r'),
            '"' => Ok('"'),
            '\\' => Ok('\\'),
            'u' => self.lex_unicode(line, col),
            _ => Err(self.err(E_PARSE, line, col, format!("unknown escape `\\{c}`"))),
        }
    }

    fn lex_unicode(&mut self, line: u32, col: u32) -> Result<char, Diagnostic> {
        if self.peek() != Some('{') {
            return Err(self.err(E_PARSE, line, col, "expected `\\u{...}`"));
        }
        self.bump();
        let mut hex = String::new();
        while let Some(c) = self.peek() {
            if c == '}' {
                break;
            }
            if !c.is_ascii_hexdigit() || hex.len() >= 6 {
                return Err(self.err(E_PARSE, line, col, "bad unicode escape"));
            }
            hex.push(c);
            self.bump();
        }
        if hex.is_empty() || self.peek() != Some('}') {
            return Err(self.err(E_PARSE, line, col, "bad unicode escape"));
        }
        self.bump();
        let cp = u32::from_str_radix(&hex, 16)
            .map_err(|_| self.err(E_PARSE, line, col, "bad unicode escape"))?;
        char::from_u32(cp).ok_or_else(|| self.err(E_PARSE, line, col, "invalid code point"))
    }

    fn skip_to_eol(&mut self) {
        while let Some(c) = self.peek() {
            if c == '\n' {
                break;
            }
            self.bump();
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.i).copied()
    }

    fn peek_at(&self, n: usize) -> Option<char> {
        self.chars.get(self.i + n).copied()
    }

    fn bump(&mut self) -> char {
        let c = self.chars[self.i];
        self.i += 1;
        if c == '\n' {
            self.line += 1;
            self.col = 1;
        } else {
            self.col += 1;
        }
        c
    }

    fn push(&mut self, kind: TokKind, line: u32, col: u32) {
        self.tokens.push(Tok { kind, line, col });
    }

    fn err(&self, code: &str, line: u32, col: u32, message: impl Into<String>) -> Diagnostic {
        Diagnostic::new(&self.file, code, line, col, message)
    }
}

fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

fn is_ident_continue(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

pub(crate) fn tok_desc(kind: &TokKind) -> String {
    match kind {
        TokKind::Newline => "newline".into(),
        TokKind::Indent => "indent".into(),
        TokKind::Dedent => "dedent".into(),
        TokKind::Eof => "end of file".into(),
        TokKind::Ident(s) => format!("name `{s}`"),
        TokKind::Keyword(s) => format!("keyword `{s}`"),
        TokKind::Int(n) => format!("integer {n}"),
        TokKind::Float(n) => format!("float {n}"),
        TokKind::Str(_) => "string".into(),
        TokKind::FStr(_) => "f-string".into(),
        TokKind::LParen => "`(`".into(),
        TokKind::RParen => "`)`".into(),
        TokKind::LBrack => "`[`".into(),
        TokKind::RBrack => "`]`".into(),
        TokKind::LBrace => "`{`".into(),
        TokKind::RBrace => "`}`".into(),
        TokKind::Comma => "`,`".into(),
        TokKind::Colon => "`:`".into(),
        TokKind::Dot => "`.`".into(),
        TokKind::Eq => "`=`".into(),
        TokKind::EqEq => "`==`".into(),
        TokKind::NotEq => "`!=`".into(),
        TokKind::Lt => "`<`".into(),
        TokKind::Le => "`<=`".into(),
        TokKind::Gt => "`>`".into(),
        TokKind::Ge => "`>=`".into(),
        TokKind::Plus => "`+`".into(),
        TokKind::Minus => "`-`".into(),
        TokKind::Star => "`*`".into(),
        TokKind::StarStar => "`**`".into(),
        TokKind::Slash => "`/`".into(),
        TokKind::SlashSlash => "`//`".into(),
        TokKind::Percent => "`%`".into(),
        TokKind::Pipe => "`|`".into(),
        TokKind::Amp => "`&`".into(),
        TokKind::Arrow => "`->`".into(),
        TokKind::Question => "`?`".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(src: &str) -> String {
        lex(src, "t.wr")
            .unwrap()
            .into_iter()
            .map(|t| match t.kind {
                TokKind::Newline => "nl".into(),
                TokKind::Indent => "indent".into(),
                TokKind::Dedent => "dedent".into(),
                TokKind::Eof => "eof".into(),
                TokKind::Ident(s) => format!("id:{s}"),
                TokKind::Keyword(s) => format!("kw:{s}"),
                TokKind::Int(n) => format!("int:{n}"),
                other => tok_desc(&other),
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn indents_a_function_body() {
        assert_eq!(
            kinds("fn f():\n    return 1\n"),
            "kw:fn id:f `(` `)` `:` nl indent kw:return int:1 nl dedent eof"
        );
    }

    #[test]
    fn blank_lines_do_not_dedent() {
        let src = "fn f():\n    return 1\n\nfn g():\n    return 2\n";
        assert_eq!(
            kinds(src),
            "kw:fn id:f `(` `)` `:` nl indent kw:return int:1 nl dedent kw:fn id:g `(` `)` `:` nl indent kw:return int:2 nl dedent eof"
        );
    }

    #[test]
    fn paren_newlines_are_ignored() {
        assert_eq!(
            kinds("fn f():\n    return (1 +\n        2)\n"),
            "kw:fn id:f `(` `)` `:` nl indent kw:return `(` int:1 `+` int:2 `)` nl dedent eof"
        );
    }

    #[test]
    fn underscores_in_integers() {
        assert_eq!(kinds("10_000\n"), "int:10000 nl eof");
    }

    #[test]
    fn tab_is_rejected() {
        let err = lex("fn f():\n\treturn 1\n", "t.wr").unwrap_err();
        assert_eq!(err.code, E_TAB);
    }

    #[test]
    fn fstring_segments() {
        let toks = lex("f\"TX:{t.src}\"\n", "t.wr").unwrap();
        match &toks[0].kind {
            TokKind::FStr(segs) => {
                assert_eq!(
                    segs,
                    &vec![FSeg::Lit("TX:".into()), FSeg::Code("t.src".into()),]
                );
            }
            other => panic!("expected f-string, got {}", tok_desc(other)),
        }
    }
}
