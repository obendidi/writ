//! `writ`: contracts your coding agent can't silently break.
//!
//! Each subcommand lives in its own module under `cmd/` so that separate owners can work on them
//! without touching this file. Exit codes: 0 success, 1 contract errors or verification failures,
//! 2 usage, environment, or runtime errors.

mod cmd;

use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "writ",
    version,
    about = "Contracts your coding agent can't silently break"
)]
struct Cli {
    /// Project root (the directory holding writ.toml). Defaults to the nearest ancestor with one.
    #[arg(long, global = true)]
    root: Option<PathBuf>,
    /// Machine-readable output for agents and CI.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Parse and type-check contracts.
    Check(cmd::check::Args),
    /// Rewrite contracts in canonical form (or, with --check, report the ones that are not).
    Fmt(cmd::fmt::Args),
    /// Emit the runtime IR for a contract module.
    Ir(cmd::ir::Args),
    /// Explain a diagnostic code.
    Explain(cmd::explain::Args),
    /// Check implementations against their contracts with generated inputs.
    Verify(cmd::verify::Args),
    /// Ask the human about behavior the contract leaves open (mutation-backed spec gaps).
    Gaps(cmd::gaps::Args),
    /// Report contracts that trivial implementations satisfy, and overly restrictive preconditions.
    Lint(cmd::lint::Args),
    /// Approve contracts: lint, show the diff since the last seal, and sign writ.lock (human only).
    Seal(cmd::seal::Args),
    /// Show which contracts are sealed, changed since sealing, or unverified.
    Status(cmd::status::Args),
    /// Set up writ in a project and install agent integrations.
    Init(cmd::init::Args),
    /// Compile a contract to visible property tests (pytest + Hypothesis or node:test + fast-check).
    Compile(cmd::compile::Args),
    /// Render a contract as a plain-English spec.
    Render(cmd::render::Args),
    /// Run the MCP server on stdio.
    Mcp(cmd::mcp::Args),
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let ctx = cmd::Ctx {
        root: cli.root,
        json: cli.json,
    };
    let code = match cli.command {
        Command::Check(a) => cmd::check::run(&ctx, a),
        Command::Fmt(a) => cmd::fmt::run(&ctx, a),
        Command::Ir(a) => cmd::ir::run(&ctx, a),
        Command::Explain(a) => cmd::explain::run(&ctx, a),
        Command::Verify(a) => cmd::verify::run(&ctx, a),
        Command::Gaps(a) => cmd::gaps::run(&ctx, a),
        Command::Lint(a) => cmd::lint::run(&ctx, a),
        Command::Seal(a) => cmd::seal::run(&ctx, a),
        Command::Status(a) => cmd::status::run(&ctx, a),
        Command::Init(a) => cmd::init::run(&ctx, a),
        Command::Compile(a) => cmd::compile::run(&ctx, a),
        Command::Render(a) => cmd::render::run(&ctx, a),
        Command::Mcp(a) => cmd::mcp::run(&ctx, a),
    };
    ExitCode::from(code)
}
