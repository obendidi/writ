//! `writ.toml` discovery and parsing.

// `load_config` returns a `Diagnostic` error by contract with the CLI.
#![allow(clippy::result_large_err)]

use std::path::{Path, PathBuf};

use writ_syntax::diag::Diagnostic;
use writ_syntax::pos::SourceMap;

use crate::Config;

pub(crate) fn find_root(start: &Path) -> Option<PathBuf> {
    let start = if start.is_absolute() {
        start.to_path_buf()
    } else {
        std::env::current_dir().ok()?.join(start)
    };
    start
        .ancestors()
        .find(|d| d.join("writ.toml").is_file())
        .map(Path::to_path_buf)
}

pub(crate) fn load_config(root: &Path) -> Result<Config, Diagnostic> {
    let root = if root.is_absolute() {
        root.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| Diagnostic::global("E_CONFIG", "writ.toml", e.to_string()))?
            .join(root)
    };
    let path = root.join("writ.toml");
    let shown = path.display().to_string();
    let text = std::fs::read_to_string(&path).map_err(|e| {
        Diagnostic::global("E_CONFIG", &shown, format!("cannot read writ.toml: {e}"))
            .with_fix("create writ.toml at the project root (`writ init` writes one)")
    })?;
    let sm = SourceMap::new(&shown, &text);
    let value: toml::Table = toml::from_str(&text).map_err(|e| {
        let span = e.span().unwrap_or(0..0);
        sm.error(
            "E_CONFIG",
            sm.span(span.start as u32, span.end as u32),
            format!("writ.toml is not valid TOML: {}", e.message()),
        )
        .with_fix("fix the TOML syntax at this position")
    })?;
    let err = |msg: String, fix: &str| Diagnostic::global("E_CONFIG", &shown, msg).with_fix(fix);

    let table = |name: &str| -> Result<Option<&toml::Table>, Diagnostic> {
        match value.get(name) {
            None => Ok(None),
            Some(toml::Value::Table(t)) => Ok(Some(t)),
            Some(_) => Err(err(
                format!("`{name}` must be a table"),
                &format!("write it as a `[{name}]` section"),
            )),
        }
    };
    let string =
        |t: Option<&toml::Table>, sec: &str, key: &str| -> Result<Option<String>, Diagnostic> {
            match t.and_then(|t| t.get(key)) {
                None => Ok(None),
                Some(toml::Value::String(s)) => Ok(Some(s.clone())),
                Some(_) => Err(err(
                    format!("`[{sec}] {key}` must be a string"),
                    &format!("write `{key} = \"...\"` under `[{sec}]`"),
                )),
            }
        };
    let positive =
        |t: Option<&toml::Table>, sec: &str, key: &str, default: u32| -> Result<u32, Diagnostic> {
            match t.and_then(|t| t.get(key)) {
                None => Ok(default),
                Some(toml::Value::Integer(n)) if *n >= 1 && *n <= i64::from(u32::MAX) => {
                    Ok(*n as u32)
                }
                Some(_) => Err(err(
                    format!("`[{sec}] {key}` must be a positive integer"),
                    &format!("write `{key} = {default}` under `[{sec}]`"),
                )),
            }
        };

    let writ = table("writ")?;
    let python = table("python")?;
    let verify = table("verify")?;
    let contracts = string(writ, "writ", "contracts")?.unwrap_or_else(|| "contracts".into());
    let signers =
        string(writ, "writ", "allowed_signers")?.unwrap_or_else(|| ".writ/allowed_signers".into());
    Ok(Config {
        contracts_dir: root.join(contracts),
        allowed_signers: root.join(signers),
        python: string(python, "python", "interpreter")?,
        cases: positive(verify, "verify", "cases", 200)?,
        timeout_ms: positive(verify, "verify", "timeout_ms", 1000)?,
        root,
    })
}
