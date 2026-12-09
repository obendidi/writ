//! Loads a writ project, checks its `.writ` contracts, and emits the runtime IR
//! (`docs/runtime-protocol.md` §1). Owner: frontend. The public API below is used by the CLI's
//! orchestration commands; keep the signatures stable or coordinate the change.

use std::path::{Path, PathBuf};
use writ_syntax::ast::Bind;
use writ_syntax::diag::Diagnostic;

/// `writ.toml`, with defaults applied and paths made absolute.
#[derive(Debug, Clone)]
pub struct Config {
    /// Directory holding `writ.toml`.
    pub root: PathBuf,
    /// `[writ] contracts`, default `<root>/contracts`.
    pub contracts_dir: PathBuf,
    /// `[writ] allowed_signers`, default `<root>/.writ/allowed_signers`.
    pub allowed_signers: PathBuf,
    /// `[python] interpreter`, if set.
    pub python: Option<String>,
    /// `[verify] cases`, default 200.
    pub cases: u32,
    /// `[verify] timeout_ms`, default 1000.
    pub timeout_ms: u32,
}

/// Nearest ancestor of `start` (inclusive) containing `writ.toml`.
pub fn find_root(_start: &Path) -> Option<PathBuf> {
    todo!("owner: frontend")
}

/// Parse `<root>/writ.toml`. Errors use code `E_CONFIG`.
pub fn load_config(_root: &Path) -> Result<Config, Diagnostic> {
    todo!("owner: frontend")
}

/// Every contract module of a project, parsed and checked.
pub struct Project {
    // Owner: frontend.
}

impl Project {
    /// Module names, sorted.
    pub fn modules(&self) -> Vec<String> {
        todo!("owner: frontend")
    }
    /// Absolute path of a module's `.writ` file.
    pub fn source_path(&self, _module: &str) -> Option<PathBuf> {
        todo!("owner: frontend")
    }
    /// The module's `bind` lines.
    pub fn binds(&self, _module: &str) -> Vec<Bind> {
        todo!("owner: frontend")
    }
    /// Function and law names declared in the module (not imported), in source order.
    pub fn functions(&self, _module: &str) -> Vec<String> {
        todo!("owner: frontend")
    }
    pub fn laws(&self, _module: &str) -> Vec<String> {
        todo!("owner: frontend")
    }
}

/// Load and check every `*.writ` file under `config.contracts_dir`. The project is usable for
/// `emit_ir` only for modules without error diagnostics.
pub fn check_project(_config: &Config) -> (Project, Vec<Diagnostic>) {
    todo!("owner: frontend")
}

/// The runtime IR for one module that checked without errors.
pub fn emit_ir(_project: &Project, _module: &str) -> serde_json::Value {
    todo!("owner: frontend")
}
