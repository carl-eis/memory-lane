//! The daemon's chats: one thread that has every conversation and the agents behind them.
//!
//! An agent goes on while no window is open. What it says is told to those who watch, a line
//! at a time, and written to the database a little later: many lines at once, so that a busy
//! agent does not keep every open window reading.

mod agent;
mod claude;
mod opencode;

use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use base64::Engine;
use memory_core::chats::{
    Chat, Decision, Do, Happened, Item, Message, Permit, Status, one_line, tool_label,
};
use memory_core::memory::{self, now};
use memory_core::tasks::{self, YOU};
use memory_core::turns::{self, Wrote};
use memory_core::{Db, Memory};
use serde_json::{Value, json};

use agent::{Agent, Cost, Letter, Process, Said, Start, Verdict, is_ours, open_terminal, words};
pub use agent::{Agents, Heard};
use claude::Claude;
use opencode::Opencode;

use crate::extract::Programs;

/// How often words that come in are told.
const TELL: Duration = Duration::from_millis(80);
/// How long what was said may wait to be written.
const KEEP: Duration = Duration::from_secs(2);
/// How long an agent has to end its turn before it is ended itself.
const PATIENCE: Duration = Duration::from_secs(6);
/// An agent at rest is ended after this long, and started again with the next message.
const REST: Duration = Duration::from_secs(30 * 60);
/// The longest comment that is written for an agent that wrote none.
const COMMENT: usize = 2000;

