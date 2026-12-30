//! What an agent of a chat is: a program that is spoken to over its standard input and
//! output, one line of JSON at a time. Each has its own words; [`Agent::hear`] turns them
//! into [`Said`], and the rest of Memory Lane does not know which one it talks to.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{self, Sender};

use memory_core::chats::{Attached, Choice, Offer, Question, Reply};
use memory_core::git::quiet;
use memory_core::memory;
use serde_json::{Value, json};

use crate::extract::{SERVER, end};

/// What an agent needs to start for a chat.
#[derive(Clone, Debug)]
pub struct Start {
    pub chat: i64,
    /// The folder it works in.
    pub folder: PathBuf,
    /// The chat's own folder.
    pub own: PathBuf,
    /// The database's file.
    pub db: PathBuf,
    /// The conversation to go on with.
    pub resume: Option<String>,
    pub choice: Choice,
}

/// A message, as an agent is given it.
#[derive(Clone, Debug, Default)]
pub struct Letter {
    pub text: String,
    /// Each image's type (`image/png`) and its bytes in base64.
    pub images: Vec<(String, String)>,
}

/// What the user decided on something an agent asked.
#[derive(Clone, Debug, PartialEq)]
pub enum Verdict {
    Allow,
    /// With why, for the agent to read.
    Deny(String),
    Answers(Vec<Reply>),
}

/// What an agent said.
#[derive(Clone, Debug, PartialEq)]
pub enum Said {
    /// The conversation's name, for going on with it, and the model it runs.
    Session {
        id: Option<String>,
        model: Option<String>,
    },
    /// It works: a turn it began by itself counts.
    Working,
    /// More words of what it is writing.
    More(String),
    /// What it wrote, whole. It takes the place of the words before.
    Text(String),
    /// What it writes next is another text.
    Cut,
    /// It uses a tool, or more is known of how.
    Tool {
        id: String,
        name: String,
        detail: String,
    },
    ToolDone {
        id: String,
        ok: bool,
        /// The files it wrote, each with the tool that did.
        wrote: Vec<(String, String)>,
        /// It was a command that ran.
        ran: bool,
    },
    /// May it use a tool?
    Ask {
        ask: String,
        tool: String,
        detail: String,
        plan: bool,
        /// The tool only changes files.
        edits: bool,
    },
    Questions {
        ask: String,
        questions: Vec<Question>,
    },
    /// It does not wait for an answer to this any more.
    Withdrawn {
        ask: String,
    },
    Usage {
        tokens: Option<u64>,
        window: Option<u64>,
        cost: Option<Cost>,
    },
    Offer(Offer),
    /// How many commands and agents run in the background.
    Jobs(usize),
    /// The turn is over, with why it failed when it did.
    Over {
        error: Option<String>,
    },
    Note(String),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cost {
    /// Of the program since it started.
    Process(f64),
    /// Of the whole conversation.
    Session(f64),
}

/// An agent that runs for one chat.
pub trait Agent: Send {
    /// Whether what was chosen needs a new process.
    fn restart_for(&self, choice: &Choice) -> bool;
    /// Whether it takes a message while it works.
    fn steers(&self) -> bool;
    fn send(&mut self, letter: Letter, choice: &Choice);
    fn answer(&mut self, ask: &str, verdict: Verdict);
    /// End the turn, and keep the conversation.
    fn interrupt(&mut self);
    /// Take in one line of its output.
    fn hear(&mut self, line: &str) -> Vec<Said>;
}

/// Where an agent writes its lines.
pub type Pen = Sender<String>;

/// Starts agents. Tests put another in its place.
pub trait Agents: Send + Sync {
    /// `heard` gets each line of its output, and `None` when it ends.
    fn start(
        &self,
        agent: memory::Agent,
        start: &Start,
        heard: Arc<dyn Fn(Heard) + Send + Sync>,
    ) -> Result<(Box<dyn Agent>, Process), String>;
    /// Open a conversation in a terminal.
    fn terminal(&self, agent: memory::Agent, folder: &Path, session: &str) -> Result<(), String>;
}

pub enum Heard {
    Line(String),
    /// What it complains of, outside the protocol.
    Error(String),
    Ended,
}

/// A program that runs. It is ended with all it started when this is dropped.
pub struct Process(Option<Child>);

impl Process {
    /// Nothing, for tests.
    pub fn none() -> Self {
        Self(None)
    }

