//! Planning a seal, performing it, and detecting drift afterwards.
//!
//! Flow for `writ seal`: [`plan_seal`] (hash every contract, diff against the last seal) → the CLI
//! shows the plan and asks the human → [`seal`] (sign, store sealed copies, write `writ.lock`).
//! Flow for `writ verify --ci` / `writ status`: [`verify_seal`].

use crate::diff::unified_diff;
use crate::error::{Code, SealDiagnostic, SealError};
use crate::lock::{
    ContractEntry, LOCK_FILE, Lock, is_valid_module, load_lock, validate_module, validate_rel_path,
    write_lock,
};
use crate::ssh::{self, SigningKey};
use crate::tty::HumanApproval;
use crate::util::{atomic_write, now_rfc3339, sha256_hex};
use serde::Serialize;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

/// Directory (relative to the project root) holding the sealed copy of every contract.
pub const SEALED_DIR: &str = ".writ/sealed";

/// A `.writ` file in the project: its module and its path relative to the project root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ContractFile {
    pub module: String,
    /// Relative to the project root, `/`-separated.
    pub path: String,
}

impl ContractFile {
    pub fn new(module: &str, path: &str) -> Result<Self, SealError> {
        validate_module(module)?;
        validate_rel_path(path)?;
        let stem = Path::new(path).file_stem().and_then(|s| s.to_str());
        if !path.ends_with(".writ") || stem != Some(module) {
            return Err(SealError::new(
                Code::Lock,
                format!(
                    "contract `{module}` must live in a file named `{module}.writ`, not `{path}`"
                ),
            ));
        }
        Ok(ContractFile {
            module: module.to_string(),
            path: path.to_string(),
        })
    }

    /// From an absolute path inside `root` (for example `Project::source_path`).
    pub fn from_absolute(root: &Path, module: &str, absolute: &Path) -> Result<Self, SealError> {
        let rel = absolute
            .strip_prefix(root)
            .map(Path::to_path_buf)
            .or_else(|_| {
                let root = fs::canonicalize(root)?;
                let abs = fs::canonicalize(absolute)?;
                abs.strip_prefix(&root)
                    .map(Path::to_path_buf)
                    .map_err(|_| io::Error::other("outside the project root"))
            })
            .map_err(|_| {
                SealError::new(
                    Code::Lock,
                    format!(
                        "contract {} is outside the project root {}",
                        absolute.display(),
                        root.display()
                    ),
                )
            })?;
        let mut parts = Vec::new();
        for component in rel.components() {
            match component {
                Component::Normal(part) => parts.push(part.to_str().ok_or_else(|| {
                    SealError::new(Code::Lock, format!("path {} is not UTF-8", rel.display()))
                })?),
                _ => {
                    return Err(SealError::new(
                        Code::Lock,
                        format!("path {} is not a plain relative path", rel.display()),
                    ));
                }
            }
        }
        Self::new(module, &parts.join("/"))
    }

    pub fn absolute(&self, root: &Path) -> PathBuf {
        root.join(&self.path)
    }
}

/// Every `*.writ` file under `contracts_dir`, sorted by path. Prefer the module list of
/// `writ_check::Project` when you have one; this is the same rule without the parser.
pub fn discover_contracts(
    root: &Path,
    contracts_dir: &Path,
) -> Result<Vec<ContractFile>, SealError> {
    let mut found = Vec::new();
    walk(contracts_dir, &mut found)?;
    let mut out = Vec::with_capacity(found.len());
    for path in found {
        let module = path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| is_valid_module(s))
            .ok_or_else(|| {
                SealError::new(
                    Code::Lock,
                    format!(
                        "{} is not a valid contract file name (module names are identifiers)",
                        path.display()
                    ),
                )
            })?
            .to_string();
        out.push(ContractFile::from_absolute(root, &module, &path)?);
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), SealError> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(SealError::io("read", dir, &e)),
    };
    for entry in entries {
        let entry = entry.map_err(|e| SealError::io("read", dir, &e))?;
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let meta = fs::metadata(&path).map_err(|e| SealError::io("stat", &path, &e))?;
        if meta.is_dir() {
            if !name.starts_with('.') {
                walk(&path, out)?;
            }
        } else if meta.is_file() && name.ends_with(".writ") {
            out.push(path);
        }
    }
    Ok(())
}

/// Where the sealed copy of `module` lives.
pub fn sealed_copy_path(root: &Path, module: &str) -> PathBuf {
    root.join(SEALED_DIR).join(format!("{module}.writ"))
}