/// What the thread tells.
#[derive(Clone, Debug, PartialEq)]
pub enum News {
    Happened(Happened),
    /// Something the user may want to know while they look at something else.
    Alert(Alert),
    /// A turn waits to be read for memories.
    Learn,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Alert {
    pub chat: i64,
    pub title: String,
    pub text: String,
}

type Answer = Result<Value, String>;

enum Msg {
    Do(Do, Sender<Answer>),
    /// From the agent that was started as the given one.
    Heard(i64, u64, Heard),
    End,
}

/// The handle of the thread. Dropping it ends the agents.
pub struct Chats {
    tx: Sender<Msg>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Chats {
    pub fn start(
        file: &Path,
        agents: Arc<dyn Agents>,
        tell: impl Fn(News) + Send + 'static,
    ) -> io::Result<Self> {
        let db = Db::open(file)?;
        let talks = db
            .chats()?
            .into_iter()
            .map(|chat| (chat.id, Talk::new(chat)))
            .collect();
        let (tx, rx) = mpsc::channel();
        let mut room = Room {
            file: file.to_path_buf(),
            db,
            agents,
            tell: Box::new(tell),
            tx: tx.clone(),
            talks,
            runs: 0,
            ids: u64::try_from(now()).unwrap_or(0) << 16,
            changed: true,
            tell_at: None,
            keep_at: None,
        };
        let thread = std::thread::Builder::new()
            .name("chats".into())
            .spawn(move || {
                room.tick();
                loop {
                    match rx.recv_timeout(room.wait()) {
                        Ok(Msg::End) | Err(RecvTimeoutError::Disconnected) => break,
                        Ok(Msg::Do(what, answer)) => {
                            let _ = answer.send(room.carry_out(what));
                        }
                        Ok(Msg::Heard(chat, run, heard)) => room.heard(chat, run, heard),
                        Err(RecvTimeoutError::Timeout) => {}
                    }
                    room.tick();
                }
                room.end();
            })?;
        Ok(Self {
            tx,
            thread: Some(thread),
        })
    }

    pub fn ask(&self, what: Do) -> Answer {
        let (tx, rx) = mpsc::channel();
        let gone = |_| "The chats have ended.".to_string();
        self.tx
            .send(Msg::Do(what, tx))
            .map_err(|e| gone(e.to_string()))?;
        rx.recv().map_err(|e| gone(e.to_string()))?
    }
}

impl Drop for Chats {
    fn drop(&mut self) {
        let _ = self.tx.send(Msg::End);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// An agent that runs.
struct Live {
    agent: Box<dyn Agent>,
    process: Process,
    run: u64,
    /// The mode it was started with.
    permit: Permit,
    /// What the conversation cost before.
    cost: f64,
    /// The last it complained of.
    errors: VecDeque<String>,
}

/// What an agent does for one message, for the memory and for its task.
#[derive(Default)]
struct Turn {
    prompt: String,
    attached: Vec<String>,
    /// All it said, and the last of it.
    reply: String,
    last: String,
    files: Vec<Wrote>,
    /// It ran a command.
    ran: bool,
    /// In milliseconds, as a comment's time is.
    began: i64,
}

struct Talk {
    chat: Chat,
    /// What was said, once it was read.
    items: Option<Vec<Item>>,
    /// The lines that are to be told, and those to be written.
    news: BTreeSet<usize>,
    unkept: BTreeSet<usize>,
    /// The chat itself is to be written.
    touched: bool,
    live: Option<Live>,
    /// The line that the agent is writing.
    writing: Option<usize>,
    /// The tools that the user allowed for the session.
    always: HashSet<String>,
    turn: Option<Turn>,
    /// The user ended the turn. The agent is ended when it goes on after this.
    stopping: Option<Instant>,
    /// Since when it is at rest.
    rests: Instant,
}

impl Talk {
    fn new(chat: Chat) -> Self {
        Self {
            chat,
            items: None,
            news: BTreeSet::new(),
            unkept: BTreeSet::new(),
            touched: false,
            live: None,
            writing: None,
            always: HashSet::new(),
            turn: None,
            stopping: None,
            rests: Instant::now(),
        }
    }

    fn items(&mut self) -> &mut Vec<Item> {
        self.items.get_or_insert_default()
    }

    fn mark(&mut self, at: usize) {
        self.news.insert(at);
        self.unkept.insert(at);
    }

    fn push(&mut self, item: Item) -> usize {
        self.items().push(item);
        let at = self.items().len() - 1;
        self.mark(at);
        at
    }

    fn note(&mut self, text: impl Into<String>) {
        self.push(Item::Note { text: text.into() });
    }

    /// The first thing that waits for the user, in a few words.
    fn asks(&self) -> Option<String> {
        self.items.iter().flatten().find_map(|item| match item {
            Item::Approve {
                open: true,
                plan: true,
                ..
            } => Some("has a plan to look at".into()),
            Item::Approve {
                open: true,
                tool,
                detail,
                ..
            } => {
                let tool = tool_label(tool);
                Some(if detail.is_empty() {
                    format!("asks to use {tool}")
                } else {
                    format!("asks to use {tool}: {}", one_line(detail, 80))
                })
            }
            Item::Questions {
                open: true,
                questions,
                ..
            } => Some(match questions.as_slice() {
                [one] => format!("asks: {}", one_line(&one.text, 80)),
                _ => "has questions".into(),
            }),
            _ => None,
        })
    }

    /// Say anew what the chat is doing.
    fn look(&mut self) {
        let asks = self.asks();
        let status = if asks.is_some() {
            Status::NeedsYou
        } else if self.turn.is_some() {
            Status::Working
        } else if self.chat.blank() {
            Status::New
        } else {
            Status::Idle
        };
        self.chat.asks = asks;
        self.chat.status = status;
        self.touched = true;
    }

    /// Nothing waits for the user any more. The agent is told no.
    fn drop_asks(&mut self, why: &str) {
        for at in 0..self.items().len() {
            let ask = match &mut self.items()[at] {
                Item::Approve {
                    ask,
                    open: open @ true,
                    allowed,
                    ..
                } => {
                    (*open, *allowed) = (false, Some(false));
                    ask.clone()
                }
                Item::Questions {
                    ask,
                    open: open @ true,
                    ..
                } => {
                    *open = false;
                    ask.clone()
                }
                _ => continue,
            };
            self.mark(at);
            if let Some(live) = &mut self.live {
                live.agent.answer(&ask, Verdict::Deny(why.into()));
            }
        }
    }

    /// End the agent. The conversation can go on with another.
    fn let_go(&mut self) {
        if let Some(live) = self.live.take() {
            live.process.let_go();
        }
        self.chat.jobs = 0;
    }

    /// Start a turn.
    fn begin(&mut self, turn: Turn) {
        self.chat.since = Some(now());
        self.chat.updated = now();
        self.writing = None;
        self.turn = Some(turn);
        self.look();
    }
}

struct Room {
    file: PathBuf,
    db: Db,
    agents: Arc<dyn Agents>,
    tell: Box<dyn Fn(News) + Send>,
    tx: Sender<Msg>,
    talks: BTreeMap<i64, Talk>,
    /// Counts the agents that were started, so that the last words of one that was ended are
    /// not taken for another's.
    runs: u64,
    /// The last number given to a waiting message.
    ids: u64,
    /// The list of chats is to be told.
    changed: bool,
    tell_at: Option<Instant>,
    keep_at: Option<Instant>,
}

/// An error of the database, for the log: the chat goes on.
fn log(done: io::Result<()>) {
    if let Err(e) = done {
        eprintln!("a chat could not be written down: {e}");
    }
}

/// What an agent is called in what it writes on tasks, as its MCP client says it.
fn agent_name(agent: memory::Agent) -> &'static str {
    match agent {
        memory::Agent::ClaudeCode => "claude-code",
        memory::Agent::Opencode => "opencode",
    }
}

fn image_kind(file: &str) -> &'static str {
    match file.rsplit('.').next().unwrap_or("") {
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        _ => "image/png",
    }
}

impl Room {
    fn wait(&self) -> Duration {
        let stops = self.talks.values().filter_map(|t| t.stopping);
        let first = self
            .tell_at
            .into_iter()
            .chain(self.keep_at)
            .chain(stops)
            .min();
        first.map_or(Duration::from_secs(60), |at| {
            at.saturating_duration_since(Instant::now())
        })
    }

