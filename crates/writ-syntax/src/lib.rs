//! Lexer, parser, AST, and canonical formatter for `.writ` contracts.

pub mod ast;
pub mod diag;

use ast::File;
use diag::Diagnostic;

/// Parse one `.writ` source. Returns the AST when parsing succeeded (possibly with warnings) and every
/// diagnostic found. `path` is used only in diagnostics.
pub fn parse(_source: &str, _path: &str) -> (Option<File>, Vec<Diagnostic>) {
    todo!("parser: see docs/reference.md and docs/architecture.md (owner: frontend)")
}

/// Print a parsed file in canonical form, preserving comments. `format(parse(format(x))) == format(x)`.
pub fn format(_source: &str, _path: &str) -> Result<String, Vec<Diagnostic>> {
    todo!("formatter (owner: frontend)")
}
