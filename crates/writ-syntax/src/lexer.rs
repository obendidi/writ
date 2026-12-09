//! Tokenizer with Python-style layout: `NEWLINE` ends a logical line, `INDENT`/`DEDENT` open and
//! close blocks, newlines inside brackets are ignored. Comments are kept aside for the formatter.

use crate::ast::Span;
use crate::diag::Diagnostic;
use crate::pos::SourceMap;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Tok {
    /// Identifier or keyword; the parser decides which.
    Word(String),
    /// Decimal digits without underscores.
    Int(String),
    Float(f64),
    Str(String),
    FStr(Vec<FPiece>),
    Sym(Sym),
    Newline,
    Indent,
    Dedent,
    Eof,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum FPiece {
    Lit(String),
    /// Tokens of one `{...}` part, ending with `Eof`.
    Expr(Vec<Token>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sym {
    LParen,
    RParen,
    LBracket,
    RBracket,
    LBrace,
    RBrace,
    Comma,
    Colon,
    Dot,
    Assign,
    Arrow,
    Question,
    Plus,
    Minus,
    Star,
    Slash,
    DSlash,
    Percent,
    DStar,
    EqEq,
    NotEq,
    Lt,
    Le,
    Gt,
    Ge,
    Pipe,
    Amp,
}

impl Sym {
    pub(crate) fn text(self) -> &'static str {
        match self {
            Sym::LParen => "(",
            Sym::RParen => ")",
            Sym::LBracket => "[",
            Sym::RBracket => "]",
            Sym::LBrace => "{",
            Sym::RBrace => "}",
            Sym::Comma => ",",
            Sym::Colon => ":",
            Sym::Dot => ".",
            Sym::Assign => "=",
            Sym::Arrow => "->",
            Sym::Question => "?",
            Sym::Plus => "+",
            Sym::Minus => "-",
            Sym::Star => "*",
            Sym::Slash => "/",
            Sym::DSlash => "//",
            Sym::Percent => "%",
            Sym::DStar => "**",
            Sym::EqEq => "==",
            Sym::NotEq => "!=",
            Sym::Lt => "<",
            Sym::Le => "<=",
            Sym::Gt => ">",
            Sym::Ge => ">=",
            Sym::Pipe => "|",
            Sym::Amp => "&",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Token {
    pub tok: Tok,
    pub span: Span,
}

/// A `#` comment.
#[derive(Debug, Clone)]
pub(crate) struct Comment {
    pub line: u32,
    /// 0-based character column of the `#`.
    pub indent: u32,
    /// The comment text including `#`, without trailing whitespace.
    pub text: String,
    /// No token precedes it on its physical line.
    pub own_line: bool,
    /// Inside `()`, `[]`, or `{}`.
    pub in_brackets: bool,
}

pub(crate) struct Lexed {
    pub tokens: Vec<Token>,
    pub comments: Vec<Comment>,
    /// Start of every logical line: (line, indentation in spaces).
    pub lines: Vec<(u32, u32)>,
    pub hard_error: bool,
}

pub(crate) fn lex(sm: &SourceMap, diags: &mut Vec<Diagnostic>) -> Lexed {
    let mut lx = Lexer::new(sm, 0, sm.src.len(), 1, 0, false);
    lx.run();
    diags.append(&mut lx.diags);
    Lexed {
        tokens: lx.toks,
        comments: lx.comments,
        lines: lx.lines,
        hard_error: lx.hard,
    }
}

struct Lexer<'s, 'a> {
    sm: &'s SourceMap<'a>,
    src: &'a str,
    b: &'a [u8],
    pos: usize,
    end: usize,
    line: u32,
    line_start: usize,
    expr_mode: bool,
    toks: Vec<Token>,
    comments: Vec<Comment>,
    lines: Vec<(u32, u32)>,
    brackets: Vec<(Sym, Span)>,
    indents: Vec<u32>,
    diags: Vec<Diagnostic>,
    hard: bool,
    line_has_tok: bool,
    phys_has_tok: bool,
}

impl<'s, 'a> Lexer<'s, 'a> {
    fn new(
        sm: &'s SourceMap<'a>,
        pos: usize,
        end: usize,
        line: u32,
        line_start: usize,
        expr_mode: bool,
    ) -> Self {
        Lexer {
            sm,
            src: sm.src,
            b: sm.src.as_bytes(),
            pos,
            end,
            line,
            line_start,
            expr_mode,
            toks: Vec::new(),
            comments: Vec::new(),
            lines: Vec::new(),
            brackets: Vec::new(),
            indents: vec![0],
            diags: Vec::new(),
            hard: false,
            line_has_tok: false,
            phys_has_tok: false,
        }
    }

    fn col(&self, pos: usize) -> u32 {
        self.src[self.line_start..pos].chars().count() as u32 + 1
    }

    fn span(&self, start: usize, end: usize) -> Span {
        Span {
            start: start as u32,
            end: end as u32,
            line: self.line,
            col: self.col(start),
        }
    }

    fn peek(&self, k: usize) -> u8 {
        let i = self.pos + k;
        if i < self.end { self.b[i] } else { 0 }
    }

    fn push(&mut self, tok: Tok, start: usize, end: usize) {
        let span = self.span(start, end);
        self.toks.push(Token { tok, span });
        self.line_has_tok = true;
        self.phys_has_tok = true;
    }

    fn error(&mut self, d: Diagnostic, hard: bool) {
        self.hard |= hard;
        self.diags.push(d);
    }

    fn run(&mut self) {
        let mut at_line_start = !self.expr_mode;
        while self.pos < self.end {
            if at_line_start {
                at_line_start = false;
                if self.brackets.is_empty() && self.layout() {
                    continue;
                }
            }
            let c = self.b[self.pos];
            match c {
                b' ' | b'\r' | b'\t' => self.pos += 1,
                b'\n' => {
                    if self.brackets.is_empty() && self.line_has_tok && !self.expr_mode {
                        self.push(Tok::Newline, self.pos, self.pos);
                        self.line_has_tok = false;
                    }
                    self.pos += 1;
                    self.line += 1;
                    self.line_start = self.pos;
                    self.phys_has_tok = false;
                    at_line_start = true;
                }
                b'#' => self.comment(),
                b'"' => self.string(false),
                b'f' if self.peek(1) == b'"' => self.string(true),
                b'\'' => self.single_quote(),
                c if c.is_ascii_alphabetic() || c == b'_' => self.word(),
                c if c.is_ascii_digit() => self.number(),
                _ => self.symbol(),
            }
        }
        if self.expr_mode {
            self.push(Tok::Eof, self.end, self.end);
            return;
        }
        while let Some((sym, span)) = self.brackets.pop() {
            let close = closer(sym);
            let d = self
                .sm
                .error(
                    "E_SYNTAX",
                    span,
                    format!("`{}` is never closed", sym.text()),
                )
                .with_expected(format!("`{close}`"))
                .with_found("end of file")
                .with_fix(format!(
                    "add the missing `{close}` for the `{}` on line {}",
                    sym.text(),
                    span.line
                ));
            self.error(d, true);
        }
        if self.line_has_tok {
            self.push(Tok::Newline, self.end, self.end);
        }
        while self.indents.len() > 1 {
            self.indents.pop();
            self.push(Tok::Dedent, self.end, self.end);
        }
        self.push(Tok::Eof, self.end, self.end);
    }

    /// Handle indentation at the start of a physical line outside brackets. Returns true when the
    /// line is blank or holds only a comment (no layout tokens).
    fn layout(&mut self) -> bool {
        let start = self.pos;
        let mut width = 0u32;
        let mut tab = None;
        while self.pos < self.end {
            match self.b[self.pos] {
                b' ' => width += 1,
                b'\t' => {
                    tab.get_or_insert(self.pos);
                    width += 4;
                }
                b'\r' => {}
                _ => break,
            }
            self.pos += 1;
        }
        if self.pos >= self.end || self.b[self.pos] == b'\n' {
            return true;
        }
        if self.b[self.pos] == b'#' {
            self.comment();
            return true;
        }
        self.lines.push((self.line, width));
        if let Some(t) = tab {
            let d = self
                .sm
                .error("E_TAB", self.span(t, t + 1), "tab character in indentation")
                .with_expected("4 spaces per indentation level")
                .with_found("a tab")
                .with_fix(format!(
                    "replace the indentation of line {} with spaces (4 per level)",
                    self.line
                ));
            self.error(d, true);
        }
        let top = *self.indents.last().unwrap_or(&0);
        if !width.is_multiple_of(4) {
            let want = if width > top { top + 4 } else { width / 4 * 4 };
            let d = self
                .sm
                .error(
                    "E_INDENT",
                    self.span(start, self.pos),
                    format!("indentation of {width} spaces is not a multiple of 4"),
                )
                .with_expected(format!("{want} spaces"))
                .with_found(format!("{width} spaces"))
                .with_fix(format!("indent line {} with {want} spaces", self.line));
            self.error(d, true);
        }
        if width > top {
            if width != top + 4 && width.is_multiple_of(4) {
                let d = self
                    .sm
                    .error(
                        "E_INDENT",
                        self.span(start, self.pos),
                        "a block is indented exactly one level (4 spaces) deeper than its header",
                    )
                    .with_expected(format!("{} spaces", top + 4))
                    .with_found(format!("{width} spaces"))
                    .with_fix(format!("indent line {} with {} spaces", self.line, top + 4));
                self.error(d, true);
            }
            self.indents.push(width);
            self.push(Tok::Indent, self.pos, self.pos);
        } else if width < top {
            while *self.indents.last().unwrap_or(&0) > width {
                self.indents.pop();
                self.push(Tok::Dedent, self.pos, self.pos);
            }
            let now = *self.indents.last().unwrap_or(&0);
            if now != width {
                let d = self
                    .sm
                    .error(
                        "E_INDENT",
                        self.span(start, self.pos),
                        "dedent does not match any outer indentation level",
                    )
                    .with_expected(format!("{now} spaces"))
                    .with_found(format!("{width} spaces"))
                    .with_fix(format!("indent line {} with {now} spaces", self.line));
                self.error(d, true);
            }
        }
        // The line's tokens have not been seen yet.
        self.line_has_tok = false;
        false
    }

    fn comment(&mut self) {
        let start = self.pos;
        while self.pos < self.end && self.b[self.pos] != b'\n' {
            self.pos += 1;
        }
        if self.expr_mode {
            let d = self
                .sm
                .error(
                    "E_STRING",
                    self.span(start, self.pos),
                    "`#` is not allowed inside an f-string expression",
                )
                .with_fix("remove the comment from the f-string");
            self.error(d, true);
            return;
        }
        let text = self.src[start..self.pos].trim_end().to_string();
        self.comments.push(Comment {
            line: self.line,
            indent: self.col(start) - 1,
            text,
            own_line: !self.phys_has_tok,
            in_brackets: !self.brackets.is_empty(),
        });
    }

    fn word(&mut self) {
        let start = self.pos;
        while self.pos < self.end
            && (self.b[self.pos].is_ascii_alphanumeric() || self.b[self.pos] == b'_')
        {
            self.pos += 1;
        }
        let text = self.src[start..self.pos].to_string();
        self.push(Tok::Word(text), start, self.pos);
    }

    fn digits(&mut self) {
        while self.pos < self.end && (self.b[self.pos].is_ascii_digit() || self.b[self.pos] == b'_')
        {
            self.pos += 1;
        }
    }

    fn number(&mut self) {
        let start = self.pos;
        self.digits();
        let mut float = false;
        let mut missing_fraction = false;
        if self.peek(0) == b'.' && self.peek(1).is_ascii_digit() {
            float = true;
            self.pos += 1;
            self.digits();
        } else if self.peek(0) == b'.'
            && !self.peek(1).is_ascii_alphabetic()
            && self.peek(1) != b'_'
        {
            float = true;
            missing_fraction = true;
            self.pos += 1;
        }
        if self.pos < self.end
            && (self.b[self.pos].is_ascii_alphanumeric() || self.b[self.pos] == b'_')
        {
            while self.pos < self.end
                && (self.b[self.pos].is_ascii_alphanumeric()
                    || self.b[self.pos] == b'_'
                    || self.b[self.pos] == b'.')
            {
                self.pos += 1;
            }
            let text = &self.src[start..self.pos];
            let d = self
                .sm
                .error(
                    "E_NUMBER",
                    self.span(start, self.pos),
                    format!("invalid numeric literal `{text}`"),
                )
                .with_expected("decimal digits, like `42`, `1_000`, or `0.25`")
                .with_found(format!("`{text}`"))
                .with_fix(
                    "write the number in decimal; hex, octal, binary, and exponents are not supported",
                );
            self.error(d, true);
            self.push(Tok::Int("0".into()), start, self.pos);
            return;
        }
        let text = &self.src[start..self.pos];
        let (int_part, frac_part) = match text.split_once('.') {
            Some((i, f)) => (i, f),
            None => (text, ""),
        };
        let bad_underscores = |s: &str| s.contains("__") || s.ends_with('_') || s.starts_with('_');
        let int_digits: String = int_part.chars().filter(|c| *c != '_').collect();
        let frac_digits: String = frac_part.chars().filter(|c| *c != '_').collect();
        let int_norm = {
            let t = int_digits.trim_start_matches('0');
            if t.is_empty() {
                "0".to_string()
            } else {
                t.to_string()
            }
        };
        let canonical = if float {
            let f = if frac_digits.is_empty() {
                "0"
            } else {
                &frac_digits
            };
            format!("{int_norm}.{f}")
        } else {
            int_norm.clone()
        };
        let problem = if missing_fraction {
            Some("a float literal needs a digit after `.`")
        } else if bad_underscores(int_part) || (!frac_part.is_empty() && bad_underscores(frac_part))
        {
            Some("underscores in a number must sit between digits")
        } else if !float && int_digits.len() > 1 && int_digits.starts_with('0') {
            Some("integer literals cannot have leading zeros")
        } else {
            None
        };
        if let Some(msg) = problem {
            let d = self
                .sm
                .error("E_NUMBER", self.span(start, self.pos), msg)
                .with_found(format!("`{text}`"))
                .with_expected(format!("`{canonical}`"))
                .with_fix(format!("write `{canonical}` (or run `writ fmt`)"));
            self.error(d, false);
        }
        if float {
            let v: f64 = canonical.parse().unwrap_or(0.0);
            self.push(Tok::Float(v), start, self.pos);
        } else {
            self.push(Tok::Int(int_norm), start, self.pos);
        }
    }

    fn single_quote(&mut self) {
        let start = self.pos;
        self.pos += 1;
        while self.pos < self.end && self.b[self.pos] != b'\'' && self.b[self.pos] != b'\n' {
            self.pos += 1;
        }
        if self.peek(0) == b'\'' {
            self.pos += 1;
        }
        let text = &self.src[start..self.pos];
        let d = self
            .sm
            .error(
                "E_STRING",
                self.span(start, self.pos),
                "strings use double quotes",
            )
            .with_expected("\"...\"")
            .with_found(text.to_string())
            .with_fix(format!(
                "replace {text} with \"{}\"",
                text.trim_matches('\'').replace('"', "\\\"")
            ));
        self.error(d, true);
        let inner = text.trim_matches('\'').to_string();
        self.push(Tok::Str(inner), start, self.pos);
    }

    fn string(&mut self, fstr: bool) {
        let start = self.pos;
        if fstr {
            self.pos += 1;
        }
        self.pos += 1;
        let mut pieces: Vec<FPiece> = Vec::new();
        let mut buf = String::new();
        loop {
            if self.pos >= self.end || self.b[self.pos] == b'\n' {
                let d = self
                    .sm
                    .error(
                        "E_STRING",
                        self.span(start, self.pos),
                        "unterminated string literal",
                    )
                    .with_expected("a closing `\"` on the same line")
                    .with_found("end of line")
                    .with_fix(format!("close the string on line {} with `\"`", self.line));
                self.error(d, true);
                break;
            }
            let c = self.b[self.pos];
            match c {
                b'"' => {
                    self.pos += 1;
                    break;
                }
                b'\\' => self.escape(&mut buf),
                b'{' if fstr => {
                    if self.peek(1) == b'{' {
                        buf.push('{');
                        self.pos += 2;
                    } else {
                        if !buf.is_empty() {
                            pieces.push(FPiece::Lit(std::mem::take(&mut buf)));
                        }
                        if let Some(toks) = self.fstring_expr() {
                            pieces.push(FPiece::Expr(toks));
                        }
                    }
                }
                b'}' if fstr => {
                    if self.peek(1) == b'}' {
                        buf.push('}');
                        self.pos += 2;
                    } else {
                        let d = self
                            .sm
                            .error(
                                "E_STRING",
                                self.span(self.pos, self.pos + 1),
                                "single `}` in an f-string",
                            )
                            .with_fix("write `}}` for a literal `}`");
                        self.error(d, true);
                        self.pos += 1;
                    }
                }
                _ => {
                    let ch = self.src[self.pos..].chars().next().unwrap_or('\u{fffd}');
                    buf.push(ch);
                    self.pos += ch.len_utf8();
                }
            }
        }
        if fstr {
            if !buf.is_empty() {
                pieces.push(FPiece::Lit(buf));
            }
            self.push(Tok::FStr(pieces), start, self.pos);
        } else {
            self.push(Tok::Str(buf), start, self.pos);
        }
    }

    fn escape(&mut self, buf: &mut String) {
        let start = self.pos;
        let e = self.peek(1);
        let simple = match e {
            b'n' => Some('\n'),
            b't' => Some('\t'),
            b'r' => Some('\r'),
            b'"' => Some('"'),
            b'\\' => Some('\\'),
            _ => None,
        };
        if let Some(ch) = simple {
            buf.push(ch);
            self.pos += 2;
            return;
        }
        if e == b'u' && self.peek(2) == b'{' {
            let mut j = self.pos + 3;
            while j < self.end && self.b[j].is_ascii_hexdigit() {
                j += 1;
            }
            let hex = &self.src[self.pos + 3..j];
            if j < self.end
                && self.b[j] == b'}'
                && !hex.is_empty()
                && hex.len() <= 6
                && let Some(ch) = u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
            {
                buf.push(ch);
                self.pos = j + 1;
                return;
            }
        }
        let shown = self.src[self.pos..].chars().take(2).collect::<String>();
        let d = self
            .sm
            .error(
                "E_STRING",
                self.span(start, start + shown.len()),
                format!("unknown escape `{shown}`"),
            )
            .with_expected("one of \\n \\t \\r \\\" \\\\ \\u{XXXX}")
            .with_found(format!("`{shown}`"))
            .with_fix("use a supported escape; write a literal backslash as `\\\\`");
        self.error(d, true);
        self.pos += shown.len().max(1);
    }

    /// Lex the expression of an f-string part starting at `{`. Leaves `pos` after the closing `}`.
    fn fstring_expr(&mut self) -> Option<Vec<Token>> {
        let open = self.pos;
        let a = self.pos + 1;
        let mut j = a;
        let mut depth = 0i32;
        let mut closed = None;
        while j < self.end && self.b[j] != b'\n' {
            match self.b[j] {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' => depth -= 1,
                b'}' => {
                    if depth == 0 {
                        closed = Some(j);
                        break;
                    }
                    depth -= 1;
                }
                b'"' => {
                    j += 1;
                    while j < self.end && self.b[j] != b'"' && self.b[j] != b'\n' {
                        if self.b[j] == b'\\' {
                            j += 1;
                        }
                        j += 1;
                    }
                }
                _ => {}
            }
            j += 1;
        }
        let Some(b) = closed else {
            let d = self
                .sm
                .error(
                    "E_STRING",
                    self.span(open, j),
                    "f-string expression is never closed",
                )
                .with_expected("`}`")
                .with_fix("close the `{` with `}`, or write `{{` for a literal `{`");
            self.error(d, true);
            self.pos = j;
            return None;
        };
        if self.src[a..b].trim().is_empty() {
            let d = self
                .sm
                .error(
                    "E_STRING",
                    self.span(open, b + 1),
                    "empty expression in an f-string",
                )
                .with_fix(
                    "put an expression between the braces, or write `{{}}` for literal braces",
                );
            self.error(d, true);
            self.pos = b + 1;
            return None;
        }
        let mut sub = Lexer::new(self.sm, a, b, self.line, self.line_start, true);
        sub.run();
        self.hard |= sub.hard;
        self.diags.append(&mut sub.diags);
        self.pos = b + 1;
        Some(sub.toks)
    }

    fn symbol(&mut self) {
        let start = self.pos;
        let c = self.b[self.pos];
        let n = self.peek(1);
        let two = match (c, n) {
            (b'/', b'/') => Some(Sym::DSlash),
            (b'*', b'*') => Some(Sym::DStar),
            (b'=', b'=') => Some(Sym::EqEq),
            (b'!', b'=') => Some(Sym::NotEq),
            (b'<', b'=') => Some(Sym::Le),
            (b'>', b'=') => Some(Sym::Ge),
            (b'-', b'>') => Some(Sym::Arrow),
            _ => None,
        };
        if let Some(s) = two {
            self.pos += 2;
            self.push(Tok::Sym(s), start, self.pos);
            return;
        }
        let substitute = match (c, n) {
            (b'&', b'&') => Some(("&&", "and")),
            (b'|', b'|') => Some(("||", "or")),
            (b'!', _) => Some(("!", "not")),
            _ => None,
        };
        if let Some((written, word)) = substitute {
            let len = written.len();
            let d = self
                .sm
                .error(
                    "E_SYNTAX",
                    self.span(start, start + len),
                    format!("`{written}` is not a Writ operator"),
                )
                .with_expected(format!("`{word}`"))
                .with_found(format!("`{written}`"))
                .with_fix(format!("replace `{written}` with `{word}`"));
            self.error(d, true);
            self.pos += len;
            self.push(Tok::Word(word.to_string()), start, self.pos);
            return;
        }
        let one = match c {
            b'(' => Some(Sym::LParen),
            b')' => Some(Sym::RParen),
            b'[' => Some(Sym::LBracket),
            b']' => Some(Sym::RBracket),
            b'{' => Some(Sym::LBrace),
            b'}' => Some(Sym::RBrace),
            b',' => Some(Sym::Comma),
            b':' => Some(Sym::Colon),
            b'.' => Some(Sym::Dot),
            b'=' => Some(Sym::Assign),
            b'?' => Some(Sym::Question),
            b'+' => Some(Sym::Plus),
            b'-' => Some(Sym::Minus),
            b'*' => Some(Sym::Star),
            b'/' => Some(Sym::Slash),
            b'%' => Some(Sym::Percent),
            b'<' => Some(Sym::Lt),
            b'>' => Some(Sym::Gt),
            b'|' => Some(Sym::Pipe),
            b'&' => Some(Sym::Amp),
            _ => None,
        };
        let Some(sym) = one else {
            let ch = self.src[self.pos..].chars().next().unwrap_or('?');
            let fix = match ch {
                '\\' => "remove the backslash; wrap the expression in parentheses to continue it on the next line".to_string(),
                ';' => "put each statement on its own line".to_string(),
                _ if ch.is_alphabetic() => "identifiers use ASCII letters, digits, and `_`".to_string(),
                _ => format!("remove `{ch}`"),
            };
            let d = self
                .sm
                .error(
                    "E_CHAR",
                    self.span(start, start + ch.len_utf8()),
                    format!("unexpected character `{ch}`"),
                )
                .with_found(format!("`{ch}`"))
                .with_fix(fix);
            self.error(d, true);
            self.pos += ch.len_utf8();
            return;
        };
        self.pos += 1;
        match sym {
            Sym::LParen | Sym::LBracket | Sym::LBrace => {
                let sp = self.span(start, self.pos);
                self.brackets.push((sym, sp));
            }
            Sym::RParen | Sym::RBracket | Sym::RBrace => {
                let open = opener(sym);
                match self.brackets.last() {
                    Some((s, _)) if *s == open => {
                        self.brackets.pop();
                    }
                    _ => {
                        let pos_in_stack = self.brackets.iter().rposition(|(s, _)| *s == open);
                        let sp = self.span(start, self.pos);
                        let d = match (pos_in_stack, self.brackets.last()) {
                            (Some(i), Some((inner, inner_span))) => {
                                let want = closer(*inner);
                                let d = self
                                    .sm
                                    .error(
                                        "E_SYNTAX",
                                        sp,
                                        format!(
                                            "`{}` closes `{}` but `{}` on line {} is still open",
                                            sym.text(),
                                            open.text(),
                                            inner.text(),
                                            inner_span.line
                                        ),
                                    )
                                    .with_expected(format!("`{want}`"))
                                    .with_found(format!("`{}`", sym.text()))
                                    .with_fix(format!(
                                        "insert `{want}` before this `{}`",
                                        sym.text()
                                    ));
                                self.brackets.truncate(i);
                                d
                            }
                            _ => self
                                .sm
                                .error("E_SYNTAX", sp, format!("unmatched `{}`", sym.text()))
                                .with_found(format!("`{}`", sym.text()))
                                .with_fix(format!("remove this `{}`", sym.text())),
                        };
                        self.error(d, true);
                        if pos_in_stack.is_none() {
                            return;
                        }
                    }
                }
            }
            _ => {}
        }
        self.push(Tok::Sym(sym), start, self.pos);
    }
}

fn closer(s: Sym) -> &'static str {
    match s {
        Sym::LParen => ")",
        Sym::LBracket => "]",
        _ => "}",
    }
}

fn opener(s: Sym) -> Sym {
    match s {
        Sym::RParen => Sym::LParen,
        Sym::RBracket => Sym::LBracket,
        _ => Sym::LBrace,
    }
}
