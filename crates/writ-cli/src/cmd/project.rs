//! Helpers shared by the orchestration commands: runtime discovery, interpreter resolution,
//! sandboxed launch, and the result channel.
//!
//! A runtime run looks like this:
//!
//! 1. The contract IR goes to a file in a private scratch directory.
//! 2. The runtime starts inside the OS sandbox (`writ_seal::sandbox`) with a cleared environment,
//!    `PYTHONHASHSEED=0`, and one extra inherited descriptor: the write end of a private pipe.
//! 3. The runtime writes one `{"nonce", "report"}` line to that descriptor. Output on stdout or
//!    stderr is never read as a report; a line with the wrong nonce is rejected.
//! 4. Whatever happens, the whole process group is killed when the run ends.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value;
use writ_check::{Config, Project};
use writ_seal::sandbox::{
    Launch, PYTHON_PROBE, Platform, PythonEnv, SandboxKind, SandboxMode, SandboxPolicy,
    node_command, parse_python_probe, plan_launch, tool_on_path,
};
use writ_syntax::ast::BindLang;
use writ_syntax::diag::{Diagnostic, nearest};

use super::Ctx;
use super::check;

/// Version recorded in reports and `writ.lock`.
pub const WRIT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Node 26 added `--allow-net` and is what the Node runtime requires.
const MIN_NODE_MAJOR: u32 = 26;
/// The Python runtime needs 3.11 or newer.
const MIN_PYTHON: (u32, u32) = (3, 11);
/// Used when `<runtimes>/python/pyproject.toml` cannot be read.
const FALLBACK_HYPOTHESIS_PIN: &str = "6.170.27";

// ---------------------------------------------------------------------------------------------
// Options shared by verify, lint, and gaps

#[derive(clap::Args, Clone, Debug, Default)]
pub struct RuntimeArgs {
    /// Directory holding the `python/` and `node/` runtimes (default: `$WRIT_RUNTIME_DIR`, then
    /// the runtimes shipped next to this binary or, in debug builds, in the source tree).
    #[arg(long, value_name = "DIR")]
    pub runtime_dir: Option<PathBuf>,
    /// Run the implementation without the OS sandbox. Refused with `--ci`.
    #[arg(long)]
    pub no_sandbox: bool,
    /// Wall-clock limit for one runtime process.
    #[arg(long, default_value_t = 600, value_name = "SECS")]
    pub max_seconds: u64,
}

// ---------------------------------------------------------------------------------------------
// Languages

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Lang {
    Python,
    Typescript,
}

