//! Lexer, parser, AST, and canonical formatter for `.writ` contracts.

pub mod ast;
pub mod codes;
pub mod diag;
pub mod names;
pub mod pos;
pub mod walk;

mod format;
mod lexer;
mod parser;

use ast::File;
use diag::Diagnostic;

/// Parse one `.writ` source. Returns the AST when parsing succeeded (possibly with warnings) and every
/// diagnostic found. `path` is used only in diagnostics.
///
/// Errors that leave the AST complete (`E_CLAUSE_ORDER`, `E_CLAUSE_DUPLICATE`, `E_HEADER_ORDER`,
/// `E_RESERVED`, `E_NUMBER` spelling) still return the AST, so checking can continue and
/// `writ fmt` can repair the order and spelling; any other syntax error returns `None`.
pub fn parse(source: &str, path: &str) -> (Option<File>, Vec<Diagnostic>) {
    let p = parser::parse(source, path);
    (p.file, p.diags)
}

/// Print a parsed file in canonical form, preserving comments. `format(parse(format(x))) == format(x)`.
pub fn format(source: &str, path: &str) -> Result<String, Vec<Diagnostic>> {
    format::format(source, path)
}

/// A string literal in canonical Writ spelling (`"a\"b"`).
pub fn quote_str(s: &str) -> String {
    format::quote(s, false)
}
