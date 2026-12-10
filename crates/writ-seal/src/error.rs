//! Error and diagnostic types. Every failure carries a stable `E_SEAL_*` code.

use serde::{Serialize, Serializer};
use std::fmt;
use std::io;
use std::path::Path;

/// Stable codes for everything `writ-seal` reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Code {
    /// A sealed contract's bytes differ from the hash in `writ.lock`.
    Changed,
    /// `writ.lock` lists a contract whose file is gone.
    Missing,
    /// A contract exists on disk but `writ.lock` does not list it.
    Unsealed,
    /// The lock's signature is absent, malformed, or not made by an allowed signer.
    Signature,
    /// `writ seal` ran without a human at a terminal.
    NoTty,
    /// `writ.lock` is unreadable, malformed, or from an unsupported format version.
    Lock,
    /// No usable signing key or signer principal.
    Key,
    /// `ssh-keygen` or `git` could not be run.
    Tool,
    /// A file could not be read or written.
    Io,
    /// `writ.lock` was sealed for another project, or the project has no id.
    Project,
}

impl Code {
    pub fn as_str(self) -> &'static str {
        match self {
            Code::Changed => "E_SEAL_CHANGED",
            Code::Missing => "E_SEAL_MISSING",
            Code::Unsealed => "E_SEAL_UNSEALED",
            Code::Signature => "E_SEAL_SIGNATURE",
            Code::NoTty => "E_SEAL_NO_TTY",
            Code::Lock => "E_SEAL_LOCK",
            Code::Key => "E_SEAL_KEY",
            Code::Tool => "E_SEAL_TOOL",
            Code::Io => "E_SEAL_IO",
            Code::Project => "E_SEAL_PROJECT",
        }
    }
}

impl fmt::Display for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for Code {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

/// A failure that stops an operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SealError {
    pub code: Code,
    pub message: String,
    /// What the caller (human or agent) should do about it.
    pub fix: Option<String>,
}

impl SealError {
    pub fn new(code: Code, message: impl Into<String>) -> Self {
        SealError {
            code,
            message: message.into(),
            fix: None,
        }
    }

    pub fn with_fix(mut self, fix: impl Into<String>) -> Self {
        self.fix = Some(fix.into());
        self
    }

    pub(crate) fn io(action: &str, path: &Path, err: &io::Error) -> Self {
        SealError::new(
            Code::Io,
            format!("cannot {action} {}: {err}", path.display()),
        )
    }

    /// The same failure as a diagnostic about `file`.
    pub fn to_diagnostic(&self, file: &str) -> SealDiagnostic {
        SealDiagnostic {
            code: self.code,
            module: None,
            file: file.to_string(),
            message: self.message.clone(),
            fix: self.fix.clone(),
        }
    }
}

impl fmt::Display for SealError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)?;
        if let Some(fix) = &self.fix {
            write!(f, " ({fix})")?;
        }
        Ok(())
    }
}

impl std::error::Error for SealError {}

/// One finding from drift or signature checking. Same fields as the CLI's JSON diagnostics that
/// matter for seals; `line`/`col` do not apply to whole-file findings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SealDiagnostic {
    pub code: Code,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub module: Option<String>,
    pub file: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
}

impl fmt::Display for SealDiagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}: {}", self.code, self.file, self.message)?;
        if let Some(fix) = &self.fix {
            write!(f, "\n  fix: {fix}")?;
        }
        Ok(())
    }
}
