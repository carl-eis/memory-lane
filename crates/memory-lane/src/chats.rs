//! The chats with agents, in a panel at the right of every page. Taken from Asset Studio.
//!
//! The daemon has the chats and runs their agents; this shows what it tells, and asks it for
//! what a click means. What is typed and not sent is kept by it too, so that a window can
//! close at any time.

mod composer;
mod talk;
mod view;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};

use eframe::egui;
use egui_commonmark::CommonMarkCache;
use memory_core::chats::{
    Attached, Chat, Do, Happened, Item, Message, Offer, Question, Reply, Status, Tally, one_line,
};
use memory_core::memory::{Agent, Record, State};
use memory_core::tasks::{Image, Task};
use memory_core::{Db, Memory, Project};

use crate::app::{Action, Scope};
use crate::board::pictures::{Picture, Source, Thumbs, take};

/// The largest side and size of an image that is sent.
const SIDE: u32 = 2000;
const BYTES: usize = 3_500_000;

/// What is in a chat's message box.
#[derive(Default)]
struct Input {
    text: String,
    with: Vec<Attached>,
    images: Vec<Image>,
    /// How many images are still read.
    reading: usize,
    /// The text as the daemon has it.
    kept: String,
}

/// What is chosen for one question before it is sent.
#[derive(Clone, Debug, Default, PartialEq)]
struct Pick {
    chosen: Vec<usize>,
    other: bool,
    typed: String,
}

impl Pick {
    fn toggle(&mut self, n: usize, multi: bool) {
        if let Some(at) = self.chosen.iter().position(|c| *c == n) {
            self.chosen.remove(at);
            return;
        }
        if !multi {
            self.chosen.clear();
            self.other = false;
        }
        self.chosen.push(n);
        self.chosen.sort_unstable();
    }

    fn toggle_other(&mut self, multi: bool) {
        self.other = !self.other;
        if self.other && !multi {
            self.chosen.clear();
        }
    }

    /// The answer, once there is one.
    fn reply(&self, question: &Question) -> Option<Reply> {
        let typed = if self.other || question.options.is_empty() {
            self.typed.trim()
        } else {
            ""
        };
        if (self.other && typed.is_empty()) || (self.chosen.is_empty() && typed.is_empty()) {
            return None;
        }
        let picked = self
            .chosen
            .iter()
            .filter_map(|n| question.options.get(*n))
            .map(|(label, _)| label.clone())
            .collect();
        Some(Reply {
            picked,
            typed: typed.into(),
        })
    }
}

/// An image that was read for a chat.
struct Read {
    chat: i64,
    image: Result<(String, Vec<u8>), String>,
}

/// What the panel reads of the rest of the window.
pub struct Env<'a> {
    pub projects: &'a [Project],
    pub scope: Scope,
    pub db: &'a Db,
    pub file: &'a Path,
    /// The daemon runs, or starts.
    pub running: bool,
    pub starting: bool,
    /// The user looks at this window, and nothing lies over the panel.
    pub looks: bool,
}

impl Env<'_> {
    fn project(&self, id: i64) -> Option<&Project> {
        self.projects.iter().find(|p| p.id == id)
    }

    /// The project a new chat is in: the one that is looked at, when it has a folder.
    fn here(&self) -> Option<&Project> {
        match self.scope {
            Scope::Project(id) => self.project(id).filter(|p| p.root.is_some()),
            Scope::All => None,
        }
    }
}

/// A list is drawn anew only when its line changed or the panel's width did.
#[derive(Default)]
struct Heights {
    width: f32,
    of: HashMap<usize, f32>,
}

pub struct Panel {
    pub open: bool,
    /// The list of chats takes the place of the conversation.
    listing: bool,
    all: Vec<Chat>,
    shown: Option<i64>,
    said: HashMap<i64, Vec<Item>>,
    /// The chats whose lines were asked for.
    asked: HashSet<i64>,
    inputs: HashMap<i64, Input>,
    picks: HashMap<(i64, String), Vec<Pick>>,
    /// The runs of tools that are unfolded.
    unfolded: HashSet<(i64, usize)>,
    heights: Heights,
    /// The message box takes the keys.
    focus: bool,
    cache: CommonMarkCache,
    thumbs: Thumbs,
    picture: Option<Picture>,
    search: String,
    /// What can be attached, while the menu for it is open.
    things: Option<Vec<Attached>>,
    models: String,
    offers: HashMap<Agent, Offer>,
    read: Receiver<Read>,
    reads: Sender<Read>,
}

