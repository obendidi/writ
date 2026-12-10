//! The `writ.lock` model: its TOML form and the canonical payload that the signature covers.
//!
//! The signature covers a payload built from the parsed fields, never from the TOML text, so
//! comments, whitespace, and key order in the file do not matter and cannot hide anything.

use crate::error::{Code, SealError};
use crate::util::atomic_write;
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::Path;

/// File name of the lock, at the project root.
pub const LOCK_FILE: &str = "writ.lock";
/// The lock format this crate reads and writes.
pub const LOCK_FORMAT: u32 = 2;
/// SSH signature namespace for `writ.lock`. Signatures made for another namespace do not verify.
pub const NAMESPACE: &str = "writ-seal";
/// First line of the signing payload; separates this document type from anything else signed with
/// the same key.
pub const PAYLOAD_HEADER: &str = "writ.lock v2";
/// The project settings file, sealed together with the contracts.
pub const CONFIG_FILE: &str = "writ.toml";

const ARMOR_BEGIN: &str = "-----BEGIN SSH SIGNATURE-----";
const ARMOR_END: &str = "-----END SSH SIGNATURE-----";

/// One sealed contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ContractEntry {
    /// Module name (the file stem).
    pub module: String,
    /// Path relative to the project root, with `/` separators.
    pub path: String,
    /// Lowercase hex SHA-256 of the file bytes.
    pub sha256: String,
}

/// A sealed file that is not a contract: `writ.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileEntry {
    /// Path relative to the project root, with `/` separators.
    pub path: String,
    /// Lowercase hex SHA-256 of the file bytes.
    pub sha256: String,
}

