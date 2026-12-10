//! Command lines that run a runtime (and the agent's code inside it) with no network and no
//! writes outside one scratch directory. Everything here is a pure function from a
//! [`SandboxPolicy`] to arguments; [`Launch::to_command`] is the only step that builds a process.
//!
//! What the sandbox is for: the implementation under verification is code the agent wrote. It
//! must not reach the network, the SSH agent, the user's keys, or the project's sealed files,
//! and it must not smuggle secrets back to the agent through the report. See `docs/trust.md`.
//!
//! | Platform | Tool | Network | Writes | Reads |
//! |---|---|---|---|---|
//! | macOS | `sandbox-exec` (Seatbelt) | denied, including Unix sockets | scratch dir only | `$HOME` hidden except `read_dirs` |
//! | Linux | `bwrap` | new network namespace | scratch dir only | read-only `/`, `$HOME`, `/tmp`, `/run` replaced by tmpfs except `read_dirs` |
//! | Node (any OS) | `--permission --allow-worker` | denied | denied | only `read_dirs` |
//!
//! Create the Python environment OUTSIDE the sandbox (`uv` needs the network and cache writes),
//! then probe and run the interpreter INSIDE it (see [`PYTHON_PROBE`]).

use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Which OS sandbox wraps the process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    MacOs,
    Linux,
    Other,
}

impl Platform {
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Platform::MacOs
        } else if cfg!(target_os = "linux") {
            Platform::Linux
        } else {
            Platform::Other
        }
    }

    /// Executable name of the sandbox tool for this platform.
    pub fn tool(self) -> Option<&'static str> {
        match self {
            Platform::MacOs => Some("sandbox-exec"),
            Platform::Linux => Some("bwrap"),
            Platform::Other => None,
        }
    }
}

/// What a launch ended up with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SandboxKind {
    Seatbelt,
    Bubblewrap,
    /// Not sandboxed (mode `Off`, or `IfAvailable` with no tool).
    None,
}

/// How hard to insist on a sandbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SandboxMode {
    /// Fail with `E_SANDBOX_REQUIRED` when there is no sandbox. Use in CI.
    Required,
    /// Use a sandbox when the tool exists; otherwise run unsandboxed and say so in
    /// [`Launch::warning`].
    IfAvailable,
    /// Never sandbox (explicit opt-out by the human).
    Off,
}

/// Failure to build a sandboxed command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxError {
    /// `E_SANDBOX_REQUIRED` or `E_SANDBOX_POLICY`.
    pub code: &'static str,
    pub message: String,
}

impl fmt::Display for SandboxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for SandboxError {}

fn policy_error(message: String) -> SandboxError {
    SandboxError {
        code: "E_SANDBOX_POLICY",
        message,
    }
}

/// What the sandboxed process may touch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxPolicy {
    /// The only writable directory. Also `HOME` and `TMPDIR` inside the sandbox. Must exist.
    pub scratch_dir: PathBuf,
    /// Directories the process may read even though `home_dir` is hidden: the project root, the
    /// runtime's own directory, and the interpreter's prefixes (see [`PythonEnv`]).
    pub read_dirs: Vec<PathBuf>,
    /// Directory hidden from the process (contents unreadable) except for `read_dirs`. Normally
    /// the user's home, where keys and tokens live.
    pub home_dir: Option<PathBuf>,
    /// Files and directories the process may execute besides the command it is started with: the
    /// interpreter's own prefix, so it can start its subject process. Everything else (`/bin/sh`,
    /// `curl`, `ps`) is denied where the OS sandbox can say so (macOS).
    pub exec_allow: Vec<PathBuf>,
}

impl SandboxPolicy {
    /// `home_dir` is taken from `$HOME`.
    pub fn new(scratch_dir: PathBuf, read_dirs: Vec<PathBuf>) -> Self {
        SandboxPolicy {
            scratch_dir,
            read_dirs,
            home_dir: std::env::var_os("HOME").map(PathBuf::from),
            exec_allow: Vec::new(),
        }
    }

    pub fn with_exec_allow(mut self, paths: Vec<PathBuf>) -> Self {
        self.exec_allow = paths;
        self
    }

    /// Resolve symlinks in every path that exists. Seatbelt matches resolved paths, and Node's
    /// permission model stats every path component, so `/tmp` (a symlink to `/private/tmp` on
    /// macOS) must be spelled out.
    pub fn canonicalized(mut self) -> Self {
        fn canon(p: &Path) -> PathBuf {
            std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
        }
        self.scratch_dir = canon(&self.scratch_dir);
        self.read_dirs = self.read_dirs.iter().map(|p| canon(p)).collect();
        self.home_dir = self.home_dir.as_deref().map(canon);
        self.exec_allow = self.exec_allow.iter().map(|p| canon(p)).collect();
        self
    }

