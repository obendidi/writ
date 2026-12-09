//! One module per subcommand. Owners: `check`, `fmt`, `ir`, `explain` — frontend; everything else —
//! orchestration. Shared helpers go in `project.rs` (owner: orchestration).

use std::path::PathBuf;

pub mod check;
pub mod compile;
pub mod explain;
pub mod fmt;
pub mod gaps;
pub mod init;
pub mod ir;
pub mod lint;
pub mod mcp;
pub mod project;
pub mod render;
pub mod seal;
pub mod status;
pub mod verify;

/// Global options shared by every subcommand.
pub struct Ctx {
    pub root: Option<PathBuf>,
    pub json: bool,
}