/// A parsed `writ.lock`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Lock {
    pub format: u32,
    /// Version of `writ` that sealed. Informational; covered by the signature.
    pub writ_version: String,
    /// SSH principal that signed; must appear in `allowed_signers`.
    pub signer: String,
    /// `YYYY-MM-DDTHH:MM:SSZ`.
    pub timestamp: String,
    /// The project this lock belongs to: `[writ] project` in `writ.toml`. A lock sealed for
    /// another project does not verify here.
    pub project: String,
    /// `writ.toml`, which decides how verification runs, is sealed with the contracts.
    pub config: FileEntry,
    /// Sealed contracts, sorted by module.
    pub contracts: Vec<ContractEntry>,
    /// Armored SSH signature (`-----BEGIN SSH SIGNATURE-----` ...) over [`Lock::payload`].
    pub signature: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawLock {
    format: u32,
    writ_version: String,
    signer: String,
    timestamp: String,
    project: String,
    signature: String,
    config: RawFile,
    #[serde(default)]
    contract: Vec<RawEntry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFile {
    path: String,
    sha256: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEntry {
    module: String,
    path: String,
    sha256: String,
}

impl Lock {
    /// Build an unsigned lock. `contracts` are sorted by module; the signature is empty until
    /// [`Lock::with_signature`].
    pub fn unsigned(
        writ_version: &str,
        signer: &str,
        timestamp: &str,
        project: &str,
        config: FileEntry,
        mut contracts: Vec<ContractEntry>,
    ) -> Self {
        contracts.sort_by(|a, b| a.module.cmp(&b.module).then_with(|| a.path.cmp(&b.path)));
        Lock {
            format: LOCK_FORMAT,
            writ_version: writ_version.to_string(),
            signer: signer.to_string(),
            timestamp: timestamp.to_string(),
            project: project.to_string(),
            config,
            contracts,
            signature: String::new(),
        }
    }

    pub fn with_signature(mut self, signature: &str) -> Self {
        self.signature = signature.trim().to_string();
        self
    }

    /// The exact bytes the signature covers. Deterministic: fixed header, fixed field order,
    /// contracts sorted by module then path, free-text fields JSON-quoted so no value can add a
    /// line.
    pub fn payload(&self) -> String {
        let mut contracts: Vec<&ContractEntry> = self.contracts.iter().collect();
        contracts.sort_by(|a, b| a.module.cmp(&b.module).then_with(|| a.path.cmp(&b.path)));
        let mut out = String::new();
        let _ = writeln!(out, "{PAYLOAD_HEADER}");
        let _ = writeln!(out, "format: {}", self.format);
        let _ = writeln!(out, "writ_version: {}", json_quote(&self.writ_version));
        let _ = writeln!(out, "signer: {}", json_quote(&self.signer));
        let _ = writeln!(out, "timestamp: {}", json_quote(&self.timestamp));
        let _ = writeln!(out, "project: {}", json_quote(&self.project));
        let _ = writeln!(
            out,
            "config: {} {}",
            self.config.sha256,
            json_quote(&self.config.path)
        );
        for c in contracts {
            let _ = writeln!(
                out,
                "contract: {} {} {}",
                json_quote(&c.module),
                c.sha256,
                json_quote(&c.path)
            );
        }
        out
    }

    /// The entry for a root-relative contract path.
    pub fn find(&self, path: &str) -> Option<&ContractEntry> {
        self.contracts.iter().find(|c| c.path == path)
    }

    /// Root-relative paths of every sealed contract.
    pub fn sealed_paths(&self) -> impl Iterator<Item = &str> {
        self.contracts.iter().map(|c| c.path.as_str())
    }

    /// The TOML written to `writ.lock`. Keys before tables: the signature is a top-level key.
    pub fn to_toml(&self) -> String {
        let mut out = String::new();
        out.push_str(
            "# Written by `writ seal`. The signature covers every field in this file; do not edit by hand.\n",
        );
        let _ = writeln!(out, "format = {}", self.format);
        let _ = writeln!(out, "writ_version = {}", toml_quote(&self.writ_version));
        let _ = writeln!(out, "signer = {}", toml_quote(&self.signer));
        let _ = writeln!(out, "timestamp = {}", toml_quote(&self.timestamp));
        let _ = writeln!(out, "project = {}", toml_quote(&self.project));
        let _ = writeln!(out, "signature = '''\n{}\n'''", self.signature.trim());
        out.push_str("\n[config]\n");
        let _ = writeln!(out, "path = {}", toml_quote(&self.config.path));
        let _ = writeln!(out, "sha256 = {}", toml_quote(&self.config.sha256));
        for c in &self.contracts {
            out.push('\n');
            out.push_str("[[contract]]\n");
            let _ = writeln!(out, "module = {}", toml_quote(&c.module));
            let _ = writeln!(out, "path = {}", toml_quote(&c.path));
            let _ = writeln!(out, "sha256 = {}", toml_quote(&c.sha256));
        }
        out
    }

    /// Parse and validate. Unknown fields, bad hashes, odd paths, and duplicate contracts are
    /// `E_SEAL_LOCK`.
    pub fn parse(text: &str) -> Result<Lock, SealError> {
        let raw: RawLock = toml::from_str(text).map_err(|e| {
            SealError::new(Code::Lock, format!("{LOCK_FILE} is not valid: {e}")).with_fix(
                "restore writ.lock from version control or ask the human to run `writ seal`",
            )
        })?;
        if raw.format != LOCK_FORMAT {
            return Err(SealError::new(
                Code::Lock,
                format!(
                    "{LOCK_FILE} has format {}, this writ reads format {LOCK_FORMAT}",
                    raw.format
                ),
            )
            .with_fix("use the writ version that sealed this project, or re-seal with this one"));
        }
        validate_text("writ_version", &raw.writ_version)?;
        validate_principal(&raw.signer).map_err(|e| lock_error(e.message))?;
        validate_timestamp(&raw.timestamp)?;
        validate_project_id(&raw.project).map_err(|e| lock_error(e.message))?;
        validate_sha256(&raw.config.sha256)?;
        if raw.config.path != CONFIG_FILE {
            return Err(lock_error(format!(
                "the sealed settings file must be `{CONFIG_FILE}`, not `{}`",
                raw.config.path
            )));
        }
        let signature = raw.signature.trim().to_string();
        validate_armor(&signature)?;

        let mut contracts = Vec::with_capacity(raw.contract.len());
        for entry in raw.contract {
            validate_module(&entry.module)?;
            validate_rel_path(&entry.path)?;
            validate_sha256(&entry.sha256)?;
            let stem = Path::new(&entry.path)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            if stem != entry.module || !entry.path.ends_with(".writ") {
                return Err(lock_error(format!(
                    "contract `{}` does not match its path `{}` (module is the file stem of a .writ file)",
                    entry.module, entry.path
                )));
            }
            contracts.push(ContractEntry {
                module: entry.module,
                path: entry.path,
                sha256: entry.sha256,
            });
        }
        for (i, a) in contracts.iter().enumerate() {
            if contracts[..i]
                .iter()
                .any(|b| b.module == a.module || b.path == a.path)
            {
                return Err(lock_error(format!(
                    "contract `{}` ({}) is listed twice",
                    a.module, a.path
                )));
            }
        }
        contracts.sort_by(|a, b| a.module.cmp(&b.module));
        Ok(Lock {
            format: raw.format,
            writ_version: raw.writ_version,
            signer: raw.signer,
            timestamp: raw.timestamp,
            project: raw.project,
            config: FileEntry {
                path: raw.config.path,
                sha256: raw.config.sha256,
            },
            contracts,
            signature,
        })
    }
}

/// Read `<root>/writ.lock`. `Ok(None)` when it does not exist.
pub fn load_lock(root: &Path) -> Result<Option<Lock>, SealError> {
    let path = root.join(LOCK_FILE);
    match fs::read_to_string(&path) {
        Ok(text) => Lock::parse(&text).map(Some),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(SealError::io("read", &path, &e)),
    }
}

/// Write `<root>/writ.lock` atomically.
pub fn write_lock(root: &Path, lock: &Lock) -> Result<(), SealError> {
    atomic_write(&root.join(LOCK_FILE), lock.to_toml().as_bytes())
}

fn lock_error(message: String) -> SealError {
    SealError::new(Code::Lock, format!("{LOCK_FILE}: {message}"))
}

fn json_quote(s: &str) -> String {
    serde_json::to_string(s).expect("serializing a string cannot fail")
}

fn toml_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04X}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Free-text fields: non-empty, bounded, no control characters.
fn validate_text(field: &str, value: &str) -> Result<(), SealError> {
    if value.is_empty() || value.len() > 128 || value.chars().any(char::is_control) {
        return Err(lock_error(format!(
            "{field} is empty, too long, or has control characters"
        )));
    }
    Ok(())
}

/// `[A-Za-z_][A-Za-z0-9_]*`, the language's identifier rule.
pub fn is_valid_module(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

pub(crate) fn validate_module(name: &str) -> Result<(), SealError> {
    if is_valid_module(name) {
        Ok(())
    } else {
        Err(lock_error(format!("`{name}` is not a valid module name")))
    }
}

/// SSH principal: letters, digits, and `._@+-`, not starting with `-`, at most 128 bytes. The
/// restriction keeps the value safe as a command-line argument and as a payload field.
pub fn validate_principal(principal: &str) -> Result<(), SealError> {
    let ok = !principal.is_empty()
        && principal.len() <= 128
        && !principal.starts_with('-')
        && principal
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._@+-".contains(c));
    if ok {
        Ok(())
    } else {
        Err(SealError::new(
            Code::Key,
            format!("signer principal `{principal}` must use only letters, digits, and . _ @ + -"),
        ))
    }
}

/// Project id: letters, digits, `.`, `_`, `-`, 8 to 128 characters.
pub fn validate_project_id(id: &str) -> Result<(), SealError> {
    let ok = (8..=128).contains(&id.len())
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c));
    if ok {
        Ok(())
    } else {
        Err(SealError::new(
            Code::Project,
            format!("project id `{id}` must be 8 to 128 letters, digits, and . _ -"),
        ))
    }
}

