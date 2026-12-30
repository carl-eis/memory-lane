//! Chats with an agent, as they are kept and as the window and the daemon speak of them.
//!
//! The daemon runs the agents and is the only one that writes here: a chat goes on while no
//! window is open. A window sends it a [`Do`] and hears [`Happened`].

use std::io;
use std::path::PathBuf;

use rusqlite::{OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::db::{Db, error};
use crate::memory::{Agent, now};
use crate::tasks::Image;

/// The third step of the database's schema.
pub const SCHEMA: &str = "
    CREATE TABLE chats (id INTEGER PRIMARY KEY AUTOINCREMENT,
                        project INTEGER NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
                        task INTEGER REFERENCES tasks (id) ON DELETE SET NULL,
                        open INTEGER NOT NULL, updated INTEGER NOT NULL,
                        body TEXT NOT NULL);
    CREATE INDEX chats_open ON chats (open, updated);
    CREATE TABLE chat_items (chat INTEGER NOT NULL REFERENCES chats (id) ON DELETE CASCADE,
                             at INTEGER NOT NULL, body TEXT NOT NULL,
                             PRIMARY KEY (chat, at)) WITHOUT ROWID;
";

/// How many of the closed chats the window is told of.
const RECENT: usize = 200;

/// The model, effort and permission mode of a chat's next message. An empty model or effort
/// leaves it to the agent's own settings.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Choice {
    pub model: String,
    pub effort: String,
    pub mode: Permit,
}

/// What an agent may do without asking.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Permit {
    #[default]
    Ask,
    Edits,
    Auto,
    Plan,
}

impl Permit {
    pub const ALL: [Self; 4] = [Self::Ask, Self::Edits, Self::Auto, Self::Plan];

    pub fn label(self) -> &'static str {
        match self {
            Self::Ask => "Ask first",
            Self::Edits => "Accept edits",
            Self::Auto => "Auto",
            Self::Plan => "Plan only",
        }
    }

    pub fn about(self, agent: Agent) -> &'static str {
        match (self, agent) {
            (Self::Ask, _) => "Asks before edits and commands",
            (Self::Edits, _) => "File edits apply; commands still ask",
            (Self::Auto, Agent::ClaudeCode) => "Works without asking; risky steps are checked",
            (Self::Auto, Agent::Opencode) => {
                "Works without asking. Only what opencode's own settings deny is refused"
            }
            (Self::Plan, _) => "Reads and plans; changes nothing",
        }
    }
}

/// What a chat is doing. A later one is more pressing.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum Status {
    /// Nothing was said in it yet.
    #[default]
    New,
    /// The agent is at rest.
    Idle,
    Working,
    /// A permission or a question waits for the user.
    NeedsYou,
}

/// Something that goes with a message: what it is called, and what the agent reads.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attached {
    pub label: String,
    pub text: String,
}

/// What the user sends.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Message {
    /// The daemon's number for one that waits.
    pub id: u64,
    pub text: String,
    pub with: Vec<Attached>,
    /// Files in the chat's folder ([`Db::chat_folder`]).
    pub images: Vec<Image>,
}

impl Message {
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty() && self.images.is_empty()
    }
}

/// A chat, without what was said.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Chat {
    pub id: i64,
    pub project: i64,
    /// The task it works on.
    pub task: Option<i64>,
    /// It is among the open ones, not in the history.
    pub open: bool,
    /// When something was last said in it.
    pub updated: i64,
    pub agent: Agent,
    /// Its first message, cut short.
    pub title: String,
    pub choice: Choice,
    /// The agent's own name for the conversation, to go on with it.
    pub session: Option<String>,
    /// The model the agent said it runs.
    pub model: String,
    /// The tokens in the context, and how many it holds. 0 is not known.
    pub tokens: u64,
    pub window: u64,
    /// In US dollars.
    pub cost: f64,
    /// How many messages the user sent.
    pub prompts: usize,
    /// What waits for the agent, in order.
    pub waiting: Vec<Message>,
    /// The queue waits for the user: a turn was stopped or failed.
    pub held: bool,
    /// Something happened that the user has not seen.
    pub unread: bool,
    /// What is in the message box, not sent yet.
    pub draft: String,

    // What is so only while the daemon runs.
    pub status: Status,
    /// What it asks: `Edit: src/main.rs`.
    pub asks: Option<String>,
    /// When the turn began.
    pub since: Option<i64>,
    /// The commands and agents that run in the background.
    pub jobs: usize,
}

