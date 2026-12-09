//! Diagnostics shared by every `writ` command. Codes are stable: `E_*` contract errors, `W_*`
//! warnings, `V_*` verification failures. See `writ explain <code>`.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub code: String,
    pub severity: Severity,
    pub file: String,
    pub line: u32,
    pub col: u32,
    pub end_line: u32,
    pub end_col: u32,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub found: Option<String>,
    /// A concrete edit that would fix the problem, phrased for an agent to apply.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
}