    /// Start `command`. What is sent to the pen is written to it, a line each.
    pub fn spawn(
        mut command: Command,
        heard: Arc<dyn Fn(Heard) + Send + Sync>,
    ) -> Result<(Self, Pen), String> {
        quiet(&mut command);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // So that it can be ended with all it started.
            command.process_group(0);
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                let program = command.get_program().to_string_lossy();
                format!("{program} could not be started: {e}")
            })?;
        let (Some(mut stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err("its input and output could not be opened".into());
        };
        // A thread of its own: a program that does not read would hold up all chats.
        let (pen, ink) = mpsc::channel::<String>();
        std::thread::spawn(move || {
            for line in ink {
                if writeln!(stdin, "{line}")
                    .and_then(|()| stdin.flush())
                    .is_err()
                {
                    return;
                }
            }
        });
        let errors = Arc::clone(&heard);
        std::thread::spawn(move || {
            each_line(stderr, &mut |line| errors(Heard::Error(line)));
        });
        std::thread::spawn(move || {
            each_line(stdout, &mut |line| heard(Heard::Line(line)));
            heard(Heard::Ended);
        });
        Ok((Self(Some(child)), pen))
    }

    /// End it without waiting for that.
    pub fn let_go(mut self) {
        if let Some(child) = self.0.take() {
            std::thread::spawn(move || drop(Self(Some(child))));
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if let Some(child) = &mut self.0 {
            end(child);
        }
    }
}

/// Output that is not UTF-8 is read too.
fn each_line(from: impl std::io::Read, each: &mut dyn FnMut(String)) {
    let mut from = BufReader::new(from);
    let mut line = Vec::new();
    while from.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
        each(String::from_utf8_lossy(&line).trim_end().to_string());
        line.clear();
    }
}

/// Memory Lane's own MCP server for a chat's agent.
pub fn server(mlane: &Path, start: &Start) -> (Vec<String>, Value) {
    let words = [
        mlane.to_string_lossy().into_owned(),
        "-C".into(),
        start.folder.to_string_lossy().into_owned(),
        "mcp".into(),
    ];
    (words.into(), json!({"MEMORY_LANE_DB": start.db}))
}

/// What marks an agent as one of a chat, for its plugin: its turns are written down here.
pub const CHAT_VARIABLE: &str = "MEMORY_LANE_CHAT";

/// Whether a tool, by the name Claude Code gives it, is Memory Lane's own. The user said
/// once that agents may use those: none of them deletes.
pub fn is_ours(tool: &str) -> bool {
    tool.strip_prefix("mcp__")
        .and_then(|rest| rest.strip_prefix(SERVER))
        .and_then(|rest| rest.strip_prefix("__"))
        .is_some_and(|name| memory_core::tools::tools_for(false).any(|t| t.name == name))
}

/// The words of a message as an agent reads them: what is attached, then what was typed.
pub fn words(before: &str, with: &[Attached], text: &str) -> String {
    let mut words = String::new();
    if !before.is_empty() {
        words.push_str(&format!("[Memory Lane: {before}]\n\n"));
    }
    for one in with {
        words.push_str(&format!("[Attached from Memory Lane: {}]\n", one.text));
    }
    if !with.is_empty() {
        words.push('\n');
    }
    words.push_str(text);
    words
}

/// Open a command line in the system's terminal.
pub fn open_terminal(folder: &Path, program: &Path, words: &[&str]) -> Result<(), String> {
    #[cfg(windows)]
    let mut command = {
        let mut command = Command::new("cmd");
        // `start` takes the first quoted word as the window's title.
        command
            .args(["/c", "start", "Memory Lane", "cmd", "/k"])
            .arg(program)
            .args(words);
        quiet(&mut command);
        command
    };
    #[cfg(target_os = "macos")]
    let mut command = {
        let quote = |text: &str| format!("'{}'", text.replace('\'', r"'\''"));
        let mut line = format!(
            "cd {} && {}",
            quote(&folder.to_string_lossy()),
            quote(&program.to_string_lossy())
        );
        for word in words {
            line.push(' ');
            line.push_str(&quote(word));
        }
        let line = line.replace('\\', "\\\\").replace('"', "\\\"");
        let mut command = Command::new("osascript");
        command
            .arg("-e")
            .arg(format!(
                "tell application \"Terminal\" to do script \"{line}\""
            ))
            .args(["-e", "tell application \"Terminal\" to activate"]);
        command
    };
    #[cfg(not(any(windows, target_os = "macos")))]
    let mut command = {
        let mut command = Command::new("x-terminal-emulator");
        command.arg("-e").arg(program).args(words);
        command
    };
    command
        .current_dir(folder)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("A terminal could not be opened: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_our_own_tools_are_ours() {
        assert!(is_ours("mcp__memory-lane__task_comment"));
        for other in [
            "mcp__memory-lane__task_delete",
            "mcp__memory-lane-2__recall",
            "mcp__other__recall",
            "recall",
            "Bash",
        ] {
            assert!(!is_ours(other), "{other}");
        }
    }

    #[test]
    fn what_is_attached_comes_before_the_words() {
        let with = [Attached {
            label: "task 3".into(),
            text: "task 3, “Paging”".into(),
        }];
        assert_eq!(
            words("this works on task 3.", &with, "Go on"),
            "[Memory Lane: this works on task 3.]\n\n\
             [Attached from Memory Lane: task 3, “Paging”]\n\nGo on"
        );
        assert_eq!(words("", &[], "Go on"), "Go on");
    }
}
