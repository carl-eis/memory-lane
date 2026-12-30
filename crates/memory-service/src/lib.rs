//! What works beside the core: the model for search by meaning, and (for the daemon)
//! the service that keeps documents indexed and runs the extractor.

pub mod chats;
pub mod embed;
pub mod extract;
pub mod service;

use std::io;
use std::path::Path;

use memory_core::{Memory, files, git};

/// Bring a project's documents and the links they make in step with its folder. Returns how
/// many sections are new.
pub fn index(memory: &mut Memory, root: &Path) -> io::Result<usize> {
    if !root.is_dir() {
        // An unplugged drive is not a project without documents.
        return Err(io::Error::other(format!("{} is not there", root.display())));
    }
    let settings = memory.settings();
    let all = files::list(root);
    let (documents, _) = files::documents(root, &all, &settings);
    let sections = files::read(root, &documents);
    let new = memory.sync_docs(&sections, &git::document_dates(root), &settings)?;
    memory.set_links("derived", &files::mention_links(&sections, &all))?;
    Ok(new)
}
