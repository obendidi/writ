//! End-to-end behavior of `writ verify`, `writ status`, `writ render`, `writ compile`, `writ init`,
//! and `writ mcp`: against a fake runtime (to control reports), against the real Node runtime on
//! the golden examples, in CI mode, and over the MCP protocol.
//!
//! The real-runtime tests need `npm ci` to have run in `runtimes/node`.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

fn writ(dir: &Path, args: &[&str]) -> Output {
    writ_env(dir, args, &[])
}

fn writ_env(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_writ"))
        .args(args)
        .current_dir(dir)
        .envs(env.iter().copied())
        .output()
        .expect("run writ")
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn json_out(o: &Output) -> Value {
    serde_json::from_slice(&o.stdout)
        .unwrap_or_else(|e| panic!("not JSON ({e}): {}", String::from_utf8_lossy(&o.stdout)))
}

fn unique(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("writ-orch-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.canonicalize().unwrap()
}

const CONTRACT: &str = "writ m\nbind typescript \"src/m.ts\"\n\nfn double(x: int) -> int:\n    ensures:\n        result == x * 2\n    examples:\n        double(2) == 4\n\nlaw double_is_even:\n    forall x: int\n    double(x) % 2 == 0\n";

/// `writ.toml` of the test projects; the id binds a seal to the project.
const WRIT_TOML: &str =
    "[writ]\nproject = \"orchestration-test-0001\"\ncontracts = \"contracts\"\n";

/// A project with one TypeScript-bound contract `m`.
fn project(name: &str) -> PathBuf {
    let dir = unique(name);
    std::fs::create_dir_all(dir.join("contracts")).unwrap();
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("writ.toml"), WRIT_TOML).unwrap();
    std::fs::write(dir.join("contracts/m.writ"), CONTRACT).unwrap();
    std::fs::write(
        dir.join("src/m.ts"),
        "export function double(x: number): number { return x * 2; }\n",
    )
    .unwrap();
    dir
}

const FAKE_CLI: &str = r#"import fs from "node:fs";
const args = process.argv.slice(2);
const flag = (f) => { const i = args.indexOf(f); return i < 0 ? null : args[i + 1]; };
const cfg = JSON.parse(fs.readFileSync(new URL("./fake.json", import.meta.url), "utf8"));
const out = (obj) => fs.writeSync(Number(flag("--result-fd")), JSON.stringify(obj) + "\n");
const base = { runtime: { lang: "typescript", version: "fake", host: "fake", engine: "fake" }, contract: "m", command: args[0], seed: Number(flag("--seed")), functions: [], laws: [], errors: [], lint: null, gaps: null };
switch (cfg.mode) {
  case "report": out({ nonce: flag("--nonce"), report: { ...base, ...cfg.report } }); break;
  case "wrong_nonce": out({ nonce: "deadbeef", report: base }); break;
  case "silent": break;
  case "sleep": await new Promise((r) => setTimeout(r, cfg.ms)); break;
  case "env": out({ nonce: flag("--nonce"), report: { ...base, errors: [{ code: "E_RUNTIME", message: JSON.stringify({ env: Object.keys(process.env).sort(), hash: process.env.PYTHONHASHSEED, cwd: process.cwd(), args, fd40: (() => { try { fs.fstatSync(40); return "open"; } catch { return "closed"; } })(), fd300: (() => { try { fs.fstatSync(300); return "open"; } catch { return "closed"; } })() }) }] } }); break;
}
"#;

/// A runtime directory whose Node runtime answers with `config`.
fn fake_runtime(name: &str, config: Value) -> PathBuf {
    let dir = unique(&format!("rt-{name}"));
    std::fs::create_dir_all(dir.join("node")).unwrap();
    std::fs::write(dir.join("node/cli.mjs"), FAKE_CLI).unwrap();
    std::fs::write(dir.join("node/fake.json"), config.to_string()).unwrap();
    dir
}

fn passing_report() -> Value {
    json!({"mode": "report", "report": {
        "functions": [{"name": "double", "bound_to": "src/m.ts:double", "status": "pass", "cases": 200, "discarded": 0, "returned": 200, "duration_ms": 3, "violations": [], "warnings": []}],
        "laws": [{"name": "double_is_even", "status": "pass", "cases": 200, "discarded": 0, "violations": [], "warnings": []}],
    }})
}

fn failing_report() -> Value {
    json!({"mode": "report", "report": {
        "functions": [{
            "name": "double", "bound_to": "src/m.ts:double", "status": "fail", "cases": 7, "discarded": 0, "duration_ms": 3,
            "violations": [{
                "code": "V_ENSURES",
                "clause": {"kind": "ensures", "index": 0, "line": 6, "text": "result == x * 2"},
                "message": "postcondition does not hold",
                "call": "double(3)",
                "observed": {"result": "5", "raised": null, "port_calls": ["events.emit(\"x\")"], "stdout": ""},
                "detail": {"left": "5", "right": "6"},
                "trace": [{"file": "src/m.ts", "line": 2, "code": "return x + 2", "locals": {"x": "3"}}],
            }],
            "warnings": [{"code": "W_REQUIRES_RESTRICTIVE", "message": "only 2% of generated inputs satisfy requires"}],
        }],
        "laws": [{"name": "double_is_even", "status": "pass", "cases": 0, "discarded": 200, "violations": [], "warnings": [{"code": "W_LAW_VACUOUS", "message": "every case was discarded"}]}],
    }})
}

fn run_args(rt: &Path) -> Vec<String> {
    vec!["--runtime-dir".into(), rt.display().to_string()]
}

fn verify(dir: &Path, rt: &Path, extra: &[&str]) -> Output {
    verify_env(dir, rt, extra, &[])
}

fn verify_env(dir: &Path, rt: &Path, extra: &[&str], env: &[(&str, &str)]) -> Output {
    let mut args: Vec<String> = vec!["verify".into()];
    args.extend(run_args(rt));
    args.extend(extra.iter().map(|s| s.to_string()));
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    writ_env(dir, &refs, env)
}

fn sandbox_available() -> bool {
    if cfg!(target_os = "macos") {
        Path::new("/usr/bin/sandbox-exec").exists()
    } else {
        std::env::var_os("PATH")
            .map(|p| std::env::split_paths(&p).any(|d| d.join("bwrap").is_file()))
            .unwrap_or(false)
    }
}

// ---------------------------------------------------------------------------------------------
// Reports from a fake runtime

#[test]
fn passing_run_prints_a_summary_and_exits_zero() {
    let dir = project("pass");
    let rt = fake_runtime("pass", passing_report());
    let o = verify(&dir, &rt, &[]);
    let text = out(&o);
    assert_eq!(
        o.status.code(),
        Some(0),
        "{text}{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(text.contains("ok m [typescript src/m.ts]"), "{text}");
    assert!(
        text.contains("writ verify: ok. 1 function(s) and 1 law(s) passed in 1 contract(s)"),
        "{text}"
    );
    assert!(text.contains("seed 0"), "{text}");
}

#[test]
fn a_relative_impl_is_resolved_against_root_when_root_is_given() {
    let dir = project("impl-root");
    std::fs::write(dir.join("src/candidate.ts"), "export const x = 1;\n").unwrap();
    let elsewhere = unique("impl-root-cwd");
    let rt = fake_runtime("impl-root", passing_report());
    let rt_arg = rt.display().to_string();
    let root_arg = dir.display().to_string();
    let run = |cwd: &Path, args: &[&str]| {
        let mut all = vec!["verify", "m", "--runtime-dir", rt_arg.as_str(), "--json"];
        all.extend_from_slice(args);
        writ(cwd, &all)
    };

    // From another directory, `--root` names the project and the path is relative to it.
    let o = run(
        &elsewhere,
        &["--root", &root_arg, "--impl", "src/candidate.ts"],
    );
    assert_eq!(o.status.code(), Some(0), "{}", out(&o));
    let doc = json_out(&o);
    assert_eq!(
        doc["contracts"][0]["runs"][0]["impl"], "src/candidate.ts",
        "{doc}"
    );

    // A file that exists only beside the current directory is not found under `--root`.
    std::fs::create_dir_all(elsewhere.join("src")).unwrap();
    std::fs::write(elsewhere.join("src/local.ts"), "export const y = 1;\n").unwrap();
    let o = run(&elsewhere, &["--root", &root_arg, "--impl", "src/local.ts"]);
    assert_eq!(o.status.code(), Some(2), "{}", out(&o));
    assert!(
        out(&o).contains("--impl src/local.ts is not a file"),
        "{}",
        out(&o)
    );

    // Without `--root` the path is relative to the current directory, as before.
    let o = run(&dir, &["--impl", "src/candidate.ts"]);
    assert_eq!(o.status.code(), Some(0), "{}", out(&o));

    // An absolute path ignores `--root`.
    let absolute = dir.join("src/candidate.ts").display().to_string();
    let o = run(&elsewhere, &["--root", &root_arg, "--impl", &absolute]);
    assert_eq!(o.status.code(), Some(0), "{}", out(&o));
}

#[test]
fn failure_report_shows_everything_an_agent_needs() {
    let dir = project("fail");
    let rt = fake_runtime("fail", failing_report());
    let o = verify(&dir, &rt, &[]);
    let text = out(&o);
    assert_eq!(o.status.code(), Some(1), "{text}");
    for needle in [
        "FAIL m [typescript src/m.ts]",
        "FAIL m.double  V_ENSURES",
        "contract: contracts/m.writ:6  ensures: result == x * 2",
        "postcondition does not hold",
        "call: double(3)",
        "observed: result = 5 | port calls: events.emit(\"x\")",
        "detail: left = 5; right = 6",
        "src/m.ts:2  return x + 2   [x=3]",
        "warnings:",
        "m.double  W_REQUIRES_RESTRICTIVE  only 2% of generated inputs satisfy requires",
        "m.double_is_even  W_LAW_VACUOUS  every case was discarded",
        "writ verify: FAILED. V_ENSURES x1;",
        "(replay with --seed 0)",
    ] {
        assert!(text.contains(needle), "missing {needle:?} in:\n{text}");
    }
    // Failures come before warnings.
    assert!(text.find("V_ENSURES").unwrap() < text.find("warnings:").unwrap());
}

#[test]
fn json_output_has_the_documented_shape() {
    let dir = project("json");
    let rt = fake_runtime("json", failing_report());
    let o = verify(&dir, &rt, &["--json", "--seed", "42", "--cases", "50"]);
    assert_eq!(o.status.code(), Some(1));
    let doc = json_out(&o);
    assert_eq!(doc["command"], "verify");
    assert_eq!(doc["ok"], false);
    assert_eq!(doc["exit_code"], 1);
    assert_eq!(doc["seed"], 42);
    assert_eq!(doc["cases"], 50);
    assert_eq!(doc["ci"], false);
    assert_eq!(doc["summary"]["violations"], 1);
    assert_eq!(doc["summary"]["by_code"]["V_ENSURES"], 1);
    assert_eq!(doc["summary"]["functions"], 1);
    assert_eq!(doc["summary"]["laws"], 1);
    assert_eq!(doc["summary"]["warnings"], 2);
    let run = &doc["contracts"][0]["runs"][0];
    assert_eq!(doc["contracts"][0]["module"], "m");
    assert_eq!(doc["contracts"][0]["file"], "contracts/m.writ");
    assert_eq!(run["lang"], "typescript");
    assert_eq!(run["impl"], "src/m.ts");
    let v = &run["functions"][0]["violations"][0];
    assert_eq!(v["code"], "V_ENSURES");
    assert_eq!(v["file"], "contracts/m.writ");
    assert_eq!(v["line"], 6);
    assert_eq!(v["lang"], "typescript");
    assert_eq!(v["kind"], "function");
    assert_eq!(v["name"], "double");
    assert_eq!(v["call"], "double(3)");
    assert!(doc["seal"]["enforced"] == false);
    assert_eq!(doc["seal"]["signature"], "no_lock");
}

#[test]
fn fewer_cases_than_asked_for_still_reach_the_runtime_flags() {
    let dir = project("flags");
    let rt = fake_runtime("flags", json!({"mode": "env"}));
    let o = verify(
        &dir,
        &rt,
        &[
            "--json",
            "--seed",
            "9",
            "--cases",
            "17",
            "--timeout-ms",
            "250",
            "double",
        ],
    );
    let doc = json_out(&o);
    let probe: Value = serde_json::from_str(
        doc["contracts"][0]["runs"][0]["errors"][0]["message"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    let args: Vec<&str> = probe["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap())
        .collect();
    let after = |flag: &str| args[args.iter().position(|a| *a == flag).unwrap() + 1];
    assert_eq!(args[0], "verify");
    assert_eq!(after("--seed"), "9");
    assert_eq!(after("--cases"), "17");
    assert_eq!(after("--timeout-ms"), "250");
    assert_eq!(after("--only"), "double");
    assert_eq!(after("--root"), dir.display().to_string());
    assert_eq!(after("--nonce").len(), 32);
}

#[test]
fn runtime_environment_is_cleared_and_pinned() {
    let dir = project("env");
    let rt = fake_runtime("env", json!({"mode": "env"}));
    let o = verify_env(
        &dir,
        &rt,
        &["--json"],
        &[
            ("SSH_AUTH_SOCK", "/tmp/agent.sock"),
            ("AWS_SECRET_ACCESS_KEY", "hunter2"),
            ("GITHUB_TOKEN", "t"),
        ],
    );
    let doc = json_out(&o);
    let probe: Value = serde_json::from_str(
        doc["contracts"][0]["runs"][0]["errors"][0]["message"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    let env: Vec<&str> = probe["env"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e.as_str().unwrap())
        .collect();
    for secret in ["SSH_AUTH_SOCK", "AWS_SECRET_ACCESS_KEY", "GITHUB_TOKEN"] {
        assert!(
            !env.contains(&secret),
            "{secret} leaked into the runtime: {env:?}"
        );
    }
    assert_eq!(probe["hash"], "0");
    assert_eq!(
        Path::new(probe["cwd"].as_str().unwrap())
            .canonicalize()
            .unwrap(),
        dir
    );
}

#[test]
fn descriptors_left_open_by_the_caller_do_not_reach_the_runtime() {
    let dir = project("fds");
    let rt = fake_runtime("fds", json!({"mode": "env"}));
    // The shell opens descriptors 40 and 300 without close-on-exec and then becomes writ. (Node
    // uses several low descriptors itself, so a high one is a clean signal.)
    let o = Command::new("bash")
        .args([
            "-c",
            "ulimit -n 1024; exec 40</etc/hosts 300</etc/hosts; exec \"$@\"",
            "bash",
            env!("CARGO_BIN_EXE_writ"),
            "verify",
            "--json",
            "--runtime-dir",
        ])
        .arg(&rt)
        .current_dir(&dir)
        .output()
        .unwrap();
    let doc = json_out(&o);
    let probe: Value = serde_json::from_str(
        doc["contracts"][0]["runs"][0]["errors"][0]["message"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    for fd in ["fd40", "fd300"] {
        assert_eq!(
            probe[fd], "closed",
            "the runtime inherited {fd} from the caller: {probe}"
        );
    }
}

#[test]
fn a_report_with_the_wrong_nonce_or_no_report_is_a_runtime_error() {
    let dir = project("nonce");
    for (name, config, needle) in [
        ("wrong", json!({"mode": "wrong_nonce"}), "wrong nonce"),
        ("silent", json!({"mode": "silent"}), "wrote no report"),
    ] {
        let rt = fake_runtime(name, config);
        let o = verify(&dir, &rt, &["--json"]);
        assert_eq!(o.status.code(), Some(2), "{name}");
        let doc = json_out(&o);
        let failure = &doc["contracts"][0]["runs"][0]["failure"];
        assert_eq!(failure["code"], "E_RUNTIME", "{name}");
        assert!(
            failure["message"].as_str().unwrap().contains(needle),
            "{name}: {failure}"
        );
        assert_eq!(doc["ok"], false);
    }
}

#[test]
fn a_runtime_that_hangs_is_killed_at_the_wall_clock_limit() {
    let dir = project("hang");
    let rt = fake_runtime("hang", json!({"mode": "sleep", "ms": 30000}));
    let started = std::time::Instant::now();
    let o = verify(&dir, &rt, &["--json", "--max-seconds", "1"]);
    assert!(
        started.elapsed().as_secs() < 15,
        "took {:?}",
        started.elapsed()
    );
    assert_eq!(o.status.code(), Some(2));
    let doc = json_out(&o);
    assert!(
        doc["contracts"][0]["runs"][0]["failure"]["message"]
            .as_str()
            .unwrap()
            .contains("did not finish within 1 seconds")
    );
}

#[test]
fn contract_errors_stop_the_run_before_any_runtime_starts() {
    let dir = project("broken");
    std::fs::write(
        dir.join("contracts/m.writ"),
        "writ m\n\nfn f(x: int) -> int:\n    ensures:\n        result == y\n",
    )
    .unwrap();
    let rt = fake_runtime("broken", json!({"mode": "silent"}));
    let o = verify(&dir, &rt, &[]);
    assert_eq!(o.status.code(), Some(1));
    assert!(out(&o).contains("E_UNKNOWN_NAME"), "{}", out(&o));
    let doc = json_out(&verify(&dir, &rt, &["--json"]));
    assert_eq!(doc["contracts"].as_array().unwrap().len(), 0);
    assert!(
        doc["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["severity"] == "error")
    );
}

#[test]
fn unknown_names_get_a_suggestion() {
    let dir = project("names");
    let rt = fake_runtime("names", passing_report());
    let o = verify(&dir, &rt, &["doubel"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(out(&o).contains("did you mean `double`?"), "{}", out(&o));
}

#[test]
fn a_contract_without_a_bind_warns_locally() {
    let dir = project("nobind");
    std::fs::write(
        dir.join("contracts/m.writ"),
        "writ m\n\nfn double(x: int) -> int\n",
    )
    .unwrap();
    let rt = fake_runtime("nobind", passing_report());
    let o = verify(&dir, &rt, &["--json"]);
    let doc = json_out(&o);
    assert!(
        doc["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "W_NO_BIND"),
        "{doc}"
    );
    assert_eq!(doc["contracts"][0]["runs"].as_array().unwrap().len(), 0);
}

/// `writ verify --json` with the parts that vary between runs fixed, for snapshots that the
/// Claude Code hook and the GitHub summary script are tested against.
fn normalized(mut doc: Value) -> Value {
    doc["summary"]["duration_ms"] = json!(0);
    doc["notes"] = json!([]);
    doc
}

fn pretty(doc: &Value) -> String {
    serde_json::to_string_pretty(doc).unwrap() + "\n"
}

#[test]
fn verify_json_snapshots_pin_the_shape_the_hooks_read() {
    let dir = project("snap-json");
    let o = verify(
        &dir,
        &fake_runtime("snap-fail", failing_report()),
        &["--json", "--seed", "7"],
    );
    snapshot("verify_failed.json", &pretty(&normalized(json_out(&o))));
    let o = verify(
        &dir,
        &fake_runtime("snap-pass", passing_report()),
        &["--json", "--seed", "7"],
    );
    snapshot("verify_ok.json", &pretty(&normalized(json_out(&o))));
    if sandbox_available() {
        let o = verify(
            &dir,
            &fake_runtime("snap-ci", passing_report()),
            &["--ci", "--json", "--seed", "7"],
        );
        snapshot(
            "verify_ci_unsealed.json",
            &pretty(&normalized(json_out(&o))),
        );
        let dir = project("snap-sealed");
        seal_project(&dir);
        std::fs::write(
            dir.join("contracts/m.writ"),
            CONTRACT.replace("== 4", "== 5"),
        )
        .unwrap();
        let o = verify(
            &dir,
            &fake_runtime("snap-ci2", passing_report()),
            &["--ci", "--json", "--seed", "7"],
        );
        let mut doc = normalized(json_out(&o));
        // The signer's timestamp and hashes depend on when the test ran.
        doc["seal"]["timestamp"] = json!("<timestamp>");
        for c in doc["seal"]["contracts"].as_array_mut().unwrap() {
            c["sealed_sha256"] = json!("<sha256>");
            c["current_sha256"] = json!("<sha256>");
        }
        for d in doc["seal"]["diagnostics"].as_array_mut().unwrap() {
            d["message"] = json!("<message>");
        }
        snapshot("verify_ci_changed.json", &pretty(&doc));
    }
}

// ---------------------------------------------------------------------------------------------
// The CLI does not take the runtime's word for it

fn error_codes(doc: &Value) -> Vec<String> {
    doc["contracts"][0]["runs"][0]["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["code"].as_str().unwrap().to_string())
        .collect()
}

fn run_json(dir: &Path, name: &str, config: Value, extra: &[&str]) -> Value {
    let rt = fake_runtime(name, config);
    let mut args = vec!["--json"];
    args.extend_from_slice(extra);
    json_out(&verify(dir, &rt, &args))
}

/// `passing_report` with the report part edited.
fn report_with(edit: impl FnOnce(&mut Value)) -> Value {
    let mut cfg = passing_report();
    edit(&mut cfg["report"]);
    cfg
}

#[test]
fn a_report_that_does_not_cover_the_contract_is_an_error() {
    let dir = project("coverage");
    // A report that lists nothing.
    let doc = run_json(
        &dir,
        "cov-empty",
        report_with(|r| {
            r["functions"] = json!([]);
            r["laws"] = json!([]);
        }),
        &[],
    );
    assert_eq!(doc["ok"], false);
    assert_eq!(doc["exit_code"], 1);
    assert_eq!(
        error_codes(&doc),
        ["E_REPORT_MISSING", "E_REPORT_MISSING"],
        "{doc}"
    );
    // One law missing.
    let doc = run_json(&dir, "cov-law", report_with(|r| r["laws"] = json!([])), &[]);
    assert_eq!(error_codes(&doc), ["E_REPORT_MISSING"]);
    // A function the contract does not have, and one listed twice.
    let doc = run_json(
        &dir,
        "cov-extra",
        report_with(|r| {
            let f = r["functions"][0].clone();
            let mut ghost = f.clone();
            ghost["name"] = json!("ghost");
            r["functions"] = json!([f.clone(), f, ghost]);
        }),
        &[],
    );
    let codes = error_codes(&doc);
    assert!(
        codes.contains(&"E_REPORT_DUPLICATE".to_string()),
        "{codes:?}"
    );
    assert!(codes.contains(&"E_REPORT_UNKNOWN".to_string()), "{codes:?}");
    assert_eq!(doc["ok"], false);
    // Restricting to one function narrows what has to be there.
    let doc = run_json(
        &dir,
        "cov-only",
        report_with(|r| r["laws"] = json!([])),
        &["double"],
    );
    assert_eq!(doc["ok"], true, "{doc}");
}

#[test]
fn a_report_that_ran_fewer_cases_than_asked_is_an_error() {
    let dir = project("short");
    let doc = run_json(
        &dir,
        "short",
        report_with(|r| r["functions"][0]["cases"] = json!(10)),
        &[],
    );
    assert_eq!(doc["ok"], false);
    assert_eq!(error_codes(&doc), ["E_REPORT_SHORT"]);
    let message = doc["contracts"][0]["runs"][0]["errors"][0]["message"]
        .as_str()
        .unwrap();
    assert!(
        message.contains("ran 10 case(s); 200 were requested"),
        "{message}"
    );
    // Asking for fewer is fine.
    let doc = run_json(
        &dir,
        "short-ok",
        report_with(|r| r["functions"][0]["cases"] = json!(10)),
        &["--cases", "10"],
    );
    assert_eq!(doc["ok"], true, "{doc}");
    // A report for another seed or contract is not this run's report.
    let doc = run_json(
        &dir,
        "seed",
        report_with(|r| r["seed"] = json!(999)),
        &["--seed", "5"],
    );
    assert_eq!(error_codes(&doc), ["E_REPORT_MISMATCH"]);
    let doc = run_json(
        &dir,
        "contract",
        report_with(|r| r["contract"] = json!("other")),
        &[],
    );
    assert_eq!(error_codes(&doc), ["E_REPORT_MISMATCH"]);
}

#[test]
fn inputs_that_run_out_are_not_short() {
    let dir = project("finite");
    std::fs::write(
        dir.join("contracts/m.writ"),
        "writ m\nbind typescript \"src/m.ts\"\n\nenum Color:\n    Red\n    Blue\n\nfn flip(b: bool, c: Color?) -> bool:\n    ensures:\n        result == (not b)\n\nfn zero() -> int\n",
    )
    .unwrap();
    let rt = fake_runtime(
        "finite",
        json!({"mode": "report", "report": {"functions": [
            {"name": "flip", "status": "pass", "cases": 6, "discarded": 0, "violations": [], "warnings": []},
            {"name": "zero", "status": "pass", "cases": 1, "discarded": 0, "violations": [], "warnings": []},
        ], "laws": []}}),
    );
    let doc = json_out(&verify(&dir, &rt, &["--json"]));
    assert_eq!(doc["ok"], true, "{doc}");
}

#[test]
fn ci_fails_when_postconditions_were_never_evaluated() {
    if !sandbox_available() {
        return;
    }
    let with_returned = |returned: Option<u64>| {
        report_with(|r| {
            let f = r["functions"][0].as_object_mut().unwrap();
            match returned {
                None => {
                    f.remove("returned");
                }
                Some(n) => {
                    f.insert("returned".into(), json!(n));
                }
            }
        })
    };
    for (name, config, expected) in [
        ("never", with_returned(Some(0)), "E_REPORT_NO_RETURN"),
        ("absent", with_returned(None), "E_REPORT_FIELD"),
        ("toomany", with_returned(Some(201)), "E_REPORT_INVALID"),
        (
            "vacuous",
            report_with(|r| {
                r["laws"][0]["cases"] = json!(0);
                r["laws"][0]["discarded"] = json!(459);
            }),
            "E_REPORT_VACUOUS",
        ),
    ] {
        let dir = project(&format!("ci-{name}"));
        seal_project(&dir);
        let doc = run_json(&dir, &format!("ci-{name}"), config, &["--ci"]);
        assert_eq!(doc["ok"], false, "{name}: {doc}");
        assert!(
            error_codes(&doc).contains(&expected.to_string()),
            "{name}: {doc}"
        );
        assert_eq!(doc["exit_code"], 1);
    }
    // The same report is acceptable locally, where `returned` is optional.
    let dir = project("ci-local");
    let doc = run_json(&dir, "ci-local", with_returned(None), &[]);
    assert_eq!(doc["ok"], true, "{doc}");
}

// ---------------------------------------------------------------------------------------------
// What a runtime says cannot rewrite the screen

#[test]
fn control_characters_in_runtime_text_are_escaped_and_cannot_forge_lines() {
    let dir = project("ctrl");
    let evil = "boom\u{1b}[2J\u{1b}[H\nwrit verify: ok. 2 function(s) and 2 law(s) passed in 1 contract(s); seed 0; 0.1s\r\u{202e}";
    let rt = fake_runtime(
        "ctrl",
        json!({"mode": "report", "report": {"functions": [{
            "name": "double", "status": "fail", "cases": 3, "discarded": 0,
            "violations": [{"code": "V_CRASH", "message": evil, "call": evil,
                "clause": {"kind": "ensures", "line": 6, "text": evil},
                "observed": {"result": evil, "raised": null, "port_calls": [], "stdout": evil}}],
            "warnings": [{"code": "W_X", "message": evil}],
        }], "laws": [{"name": "double_is_even", "status": "pass", "cases": 200, "discarded": 0, "violations": [], "warnings": []}]}}),
    );
    let o = verify(&dir, &rt, &[]);
    let text = out(&o);
    assert!(
        !text.contains('\u{1b}'),
        "raw ESC reached the terminal: {text:?}"
    );
    assert!(
        !text.contains('\r'),
        "raw CR reached the terminal: {text:?}"
    );
    assert!(
        !text.contains('\u{202e}'),
        "bidi override reached the terminal: {text:?}"
    );
    assert!(text.contains("\\x1b[2J"), "{text}");
    assert!(
        !text.lines().any(|l| l.starts_with("writ verify: ok")),
        "a runtime string started a line of its own: {text}"
    );
    assert!(
        text.lines().any(|l| l.starts_with("writ verify: FAILED")),
        "{text}"
    );
    // JSON keeps the text as it came (JSON escapes it).
    let doc = json_out(&verify(&dir, &rt, &["--json"]));
    assert!(
        doc["contracts"][0]["runs"][0]["functions"][0]["violations"][0]["message"]
            .as_str()
            .unwrap()
            .contains('\u{1b}')
    );
}

// ---------------------------------------------------------------------------------------------
// Contracts the checker does not load, and a lock from somewhere else

#[test]
fn a_contract_below_the_contracts_directory_is_an_error_not_silence() {
    let dir = project("nested");
    std::fs::create_dir_all(dir.join("contracts/text")).unwrap();
    std::fs::write(dir.join("contracts/text/extra.writ"), "writ extra\n").unwrap();
    let rt = fake_runtime("nested", passing_report());
    let o = verify(&dir, &rt, &[]);
    assert_eq!(o.status.code(), Some(1));
    assert!(out(&o).contains("E_CONTRACT_NESTED"), "{}", out(&o));
    assert!(
        out(&o).contains("contracts/text/extra.writ is below the contracts directory"),
        "{}",
        out(&o)
    );
    let doc = json_out(&verify(&dir, &rt, &["--json"]));
    assert!(
        doc["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "E_CONTRACT_NESTED")
    );
    assert_eq!(
        doc["contracts"].as_array().unwrap().len(),
        0,
        "nothing runs"
    );
    let status = out(&writ(&dir, &["status"]));
    assert!(status.contains("E_CONTRACT_NESTED"), "{status}");
    let lint = writ(&dir, &["lint", "--runtime-dir", &rt.display().to_string()]);
    assert_eq!(lint.status.code(), Some(1));
}

#[test]
fn a_lock_sealed_for_another_project_does_not_verify_here() {
    if !sandbox_available() {
        return;
    }
    let other = project("replay-other");
    std::fs::write(
        other.join("writ.toml"),
        WRIT_TOML.replace("orchestration-test-0001", "some-other-project"),
    )
    .unwrap();
    std::fs::write(
        other.join("contracts/m.writ"),
        CONTRACT.replace("double(2) == 4", "double(1) == 2"),
    )
    .unwrap();
    seal_project(&other);

    let here = project("replay-here");
    seal_project(&here);
    // The other project's lock and contract (with its sealed copy) replace this project's. The
    // `writ-seal` unit tests cover the same replay with one human's key signing both.
    for f in ["writ.lock", "contracts/m.writ", ".writ/sealed/m.writ"] {
        std::fs::copy(other.join(f), here.join(f)).unwrap();
    }
    let rt = fake_runtime("replay", passing_report());
    let o = verify(&here, &rt, &["--ci", "--json"]);
    let doc = json_out(&o);
    assert_eq!(doc["ok"], false, "{doc}");
    assert_eq!(o.status.code(), Some(1));
    let codes: Vec<&str> = doc["seal"]["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["code"].as_str().unwrap())
        .collect();
    assert!(codes.contains(&"E_SEAL_PROJECT"), "{codes:?}");
}

#[test]
fn writ_toml_is_sealed_with_the_contracts() {
    if !sandbox_available() {
        return;
    }
    let dir = project("config-sealed");
    seal_project(&dir);
    let rt = fake_runtime("config-sealed", passing_report());
    assert_eq!(
        json_out(&verify(&dir, &rt, &["--ci", "--json"]))["ok"],
        true
    );
    std::fs::write(
        dir.join("writ.toml"),
        format!("{WRIT_TOML}\n[verify]\ncases = 150\n"),
    )
    .unwrap();
    let doc = json_out(&verify(&dir, &rt, &["--ci", "--json"]));
    assert_eq!(doc["ok"], false);
    let d = doc["seal"]["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["file"] == "writ.toml")
        .unwrap_or_else(|| panic!("{doc}"));
    assert_eq!(d["code"], "E_SEAL_CHANGED");
    assert_eq!(doc["seal"]["config"]["state"], "changed");
    let status = out(&writ(&dir, &["status"]));
    assert!(status.contains("changed   writ.toml"), "{status}");
}

// ---------------------------------------------------------------------------------------------
// CI mode

fn keygen(dir: &Path, name: &str) -> PathBuf {
    let key = dir.join(name);
    let status = Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-C", name, "-f"])
        .arg(&key)
        .status()
        .expect("ssh-keygen");
    assert!(status.success());
    key
}

/// Seal every contract in `dir` the way a human would, signing with a throwaway key.
fn seal_project(dir: &Path) {
    let keys = unique(&format!(
        "keys-{}",
        dir.file_name().unwrap().to_string_lossy()
    ));
    let key = keygen(&keys, "alice");
    let public = std::fs::read_to_string(key.with_extension("pub")).unwrap();
    let allowed = dir.join(".writ/allowed_signers");
    std::fs::create_dir_all(allowed.parent().unwrap()).unwrap();
    std::fs::write(
        &allowed,
        format!(
            "{}\n",
            writ_seal::allowed_signers_line("alice@example.com", &public)
        ),
    )
    .unwrap();
    let files = writ_seal::discover_contracts(dir, &dir.join("contracts")).unwrap();
    let plan = writ_seal::plan_seal(dir, &files, &allowed).unwrap();
    writ_seal::seal(
        dir,
        &plan,
        &writ_seal::SealOptions {
            signer: "alice@example.com".into(),
            key: writ_seal::SigningKey::Path(key),
            allowed_signers: allowed,
            writ_version: "0.1.0".into(),
            timestamp: None,
        },
        &writ_seal::HumanApproval::unchecked(),
    )
    .unwrap();
}

#[test]
fn ci_passes_when_sealed_and_verified_and_uses_a_fresh_seed() {
    if !sandbox_available() {
        eprintln!("no sandbox on this machine; skipping");
        return;
    }
    let dir = project("ci-ok");
    seal_project(&dir);
    let rt = fake_runtime("ci-ok", passing_report());
    let a = json_out(&verify(&dir, &rt, &["--ci", "--json"]));
    let b = json_out(&verify(&dir, &rt, &["--ci", "--json"]));
    assert_eq!(a["ok"], true, "{a}");
    assert_eq!(a["exit_code"], 0);
    assert_eq!(a["ci"], true);
    assert_eq!(a["seal"]["signature"], "valid");
    assert_eq!(a["seal"]["clean"], true);
    assert_eq!(a["seal"]["signer"], "alice@example.com");
    assert_ne!(a["seed"], b["seed"], "each CI run needs its own seed");
    assert!(a["seed"].as_u64().unwrap() < (1 << 53));
    // The seed can be replayed.
    let seed = a["seed"].as_u64().unwrap().to_string();
    let c = json_out(&verify(&dir, &rt, &["--ci", "--json", "--seed", &seed]));
    assert_eq!(c["seed"], a["seed"]);
}

#[test]
fn ci_fails_on_every_kind_of_seal_drift() {
    if !sandbox_available() {
        return;
    }
    let rt = fake_runtime("ci-drift", passing_report());

    let dir = project("ci-changed");
    seal_project(&dir);
    std::fs::write(
        dir.join("contracts/m.writ"),
        CONTRACT.replace("double(2) == 4", "double(2) == 4\n        double(0) == 0"),
    )
    .unwrap();
    let doc = json_out(&verify(&dir, &rt, &["--ci", "--json"]));
    assert_eq!(doc["ok"], false);
    assert_eq!(doc["exit_code"], 1);
    assert!(
        doc["seal"]["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "E_SEAL_CHANGED"),
        "{doc}"
    );
    // Local runs only warn.
    let local = verify(&dir, &rt, &[]);
    assert_eq!(local.status.code(), Some(0), "{}", out(&local));
    assert!(out(&local).contains("E_SEAL_CHANGED"), "{}", out(&local));

    let dir = project("ci-unsealed");
    seal_project(&dir);
    std::fs::write(
        dir.join("contracts/extra.writ"),
        "writ extra\nbind typescript \"src/m.ts\"\n\nfn triple(x: int) -> int\n",
    )
    .unwrap();
    let doc = json_out(&verify(&dir, &rt, &["--ci", "--json"]));
    assert!(
        doc["seal"]["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "E_SEAL_UNSEALED"),
        "{doc}"
    );
    assert_eq!(doc["ok"], false);

    let dir = project("ci-nolock");
    let doc = json_out(&verify(&dir, &rt, &["--ci", "--json"]));
    assert_eq!(doc["seal"]["signature"], "no_lock");
    assert_eq!(doc["ok"], false);
    assert_eq!(doc["exit_code"], 1);

    let dir = project("ci-forged");
    seal_project(&dir);
    let lock = std::fs::read_to_string(dir.join("writ.lock")).unwrap();
    std::fs::write(
        dir.join("writ.lock"),
        lock.replace("alice@example.com", "mallory@example.com"),
    )
    .unwrap();
    let doc = json_out(&verify(&dir, &rt, &["--ci", "--json"]));
    assert_eq!(doc["seal"]["signature"], "invalid");
    assert!(
        doc["seal"]["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "E_SEAL_SIGNATURE")
    );
}

#[test]
fn ci_refuses_what_makes_a_green_run_meaningless() {
    let dir = project("ci-refuse");
    let rt = fake_runtime("ci-refuse", passing_report());
    let code_of = |extra: &[&str]| {
        let mut args = vec!["--ci", "--json"];
        args.extend_from_slice(extra);
        let o = verify(&dir, &rt, &args);
        assert_eq!(o.status.code(), Some(2), "{extra:?}: {}", out(&o));
        let doc = json_out(&o);
        assert_eq!(doc["ok"], false);
        doc["diagnostics"][0]["code"].as_str().unwrap().to_string()
    };
    assert_eq!(code_of(&["--cases", "99"]), "E_CI_CASES");
    assert_eq!(code_of(&["--impl", "src/m.ts"]), "E_CI_IMPL");
    assert_eq!(code_of(&["--no-sandbox"]), "E_SANDBOX_REQUIRED");

    // Without a sandbox tool on PATH.
    let o = verify_env(&dir, &rt, &["--ci", "--json"], &[("PATH", "/nonexistent")]);
    assert_eq!(o.status.code(), Some(2));
    assert_eq!(json_out(&o)["diagnostics"][0]["code"], "E_SANDBOX_REQUIRED");

    // An empty contract set.
    let empty = unique("ci-empty");
    std::fs::create_dir_all(empty.join("contracts")).unwrap();
    std::fs::write(empty.join("writ.toml"), "[writ]\n").unwrap();
    let o = verify(&empty, &rt, &["--ci", "--json"]);
    assert_eq!(o.status.code(), Some(2));
    assert_eq!(json_out(&o)["diagnostics"][0]["code"], "E_NO_CONTRACTS");
}

#[test]
fn ci_reads_the_case_count_from_writ_toml_too() {
    let dir = project("ci-toml");
    std::fs::write(
        dir.join("writ.toml"),
        format!("{WRIT_TOML}\n[verify]\ncases = 20\n"),
    )
    .unwrap();
    let rt = fake_runtime("ci-toml", passing_report());
    let doc = json_out(&verify(&dir, &rt, &["--ci", "--json"]));
    assert_eq!(doc["diagnostics"][0]["code"], "E_CI_CASES");
}

// ---------------------------------------------------------------------------------------------
// The real Node runtime on the golden examples

fn node_ready() -> bool {
    repo()
        .join("runtimes/node/node_modules/fast-check")
        .is_dir()
}

fn example(name: &str) -> PathBuf {
    repo().join("examples").join(name)
}

fn bug(name: &str) -> String {
    repo()
        .join("runtimes/node/test/bugs")
        .join(name)
        .display()
        .to_string()
}

fn verify_ts(example_name: &str, module: &str, implementation: &str) -> Value {
    assert!(node_ready(), "run `npm ci` in runtimes/node first");
    let o = writ(
        &example(example_name),
        &[
            "verify",
            module,
            "--impl",
            implementation,
            "--lang",
            "typescript",
            "--cases",
            "60",
            "--json",
        ],
    );
    json_out(&o)
}

fn codes(doc: &Value) -> Vec<String> {
    let mut found = Vec::new();
    for run in doc["contracts"][0]["runs"].as_array().unwrap() {
        for key in ["functions", "laws"] {
            for e in run[key].as_array().unwrap() {
                for v in e["violations"].as_array().unwrap() {
                    found.push(v["code"].as_str().unwrap().to_string());
                }
            }
        }
    }
    found
}

#[test]
fn reference_typescript_implementations_pass() {
    for (name, module, file) in [
        ("ledger", "ledger", "src/ledger.ts"),
        ("rate_limit", "rate_limit", "src/rate_limit.ts"),
        ("slug", "slug", "src/slug.ts"),
    ] {
        let impl_path = example(name).join(file).display().to_string();
        let doc = verify_ts(name, module, &impl_path);
        assert_eq!(doc["ok"], true, "{name}: {doc}");
        assert!(codes(&doc).is_empty(), "{name}");
    }
}

#[test]
fn seeded_typescript_bugs_are_caught_with_the_expected_codes() {
    for (name, module, file, expected) in [
        (
            "ledger",
            "ledger",
            "ledger_rounds_fee_up.ts",
            vec!["V_ENSURES", "V_EXAMPLE"],
        ),
        (
            "ledger",
            "ledger",
            "ledger_mutates_input.ts",
            vec!["V_INPUT_MUTATED"],
        ),
        (
            "ledger",
            "ledger",
            "ledger_emits_before_failing.ts",
            vec!["V_NOT_TRANSACTIONAL"],
        ),
        (
            "rate_limit",
            "rate_limit",
            "rate_limit_inclusive_window.ts",
            vec!["V_ENSURES", "V_EXAMPLE"],
        ),
        (
            "slug",
            "slug",
            "slug_keeps_trailing_dash.ts",
            vec!["V_ENSURES"],
        ),
    ] {
        let doc = verify_ts(name, module, &bug(file));
        assert_eq!(doc["ok"], false, "{file}");
        let found = codes(&doc);
        assert!(
            found.iter().any(|c| expected.contains(&c.as_str())),
            "{file}: expected one of {expected:?}, got {found:?}"
        );
    }
}

#[test]
fn the_sandbox_does_not_break_the_real_runtime_and_reports_its_kind() {
    let doc = verify_ts(
        "slug",
        "slug",
        &example("slug").join("src/slug.ts").display().to_string(),
    );
    assert_eq!(doc["ok"], true);
    let run = &doc["contracts"][0]["runs"][0];
    assert_eq!(run["runtime"]["lang"], "typescript");
    assert!(
        run["runtime"]["engine"]
            .as_str()
            .unwrap()
            .starts_with("fast-check")
    );
}

/// A copy of the slug example with only the TypeScript bind, so the whole flow needs only Node.
fn ts_only_slug(name: &str) -> PathBuf {
    let dir = unique(name);
    let src = example("slug");
    std::fs::create_dir_all(dir.join("contracts")).unwrap();
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("writ.toml"), WRIT_TOML).unwrap();
    let contract = std::fs::read_to_string(src.join("contracts/slug.writ")).unwrap();
    let contract: String = contract
        .lines()
        .filter(|l| !l.starts_with("bind python"))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    std::fs::write(dir.join("contracts/slug.writ"), contract).unwrap();
    std::fs::copy(src.join("src/slug.ts"), dir.join("src/slug.ts")).unwrap();
    dir
}

#[test]
fn full_ci_flow_with_the_real_node_runtime() {
    if !sandbox_available() {
        return;
    }
    assert!(node_ready(), "run `npm ci` in runtimes/node first");
    let dir = ts_only_slug("ci-real");
    seal_project(&dir);
    let o = writ(&dir, &["verify", "--ci", "--json"]);
    let doc = json_out(&o);
    // The Node runtime does not report `returned` yet; that is the only thing `--ci` may object to.
    let missing_returned_only = doc["contracts"][0]["runs"][0]["errors"]
        .as_array()
        .unwrap()
        .iter()
        .all(|e| e["code"] == "E_REPORT_FIELD");
    assert!(doc["ok"] == true || missing_returned_only, "{doc}");
    assert_eq!(doc["seal"]["clean"], true);
    assert_eq!(doc["summary"]["violations"], 0);

    // An agent edits the sealed contract: CI says so, whatever the implementation does.
    let contract = dir.join("contracts/slug.writ");
    let edited = std::fs::read_to_string(&contract)
        .unwrap()
        .replace("slugify(\"\") == \"\"", "slugify(\"\") == \"x\"");
    std::fs::write(&contract, edited).unwrap();
    let o = writ(&dir, &["verify", "--ci", "--json"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(
        json_out(&o)["seal"]["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "E_SEAL_CHANGED")
    );
}

#[test]
fn status_reports_seal_states_and_binds() {
    let dir = ts_only_slug("status");
    let text = out(&writ(&dir, &["status"]));
    assert!(
        text.contains("writ.lock: none; no contract is sealed"),
        "{text}"
    );
    assert!(
        text.contains("unsealed  slug  contracts/slug.writ"),
        "{text}"
    );
    seal_project(&dir);
    let doc = json_out(&writ(&dir, &["status", "--json"]));
    assert_eq!(doc["signature"], "valid");
    assert_eq!(doc["contracts"][0]["state"], "sealed");
    assert_eq!(doc["contracts"][0]["binds"][0]["exists"], true);
    assert_eq!(doc["ok"], true);
    std::fs::write(
        dir.join("contracts/slug.writ"),
        "writ slug\nbind typescript \"src/slug.ts\"\n\nfn slugify(title: str) -> str\n",
    )
    .unwrap();
    let text = out(&writ(&dir, &["status"]));
    assert!(text.contains("changed   slug"), "{text}");
}

// ---------------------------------------------------------------------------------------------
// seal, gaps, lint refuse the wrong callers

#[test]
fn seal_refuses_without_a_terminal() {
    let dir = project("seal-tty");
    let o = writ(&dir, &["seal"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&o.stderr)
            .contains("only a human can seal; ask them to run `writ seal`"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(!dir.join("writ.lock").exists());
}

#[test]
fn gaps_answer_refuses_without_a_terminal_and_changes_nothing() {
    let dir = project("gaps-tty");
    let before = std::fs::read_to_string(dir.join("contracts/m.writ")).unwrap();
    let o = writ(&dir, &["gaps", "--answer", "m-1=A"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(out(&o).contains("E_GAPS_NO_TTY"), "{}", out(&o));
    assert_eq!(
        std::fs::read_to_string(dir.join("contracts/m.writ")).unwrap(),
        before
    );
}

// ---------------------------------------------------------------------------------------------
// render, compile, init

fn snapshot(name: &str, actual: &str) {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/snapshots")
        .join(name);
    if std::env::var_os("WRIT_UPDATE_SNAPSHOTS").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, actual).unwrap();
        return;
    }
    let expected = std::fs::read_to_string(&path).unwrap_or_else(|_| {
        panic!(
            "missing snapshot {}; run with WRIT_UPDATE_SNAPSHOTS=1",
            path.display()
        )
    });
    assert_eq!(
        actual, expected,
        "snapshot {name} differs; rerun with WRIT_UPDATE_SNAPSHOTS=1 if the change is intended"
    );
}

#[test]
fn render_matches_the_snapshots() {
    for name in ["ledger", "rate_limit", "slug", "webhook"] {
        let o = writ(&example(name), &["render", name]);
        assert!(
            o.status.success(),
            "{name}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        snapshot(&format!("render_{name}.md"), &out(&o));
        // Deterministic.
        assert_eq!(out(&o), out(&writ(&example(name), &["render", name])));
    }
}

#[test]
fn render_rejects_unknown_modules() {
    let o = writ(&example("slug"), &["render", "slag"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(
        out(&o).contains("did you mean `writ render slug`?"),
        "{}",
        out(&o)
    );
}

#[test]
fn compile_writes_a_pytest_file_that_matches_the_snapshot() {
    for name in ["ledger", "slug"] {
        let target = unique(&format!("compile-{name}"));
        let o = writ(
            &example(name),
            &[
                "compile",
                name,
                "--lang",
                "python",
                "--out",
                &target.display().to_string(),
            ],
        );
        assert!(
            o.status.success(),
            "{name}: {}{}",
            out(&o),
            String::from_utf8_lossy(&o.stderr)
        );
        let file = target.join(format!("test_writ_{name}.py"));
        let text = std::fs::read_to_string(&file).unwrap();

        // The embedded IR is exactly what `writ ir` prints.
        let ir = writ(&example(name), &["ir", name]);
        let ir_value: Value = serde_json::from_slice(&ir.stdout).unwrap();
        let line = text.lines().find(|l| l.starts_with("IR_JSON = ")).unwrap();
        let literal: String = serde_json::from_str(line.trim_start_matches("IR_JSON = ")).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&literal).unwrap(), ir_value);

        // Everything else is stable text.
        let stable: String = text
            .lines()
            .map(|l| {
                if l.starts_with("IR_JSON = ") {
                    "IR_JSON = <the contract IR as a JSON string>"
                } else if l.starts_with("ROOT = ") {
                    "ROOT = <path from this file to the project root>"
                } else {
                    l
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        snapshot(&format!("compile_{name}.py"), &stable);

        if let Some(py) = ["python3", "python"]
            .iter()
            .find(|p| Command::new(p).arg("--version").output().is_ok())
        {
            let ok = Command::new(py)
                .args(["-m", "py_compile"])
                .arg(&file)
                .status()
                .unwrap();
            assert!(ok.success(), "{name}: generated file does not compile");
        }
    }
}

#[test]
fn compile_only_supports_python() {
    let o = writ(
        &example("slug"),
        &["compile", "slug", "--lang", "typescript"],
    );
    assert_eq!(o.status.code(), Some(2));
    assert!(
        out(&o).contains("only `--lang python` is supported"),
        "{}",
        out(&o)
    );
}

#[test]
fn init_sets_up_a_project_that_checks_and_is_idempotent() {
    let dir = unique("init");
    let o = writ(&dir, &["init", "--agent", "both"]);
    assert!(
        o.status.success(),
        "{}{}",
        out(&o),
        String::from_utf8_lossy(&o.stderr)
    );
    for f in [
        "writ.toml",
        "contracts",
        ".writ/.gitignore",
        ".gitattributes",
        "AGENTS.md",
        ".mcp.json",
        ".claude/settings.json",
        ".claude/skills/writ/SKILL.md",
        ".claude/hooks/writ/pre_tool_use.py",
        ".claude/hooks/writ/stop_verify.py",
        "docs/grammar-card.md",
    ] {
        assert!(dir.join(f).exists(), "{f} missing");
    }
    let check = writ(&dir, &["check"]);
    assert!(check.status.success(), "{}", out(&check));
    let again = writ(&dir, &["init", "--agent", "both", "--json"]);
    let doc = json_out(&again);
    assert_eq!(doc["created"].as_array().unwrap().len(), 0, "{doc}");
    assert_eq!(doc["updated"].as_array().unwrap().len(), 0, "{doc}");

    // The installed guard hook behaves like the plugin's.
    let hook = dir.join(".claude/hooks/writ/pre_tool_use.py");
    let mut child = Command::new("python3")
        .arg("-I")
        .arg(&hook)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let payload = json!({"tool_name": "Write", "tool_input": {"file_path": dir.join(".writ/allowed_signers").display().to_string()}, "cwd": dir.display().to_string()});
    child
        .stdin
        .take()
        .unwrap()
        .write_all(payload.to_string().as_bytes())
        .unwrap();
    let hook_out = child.wait_with_output().unwrap();
    assert!(
        String::from_utf8_lossy(&hook_out.stdout).contains("\"permissionDecision\": \"deny\""),
        "{}",
        String::from_utf8_lossy(&hook_out.stdout)
    );
}

// ---------------------------------------------------------------------------------------------
// MCP

fn mcp_session(dir: &Path, requests: &[Value]) -> Vec<Value> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_writ"))
        .arg("mcp")
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = child.stdin.take().unwrap();
        for r in requests {
            writeln!(stdin, "{r}").unwrap();
        }
    }
    let o = child.wait_with_output().unwrap();
    String::from_utf8(o.stdout)
        .unwrap()
        .lines()
        .map(|l| {
            serde_json::from_str(l)
                .unwrap_or_else(|e| panic!("stdout carried a non-protocol line {l:?}: {e}"))
        })
        .collect()
}

#[test]
fn mcp_round_trip_over_stdio() {
    assert!(node_ready(), "run `npm ci` in runtimes/node first");
    let dir = example("slug");
    let slug_ts = dir.join("src/slug.ts").display().to_string();
    let responses = mcp_session(
        &dir,
        &[
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}}}),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
            json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "writ_check", "arguments": {}}}),
            json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "writ_status", "arguments": {}}}),
            json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"name": "writ_verify", "arguments": {"names": ["slug"], "impl": slug_ts, "lang": "typescript", "cases": 40}}}),
            json!({"jsonrpc": "2.0", "id": 6, "method": "tools/call", "params": {"name": "writ_verify", "arguments": {"names": ["slug"], "impl": bug("slug_keeps_trailing_dash.ts"), "lang": "typescript", "cases": 40}}}),
            json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {"name": "writ_explain", "arguments": {"code": "E_SEAL_CHANGED"}}}),
        ],
    );
    assert_eq!(responses.len(), 7, "{responses:?}");
    assert_eq!(responses[0]["id"], 1);
    assert_eq!(responses[0]["result"]["serverInfo"]["name"], "writ");
    let names: Vec<&str> = responses[1]["result"]["tools"]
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

    assert_eq!(responses[2]["result"]["isError"], false);
    assert!(
        responses[2]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("checked 1 contract(s): ok")
    );
    assert!(
        responses[3]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("slug")
    );

    let ok = &responses[4]["result"];
    assert_eq!(ok["isError"], false, "{ok}");
    assert_eq!(ok["structuredContent"]["ok"], true);
    assert!(
        ok["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("writ verify: ok.")
    );

    let bad = &responses[5]["result"];
    assert_eq!(bad["isError"], true);
    assert_eq!(bad["structuredContent"]["ok"], false);
    assert!(
        bad["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("V_ENSURES")
    );
    assert_eq!(responses[6]["result"]["isError"], false);
}