/// The sealed copy of a contract, if it exists and still matches the hash in the lock.
pub fn read_sealed_copy(root: &Path, entry: &ContractEntry) -> Option<Vec<u8>> {
    let bytes = fs::read(sealed_copy_path(root, &entry.module)).ok()?;
    (sha256_hex(&bytes) == entry.sha256).then_some(bytes)
}

fn read_contract(root: &Path, file: &ContractFile) -> Result<Vec<u8>, SealError> {
    let path = file.absolute(root);
    fs::read(&path).map_err(|e| SealError::io("read", &path, &e))
}

// ---------------------------------------------------------------------------------------------
// Planning

/// Characters that render as nothing or reorder text, so a contract can read differently from
/// what its bytes say: control characters, zero-width and joiner characters, and bidirectional
/// overrides and isolates.
fn is_invisible_or_directional(c: char) -> bool {
    matches!(c,
        '\u{00AD}' | '\u{034F}' | '\u{061C}' | '\u{115F}' | '\u{1160}' | '\u{17B4}' | '\u{17B5}'
        | '\u{180E}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{206F}'
        | '\u{3164}' | '\u{FEFF}' | '\u{FFA0}')
        || (c.is_control() && !matches!(c, '\n' | '\t' | '\r'))
}

/// `(line, column, character)` of the first few invisible or direction-changing characters in a
/// contract. `writ seal` shows these before the human approves.
pub fn find_invisible_chars(text: &str) -> Vec<(usize, usize, char)> {
    let mut found = Vec::new();
    for (i, line) in text.lines().enumerate() {
        for (j, c) in line.chars().enumerate() {
            if is_invisible_or_directional(c) {
                found.push((i + 1, j + 1, c));
                if found.len() == 5 {
                    return found;
                }
            }
        }
    }
    found
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanStatus {
    /// Not in the previous lock.
    New,
    /// In the previous lock with a different hash.
    Modified,
    /// Same bytes as the previous seal.
    Unchanged,
}

/// One contract as it would be sealed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannedContract {
    pub module: String,
    pub path: String,
    pub sha256: String,
    pub status: PlanStatus,
    /// Unified diff against the sealed copy (or against nothing for a new contract). `None` when
    /// unchanged, or when the baseline is unavailable.
    pub diff: Option<String>,
    /// A modified contract whose sealed copy under `.writ/sealed/` is missing or does not match
    /// the previous lock, so no diff could be made.
    pub baseline_unavailable: bool,
    /// The exact bytes that were hashed and shown; [`seal`] signs these, not a fresh read.
    #[serde(skip)]
    content: Vec<u8>,
}

/// A contract in the previous lock that no longer exists on disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RemovedContract {
    pub module: String,
    pub path: String,
    pub sha256: String,
    pub diff: Option<String>,
}

/// What `writ seal` is about to sign.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SealPlan {
    pub contracts: Vec<PlannedContract>,
    pub removed: Vec<RemovedContract>,
    /// The lock being replaced, when there is a readable one.
    pub previous: Option<Lock>,
    /// Things the human should know before confirming (unreadable old lock, unverified baseline).
    pub warnings: Vec<String>,
}

impl SealPlan {
    /// True when sealing would change `writ.lock`'s contract list or hashes.
    pub fn has_changes(&self) -> bool {
        self.previous.is_none()
            || !self.removed.is_empty()
            || self
                .contracts
                .iter()
                .any(|c| c.status != PlanStatus::Unchanged)
    }

    /// Every diff in the plan, in contract order, as one text for display.
    pub fn render_diffs(&self) -> String {
        let mut out = String::new();
        for c in &self.contracts {
            if let Some(d) = &c.diff {
                out.push_str(d);
            }
        }
        for r in &self.removed {
            if let Some(d) = &r.diff {
                out.push_str(d);
            }
        }
        out
    }
}

