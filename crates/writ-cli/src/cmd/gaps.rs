//! `writ gaps`: after verification passes, ask the human which behavior is intended where the
//! contract leaves it open. Each answer becomes an `examples:` line in the contract, which then
//! needs a new seal. The questions come from the Python runtime (mutation schemata plus witness
//! search); the answers are applied here as a minimal text edit.

use std::io::IsTerminal;
use std::path::Path;

use serde_json::{Value, json};
use writ_syntax::ast::Item;

use writ_syntax::diag::Diagnostic;

use super::Ctx;
use super::check::print_diagnostics;
use super::project::{
    Lang, Launcher, RunFlags, RuntimeArgs, WRIT_VERSION, load_project, rel_to_root, sanitize,
    select,
};
use super::verify::display_doc;

#[derive(clap::Args, Clone, Debug, Default)]
pub struct Args {
    /// Contract modules to ask about (default: every contract with a Python bind).
    pub names: Vec<String>,
    /// Most questions per function.
    #[arg(long, default_value_t = 3, value_name = "N")]
    pub max_per_fn: u32,
    /// Answer a question from the last `writ gaps` run with one of its option labels, such as
    /// `<gap-id>=A`. Adds the example for that answer to the contract. Needs a terminal.
    #[arg(long = "answer", value_name = "ID=LABEL")]
    pub answers: Vec<String>,
    /// Generation seed for the search.
    #[arg(long, default_value_t = 0)]
    pub seed: u64,
    #[command(flatten)]
    pub runtime: RuntimeArgs,
}

const GAPS_FILE: &str = ".writ/gaps.json";

pub fn run(ctx: &Ctx, args: Args) -> u8 {
    if args.answers.is_empty() {
        ask(ctx, &args)
    } else {
        answer(ctx, &args, std::io::stdin().is_terminal())
    }
}

fn say(ctx: &Ctx, json_doc: &Value, text: &str) {
    if ctx.json {
        println!(
            "{}",
            serde_json::to_string_pretty(json_doc).unwrap_or_default()
        );
    } else {
        print!("{}", sanitize(text));
    }
}

fn ask(ctx: &Ctx, args: &Args) -> u8 {
    let loaded = match load_project(ctx) {
        Ok(l) => l,
        Err(d) => {
            print_diagnostics(ctx, &[d]);
            return 2;
        }
    };
    let root = loaded.config.root.clone();
    let cfile = root.join("writ.toml").display().to_string();
    let selection = match select(&loaded.project, &args.names, &cfile) {
        Ok(s) => s,
        Err(d) => {
            print_diagnostics(ctx, &[d]);
            return 2;
        }
    };
    if loaded.blocked(&selection.modules) {
        print_diagnostics(ctx, &loaded.diagnostics);
        return 1;
    }
    let mut launcher = match Launcher::new(&args.runtime, &loaded.config, false) {
        Ok(l) => l,
        Err(f) => {
            print_diagnostics(ctx, &[f.to_diagnostic(&cfile)]);
            return 2;
        }
    };

    let mut found = Findings::default();
    let mut skipped: Vec<String> = Vec::new();
    for module in &selection.modules {
        let has_python = loaded
            .project
            .binds(module)
            .iter()
            .any(|b| Lang::from_bind(b.lang) == Some(Lang::Python));
        if !has_python {
            skipped.push(module.clone());
            continue;
        }
        let path = loaded.project.source_path(module).unwrap_or_default();
        let sha = std::fs::read(&path)
            .map(|b| writ_seal::sha256_hex(&b))
            .unwrap_or_default();
        let ir = writ_check::emit_ir(&loaded.project, module);
        let flags = RunFlags {
            seed: args.seed,
            cases: loaded.config.cases,
            timeout_ms: loaded.config.timeout_ms,
            only: selection.only.get(module).cloned().unwrap_or_default(),
            max_per_fn: Some(args.max_per_fn),
            ..RunFlags::default()
        };
        match launcher.run(Lang::Python, "gaps", &ir, &flags) {
            Ok(report) => found.take(module, &rel_to_root(&root, &path), &sha, &report),
            Err(f) => found
                .failures
                .push(json!({"module": module, "code": f.code, "message": f.message})),
        }
    }
    let Findings {
        gaps,
        unrecordable,
        failures,
    } = found;

    if failures.is_empty()
        && let Err(e) = save_gaps(&root, &gaps)
    {
        eprintln!("writ gaps: {e}");
        return 2;
    }

    let text = render_report(&gaps, &unrecordable, &failures, &skipped);
    let exit = if failures.is_empty() { 0 } else { 2 };
    let doc = json!({
        "writ": WRIT_VERSION,
        "command": "gaps",
        "ok": failures.is_empty(),
        "exit_code": exit,
        "gaps": gaps,
        "unrecordable": unrecordable,
        "failures": failures,
        "skipped": skipped,
        "notes": launcher.notes,
    });
    say(ctx, &doc, &text);
    exit
}

