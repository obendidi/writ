//! `writ init`: set a project up for contracts and, optionally, for a coding agent. Safe to run
//! again: it creates what is missing and leaves what exists.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::Ctx;
use super::project::WRIT_VERSION;

/// `writ.toml` for a new project. The id ties a seal to this project, and the file is sealed.
fn writ_toml() -> String {
    format!(
        "# Writ project settings. See docs/reference.md section 9. `writ seal` seals this file with the\n# contracts: changing it needs a new seal.\n[writ]\nproject = \"{}\"\ncontracts = \"contracts\"\nallowed_signers = \".writ/allowed_signers\"\n\n[verify]\ncases = 200\ntimeout_ms = 1000\n",
        writ_seal::new_project_id()
    )
}

const SKILL: &str = include_str!("../../../../integrations/claude-code/skills/writ/SKILL.md");
const GRAMMAR: &str = include_str!("../../../../docs/grammar-card.md");
const PRE_HOOK: &str = include_str!("../../../../integrations/claude-code/hooks/pre_tool_use.py");
const STOP_HOOK: &str = include_str!("../../../../integrations/claude-code/hooks/stop_verify.py");
const AGENTS_SECTION: &str = include_str!("../../../../integrations/codex/AGENTS.writ.md");

const BEGIN: &str = "<!-- writ:begin -->";
const END: &str = "<!-- writ:end -->";

#[derive(clap::ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Agent {
    Claude,
    Codex,
    Both,
}

#[derive(clap::Args, Clone, Debug, Default)]
pub struct Args {
    /// Install guidance and guards for this agent: claude, codex, or both.
    #[arg(long, value_enum)]
    pub agent: Option<Agent>,
}

#[derive(Default)]
struct Report {
    created: Vec<String>,
    updated: Vec<String>,
    unchanged: Vec<String>,
    notes: Vec<String>,
}

impl Report {
    fn write_new(&mut self, root: &Path, rel: &str, text: &str) -> Result<(), String> {
        let path = root.join(rel);
        match std::fs::read_to_string(&path) {
            Ok(existing) if existing == text => self.unchanged.push(rel.to_string()),
            Ok(_) => {
                write(&path, text)?;
                self.updated.push(rel.to_string());
            }
            Err(_) => {
                write(&path, text)?;
                self.created.push(rel.to_string());
            }
        }
        Ok(())
    }

    /// Create only when missing: user-owned files such as `writ.toml`.
    fn create_if_missing(&mut self, root: &Path, rel: &str, text: &str) -> Result<(), String> {
        let path = root.join(rel);
        if path.exists() {
            self.unchanged.push(rel.to_string());
            return Ok(());
        }
        write(&path, text)?;
        self.created.push(rel.to_string());
        Ok(())
    }
}