impl Default for Panel {
    fn default() -> Self {
        let (reads, read) = mpsc::channel();
        Self {
            open: false,
            listing: false,
            all: Vec::new(),
            shown: None,
            said: HashMap::new(),
            asked: HashSet::new(),
            inputs: HashMap::new(),
            picks: HashMap::new(),
            unfolded: HashSet::new(),
            heights: Heights::default(),
            focus: false,
            cache: CommonMarkCache::default(),
            thumbs: Thumbs::default(),
            picture: None,
            search: String::new(),
            things: None,
            models: String::new(),
            offers: HashMap::new(),
            read,
            reads,
        }
    }
}

impl Panel {
    pub fn all(&self) -> &[Chat] {
        &self.all
    }

    pub fn tally(&self) -> Tally {
        Tally::of(&self.all)
    }

    /// The chat that is shown.
    pub fn chat(&self) -> Option<&Chat> {
        let id = self.shown?;
        self.all.iter().find(|c| c.id == id)
    }

    fn opened(&self) -> impl Iterator<Item = &Chat> {
        self.all.iter().filter(|c| c.open)
    }

    /// The chat that needs the user most, or failing that one that is open.
    fn best(&self) -> Option<i64> {
        self.opened()
            .max_by_key(|c| (c.status == Status::NeedsYou, c.unread, c.updated))
            .map(|c| c.id)
    }

    pub fn read(&mut self, db: &Db) {
        for agent in Agent::ALL {
            self.offers.insert(agent, db.offer(agent));
        }
    }

    /// The daemon is gone, and with it what it told.
    fn forget(&mut self) {
        self.all.clear();
        self.said.clear();
        self.asked.clear();
    }

    /// Take in what the daemon told. `None` is its end.
    pub fn take(&mut self, news: Vec<Option<Happened>>) {
        for one in news {
            match one {
                None => self.forget(),
                Some(Happened::Chats(all)) => {
                    let gone = |id: &i64| !all.iter().any(|c| c.id == *id);
                    self.said.retain(|id, _| !gone(id));
                    self.inputs.retain(|id, _| !gone(id));
                    self.asked.retain(|id| !gone(id));
                    if self.shown.as_ref().is_some_and(gone) {
                        self.shown = None;
                    }
                    self.all = all;
                    if self.shown.is_none() {
                        self.shown = self.best();
                    }
                }
                Some(Happened::All { chat, items }) => {
                    if self.shown == Some(chat) {
                        self.heights.of.clear();
                    }
                    self.said.insert(chat, items);
                }
                Some(Happened::Item { chat, at, item }) => {
                    if self.shown == Some(chat) {
                        self.heights.of.remove(&at);
                        // It may join the run of tools before it.
                        self.heights.of.retain(|from, _| *from + 40 < at);
                    }
                    // Not asked for: all of it comes when it is.
                    let Some(items) = self.said.get_mut(&chat) else {
                        continue;
                    };
                    if at < items.len() {
                        items[at] = item;
                    } else {
                        items.push(item);
                    }
                }
            }
        }
    }

    /// Take in the images that were read. Returns what went wrong.
    pub fn poll(&mut self, db: &Db) -> Option<String> {
        let mut wrong = None;
        while let Ok(read) = self.read.try_recv() {
            let input = self.inputs.entry(read.chat).or_default();
            input.reading = input.reading.saturating_sub(1);
            let kept = read.image.and_then(|(name, bytes)| {
                db.keep_chat_image(read.chat, &name, &bytes)
                    .map_err(|e| e.to_string())
            });
            match kept {
                Ok(image) => input.images.push(image),
                Err(why) => wrong = Some(why),
            }
        }
        wrong
    }

    /// Show a chat, or the one that needs the user most.
    pub fn show(&mut self, id: Option<i64>, todo: &mut Vec<Action>) {
        self.open = true;
        self.listing = false;
        let id = id.or(self.shown).or_else(|| self.best());
        if self.shown != id {
            self.keep_draft(todo);
            self.shown = id;
            self.heights = Heights::default();
        }
        self.focus = true;
    }