/// What the runtime reported for the selected modules.
#[derive(Default)]
struct Findings {
    /// Questions for the human, each with options and the example each would add.
    gaps: Vec<Value>,
    /// Open behavior that an example cannot state (differences in port calls only).
    unrecordable: Vec<Value>,
    failures: Vec<Value>,
}

impl Findings {
    /// Add one module's report. Each entry names its module, and each question also the contract
    /// file and the hash that `--answer` checks. A report without `unrecordable` has none.
    fn take(&mut self, module: &str, file: &str, sha: &str, report: &Value) {
        for e in report["errors"].as_array().into_iter().flatten() {
            self.failures
                .push(json!({"module": module, "code": e["code"], "message": e["message"]}));
        }
        for g in report["gaps"].as_array().into_iter().flatten() {
            let mut g = g.clone();
            if let Some(o) = g.as_object_mut() {
                o.insert("module".into(), json!(module));
                o.insert("contract_sha256".into(), json!(sha));
                o.insert("file".into(), json!(file));
            }
            self.gaps.push(g);
        }
        for u in report["unrecordable"].as_array().into_iter().flatten() {
            let mut u = u.clone();
            if let Some(o) = u.as_object_mut() {
                o.insert("module".into(), json!(module));
                o.insert("file".into(), json!(file));
            }
            self.unrecordable.push(u);
        }
    }
}

/// The text `writ gaps` prints: the questions, the behavior that cannot be recorded as an example,
/// errors, skipped modules, and a closing line.
fn render_report(
    gaps: &[Value],
    unrecordable: &[Value],
    failures: &[Value],
    skipped: &[String],
) -> String {
    let mut text = String::new();
    for g in gaps {
        text.push_str(&render_gap(&display_doc(g)));
    }
    if !unrecordable.is_empty() {
        text.push_str(&render_unrecordable(&display_doc(&json!(unrecordable))));
    }
    for f in failures {
        text.push_str(&format!(
            "ERROR {}  {}  {}\n",
            f["module"].as_str().unwrap_or("?"),
            f["code"].as_str().unwrap_or("E_RUNTIME"),
            f["message"].as_str().unwrap_or("")
        ));
    }
    for m in skipped {
        text.push_str(&format!(
            "skipped {m}: no `bind python` (gaps need a Python implementation)\n"
        ));
    }
    text.push_str(&if !failures.is_empty() {
        "writ gaps: could not finish.\n".to_string()
    } else if gaps.is_empty() && unrecordable.is_empty() {
        "writ gaps: no open behavior found.\n".to_string()
    } else if gaps.is_empty() {
        "writ gaps: no question to answer.\n".to_string()
    } else {
        format!(
            "writ gaps: {} question(s). Answering changes the contract, so it needs a new `writ seal`.\n",
            gaps.len()
        )
    });
    text
}

/// The behavior the contract leaves open that no example can state, with the call that shows it.
fn render_unrecordable(items: &Value) -> String {
    let items = items.as_array().map_or(&[][..], Vec::as_slice);
    let n = items.len();
    let mut out = format!(
        "{n} {} your contract leaves open that can't be recorded as examples yet:\n",
        if n == 1 { "behavior" } else { "behaviors" }
    );
    for u in items {
        out.push_str(&format!(
            "  {}.{}\n     call: {}\n     where: {}\n     why: {}\n",
            u["module"].as_str().unwrap_or("?"),
            u["fn"].as_str().unwrap_or("?"),
            u["call"].as_str().unwrap_or(""),
            u["site"].as_str().unwrap_or(""),
            u["reason"].as_str().unwrap_or("")
        ));
    }
    out.push('\n');
    out
}