    /// Paths must be absolute and free of control characters; the scratch dir must not be `/`.
    pub fn validate(&self) -> Result<(), SandboxError> {
        let all = std::iter::once(&self.scratch_dir)
            .chain(self.read_dirs.iter())
            .chain(self.exec_allow.iter())
            .chain(self.home_dir.iter());
        for path in all {
            if !path.is_absolute() {
                return Err(policy_error(format!(
                    "{} is not an absolute path",
                    path.display()
                )));
            }
            let text = path.to_string_lossy();
            if text.chars().any(char::is_control) {
                return Err(policy_error(format!(
                    "{text:?} contains control characters"
                )));
            }
        }
        if self.scratch_dir.parent().is_none() {
            return Err(policy_error(
                "the scratch directory cannot be the filesystem root".into(),
            ));
        }
        Ok(())
    }
}

/// A command ready to start: program, arguments, the complete environment, working directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    pub program: OsString,
    pub args: Vec<OsString>,
    /// The whole environment; nothing is inherited.
    pub env: Vec<(String, String)>,
    pub cwd: PathBuf,
    pub kind: SandboxKind,
    /// Set when the caller asked for a sandbox and did not get one.
    pub warning: Option<String>,
}

impl Launch {
    /// A `Command` with a cleared environment. File descriptors above 2 (the result fd) are
    /// inherited as usual.
    pub fn to_command(&self) -> Command {
        let mut cmd = Command::new(&self.program);
        cmd.args(&self.args)
            .env_clear()
            .envs(self.env.iter().map(|(k, v)| (k, v)))
            .current_dir(&self.cwd);
        cmd
    }
}

/// The environment inside the sandbox: a short allowlist, never the caller's own. Secrets in
/// `AWS_*`, `GITHUB_TOKEN`, `SSH_AUTH_SOCK`, and the like are dropped; `extra` entries (such as
/// `PYTHONPATH`) are added and win over the defaults.
pub fn sandbox_env(policy: &SandboxPolicy, extra: &[(String, String)]) -> Vec<(String, String)> {
    let scratch = policy.scratch_dir.to_string_lossy().into_owned();
    let mut env: Vec<(String, String)> = vec![
        ("PATH".into(), "/usr/bin:/bin".into()),
        ("HOME".into(), scratch.clone()),
        ("TMPDIR".into(), scratch),
        ("PYTHONHASHSEED".into(), "0".into()),
        ("PYTHONDONTWRITEBYTECODE".into(), "1".into()),
        ("PYTHONNOUSERSITE".into(), "1".into()),
    ];
    for (key, value) in extra {
        match env.iter_mut().find(|(k, _)| k == key) {
            Some(slot) => slot.1 = value.clone(),
            None => env.push((key.clone(), value.clone())),
        }
    }
    env
}

// ---------------------------------------------------------------------------------------------
// macOS: Seatbelt