impl Chat {
    /// Nothing was said in it.
    pub fn blank(&self) -> bool {
        self.prompts == 0 && self.waiting.is_empty()
    }

    pub fn name(&self) -> &str {
        if self.title.is_empty() {
            "New chat"
        } else {
            &self.title
        }
    }

    /// Forget what was so while an earlier daemon ran.
    fn rest(&mut self) {
        self.status = if self.blank() {
            Status::New
        } else {
            Status::Idle
        };
        (self.asks, self.since, self.jobs) = (None, None, 0);
        // What was queued is not sent by itself after a restart: it costs money.
        self.held = !self.waiting.is_empty();
    }
}

/// One question of an agent's.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Question {
    /// A word or two naming it.
    pub header: String,
    pub text: String,
    /// The choices, and what each means.
    pub options: Vec<(String, String)>,
    /// More than one can be picked.
    pub multi: bool,
}

/// The user's answer to one question: choices, their own words, or both.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Reply {
    pub picked: Vec<String>,
    pub typed: String,
}

impl Reply {
    /// In one line, as Claude Code takes it.
    pub fn text(&self) -> String {
        let typed = Some(self.typed.trim()).filter(|t| !t.is_empty());
        let all: Vec<&str> = self
            .picked
            .iter()
            .map(String::as_str)
            .chain(typed)
            .collect();
        all.join(", ")
    }
}

/// A line of the conversation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "is")]
pub enum Item {
    User {
        text: String,
        #[serde(default)]
        with: Vec<Attached>,
        #[serde(default)]
        images: Vec<Image>,
    },
    /// What the agent said, as Markdown.
    Text { text: String },
    /// A tool the agent used. `done` is `None` while it runs, then whether it worked.
    Tool {
        id: String,
        name: String,
        detail: String,
        done: Option<bool>,
    },
    /// A permission it asked for. `open` until it is answered.
    Approve {
        ask: String,
        tool: String,
        detail: String,
        /// `detail` is Markdown: a plan.
        #[serde(default)]
        plan: bool,
        open: bool,
        allowed: Option<bool>,
    },
    Questions {
        ask: String,
        questions: Vec<Question>,
        open: bool,
        /// `None` when they were passed over.
        answers: Option<Vec<Reply>>,
    },
    /// Something Memory Lane says itself.
    Note { text: String },
}

impl Item {
    /// As it is when no agent runs any more.
    fn settle(&mut self) {
        match self {
            Self::Tool { done, .. } => {
                done.get_or_insert(false);
            }
            Self::Approve { open, .. } | Self::Questions { open, .. } => *open = false,
            _ => {}
        }
    }
}

/// The user's decision on what an agent asks.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Allow,
    /// And this tool for the rest of the session.
    Always,
    Deny,
    Answers(Vec<Reply>),
}