/// The option labels of a question in the order the runtime listed them (A, B, C, ...). A saved
/// question without options falls back to the labels of its examples.
fn labels(g: &Value) -> Vec<String> {
    let listed: Vec<String> = g["options"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|o| o["label"].as_str().map(str::to_string))
        .collect();
    if !listed.is_empty() {
        return listed;
    }
    g["examples"]
        .as_object()
        .map(|o| o.keys().cloned().collect())
        .unwrap_or_default()
}

fn render_gap(g: &Value) -> String {
    let mut out = format!(
        "Gap {} ({}.{})\n  {}\n  call: {}\n",
        g["id"].as_str().unwrap_or("?"),
        g["module"].as_str().unwrap_or("?"),
        g["fn"].as_str().unwrap_or("?"),
        g["question"].as_str().unwrap_or(""),
        g["call"].as_str().unwrap_or("")
    );
    for o in g["options"].as_array().into_iter().flatten() {
        let label = o["label"].as_str().unwrap_or("?");
        out.push_str(&format!(
            "  {label}: {}  [{}]\n     adds: {}\n",
            o["outcome"].as_str().unwrap_or(""),
            o["source"].as_str().unwrap_or(""),
            g["examples"][label].as_str().unwrap_or("")
        ));
    }
    let id = g["id"].as_str().unwrap_or("?");
    let all = labels(g);
    let (first, rest) = all.split_first().map_or(("A", &[][..]), |(f, r)| (f, r));
    out.push_str(&format!("  answer with: writ gaps --answer {id}={first}"));
    if !rest.is_empty() {
        let others: Vec<String> = rest.iter().map(|l| format!("={l}")).collect();
        out.push_str(&format!("  (or {})", others.join(", ")));
    }
    out.push_str("\n\n");
    out
}

