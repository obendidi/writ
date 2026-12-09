//! Semantic checks for one module.

use std::collections::BTreeMap;
use std::path::Path;

use writ_syntax::ast::File;
use writ_syntax::diag::Diagnostic;
use writ_syntax::pos::SourceMap;

use crate::project::{Module, Scope};

#[derive(Debug, Default, Clone)]
pub(crate) struct Env {}

pub(crate) fn check_module(
    _modules: &BTreeMap<String, Module>,
    _name: &str,
    _file: &File,
    _sm: &SourceMap,
    _scope: &Scope,
    _root: &Path,
    _diags: &mut Vec<Diagnostic>,
) -> Env {
    Env::default()
}