impl Lang {
    pub fn as_str(self) -> &'static str {
        match self {
            Lang::Python => "python",
            Lang::Typescript => "typescript",
        }
    }

    pub fn from_bind(lang: BindLang) -> Option<Lang> {
        match lang {
            BindLang::Python => Some(Lang::Python),
            BindLang::Typescript => Some(Lang::Typescript),
            BindLang::Writ => None,
        }
    }

    pub fn parse(text: &str) -> Option<Lang> {
        match text {
            "python" | "py" => Some(Lang::Python),
            "typescript" | "ts" | "javascript" | "js" => Some(Lang::Typescript),
            _ => None,
        }
    }

    pub fn from_extension(path: &Path) -> Option<Lang> {
        match path.extension()?.to_str()? {
            "py" => Some(Lang::Python),
            "ts" | "mts" | "cts" | "js" | "mjs" | "cjs" => Some(Lang::Typescript),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Failures

/// Why a runtime could not produce a report. Maps to one diagnostic.
#[derive(Debug, Clone)]
pub struct RunFailure {
    pub code: &'static str,
    pub message: String,
    pub fix: Option<String>,
}

impl RunFailure {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        RunFailure {
            code,
            message: message.into(),
            fix: None,
        }
    }

    pub fn with_fix(mut self, fix: impl Into<String>) -> Self {
        self.fix = Some(fix.into());
        self
    }

    pub fn to_diagnostic(&self, file: &str) -> Diagnostic {
        let mut d = Diagnostic::global(self.code, file, self.message.clone());
        d.fix = self.fix.clone();
        d
    }
}

impl std::fmt::Display for RunFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

// ---------------------------------------------------------------------------------------------
// Project loading and selection

pub struct Loaded {
    pub config: Config,
    pub project: Project,
    pub diagnostics: Vec<Diagnostic>,
}

/// `writ.toml`, then every contract parsed and checked.
#[allow(clippy::result_large_err)]
pub fn load_project(ctx: &Ctx) -> Result<Loaded, Diagnostic> {
    let config = check::load(ctx, None)?;
    let (project, diagnostics) = writ_check::check_project(&config);
    Ok(Loaded {
        config,
        project,
        diagnostics,
    })
}

/// Which modules, and which functions or laws inside them, a command acts on.
#[derive(Debug, Clone, Default)]
pub struct Selection {
    pub modules: Vec<String>,
    /// Per module, the function and law names to restrict to (empty: all).
    pub only: BTreeMap<String, Vec<String>>,
}

/// Resolve `module|fn...` arguments. A name that is a module selects the module; any other name
/// must be a function or law of some module and restricts that module to it.
#[allow(clippy::result_large_err)]
pub fn select(project: &Project, names: &[String], file: &str) -> Result<Selection, Diagnostic> {
    let modules = project.modules();
    if names.is_empty() {
        return Ok(Selection {
            modules,
            only: BTreeMap::new(),
        });
    }
    let mut chosen: Vec<String> = Vec::new();
    let mut only: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut loose: Vec<&String> = Vec::new();
    for name in names {
        if modules.contains(name) {
            if !chosen.contains(name) {
                chosen.push(name.clone());
            }
        } else {
            loose.push(name);
        }
    }
    for name in loose {
        let owners: Vec<&String> = modules
            .iter()
            .filter(|m| project.functions(m).contains(name) || project.laws(m).contains(name))
            .collect();
        if owners.is_empty() {
            let mut all: Vec<String> = modules.clone();
            for m in &modules {
                all.extend(project.functions(m));
                all.extend(project.laws(m));
            }
            let hint = match nearest(name, all.iter().map(String::as_str)) {
                Some(s) => format!("did you mean `{s}`?"),
                None => format!("modules: {}", modules.join(", ")),
            };
            return Err(Diagnostic::global(
                "E_USE",
                file,
                format!("`{name}` is neither a contract module nor a function or law in one"),
            )
            .with_fix(hint));
        }
        for owner in owners {
            // A module named explicitly keeps all its functions unless a function of it is also named.
            only.entry(owner.clone()).or_default().push(name.clone());
            if !chosen.contains(owner) {
                chosen.push(owner.clone());
            }
        }
    }
    // Explicit modules with no named function stay unrestricted.
    chosen.sort();
    Ok(Selection {
        modules: chosen,
        only,
    })
}

/// A path relative to the project root, `/`-separated; the input when it is outside the root.
pub fn rel_to_root(root: &Path, path: &Path) -> String {
    let strip = |p: &Path, r: &Path| p.strip_prefix(r).ok().map(Path::to_path_buf);
    let rel = strip(path, root).or_else(|| {
        let r = fs::canonicalize(root).ok()?;
        let p = fs::canonicalize(path).ok()?;
        strip(&p, &r)
    });
    match rel {
        Some(r) => r
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/"),
        None => path.display().to_string(),
    }
}

/// A seed for `--ci` runs: random, below 2^53 so every runtime represents it exactly.
pub fn fresh_seed() -> u64 {
    let mut bytes = [0u8; 8];
    let ok = fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .is_ok();
    let raw = if ok {
        u64::from_le_bytes(bytes)
    } else {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        nanos ^ (u64::from(std::process::id()) << 32)
    };
    raw & ((1u64 << 53) - 1)
}

// ---------------------------------------------------------------------------------------------
// Runtime discovery

/// The directory holding `python/` and `node/`.
pub fn find_runtime_dir(explicit: Option<&Path>) -> Result<PathBuf, RunFailure> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(p) = explicit {
        candidates.push(p.to_path_buf());
    } else {
        if let Some(p) = std::env::var_os("WRIT_RUNTIME_DIR").filter(|v| !v.is_empty()) {
            candidates.push(PathBuf::from(p));
        }
        if cfg!(debug_assertions) {
            candidates.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../runtimes"));
        }
        if let Ok(exe) = std::env::current_exe().and_then(fs::canonicalize)
            && let Some(dir) = exe.parent()
        {
            candidates.push(dir.join("runtimes"));
            candidates.push(dir.join("../share/writ/runtimes"));
            candidates.push(dir.join("../../share/writ/runtimes"));
        }
    }
    for c in &candidates {
        let has_python = c.join("python/src/writ_runtime").is_dir();
        let has_node = c.join("node/cli.mjs").is_file();
        if has_python || has_node {
            return fs::canonicalize(c)
                .map_err(|e| RunFailure::new("E_RUNTIME_SETUP", format!("{}: {e}", c.display())));
        }
    }
    Err(RunFailure::new(
        "E_RUNTIME_SETUP",
        match explicit {
            Some(p) => format!("{} holds neither python/src/writ_runtime nor node/cli.mjs", p.display()),
            None => "cannot find the writ runtimes (python/ and node/)".to_string(),
        },
    )
    .with_fix("pass --runtime-dir <dir> or set WRIT_RUNTIME_DIR to the directory holding python/ and node/"))
}