fn save_gaps(root: &Path, gaps: &[Value]) -> Result<(), String> {
    let path = root.join(GAPS_FILE);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    let doc = json!({"writ": WRIT_VERSION, "gaps": gaps});
    std::fs::write(
        &path,
        serde_json::to_string_pretty(&doc).unwrap_or_default() + "\n",
    )
    .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

// ---------------------------------------------------------------------------------------------
// Answers

fn answer(ctx: &Ctx, args: &Args, tty: bool) -> u8 {
    let fail = |code: &str, message: &str, fix: &str, exit: u8| {
        let d =
            Diagnostic::global(code, "writ.toml", message.to_string()).with_fix(fix.to_string());
        print_diagnostics(ctx, &[d]);
        exit
    };
    if !tty {
        return fail(
            "E_GAPS_NO_TTY",
            "only a human answers gaps; ask them to run `writ gaps --answer` in a terminal",
            "show the human the questions from `writ gaps` and let them choose",
            2,
        );
    }
    let config = match super::check::load(ctx, None) {
        Ok(c) => c,
        Err(d) => {
            print_diagnostics(ctx, &[d]);
            return 2;
        }
    };
    let root = config.root.clone();
    let mut doc: Value = match std::fs::read_to_string(root.join(GAPS_FILE))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
    {
        Some(d) => d,
        None => {
            return fail(
                "E_GAPS_NONE",
                "there is no saved list of questions",
                "run `writ gaps` first",
                2,
            );
        }
    };

    let mut messages: Vec<String> = Vec::new();
    let mut applied: Vec<Value> = Vec::new();
    for spec in &args.answers {
        let Some((id, choice)) = spec.split_once('=') else {
            return fail(
                "E_USE",
                &format!(
                    "`--answer {spec}` should look like <gap-id>=<label>, for example slugify-1=A"
                ),
                "use --answer slugify-1=A",
                2,
            );
        };
        let gaps = doc["gaps"].as_array().cloned().unwrap_or_default();
        let matches: Vec<&Value> = gaps.iter().filter(|g| g["id"] == id).collect();
        let gap = match matches.as_slice() {
            [g] => (*g).clone(),
            [] => {
                return fail(
                    "E_GAPS_NONE",
                    &format!("no question `{id}` in the saved list"),
                    "run `writ gaps` to list the current questions",
                    2,
                );
            }
            _ => {
                return fail(
                    "E_USE",
                    &format!("question id `{id}` appears in several contracts"),
                    "answer from the module that owns it by running `writ gaps <module>` first",
                    2,
                );
            }
        };
        let choice = choice.trim().to_ascii_uppercase();
        let Some(example) = gap["examples"][&choice].as_str() else {
            return fail(
                "E_USE",
                &format!("`{choice}` is not an answer to {id}"),
                &format!("choose one of: {}", labels(&gap).join(", ")),
                2,
            );
        };
        let module = gap["module"].as_str().unwrap_or("");
        let function = gap["fn"].as_str().unwrap_or("");
        let rel = gap["file"].as_str().unwrap_or("");
        let path = root.join(rel);
        let source = match std::fs::read_to_string(&path) {
            Ok(s) => s,
            Err(e) => {
                return fail(
                    "E_IO",
                    &format!("cannot read {}: {e}", path.display()),
                    "check the path",
                    2,
                );
            }
        };
        if writ_seal::sha256_hex(source.as_bytes()) != gap["contract_sha256"].as_str().unwrap_or("")
        {
            return fail(
                "E_GAPS_STALE",
                &format!("{rel} changed since the questions were asked"),
                "run `writ gaps` again",
                2,
            );
        }
        let edited = match append_example(&source, rel, function, example) {
            Ok(Some(t)) => t,
            Ok(None) => {
                messages.push(format!(
                    "{id}: the contract already has `{example}`; nothing to add"
                ));
                remove_gap(&mut doc, id, None);
                continue;
            }
            Err(e) => {
                return fail(
                    "E_GAPS_EDIT",
                    &e,
                    "add the example by hand in the `examples:` block",
                    1,
                );
            }
        };
        if let Err(e) = std::fs::write(&path, &edited) {
            return fail(
                "E_IO",
                &format!("cannot write {}: {e}", path.display()),
                "check permissions",
                2,
            );
        }
        let new_sha = writ_seal::sha256_hex(edited.as_bytes());
        remove_gap(&mut doc, id, Some((rel, &new_sha)));
        messages.push(format!(
            "{id}: added to {rel} under `fn {function}`: {example}"
        ));
        applied.push(
            json!({"id": id, "module": module, "fn": function, "file": rel, "example": example}),
        );
    }
    let _ = std::fs::write(
        root.join(GAPS_FILE),
        serde_json::to_string_pretty(&doc).unwrap_or_default() + "\n",
    );
    let text = format!(
        "{}\nThe contract changed. Review it (`git diff`), then run `writ seal` to approve the new examples.\n",
        messages.join("\n")
    );
    let json_doc = json!({
        "writ": WRIT_VERSION, "command": "gaps", "ok": true, "exit_code": 0,
        "applied": applied, "messages": messages, "next": "run `writ seal`",
    });
    say(ctx, &json_doc, &text);
    0
}

/// Drop an answered question; remaining questions about the edited file get its new hash.
fn remove_gap(doc: &mut Value, id: &str, edited: Option<(&str, &str)>) {
    if let Some(gaps) = doc["gaps"].as_array_mut() {
        gaps.retain(|g| g["id"] != id);
        if let Some((file, sha)) = edited {
            for g in gaps.iter_mut().filter(|g| g["file"] == file) {
                g["contract_sha256"] = json!(sha);
            }
        }
    }
}

/// Add `example` to the `examples:` block of `fn <function>` with the smallest possible text
/// change. `Ok(None)` when the contract already has it. The result is re-parsed; an edit that
/// breaks the contract is an error and nothing is returned.
pub fn append_example(
    source: &str,
    path: &str,
    function: &str,
    example: &str,
) -> Result<Option<String>, String> {
    let (file, before) = writ_syntax::parse(source, path);
    let file = file.ok_or_else(|| format!("{path} does not parse"))?;
    let errors_before = before.iter().filter(|d| d.is_error()).count();
    let f = file
        .items
        .iter()
        .find_map(|i| match i {
            Item::Fn(f) if f.name.name == function => Some(f),
            _ => None,
        })
        .ok_or_else(|| format!("{path} has no `fn {function}`"))?;
    if f.examples.iter().any(|e| {
        source
            .get(e.span.start as usize..e.span.end as usize)
            .is_some_and(|t| t.trim() == example.trim())
    }) {
        return Ok(None);
    }

    let line_start = |off: usize| source[..off].rfind('\n').map_or(0, |i| i + 1);
    let line_end = |off: usize| source[off..].find('\n').map_or(source.len(), |i| off + i);

    let mut out = String::with_capacity(source.len() + example.len() + 32);
    if let Some(last) = f.examples.last() {
        let start = last.span.start as usize;
        let ls = line_start(start);
        let indent: String = source[ls..start]
            .chars()
            .take_while(|c| c.is_whitespace())
            .collect();
        let le = line_end(last.span.end as usize);
        out.push_str(&source[..le]);
        out.push('\n');
        out.push_str(&format!("{indent}{example}"));
        out.push_str(&source[le..]);
    } else {
        let end = (f.span.end as usize)
            .saturating_sub(1)
            .max(f.span.start as usize);
        let le = line_end(end);
        let has_clauses = !f.effects.is_empty()
            || !f.requires.is_empty()
            || !f.raises.is_empty()
            || !f.ensures.is_empty()
            || !f.on_raise.is_empty();
        let mut head = source[..le].to_string();
        if !has_clauses {
            head = add_colon(&head);
        }
        out.push_str(&head);
        out.push_str(&format!("\n    examples:\n        {example}"));
        out.push_str(&source[le..]);
    }
    if !out.ends_with('\n') {
        out.push('\n');
    }

    let (after_file, after) = writ_syntax::parse(&out, path);
    let errors_after = after.iter().filter(|d| d.is_error()).count();
    if after_file.is_none() || errors_after > errors_before {
        let why = after
            .iter()
            .find(|d| d.is_error())
            .map_or(String::new(), |d| format!(": {} {}", d.code, d.message));
        return Err(format!("adding the example would break {path}{why}"));
    }
    Ok(Some(out))
}

/// Put the `:` a function header needs once it has clauses, before any trailing comment.
fn add_colon(head: &str) -> String {
    let (last_start, last) = match head.rfind('\n') {
        Some(i) => (i + 1, &head[i + 1..]),
        None => (0, head),
    };
    let mut in_str = false;
    let mut comment = None;
    for (i, c) in last.char_indices() {
        match c {
            '"' => in_str = !in_str,
            '#' if !in_str => {
                comment = Some(i);
                break;
            }
            _ => {}
        }
    }
    let code_end = comment.map_or(last.len(), |i| last[..i].trim_end().len());
    let at = last_start + code_end;
    format!("{}:{}", &head[..at], &head[at..])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const WITH_EXAMPLES: &str = "writ slug\n\nfn slugify(title: str) -> str:\n    ensures:\n        len(result) <= len(title)\n    examples:\n        slugify(\"Hello World\") == \"hello-world\"\n        slugify(\"\") == \"\"\n\nfn other(x: int) -> int\n";

    #[test]
    fn appends_after_the_last_example_with_its_indent() {
        let out = append_example(
            WITH_EXAMPLES,
            "slug.writ",
            "slugify",
            "slugify(\"Café\") == \"cafe\"",
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            out,
            WITH_EXAMPLES.replace(
                "        slugify(\"\") == \"\"\n",
                "        slugify(\"\") == \"\"\n        slugify(\"Café\") == \"cafe\"\n"
            )
        );
    }

    #[test]
    fn adds_an_examples_block_when_the_function_has_clauses_but_no_examples() {
        let src = "writ s\n\nfn f(x: int) -> int:\n    ensures:\n        result >= 0\n\nfn g(x: int) -> int\n";
        let out = append_example(src, "s.writ", "f", "f(1) == 1")
            .unwrap()
            .unwrap();
        assert_eq!(
            out,
            "writ s\n\nfn f(x: int) -> int:\n    ensures:\n        result >= 0\n    examples:\n        f(1) == 1\n\nfn g(x: int) -> int\n"
        );
    }

    #[test]
    fn turns_a_clause_free_one_liner_into_a_block() {
        let src = "writ s\n\nfn g(x: int) -> int  # keeps the sign\nfn h(x: int) -> int\n";
        let out = append_example(src, "s.writ", "g", "g(2) == 2")
            .unwrap()
            .unwrap();
        assert_eq!(
            out,
            "writ s\n\nfn g(x: int) -> int:  # keeps the sign\n    examples:\n        g(2) == 2\nfn h(x: int) -> int\n"
        );
    }

    #[test]
    fn existing_example_is_not_added_twice() {
        let out = append_example(
            WITH_EXAMPLES,
            "slug.writ",
            "slugify",
            "slugify(\"\") == \"\"",
        )
        .unwrap();
        assert!(out.is_none());
    }

    #[test]
    fn unknown_function_and_broken_results_are_errors() {
        assert!(append_example(WITH_EXAMPLES, "slug.writ", "nope", "x == 1").is_err());
        let err = append_example(WITH_EXAMPLES, "slug.writ", "slugify", "slugify(((").unwrap_err();
        assert!(err.contains("would break"), "{err}");
    }

    fn gap_project(name: &str) -> (PathBuf, String) {
        let root = std::env::temp_dir().join(format!(
            "writ-gaps-{}-{name}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(root.join("contracts")).unwrap();
        std::fs::create_dir_all(root.join(".writ")).unwrap();
        std::fs::write(
            root.join("writ.toml"),
            "[writ]\ncontracts = \"contracts\"\n",
        )
        .unwrap();
        let source = "writ slug\nbind python \"src/slug.py\"\n\nfn slugify(title: str) -> str:\n    examples:\n        slugify(\"A\") == \"a\"\n\nfn other(x: int) -> int\n";
        std::fs::write(root.join("contracts/slug.writ"), source).unwrap();
        let root = root.canonicalize().unwrap();
        let sha = writ_seal::sha256_hex(source.as_bytes());
        let gaps = json!({"writ": "0.1.0", "gaps": [
            {"id": "slugify-1", "module": "slug", "fn": "slugify", "file": "contracts/slug.writ", "contract_sha256": sha,
             "examples": {"A": "slugify(\"Caf\u{e9}\") == \"cafe\"", "B": "slugify(\"Caf\u{e9}\") == \"caf\""}},
            {"id": "other-1", "module": "slug", "fn": "other", "file": "contracts/slug.writ", "contract_sha256": sha,
             "examples": {"A": "other(1) == 1", "B": "other(1) == 2"}},
        ]});
        std::fs::write(root.join(".writ/gaps.json"), gaps.to_string()).unwrap();
        (root, source.to_string())
    }

    fn answer_args(answers: &[&str]) -> Args {
        Args {
            answers: answers.iter().map(|s| s.to_string()).collect(),
            ..Args::default()
        }
    }

    #[test]
    fn answering_edits_the_right_function_and_keeps_the_other_questions_valid() {
        let (root, source) = gap_project("answer");
        let ctx = Ctx {
            root: Some(root.clone()),
            json: false,
        };
        assert_eq!(answer(&ctx, &answer_args(&["slugify-1=b"]), true), 0);
        let edited = std::fs::read_to_string(root.join("contracts/slug.writ")).unwrap();
        assert_eq!(
            edited,
            source.replace(
                "        slugify(\"A\") == \"a\"\n",
                "        slugify(\"A\") == \"a\"\n        slugify(\"Caf\u{e9}\") == \"caf\"\n"
            )
        );
        // The answered question is gone; the other still matches the new file.
        let left: Value =
            serde_json::from_str(&std::fs::read_to_string(root.join(".writ/gaps.json")).unwrap())
                .unwrap();
        let ids: Vec<&str> = left["gaps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|g| g["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["other-1"]);
        assert_eq!(answer(&ctx, &answer_args(&["other-1=A"]), true), 0);
        let edited = std::fs::read_to_string(root.join("contracts/slug.writ")).unwrap();
        assert!(
            edited.ends_with("fn other(x: int) -> int:\n    examples:\n        other(1) == 1\n"),
            "{edited}"
        );
    }

    #[test]
    fn answering_needs_a_terminal_a_known_id_and_a_fresh_contract() {
        let (root, source) = gap_project("refuse");
        let ctx = Ctx {
            root: Some(root.clone()),
            json: false,
        };
        assert_eq!(answer(&ctx, &answer_args(&["slugify-1=A"]), false), 2);
        assert_eq!(answer(&ctx, &answer_args(&["nope-9=A"]), true), 2);
        assert_eq!(answer(&ctx, &answer_args(&["slugify-1=Z"]), true), 2);
        assert_eq!(answer(&ctx, &answer_args(&["slugify-1"]), true), 2);
        std::fs::write(
            root.join("contracts/slug.writ"),
            format!("{source}# edited\n"),
        )
        .unwrap();
        assert_eq!(
            answer(&ctx, &answer_args(&["slugify-1=A"]), true),
            2,
            "stale questions must be refused"
        );
        assert!(
            std::fs::read_to_string(root.join("contracts/slug.writ"))
                .unwrap()
                .ends_with("# edited\n")
        );
    }

    fn three_option_gap() -> Value {
        json!({
            "id": "slugify-2", "module": "slug", "fn": "slugify", "call": "slugify(\"a  b\")",
            "question": "Which is right?",
            "options": [
                {"label": "A", "source": "current implementation", "outcome": "returns \"a-b\""},
                {"label": "B", "source": "mutant: src/slug.py:6", "outcome": "returns \"a--b\""},
                {"label": "C", "source": "mutant: src/slug.py:7", "outcome": "returns \"ab\""},
            ],
            "examples": {"A": "slugify(\"a  b\") == \"a-b\"", "B": "slugify(\"a  b\") == \"a--b\"", "C": "slugify(\"a  b\") == \"ab\""},
        })
    }

    #[test]
    fn the_hint_lists_every_label_of_the_question() {
        let three = render_gap(&three_option_gap());
        assert!(
            three.contains("answer with: writ gaps --answer slugify-2=A  (or =B, =C)\n"),
            "{three}"
        );
        assert!(three.contains("  C: returns \"ab\"  [mutant: src/slug.py:7]\n     adds: slugify(\"a  b\") == \"ab\"\n"), "{three}");

        let mut two = three_option_gap();
        two["options"].as_array_mut().unwrap().pop();
        assert!(
            render_gap(&two).contains("--answer slugify-2=A  (or =B)\n"),
            "{}",
            render_gap(&two)
        );

        let mut four = three_option_gap();
        four["options"].as_array_mut().unwrap().push(
            json!({"label": "D", "source": "mutant: src/slug.py:8", "outcome": "returns \"\""}),
        );
        assert!(render_gap(&four).contains("slugify-2=A  (or =B, =C, =D)\n"));

        let mut one = three_option_gap();
        one["options"].as_array_mut().unwrap().truncate(1);
        let text = render_gap(&one);
        assert!(
            text.contains("slugify-2=A\n") && !text.contains("(or"),
            "{text}"
        );
    }

    #[test]
    fn every_listed_label_can_be_answered_and_others_say_which_exist() {
        let (root, source) = gap_project("labels");
        let mut doc: Value =
            serde_json::from_str(&std::fs::read_to_string(root.join(".writ/gaps.json")).unwrap())
                .unwrap();
        let mut gap = three_option_gap();
        gap["id"] = json!("slugify-3");
        gap["file"] = json!("contracts/slug.writ");
        gap["contract_sha256"] = json!(writ_seal::sha256_hex(source.as_bytes()));
        doc["gaps"].as_array_mut().unwrap().push(gap);
        std::fs::write(root.join(".writ/gaps.json"), doc.to_string()).unwrap();
        let ctx = Ctx {
            root: Some(root.clone()),
            json: false,
        };
        // `D` is not an option of this question, `c` (any case) is.
        assert_eq!(answer(&ctx, &answer_args(&["slugify-3=D"]), true), 2);
        assert_eq!(
            std::fs::read_to_string(root.join("contracts/slug.writ")).unwrap(),
            source
        );
        assert_eq!(answer(&ctx, &answer_args(&["slugify-3=c"]), true), 0);
        let edited = std::fs::read_to_string(root.join("contracts/slug.writ")).unwrap();
        assert!(
            edited.contains("        slugify(\"a  b\") == \"ab\"\n"),
            "{edited}"
        );
        assert!(!edited.contains("a--b") && !edited.contains("\"a-b\""));
    }

    fn unrecordable_entry() -> Value {
        json!({
            "fn": "apply",
            "call": "apply({\"a\": 1}, [Transfer(src=\"a\", dst=\"b\", amount=1)])",
            "site": "src/ledger.py:17 `<` changed to `<=`",
            "reason": "the behaviors differ only in port calls, which an example cannot state",
        })
    }

    #[test]
    fn unrecordable_behavior_is_listed_after_the_questions_and_kept_in_json() {
        let mut found = Findings::default();
        found.take(
            "ledger",
            "contracts/ledger.writ",
            "abc",
            &json!({"gaps": [three_option_gap()], "unrecordable": [unrecordable_entry()], "errors": []}),
        );
        assert_eq!(found.gaps.len(), 1);
        assert_eq!(found.gaps[0]["file"], "contracts/ledger.writ");
        assert_eq!(found.gaps[0]["contract_sha256"], "abc");
        assert_eq!(found.unrecordable.len(), 1);
        assert_eq!(found.unrecordable[0]["module"], "ledger");
        assert_eq!(found.unrecordable[0]["file"], "contracts/ledger.writ");
        assert_eq!(found.unrecordable[0]["fn"], "apply");

        let text = render_report(&found.gaps, &found.unrecordable, &[], &[]);
        let question = text.find("Gap slugify-2").unwrap();
        let list = text
            .find("1 behavior your contract leaves open that can't be recorded as examples yet:")
            .unwrap_or_else(|| panic!("{text}"));
        assert!(question < list, "{text}");
        assert!(text.contains("  ledger.apply\n     call: apply({\"a\": 1}, [Transfer(src=\"a\", dst=\"b\", amount=1)])\n     where: src/ledger.py:17 `<` changed to `<=`\n     why: the behaviors differ only in port calls, which an example cannot state\n"), "{text}");
        assert!(
            text.ends_with("writ gaps: 1 question(s). Answering changes the contract, so it needs a new `writ seal`.\n"),
            "{text}"
        );

        found.take(
            "other",
            "contracts/other.writ",
            "def",
            &json!({"unrecordable": [unrecordable_entry()]}),
        );
        let text = render_report(&[], &found.unrecordable, &[], &[]);
        assert!(
            text.starts_with(
                "2 behaviors your contract leaves open that can't be recorded as examples yet:\n"
            ),
            "{text}"
        );
        assert!(
            text.ends_with("writ gaps: no question to answer.\n"),
            "{text}"
        );
    }

    #[test]
    fn a_report_without_unrecordable_behavior_prints_as_before() {
        let mut found = Findings::default();
        found.take(
            "m",
            "contracts/m.writ",
            "abc",
            &json!({"gaps": [], "errors": []}),
        );
        assert!(found.unrecordable.is_empty());
        assert_eq!(
            render_report(&found.gaps, &found.unrecordable, &[], &[]),
            "writ gaps: no open behavior found.\n"
        );
    }

    #[test]
    fn terminal_codes_in_the_unrecordable_call_are_escaped() {
        let mut entry = unrecordable_entry();
        entry["call"] = json!("apply(\"\u{1b}[2J\nwrit gaps: no open behavior found.\")");
        let text = render_report(&[], &[entry], &[], &[]);
        assert!(!text.contains('\u{1b}'), "{text:?}");
        assert!(
            !text.contains("\nwrit gaps: no open behavior found.\")"),
            "{text:?}"
        );
        assert!(text.contains("\\x1b[2J"), "{text:?}");
    }

    #[test]
    fn colon_goes_before_a_comment_and_ignores_hashes_in_strings() {
        assert_eq!(
            add_colon("fn f(x: str where it != \"#\") -> int  # c"),
            "fn f(x: str where it != \"#\") -> int:  # c"
        );
        assert_eq!(add_colon("a\nfn f() -> int"), "a\nfn f() -> int:");
    }
}
