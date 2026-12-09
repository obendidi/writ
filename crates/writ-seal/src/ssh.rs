//! Signing and verification through `ssh-keygen -Y sign|verify`. No cryptography lives in this
//! crate: it only builds command lines and reads exit status and output.

use crate::error::{Code, SealError};
use crate::lock::{NAMESPACE, validate_principal};
use crate::util::TempDir;
use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Where the signing key comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SigningKey {
    /// A key file passed to `ssh-keygen -f`: a private key, or a public key whose private half
    /// lives in the SSH agent or on a security key.
    Path(PathBuf),
    /// A literal public key (`git config user.signingkey "key::ssh-ed25519 AAAA..."`); signing is
    /// delegated to the SSH agent.
    Literal(String),
}

/// `/usr/bin/ssh-keygen` when it exists, else the one on `PATH`. Preferring the system binary
/// means a `ssh-keygen` planted earlier on `PATH` cannot answer for it.
fn ssh_keygen() -> OsString {
    #[cfg(unix)]
    if Path::new("/usr/bin/ssh-keygen").is_file() {
        return OsString::from("/usr/bin/ssh-keygen");
    }
    OsString::from("ssh-keygen")
}

/// Pick the signing key: `explicit` if given, else `git config user.signingkey` in `project_root`.
pub fn resolve_signing_key(
    explicit: Option<&Path>,
    project_root: &Path,
) -> Result<SigningKey, SealError> {
    if let Some(path) = explicit {
        return key_from_path(&expand_tilde(path), project_root);
    }
    let configured = git_config(project_root, "user.signingkey").ok_or_else(|| {
        SealError::new(Code::Key, "no signing key configured")
            .with_fix("pass --key <path> or run `git config user.signingkey ~/.ssh/<key>`")
    })?;
    parse_git_signing_key(&configured, project_root)
}

/// Interpret a `user.signingkey` value the way git does for SSH signing.
pub fn parse_git_signing_key(value: &str, project_root: &Path) -> Result<SigningKey, SealError> {
    let value = value.trim();
    if let Some(literal) = value.strip_prefix("key::") {
        return Ok(SigningKey::Literal(literal.trim().to_string()));
    }
    if ["ssh-", "sk-ssh-", "ecdsa-sha2-", "sk-ecdsa-"]
        .iter()
        .any(|p| value.starts_with(p))
    {
        return Ok(SigningKey::Literal(value.to_string()));
    }
    key_from_path(&expand_tilde(Path::new(value)), project_root)
}

fn key_from_path(path: &Path, project_root: &Path) -> Result<SigningKey, SealError> {
    let full = if path.is_absolute() {
        path.to_path_buf()
    } else {
        project_root.join(path)
    };
    if full.is_file() {
        Ok(SigningKey::Path(full))
    } else {
        Err(SealError::new(
            Code::Key,
            format!("signing key {} does not exist", full.display()),
        ))
    }
}

fn expand_tilde(path: &Path) -> PathBuf {
    if let Ok(rest) = path.strip_prefix("~")
        && let Some(home) = std::env::var_os("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    path.to_path_buf()
}

fn git_config(project_root: &Path, key: &str) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(project_root)
        .args(["config", "--get", key])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let value = String::from_utf8(out.stdout).ok()?.trim().to_string();
    (!value.is_empty()).then_some(value)
}

/// The principal to sign as: `explicit`, else `git config user.email`.
pub fn resolve_principal(explicit: Option<&str>, project_root: &Path) -> Result<String, SealError> {
    let principal = match explicit {
        Some(p) => p.to_string(),
        None => git_config(project_root, "user.email").ok_or_else(|| {
            SealError::new(Code::Key, "no signer principal configured").with_fix(
                "pass --signer <principal> or run `git config user.email you@example.com`; \
                 it must match a line in allowed_signers",
            )
        })?,
    };
    validate_principal(&principal)?;
    Ok(principal)
}

/// The public key text (`ssh-ed25519 AAAA...`) for a signing key.
pub fn public_key(key: &SigningKey) -> Result<String, SealError> {
    match key {
        SigningKey::Literal(text) => Ok(key_fields(text)),
        SigningKey::Path(path) => {
            if let Ok(text) = fs::read_to_string(path)
                && is_public_key_text(&text)
            {
                return Ok(key_fields(&text));
            }
            let out = Command::new(ssh_keygen())
                .arg("-y")
                .arg("-f")
                .arg(path)
                .stdin(Stdio::null())
                .output()
                .map_err(tool_error)?;
            if !out.status.success() {
                return Err(SealError::new(
                    Code::Key,
                    format!(
                        "cannot read the public key of {}: {}",
                        path.display(),
                        String::from_utf8_lossy(&out.stderr).trim()
                    ),
                ));
            }
            Ok(key_fields(&String::from_utf8_lossy(&out.stdout)))
        }
    }
}

fn is_public_key_text(text: &str) -> bool {
    let first = text.split_whitespace().next().unwrap_or("");
    first.starts_with("ssh-") || first.starts_with("sk-") || first.starts_with("ecdsa-")
}