    /// Tell and write what is due, and end what takes too long.
    fn tick(&mut self) {
        let at = Instant::now();
        let late: Vec<i64> = self
            .talks
            .iter()
            .filter(|(_, t)| t.stopping.is_some_and(|until| at >= until))
            .map(|(id, _)| *id)
            .collect();
        for id in late {
            if let Some(talk) = self.talks.get_mut(&id) {
                talk.let_go();
            }
            self.over(id, None);
        }
        for talk in self.talks.values_mut() {
            let rested = talk.turn.is_none() && talk.chat.jobs == 0;
            if talk.live.is_some() && rested && talk.rests.elapsed() > REST {
                talk.let_go();
            }
        }
        // A change of the list goes at once, with the lines that belong to it.
        if self.changed || self.talks.values().any(|t| t.touched) {
            self.tell_all();
            let mut chats: Vec<Chat> = self.talks.values().map(|t| t.chat.clone()).collect();
            chats.sort_by_key(|c| (!c.open, if c.open { c.id } else { -c.updated }));
            (self.tell)(News::Happened(Happened::Chats(chats)));
            self.changed = false;
            for talk in self.talks.values_mut().filter(|t| t.touched) {
                talk.touched = false;
                log(self.db.put_chat(&talk.chat));
            }
        } else if self.talks.values().any(|t| !t.news.is_empty()) {
            match self.tell_at {
                None => self.tell_at = Some(at + TELL),
                Some(due) if at >= due => self.tell_all(),
                Some(_) => {}
            }
        }
        if self.talks.values().any(|t| !t.unkept.is_empty()) {
            match self.keep_at {
                None => self.keep_at = Some(at + KEEP),
                Some(due) if at >= due => self.keep_all(),
                Some(_) => {}
            }
        }
    }

    fn tell_all(&mut self) {
        self.tell_at = None;
        for talk in self.talks.values_mut() {
            for at in std::mem::take(&mut talk.news) {
                let item = talk.items.as_ref().and_then(|items| items.get(at));
                if let Some(item) = item.cloned() {
                    let chat = talk.chat.id;
                    (self.tell)(News::Happened(Happened::Item { chat, at, item }));
                }
            }
        }
    }

    fn keep_all(&mut self) {
        self.keep_at = None;
        for talk in self.talks.values_mut() {
            for at in std::mem::take(&mut talk.unkept) {
                if let Some(item) = talk.items.as_ref().and_then(|items| items.get(at)) {
                    log(self.db.put_chat_item(talk.chat.id, at, item));
                }
            }
        }
    }

    fn end(&mut self) {
        for talk in self.talks.values_mut() {
            if talk.turn.take().is_some() {
                talk.note("Stopped, because Memory Lane's background service ended.");
                talk.drop_asks("Stopped.");
                talk.look();
            }
            // Waited for: a program that goes on unseen goes on spending.
            talk.live = None;
        }
        self.keep_all();
        self.tick();
    }

    /// A chat with what was said in it.
    fn talk(&mut self, id: i64) -> Result<&mut Talk, String> {
        let talk = self.talks.get_mut(&id).ok_or("The chat is gone.")?;
        if talk.items.is_none() {
            talk.items = Some(self.db.chat_items(id).map_err(|e| e.to_string())?);
        }
        Ok(talk)
    }

    fn carry_out(&mut self, what: Do) -> Answer {
        let done = Ok(json!(null));
        match what {
            Do::New {
                project,
                task,
                agent,
                draft,
            } => return self.open(project, task, agent, draft),
            Do::Show { chat } => {
                let items = self.talk(chat)?.items().clone();
                (self.tell)(News::Happened(Happened::All { chat, items }));
            }
            Do::Seen { chat } => {
                let talk = self.talk(chat)?;
                if talk.chat.unread {
                    talk.chat.unread = false;
                    talk.touched = true;
                }
            }
            Do::Draft { chat, text } => {
                let talk = self.talk(chat)?;
                if talk.chat.draft != text {
                    talk.chat.draft = text;
                    talk.touched = true;
                }
            }
            Do::Send { chat, message } => self.send(chat, message)?,
            Do::Answer {
                chat,
                ask,
                decision,
            } => self.answer(chat, &ask, decision)?,
            Do::Stop { chat } => {
                let talk = self.talk(chat)?;
                if talk.turn.is_some() && talk.stopping.is_none() {
                    talk.drop_asks("Stopped by the user.");
                    talk.stopping = Some(Instant::now() + PATIENCE);
                    if let Some(live) = &mut talk.live {
                        live.agent.interrupt();
                    }
                    talk.look();
                }
            }
            Do::Close { chat } => {
                let talk = self.talk(chat)?;
                if talk.chat.blank() {
                    return self.carry_out(Do::Delete { chat });
                }
                if talk.turn.take().is_some() {
                    talk.drop_asks("The chat was closed.");
                    talk.note("Stopped, because the chat was closed.");
                }
                talk.let_go();
                talk.stopping = None;
                talk.chat.open = false;
                talk.chat.unread = false;
                talk.chat.since = None;
                talk.chat.held = !talk.chat.waiting.is_empty();
                talk.look();
                self.keep_all();
            }
            Do::Delete { chat } => {
                if let Some(mut talk) = self.talks.remove(&chat) {
                    talk.let_go();
                }
                self.db.delete_chat(chat).map_err(|e| e.to_string())?;
                self.changed = true;
            }
            Do::Choose { chat, choice } => {
                let talk = self.talk(chat)?;
                talk.chat.choice = choice.clone();
                talk.touched = true;
                let agent = talk.chat.agent;
                log(self.db.set_last_choice(agent, &choice));
            }
            Do::Agent { chat, agent } => {
                let choice = self.db.last_choice(agent);
                let talk = self.talk(chat)?;
                if !talk.chat.blank() {
                    return Err("A chat keeps its agent once something was said.".into());
                }
                talk.let_go();
                talk.chat.agent = agent;
                talk.chat.choice = choice;
                talk.chat.session = None;
                talk.chat.model.clear();
                talk.touched = true;
                self.learn_models(chat);
            }
            Do::Unqueue { chat, message } => {
                let talk = self.talk(chat)?;
                talk.chat.waiting.retain(|m| m.id != message);
                talk.chat.held &= !talk.chat.waiting.is_empty();
                talk.touched = true;
            }
            Do::Now { chat, message } => self.send_now(chat, message)?,
            Do::Next { chat } => {
                self.talk(chat)?.chat.held = false;
                self.next(chat);
            }
            Do::Terminal { chat } => {
                let folder = self.folder(chat)?;
                let agents = Arc::clone(&self.agents);
                let talk = self.talk(chat)?;
                if talk.turn.is_some() {
                    return Err("Stop the turn first.".into());
                }
                let session = talk.chat.session.clone();
                let session = session.ok_or("Nothing was said in this chat yet.")?;
                // It goes on a command line.
                let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
                if !session.chars().all(plain) {
                    return Err("This conversation's name cannot be used in a terminal.".into());
                }
                // One program at a time has a conversation.
                talk.let_go();
                agents.terminal(talk.chat.agent, &folder, &session)?;
                talk.note(
                    "This chat is open in a terminal. What is said there is not shown here. Close \
                     it there before you go on here.",
                );
            }
        }
        done
    }

