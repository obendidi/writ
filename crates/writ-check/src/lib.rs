//! Checks a project's `.writ` contracts and emits the runtime IR (`docs/runtime-protocol.md` §1).

use std::path::Path;
use writ_syntax::diag::Diagnostic;

/// Every contract module under the project's contracts directory, parsed and checked.
pub struct Project {
    // Owner: frontend. Holds parsed files, resolved scopes, and per-expression types.
}

/// Load and check every `*.writ` file under `contracts_dir`.
pub fn check_project(_root: &Path, _contracts_dir: &Path) -> (Project, Vec<Diagnostic>) {
    todo!("checker (owner: frontend)")
}

/// The runtime IR for one module of a project that checked without errors.
pub fn emit_ir(_project: &Project, _module: &str) -> serde_json::Value {
    todo!("IR emission (owner: frontend)")
}