/// A string literal in the Seatbelt profile language.
fn sbpl_string(path: &Path) -> String {
    let text = path.to_string_lossy();
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The Seatbelt profile for `policy`. Later rules win, so the order is deliberate: deny
/// broadly, then allow the scratch dir for writes and `read_dirs` for reads.
///
/// Besides files and sockets the profile limits what the process can do to other processes:
/// it may start only the programs in `exec_allow` (the interpreter and its own prefix), signal
/// only itself and its own process group, and read process information only about itself. It may
/// fork, because the runtimes start one subject process; Seatbelt cannot count forks.
///
/// What no Seatbelt rule stops (checked with `process-info*`, `sysctl-read`, and
/// `mach-priv-task-port` denials): reading another process's arguments and environment of the
/// same user with `sysctl(KERN_PROCARGS2)`.
pub fn macos_profile(policy: &SandboxPolicy) -> String {
    let scratch = sbpl_string(&policy.scratch_dir);
    let mut p = String::new();
    p.push_str("(version 1)\n");
    p.push_str("(allow default)\n");
    // No sockets of any kind: TCP, UDP, and Unix sockets such as the SSH agent's.
    p.push_str("(deny network*)\n");
    // No Mach services: no keychain daemon, no pasteboard.
    p.push_str("(deny mach-lookup)\n");
    p.push_str("(deny process-exec*)\n");
    for path in &policy.exec_allow {
        let kind = if path.is_dir() { "subpath" } else { "literal" };
        p.push_str(&format!(
            "(allow process-exec* ({kind} {}))\n",
            sbpl_string(path)
        ));
    }
    p.push_str("(deny signal)\n");
    p.push_str("(allow signal (target self) (target pgrp))\n");
    p.push_str("(deny process-info* (target others))\n");
    p.push_str("(deny file-write*)\n");
    p.push_str(&format!(
        "(allow file-write* (subpath {scratch}) (literal \"/dev/null\") (literal \"/dev/dtracehelper\"))\n"
    ));
    if let Some(home) = &policy.home_dir {
        // Contents only: `stat` still works, so path resolution is unaffected.
        p.push_str(&format!(
            "(deny file-read-data (subpath {}))\n",
            sbpl_string(home)
        ));
        p.push_str(&format!("(allow file-read-data (subpath {scratch}))\n"));
        for dir in &policy.read_dirs {
            p.push_str(&format!(
                "(allow file-read-data (subpath {}))\n",
                sbpl_string(dir)
            ));
        }
    }
    p
}

/// `sandbox-exec -p <profile> -- <inner...>`.
pub fn macos_launch(
    policy: &SandboxPolicy,
    inner: &[OsString],
    cwd: &Path,
    extra_env: &[(String, String)],
) -> Result<Launch, SandboxError> {
    check_inner(policy, inner)?;
    // The command itself, and the file it resolves to, must be executable or nothing starts.
    let mut policy = policy.clone();
    let program = PathBuf::from(&inner[0]);
    for candidate in [
        program.clone(),
        std::fs::canonicalize(&program).unwrap_or(program),
    ] {
        if candidate.is_absolute() && !policy.exec_allow.contains(&candidate) {
            policy.exec_allow.push(candidate);
        }
    }
    let mut args: Vec<OsString> = vec!["-p".into(), macos_profile(&policy).into(), "--".into()];
    args.extend(inner.iter().cloned());
    Ok(Launch {
        program: "sandbox-exec".into(),
        args,
        env: sandbox_env(&policy, extra_env),
        cwd: cwd.to_path_buf(),
        kind: SandboxKind::Seatbelt,
        warning: None,
    })
}

// ---------------------------------------------------------------------------------------------
// Linux: bubblewrap

/// Arguments for `bwrap`, up to and including the `--` before the program.
///
/// Mount order matters: tmpfs masks come first, then the bind mounts that punch holes in them.
pub fn linux_bwrap_args(
    policy: &SandboxPolicy,
    cwd: &Path,
    env: &[(String, String)],
) -> Vec<OsString> {
    let mut a: Vec<OsString> = Vec::new();
    let mut push = |items: &[&str]| a.extend(items.iter().map(OsString::from));
    push(&[
        "--die-with-parent",
        "--new-session",
        "--unshare-all",
        "--cap-drop",
        "ALL",
    ]);
    push(&["--ro-bind", "/", "/"]);
    push(&["--dev", "/dev", "--proc", "/proc"]);
    // Scratch masks: /tmp and /run hold agent sockets and other users' temp files.
    push(&["--tmpfs", "/tmp", "--tmpfs", "/run"]);
    if let Some(home) = &policy.home_dir {
        a.push("--tmpfs".into());
        a.push(home.into());
    }
    for dir in &policy.read_dirs {
        a.push("--ro-bind-try".into());
        a.push(dir.into());
        a.push(dir.into());
    }
    a.push("--bind".into());
    a.push((&policy.scratch_dir).into());
    a.push((&policy.scratch_dir).into());
    a.push("--clearenv".into());
    for (key, value) in env {
        a.push("--setenv".into());
        a.push(key.into());
        a.push(value.into());
    }
    a.push("--chdir".into());
    a.push(cwd.into());
    a.push("--".into());
    a
}

/// `bwrap <args> -- <inner...>`.
pub fn linux_launch(
    policy: &SandboxPolicy,
    inner: &[OsString],
    cwd: &Path,
    extra_env: &[(String, String)],
) -> Result<Launch, SandboxError> {
    check_inner(policy, inner)?;
    let env = sandbox_env(policy, extra_env);
    let mut args = linux_bwrap_args(policy, cwd, &env);
    args.extend(inner.iter().cloned());
    Ok(Launch {
        program: "bwrap".into(),
        args,
        // bwrap itself only needs PATH to find the program; the sandboxed environment is set by
        // --clearenv/--setenv above.
        env: vec![("PATH".into(), "/usr/bin:/bin".into())],
        cwd: cwd.to_path_buf(),
        kind: SandboxKind::Bubblewrap,
        warning: None,
    })
}

// ---------------------------------------------------------------------------------------------
// Node

/// Node permission-model flags: read access to `read_dirs` and the scratch dir only, plus worker
/// threads (the runtime needs one). Writes, child processes, native addons, WASI, and (where this
/// Node has the flag) network stay denied because the corresponding `--allow-*` flags are absent.
///
/// This is defense in depth next to the OS sandbox, not a replacement: Node versions whose
/// `node --help` lacks `--allow-net` do not restrict network under `--permission`. Paths must
/// be canonical (see [`SandboxPolicy::canonicalized`]).
pub fn node_permission_flags(policy: &SandboxPolicy) -> Vec<String> {
    // `--allow-worker`: the Node runtime runs the implementation in a worker thread. Node warns that
    // this flag can invalidate the permission model, so the OS sandbox stays the boundary.
    // `--allow-child-process`: the runtime starts the subject process that runs the implementation.
    // The OS sandbox then limits what can be executed to the node binary.
    let mut flags = vec![
        "--permission".to_string(),
        "--allow-worker".to_string(),
        "--allow-child-process".to_string(),
    ];
    for dir in std::iter::once(&policy.scratch_dir).chain(policy.read_dirs.iter()) {
        flags.push(format!("--allow-fs-read={}", dir.display()));
    }
    flags
}

/// `[node, --permission, --allow-fs-read=..., args...]`. `node_exe` must be the real binary, not
/// a version-manager shim: resolve it outside the sandbox with `node -p process.execPath`.
pub fn node_command(policy: &SandboxPolicy, node_exe: &Path, args: &[OsString]) -> Vec<OsString> {
    let mut cmd: Vec<OsString> = vec![node_exe.into()];
    cmd.extend(
        node_permission_flags(policy)
            .into_iter()
            .map(OsString::from),
    );
    cmd.extend(args.iter().cloned());
    cmd
}

// ---------------------------------------------------------------------------------------------
// Python interpreter probe

/// Run `<python> -c PYTHON_PROBE` and feed stdout to [`parse_python_probe`].
///
/// Run the probe INSIDE the sandbox: a project-controlled interpreter (a `.venv` the agent can
/// edit) executes its startup code when it starts. Give the sandbox read access to the
/// interpreter's prefix and the base interpreter it was built from (`pyvenv.cfg`).
///
/// Creating the environment is what must happen OUTSIDE the sandbox, because `uv` needs the
/// network and cache writes. `uv run --with hypothesis==X python -c ...` does NOT work for
/// that: the environment it builds is deleted when `uv` exits, so the printed `sys.executable`
/// no longer exists. Build a persistent environment (`uv venv <dir>`, then
/// `uv pip install --python <dir>/bin/python hypothesis==<pin>`) and probe `<dir>/bin/python`.
pub const PYTHON_PROBE: &str = "import json, site, sys, sysconfig\n\
paths = sysconfig.get_paths()\n\
try: import importlib.metadata as md; hyp = md.version('hypothesis')\n\
except Exception: hyp = None\n\
print(json.dumps({'executable': sys.executable, 'prefix': sys.prefix, 'base_prefix': sys.base_prefix, \
'version': list(sys.version_info[:3]), 'hypothesis': hyp, \
'dirs': [paths.get(k) for k in ('stdlib', 'platstdlib', 'purelib', 'platlib')] + site.getsitepackages()}))";

/// What the probe reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PythonEnv {
    /// Absolute interpreter path to launch.
    pub executable: PathBuf,
    /// Directories the interpreter must read: prefix, base prefix, stdlib, site-packages.
    /// Deduplicated; add these to [`SandboxPolicy::read_dirs`].
    pub read_dirs: Vec<PathBuf>,
    /// `(major, minor, micro)` of the interpreter.
    pub version: (u32, u32, u32),
    /// Installed Hypothesis version, if any.
    pub hypothesis: Option<String>,
}