/// Hash every contract and diff it against the last seal. Reads each file once; the bytes read
/// here are the bytes [`seal`] signs.
pub fn plan_seal(
    root: &Path,
    contracts: &[ContractFile],
    allowed_signers: &Path,
) -> Result<SealPlan, SealError> {
    for (i, a) in contracts.iter().enumerate() {
        if contracts[..i].iter().any(|b| b.module == a.module) {
            return Err(SealError::new(
                Code::Lock,
                format!("two contracts share the module name `{}`", a.module),
            ));
        }
    }

    let mut warnings = Vec::new();
    let previous = match load_lock(root) {
        Ok(lock) => lock,
        Err(e) => {
            warnings.push(format!("ignoring the existing {LOCK_FILE}: {}", e.message));
            None
        }
    };
    if let Some(lock) = &previous
        && let Err(e) = verify_lock_signature(lock, allowed_signers)
    {
        warnings.push(format!(
            "the previous seal does not verify ({}); the diffs below are against an unverified baseline",
            e.message
        ));
    }

    let mut planned = Vec::with_capacity(contracts.len());
    for file in contracts {
        let content = read_contract(root, file)?;
        let sha256 = sha256_hex(&content);
        let prev = previous.as_ref().and_then(|l| l.find(&file.path));
        let new_text = String::from_utf8_lossy(&content);
        for (line, col, ch) in find_invisible_chars(&new_text) {
            warnings.push(format!(
                "{}:{line}:{col} contains U+{:04X}, which is invisible or changes text direction; \
                 remove it before sealing",
                file.path, ch as u32
            ));
        }
        let (status, diff, baseline_unavailable) = match prev {
            None => (
                PlanStatus::New,
                Some(unified_diff(
                    "/dev/null",
                    &format!("b/{}", file.path),
                    "",
                    &new_text,
                )),
                false,
            ),
            Some(entry) if entry.sha256 == sha256 => (PlanStatus::Unchanged, None, false),
            Some(entry) => match read_sealed_copy(root, entry) {
                Some(old) => (
                    PlanStatus::Modified,
                    Some(unified_diff(
                        &format!("a/{} (sealed)", file.path),
                        &format!("b/{}", file.path),
                        &String::from_utf8_lossy(&old),
                        &new_text,
                    )),
                    false,
                ),
                None => (PlanStatus::Modified, None, true),
            },
        };
        planned.push(PlannedContract {
            module: file.module.clone(),
            path: file.path.clone(),
            sha256,
            status,
            diff,
            baseline_unavailable,
            content,
        });
    }
    planned.sort_by(|a, b| a.module.cmp(&b.module));

    let removed = previous
        .iter()
        .flat_map(|lock| lock.contracts.iter())
        .filter(|entry| !contracts.iter().any(|c| c.path == entry.path))
        .map(|entry| RemovedContract {
            module: entry.module.clone(),
            path: entry.path.clone(),
            sha256: entry.sha256.clone(),
            diff: read_sealed_copy(root, entry).map(|old| {
                unified_diff(
                    &format!("a/{} (sealed)", entry.path),
                    "/dev/null",
                    &String::from_utf8_lossy(&old),
                    "",
                )
            }),
        })
        .collect();

    Ok(SealPlan {
        contracts: planned,
        removed,
        previous,
        warnings,
    })
}

// ---------------------------------------------------------------------------------------------
// Sealing

/// Who signs, with what, and who is allowed to.
#[derive(Debug, Clone)]
pub struct SealOptions {
    /// SSH principal; must match a line in `allowed_signers`.
    pub signer: String,
    pub key: SigningKey,
    pub allowed_signers: PathBuf,
    /// Recorded in the lock, usually `env!("CARGO_PKG_VERSION")` of the CLI.
    pub writ_version: String,
    /// `YYYY-MM-DDTHH:MM:SSZ`; the current time when `None`.
    pub timestamp: Option<String>,
}

/// Sign the plan and write `.writ/sealed/*.writ` and `writ.lock`. Nothing is written if signing,
/// or checking the new signature against `allowed_signers`, fails.
///
/// The `approval` token proves the terminal guard ran (see [`HumanApproval`]).
pub fn seal(
    root: &Path,
    plan: &SealPlan,
    opts: &SealOptions,
    _approval: &HumanApproval,
) -> Result<Lock, SealError> {
    if plan.contracts.is_empty() {
        return Err(SealError::new(Code::Lock, "there are no contracts to seal"));
    }
    // The human approved these bytes. Refuse if a file moved on since.
    for c in &plan.contracts {
        let now = fs::read(root.join(&c.path))
            .map_err(|e| SealError::io("read", &root.join(&c.path), &e))?;
        if sha256_hex(&now) != c.sha256 {
            return Err(SealError::new(
                Code::Changed,
                format!(
                    "{} changed after it was shown for approval; nothing was sealed",
                    c.path
                ),
            )
            .with_fix("run `writ seal` again and review the new diff"));
        }
    }

    let entries = plan
        .contracts
        .iter()
        .map(|c| ContractEntry {
            module: c.module.clone(),
            path: c.path.clone(),
            sha256: c.sha256.clone(),
        })
        .collect();
    let timestamp = opts.timestamp.clone().unwrap_or_else(now_rfc3339);
    let lock = Lock::unsigned(&opts.writ_version, &opts.signer, &timestamp, entries);
    // Re-parse the TOML we would write: what is signed must be what a reader will see.
    let payload = lock.payload();
    let signature = ssh::sign(payload.as_bytes(), &opts.key)?;
    let lock = lock.with_signature(&signature);
    let reread = Lock::parse(&lock.to_toml())?;
    if reread.payload() != payload {
        return Err(SealError::new(
            Code::Lock,
            "the lock does not round-trip; refusing to write it",
        ));
    }

    if let Err(e) = verify_lock_signature(&lock, &opts.allowed_signers) {
        let mut err = SealError::new(
            Code::Signature,
            format!(
                "the new signature is not accepted by allowed_signers: {}",
                e.message
            ),
        );
        err.fix = match ssh::public_key(&opts.key) {
            Ok(public) => Some(format!(
                "add this line to {}: {}",
                opts.allowed_signers.display(),
                ssh::allowed_signers_line(&opts.signer, &public)
            )),
            Err(_) => e.fix,
        };
        return Err(err);
    }

    for c in &plan.contracts {
        atomic_write(&sealed_copy_path(root, &c.module), &c.content)?;
    }
    prune_sealed_copies(root, &lock);
    write_lock(root, &lock)?;
    Ok(lock)
}