/// What the window asks of the daemon.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "do")]
pub enum Do {
    /// Answered with the new chat's number. It works in the project's folder.
    New {
        project: i64,
        task: Option<i64>,
        agent: Option<Agent>,
        draft: String,
    },
    /// Say all of a chat to those who watch.
    Show {
        chat: i64,
    },
    /// The user looks at it.
    Seen {
        chat: i64,
    },
    /// Keep what is typed and not sent.
    Draft {
        chat: i64,
        text: String,
    },
    /// Queued while the agent works. Opens a chat that was closed.
    Send {
        chat: i64,
        message: Message,
    },
    Answer {
        chat: i64,
        ask: String,
        decision: Decision,
    },
    /// End the turn.
    Stop {
        chat: i64,
    },
    /// End its agent, and put it in the history.
    Close {
        chat: i64,
    },
    Delete {
        chat: i64,
    },
    Choose {
        chat: i64,
        choice: Choice,
    },
    /// Only while nothing was said.
    Agent {
        chat: i64,
        agent: Agent,
    },
    /// Take a message out of the queue.
    Unqueue {
        chat: i64,
        message: u64,
    },
    /// Send a waiting message into the turn that runs.
    Now {
        chat: i64,
        message: u64,
    },
    /// Send the next of a queue that is held.
    Next {
        chat: i64,
    },
    /// Go on in a terminal.
    Terminal {
        chat: i64,
    },
}

/// What the daemon tells of the chats.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Happened {
    /// All open chats, and the newest of the others.
    Chats(Vec<Chat>),
    /// All that was said in one.
    All { chat: i64, items: Vec<Item> },
    /// Line `at` is new, or changed.
    Item { chat: i64, at: usize, item: Item },
}

/// The models and efforts an agent said it has.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Offer {
    /// What to call it by, and its name.
    pub models: Vec<(String, String)>,
    pub efforts: Vec<String>,
}

/// A tool's name as it is shown: `memory-lane · recall`, `Bash`.
pub fn tool_label(name: &str) -> String {
    match name
        .strip_prefix("mcp__")
        .and_then(|rest| rest.split_once("__"))
    {
        Some((server, tool)) => format!("{server} · {tool}"),
        None => name.to_string(),
    }
}

/// `text` on one line, at most `max` characters long.
pub fn one_line(text: &str, max: usize) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    let line = words.join(" ");
    if line.chars().count() <= max {
        return line;
    }
    let cut: String = line.chars().take(max.saturating_sub(1)).collect();
    format!("{}…", cut.trim_end())
}

fn agent_key(agent: Agent) -> &'static str {
    match agent {
        Agent::ClaudeCode => "claude-code",
        Agent::Opencode => "opencode",
    }
}

const COLUMNS: &str = "SELECT id, project, task, open, updated, body FROM chats";

impl Db {
    fn chat_row(row: &Row<'_>) -> rusqlite::Result<Chat> {
        let body: String = row.get(5)?;
        let mut chat: Chat = serde_json::from_str(&body).unwrap_or_default();
        chat.id = row.get(0)?;
        chat.project = row.get(1)?;
        chat.task = row.get(2)?;
        chat.open = row.get(3)?;
        chat.updated = row.get(4)?;
        chat.rest();
        Ok(chat)
    }

    /// The open chats in the order they were made, then the newest of the others.
    pub fn chats(&self) -> io::Result<Vec<Chat>> {
        let read = |sql: &str| -> rusqlite::Result<Vec<Chat>> {
            self.conn()
                .prepare(sql)?
                .query_map([], Self::chat_row)?
                .collect()
        };
        let mut all = read(&format!("{COLUMNS} WHERE open ORDER BY id")).map_err(error)?;
        all.extend(
            read(&format!(
                "{COLUMNS} WHERE NOT open ORDER BY updated DESC, id DESC LIMIT {RECENT}"
            ))
            .map_err(error)?,
        );
        Ok(all)
    }

    pub fn chat(&self, id: i64) -> io::Result<Option<Chat>> {
        self.conn()
            .query_row(&format!("{COLUMNS} WHERE id = ?1"), [id], Self::chat_row)
            .optional()
            .map_err(error)
    }

    /// The chats that work in a project.
    pub fn chats_of(&self, project: i64) -> io::Result<Vec<i64>> {
        self.conn()
            .prepare("SELECT id FROM chats WHERE project = ?1")
            .and_then(|mut rows| rows.query_map([project], |row| row.get(0))?.collect())
            .map_err(error)
    }

