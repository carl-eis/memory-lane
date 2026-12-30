//! What an agent did in one turn: which files it wrote, and what it was asked.
//!
//! The agents' plugins hand a turn over when it ends. Each file gets an [`Origin`], with no
//! model. When the project's extractor is on, the turn's words wait for it as a source, so
//! that it can say what was made and why.

use std::collections::BTreeSet;
use std::io;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::git;
use crate::memory::{Memory, Origin, now};
use crate::projects::real;

/// The most text of a turn that is kept for the extractor, in characters.
const MOST: usize = 40_000;

/// A file an agent wrote.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Wrote {
    pub path: String,
    /// The tool that wrote it, as the agent names it.
    #[serde(default)]
    pub tool: String,
}

/// One finished turn of an agent.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Turn {
    /// `claude-code`, `opencode`.
    pub agent: String,
    pub session: String,
    /// When it ended, in seconds since 1970. 0 is now.
    pub at: i64,
    pub prompt: String,
    /// What was attached to the message.
    pub attached: Vec<String>,
    pub model: String,
    /// What the agent said.
    pub reply: String,
    pub files: Vec<Wrote>,
}

/// What became of a turn.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Recorded {
    /// The files that were made in the turn, from the project's root.
    pub made: Vec<String>,
    /// The files that were there and were changed.
    pub changed: Vec<String>,
    /// The turn waits for the extractor.
    pub queued: bool,
}

/// `path` as a path from `root` with `/`, when it stays inside: not `..`, not another
/// drive, not git's own folder. The file need not be there.
pub fn relative(root: &Path, path: &str) -> Option<String> {
    let given = Path::new(path.trim());
    let inner = if given.is_absolute() {
        given
            .strip_prefix(root)
            .map(Path::to_path_buf)
            .or_else(|_| real(given).strip_prefix(root).map(Path::to_path_buf))
            .ok()?
    } else {
        PathBuf::from(path.trim().replace('\\', "/"))
    };
    let mut parts = Vec::new();
    for part in inner.components() {
        match part {
            Component::Normal(name) => parts.push(name.to_string_lossy().into_owned()),
            Component::CurDir => {}
            _ => return None,
        }
    }
    let ok = parts.first().is_some_and(|first| first != ".git")
        // `a.txt:stream` is another stream of the file on Windows.
        && !parts.iter().any(|p| p.contains(':'));
    ok.then(|| parts.join("/"))
}

/// The same, for a file that is there.
pub fn file_in(root: &Path, path: &str) -> Option<String> {
    relative(root, path).filter(|p| root.join(p).is_file())
}