pub fn parse_python_probe(stdout: &str) -> Result<PythonEnv, SandboxError> {
    let value: serde_json::Value = serde_json::from_str(stdout.trim())
        .map_err(|e| policy_error(format!("the interpreter probe did not print JSON: {e}")))?;
    let text = |key: &str| value.get(key).and_then(|v| v.as_str()).map(PathBuf::from);
    let executable = text("executable")
        .filter(|p| p.is_absolute())
        .ok_or_else(|| policy_error("the interpreter probe has no absolute `executable`".into()))?;
    let mut dirs: Vec<PathBuf> = Vec::new();
    let listed = value
        .get("dirs")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str())
        .map(PathBuf::from);
    for dir in [text("prefix"), text("base_prefix")]
        .into_iter()
        .flatten()
        .chain(listed)
    {
        if dir.is_absolute() && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    let version = value
        .get("version")
        .and_then(|v| v.as_array())
        .map(|a| {
            let n = |i: usize| a.get(i).and_then(|v| v.as_u64()).unwrap_or(0) as u32;
            (n(0), n(1), n(2))
        })
        .unwrap_or((0, 0, 0));
    let hypothesis = value
        .get("hypothesis")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    Ok(PythonEnv {
        executable,
        read_dirs: dirs,
        version,
        hypothesis,
    })
}