/// The Hypothesis version the Python runtime pins, read from its `pyproject.toml`.
pub fn hypothesis_pin(runtime_dir: &Path) -> String {
    let parsed = fs::read_to_string(runtime_dir.join("python/pyproject.toml"))
        .ok()
        .and_then(|t| t.parse::<toml::Table>().ok())
        .and_then(|t| {
            t.get("project")?
                .get("dependencies")?
                .as_array()?
                .iter()
                .filter_map(|v| v.as_str())
                .find_map(|d| d.strip_prefix("hypothesis==").map(str::to_string))
        });
    parsed.unwrap_or_else(|| FALLBACK_HYPOTHESIS_PIN.to_string())
}

/// Where writ keeps things it builds: `$WRIT_CACHE_DIR`, `$XDG_CACHE_HOME/writ`,
/// `~/Library/Caches/writ` (macOS), or `~/.cache/writ`.
pub fn cache_dir() -> PathBuf {
    if let Some(p) = std::env::var_os("WRIT_CACHE_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(p);
    }
    if let Some(p) = std::env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(p).join("writ");
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    if cfg!(target_os = "macos") {
        home.join("Library/Caches/writ")
    } else {
        home.join(".cache/writ")
    }
}

fn which(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    std::env::split_paths(&paths)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

// ---------------------------------------------------------------------------------------------
// Scratch directory

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn unique(prefix: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    format!(
        "{prefix}-{}-{nanos}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

/// A private directory removed on drop.
pub struct Scratch {
    path: PathBuf,
}

impl Scratch {
    pub fn new() -> std::io::Result<Self> {
        let path = fs::canonicalize(std::env::temp_dir())?.join(unique("writ-run"));
        fs::create_dir_all(&path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
        }
        Ok(Scratch { path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

// ---------------------------------------------------------------------------------------------
// Process execution

/// What a sandboxed process left behind.
#[derive(Debug, Default)]
pub struct ProcOutput {
    /// `None` when killed by a signal or by the time limit.
    pub code: Option<i32>,
    pub timed_out: bool,
    pub stdout: String,
    pub stderr: String,
    /// Bytes written to the private result descriptor.
    pub result: Vec<u8>,
}

const TAIL: usize = 8 * 1024;
const MAX_RESULT: u64 = 256 * 1024 * 1024;

unsafe extern "C" {
    fn fcntl(fd: i32, cmd: i32, ...) -> i32;
    fn close(fd: i32) -> i32;
    fn kill(pid: i32, sig: i32) -> i32;
}

const F_GETFD: i32 = 1;
const F_SETFD: i32 = 2;
const FD_CLOEXEC: i32 = 1;
const SIGKILL: i32 = 9;

fn tail_of(bytes: &[u8]) -> String {
    let start = bytes.len().saturating_sub(TAIL);
    String::from_utf8_lossy(&bytes[start..]).into_owned()
}

/// Start `launch`, hand it the write end of a private pipe, enforce a wall-clock limit, and
/// collect what it printed. The process group is killed on every path out.
pub fn run_process(launch: &Launch, limit: Duration) -> Result<ProcOutput, RunFailure> {
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;

    let (mut reader, writer) = std::io::pipe()
        .map_err(|e| RunFailure::new("E_RUNTIME", format!("cannot create the result pipe: {e}")))?;
    let writer = std::sync::Arc::new(writer);
    let result_fd = writer.as_raw_fd();

    // The runtime is told the descriptor number as an argument equal to `RESULT_FD_PLACEHOLDER`.
    let mut launch = launch.clone();
    for arg in &mut launch.args {
        if arg == RESULT_FD_PLACEHOLDER {
            *arg = result_fd.to_string().into();
        }
    }
    let mut cmd = launch.to_command();
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    // SAFETY: the closure runs between fork and exec and calls only async-signal-safe functions
    // (`fcntl`, `close`). It keeps the result descriptor open across exec and closes every other
    // descriptor above 2 that was inherited without CLOEXEC, so nothing the caller left open
    // (sockets, agent connections) reaches the implementation.
    unsafe {
        cmd.pre_exec(move || {
            let flags = fcntl(result_fd, F_GETFD);
            if flags >= 0 {
                fcntl(result_fd, F_SETFD, flags & !FD_CLOEXEC);
            }
            for fd in 3..256 {
                if fd == result_fd {
                    continue;
                }
                let f = fcntl(fd, F_GETFD);
                if f >= 0 && f & FD_CLOEXEC == 0 {
                    close(fd);
                }
            }
            Ok(())
        });
    }
    let mut child = cmd.spawn().map_err(|e| {
        RunFailure::new(
            "E_RUNTIME",
            format!("cannot start `{}`: {e}", launch.program.to_string_lossy()),
        )
    })?;
    drop(writer);

    let pgid = child.id() as i32;
    let take = |stream: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut s) = stream {
                let _ = s.by_ref().take(MAX_RESULT).read_to_end(&mut buf);
            }
            buf
        })
    };
    let out_thread = take(
        child
            .stdout
            .take()
            .map(|s| Box::new(s) as Box<dyn Read + Send>),
    );
    let err_thread = take(
        child
            .stderr
            .take()
            .map(|s| Box::new(s) as Box<dyn Read + Send>),
    );
    let result_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = reader.by_ref().take(MAX_RESULT).read_to_end(&mut buf);
        buf
    });

    let started = Instant::now();
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {}
            Err(_) => break None,
        }
        if started.elapsed() > limit {
            timed_out = true;
            let _ = child.kill();
            break child.wait().ok();
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    // The runtime is gone; anything it started goes too, which also closes the pipes.
    // SAFETY: plain syscall on a process group id this function created.
    unsafe {
        kill(-pgid, SIGKILL);
    }
    let out = ProcOutput {
        code: status.and_then(|s| s.code()),
        timed_out,
        stdout: tail_of(&out_thread.join().unwrap_or_default()),
        stderr: tail_of(&err_thread.join().unwrap_or_default()),
        result: result_thread.join().unwrap_or_default(),
    };
    Ok(out)
}

/// Stands for the result descriptor number in a command line until the pipe exists.
pub const RESULT_FD_PLACEHOLDER: &str = "__WRIT_RESULT_FD__";

// ---------------------------------------------------------------------------------------------
// The launcher

/// Everything needed to run a runtime for one project.
pub struct Launcher {
    pub runtime_dir: PathBuf,
    pub root: PathBuf,
    pub mode: SandboxMode,
    pub limit: Duration,
    scratch: Scratch,
    python: Option<PythonEnv>,
    node: Option<PathBuf>,
    /// Setup messages and sandbox warnings for the caller to show.
    pub notes: Vec<String>,
    python_request: Option<String>,
    pin: String,
}

#[derive(Debug, Clone, Default)]
pub struct RunFlags {
    /// Absolute path of an implementation file overriding the contract's bind.
    pub impl_path: Option<PathBuf>,
    pub seed: u64,
    pub cases: u32,
    pub timeout_ms: u32,
    pub only: Vec<String>,
    pub max_per_fn: Option<u32>,
}

impl Launcher {
    pub fn new(args: &RuntimeArgs, config: &Config, ci: bool) -> Result<Launcher, RunFailure> {
        let runtime_dir = find_runtime_dir(args.runtime_dir.as_deref())?;
        let mode = if args.no_sandbox {
            if ci {
                return Err(RunFailure::new(
                    "E_SANDBOX_REQUIRED",
                    "--no-sandbox cannot be combined with --ci",
                )
                .with_fix("CI must run the implementation in the sandbox"));
            }
            SandboxMode::Off
        } else if ci {
            SandboxMode::Required
        } else {
            SandboxMode::IfAvailable
        };
        if mode == SandboxMode::Required && !Platform::current().tool().is_some_and(tool_on_path) {
            return Err(RunFailure::new(
                "E_SANDBOX_REQUIRED",
                match Platform::current().tool() {
                    Some(tool) => format!("a sandbox is required but `{tool}` was not found on PATH"),
                    None => "a sandbox is required but this platform has none".to_string(),
                },
            )
            .with_fix("install bubblewrap (Linux) or run on macOS; CI must not run implementations unsandboxed"));
        }
        let root = fs::canonicalize(&config.root).unwrap_or_else(|_| config.root.clone());
        let scratch = Scratch::new().map_err(|e| {
            RunFailure::new(
                "E_RUNTIME",
                format!("cannot create a scratch directory: {e}"),
            )
        })?;
        let pin = hypothesis_pin(&runtime_dir);
        Ok(Launcher {
            runtime_dir,
            root,
            mode,
            limit: Duration::from_secs(args.max_seconds.max(1)),
            scratch,
            python: None,
            node: None,
            notes: Vec::new(),
            python_request: config.python.clone(),
            pin,
        })
    }

    fn policy(&self, extra_read: &[PathBuf]) -> Result<SandboxPolicy, RunFailure> {
        let mut read = vec![self.root.clone()];
        read.extend(extra_read.iter().cloned());
        let policy = SandboxPolicy::new(self.scratch.path().to_path_buf(), read).canonicalized();
        policy
            .validate()
            .map_err(|e| RunFailure::new("E_RUNTIME", e.to_string()))?;
        Ok(policy)
    }

    fn launch(
        &mut self,
        policy: &SandboxPolicy,
        inner: &[OsString],
        extra_env: &[(String, String)],
    ) -> Result<Launch, RunFailure> {
        let launch = plan_launch(
            self.mode,
            Platform::current(),
            &tool_on_path,
            policy,
            inner,
            &self.root,
            extra_env,
        )
        .map_err(|e| {
            let f = RunFailure::new(
                if e.code == "E_SANDBOX_REQUIRED" {
                    "E_SANDBOX_REQUIRED"
                } else {
                    "E_RUNTIME"
                },
                e.message,
            );
            if e.code == "E_SANDBOX_REQUIRED" {
                f.with_fix("install bubblewrap (Linux) or run on macOS; on a trusted machine you can pass --no-sandbox locally")
            } else {
                f
            }
        })?;
        if let Some(w) = &launch.warning
            && launch.kind == SandboxKind::None
            && self.mode == SandboxMode::IfAvailable
            && !self.notes.contains(w)
        {
            self.notes.push(w.clone());
        }
        Ok(launch)
    }

    // ----- Python

    /// Directories a candidate interpreter needs for the probe, from its path alone: its
    /// prefix, the prefix it resolves to, and the base installation named by `pyvenv.cfg`.
    fn static_python_dirs(exe: &Path) -> Vec<PathBuf> {
        let mut dirs = Vec::new();
        let resolved = fs::canonicalize(exe).unwrap_or_else(|_| exe.to_path_buf());
        for p in [exe, resolved.as_path()] {
            if let Some(prefix) = p.parent().and_then(Path::parent) {
                dirs.push(prefix.to_path_buf());
            }
        }
        if let Some(cfg) = exe
            .parent()
            .and_then(Path::parent)
            .map(|p| p.join("pyvenv.cfg"))
            && let Ok(text) = fs::read_to_string(cfg)
        {
            for line in text.lines() {
                if let Some((k, v)) = line.split_once('=')
                    && k.trim() == "home"
                    && let Some(prefix) = Path::new(v.trim()).parent()
                {
                    dirs.push(prefix.to_path_buf());
                }
            }
        }
        dirs.dedup();
        dirs
    }

    /// Run the interpreter probe inside the sandbox.
    fn probe_python(&mut self, exe: &Path) -> Result<PythonEnv, RunFailure> {
        let policy = self.policy(&Self::static_python_dirs(exe))?;
        let inner: Vec<OsString> = vec![exe.into(), "-c".into(), PYTHON_PROBE.into()];
        let launch = self.launch(&policy, &inner, &[])?;
        let out = run_process(&launch, Duration::from_secs(60))?;
        if out.code != Some(0) {
            return Err(RunFailure::new(
                "E_RUNTIME_SETUP",
                format!(
                    "{} could not start: {}",
                    exe.display(),
                    first_line(&out.stderr)
                ),
            ));
        }
        parse_python_probe(&out.stdout)
            .map_err(|e| RunFailure::new("E_RUNTIME_SETUP", format!("{}: {e}", exe.display())))
    }

    fn python_acceptable(&self, env: &PythonEnv) -> bool {
        (env.version.0, env.version.1) >= MIN_PYTHON && env.hypothesis.as_deref() == Some(&self.pin)
    }

    /// The interpreter to run the Python runtime with: the project's own when it already has
    /// the pinned Hypothesis, else a writ-managed environment built with `uv` outside the
    /// sandbox. Cached for the life of the launcher.
    pub fn python(&mut self) -> Result<PythonEnv, RunFailure> {
        if let Some(env) = &self.python {
            return Ok(env.clone());
        }
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Some(configured) = &self.python_request {
            let p = Path::new(configured);
            candidates.push(if p.is_absolute() {
                p.to_path_buf()
            } else if configured.contains('/') {
                self.root.join(p)
            } else {
                which(configured).unwrap_or_else(|| self.root.join(p))
            });
        } else {
            candidates.push(self.root.join(".venv/bin/python"));
            if let Some(p) = which("python3") {
                candidates.push(p);
            }
        }
        for exe in candidates {
            if !exe.exists() {
                continue;
            }
            if let Ok(env) = self.probe_python(&exe)
                && self.python_acceptable(&env)
            {
                self.python = Some(env.clone());
                return Ok(env);
            }
        }
        let managed = self.managed_python()?;
        let env = self.probe_python(&managed)?;
        if !self.python_acceptable(&env) {
            return Err(RunFailure::new(
                "E_RUNTIME_SETUP",
                format!(
                    "the writ-managed Python at {} reports Hypothesis {:?}, expected {}",
                    managed.display(),
                    env.hypothesis,
                    self.pin
                ),
            ));
        }
        self.python = Some(env.clone());
        Ok(env)
    }

    /// Build (once) `<cache>/python/hypothesis-<pin>` with `uv`. Runs outside the sandbox: `uv`
    /// needs the network and the cache. Nothing from the project is executed.
    fn managed_python(&mut self) -> Result<PathBuf, RunFailure> {
        let dir = cache_dir()
            .join("python")
            .join(format!("hypothesis-{}", self.pin));
        let exe = dir.join("bin/python");
        if dir.join(".ready").is_file() && exe.exists() {
            return Ok(exe);
        }
        let uv = which("uv").ok_or_else(|| {
            RunFailure::new(
                "E_RUNTIME_SETUP",
                format!(
                    "no Python 3.11+ with hypothesis=={} found, and `uv` is not installed to build one",
                    self.pin
                ),
            )
            .with_fix(format!(
                "install uv (https://docs.astral.sh/uv/), or point `[python] interpreter` in writ.toml at an environment with hypothesis=={}",
                self.pin
            ))
        })?;
        let parent = dir.parent().unwrap_or(&dir).to_path_buf();
        fs::create_dir_all(&parent).map_err(|e| {
            RunFailure::new(
                "E_RUNTIME_SETUP",
                format!("cannot create {}: {e}", parent.display()),
            )
        })?;
        let tmp = parent.join(unique(".tmp"));
        self.notes.push(format!(
            "creating the Python environment (hypothesis {}) at {}",
            self.pin,
            dir.display()
        ));
        let step = |args: &[&str]| -> Result<(), RunFailure> {
            let out = Command::new(&uv)
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .output()
                .map_err(|e| RunFailure::new("E_RUNTIME_SETUP", format!("cannot run uv: {e}")))?;
            if out.status.success() {
                Ok(())
            } else {
                Err(RunFailure::new(
                    "E_RUNTIME_SETUP",
                    format!(
                        "`uv {}` failed: {}",
                        args.join(" "),
                        String::from_utf8_lossy(&out.stderr).trim()
                    ),
                ))
            }
        };
        let tmp_str = tmp.to_string_lossy().into_owned();
        let build = (|| {
            step(&["venv", "--quiet", "--python", ">=3.11", &tmp_str])?;
            let py = tmp.join("bin/python");
            step(&[
                "pip",
                "install",
                "--quiet",
                "--python",
                &py.to_string_lossy(),
                &format!("hypothesis=={}", self.pin),
            ])?;
            fs::write(tmp.join(".ready"), b"ok\n").map_err(|e| {
                RunFailure::new("E_RUNTIME_SETUP", format!("cannot write the marker: {e}"))
            })
        })();
        if let Err(e) = build {
            let _ = fs::remove_dir_all(&tmp);
            return Err(e);
        }
        match fs::rename(&tmp, &dir) {
            Ok(()) => {}
            Err(_) if dir.join(".ready").is_file() => {
                // Another writ process finished first.
                let _ = fs::remove_dir_all(&tmp);
            }
            Err(e) => {
                let _ = fs::remove_dir_all(&tmp);
                return Err(RunFailure::new(
                    "E_RUNTIME_SETUP",
                    format!("cannot install the environment at {}: {e}", dir.display()),
                ));
            }
        }
        Ok(exe)
    }

    // ----- Node

    fn node_exe(&mut self) -> Result<PathBuf, RunFailure> {
        if let Some(p) = &self.node {
            return Ok(p.clone());
        }
        let node = which("node").ok_or_else(|| {
            RunFailure::new("E_RUNTIME_SETUP", "node is not on PATH")
                .with_fix(format!("install Node {MIN_NODE_MAJOR} or newer"))
        })?;
        // Outside the sandbox, with no project code involved: ask the real binary where it is, so a
        // version-manager shim is replaced by the interpreter it points at.
        let out = Command::new(&node)
            .args(["-p", "process.execPath + '\\n' + process.versions.node"])
            .env_remove("NODE_OPTIONS")
            .stdin(Stdio::null())
            .output()
            .map_err(|e| RunFailure::new("E_RUNTIME_SETUP", format!("cannot run node: {e}")))?;
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        let mut lines = text.lines();
        let exe = lines.next().map(PathBuf::from);
        let major: u32 = lines
            .next()
            .and_then(|v| v.split('.').next())
            .and_then(|m| m.parse().ok())
            .unwrap_or(0);
        let exe = match exe {
            Some(e) if out.status.success() && e.is_absolute() => e,
            _ => {
                return Err(RunFailure::new(
                    "E_RUNTIME_SETUP",
                    format!(
                        "`node -p process.execPath` failed: {}",
                        first_line(&String::from_utf8_lossy(&out.stderr))
                    ),
                ));
            }
        };
        if major < MIN_NODE_MAJOR {
            return Err(RunFailure::new(
                "E_RUNTIME_SETUP",
                format!("Node {major} is too old; the TypeScript runtime needs Node {MIN_NODE_MAJOR} or newer"),
            )
            .with_fix("install a newer Node (for example with mise)"));
        }
        self.node = Some(exe.clone());
        Ok(exe)
    }

    // ----- Running a runtime command

    /// Run `command` (`verify`, `lint`, `gaps`) of the runtime for `lang` on `ir` and return the
    /// report. `impl_path`, when given, replaces the contract's bind for that language.
    pub fn run(
        &mut self,
        lang: Lang,
        command: &str,
        ir: &Value,
        flags: &RunFlags,
    ) -> Result<Value, RunFailure> {
        let ir_path = self
            .scratch
            .path()
            .join(format!("{}.ir.json", unique("ir")));
        fs::write(&ir_path, serde_json::to_vec(ir).unwrap_or_default())
            .map_err(|e| RunFailure::new("E_RUNTIME", format!("cannot write the IR: {e}")))?;
        let nonce = unique_nonce();

        let mut common: Vec<OsString> = Vec::new();
        common.extend(["--ir".into(), ir_path.clone().into()]);
        common.extend(["--root".into(), self.root.clone().into()]);
        if let Some(p) = &flags.impl_path {
            common.extend(["--impl".into(), p.clone().into()]);
        }
        common.extend(["--seed".into(), flags.seed.to_string().into()]);
        common.extend(["--cases".into(), flags.cases.to_string().into()]);
        common.extend(["--timeout-ms".into(), flags.timeout_ms.to_string().into()]);
        for name in &flags.only {
            common.extend(["--only".into(), name.into()]);
        }
        if let Some(n) = flags.max_per_fn {
            common.extend(["--max-per-fn".into(), n.to_string().into()]);
        }
        common.extend(["--nonce".into(), nonce.clone().into()]);

        let mut extra_read: Vec<PathBuf> = Vec::new();
        if let Some(p) = &flags.impl_path
            && let Some(parent) = p.parent()
        {
            extra_read.push(parent.to_path_buf());
        }

        let (policy, inner, extra_env) = match lang {
            Lang::Python => {
                let env = self.python()?;
                let src = self.runtime_dir.join("python/src");
                if !src.join("writ_runtime").is_dir() {
                    return Err(RunFailure::new(
                        "E_RUNTIME_SETUP",
                        format!("{} has no writ_runtime package", src.display()),
                    ));
                }
                extra_read.extend(env.read_dirs.iter().cloned());
                extra_read.push(src.clone());
                let policy = self.policy(&extra_read)?;
                let mut inner: Vec<OsString> = vec![
                    env.executable.clone().into(),
                    "-m".into(),
                    "writ_runtime".into(),
                    command.into(),
                ];
                inner.extend(common);
                inner.extend(["--result-fd".into(), RESULT_FD_PLACEHOLDER.into()]);
                let extra = vec![("PYTHONPATH".to_string(), src.display().to_string())];
                (policy, inner, extra)
            }
            Lang::Typescript => {
                let cli = self.runtime_dir.join("node/cli.mjs");
                if !cli.is_file() {
                    return Err(RunFailure::new(
                        "E_RUNTIME_SETUP",
                        format!("{} does not exist", cli.display()),
                    ));
                }
                let node = self.node_exe()?;
                extra_read.push(self.runtime_dir.join("node"));
                let policy = self.policy(&extra_read)?;
                let mut args: Vec<OsString> = vec![cli.into(), command.into()];
                args.extend(common);
                args.extend(["--result-fd".into(), RESULT_FD_PLACEHOLDER.into()]);
                (
                    policy.clone(),
                    node_command(&policy, &node, &args),
                    Vec::new(),
                )
            }
        };

        let report = self.execute(&policy, inner, &extra_env, &nonce)?;
        let _ = fs::remove_file(&ir_path);
        Ok(report)
    }

    /// Start the command, learn which descriptor number carries the result, and read the report.
    fn execute(
        &mut self,
        policy: &SandboxPolicy,
        inner: Vec<OsString>,
        extra_env: &[(String, String)],
        nonce: &str,
    ) -> Result<Value, RunFailure> {
        let launch = self.launch(policy, &inner, extra_env)?;
        let out = run_process(&launch, self.limit)?;
        if out.timed_out {
            return Err(RunFailure::new(
                "E_RUNTIME",
                format!(
                    "the runtime did not finish within {} seconds",
                    self.limit.as_secs()
                ),
            )
            .with_fix("raise --max-seconds, or look for an implementation that loops"));
        }
        parse_result(&out, nonce)
    }
}

fn unique_nonce() -> String {
    let mut bytes = [0u8; 16];
    let ok = fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .is_ok();
    if !ok {
        let seed = unique("nonce");
        for (i, b) in seed.bytes().enumerate() {
            bytes[i % 16] ^= b;
        }
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn first_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty())
        .unwrap_or("(no output)")
        .to_string()
}

fn parse_result(out: &ProcOutput, nonce: &str) -> Result<Value, RunFailure> {
    let stderr_hint = if out.stderr.trim().is_empty() {
        String::new()
    } else {
        format!("\n{}", out.stderr.trim_end())
    };
    let line = String::from_utf8_lossy(&out.result)
        .lines()
        .rfind(|l| !l.trim().is_empty())
        .map(str::to_string);
    let Some(line) = line else {
        return Err(RunFailure::new(
            "E_RUNTIME",
            match out.code {
                Some(c) => {
                    format!("the runtime exited with status {c} and wrote no report{stderr_hint}")
                }
                None => format!("the runtime was killed and wrote no report{stderr_hint}"),
            },
        ));
    };
    let doc: Value = serde_json::from_str(&line).map_err(|e| {
        RunFailure::new(
            "E_RUNTIME",
            format!("the runtime's report is not JSON: {e}{stderr_hint}"),
        )
    })?;
    if doc.get("nonce").and_then(Value::as_str) != Some(nonce) {
        return Err(RunFailure::new(
            "E_RUNTIME",
            "the report carries the wrong nonce, so it was not written by the runtime",
        ));
    }
    if out.code != Some(0) {
        return Err(RunFailure::new(
            "E_RUNTIME",
            format!(
                "the runtime exited with status {:?} after writing a report{stderr_hint}",
                out.code
            ),
        ));
    }
    doc.get("report")
        .cloned()
        .ok_or_else(|| RunFailure::new("E_RUNTIME", "the result line has no `report`"))
}