    pub fn add_chat(&self, chat: &mut Chat) -> io::Result<()> {
        chat.updated = now();
        self.conn()
            .execute(
                "INSERT INTO chats (project, task, open, updated, body) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    chat.project,
                    chat.task,
                    chat.open,
                    chat.updated,
                    serde_json::to_string(chat).map_err(io::Error::other)?
                ],
            )
            .map_err(error)?;
        chat.id = self.conn().last_insert_rowid();
        Ok(())
    }

    /// Write a chat as it is now. What it works on is not changed: its task may be gone.
    pub fn put_chat(&self, chat: &Chat) -> io::Result<()> {
        self.conn()
            .execute(
                "UPDATE chats SET open = ?2, updated = ?3, body = ?4 WHERE id = ?1",
                params![
                    chat.id,
                    chat.open,
                    chat.updated,
                    serde_json::to_string(chat).map_err(io::Error::other)?
                ],
            )
            .map(|_| ())
            .map_err(error)
    }

    pub fn delete_chat(&self, id: i64) -> io::Result<()> {
        self.conn()
            .execute("DELETE FROM chats WHERE id = ?1", [id])
            .map_err(error)?;
        // The images may be open in a viewer: what stays is no more than litter.
        let _ = std::fs::remove_dir_all(self.chat_folder(id));
        Ok(())
    }

    /// What was said in a chat. No agent runs for it: what was open is not any more.
    pub fn chat_items(&self, chat: i64) -> io::Result<Vec<Item>> {
        let bodies: Vec<String> = self
            .conn()
            .prepare("SELECT body FROM chat_items WHERE chat = ?1 ORDER BY at")
            .and_then(|mut rows| rows.query_map([chat], |row| row.get(0))?.collect())
            .map_err(error)?;
        Ok(bodies
            .iter()
            .map(|body| {
                let mut item = serde_json::from_str(body).unwrap_or_else(|_| Item::Note {
                    text: "A later version of Memory Lane wrote this.".into(),
                });
                item.settle();
                item
            })
            .collect())
    }

    /// Write line `at` of a chat.
    pub fn put_chat_item(&self, chat: i64, at: usize, item: &Item) -> io::Result<()> {
        self.conn()
            .execute(
                "INSERT INTO chat_items (chat, at, body) VALUES (?1, ?2, ?3)
                 ON CONFLICT (chat, at) DO UPDATE SET body = ?3",
                params![
                    chat,
                    i64::try_from(at).unwrap_or(i64::MAX),
                    serde_json::to_string(item).map_err(io::Error::other)?
                ],
            )
            .map(|_| ())
            .map_err(error)
    }

    /// The folder of a chat's images.
    pub fn chat_folder(&self, chat: i64) -> PathBuf {
        self.folder().join("chats").join(chat.to_string())
    }

    /// Keep an image that goes with a chat's message.
    pub fn keep_chat_image(&self, chat: i64, name: &str, bytes: &[u8]) -> io::Result<Image> {
        crate::tasks::keep_in(&self.chat_folder(chat), name, bytes)
    }

    /// The agent and the choice a new chat starts with: those of the last one.
    pub fn last_agent(&self) -> Agent {
        let key = self.app_setting("chat_agent").ok().flatten();
        Agent::ALL
            .into_iter()
            .find(|a| Some(agent_key(*a)) == key.as_deref())
            .unwrap_or_default()
    }

    pub fn last_choice(&self, agent: Agent) -> Choice {
        self.read_setting(&format!("chat_choice_{}", agent_key(agent)))
    }

    pub fn set_last_choice(&self, agent: Agent, choice: &Choice) -> io::Result<()> {
        self.set_app_setting("chat_agent", agent_key(agent))?;
        self.write_setting(&format!("chat_choice_{}", agent_key(agent)), choice)
    }

    pub fn offer(&self, agent: Agent) -> Offer {
        self.read_setting(&format!("chat_offer_{}", agent_key(agent)))
    }

    pub fn set_offer(&self, agent: Agent, offer: &Offer) -> io::Result<()> {
        if self.offer(agent) == *offer {
            return Ok(());
        }
        self.write_setting(&format!("chat_offer_{}", agent_key(agent)), offer)
    }

    /// Whether the user is told when a chat needs them or is done.
    pub fn notify(&self) -> bool {
        self.app_setting("notify")
            .is_ok_and(|v| v.as_deref() != Some("off"))
    }

    pub fn set_notify(&self, on: bool) -> io::Result<()> {
        self.set_app_setting("notify", if on { "on" } else { "off" })
    }

    fn read_setting<T: serde::de::DeserializeOwned + Default>(&self, key: &str) -> T {
        self.app_setting(key)
            .ok()
            .flatten()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    fn write_setting(&self, key: &str, value: &impl Serialize) -> io::Result<()> {
        let text = serde_json::to_string(value).map_err(io::Error::other)?;
        self.set_app_setting(key, &text)
    }
}

