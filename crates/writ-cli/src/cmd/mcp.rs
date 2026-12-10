//! `writ mcp`: the Model Context Protocol over stdio (newline-delimited JSON-RPC 2.0).
//!
//! Tools: writ_check, writ_verify, writ_lint, writ_status, writ_explain, writ_grammar. There is no
//! tool that seals, answers gaps, or edits a contract: an agent connected here can check and
//! verify, and a human decides what is approved.
//!
//! Nothing but protocol messages may reach stdout, so every tool returns its text instead of
//! printing it.

use std::io::{BufRead, Write};
use std::path::PathBuf;

use serde_json::{Value, json};
use writ_syntax::diag::Diagnostic;

use super::Ctx;
use super::lint;
use super::project::{RuntimeArgs, WRIT_VERSION, load_project, sanitize};
use super::status;
use super::verify::{self, format_diag};

const GRAMMAR_CARD: &str = include_str!("../../../../docs/grammar-card.md");
const SUPPORTED: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

#[derive(clap::Args, Clone, Debug, Default)]
pub struct Args {
    #[command(flatten)]
    pub runtime: RuntimeArgs,
}

pub fn run(ctx: &Ctx, args: Args) -> u8 {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    serve(ctx, &args.runtime, stdin.lock(), stdout.lock())
}

/// Serve requests from `input` until it closes.
pub fn serve(ctx: &Ctx, runtime: &RuntimeArgs, input: impl BufRead, mut output: impl Write) -> u8 {
    for line in input.lines() {
        let Ok(line) = line else { return 1 };
        if line.trim().is_empty() {
            continue;
        }
        let response = match serde_json::from_str::<Value>(&line) {
            Ok(request) => handle(ctx, runtime, &request),
            Err(e) => Some(error_response(
                Value::Null,
                -32700,
                &format!("parse error: {e}"),
            )),
        };
        if let Some(r) = response
            && (writeln!(output, "{r}").is_err() || output.flush().is_err())
        {
            return 1;
        }
    }
    0
}