fn write(path: &Path, text: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    std::fs::write(path, text).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

pub fn run(ctx: &Ctx, args: Args) -> u8 {
    let root: PathBuf = match &ctx.root {
        Some(r) => r.clone(),
        None => std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
    };
    let mut report = Report::default();
    match init(&root, args.agent, &mut report) {
        Ok(()) => {
            if ctx.json {
                let doc = json!({
                    "writ": WRIT_VERSION, "command": "init", "ok": true, "root": root.display().to_string(),
                    "created": report.created, "updated": report.updated, "unchanged": report.unchanged,
                    "notes": report.notes,
                });
                println!("{}", serde_json::to_string_pretty(&doc).unwrap_or_default());
            } else {
                for f in &report.created {
                    println!("created   {f}");
                }
                for f in &report.updated {
                    println!("updated   {f}");
                }
                for f in &report.unchanged {
                    println!("unchanged {f}");
                }
                for n in &report.notes {
                    println!("{n}");
                }
            }
            0
        }
        Err(e) => {
            eprintln!("writ init: {e}");
            2
        }
    }
}

fn init(root: &Path, agent: Option<Agent>, r: &mut Report) -> Result<(), String> {
    std::fs::create_dir_all(root).map_err(|e| format!("cannot create {}: {e}", root.display()))?;
    r.create_if_missing(root, "writ.toml", &writ_toml())?;
    if !root.join("contracts").is_dir() {
        std::fs::create_dir_all(root.join("contracts"))
            .map_err(|e| format!("cannot create contracts/: {e}"))?;
        r.created.push("contracts/".into());
    }
    r.create_if_missing(root, ".writ/.gitignore", "gaps.json\n")?;
    ensure_line(root, ".gitattributes", "*.writ text eol=lf", r)?;

    if matches!(agent, Some(Agent::Claude | Agent::Both)) {
        install_claude(root, r)?;
    }
    if matches!(agent, Some(Agent::Codex | Agent::Both)) {
        install_codex(root, r)?;
    }
    if agent.is_none() {
        r.notes.push(
            "No agent set up. Re-run with `writ init --agent claude|codex|both` to install the rules and guards.".into(),
        );
    }
    r.notes.push(
        "Next: draft a contract in contracts/, run `writ check` and `writ lint`, then approve it yourself with `writ seal` (it offers to create .writ/allowed_signers with your key the first time).".into(),
    );
    Ok(())
}

/// Add `line` to a text file unless a line equal to it is already there.
fn ensure_line(root: &Path, rel: &str, line: &str, r: &mut Report) -> Result<(), String> {
    let path = root.join(rel);
    match std::fs::read_to_string(&path) {
        Ok(existing) => {
            if existing.lines().any(|l| l.trim() == line) {
                r.unchanged.push(rel.to_string());
            } else {
                let mut text = existing;
                if !text.ends_with('\n') && !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(line);
                text.push('\n');
                write(&path, &text)?;
                r.updated.push(rel.to_string());
            }
        }
        Err(_) => {
            write(&path, &format!("{line}\n"))?;
            r.created.push(rel.to_string());
        }
    }
    Ok(())
}

fn install_claude(root: &Path, r: &mut Report) -> Result<(), String> {
    r.write_new(root, ".claude/skills/writ/SKILL.md", SKILL)?;
    r.write_new(
        root,
        ".claude/skills/writ/references/grammar-card.md",
        GRAMMAR,
    )?;
    r.write_new(root, ".claude/hooks/writ/pre_tool_use.py", PRE_HOOK)?;
    r.write_new(root, ".claude/hooks/writ/stop_verify.py", STOP_HOOK)?;

    let hook =
        |script: &str| format!("python3 -I \"$CLAUDE_PROJECT_DIR/.claude/hooks/writ/{script}\"");
    merge_json(
        root,
        ".claude/settings.json",
        |doc| {
            add_hook(
                doc,
                "PreToolUse",
                Some("Edit|Write|MultiEdit|NotebookEdit|Bash"),
                &hook("pre_tool_use.py"),
                10,
            );
            add_hook(doc, "Stop", None, &hook("stop_verify.py"), 660);
        },
        r,
    )?;
    merge_json(
        root,
        ".mcp.json",
        |doc| {
            let servers = doc
                .as_object_mut()
                .expect("merge_json makes the document an object")
                .entry("mcpServers")
                .or_insert_with(|| json!({}));
            if let Some(map) = servers.as_object_mut() {
                map.entry("writ")
                    .or_insert_with(|| json!({"command": "writ", "args": ["mcp"]}));
            }
        },
        r,
    )?;
    r.notes.push(
        "Claude Code: the guard hooks only stop mistakes; CI checking writ.lock is the gate (docs/trust.md).".into(),
    );
    Ok(())
}

fn add_hook(doc: &mut Value, event: &str, matcher: Option<&str>, command: &str, timeout: u32) {
    let hooks = doc
        .as_object_mut()
        .expect("object")
        .entry("hooks")
        .or_insert_with(|| json!({}));
    let Some(hooks) = hooks.as_object_mut() else {
        return;
    };
    let list = hooks.entry(event).or_insert_with(|| json!([]));
    let Some(list) = list.as_array_mut() else {
        return;
    };
    let already = list.iter().any(|g| {
        g["hooks"]
            .as_array()
            .is_some_and(|hs| hs.iter().any(|h| h["command"] == command))
    });
    if already {
        return;
    }
    let mut group = json!({"hooks": [{"type": "command", "command": command, "timeout": timeout}]});
    if let Some(m) = matcher {
        group["matcher"] = json!(m);
    }
    list.push(group);
}

/// Read a JSON object file (or start one), let `edit` change it, and write it back only when it
/// changed. A file that is not a JSON object is left alone and reported.
fn merge_json(
    root: &Path,
    rel: &str,
    edit: impl FnOnce(&mut Value),
    r: &mut Report,
) -> Result<(), String> {
    let path = root.join(rel);
    let existing = std::fs::read_to_string(&path).ok();
    let mut doc: Value = match &existing {
        Some(t) if t.trim().is_empty() => json!({}),
        Some(t) => serde_json::from_str(t)
            .ok()
            .filter(Value::is_object)
            .ok_or_else(|| format!("{rel} is not a JSON object; add the writ entries by hand"))?,
        None => json!({}),
    };
    let before = doc.clone();
    edit(&mut doc);
    if existing.is_some() && doc == before {
        r.unchanged.push(rel.to_string());
        return Ok(());
    }
    write(
        &path,
        &(serde_json::to_string_pretty(&doc).unwrap_or_default() + "\n"),
    )?;
    if existing.is_some() {
        r.updated.push(rel.to_string());
    } else {
        r.created.push(rel.to_string());
    }
    Ok(())
}

fn install_codex(root: &Path, r: &mut Report) -> Result<(), String> {
    r.create_if_missing(root, "docs/grammar-card.md", GRAMMAR)?;
    let section = format!("{BEGIN}\n{}\n{END}\n", AGENTS_SECTION.trim_end());
    let path = root.join("AGENTS.md");
    match std::fs::read_to_string(&path) {
        Ok(text) if text.contains(BEGIN) => {
            let start = text.find(BEGIN).unwrap_or(0);
            let end = text
                .find(END)
                .map_or(text.len(), |e| e + END.len())
                .min(text.len());
            let mut next = String::new();
            next.push_str(&text[..start]);
            next.push_str(section.trim_end_matches('\n'));
            next.push_str(&text[end..]);
            if next == text {
                r.unchanged.push("AGENTS.md".into());
            } else {
                write(&path, &next)?;
                r.updated.push("AGENTS.md".into());
            }
        }
        Ok(text) => {
            let mut next = text;
            if !next.ends_with('\n') && !next.is_empty() {
                next.push('\n');
            }
            next.push('\n');
            next.push_str(&section);
            write(&path, &next)?;
            r.updated.push("AGENTS.md".into());
        }
        Err(_) => {
            write(&path, &section)?;
            r.created.push("AGENTS.md".into());
        }
    }
    r.notes.push(
        "Codex: register the MCP server yourself (it changes Codex's user config): codex mcp add writ -- writ mcp".into(),
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp() -> PathBuf {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "writ-init-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn init_is_idempotent_and_keeps_user_files() {
        let root = tmp();
        std::fs::write(root.join("writ.toml"), "[writ]\ncontracts = \"specs\"\n").unwrap();
        std::fs::write(root.join("AGENTS.md"), "# Mine\n").unwrap();
        let mut r = Report::default();
        init(&root, Some(Agent::Both), &mut r).unwrap();
        assert_eq!(
            std::fs::read_to_string(root.join("writ.toml")).unwrap(),
            "[writ]\ncontracts = \"specs\"\n"
        );
        let agents = std::fs::read_to_string(root.join("AGENTS.md")).unwrap();
        assert!(
            agents.starts_with("# Mine\n\n<!-- writ:begin -->"),
            "{agents}"
        );
        assert!(agents.contains("Never edit a sealed contract"));
        let settings: Value = serde_json::from_str(
            &std::fs::read_to_string(root.join(".claude/settings.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            settings["hooks"]["PreToolUse"][0]["matcher"],
            "Edit|Write|MultiEdit|NotebookEdit|Bash"
        );
        assert_eq!(settings["hooks"]["Stop"].as_array().unwrap().len(), 1);
        let mcp: Value =
            serde_json::from_str(&std::fs::read_to_string(root.join(".mcp.json")).unwrap())
                .unwrap();
        assert_eq!(mcp["mcpServers"]["writ"]["args"][0], "mcp");
        assert!(root.join(".claude/hooks/writ/pre_tool_use.py").is_file());
        assert!(root.join("docs/grammar-card.md").is_file());
        assert_eq!(
            std::fs::read_to_string(root.join(".gitattributes")).unwrap(),
            "*.writ text eol=lf\n"
        );

        let before = std::fs::read_to_string(root.join(".claude/settings.json")).unwrap();
        let agents_before = agents;
        let mut again = Report::default();
        init(&root, Some(Agent::Both), &mut again).unwrap();
        assert_eq!(
            std::fs::read_to_string(root.join(".claude/settings.json")).unwrap(),
            before
        );
        assert_eq!(
            std::fs::read_to_string(root.join("AGENTS.md")).unwrap(),
            agents_before
        );
        assert!(
            again.created.is_empty() && again.updated.is_empty(),
            "{:?} {:?}",
            again.created,
            again.updated
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn existing_settings_are_merged_not_replaced() {
        let root = tmp();
        std::fs::create_dir_all(root.join(".claude")).unwrap();
        std::fs::write(
            root.join(".claude/settings.json"),
            r#"{"permissions": {"allow": ["Bash(ls)"]}, "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "echo done"}]}]}}"#,
        )
        .unwrap();
        let mut r = Report::default();
        init(&root, Some(Agent::Claude), &mut r).unwrap();
        let s: Value = serde_json::from_str(
            &std::fs::read_to_string(root.join(".claude/settings.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(s["permissions"]["allow"][0], "Bash(ls)");
        assert_eq!(s["hooks"]["Stop"].as_array().unwrap().len(), 2);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_settings_file_that_is_not_json_is_not_clobbered() {
        let root = tmp();
        std::fs::create_dir_all(root.join(".claude")).unwrap();
        std::fs::write(root.join(".claude/settings.json"), "{ not json").unwrap();
        let mut r = Report::default();
        assert!(init(&root, Some(Agent::Claude), &mut r).is_err());
        assert_eq!(
            std::fs::read_to_string(root.join(".claude/settings.json")).unwrap(),
            "{ not json"
        );
        std::fs::remove_dir_all(&root).ok();
    }
}