    fn open(
        &mut self,
        project: i64,
        task: Option<i64>,
        agent: Option<memory::Agent>,
        draft: String,
    ) -> Answer {
        let said = |e: io::Error| e.to_string();
        self.root(project)?;
        if let Some(task) = task {
            self.db
                .task(task)
                .map_err(said)?
                .ok_or("The task was deleted.")?;
        }
        let agent = agent.unwrap_or_else(|| self.db.last_agent());
        let mut chat = Chat {
            project,
            task,
            agent,
            draft,
            open: true,
            choice: self.db.last_choice(agent),
            ..Chat::default()
        };
        self.db.add_chat(&mut chat).map_err(said)?;
        let id = chat.id;
        self.talks.insert(id, Talk::new(chat));
        self.changed = true;
        self.learn_models(id);
        Ok(json!(id))
    }

    /// opencode says which models it has once it runs. The first time it is started for
    /// that, so that one can be chosen before the first message.
    fn learn_models(&mut self, id: i64) {
        let agent = self.talks.get(&id).map(|t| t.chat.agent);
        if agent == Some(memory::Agent::Opencode)
            && self.db.offer(memory::Agent::Opencode).models.is_empty()
            && let Ok(folder) = self.folder(id)
        {
            // What stands in the way is said when a message is sent.
            let _ = self.start_agent(id, folder);
        }
    }

    /// A project's folder.
    fn root(&self, project: i64) -> Result<PathBuf, String> {
        let project = self
            .db
            .project(project)
            .map_err(|e| e.to_string())?
            .ok_or("The project was removed.")?;
        let root = project
            .root
            .ok_or("An agent works in a project's folder, and this has none.")?;
        if root.is_dir() {
            Ok(root)
        } else {
            Err(format!("{} is not there.", root.display()))
        }
    }

    fn folder(&self, chat: i64) -> Result<PathBuf, String> {
        let talk = self.talks.get(&chat).ok_or("The chat is gone.")?;
        self.root(talk.chat.project)
    }

    // ----- sending -----

    fn send(&mut self, id: i64, mut message: Message) -> Result<(), String> {
        if message.is_empty() {
            return Err("There is nothing to send.".into());
        }
        self.ids += 1;
        message.id = self.ids;
        let talk = self.talk(id)?;
        if talk.turn.is_some() {
            talk.chat.waiting.push(message);
            talk.chat.draft.clear();
            talk.touched = true;
            return Ok(());
        }
        self.deliver(id, message)?;
        self.talk(id)?.chat.draft.clear();
        let talk = self.talk(id)?;
        talk.chat.open = true;
        // One that the user sends lets a queue that waited go on after it.
        talk.chat.held = false;
        Ok(())
    }

    /// The words and the images as the agent gets them.
    fn letter(&self, id: i64, message: &Message, before: &str) -> Result<Letter, String> {
        let folder = self.db.chat_folder(id);
        let images = message.images.iter().map(|image| {
            let bytes = std::fs::read(folder.join(&image.file))
                .map_err(|e| format!("{}: {e}", image.name))?;
            let data = base64::engine::general_purpose::STANDARD.encode(bytes);
            Ok((image_kind(&image.file).to_string(), data))
        });
        Ok(Letter {
            text: words(before, &message.with, message.text.trim()),
            images: images.collect::<Result<_, String>>()?,
        })
    }

