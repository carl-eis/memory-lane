//! Memory Lane's core, with no UI: what the desktop app and the agents' tools (CLI and MCP)
//! share.

use std::path::PathBuf;

pub mod chats;
pub mod db;
pub mod docs;
pub mod files;
pub mod git;
pub mod memory;
pub mod projects;
pub mod tasks;
pub mod testing;
pub mod tools;
pub mod turns;

pub use db::Db;
pub use memory::Memory;
pub use projects::{GLOBAL, Project};

/// The name of the app's folder in the user's data.
const APP_DIR: &str = "memory-lane";

/// Memory Lane's own folder in the user's data: `%APPDATA%\memory-lane` on Windows,
/// `~/Library/Application Support/memory-lane` on macOS, and `$XDG_DATA_HOME/memory-lane`
/// (or `~/.local/share/memory-lane`) elsewhere. `None` when the environment names no home.
///
/// The folder is not created.
pub fn data_dir() -> Option<PathBuf> {
    let var = |name: &str| {
        std::env::var_os(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    let base = if cfg!(windows) {
        var("APPDATA")?
    } else if cfg!(target_os = "macos") {
        var("HOME")?.join("Library").join("Application Support")
    } else {
        var("XDG_DATA_HOME").or_else(|| Some(var("HOME")?.join(".local").join("share")))?
    };
    Some(base.join(APP_DIR))
}
