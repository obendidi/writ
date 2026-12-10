//! `writ.lock`: content hashes of sealed contracts plus an SSH signature by a human approver.
//! See `docs/trust.md` (owner: seal + integrations).
//!
//! Layers, from the bottom:
//!
//! - [`lock`]: the `writ.lock` model, its TOML form, and the canonical signing payload.
//! - [`ssh`]: signing and verifying through `ssh-keygen -Y`; no cryptography of our own.
//! - [`seal`]: plan a seal (hash and diff), perform it, detect drift and bad signatures.
//! - [`tty`]: the "only a human can seal" guard and the approval token `seal` requires.
//! - [`diff`]: unified diffs for seal-time review.
//! - [`sandbox`]: command lines that run the runtimes with no network and no writes outside a
//!   scratch directory.
//!
//! The CLI commands are thin wrappers: `writ seal` = [`tty::HumanApproval::from_terminal`] →
//! [`seal::plan_seal`] → show → confirm → [`seal::seal`]; `writ verify --ci` and `writ status` =
//! [`seal::verify_seal`].

pub mod diff;
pub mod error;
pub mod lock;
pub mod sandbox;
pub mod seal;
pub mod ssh;
pub mod tty;
pub mod util;

pub use diff::unified_diff;
pub use error::{Code, SealDiagnostic, SealError};
pub use lock::{
    CONFIG_FILE, ContractEntry, FileEntry, LOCK_FILE, LOCK_FORMAT, Lock, NAMESPACE,
    is_valid_module, load_lock, validate_project_id, write_lock,
};
pub use seal::{
    ConfigStatus, ContractFile, ContractState, ContractStatus, PlanStatus, PlannedConfig,
    PlannedContract, RemovedContract, SEALED_DIR, SealOptions, SealPlan, SealReport,
    SignatureState, add_project_id, check_config, check_drift, discover_contracts,
    find_invisible_chars, new_project_id, plan_seal, read_project_id, read_sealed_config,
    read_sealed_copy, seal, sealed_config_path, sealed_copy_path, verify_lock_signature,
    verify_seal,
};
pub use ssh::{
    SigningKey, allowed_signers_line, public_key, resolve_principal, resolve_signing_key,
};
pub use tty::{HumanApproval, NO_TTY_MESSAGE, check_tty, require_human_terminal};
pub use util::{escape_control, now_rfc3339, sha256_hex};

/// Version recorded in `writ.lock` (the workspace version).
pub const WRIT_VERSION: &str = env!("CARGO_PKG_VERSION");