/// Write down where the files of a turn come from. `root` is the checkout it ran in.
pub fn record(memory: &mut Memory, root: &Path, turn: &Turn) -> io::Result<Recorded> {
    let settings = memory.settings();
    let at = if turn.at > 0 { turn.at } else { now() };
    let branch = git::branch(root).unwrap_or_default();
    let title: String = turn
        .prompt
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim()
        .chars()
        .take(90)
        .collect();
    let mut done = Recorded::default();
    let mut seen = BTreeSet::new();
    for file in &turn.files {
        let Some(path) = file_in(root, &file.path) else {
            continue;
        };
        if !seen.insert(path.clone()) {
            continue;
        }
        let tools: BTreeSet<String> = turn
            .files
            .iter()
            .filter(|f| file_in(root, &f.path).as_ref() == Some(&path))
            .map(|f| f.tool.clone())
            .filter(|t| !t.is_empty())
            .collect();
        // Only a tool that writes whole files makes one; an edit needs it to be there.
        let created = tools.iter().any(|t| t.eq_ignore_ascii_case("write"))
            && !git::tracked(root, &path)
            && memory.origins_of(&path)?.is_empty();
        if settings.origins {
            memory.add_origin(
                &path,
                &turn.session,
                &Origin {
                    at,
                    created,
                    title: title.clone(),
                    prompt: turn.prompt.chars().take(2000).collect(),
                    model: turn.model.clone(),
                    agent: turn.agent.clone(),
                    with: turn.attached.clone(),
                    branch: branch.clone(),
                    tools: tools.into_iter().collect(),
                    ..Origin::default()
                },
            )?;
        }
        if created {
            done.made.push(path);
        } else {
            done.changed.push(path);
        }
    }
    let wrote = !done.made.is_empty() || !done.changed.is_empty();
    if settings.extract && settings.describe && wrote && !turn.reply.trim().is_empty() {
        let mut text = format!("The user asked:\n{}\n", turn.prompt.trim());
        if !turn.attached.is_empty() {
            text.push_str(&format!("\nAttached: {}\n", turn.attached.join(", ")));
        }
        if !done.made.is_empty() {
            text.push_str(&format!(
                "\nFiles the agent made: {}\n",
                done.made.join(", ")
            ));
        }
        if !done.changed.is_empty() {
            text.push_str(&format!(
                "\nFiles the agent changed: {}\n",
                done.changed.join(", ")
            ));
        }
        text.push_str(&format!("\nThe agent answered:\n{}\n", turn.reply.trim()));
        let text: String = text.chars().take(MOST).collect();
        let key = format!("{}#{at}", turn.session);
        memory.sync_source("turn", &key, at, &[(String::new(), 1, text)])?;
        done.queued = true;
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::Settings;
    use crate::testing::{open, scratch, write};

    #[test]
    fn a_turn_leaves_an_origin_on_the_files_the_agent_wrote() {
        let root = scratch("turn");
        write(&root, "docs/new.md", "# New\n");
        write(&root, "src/old.rs", "fn old() {}\n");
        let mut memory = open(&root).unwrap();
        let wrote = |path: String, tool: &str| Wrote {
            path,
            tool: tool.into(),
        };
        let turn = Turn {
            agent: "claude-code".into(),
            session: "s1".into(),
            at: 5000,
            prompt: "\nWrite a page about the parser.\nKeep it short.".into(),
            model: "claude-sonnet".into(),
            reply: "I wrote docs/new.md.".into(),
            files: vec![
                wrote(root.join("docs/new.md").to_string_lossy().into(), "Write"),
                wrote("src/old.rs".into(), "Edit"),
                wrote("/somewhere/else.md".into(), "Write"),
                wrote("../outside.md".into(), "Write"),
            ],
            ..Turn::default()
        };
        let done = record(&mut memory, &root, &turn).unwrap();
        assert_eq!(done.made, ["docs/new.md"]);
        assert_eq!(done.changed, ["src/old.rs"]);
        assert!(!done.queued, "the extractor is off");
        let origins = memory.origins_of("docs/new.md").unwrap();
        assert_eq!(origins.len(), 1);
        assert!(origins[0].created);
        assert_eq!(origins[0].title, "Write a page about the parser.");
        assert_eq!(origins[0].tools, ["Write"]);

        // Written again: it is there now. With the extractor on, the turn waits for it.
        memory
            .set_settings(&Settings {
                extract: true,
                ..Settings::default()
            })
            .unwrap();
        let again = Turn { at: 6000, ..turn };
        let done = record(&mut memory, &root, &again).unwrap();
        assert!(done.made.is_empty() && done.queued);
        let waiting = memory.pending(&["turn"], None).unwrap();
        assert_eq!(waiting.len(), 1);
        assert!(
            waiting[0]
                .text
                .contains("Files the agent changed: docs/new.md, src/old.rs")
        );
    }

    #[test]
    fn a_path_stays_in_the_project() {
        let root = scratch("turn-paths");
        assert_eq!(relative(&root, "./a/b.rs").as_deref(), Some("a/b.rs"));
        assert_eq!(relative(&root, r"a\b.rs").as_deref(), Some("a/b.rs"));
        for bad in [
            "",
            "..",
            "a/../../b",
            ".git/config",
            "/etc/hostname",
            "C:/Windows/win.ini",
        ] {
            assert_eq!(relative(&root, bad), None, "{bad}");
        }
    }
}
