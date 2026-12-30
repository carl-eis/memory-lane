//! The files of a project, and its documents.

use std::collections::{BTreeSet, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;
use std::time::UNIX_EPOCH;

use crate::docs::{Section, sections};
use crate::git;
use crate::memory::{LinkRow, Settings, Thing};

/// Folders that hold what others wrote or what a build made, for a project outside git.
const SKIP: [&str; 6] = [
    "node_modules",
    "target",
    "dist",
    "build",
    "vendor",
    "__pycache__",
];
/// The most files a project outside git is walked for.
const MOST: usize = 50_000;
/// A document larger than this is data, not something written to be read.
const LARGEST: u64 = 1024 * 1024;

/// Whether a path is a document: Markdown.
pub fn is_document(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, ext)| {
        ["md", "markdown", "mdx"]
            .iter()
            .any(|known| ext.eq_ignore_ascii_case(known))
    })
}

/// Every file of the project at `root`, from the root, with `/`: what git knows and does
/// not ignore, or, outside git, a walk that skips hidden folders and dependencies.
pub fn list(root: &Path) -> Vec<String> {
    let mut files = git::files(root).unwrap_or_else(|| {
        let mut files = Vec::new();
        walk(root, "", &mut files);
        files
    });
    files.sort();
    files.dedup();
    files
}

fn walk(dir: &Path, prefix: &str, files: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if files.len() >= MOST {
            return;
        }
        let (Ok(name), Ok(kind)) = (entry.file_name().into_string(), entry.file_type()) else {
            continue;
        };
        let path = format!("{prefix}{name}");
        if kind.is_dir() {
            if !name.starts_with('.') && !SKIP.contains(&name.as_str()) {
                walk(&entry.path(), &format!("{path}/"), files);
            }
        } else if kind.is_file() {
            files.push(path);
        }
    }
}

/// The documents among `files` that the settings allow, and a number that changes when one
/// of them is added, removed or saved.
pub fn documents(root: &Path, files: &[String], settings: &Settings) -> (Vec<String>, u64) {
    let mut hasher = DefaultHasher::new();
    let mut found = Vec::new();
    for path in files {
        if !settings.documents || !is_document(path) || settings.excludes(path) {
            continue;
        }
        let Ok(meta) = std::fs::metadata(root.join(path)) else {
            continue;
        };
        if !meta.is_file() || meta.len() > LARGEST {
            continue;
        }
        let saved = meta
            .modified()
            .ok()
            .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |at| at.as_nanos());
        (path, meta.len(), saved).hash(&mut hasher);
        found.push(path.clone());
    }
    (found, hasher.finish())
}

/// The documents, cut at their headings. One that is not text is left out.
pub fn read(root: &Path, documents: &[String]) -> Vec<Section> {
    documents
        .iter()
        .filter_map(|path| {
            let text = std::fs::read_to_string(root.join(path)).ok()?;
            Some(sections(path, text.trim_start_matches('\u{feff}')))
        })
        .flatten()
        .collect()
}

/// Which documents name which files, by the file's path from the root. No model: a path is
/// in the text or it is not.
pub fn mention_links(sections: &[Section], files: &[String]) -> Vec<LinkRow> {
    // A bare name such as `README.md` says too little.
    let known: HashSet<&str> = files
        .iter()
        .map(String::as_str)
        .filter(|f| f.contains('/'))
        .collect();
    let mut links = BTreeSet::new();
    for section in sections {
        let words = section
            .text
            .split(|c: char| c.is_whitespace() || "`'\"()[]<>{},;|*".contains(c));
        for word in words {
            let path = word
                .trim_start_matches("./")
                .trim_start_matches('/')
                .trim_end_matches(['.', ':', '!', '?']);
            // `src/main.rs:12` and `docs/a.md#part` name the file.
            let path = path.split(['#', ':']).next().unwrap_or(path);
            if known.contains(path) && path != section.file {
                links.insert(LinkRow {
                    a: Thing::new("doc", &section.file),
                    rel: "mentions".into(),
                    b: Thing::new(if is_document(path) { "doc" } else { "file" }, path),
                    label: String::new(),
                });
            }
        }
    }
    links.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{scratch, write};

    #[test]
    fn documents_are_found_and_a_change_is_seen() {
        let root = scratch("files");
        write(
            &root,
            "docs/a.md",
            "# A\n\nSee `src/main.rs:12`, ./docs/b.MD.\n",
        );
        write(&root, "docs/b.MD", "# B\n\nNothing.\n");
        write(&root, "src/main.rs", "fn main() {}\n");
        write(&root, "node_modules/x/README.md", "# X\n");
        write(&root, ".hidden/c.md", "# C\n");
        let files = list(&root);
        assert_eq!(files, ["docs/a.md", "docs/b.MD", "src/main.rs"]);
        let settings = Settings::default();
        let (docs, before) = documents(&root, &files, &settings);
        assert_eq!(docs, ["docs/a.md", "docs/b.MD"]);
        assert_eq!(documents(&root, &files, &settings).1, before);
        write(&root, "docs/b.MD", "# B\n\nSomething longer.\n");
        assert_ne!(documents(&root, &files, &settings).1, before);

        let links = mention_links(&read(&root, &docs), &files);
        let named: Vec<String> = links.iter().map(|l| l.b.text()).collect();
        assert_eq!(named, ["doc:docs/b.MD", "file:src/main.rs"]);

        let off = Settings {
            documents: false,
            ..Settings::default()
        };
        assert!(documents(&root, &files, &off).0.is_empty());
    }
}