fn validate_timestamp(ts: &str) -> Result<(), SealError> {
    let b = ts.as_bytes();
    let shape = b.len() == 20
        && b[4] == b'-'
        && b[7] == b'-'
        && b[10] == b'T'
        && b[13] == b':'
        && b[16] == b':'
        && b[19] == b'Z'
        && b.iter()
            .enumerate()
            .all(|(i, c)| matches!(i, 4 | 7 | 10 | 13 | 16 | 19) || c.is_ascii_digit());
    if shape {
        Ok(())
    } else {
        Err(lock_error(format!(
            "timestamp `{ts}` is not YYYY-MM-DDTHH:MM:SSZ"
        )))
    }
}

fn validate_sha256(hash: &str) -> Result<(), SealError> {
    if hash.len() == 64 && hash.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')) {
        Ok(())
    } else {
        Err(lock_error(format!(
            "sha256 `{hash}` is not 64 lowercase hex digits"
        )))
    }
}

/// Root-relative path with `/` separators: no empty, `.` or `..` components, no leading slash,
/// no backslashes or control characters.
pub fn validate_rel_path(path: &str) -> Result<(), SealError> {
    let bad_component = path
        .split('/')
        .any(|part| part.is_empty() || part == "." || part == "..");
    if path.is_empty()
        || path.len() > 512
        || path.contains('\\')
        || path.chars().any(char::is_control)
        || bad_component
    {
        return Err(lock_error(format!(
            "path `{path}` must be relative to the project root, use `/`, and not contain `..`"
        )));
    }
    Ok(())
}