// ---------------------------------------------------------------------------------------------
// Choosing and building the launch

/// True when `name` is an executable file in a `PATH` directory.
pub fn tool_on_path(name: &str) -> bool {
    std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).any(|dir| dir.join(name).is_file()))
        .unwrap_or(false)
}

fn check_inner(policy: &SandboxPolicy, inner: &[OsString]) -> Result<(), SandboxError> {
    if inner.is_empty() {
        return Err(policy_error("no command to run".into()));
    }
    policy.validate()
}

/// Wrap `inner` (program followed by its arguments) for `platform`.
///
/// `tool_available` answers whether a sandbox executable exists; pass [`tool_on_path`] in
/// production. With [`SandboxMode::Required`] a missing tool is `E_SANDBOX_REQUIRED`; with
/// [`SandboxMode::IfAvailable`] the command runs unwrapped and [`Launch::warning`] says so.
pub fn plan_launch(
    mode: SandboxMode,
    platform: Platform,
    tool_available: &dyn Fn(&str) -> bool,
    policy: &SandboxPolicy,
    inner: &[OsString],
    cwd: &Path,
    extra_env: &[(String, String)],
) -> Result<Launch, SandboxError> {
    check_inner(policy, inner)?;
    let unsandboxed = |warning: Option<String>| Launch {
        program: inner[0].clone(),
        args: inner[1..].to_vec(),
        env: sandbox_env(policy, extra_env),
        cwd: cwd.to_path_buf(),
        kind: SandboxKind::None,
        warning,
    };
    if mode == SandboxMode::Off {
        return Ok(unsandboxed(Some("sandbox disabled by the caller".into())));
    }
    let available = platform.tool().is_some_and(tool_available);
    if !available {
        let reason = match platform.tool() {
            Some(tool) => format!("`{tool}` was not found on PATH"),
            None => "this platform has no supported sandbox".to_string(),
        };
        return match mode {
            SandboxMode::Required => Err(SandboxError {
                code: "E_SANDBOX_REQUIRED",
                message: format!("a sandbox is required but {reason}"),
            }),
            _ => Ok(unsandboxed(Some(format!(
                "running the implementation without a sandbox: {reason}"
            )))),
        };
    }
    match platform {
        Platform::MacOs => macos_launch(policy, inner, cwd, extra_env),
        Platform::Linux => linux_launch(policy, inner, cwd, extra_env),
        Platform::Other => unreachable!("Platform::Other has no tool"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy() -> SandboxPolicy {
        SandboxPolicy {
            scratch_dir: "/private/tmp/writ-scratch".into(),
            read_dirs: vec!["/work/project".into(), "/opt/venv".into()],
            home_dir: Some("/home/dev".into()),
            exec_allow: vec!["/opt/venv/bin/python".into()],
        }
    }

    fn os(items: &[&str]) -> Vec<OsString> {
        items.iter().map(OsString::from).collect()
    }

    fn strings(args: &[OsString]) -> Vec<String> {
        args.iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn seatbelt_profile_denies_then_allows_in_order() {
        let p = macos_profile(&policy());
        let lines: Vec<&str> = p.lines().collect();
        assert_eq!(
            lines,
            [
                "(version 1)",
                "(allow default)",
                "(deny network*)",
                "(deny mach-lookup)",
                "(deny process-exec*)",
                "(allow process-exec* (literal \"/opt/venv/bin/python\"))",
                "(deny signal)",
                "(allow signal (target self) (target pgrp))",
                "(deny process-info* (target others))",
                "(deny file-write*)",
                "(allow file-write* (subpath \"/private/tmp/writ-scratch\") (literal \"/dev/null\") (literal \"/dev/dtracehelper\"))",
                "(deny file-read-data (subpath \"/home/dev\"))",
                "(allow file-read-data (subpath \"/private/tmp/writ-scratch\"))",
                "(allow file-read-data (subpath \"/work/project\"))",
                "(allow file-read-data (subpath \"/opt/venv\"))",
            ]
        );
    }

    #[test]
    fn seatbelt_profile_escapes_quotes_in_paths() {
        let mut pol = policy();
        pol.read_dirs = vec!["/work/we\"ird\\dir".into()];
        let p = macos_profile(&pol);
        assert!(p.contains("(subpath \"/work/we\\\"ird\\\\dir\")"), "{p}");
    }

    #[test]
    fn seatbelt_launch_shape() {
        let l = macos_launch(
            &policy(),
            &os(&["/venv/bin/python", "-m", "writ_runtime"]),
            Path::new("/work/project"),
            &[],
        )
        .unwrap();
        assert_eq!(l.program, "sandbox-exec");
        let args = strings(&l.args);
        assert_eq!(args[0], "-p");
        assert!(args[1].starts_with("(version 1)"));
        assert_eq!(&args[2..], ["--", "/venv/bin/python", "-m", "writ_runtime"]);
        assert_eq!(l.kind, SandboxKind::Seatbelt);
    }

    #[test]
    fn bwrap_args_mask_before_binding_and_drop_everything() {
        let env = sandbox_env(&policy(), &[]);
        let args = strings(&linux_bwrap_args(
            &policy(),
            Path::new("/work/project"),
            &env,
        ));
        let joined = args.join(" ");
        for flag in [
            "--unshare-all",
            "--die-with-parent",
            "--new-session",
            "--clearenv",
            "--cap-drop ALL",
        ] {
            assert!(joined.contains(flag), "missing {flag}: {joined}");
        }
        assert!(joined.contains("--ro-bind / /"));
        let pos = |needle: &str| {
            joined
                .find(needle)
                .unwrap_or_else(|| panic!("missing {needle}: {joined}"))
        };
        assert!(pos("--tmpfs /tmp") < pos("--bind /private/tmp/writ-scratch"));
        assert!(pos("--tmpfs /run") < pos("--ro-bind-try /work/project"));
        assert!(pos("--tmpfs /home/dev") < pos("--ro-bind-try /work/project /work/project"));
        assert!(
            pos("--ro-bind-try /opt/venv /opt/venv")
                < pos("--bind /private/tmp/writ-scratch /private/tmp/writ-scratch")
        );
        assert!(joined.contains("--setenv HOME /private/tmp/writ-scratch"));
        assert!(joined.contains("--setenv PYTHONHASHSEED 0"));
        assert!(joined.ends_with("--chdir /work/project --"), "{joined}");
        assert!(!joined.contains("--share-net"));
        assert!(!joined.contains("--bind / "), "root must stay read-only");
    }

    #[test]
    fn bwrap_launch_appends_the_inner_command() {
        let l = linux_launch(
            &policy(),
            &os(&["/venv/bin/python", "-m", "writ_runtime"]),
            Path::new("/work/project"),
            &[],
        )
        .unwrap();
        assert_eq!(l.program, "bwrap");
        let args = strings(&l.args);
        assert_eq!(
            &args[args.len() - 3..],
            ["/venv/bin/python", "-m", "writ_runtime"]
        );
        assert_eq!(args[args.len() - 4], "--");
        assert_eq!(l.env, [("PATH".to_string(), "/usr/bin:/bin".to_string())]);
    }

    #[test]
    fn node_flags_allow_reads_only() {
        let flags = node_permission_flags(&policy());
        assert_eq!(
            flags,
            [
                "--permission",
                "--allow-worker",
                "--allow-child-process",
                "--allow-fs-read=/private/tmp/writ-scratch",
                "--allow-fs-read=/work/project",
                "--allow-fs-read=/opt/venv",
            ]
        );
        assert!(flags.iter().all(|f| !f.starts_with("--allow-fs-write")
            && f != "--allow-net"
            && f != "--allow-addons"));
        let cmd = strings(&node_command(
            &policy(),
            Path::new("/n/bin/node"),
            &os(&["cli.mjs", "verify"]),
        ));
        assert_eq!(cmd[0], "/n/bin/node");
        assert_eq!(&cmd[cmd.len() - 2..], ["cli.mjs", "verify"]);
    }

    #[test]
    fn env_is_an_allowlist_and_extra_wins() {
        let env = sandbox_env(
            &policy(),
            &[
                ("PYTHONPATH".into(), "/rt".into()),
                ("PATH".into(), "/venv/bin:/usr/bin".into()),
            ],
        );
        let get = |k: &str| {
            env.iter()
                .find(|(key, _)| key == k)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(get("PYTHONPATH"), Some("/rt"));
        assert_eq!(get("PATH"), Some("/venv/bin:/usr/bin"));
        assert_eq!(get("HOME"), Some("/private/tmp/writ-scratch"));
        assert_eq!(get("TMPDIR"), Some("/private/tmp/writ-scratch"));
        assert_eq!(get("PYTHONHASHSEED"), Some("0"));
        assert_eq!(get("SSH_AUTH_SOCK"), None);
        assert_eq!(get("AWS_SECRET_ACCESS_KEY"), None);
    }

    #[test]
    fn python_probe_is_parsed_and_deduplicated() {
        let out = r#"{"executable": "/v/bin/python", "prefix": "/v", "base_prefix": "/base",
            "version": [3, 13, 2], "hypothesis": "6.170.27",
            "dirs": ["/base/lib/python3.13", "/base/lib/python3.13", "/v/lib/python3.13/site-packages", null, "relative"]}"#;
        let env = parse_python_probe(out).unwrap();
        assert_eq!(env.version, (3, 13, 2));
        assert_eq!(env.hypothesis.as_deref(), Some("6.170.27"));
        assert_eq!(env.executable, Path::new("/v/bin/python"));
        assert_eq!(
            env.read_dirs,
            [
                PathBuf::from("/v"),
                PathBuf::from("/base"),
                PathBuf::from("/base/lib/python3.13"),
                PathBuf::from("/v/lib/python3.13/site-packages")
            ]
        );
        assert!(parse_python_probe("not json").is_err());
        assert!(parse_python_probe(r#"{"executable": "python"}"#).is_err());
    }

    #[test]
    fn python_probe_snippet_runs_and_parses() {
        let Some(python) = ["python3", "python"].into_iter().find(|p| tool_on_path(p)) else {
            eprintln!("no python on PATH; skipping");
            return;
        };
        let out = Command::new(python)
            .args(["-c", PYTHON_PROBE])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let env = parse_python_probe(&String::from_utf8_lossy(&out.stdout)).unwrap();
        assert!(env.executable.is_absolute());
        assert!(!env.read_dirs.is_empty());
        assert!(env.read_dirs.iter().all(|d| d.is_absolute()));
    }

    #[test]
    fn policy_validation() {
        assert!(policy().validate().is_ok());
        let mut bad = policy();
        bad.read_dirs.push("relative/dir".into());
        assert_eq!(bad.validate().unwrap_err().code, "E_SANDBOX_POLICY");
        let mut root = policy();
        root.scratch_dir = "/".into();
        assert!(root.validate().is_err());
        let mut ctl = policy();
        ctl.read_dirs.push("/a\nb".into());
        assert!(ctl.validate().is_err());
        assert!(macos_launch(&policy(), &[], Path::new("/"), &[]).is_err());
    }

    #[test]
    fn plan_launch_modes() {
        let inner = os(&["/venv/bin/python", "-m", "writ_runtime"]);
        let cwd = Path::new("/work/project");
        let have = |_: &str| true;
        let none = |_: &str| false;

        let mac = plan_launch(
            SandboxMode::Required,
            Platform::MacOs,
            &have,
            &policy(),
            &inner,
            cwd,
            &[],
        )
        .unwrap();
        assert_eq!(mac.kind, SandboxKind::Seatbelt);
        let linux = plan_launch(
            SandboxMode::Required,
            Platform::Linux,
            &have,
            &policy(),
            &inner,
            cwd,
            &[],
        )
        .unwrap();
        assert_eq!(linux.kind, SandboxKind::Bubblewrap);

        let err = plan_launch(
            SandboxMode::Required,
            Platform::Linux,
            &none,
            &policy(),
            &inner,
            cwd,
            &[],
        )
        .unwrap_err();
        assert_eq!(err.code, "E_SANDBOX_REQUIRED");
        let err = plan_launch(
            SandboxMode::Required,
            Platform::Other,
            &have,
            &policy(),
            &inner,
            cwd,
            &[],
        )
        .unwrap_err();
        assert_eq!(err.code, "E_SANDBOX_REQUIRED");

        let soft = plan_launch(
            SandboxMode::IfAvailable,
            Platform::Linux,
            &none,
            &policy(),
            &inner,
            cwd,
            &[],
        )
        .unwrap();
        assert_eq!(soft.kind, SandboxKind::None);
        assert_eq!(soft.program, "/venv/bin/python");
        assert!(soft.warning.unwrap().contains("bwrap"));

        let off = plan_launch(
            SandboxMode::Off,
            Platform::MacOs,
            &have,
            &policy(),
            &inner,
            cwd,
            &[],
        )
        .unwrap();
        assert_eq!(off.kind, SandboxKind::None);
        assert!(off.warning.is_some());
    }

    #[cfg(target_os = "macos")]
    mod seatbelt_smoke {
        use super::*;
        use crate::util::TempDir;
        use std::fs;
        use std::net::TcpListener;
        use std::process::Stdio;

        struct Fixture {
            _home: TempDir,
            _scratch: TempDir,
            policy: SandboxPolicy,
            home: PathBuf,
            scratch: PathBuf,
        }

        fn fixture() -> Fixture {
            let home = TempDir::new("writ-sbx-home").unwrap();
            let scratch = TempDir::new("writ-sbx-scratch").unwrap();
            fs::create_dir_all(home.path().join("project")).unwrap();
            fs::write(home.path().join("project/ok.txt"), "project").unwrap();
            fs::write(home.path().join("secret.txt"), "secret").unwrap();
            let policy = SandboxPolicy {
                scratch_dir: scratch.path().to_path_buf(),
                read_dirs: vec![home.path().join("project")],
                home_dir: Some(home.path().to_path_buf()),
                // macOS `/bin/sh` starts `/bin/bash` as its variant.
                exec_allow: vec![PathBuf::from("/bin/bash"), PathBuf::from("/bin/cat")],
            }
            .canonicalized();
            let (h, s) = (policy.home_dir.clone().unwrap(), policy.scratch_dir.clone());
            Fixture {
                _home: home,
                _scratch: scratch,
                policy,
                home: h,
                scratch: s,
            }
        }

        fn run(f: &Fixture, script: &str) -> std::process::Output {
            let inner = os(&["/bin/sh", "-c", script]);
            let launch = macos_launch(&f.policy, &inner, &f.scratch, &[]).unwrap();
            let mut cmd = launch.to_command();
            cmd.env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
            cmd.stdin(Stdio::null())
                .output()
                .expect("sandbox-exec must run on macOS")
        }

        #[test]
        fn writes_only_inside_scratch() {
            let f = fixture();
            let out = run(&f, &format!("echo x > '{}/outside.txt'", f.home.display()));
            assert!(!out.status.success());
            assert!(!f.home.join("outside.txt").exists());
            let out = run(
                &f,
                &format!("echo x > '{}/inside.txt'", f.scratch.display()),
            );
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert_eq!(
                fs::read_to_string(f.scratch.join("inside.txt")).unwrap(),
                "x\n"
            );
        }

        #[test]
        fn home_is_hidden_except_read_dirs() {
            let f = fixture();
            let secret = run(&f, &format!("cat '{}/secret.txt'", f.home.display()));
            assert!(!secret.status.success());
            assert!(!String::from_utf8_lossy(&secret.stdout).contains("secret"));
            let ok = run(&f, &format!("cat '{}/project/ok.txt'", f.home.display()));
            assert_eq!(String::from_utf8_lossy(&ok.stdout), "project");
        }

        #[test]
        fn network_is_denied() {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let f = fixture();
            let control = Command::new("/usr/bin/nc")
                .args(["-z", "-w", "2", "127.0.0.1", &port.to_string()])
                .status()
                .unwrap();
            assert!(
                control.success(),
                "control connection must work outside the sandbox"
            );
            let out = run(&f, &format!("/usr/bin/nc -z -w 2 127.0.0.1 {port}"));
            assert!(
                !out.status.success(),
                "sandboxed process reached the network"
            );
        }

        #[test]
        fn only_the_started_program_and_exec_allow_may_run() {
            let mut f = fixture();
            let out = run(&f, "/usr/bin/true; echo status=$?");
            let text = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            assert!(
                !text.contains("status=0"),
                "exec of /usr/bin/true was allowed: {text}"
            );
            // Allowed once it is on the list.
            f.policy.exec_allow.push(PathBuf::from("/usr/bin/true"));
            let out = run(&f, "/usr/bin/true; echo status=$?");
            assert!(String::from_utf8_lossy(&out.stdout).contains("status=0"));
        }

        #[test]
        fn signals_reach_only_the_sandboxed_process_group() {
            use std::os::unix::process::CommandExt;
            let f = fixture();
            let mut victim = Command::new("/bin/sleep")
                .arg("60")
                .process_group(0)
                .spawn()
                .unwrap();
            let out = run(&f, &format!("kill -TERM {}; echo status=$?", victim.id()));
            let text = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            assert!(!text.contains("status=0"), "signal was delivered: {text}");
            std::thread::sleep(std::time::Duration::from_millis(100));
            assert!(
                victim.try_wait().unwrap().is_none(),
                "the outside process died"
            );
            victim.kill().unwrap();
            let _ = victim.wait();
        }

        #[test]
        fn environment_is_not_inherited() {
            let f = fixture();
            let inner = os(&["/usr/bin/env"]);
            let launch = macos_launch(&f.policy, &inner, &f.scratch, &[]).unwrap();
            let out = launch.to_command().stdin(Stdio::null()).output().unwrap();
            let text = String::from_utf8_lossy(&out.stdout);
            // The test harness's own environment (CARGO_*, USER, ...) must not leak through.
            assert!(!text.contains("CARGO"), "{text}");
            assert!(!text.contains("USER="), "{text}");
            assert!(text.contains("PYTHONHASHSEED=0"), "{text}");
        }
    }
}