/// The questions in an `AskUserQuestion` call, which opencode's `question` tool shares.
pub fn questions_of(input: &Value) -> Vec<Question> {
    let text = |value: &Value| value.as_str().unwrap_or("").trim().to_string();
    let list = input["questions"].as_array();
    list.into_iter()
        .flatten()
        .map(|q| {
            let options = q["options"].as_array();
            Question {
                header: text(&q["header"]),
                text: text(&q["question"]),
                options: options
                    .into_iter()
                    .flatten()
                    .map(|o| match o {
                        Value::String(label) => (label.trim().to_string(), String::new()),
                        other => (text(&other["label"]), text(&other["description"])),
                    })
                    .filter(|(label, _)| !label.is_empty())
                    .collect(),
                multi: q["multiSelect"].as_bool().unwrap_or(false),
            }
        })
        .filter(|q| !q.text.is_empty())
        .collect()
}

/// A tool's input on one short line: the command, the file, or the first few values.
pub fn input_summary(input: &Value) -> String {
    const NAMED: [&str; 10] = [
        "command",
        "file_path",
        "filePath",
        "notebook_path",
        "path",
        "pattern",
        "url",
        "query",
        "description",
        "text",
    ];
    if let Some(first) = questions_of(input).first() {
        return one_line(&first.text, 160);
    }
    let Some(map) = input.as_object() else {
        return String::new();
    };
    if let Some(text) = NAMED
        .iter()
        .find_map(|key| map.get(*key).and_then(Value::as_str))
    {
        return one_line(text, 160);
    }
    let parts: Vec<String> = map
        .iter()
        .take(3)
        .map(|(key, value)| match value {
            Value::String(text) => format!("{key}: {text}"),
            other => format!("{key}: {other}"),
        })
        .collect();
    one_line(&parts.join(", "), 160)
}

/// The states of the open chats in a few numbers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tally {
    pub working: usize,
    pub needs_you: usize,
    /// At rest, with an answer the user has not seen.
    pub unread: usize,
}