fn prune_sealed_copies(root: &Path, lock: &Lock) {
    let Ok(entries) = fs::read_dir(root.join(SEALED_DIR)) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let keep = name
            .strip_suffix(".writ")
            .is_some_and(|module| lock.contracts.iter().any(|c| c.module == module));
        if name.ends_with(".writ") && !keep {
            let _ = fs::remove_file(entry.path());
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Verification

/// Check the lock's signature against `allowed_signers`, as `lock.signer`.
pub fn verify_lock_signature(lock: &Lock, allowed_signers: &Path) -> Result<(), SealError> {
    ssh::verify(
        lock.payload().as_bytes(),
        &lock.signature,
        allowed_signers,
        &lock.signer,
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ContractState {
    /// Bytes match the lock.
    Sealed,
    /// File exists, bytes differ from the lock.
    Changed,
    /// Listed in the lock, file gone.
    Missing,
    /// File exists, not in the lock.
    Unsealed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ContractStatus {
    pub module: String,
    pub path: String,
    pub state: ContractState,
    pub sealed_sha256: Option<String>,
    pub current_sha256: Option<String>,
}

/// Compare the lock with the files. `on_disk` is the project's contract list; entries listed in
/// the lock are read directly, so a contract outside `on_disk` still counts as present.
pub fn check_drift(
    root: &Path,
    lock: Option<&Lock>,
    on_disk: &[ContractFile],
) -> (Vec<ContractStatus>, Vec<SealDiagnostic>) {
    let mut statuses = Vec::new();
    let mut diags = Vec::new();

    if let Some(lock) = lock {
        for entry in &lock.contracts {
            let current = fs::read(root.join(&entry.path))
                .ok()
                .map(|b| sha256_hex(&b));
            let state = match &current {
                None => ContractState::Missing,
                Some(h) if *h == entry.sha256 => ContractState::Sealed,
                Some(_) => ContractState::Changed,
            };
            match state {
                ContractState::Missing => diags.push(SealDiagnostic {
                    code: Code::Missing,
                    module: Some(entry.module.clone()),
                    file: entry.path.clone(),
                    message: format!(
                        "contract `{}` is sealed in {LOCK_FILE} but {} does not exist",
                        entry.module, entry.path
                    ),
                    fix: Some(format!(
                        "restore it from {SEALED_DIR}/{}.writ or version control, or ask the human to re-seal without it",
                        entry.module
                    )),
                }),
                ContractState::Changed => diags.push(SealDiagnostic {
                    code: Code::Changed,
                    module: Some(entry.module.clone()),
                    file: entry.path.clone(),
                    message: format!(
                        "contract `{}` changed since it was sealed (sealed sha256 {}, now {})",
                        entry.module,
                        short(&entry.sha256),
                        short(current.as_deref().unwrap_or_default())
                    ),
                    fix: Some(format!(
                        "do not edit sealed contracts; ask the human to review the change and run `writ seal`, \
                         or to restore the sealed version ({SEALED_DIR}/{}.writ)",
                        entry.module
                    )),
                }),
                _ => {}
            }
            statuses.push(ContractStatus {
                module: entry.module.clone(),
                path: entry.path.clone(),
                state,
                sealed_sha256: Some(entry.sha256.clone()),
                current_sha256: current,
            });
        }
    }

    for file in on_disk {
        if lock.is_some_and(|l| l.find(&file.path).is_some()) {
            continue;
        }
        let current = fs::read(file.absolute(root)).ok().map(|b| sha256_hex(&b));
        diags.push(SealDiagnostic {
            code: Code::Unsealed,
            module: Some(file.module.clone()),
            file: file.path.clone(),
            message: format!(
                "contract `{}` is not sealed ({LOCK_FILE} does not list it)",
                file.module
            ),
            fix: Some("ask the human to review the contract and run `writ seal`".to_string()),
        });
        statuses.push(ContractStatus {
            module: file.module.clone(),
            path: file.path.clone(),
            state: ContractState::Unsealed,
            sealed_sha256: None,
            current_sha256: current,
        });
    }
    statuses.sort_by(|a, b| a.path.cmp(&b.path));
    (statuses, diags)
}

fn short(hash: &str) -> &str {
    hash.get(..12).unwrap_or(hash)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SignatureState {
    /// The signature verifies against `allowed_signers`.
    Valid,
    /// There is a lock, and its signature (or the lock itself) is not acceptable.
    Invalid,
    /// There is no `writ.lock`.
    NoLock,
}

/// Everything `writ verify --ci`, `writ status`, and agent hooks need to know about the seal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SealReport {
    pub lock: Option<Lock>,
    pub signature: SignatureState,
    pub contracts: Vec<ContractStatus>,
    pub diagnostics: Vec<SealDiagnostic>,
}

impl SealReport {
    /// Signature valid, every contract sealed and unchanged, nothing unsealed or missing.
    pub fn is_clean(&self) -> bool {
        self.diagnostics.is_empty() && self.signature == SignatureState::Valid
    }

    /// Modules whose bytes match the signed lock. Only trust this when the signature is valid.
    pub fn sealed_modules(&self) -> Vec<&str> {
        self.contracts
            .iter()
            .filter(|c| c.state == ContractState::Sealed)
            .map(|c| c.module.as_str())
            .collect()
    }
}

/// The full check: lock parses, signature verifies against `allowed_signers`, and the files match
/// the lock. Never fails; every problem is a diagnostic.
pub fn verify_seal(root: &Path, on_disk: &[ContractFile], allowed_signers: &Path) -> SealReport {
    let mut diagnostics = Vec::new();
    let lock = match load_lock(root) {
        Ok(lock) => lock,
        Err(e) => {
            diagnostics.push(e.to_diagnostic(LOCK_FILE));
            let (contracts, drift) = check_drift(root, None, on_disk);
            diagnostics.extend(drift);
            return SealReport {
                lock: None,
                signature: SignatureState::Invalid,
                contracts,
                diagnostics,
            };
        }
    };

    let signature = match &lock {
        None => SignatureState::NoLock,
        Some(lock) => match verify_lock_signature(lock, allowed_signers) {
            Ok(()) => SignatureState::Valid,
            Err(e) => {
                diagnostics.push(e.to_diagnostic(LOCK_FILE));
                SignatureState::Invalid
            }
        },
    };
    let (contracts, drift) = check_drift(root, lock.as_ref(), on_disk);
    diagnostics.extend(drift);
    SealReport {
        lock,
        signature,
        contracts,
        diagnostics,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ssh::testkeys::{TestKeys, make_key, test_keys};
    use crate::util::TempDir;

    struct Project {
        dir: TempDir,
        keys: TestKeys,
    }

    impl Project {
        fn new() -> Self {
            let dir = TempDir::new("writ-seal-project").unwrap();
            fs::create_dir_all(dir.path().join("contracts")).unwrap();
            Project {
                dir,
                keys: test_keys("alice@example.com"),
            }
        }
        fn root(&self) -> &Path {
            self.dir.path()
        }
        fn write(&self, module: &str, text: &str) {
            fs::write(self.root().join(format!("contracts/{module}.writ")), text).unwrap();
        }
        fn contracts(&self) -> Vec<ContractFile> {
            discover_contracts(self.root(), &self.root().join("contracts")).unwrap()
        }
        fn opts(&self) -> SealOptions {
            SealOptions {
                signer: self.keys.principal.clone(),
                key: SigningKey::Path(self.keys.key.clone()),
                allowed_signers: self.keys.allowed.clone(),
                writ_version: "0.1.0".into(),
                timestamp: Some("2026-12-10T12:00:00Z".into()),
            }
        }
        fn plan(&self) -> SealPlan {
            plan_seal(self.root(), &self.contracts(), &self.keys.allowed).unwrap()
        }
        fn seal(&self) -> Lock {
            seal(
                self.root(),
                &self.plan(),
                &self.opts(),
                &HumanApproval::unchecked(),
            )
            .unwrap()
        }
        fn verify(&self) -> SealReport {
            verify_seal(self.root(), &self.contracts(), &self.keys.allowed)
        }
        fn codes(&self) -> Vec<Code> {
            self.verify().diagnostics.iter().map(|d| d.code).collect()
        }
    }

    const LEDGER: &str = "writ ledger\n\nfn fee(x: int) -> int\n";

    #[test]
    fn discover_finds_nested_contracts_and_skips_hidden_dirs() {
        let p = Project::new();
        p.write("b", "writ b\n");
        p.write("a", "writ a\n");
        fs::create_dir_all(p.root().join("contracts/sub")).unwrap();
        fs::write(p.root().join("contracts/sub/c.writ"), "writ c\n").unwrap();
        fs::create_dir_all(p.root().join("contracts/.hidden")).unwrap();
        fs::write(p.root().join("contracts/.hidden/d.writ"), "writ d\n").unwrap();
        let paths: Vec<_> = p.contracts().into_iter().map(|c| c.path).collect();
        assert_eq!(
            paths,
            [
                "contracts/a.writ",
                "contracts/b.writ",
                "contracts/sub/c.writ"
            ]
        );
    }

    #[test]
    fn contract_file_rejects_bad_names_and_paths() {
        assert!(ContractFile::new("ledger", "contracts/ledger.writ").is_ok());
        assert!(ContractFile::new("ledger", "contracts/other.writ").is_err());
        assert!(ContractFile::new("led-ger", "contracts/led-ger.writ").is_err());
        assert!(ContractFile::new("ledger", "../ledger.writ").is_err());
        assert!(ContractFile::new("ledger", "contracts/ledger.txt").is_err());
    }

    #[test]
    fn from_absolute_makes_a_relative_slash_path() {
        let p = Project::new();
        p.write("ledger", LEDGER);
        let abs = p.root().join("contracts").join("ledger.writ");
        let cf = ContractFile::from_absolute(p.root(), "ledger", &abs).unwrap();
        assert_eq!(cf.path, "contracts/ledger.writ");
        let outside = TempDir::new("writ-seal-outside").unwrap();
        fs::write(outside.path().join("x.writ"), "writ x\n").unwrap();
        assert!(
            ContractFile::from_absolute(p.root(), "x", &outside.path().join("x.writ")).is_err()
        );
    }

    #[test]
    fn first_seal_then_clean_verify() {
        let p = Project::new();
        p.write("ledger", LEDGER);
        let plan = p.plan();
        assert_eq!(plan.contracts[0].status, PlanStatus::New);
        assert!(plan.render_diffs().contains("+writ ledger"));

        let lock = p.seal();
        assert_eq!(lock.signer, "alice@example.com");
        assert_eq!(lock.contracts.len(), 1);
        assert!(p.root().join("writ.lock").is_file());
        assert_eq!(
            fs::read_to_string(p.root().join(".writ/sealed/ledger.writ")).unwrap(),
            LEDGER
        );

        let report = p.verify();
        assert!(report.is_clean(), "{:?}", report.diagnostics);
        assert_eq!(report.sealed_modules(), ["ledger"]);
    }

    #[test]
    fn changed_contract_is_detected_and_diffed_from_the_sealed_copy() {
        let p = Project::new();
        p.write("ledger", LEDGER);
        p.seal();
        p.write("ledger", "writ ledger\n\nfn fee(x: int, y: int) -> int\n");
        assert_eq!(p.codes(), [Code::Changed]);

        let plan = p.plan();
        let c = &plan.contracts[0];
        assert_eq!(c.status, PlanStatus::Modified);
        let diff = c.diff.as_deref().unwrap();
        assert!(diff.contains("-fn fee(x: int) -> int"), "{diff}");
        assert!(diff.contains("+fn fee(x: int, y: int) -> int"), "{diff}");
        assert!(plan.warnings.is_empty());
    }

    #[test]
    fn missing_and_unsealed_contracts_are_detected() {
        let p = Project::new();
        p.write("ledger", LEDGER);
        p.write("money", "writ money\n");
        p.seal();
        fs::remove_file(p.root().join("contracts/money.writ")).unwrap();
        p.write("extra", "writ extra\n");
        let mut codes = p.codes();
        codes.sort_by_key(|c| c.as_str());
        assert_eq!(codes, [Code::Missing, Code::Unsealed]);
        let report = p.verify();
        let states: Vec<_> = report
            .contracts
            .iter()
            .map(|c| (c.module.as_str(), c.state))
            .collect();
        assert_eq!(
            states,
            [
                ("extra", ContractState::Unsealed),
                ("ledger", ContractState::Sealed),
                ("money", ContractState::Missing)
            ]
        );
        let plan = p.plan();
        assert_eq!(plan.removed.len(), 1);
        assert!(
            plan.removed[0]
                .diff
                .as_deref()
                .unwrap()
                .contains("-writ money")
        );
    }

    #[test]
    fn no_lock_means_everything_is_unsealed() {
        let p = Project::new();
        p.write("ledger", LEDGER);
        let report = p.verify();
        assert_eq!(report.signature, SignatureState::NoLock);
        assert_eq!(p.codes(), [Code::Unsealed]);
        assert!(!report.is_clean());
    }

    #[test]
    fn editing_the_lock_hash_breaks_the_signature() {
        let p = Project::new();
        p.write("ledger", LEDGER);
        let lock = p.seal();
        // An agent edits the contract and updates the lock to match, leaving the signature alone.
        p.write("ledger", "writ ledger\n\nfn fee(x: int) -> str\n");
        let new_hash = sha256_hex(&fs::read(p.root().join("contracts/ledger.writ")).unwrap());
        let text = fs::read_to_string(p.root().join("writ.lock"))
            .unwrap()
            .replace(&lock.contracts[0].sha256, &new_hash);
        fs::write(p.root().join("writ.lock"), text).unwrap();
        let report = p.verify();
        assert_eq!(report.signature, SignatureState::Invalid);
        assert_eq!(p.codes(), [Code::Signature]);
    }

    #[test]
    fn dropping_a_contract_from_the_lock_breaks_the_signature() {
        let p = Project::new();
        p.write("ledger", LEDGER);
        p.write("money", "writ money\n");
        p.seal();
        let text = fs::read_to_string(p.root().join("writ.lock")).unwrap();
        let cut = text.rfind("[[contract]]").unwrap();
        fs::write(p.root().join("writ.lock"), &text[..cut]).unwrap();
        let codes = p.codes();
        assert!(codes.contains(&Code::Signature), "{codes:?}");
        assert!(codes.contains(&Code::Unsealed), "{codes:?}");
    }

    #[test]
    fn swapping_the_signer_name_breaks_the_signature() {
        let p = Project::new();
        p.write("ledger", LEDGER);
        p.seal();
        let text = fs::read_to_string(p.root().join("writ.lock")).unwrap();
        fs::write(
            p.root().join("writ.lock"),
            text.replace("alice@example.com", "bob@example.com"),
        )
        .unwrap();
        assert_eq!(p.codes(), [Code::Signature]);
    }

    #[test]
    fn lock_signed_by_a_key_outside_allowed_signers_is_rejected() {
        let p = Project::new();
        p.write("ledger", LEDGER);
        let attacker = make_key(p.keys.dir.path(), "attacker");
        let mut opts = p.opts();
        opts.key = SigningKey::Path(attacker);
        let err = seal(p.root(), &p.plan(), &opts, &HumanApproval::unchecked()).unwrap_err();
        assert_eq!(err.code, Code::Signature);
        assert!(err.fix.unwrap().contains("allowed_signers"));
        assert!(
            !p.root().join("writ.lock").exists(),
            "nothing may be written on failure"
        );
        assert!(!p.root().join(".writ/sealed").exists());
    }

    #[test]
    fn forged_lock_signed_by_an_attacker_key_fails_verification() {
        let p = Project::new();
        p.write("ledger", LEDGER);
        p.seal();
        // Re-sign the same content with a key that is not in allowed_signers, keeping the principal.
        let attacker = make_key(p.keys.dir.path(), "attacker");
        let lock = load_lock(p.root()).unwrap().unwrap();
        let unsigned = Lock::unsigned(
            &lock.writ_version,
            &lock.signer,
            &lock.timestamp,
            lock.contracts.clone(),
        );
        let sig = ssh::sign(unsigned.payload().as_bytes(), &SigningKey::Path(attacker)).unwrap();
        write_lock(p.root(), &unsigned.with_signature(&sig)).unwrap();
        assert_eq!(p.codes(), [Code::Signature]);
    }

    #[test]
    fn malformed_lock_is_reported_as_e_seal_lock() {
        let p = Project::new();
        p.write("ledger", LEDGER);
        fs::write(p.root().join("writ.lock"), "this is not toml = = =").unwrap();
        let codes = p.codes();
        assert_eq!(codes, [Code::Lock, Code::Unsealed]);
        assert_eq!(p.verify().signature, SignatureState::Invalid);
        // Re-sealing still works and says why the old lock was ignored.
        let plan = p.plan();
        assert!(plan.warnings[0].contains("ignoring"));
        p.seal();
        assert!(p.verify().is_clean());
    }

    #[test]
    fn file_changed_between_plan_and_seal_is_refused() {
        let p = Project::new();
        p.write("ledger", LEDGER);
        let plan = p.plan();
        p.write("ledger", "writ ledger\n\nfn sneaky() -> int\n");
        let err = seal(p.root(), &plan, &p.opts(), &HumanApproval::unchecked()).unwrap_err();
        assert_eq!(err.code, Code::Changed);
        assert!(!p.root().join("writ.lock").exists());
    }

    #[test]
    fn resealing_prunes_sealed_copies_of_removed_contracts() {
        let p = Project::new();
        p.write("ledger", LEDGER);
        p.write("money", "writ money\n");
        p.seal();
        assert!(p.root().join(".writ/sealed/money.writ").is_file());
        fs::remove_file(p.root().join("contracts/money.writ")).unwrap();
        p.seal();
        assert!(!p.root().join(".writ/sealed/money.writ").exists());
        assert!(p.verify().is_clean());
    }

    #[test]
    fn unverified_previous_seal_is_flagged_in_the_plan() {
        let p = Project::new();
        p.write("ledger", LEDGER);
        p.seal();
        p.write("ledger", "writ ledger\n\nfn other() -> int\n");
        let other_keys = test_keys("alice@example.com");
        let plan = plan_seal(p.root(), &p.contracts(), &other_keys.allowed).unwrap();
        assert!(
            plan.warnings
                .iter()
                .any(|w| w.contains("unverified baseline")),
            "{:?}",
            plan.warnings
        );
    }

    #[test]
    fn missing_sealed_copy_means_no_baseline() {
        let p = Project::new();
        p.write("ledger", LEDGER);
        p.seal();
        fs::remove_file(p.root().join(".writ/sealed/ledger.writ")).unwrap();
        p.write("ledger", "writ ledger\n\nfn other() -> int\n");
        let c = &p.plan().contracts[0];
        assert!(c.baseline_unavailable);
        assert!(c.diff.is_none());
    }

    #[test]
    fn sealing_nothing_is_an_error() {
        let p = Project::new();
        let err = seal(p.root(), &p.plan(), &p.opts(), &HumanApproval::unchecked()).unwrap_err();
        assert_eq!(err.code, Code::Lock);
    }

    #[test]
    fn duplicate_module_names_are_refused() {
        let p = Project::new();
        p.write("a", "writ a\n");
        fs::create_dir_all(p.root().join("contracts/sub")).unwrap();
        fs::write(p.root().join("contracts/sub/a.writ"), "writ a\n").unwrap();
        let err = plan_seal(p.root(), &p.contracts(), &p.keys.allowed).unwrap_err();
        assert_eq!(err.code, Code::Lock);
    }

    #[test]
    fn invisible_and_direction_changing_characters_are_flagged_in_the_plan() {
        let p = Project::new();
        p.write(
            "ledger",
            "writ ledger\n\nfn fee(x: int) -> int  # \u{202E}evil\n",
        );
        p.write(
            "money",
            "writ money\n\nlaw z:\n    forall a: str\n    a == \"a\u{200B}b\"\n",
        );
        p.write("clean", "writ clean\n");
        let plan = p.plan();
        let text = plan.warnings.join("\n");
        assert!(
            text.contains("contracts/ledger.writ:3:26 contains U+202E"),
            "{text}"
        );
        assert!(
            text.contains("contracts/money.writ:5:12 contains U+200B"),
            "{text}"
        );
        assert!(!text.contains("clean.writ"), "{text}");
        // Flagging is advice for the human: sealing still works.
        assert!(plan.contracts.len() == 3);
    }

    #[test]
    fn ordinary_unicode_text_is_not_flagged() {
        assert!(
            find_invisible_chars("writ x\n# caf\u{e9} \u{1F600} \u{4e2d}\u{6587}\n\tx\r\n")
                .is_empty()
        );
        assert_eq!(find_invisible_chars("a\u{7}b").len(), 1);
    }

    #[test]
    fn unchanged_reseal_reports_no_changes() {
        let p = Project::new();
        p.write("ledger", LEDGER);
        p.seal();
        let plan = p.plan();
        assert!(!plan.has_changes());
        assert_eq!(plan.contracts[0].status, PlanStatus::Unchanged);
        assert!(plan.render_diffs().is_empty());
    }
}