fn error_response(id: Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

/// One request. `None` for notifications, which get no response.
pub fn handle(ctx: &Ctx, runtime: &RuntimeArgs, request: &Value) -> Option<Value> {
    let id = request.get("id").cloned();
    let method = request.get("method").and_then(Value::as_str).unwrap_or("");
    let params = request.get("params").cloned().unwrap_or(Value::Null);
    let Some(id) = id else {
        return None; // a notification, such as notifications/initialized
    };
    let result = match method {
        "initialize" => {
            let asked = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or("");
            let version = if SUPPORTED.contains(&asked) {
                asked
            } else {
                SUPPORTED[0]
            };
            json!({
                "protocolVersion": version,
                "capabilities": {"tools": {"listChanged": false}},
                "serverInfo": {"name": "writ", "version": WRIT_VERSION},
                "instructions": "Check and verify writ contracts. Sealed contracts, writ.lock and .writ/ are the human's: never edit them. If a contract looks wrong, stop and ask the human; only they can seal.",
            })
        }
        "ping" => json!({}),
        "tools/list" => json!({"tools": tools()}),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let arguments = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            match call_tool(ctx, runtime, name, &arguments) {
                Ok(r) => r,
                Err((code, message)) => return Some(error_response(id, code, &message)),
            }
        }
        other => {
            return Some(error_response(
                id,
                -32601,
                &format!("method not found: {other}"),
            ));
        }
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

fn names_schema(what: &str) -> Value {
    json!({
        "type": "array", "items": {"type": "string"},
        "description": format!("{what} (default: every contract)"),
    })
}

fn tools() -> Value {
    json!([
        {
            "name": "writ_check",
            "description": "Parse and type-check the project's contracts. Returns diagnostics with codes, positions, and a fix for each.",
            "inputSchema": {"type": "object", "properties": {"modules": names_schema("Contract modules to report on")}, "additionalProperties": false},
            "annotations": {"readOnlyHint": true},
        },
        {
            "name": "writ_verify",
            "description": "Check the implementations against the contracts with generated inputs, in a sandbox. Returns each violation with its code, the contract clause, the minimal failing call, and the observed result. Loop on this until it passes. Local runs use seed 0 unless you pass one.",
            "inputSchema": {"type": "object", "properties": {
                "names": names_schema("Modules, functions, or laws to verify"),
                "seed": {"type": "integer", "minimum": 0},
                "cases": {"type": "integer", "minimum": 1, "description": "Generated cases per function and law"},
                "impl": {"type": "string", "description": "Verify this file instead of the contract's bind (one module)"},
                "lang": {"type": "string", "enum": ["python", "typescript"], "description": "Language of impl"},
            }, "additionalProperties": false},
            "annotations": {"readOnlyHint": true},
        },
        {
            "name": "writ_lint",
            "description": "Report contracts that a trivial implementation satisfies (always raising, returning an argument, returning zero) and preconditions that reject almost every generated input.",
            "inputSchema": {"type": "object", "properties": {"names": names_schema("Contract modules to lint")}, "additionalProperties": false},
            "annotations": {"readOnlyHint": true},
        },
        {
            "name": "writ_status",
            "description": "Show which contracts are sealed, changed since sealing, missing, or not sealed yet, and which files they bind.",
            "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false},
            "annotations": {"readOnlyHint": true},
        },
        {
            "name": "writ_explain",
            "description": "Explain a diagnostic code such as V_ENSURES or E_SEAL_CHANGED. Without a code, list every code.",
            "inputSchema": {"type": "object", "properties": {"code": {"type": "string"}}, "additionalProperties": false},
            "annotations": {"readOnlyHint": true},
        },
        {
            "name": "writ_grammar",
            "description": "The Writ grammar card: the contract language on one page, for drafting or reading a contract.",
            "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false},
            "annotations": {"readOnlyHint": true},
        },
    ])
}

fn text_result(text: String, structured: Option<Value>, is_error: bool) -> Value {
    let mut r =
        json!({"content": [{"type": "text", "text": sanitize(&text)}], "isError": is_error});
    if let Some(s) = structured {
        r["structuredContent"] = s;
    }
    r
}

fn string_list(v: &Value, key: &str) -> Vec<String> {
    v.get(key)
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn call_tool(
    ctx: &Ctx,
    runtime: &RuntimeArgs,
    name: &str,
    arguments: &Value,
) -> Result<Value, (i32, String)> {
    let quiet = Ctx {
        root: ctx.root.clone(),
        json: false,
    };
    let ctx = &quiet;
    match name {
        "writ_check" => Ok(check_tool(ctx, &string_list(arguments, "modules"))),
        "writ_verify" => {
            let args = verify::Args {
                names: string_list(arguments, "names"),
                seed: arguments.get("seed").and_then(Value::as_u64),
                cases: arguments
                    .get("cases")
                    .and_then(Value::as_u64)
                    .map(|n| n as u32),
                impl_file: arguments
                    .get("impl")
                    .and_then(Value::as_str)
                    .map(PathBuf::from),
                lang: arguments
                    .get("lang")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                // The MCP server is for the agent's loop; the CI checks belong to `writ verify --ci`.
                ci: false,
                runtime: runtime.clone(),
                ..verify::Args::default()
            };
            let o = verify::execute(ctx, &args);
            Ok(text_result(o.text, Some(o.json), o.exit != 0))
        }
        "writ_lint" => {
            let args = lint::Args {
                names: string_list(arguments, "names"),
                runtime: runtime.clone(),
            };
            let o = lint::execute(ctx, &args);
            Ok(text_result(o.text, Some(o.json), o.exit != 0))
        }
        "writ_status" => {
            let o = status::execute(ctx, &status::Args::default());
            Ok(text_result(o.text, Some(o.json), o.exit != 0))
        }
        "writ_explain" => Ok(explain_tool(arguments.get("code").and_then(Value::as_str))),
        "writ_grammar" => Ok(text_result(GRAMMAR_CARD.to_string(), None, false)),
        other => Err((-32602, format!("unknown tool: {other}"))),
    }
}

fn check_tool(ctx: &Ctx, modules: &[String]) -> Value {
    let loaded = match load_project(ctx) {
        Ok(l) => l,
        Err(d) => {
            let text = format_diag(&d);
            return text_result(text, Some(json!({"ok": false, "diagnostics": [d]})), true);
        }
    };
    let wanted: Vec<PathBuf> = modules
        .iter()
        .filter_map(|m| loaded.project.source_path(m))
        .collect();
    let diags: Vec<Diagnostic> = loaded
        .diagnostics
        .iter()
        .filter(|d| modules.is_empty() || wanted.iter().any(|w| std::path::Path::new(&d.file) == w))
        .cloned()
        .collect();
    let errors = diags.iter().filter(|d| d.is_error()).count();
    let mut text: String = diags.iter().map(format_diag).collect();
    if diags.is_empty() {
        text = format!(
            "checked {} contract(s): ok\n",
            loaded.project.modules().len()
        );
    } else {
        text.push_str(&format!(
            "{errors} error(s), {} warning(s)\n",
            diags.len() - errors
        ));
    }
    let diags: Vec<Diagnostic> = diags
        .into_iter()
        .map(|d| Diagnostic {
            file: super::project::rel_to_root(&loaded.config.root, std::path::Path::new(&d.file)),
            ..d
        })
        .collect();
    text_result(
        text,
        Some(json!({"ok": errors == 0, "diagnostics": diags})),
        errors > 0,
    )
}

fn explain_tool(code: Option<&str>) -> Value {
    use writ_syntax::codes::{CODES, lookup};
    match code {
        None => {
            let text: String = CODES
                .iter()
                .map(|c| format!("{:<26} {}\n", c.code, c.summary))
                .collect();
            text_result(text, None, false)
        }
        Some(code) => match lookup(code) {
            Some(c) => text_result(
                format!("{}: {}\n\n{}\n", c.code, c.summary, c.detail),
                Some(json!({"code": c.code, "summary": c.summary, "detail": c.detail})),
                false,
            ),
            None => text_result(format!("unknown code `{code}`"), None, true),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rpc(ctx: &Ctx, line: &str) -> Value {
        let input = format!("{line}\n");
        let mut out = Vec::new();
        serve(ctx, &RuntimeArgs::default(), input.as_bytes(), &mut out);
        serde_json::from_slice(&out).unwrap()
    }

    fn ctx() -> Ctx {
        Ctx {
            root: None,
            json: false,
        }
    }

    #[test]
    fn initialize_and_list_tools() {
        let r = rpc(
            &ctx(),
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}"#,
        );
        assert_eq!(r["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(r["result"]["serverInfo"]["name"], "writ");
        let r = rpc(&ctx(), r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#);
        let names: Vec<&str> = r["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "writ_check",
                "writ_verify",
                "writ_lint",
                "writ_status",
                "writ_explain",
                "writ_grammar"
            ]
        );
        assert!(
            !names
                .iter()
                .any(|n| n.contains("seal") || n.contains("gaps"))
        );
    }

    #[test]
    fn notifications_get_no_response_and_unknowns_are_errors() {
        let mut out = Vec::new();
        serve(
            &ctx(),
            &RuntimeArgs::default(),
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\nnot json\n{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"nope\"}\n{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"tools/call\",\"params\":{\"name\":\"writ_seal\"}}\n".as_bytes(),
            &mut out,
        );
        let lines: Vec<Value> = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0]["error"]["code"], -32700);
        assert_eq!(lines[1]["error"]["code"], -32601);
        assert_eq!(lines[2]["error"]["code"], -32602);
    }

    #[test]
    fn grammar_and_explain_need_no_project() {
        let r = rpc(
            &ctx(),
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"writ_grammar"}}"#,
        );
        assert!(
            r["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("Writ grammar card")
        );
        let r = rpc(
            &ctx(),
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"writ_explain","arguments":{"code":"V_ENSURES"}}}"#,
        );
        assert_eq!(r["result"]["isError"], false);
        assert!(
            r["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .starts_with("V_ENSURES")
        );
    }
}