    /// Give a message to the agent, which is started when it does not run. On an error
    /// nothing was sent.
    fn deliver(&mut self, id: i64, message: Message) -> Result<(), String> {
        let folder = self.folder(id)?;
        let talk = self.talk(id)?;
        let (first, chat) = (talk.chat.prompts == 0, talk.chat.clone());
        let before = match chat.task {
            Some(task) if first => self.brief(task),
            _ => String::new(),
        };
        let letter = self.letter(id, &message, &before)?;
        let talk = self.talk(id)?;
        if let Some(live) = &talk.live
            && live.agent.restart_for(&chat.choice)
        {
            talk.let_go();
        }
        if talk.live.is_none() {
            self.start_agent(id, folder)?;
        }
        let talk = self.talk(id)?;
        if let Some(live) = &mut talk.live {
            live.agent.send(letter, &chat.choice);
        }
        if talk.chat.title.is_empty() {
            talk.chat.title = one_line(&message.text, 60);
            if talk.chat.title.is_empty() {
                talk.chat.title = "An image".into();
            }
        }
        talk.chat.prompts += 1;
        talk.stopping = None;
        let turn = Turn {
            prompt: message.text.trim().to_string(),
            attached: message.with.iter().map(|w| w.label.clone()).collect(),
            began: tasks::now(),
            ..Turn::default()
        };
        talk.push(Item::User {
            text: message.text.trim().to_string(),
            with: message.with,
            images: message.images,
        });
        talk.begin(turn);
        if let (Some(task), true) = (chat.task, first) {
            log(self.take_up(task, chat.agent));
        }
        Ok(())
    }

    fn start_agent(&mut self, id: i64, folder: PathBuf) -> Result<(), String> {
        self.runs += 1;
        let run = self.runs;
        let own = self.db.chat_folder(id);
        let (file, tx) = (self.file.clone(), self.tx.clone());
        let agents = Arc::clone(&self.agents);
        let talk = self.talk(id)?;
        let start = Start {
            chat: id,
            folder,
            own,
            db: file,
            resume: talk.chat.session.clone(),
            choice: talk.chat.choice.clone(),
        };
        let heard = move |heard| {
            let _ = tx.send(Msg::Heard(id, run, heard));
        };
        let (agent, process) = agents.start(talk.chat.agent, &start, Arc::new(heard))?;
        talk.live = Some(Live {
            agent,
            process,
            run,
            permit: start.choice.mode,
            cost: talk.chat.cost,
            errors: VecDeque::new(),
        });
        Ok(())
    }

    /// Send the first of the queue, when the agent is free and the queue is not held.
    fn next(&mut self, id: i64) {
        let Ok(talk) = self.talk(id) else { return };
        if talk.turn.is_some() || talk.chat.held || talk.chat.waiting.is_empty() {
            return;
        }
        let message = talk.chat.waiting.remove(0);
        if let Err(why) = self.deliver(id, message.clone())
            && let Ok(talk) = self.talk(id)
        {
            talk.chat.waiting.insert(0, message);
            talk.chat.held = true;
            talk.note(why);
            talk.look();
        }
    }

    fn send_now(&mut self, id: i64, message: u64) -> Result<(), String> {
        let talk = self.talk(id)?;
        let at = talk.chat.waiting.iter().position(|m| m.id == message);
        let at = at.ok_or("It was sent already.")?;
        let choice = talk.chat.choice.clone();
        let takes = talk
            .live
            .as_ref()
            .is_some_and(|l| l.agent.steers() && !l.agent.restart_for(&choice));
        if talk.turn.is_none() || talk.stopping.is_some() || !takes {
            return Err("It can only go once this turn is done.".into());
        }
        let message = talk.chat.waiting[at].clone();
        let letter = self.letter(id, &message, "")?;
        let talk = self.talk(id)?;
        talk.chat.waiting.remove(at);
        talk.chat.prompts += 1;
        if let Some(live) = &mut talk.live {
            live.agent.send(letter, &choice);
        }
        // The turn answers both.
        if let Some(turn) = &mut talk.turn {
            turn.prompt.push_str("\n\n");
            turn.prompt.push_str(message.text.trim());
        }
        talk.writing = None;
        talk.push(Item::User {
            text: message.text.trim().to_string(),
            with: message.with,
            images: message.images,
        });
        talk.touched = true;
        Ok(())
    }

    fn answer(&mut self, id: i64, ask: &str, decision: Decision) -> Result<(), String> {
        let talk = self.talk(id)?;
        let at = talk.items().iter().rposition(|item| match item {
            Item::Approve { ask: a, open, .. } | Item::Questions { ask: a, open, .. } => {
                *open && a == ask
            }
            _ => false,
        });
        let at = at.ok_or("It does not wait for this answer any more.")?;
        let yes = matches!(decision, Decision::Allow | Decision::Always);
        let mut always = None;
        let mut planned = false;
        let verdict = match (&mut talk.items()[at], decision) {
            (
                Item::Approve {
                    open,
                    allowed,
                    tool,
                    plan,
                    ..
                },
                decision,
            ) => {
                (*open, *allowed) = (false, Some(yes));
                planned = yes && *plan;
                if decision == Decision::Always && !*plan {
                    always = Some(tool.clone());
                }
                if yes {
                    Verdict::Allow
                } else {
                    Verdict::Deny("The user said no to this.".into())
                }
            }
            (Item::Questions { open, answers, .. }, Decision::Answers(replies)) => {
                (*open, *answers) = (false, Some(replies.clone()));
                Verdict::Answers(replies)
            }
            (Item::Questions { open, .. }, _) => {
                *open = false;
                Verdict::Deny(
                    "The user chose not to answer. Go on with your best judgement, or ask in \
                     plain words if you cannot."
                        .into(),
                )
            }
            _ => return Err("That is not an answer to this.".into()),
        };
        talk.mark(at);
        talk.always.extend(always);
        if planned {
            // The agent leaves plan mode: so does the chat.
            talk.chat.choice.mode = Permit::Ask;
        }
        if let Some(live) = &mut talk.live {
            live.agent.answer(ask, verdict);
        }
        talk.look();
        Ok(())
    }