/// First two fields (`type base64`) of a public key line, dropping the comment.
fn key_fields(text: &str) -> String {
    text.lines()
        .next()
        .unwrap_or("")
        .split_whitespace()
        .take(2)
        .collect::<Vec<_>>()
        .join(" ")
}

/// A line for `.writ/allowed_signers`, limited to the seal namespace.
pub fn allowed_signers_line(principal: &str, public_key: &str) -> String {
    format!(
        "{principal} namespaces=\"{NAMESPACE}\" {}",
        key_fields(public_key)
    )
}

/// Sign `payload` and return the armored SSH signature.
pub fn sign(payload: &[u8], key: &SigningKey) -> Result<String, SealError> {
    let scratch;
    let (path, use_agent) = match key {
        SigningKey::Path(path) => (path.clone(), false),
        SigningKey::Literal(text) => {
            scratch = TempDir::new("writ-seal-key").map_err(|e| {
                SealError::new(Code::Io, format!("cannot create a temp directory: {e}"))
            })?;
            let file = scratch.path().join("signing_key.pub");
            fs::write(&file, format!("{}\n", text.trim()))
                .map_err(|e| SealError::io("write", &file, &e))?;
            (file, true)
        }
    };
    let mut cmd = Command::new(ssh_keygen());
    cmd.args(["-Y", "sign", "-n", NAMESPACE]);
    if use_agent {
        cmd.arg("-U");
    }
    cmd.arg("-f").arg(&path);
    let out = run_with_stdin(cmd, payload)?;
    let signature = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !out.status.success() || !signature.starts_with("-----BEGIN SSH SIGNATURE-----") {
        return Err(SealError::new(
            Code::Key,
            format!(
                "ssh-keygen could not sign with {}: {}",
                path.display(),
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        )
        .with_fix(
            "check that the key exists and, for agent or security keys, that it is loaded and \
             that you confirm the signature prompt",
        ));
    }
    Ok(signature)
}

/// Verify `signature` over `payload` for `principal` against the `allowed_signers` file, in the
/// seal namespace.
pub fn verify(
    payload: &[u8],
    signature: &str,
    allowed_signers: &Path,
    principal: &str,
) -> Result<(), SealError> {
    validate_principal(principal).map_err(|e| SealError::new(Code::Signature, e.message))?;
    if !allowed_signers.is_file() {
        return Err(SealError::new(
            Code::Signature,
            format!("allowed_signers file {} not found", allowed_signers.display()),
        )
        .with_fix(
            "create it with one line per approver: `<principal> namespaces=\"writ-seal\" <public key>`",
        ));
    }
    let dir = TempDir::new("writ-seal-verify")
        .map_err(|e| SealError::new(Code::Io, format!("cannot create a temp directory: {e}")))?;
    let sig_file = dir.path().join("lock.sig");
    fs::write(&sig_file, format!("{}\n", signature.trim()))
        .map_err(|e| SealError::io("write", &sig_file, &e))?;

    let mut cmd = Command::new(ssh_keygen());
    cmd.args(["-Y", "verify", "-n", NAMESPACE, "-I", principal])
        .arg("-f")
        .arg(allowed_signers)
        .arg("-s")
        .arg(&sig_file);
    let out = run_with_stdin(cmd, payload)?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let expected = format!("Good \"{NAMESPACE}\" signature for {principal} ");
    if out.status.success() && stdout.starts_with(&expected) {
        return Ok(());
    }
    let detail = String::from_utf8_lossy(&out.stderr).trim().to_string();
    let detail = if detail.is_empty() {
        stdout.trim().to_string()
    } else {
        detail
    };
    Err(SealError::new(
        Code::Signature,
        format!(
            "signature on writ.lock does not verify for `{principal}` against {}: {detail}",
            allowed_signers.display()
        ),
    )
    .with_fix(
        "the lock was edited, signed by someone not in allowed_signers, or signed in another \
         namespace; ask the human to re-run `writ seal`",
    ))
}

fn run_with_stdin(mut cmd: Command, input: &[u8]) -> Result<std::process::Output, SealError> {
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(tool_error)?;
    let mut stdin = child.stdin.take().expect("stdin was piped");
    // The payload is a few kilobytes at most; ssh-keygen reads all of stdin before it answers.
    let write = stdin.write_all(input);
    drop(stdin);
    let out = child.wait_with_output().map_err(tool_error)?;
    if let Err(e) = write
        && e.kind() != std::io::ErrorKind::BrokenPipe
    {
        return Err(SealError::new(
            Code::Tool,
            format!("cannot feed ssh-keygen: {e}"),
        ));
    }
    Ok(out)
}

fn tool_error(e: std::io::Error) -> SealError {
    SealError::new(Code::Tool, format!("cannot run ssh-keygen: {e}"))
        .with_fix("install OpenSSH 8.0 or newer (needed for `ssh-keygen -Y`)")
}

#[cfg(test)]
pub(crate) mod testkeys {
    use super::*;

    /// A throwaway ed25519 key and a matching `allowed_signers` file.
    pub(crate) struct TestKeys {
        pub dir: TempDir,
        pub key: PathBuf,
        pub allowed: PathBuf,
        pub principal: String,
    }

    pub(crate) fn make_key(dir: &Path, name: &str) -> PathBuf {
        let key = dir.join(name);
        let status = Command::new(ssh_keygen())
            .args(["-q", "-t", "ed25519", "-N", "", "-C", name, "-f"])
            .arg(&key)
            .status()
            .expect("ssh-keygen must be installed to run the writ-seal tests");
        assert!(status.success(), "ssh-keygen -t ed25519 failed");
        key
    }

    pub(crate) fn test_keys(principal: &str) -> TestKeys {
        let dir = TempDir::new("writ-seal-keys").unwrap();
        let key = make_key(dir.path(), "signer");
        let public = fs::read_to_string(key.with_extension("pub")).unwrap();
        let allowed = dir.path().join("allowed_signers");
        fs::write(
            &allowed,
            format!("{}\n", allowed_signers_line(principal, &public)),
        )
        .unwrap();
        TestKeys {
            dir,
            key,
            allowed,
            principal: principal.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testkeys::*;
    use super::*;

    #[test]
    fn sign_then_verify_round_trip() {
        let k = test_keys("alice@example.com");
        let sig = sign(b"payload\n", &SigningKey::Path(k.key.clone())).unwrap();
        assert!(sig.starts_with("-----BEGIN SSH SIGNATURE-----"));
        verify(b"payload\n", &sig, &k.allowed, &k.principal).unwrap();
    }

    #[test]
    fn tampered_payload_fails() {
        let k = test_keys("alice@example.com");
        let sig = sign(b"payload\n", &SigningKey::Path(k.key.clone())).unwrap();
        let err = verify(b"payload!\n", &sig, &k.allowed, &k.principal).unwrap_err();
        assert_eq!(err.code, Code::Signature);
    }

    #[test]
    fn wrong_principal_fails() {
        let k = test_keys("alice@example.com");
        let sig = sign(b"p\n", &SigningKey::Path(k.key.clone())).unwrap();
        let err = verify(b"p\n", &sig, &k.allowed, "bob@example.com").unwrap_err();
        assert_eq!(err.code, Code::Signature);
    }

    #[test]
    fn signer_missing_from_allowed_signers_fails() {
        let k = test_keys("alice@example.com");
        let other = test_keys("alice@example.com");
        let sig = sign(b"p\n", &SigningKey::Path(other.key.clone())).unwrap();
        let err = verify(b"p\n", &sig, &k.allowed, &k.principal).unwrap_err();
        assert_eq!(err.code, Code::Signature);
    }

    #[test]
    fn signature_for_another_namespace_fails() {
        let k = test_keys("alice@example.com");
        let out = {
            let mut cmd = Command::new(ssh_keygen());
            cmd.args(["-Y", "sign", "-n", "git", "-f"]).arg(&k.key);
            run_with_stdin(cmd, b"p\n").unwrap()
        };
        assert!(out.status.success());
        let sig = String::from_utf8(out.stdout).unwrap();
        let err = verify(b"p\n", &sig, &k.allowed, &k.principal).unwrap_err();
        assert_eq!(err.code, Code::Signature);
    }

    #[test]
    fn missing_allowed_signers_is_a_signature_error_with_a_fix() {
        let k = test_keys("alice@example.com");
        let sig = sign(b"p\n", &SigningKey::Path(k.key.clone())).unwrap();
        let err = verify(b"p\n", &sig, &k.dir.path().join("nope"), &k.principal).unwrap_err();
        assert_eq!(err.code, Code::Signature);
        assert!(
            err.fix.unwrap().contains("allowed_signers") || err.message.contains("allowed_signers")
        );
    }

    #[test]
    fn missing_key_is_a_key_error() {
        let k = test_keys("alice@example.com");
        let err = sign(b"p\n", &SigningKey::Path(k.dir.path().join("none"))).unwrap_err();
        assert_eq!(err.code, Code::Key);
    }

    #[test]
    fn public_key_and_allowed_signers_line() {
        let k = test_keys("alice@example.com");
        let public = public_key(&SigningKey::Path(k.key.clone())).unwrap();
        assert!(public.starts_with("ssh-ed25519 "));
        assert_eq!(public.split_whitespace().count(), 2);
        let from_pub_file = public_key(&SigningKey::Path(k.key.with_extension("pub"))).unwrap();
        assert_eq!(public, from_pub_file);
        assert_eq!(
            allowed_signers_line("a@b.c", &format!("{public} comment")),
            format!("a@b.c namespaces=\"writ-seal\" {public}")
        );
    }

    #[test]
    fn git_signing_key_forms() {
        let root = Path::new("/project");
        assert_eq!(
            parse_git_signing_key("key::ssh-ed25519 AAAA x", root).unwrap(),
            SigningKey::Literal("ssh-ed25519 AAAA x".into())
        );
        assert_eq!(
            parse_git_signing_key("ssh-ed25519 AAAA", root).unwrap(),
            SigningKey::Literal("ssh-ed25519 AAAA".into())
        );
        assert_eq!(
            parse_git_signing_key("/definitely/not/here", root)
                .unwrap_err()
                .code,
            Code::Key
        );
    }
}
