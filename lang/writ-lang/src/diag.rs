//! Diagnostics for the `.wr` preview.
//!
//! `E_*` codes are static or parse failures. A raised contract variant is a normal
//! result, not a diagnostic.

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub file: String,
    pub code: String,
    pub line: u32,
    pub col: u32,
    pub message: String,
}

impl Diagnostic {
    pub(crate) fn new(
        file: impl Into<String>,
        code: &str,
        line: u32,
        col: u32,
        message: impl Into<String>,
    ) -> Self {
        Self {
            file: file.into(),
            code: code.to_string(),
            line,
            col,
            message: message.into(),
        }
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}:{}:{}: {}: {}",
            self.file, self.line, self.col, self.code, self.message
        )
    }
}

pub const E_PARSE: &str = "E_PARSE";
pub const E_TAB: &str = "E_TAB";
pub const E_INDENT: &str = "E_INDENT";
pub const E_UNKNOWN_NAME: &str = "E_UNKNOWN_NAME";
pub const E_ARITY: &str = "E_ARITY";
pub const E_EFFECT: &str = "E_EFFECT";
pub const E_MISSING_RETURN: &str = "E_MISSING_RETURN";
pub const E_UNDECLARED_RAISE: &str = "E_UNDECLARED_RAISE";
pub const E_IMPLEMENTS: &str = "E_IMPLEMENTS";
pub const E_SIGNATURE: &str = "E_SIGNATURE";
pub const E_MISSING_FN: &str = "E_MISSING_FN";
pub const E_EXTRA_FN: &str = "E_EXTRA_FN";
pub const E_VARIANT: &str = "E_VARIANT";
pub const E_LVALUE: &str = "E_LVALUE";

/// A variant raised by an implementation. Fields are empty for a unit variant.
#[derive(Debug, Clone, PartialEq)]
pub struct Raised {
    pub variant: String,
    pub fields: Vec<(String, crate::value::Value)>,
}

/// Why `run` refused to produce an outcome.
#[derive(Debug, Clone, PartialEq)]
pub enum RunError {
    Diagnostics(Vec<Diagnostic>),
    Runtime {
        file: String,
        line: u32,
        col: u32,
        message: String,
    },
}

impl fmt::Display for RunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RunError::Diagnostics(diags) => {
                for (i, diag) in diags.iter().enumerate() {
                    if i > 0 {
                        writeln!(f)?;
                    }
                    write!(f, "{diag}")?;
                }
                Ok(())
            }
            RunError::Runtime {
                file,
                line,
                col,
                message,
            } => write!(f, "{file}:{line}:{col}: runtime: {message}"),
        }
    }
}