impl Tally {
    pub fn of<'a>(chats: impl IntoIterator<Item = &'a Chat>) -> Self {
        let mut tally = Self::default();
        for chat in chats.into_iter().filter(|c| c.open) {
            match chat.status {
                Status::NeedsYou => tally.needs_you += 1,
                Status::Working => tally.working += 1,
                _ if chat.unread => tally.unread += 1,
                _ => {}
            }
        }
        tally
    }

    /// `1 needs you · 2 working`, or nothing when all are at rest.
    pub fn text(self) -> String {
        let parts: Vec<String> = [
            (self.needs_you, "needs you"),
            (self.working, "working"),
            (self.unread, "finished"),
        ]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, what)| format!("{n} {what}"))
        .collect();
        parts.join(" · ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::GLOBAL;
    use crate::tasks::{Task, YOU};
    use crate::testing::{clear, db, scratch};
    use serde_json::json;

    #[test]
    fn a_chat_is_kept_with_what_was_said_and_rests_when_it_is_read_again() {
        let root = scratch("chats");
        let db = Db::open(&db(&root)).unwrap();
        let board = db.board(GLOBAL).unwrap();
        let mut task = Task::new(GLOBAL, "Sort the pages", YOU, &board.lanes[0]);
        db.add_task(&mut task).unwrap();
        let mut chat = Chat {
            project: GLOBAL,
            task: Some(task.id),
            open: true,
            prompts: 1,
            status: Status::Working,
            since: Some(4),
            waiting: vec![Message {
                id: 1,
                text: "and then".into(),
                ..Message::default()
            }],
            ..Chat::default()
        };
        db.add_chat(&mut chat).unwrap();
        let items = [
            Item::Text { text: "Hm.".into() },
            Item::Tool {
                id: "t".into(),
                name: "Bash".into(),
                detail: "ls".into(),
                done: None,
            },
        ];
        for (at, item) in items.iter().enumerate() {
            db.put_chat_item(chat.id, at, item).unwrap();
        }
        let kept = db.chat(chat.id).unwrap().unwrap();
        assert_eq!((kept.status, kept.since), (Status::Idle, None));
        assert!(kept.held, "a queue does not start by itself");
        let said = db.chat_items(chat.id).unwrap();
        assert_eq!(said[0], items[0]);
        assert!(matches!(
            said[1],
            Item::Tool {
                done: Some(false),
                ..
            }
        ));

        let image = db.keep_chat_image(chat.id, "a.png", b"png").unwrap();
        assert!(db.chat_folder(chat.id).join(&image.file).is_file());
        // A task that is deleted leaves its chat.
        db.delete_task(task.id).unwrap();
        assert_eq!(db.chats().unwrap()[0].task, None);
        db.put_chat(&kept).unwrap();
        db.delete_chat(chat.id).unwrap();
        assert!(db.chat_items(chat.id).unwrap().is_empty());
        assert!(!db.chat_folder(chat.id).exists());

        // A new chat starts as the last one was.
        assert_eq!(db.last_agent(), Agent::ClaudeCode);
        let choice = Choice {
            model: "p/m".into(),
            mode: Permit::Plan,
            ..Choice::default()
        };
        db.set_last_choice(Agent::Opencode, &choice).unwrap();
        assert_eq!(db.last_agent(), Agent::Opencode);
        assert_eq!(db.last_choice(Agent::Opencode), choice);
        assert_eq!(db.last_choice(Agent::ClaudeCode), Choice::default());
        drop(db);
        clear(&root);
    }

    #[test]
    fn tools_and_questions_are_said_in_few_words() {
        assert_eq!(
            tool_label("mcp__memory-lane__recall"),
            "memory-lane · recall"
        );
        assert_eq!(tool_label("Bash"), "Bash");
        assert_eq!(input_summary(&json!({"command": "ls\n -l"})), "ls -l");
        assert_eq!(input_summary(&json!({"a": 1, "b": "x"})), "a: 1, b: x");
        let asked = json!({"questions": [
            {"question": "Which?", "header": "Kind", "multiSelect": true,
             "options": [{"label": "A", "description": "a"}, "B"]},
            {"header": "no words"},
        ]});
        let questions = questions_of(&asked);
        assert_eq!(questions.len(), 1);
        assert_eq!(questions[0].options[1], ("B".into(), String::new()));
        assert_eq!(input_summary(&asked), "Which?");
        let reply = Reply {
            picked: vec!["A".into(), "B".into()],
            typed: " c ".into(),
        };
        assert_eq!(reply.text(), "A, B, c");
    }

    #[test]
    fn a_tally_counts_the_open_chats() {
        let chat = |status, unread, open| Chat {
            status,
            unread,
            open,
            ..Chat::default()
        };
        let chats = [
            chat(Status::Working, false, true),
            chat(Status::NeedsYou, true, true),
            chat(Status::Idle, true, true),
            chat(Status::Idle, true, false),
        ];
        let text = Tally::of(&chats).text();
        assert_eq!(text, "1 needs you · 1 working · 1 finished");
        assert_eq!(Tally::default().text(), "");
    }
}