    /// Have the daemon keep what is typed.
    pub fn keep_draft(&mut self, todo: &mut Vec<Action>) {
        let Some(chat) = self.shown else { return };
        if let Some(input) = self.inputs.get_mut(&chat)
            && input.kept != input.text
        {
            input.kept.clone_from(&input.text);
            let text = input.text.clone();
            todo.push(Action::Chat(Do::Draft { chat, text }));
        }
    }

    /// Put something with the next message of the shown chat.
    pub fn attach(&mut self, one: Attached) {
        let Some(chat) = self.shown else { return };
        let with = &mut self.inputs.entry(chat).or_default().with;
        if !with.contains(&one) {
            with.push(one);
        }
        self.open = true;
        self.listing = false;
        self.focus = true;
    }

    /// Read images for a chat on a thread; [`Self::poll`] takes them in.
    pub fn take_images(&mut self, ctx: &egui::Context, chat: i64, from: Vec<Source>) {
        self.inputs.entry(chat).or_default().reading += from.len();
        let (tell, ctx) = (self.reads.clone(), ctx.clone());
        std::thread::spawn(move || {
            for source in from {
                let image = take(source).and_then(|(name, bytes)| fitting(name, bytes));
                let _ = tell.send(Read { chat, image });
                ctx.request_repaint();
            }
        });
    }

    /// The message was taken: the box is empty again.
    pub fn sent(&mut self, chat: i64) {
        let input = self.inputs.entry(chat).or_default();
        input.text.clear();
        input.kept.clear();
        input.with.clear();
        input.images.clear();
        self.focus = true;
    }

    /// The box as it is sent.
    fn message(&self, chat: i64) -> Message {
        let Some(input) = self.inputs.get(&chat) else {
            return Message::default();
        };
        Message {
            id: 0,
            text: input.text.trim().to_string(),
            with: input.with.clone(),
            images: input.images.clone(),
        }
    }

    pub fn select_input(&mut self, chat: i64, message: &Message) {
        let input = self.inputs.entry(chat).or_default();
        input.text.clone_from(&message.text);
        input.with.clone_from(&message.with);
        input.images.clone_from(&message.images);
        self.focus = true;
    }
}

/// An image in a form and size that every agent takes.
fn fitting(name: String, bytes: Vec<u8>) -> Result<(String, Vec<u8>), String> {
    use image::ImageFormat::{Gif, Jpeg, Png, WebP};
    let read = |e: image::ImageError| format!("{name}: {e}");
    let format = image::guess_format(&bytes).map_err(read)?;
    let picture = image::load_from_memory(&bytes).map_err(read)?;
    let known = [(Png, "png"), (Jpeg, "jpg"), (WebP, "webp"), (Gif, "gif")];
    let known = known.iter().find(|(f, _)| *f == format);
    let mut side = picture.width().max(picture.height());
    if let Some((_, ending)) = known
        && side <= SIDE
        && bytes.len() <= BYTES
    {
        // Its ending says what it is, and is what the agent is told.
        let stem = Path::new(&name).file_stem().unwrap_or_default();
        let named = format!("{}.{ending}", stem.to_string_lossy());
        return Ok((named, bytes));
    }
    side = side.min(SIDE);
    let stem = Path::new(&name).file_stem().unwrap_or_default();
    let named = format!("{}.png", stem.to_string_lossy());
    loop {
        let mut out = std::io::Cursor::new(Vec::new());
        picture
            .thumbnail(side, side)
            .write_to(&mut out, Png)
            .map_err(read)?;
        let out = out.into_inner();
        if out.len() <= BYTES || side < 200 {
            return Ok((named, out));
        }
        side = side * 3 / 4;
    }
}

/// A task, as it goes with a message.
pub fn of_task(task: &Task) -> Attached {
    Attached {
        label: format!("task {} · {}", task.id, one_line(&task.title, 40)),
        text: format!(
            "task {}, “{}”. Read it with task_read.",
            task.id,
            one_line(&task.title, 200)
        ),
    }
}