    // ----- what an agent says -----

    fn heard(&mut self, id: i64, run: u64, heard: Heard) {
        let Some(talk) = self.talks.get_mut(&id) else {
            return;
        };
        let Some(live) = talk.live.as_mut().filter(|live| live.run == run) else {
            return;
        };
        match heard {
            Heard::Line(line) => {
                for said in live.agent.hear(&line) {
                    self.take(id, said);
                }
            }
            Heard::Error(line) => {
                if !line.trim().is_empty() {
                    live.errors.push_back(one_line(&line, 300));
                    if live.errors.len() > 3 {
                        live.errors.pop_front();
                    }
                }
            }
            Heard::Ended => {
                let errors: Vec<String> = live.errors.drain(..).collect();
                talk.let_go();
                talk.touched = true;
                if talk.turn.is_some() {
                    let name = talk.chat.agent.label();
                    let why = if errors.is_empty() {
                        format!("{name} ended.")
                    } else {
                        format!("{name} ended: {}", errors.join(" "))
                    };
                    self.over(id, Some(why));
                }
            }
        }
    }

    fn take(&mut self, id: i64, said: Said) {
        let Some(talk) = self.talks.get_mut(&id) else {
            return;
        };
        match said {
            Said::Session { id, model } => {
                if id.is_some() && talk.chat.session != id {
                    talk.chat.session = id;
                    talk.touched = true;
                }
                if let Some(model) = model
                    && talk.chat.model != model
                {
                    talk.chat.model = model;
                    talk.touched = true;
                }
            }
            Said::Working => {
                if talk.turn.is_none() {
                    let prompt = talk.chat.title.clone();
                    talk.begin(Turn {
                        prompt,
                        began: tasks::now(),
                        ..Turn::default()
                    });
                }
            }
            Said::More(more) => {
                let at = match talk.writing {
                    Some(at) => at,
                    None => {
                        let at = talk.push(Item::Text {
                            text: String::new(),
                        });
                        talk.writing = Some(at);
                        at
                    }
                };
                if let Some(Item::Text { text }) = talk.items().get_mut(at) {
                    text.push_str(&more);
                }
                talk.mark(at);
            }
            Said::Text(whole) => {
                let at = talk.writing.take();
                match at.and_then(|at| talk.items().get_mut(at).map(|item| (at, item))) {
                    Some((at, item)) => {
                        *item = Item::Text {
                            text: whole.clone(),
                        };
                        talk.mark(at);
                    }
                    None => {
                        talk.push(Item::Text {
                            text: whole.clone(),
                        });
                    }
                }
                if let Some(turn) = &mut talk.turn {
                    turn.say(&whole);
                }
            }
            Said::Cut => cut(talk),
            Said::Tool { id, name, detail } => {
                cut(talk);
                let known = talk
                    .items()
                    .iter()
                    .rposition(|item| matches!(item, Item::Tool { id: of, .. } if *of == id));
                let item = Item::Tool {
                    id,
                    name,
                    detail,
                    done: None,
                };
                match known {
                    Some(at) if talk.items()[at] != item => {
                        talk.items()[at] = item;
                        talk.mark(at);
                    }
                    Some(_) => {}
                    None => {
                        talk.push(item);
                    }
                }
            }
            Said::ToolDone { id, ok, wrote, ran } => {
                if let Some(turn) = &mut talk.turn {
                    turn.ran |= ran;
                    let wrote = wrote.into_iter().map(|(path, tool)| Wrote { path, tool });
                    turn.files.extend(wrote);
                }
                let at = talk.items().iter_mut().rposition(|item| match item {
                    Item::Tool { id: of, done, .. } if *of == id => {
                        *done = Some(ok);
                        true
                    }
                    _ => false,
                });
                if let Some(at) = at {
                    talk.mark(at);
                }
            }
            Said::Ask {
                ask,
                tool,
                detail,
                plan,
                edits,
            } => {
                let Some(live) = &mut talk.live else { return };
                // Claude Code does what its mode says by itself, and still asks where it
                // finds a step risky. opencode asks all it is told to ask.
                let mode = talk.chat.agent == memory::Agent::Opencode
                    && match live.permit {
                        Permit::Auto => true,
                        Permit::Edits => edits,
                        Permit::Ask | Permit::Plan => false,
                    };
                if !plan && (is_ours(&tool) || talk.always.contains(&tool) || mode) {
                    live.agent.answer(&ask, Verdict::Allow);
                    return;
                }
                cut(talk);
                talk.push(Item::Approve {
                    ask,
                    tool,
                    detail,
                    plan,
                    open: true,
                    allowed: None,
                });
                self.needs_you(id);
            }
            Said::Questions { ask, questions } => {
                cut(talk);
                talk.push(Item::Questions {
                    ask,
                    questions,
                    open: true,
                    answers: None,
                });
                self.needs_you(id);
            }
            Said::Withdrawn { ask: gone } => {
                let at = talk.items().iter_mut().rposition(|item| match item {
                    Item::Approve { ask, open, .. } | Item::Questions { ask, open, .. }
                        if *open && *ask == gone =>
                    {
                        *open = false;
                        true
                    }
                    _ => false,
                });
                if let Some(at) = at {
                    talk.mark(at);
                    talk.look();
                }
            }
            Said::Usage {
                tokens,
                window,
                cost,
            } => {
                let before = talk.live.as_ref().map_or(0.0, |live| live.cost);
                let chat = &mut talk.chat;
                chat.tokens = tokens.unwrap_or(chat.tokens);
                chat.window = window.unwrap_or(chat.window);
                chat.cost = match cost {
                    Some(Cost::Process(cost)) => before + cost,
                    Some(Cost::Session(cost)) => cost,
                    None => chat.cost,
                };
                // Told with the next change of the list: it comes with every message.
                self.changed |= cost.is_some() || window.is_some();
            }
            Said::Offer(offer) => log(self.db.set_offer(talk.chat.agent, &offer)),
            Said::Jobs(jobs) => {
                if talk.chat.jobs != jobs {
                    talk.chat.jobs = jobs;
                    talk.touched = true;
                }
            }
            Said::Note(text) => talk.note(text),
            Said::Over { error } => self.over(id, error),
        }
    }

