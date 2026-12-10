//! Loads a writ project, checks its `.writ` contracts, and emits the runtime IR
//! (`docs/runtime-protocol.md` §1). Owner: frontend. The public API below is used by the CLI's
//! orchestration commands; keep the signatures stable or coordinate the change.

mod check;
mod config;
mod expr;
mod ir;
mod project;
mod ty;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use writ_syntax::ast::Bind;
use writ_syntax::diag::Diagnostic;

pub use project::check_sources;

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
pub fn find_root(start: &Path) -> Option<PathBuf> {
    config::find_root(start)
}

/// Parse `<root>/writ.toml`. Errors use code `E_CONFIG`.
#[allow(clippy::result_large_err)]
pub fn load_config(root: &Path) -> Result<Config, Diagnostic> {
    config::load_config(root)
}

/// Every contract module of a project, parsed and checked.
pub struct Project {
    pub(crate) root: PathBuf,
    pub(crate) modules: BTreeMap<String, project::Module>,
}

impl Project {
    /// Module names, sorted.
    pub fn modules(&self) -> Vec<String> {
        self.modules.keys().cloned().collect()
    }
    /// Absolute path of a module's `.writ` file.
    pub fn source_path(&self, module: &str) -> Option<PathBuf> {
        self.modules.get(module).map(|m| m.path.clone())
    }
    /// The module's `bind` lines.
    pub fn binds(&self, module: &str) -> Vec<Bind> {
        self.modules
            .get(module)
            .and_then(|m| m.file.as_ref())
            .map(|f| f.binds.clone())
            .unwrap_or_default()
    }
    /// Function and law names declared in the module (not imported), in source order.
    pub fn functions(&self, module: &str) -> Vec<String> {
        self.item_names(module, |i| matches!(i, writ_syntax::ast::Item::Fn(_)))
    }
    pub fn laws(&self, module: &str) -> Vec<String> {
        self.item_names(module, |i| matches!(i, writ_syntax::ast::Item::Law(_)))
    }
    /// True when the module and every module it imports checked without errors, so `emit_ir`
    /// may be called for it.
    pub fn is_clean(&self, module: &str) -> bool {
        self.modules
            .get(module)
            .is_some_and(|m| m.file.is_some() && !m.errors)
    }
    /// Project root (the directory holding `writ.toml`).
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn item_names(
        &self,
        module: &str,
        keep: impl Fn(&writ_syntax::ast::Item) -> bool,
    ) -> Vec<String> {
        self.modules
            .get(module)
            .and_then(|m| m.file.as_ref())
            .map(|f| {
                f.items
                    .iter()
                    .filter(|i| keep(i))
                    .map(|i| project::item_name(i).to_string())
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// Load and check every `*.writ` file under `config.contracts_dir`. The project is usable for
/// `emit_ir` only for modules without error diagnostics.
pub fn check_project(config: &Config) -> (Project, Vec<Diagnostic>) {
    project::check_project(config)
}

/// The runtime IR for one module that checked without errors.
pub fn emit_ir(project: &Project, module: &str) -> serde_json::Value {
    ir::emit(project, module)
}