fn validate_armor(signature: &str) -> Result<(), SealError> {
    let lines: Vec<&str> = signature.lines().collect();
    let ok = lines.len() >= 3
        && lines.first() == Some(&ARMOR_BEGIN)
        && lines.last() == Some(&ARMOR_END)
        && lines[1..lines.len() - 1].iter().all(|l| {
            !l.is_empty()
                && l.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'+' || c == b'/' || c == b'=')
        });
    if ok {
        Ok(())
    } else {
        Err(SealError::new(
            Code::Signature,
            format!("{LOCK_FILE} has no armored SSH signature"),
        )
        .with_fix("ask the human to run `writ seal`"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) const FAKE_SIG: &str = "-----BEGIN SSH SIGNATURE-----\nU1NIU0lHAAAAAQAAADMAAAALc3NoLWVkMjU1MTkAAAAg\n-----END SSH SIGNATURE-----";

    fn entry(module: &str, byte: u8) -> ContractEntry {
        ContractEntry {
            module: module.into(),
            path: format!("contracts/{module}.writ"),
            sha256: format!("{byte:02x}").repeat(32),
        }
    }

    fn sample() -> Lock {
        Lock::unsigned(
            "0.1.0",
            "alice@example.com",
            "2026-12-10T12:00:00Z",
            "proj-0123456789abcdef",
            FileEntry {
                path: "writ.toml".into(),
                sha256: "ef".repeat(32),
            },
            vec![entry("ledger", 0xab), entry("money", 0xcd)],
        )
        .with_signature(FAKE_SIG)
    }

    #[test]
    fn toml_round_trips() {
        let lock = sample();
        let parsed = Lock::parse(&lock.to_toml()).unwrap();
        assert_eq!(parsed, lock);
    }

    #[test]
    fn payload_is_deterministic_and_sorted() {
        let a = sample();
        let mut b = sample();
        b.contracts.reverse();
        assert_eq!(a.payload(), b.payload());
        assert_eq!(
            a.payload(),
            format!(
                "writ.lock v2\nformat: 2\nwrit_version: \"0.1.0\"\nsigner: \"alice@example.com\"\n\
                 timestamp: \"2026-12-10T12:00:00Z\"\n\
                 project: \"proj-0123456789abcdef\"\n\
                 config: {} \"writ.toml\"\n\
                 contract: \"ledger\" {} \"contracts/ledger.writ\"\n\
                 contract: \"money\" {} \"contracts/money.writ\"\n",
                "ef".repeat(32),
                "ab".repeat(32),
                "cd".repeat(32)
            )
        );
    }

    #[test]
    fn payload_covers_every_field() {
        let base = sample().payload();
        let mut v = sample();
        v.writ_version = "0.2.0".into();
        assert_ne!(v.payload(), base);
        let mut s = sample();
        s.signer = "bob@example.com".into();
        assert_ne!(s.payload(), base);
        let mut t = sample();
        t.timestamp = "2026-12-11T12:00:00Z".into();
        assert_ne!(t.payload(), base);
        let mut h = sample();
        h.contracts[0].sha256 = "00".repeat(32);
        assert_ne!(h.payload(), base);
        let mut p = sample();
        p.contracts[0].path = "contracts/other/ledger.writ".into();
        assert_ne!(p.payload(), base);
        let mut c = sample();
        c.contracts.pop();
        assert_ne!(c.payload(), base);
        let mut proj = sample();
        proj.project = "another-project-id".into();
        assert_ne!(proj.payload(), base);
        let mut cfg = sample();
        cfg.config.sha256 = "00".repeat(32);
        assert_ne!(cfg.payload(), base);
    }

    #[test]
    fn hand_edits_to_formatting_do_not_change_the_payload() {
        let lock = sample();
        let text = format!(
            "# extra comment\n\n{}",
            lock.to_toml().replace("format = 2", "format   =   2")
        );
        assert_eq!(Lock::parse(&text).unwrap().payload(), lock.payload());
    }

    #[test]
    fn rejects_unknown_fields_and_bad_values() {
        let good = sample().to_toml();
        let with_extra = format!("extra = 1\n{good}");
        assert_eq!(Lock::parse(&with_extra).unwrap_err().code, Code::Lock);

        let bad_hash = good.replace(&"ab".repeat(32), "xyz");
        assert_eq!(Lock::parse(&bad_hash).unwrap_err().code, Code::Lock);

        let bad_path = good.replace("contracts/ledger.writ", "../ledger.writ");
        assert_eq!(Lock::parse(&bad_path).unwrap_err().code, Code::Lock);

        let wrong_module = good.replace("module = \"ledger\"", "module = \"other\"");
        assert_eq!(Lock::parse(&wrong_module).unwrap_err().code, Code::Lock);

        let future = good.replace("format = 2", "format = 3");
        assert_eq!(Lock::parse(&future).unwrap_err().code, Code::Lock);

        let no_sig = good.replace(FAKE_SIG, "nope");
        assert_eq!(Lock::parse(&no_sig).unwrap_err().code, Code::Signature);

        let old_format = good.replace("format = 2", "format = 1");
        assert_eq!(Lock::parse(&old_format).unwrap_err().code, Code::Lock);

        let bad_project = good.replace("proj-0123456789abcdef", "x");
        assert_eq!(Lock::parse(&bad_project).unwrap_err().code, Code::Lock);

        let wrong_config = good.replace("path = \"writ.toml\"", "path = \"other.toml\"");
        assert_eq!(Lock::parse(&wrong_config).unwrap_err().code, Code::Lock);

        let bad_signer = good.replace("alice@example.com", "al ice");
        assert_eq!(Lock::parse(&bad_signer).unwrap_err().code, Code::Lock);
    }

    #[test]
    fn rejects_duplicate_contracts() {
        let mut lock = sample();
        lock.contracts.push(entry("ledger", 0x01));
        let err = Lock::parse(&lock.to_toml()).unwrap_err();
        assert_eq!(err.code, Code::Lock);
        assert!(err.message.contains("twice"));
    }

    #[test]
    fn path_and_principal_validation() {
        for ok in ["contracts/a.writ", "a.writ", "x/y/z.writ"] {
            assert!(validate_rel_path(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "/abs.writ",
            "a//b.writ",
            "a/./b.writ",
            "../a.writ",
            "a\\b.writ",
            "a\n.writ",
        ] {
            assert!(validate_rel_path(bad).is_err(), "{bad:?}");
        }
        for ok in ["alice@example.com", "a-b_c.d+e"] {
            assert!(validate_principal(ok).is_ok(), "{ok}");
        }
        for bad in ["", "-x", "a b", "a\nb", "a,b", "a*"] {
            assert!(validate_principal(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn load_and_write_use_the_root() {
        let dir = crate::util::TempDir::new("writ-seal-lock").unwrap();
        assert_eq!(load_lock(dir.path()).unwrap(), None);
        write_lock(dir.path(), &sample()).unwrap();
        assert_eq!(load_lock(dir.path()).unwrap(), Some(sample()));
    }
}