    fn needs_you(&mut self, id: i64) {
        let Some(talk) = self.talks.get_mut(&id) else {
            return;
        };
        talk.chat.unread = true;
        talk.look();
        let alert = Alert {
            chat: id,
            title: talk.chat.name().to_string(),
            text: format!(
                "{} {}",
                talk.chat.agent.label(),
                talk.chat.asks.as_deref().unwrap_or("needs you")
            ),
        };
        (self.tell)(News::Alert(alert));
    }

    /// A turn is over.
    fn over(&mut self, id: i64, error: Option<String>) {
        let Some(talk) = self.talks.get_mut(&id) else {
            return;
        };
        cut(talk);
        let stopped = talk.stopping.take().is_some();
        let Some(turn) = talk.turn.take() else {
            return;
        };
        // No answer can be waited for any more.
        talk.drop_asks("The turn is over.");
        let well = error.is_none() && !stopped;
        for at in 0..talk.items().len() {
            if let Item::Tool {
                done: done @ None, ..
            } = &mut talk.items()[at]
            {
                *done = Some(well);
                talk.mark(at);
            }
        }
        if stopped {
            talk.note("Stopped.");
        } else if let Some(why) = &error {
            talk.note(why.as_str());
        }
        talk.rests = Instant::now();
        talk.chat.since = None;
        talk.chat.updated = now();
        // What was queued after a turn that failed waits to be let go.
        talk.chat.held = !well && !talk.chat.waiting.is_empty();
        talk.chat.unread |= !stopped;
        talk.look();
        let chat = talk.chat.clone();
        self.keep_all();
        match self.learn(&chat, &turn) {
            Ok(true) => (self.tell)(News::Learn),
            Ok(false) => {}
            Err(e) => log(Err(e)),
        }
        if let (Some(task), true) = (chat.task, well) {
            log(self.report(task, &chat, &turn));
        }
        if well && !chat.waiting.is_empty() {
            self.next(id);
            return;
        }
        if !stopped {
            let text = match (&error, turn.last.is_empty()) {
                (Some(why), _) => format!("{} stopped: {why}", chat.agent.label()),
                (None, true) => format!("{} is done.", chat.agent.label()),
                (None, false) => one_line(&turn.last, 200),
            };
            (self.tell)(News::Alert(Alert {
                chat: id,
                title: chat.name().to_string(),
                text,
            }));
        }
    }

    // ----- memory and tasks -----

    /// Write down where the files come from, and leave the turn for the extractor where the
    /// project's settings say so: then the answer is `true`.
    fn learn(&self, chat: &Chat, turn: &Turn) -> io::Result<bool> {
        if turn.files.is_empty() {
            return Ok(false);
        }
        let Ok(root) = self.root(chat.project) else {
            return Ok(false);
        };
        let mut memory = Memory::open(&self.file, chat.project)?;
        turns::record(
            &mut memory,
            &root,
            &turns::Turn {
                agent: agent_name(chat.agent).into(),
                session: chat.session.clone().unwrap_or_default(),
                at: 0,
                prompt: turn.prompt.clone(),
                attached: turn.attached.clone(),
                model: chat.model.clone(),
                reply: turn.reply.clone(),
                files: turn.files.clone(),
            },
        )
        .map(|done| done.queued)
    }

