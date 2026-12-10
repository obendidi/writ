//! `writ-lang check` and `writ-lang run` for the `.wr` preview.

use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(
    name = "writ-lang",
    version,
    about = "Preview interpreter for Writ .wr implementations"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run one function and print its result or raised variant, plus port calls.
    Run {
        file: PathBuf,
        contract: PathBuf,
        func: String,
        args: PathBuf,
    },
    /// Statically check a .wr file against its contract.
    Check { file: PathBuf, contract: PathBuf },
}

fn main() -> ExitCode {
    match real_main() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

fn real_main() -> Result<(), String> {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Check { file, contract } => {
            let wr_src = read(&file)?;
            let contract_src = read(&contract)?;
            let diags = writ_lang::check_sources(
                &file.display().to_string(),
                &wr_src,
                &contract.display().to_string(),
                &contract_src,
            );
            if diags.is_empty() {
                println!("ok");
                Ok(())
            } else {
                Err(diags
                    .iter()
                    .map(|d| d.to_string())
                    .collect::<Vec<_>>()
                    .join("\n"))
            }
        }
        Cmd::Run {
            file,
            contract,
            func,
            args,
        } => {
            let wr_src = read(&file)?;
            let contract_src = read(&contract)?;
            let raw = read(&args)?;
            let json: serde_json::Value = serde_json::from_str(&raw)
                .map_err(|err| format!("parse {}: {err}", args.display()))?;
            let outcome = writ_lang::run_json(
                &file.display().to_string(),
                &wr_src,
                &contract.display().to_string(),
                &contract_src,
                &func,
                &json,
            )
            .map_err(|err| err.to_string())?;
            print!("{}", outcome.display());
            Ok(())
        }
    }
}

fn read(path: &PathBuf) -> Result<String, String> {
    fs::read_to_string(path).map_err(|err| format!("read {}: {err}", path.display()))
}