/// A memory, as it goes with a message.
pub fn of_record(record: &Record) -> Attached {
    let why = if record.why.is_empty() {
        String::new()
    } else {
        format!(" Why: {}", record.why)
    };
    Attached {
        label: format!("memory {} · {}", record.id, one_line(&record.text, 40)),
        text: format!(
            "memory {} ({}): {}{why}",
            record.id,
            record.kind.label().to_lowercase(),
            record.text
        ),
    }
}

/// What can be attached in a project: its open tasks, then its memories.
fn things(file: &Path, project: i64) -> Vec<Attached> {
    let read = || -> std::io::Result<Vec<Attached>> {
        let memory = Memory::open(file, project)?;
        let mut tasks = memory.db().tasks(Some(project))?;
        tasks.retain(Task::open);
        tasks.sort_by_key(|t| std::cmp::Reverse(t.id));
        let mut all: Vec<Attached> = tasks.iter().map(of_task).collect();
        let records = memory.records()?;
        all.extend(
            records
                .iter()
                .filter(|r| r.state == State::Current)
                .map(of_record),
        );
        Ok(all)
    };
    read().unwrap_or_default()
}

/// The images of a message with their files.
fn files(db: &Db, chat: i64, images: &[Image]) -> Vec<(PathBuf, String)> {
    let folder = db.chat_folder(chat);
    images
        .iter()
        .map(|i| (folder.join(&i.file), i.name.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_is_ready_once_each_question_has_one() {
        let question = Question {
            text: "Which?".into(),
            options: vec![("A".into(), String::new()), ("B".into(), String::new())],
            ..Question::default()
        };
        let mut pick = Pick::default();
        assert!(pick.reply(&question).is_none());
        pick.toggle(0, false);
        pick.toggle(1, false);
        assert_eq!(pick.reply(&question).unwrap().picked, ["B"]);
        pick.toggle_other(false);
        assert!(pick.reply(&question).is_none(), "other words are missing");
        pick.typed = " c ".into();
        let reply = pick.reply(&question).unwrap();
        assert!(reply.picked.is_empty() && reply.typed == "c");
        // Any of them, and other words too.
        pick.toggle(1, true);
        pick.toggle(0, true);
        assert_eq!(pick.reply(&question).unwrap().text(), "A, B, c");
        // Without choices the words are the answer.
        let free = Question::default();
        let pick = Pick {
            typed: "4".into(),
            ..Pick::default()
        };
        assert_eq!(pick.reply(&free).unwrap().typed, "4");
    }

    #[test]
    fn images_are_made_to_fit() {
        let mut bmp = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(2400, 10)
            .write_to(&mut bmp, image::ImageFormat::Bmp)
            .unwrap();
        let (name, bytes) = fitting("a.bmp".into(), bmp.into_inner()).unwrap();
        assert_eq!(name, "a.png");
        let small = image::load_from_memory(&bytes).unwrap();
        assert_eq!(small.width(), SIDE);
        // One that fits is sent as it is.
        assert_eq!(fitting("b.png".into(), bytes.clone()).unwrap().1, bytes);
        assert!(fitting("c.png".into(), b"no".to_vec()).is_err());
    }

    #[test]
    fn what_the_daemon_tells_is_put_in_its_place() {
        let mut panel = Panel::default();
        let chat = |id, status| Chat {
            id,
            status,
            open: true,
            ..Chat::default()
        };
        let text = |text: &str| Item::Text { text: text.into() };
        panel.take(vec![Some(Happened::Chats(vec![
            chat(1, Status::Idle),
            chat(2, Status::NeedsYou),
        ]))]);
        assert_eq!(panel.shown, Some(2), "the one that needs the user");
        let item = |at, words: &str| {
            Some(Happened::Item {
                chat: 2,
                at,
                item: text(words),
            })
        };
        panel.take(vec![item(0, "early")]);
        assert!(panel.said.is_empty(), "all of it is still to come");
        panel.take(vec![
            Some(Happened::All {
                chat: 2,
                items: vec![text("early")],
            }),
            item(1, "la"),
            item(1, "later"),
        ]);
        assert_eq!(panel.said[&2], [text("early"), text("later")]);
        panel.take(vec![Some(Happened::Chats(vec![chat(1, Status::Idle)]))]);
        assert_eq!(panel.shown, Some(1));
        assert!(panel.said.is_empty());
        panel.take(vec![None]);
        assert!(panel.all().is_empty());
    }
}