    /// What the agent is told of its task, before the first message.
    fn brief(&self, id: i64) -> String {
        let Ok(Some(task)) = self.db.task(id) else {
            return String::new();
        };
        let mut brief = format!(
            "this chat works on task {id} of the user's board, “{}”. Read it with task_read first. \
             Keep it up to date: tick its steps as they are finished, and when a run of work is \
             complete, say in a comment with task_comment what was done, how it was checked and \
             what is left.",
            one_line(&task.title, 200)
        );
        let board = self.db.board(task.project).unwrap_or_default();
        match board.lane_named("Review").filter(|lane| !lane.done) {
            Some(lane) => brief.push_str(&format!(
                " When all of it is finished, move it to {0} with task_update: the user looks at \
                 it there. From {0} only the user moves it on, so never move it to a lane for \
                 done tasks.",
                lane.name
            )),
            None => brief.push_str(" Leave it to the user to mark it as done."),
        }
        brief
    }

    /// Work on a task begins: it goes to the lane for that, when it has not got there.
    fn take_up(&self, id: i64, agent: memory::Agent) -> io::Result<()> {
        let Some(task) = self.db.task(id)? else {
            return Ok(());
        };
        let board = self.db.board(task.project)?;
        let place = |lane: u32| board.lanes.iter().position(|l| l.id == lane);
        if let Some(to) = board.lane_named("In progress").filter(|lane| !lane.done)
            && task.open()
            && place(task.lane) < place(to.id)
        {
            self.db.move_task(id, to.id, None, YOU)?;
        }
        self.db
            .change_task(id, |task| {
                task.log(YOU, format!("opened a chat with {} on this", agent.label()));
            })
            .map(|_| ())
    }

    /// A run on a task is complete. When the agent wrote no comment about it, what it said
    /// last is one.
    fn report(&self, id: i64, chat: &Chat, turn: &Turn) -> io::Result<()> {
        // A question that was answered is no progress.
        if (!turn.ran && turn.files.is_empty()) || turn.last.is_empty() {
            return Ok(());
        }
        let name = agent_name(chat.agent);
        self.db
            .change_task(id, |task| {
                let told = task
                    .comments
                    .iter()
                    .any(|c| c.by != YOU && c.at >= turn.began);
                if !told {
                    let mut text: String = turn.last.chars().take(COMMENT).collect();
                    if text.len() < turn.last.len() {
                        text.push('…');
                    }
                    task.comment(name, &text, chat.session.as_deref());
                }
            })
            .map(|_| ())
    }
}

impl Turn {
    fn say(&mut self, text: &str) {
        if text.trim().is_empty() {
            return;
        }
        if !self.reply.is_empty() {
            self.reply.push_str("\n\n");
        }
        self.reply.push_str(text.trim());
        self.last = text.trim().to_string();
    }
}

/// The text that is written is whole: what comes next is another.
fn cut(talk: &mut Talk) {
    let Some(at) = talk.writing.take() else {
        return;
    };
    let text = match talk.items().get(at) {
        Some(Item::Text { text }) => text.clone(),
        _ => return,
    };
    if let Some(turn) = &mut talk.turn {
        turn.say(&text);
    }
}

/// The agents that are on this machine. They are looked for each time: one may have been
/// installed since.
pub struct Installed;

impl Agents for Installed {
    fn start(
        &self,
        agent: memory::Agent,
        start: &Start,
        heard: Arc<dyn Fn(Heard) + Send + Sync>,
    ) -> Result<(Box<dyn Agent>, Process), String> {
        Programs::find().start(agent, start, heard)
    }

    fn terminal(&self, agent: memory::Agent, folder: &Path, session: &str) -> Result<(), String> {
        Programs::find().terminal(agent, folder, session)
    }
}

impl Agents for Programs {
    fn start(
        &self,
        agent: memory::Agent,
        start: &Start,
        heard: Arc<dyn Fn(Heard) + Send + Sync>,
    ) -> Result<(Box<dyn Agent>, Process), String> {
        let program = self
            .of(agent)
            .ok_or_else(|| format!("{} was not found on this machine.", agent.label()))?;
        let mlane = self.mlane.as_deref();
        Ok(match agent {
            memory::Agent::ClaudeCode => {
                let config = mlane.map(|mlane| claude::config(mlane, start));
                let file = start.own.join("mcp.json");
                if let Some(config) = &config {
                    std::fs::create_dir_all(&start.own)
                        .and_then(|()| std::fs::write(&file, config.to_string()))
                        .map_err(|e| format!("{}: {e}", file.display()))?;
                }
                let config = config.is_some().then_some(file.as_path());
                let command = claude::command(program, config, start);
                let (process, pen) = Process::spawn(command, heard)?;
                (Box::new(Claude::new(pen, &start.choice)), process)
            }
            memory::Agent::Opencode => {
                let command = opencode::command(program, mlane, start);
                let (process, pen) = Process::spawn(command, heard)?;
                (Box::new(Opencode::new(pen, start)), process)
            }
        })
    }

    fn terminal(&self, agent: memory::Agent, folder: &Path, session: &str) -> Result<(), String> {
        let program = self
            .of(agent)
            .ok_or_else(|| format!("{} was not found on this machine.", agent.label()))?;
        let flag = match agent {
            memory::Agent::ClaudeCode => "--resume",
            memory::Agent::Opencode => "--session",
        };
        open_terminal(folder, program, &[flag, session])
    }
}

#[cfg(test)]
mod tests;
