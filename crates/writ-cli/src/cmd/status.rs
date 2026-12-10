//! `writ status`: which contracts are sealed, changed since sealing, missing, or not sealed yet,
//! and which implementation files they bind. Reads files only; it does not run a runtime.

use serde_json::{Value, json};
use writ_seal::{ContractFile, ContractState, SignatureState};

use super::Ctx;
use super::project::{Lang, WRIT_VERSION, load_project, sanitize};
use super::verify::Outcome;

#[derive(clap::Args, Clone, Debug, Default)]
pub struct Args {}

pub fn run(ctx: &Ctx, args: Args) -> u8 {
    let outcome = execute(ctx, &args);
    if ctx.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&outcome.json).unwrap_or_default()
        );
    } else {
        print!("{}", sanitize(&outcome.text));
    }
    outcome.exit
}

pub fn execute(ctx: &Ctx, _args: &Args) -> Outcome {
    let loaded = match load_project(ctx) {
        Ok(l) => l,
        Err(d) => {
            let text = format!("{}: {}\n", d.code, d.message);
            return Outcome {
                json: json!({"writ": WRIT_VERSION, "command": "status", "ok": false, "exit_code": 2, "diagnostics": [d]}),
                exit: 2,
                text,
            };
        }
    };
    let root = &loaded.config.root;
    let files: Vec<ContractFile> = loaded
        .project
        .modules()
        .iter()
        .filter_map(|m| ContractFile::from_absolute(root, m, &loaded.project.source_path(m)?).ok())
        .collect();
    let report = writ_seal::verify_seal(root, &files, &loaded.config.allowed_signers);

    let mut rows: Vec<Value> = Vec::new();
    let mut text = String::new();
    for status in &report.contracts {
        let binds: Vec<Value> = loaded
            .project
            .binds(&status.module)
            .iter()
            .filter_map(|b| {
                let lang = Lang::from_bind(b.lang)?;
                let exists = root.join(&b.path).is_file();
                Some(json!({"lang": lang.as_str(), "path": b.path, "exists": exists}))
            })
            .collect();
        let state = match status.state {
            ContractState::Sealed => "sealed",
            ContractState::Changed => "changed",
            ContractState::Missing => "missing",
            ContractState::Unsealed => "unsealed",
        };
        let note = match status.state {
            ContractState::Sealed => "approved as written",
            ContractState::Changed => "edited since it was sealed; a human must review and re-seal",
            ContractState::Missing => "sealed, but the file is gone",
            ContractState::Unsealed => "not approved by anyone yet",
        };
        let bind_text = if binds.is_empty() {
            "no bind (nothing to verify)".to_string()
        } else {
            binds
                .iter()
                .map(|b| {
                    format!(
                        "{} {}{}",
                        b["lang"].as_str().unwrap_or("?"),
                        b["path"].as_str().unwrap_or("?"),
                        if b["exists"] == true {
                            ""
                        } else {
                            " (file missing)"
                        }
                    )
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        text.push_str(&format!(
            "{:<9} {}  {}\n          {note}; binds: {bind_text}\n",
            state, status.module, status.path
        ));
        rows.push(json!({
            "module": status.module,
            "file": status.path,
            "state": state,
            "binds": binds,
            "sealed_sha256": status.sealed_sha256,
            "current_sha256": status.current_sha256,
        }));
    }
    let signature = match report.signature {
        SignatureState::Valid => "valid",
        SignatureState::Invalid => "invalid",
        SignatureState::NoLock => "no_lock",
    };
    let head = match (&report.lock, report.signature) {
        (Some(l), SignatureState::Valid) => format!(
            "writ.lock: signed by {} at {}; signature valid\n",
            l.signer, l.timestamp
        ),
        (Some(l), _) => format!(
            "writ.lock: claims {} at {}; SIGNATURE DOES NOT VERIFY\n",
            l.signer, l.timestamp
        ),
        (None, SignatureState::Invalid) => "writ.lock: unreadable\n".to_string(),
        (None, _) => "writ.lock: none; no contract is sealed\n".to_string(),
    };
    let mut out = head;
    if let Some(c) = &report.config {
        out.push_str(&format!(
            "{:<9} writ.toml  (the project settings are sealed with the contracts)\n",
            match c.state {
                ContractState::Sealed => "sealed",
                ContractState::Changed => "changed",
                ContractState::Missing => "missing",
                ContractState::Unsealed => "unsealed",
            }
        ));
    }
    out.push_str(&text);
    for d in report.diagnostics.iter().filter(|d| {
        matches!(
            d.code,
            writ_seal::Code::Signature | writ_seal::Code::Lock | writ_seal::Code::Project
        ) || (d.code == writ_seal::Code::Changed && d.module.is_none())
    }) {
        out.push_str(&format!("{d}\n"));
    }
    for d in loaded
        .diagnostics
        .iter()
        .filter(|d| d.is_error() && d.code == super::project::NESTED_CODE)
    {
        out.push_str(&super::verify::format_diag(d));
    }
    if rows.is_empty() {
        out.push_str("no contracts found\n");
    }
    let json = json!({
        "writ": WRIT_VERSION,
        "command": "status",
        "ok": report.is_clean() && !rows.is_empty(),
        "exit_code": 0,
        "root": root.display().to_string(),
        "signature": signature,
        "signer": report.lock.as_ref().map(|l| l.signer.clone()),
        "timestamp": report.lock.as_ref().map(|l| l.timestamp.clone()),
        "project": report.lock.as_ref().map(|l| l.project.clone()),
        "config": report.config,
        "contracts": rows,
        "diagnostics": report.diagnostics,
        "check": loaded.diagnostics,
    });
    Outcome {
        json,
        exit: 0,
        text: out,
    }
}
