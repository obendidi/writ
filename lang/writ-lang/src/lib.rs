//! Preview interpreter for Writ's native implementation language (`.wr`).
//!
//! A `.wr` file implements one sealed contract. The interpreter makes a subset of
//! the referee checks in `docs/reference.md` §5.2 true by construction: values do
//! not alias, there is no ambient I/O, and the only effects are port calls listed
//! in `effects`. Non-audit port calls are dropped when the function raises.
//!
//! The `.writ` reader in this crate is temporary until `crates/writ-syntax` parses.

mod ast;
mod builtin;
mod check;
mod diag;
mod exec;
mod lex;
mod parse;
mod value;

pub use diag::{Diagnostic, Raised, RunError};
pub use exec::Outcome;
pub use value::{Value, render};

use ast::{Contract, WrFile};
use parse::{parse_contract, parse_wr};

/// Statically check `wr_src` against `contract_src`. An empty vec means the
/// implementation is accepted.
pub fn check_sources(
    wr_file: &str,
    wr_src: &str,
    contract_file: &str,
    contract_src: &str,
) -> Vec<Diagnostic> {
    match load(wr_file, wr_src, contract_file, contract_src) {
        Err(diag) => vec![diag],
        Ok((wr, contract)) => check::check(&wr, &contract, wr_file),
    }
}

/// Run `func` on positional non-port arguments. Port parameters get fresh fakes.
pub fn run_call(
    wr_file: &str,
    wr_src: &str,
    contract_file: &str,
    contract_src: &str,
    func: &str,
    args: &[Value],
) -> Result<Outcome, RunError> {
    let (wr, contract) = load(wr_file, wr_src, contract_file, contract_src)
        .map_err(|diag| RunError::Diagnostics(vec![diag]))?;
    let diags = check::check(&wr, &contract, wr_file);
    if !diags.is_empty() {
        return Err(RunError::Diagnostics(diags));
    }
    exec::run_values(&wr, &contract, func, args, Vec::new(), wr_file)
}

/// Run `func` from a JSON argument file: a positional array, or
/// `{"args": [...], "ports": {name: {state_or_source: value}}}`.
pub fn run_json(
    wr_file: &str,
    wr_src: &str,
    contract_file: &str,
    contract_src: &str,
    func: &str,
    json: &serde_json::Value,
) -> Result<Outcome, RunError> {
    let (wr, contract) = load(wr_file, wr_src, contract_file, contract_src)
        .map_err(|diag| RunError::Diagnostics(vec![diag]))?;
    let diags = check::check(&wr, &contract, wr_file);
    if !diags.is_empty() {
        return Err(RunError::Diagnostics(diags));
    }
    exec::run_json(&wr, &contract, func, json, wr_file)
}

/// Evaluate every `examples:` line of the contract against the implementation.
pub fn run_examples(
    wr_file: &str,
    wr_src: &str,
    contract_file: &str,
    contract_src: &str,
) -> Result<(), Vec<String>> {
    let (wr, contract) = load(wr_file, wr_src, contract_file, contract_src)
        .map_err(|diag| vec![diag.to_string()])?;
    let diags = check::check(&wr, &contract, wr_file);
    if !diags.is_empty() {
        return Err(diags.into_iter().map(|d| d.to_string()).collect());
    }
    exec::run_all_examples(&wr, &contract)
}

/// Evaluate one expression with no contract in scope. Used to pin Python semantics.
pub fn eval_expression(src: &str) -> Result<Value, RunError> {
    let expr =
        parse::parse_expression(src, "<expr>").map_err(|diag| RunError::Diagnostics(vec![diag]))?;
    exec::eval_only(&expr)
}

fn load(
    wr_file: &str,
    wr_src: &str,
    contract_file: &str,
    contract_src: &str,
) -> Result<(WrFile, Contract), Diagnostic> {
    let contract = parse_contract(contract_src, contract_file)?;
    let wr = parse_wr(wr_src, wr_file)?;
    Ok((wr, contract))
}
