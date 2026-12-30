//! Tasks: what is to be done, on a board for each project, with the user's own lanes.
//!
//! A task belongs to a project, or to the global one. Its lane, labels, steps, comments and
//! what it is about are one JSON body, so a field can be added without a new schema; what is
//! searched or counted has a column beside it.
//!
//! Every change is read and written in one step ([`Db::change_task`]): the window, the
//! command line and several agents write the same task, and none loses another's change.
//! Times are in milliseconds, so that what happened in one second keeps its order.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};

pub use jiff::civil::Date;
use rusqlite::{OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};

use crate::db::{Db, error};
use crate::memory::Thing;

/// The second step of the database's schema.
pub const SCHEMA: &str = "
    CREATE TABLE boards (project INTEGER PRIMARY KEY REFERENCES projects (id) ON DELETE CASCADE,
                         body TEXT NOT NULL);
    -- AUTOINCREMENT: agents and memories keep a task's id, so it is never given to another.
    CREATE TABLE tasks  (id INTEGER PRIMARY KEY AUTOINCREMENT,
                         project INTEGER NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
                         open INTEGER NOT NULL, updated INTEGER NOT NULL,
                         title TEXT NOT NULL, words TEXT NOT NULL, body TEXT NOT NULL,
                         -- The hash of its text when the extractor last read it.
                         learned TEXT);
    CREATE INDEX tasks_project ON tasks (project, open);
    CREATE VIRTUAL TABLE tasks_fts USING fts5(title, words, content='tasks', content_rowid='id');
    CREATE TRIGGER tasks_ai AFTER INSERT ON tasks BEGIN
        INSERT INTO tasks_fts (rowid, title, words) VALUES (new.id, new.title, new.words);
    END;
    CREATE TRIGGER tasks_ad AFTER DELETE ON tasks BEGIN
        INSERT INTO tasks_fts (tasks_fts, rowid, title, words)
            VALUES ('delete', old.id, old.title, old.words);
        DELETE FROM mem_vectors WHERE kind = 'task' AND id = old.id;
        DELETE FROM mem_links WHERE b_kind = 'task' AND b_id = CAST(old.id AS TEXT);
    END;
    CREATE TRIGGER tasks_au AFTER UPDATE OF title, words ON tasks
    WHEN old.title <> new.title OR old.words <> new.words BEGIN
        INSERT INTO tasks_fts (tasks_fts, rowid, title, words)
            VALUES ('delete', old.id, old.title, old.words);
        INSERT INTO tasks_fts (rowid, title, words) VALUES (new.id, new.title, new.words);
        DELETE FROM mem_vectors WHERE kind = 'task' AND id = old.id;
    END;
";

/// Who did something, when it was the user.
pub const YOU: &str = "you";
/// How many lines of activity a task keeps.
const EVENTS_MAX: usize = 200;
/// The room between two cards of a lane, so that others fit between them.
const GAP: f64 = 1000.0;
/// The longest title.
pub const TITLE_MAX: usize = 300;
/// The colours new labels are given, in turn.
const COLORS: [&str; 8] = [
    "e8746f", "f5b544", "98c379", "6cb8f0", "c678dd", "56b6c2", "d19a66", "8a939c",
];

/// Milliseconds since 1970, now.
pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// The day it is where the user is.
pub fn today() -> Date {
    jiff::ZonedDateTime::now().date()
}

/// When the day began where the user is, in seconds.
pub fn midnight() -> i64 {
    let now = jiff::ZonedDateTime::now();
    now.start_of_day().unwrap_or(now).timestamp().as_second()
}

/// A day as `2026-12-31`.
pub fn parse_date(text: &str) -> Result<Date, String> {
    text.trim()
        .parse()
        .map_err(|_| format!("`{text}` is not a day; write it as 2026-12-31."))
}

/// A lane of a board.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lane {
    /// Stays the same when the lane is renamed or moved.
    pub id: u32,
    pub name: String,
    /// A task moved here is done, and one moved out is open again.
    #[serde(default)]
    pub done: bool,
}

/// A label: a name and a colour of six hex digits.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Label {
    pub name: String,
    pub color: String,
}

/// A project's lanes, left to right, and the labels its tasks can have.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Board {
    pub lanes: Vec<Lane>,
    #[serde(default)]
    pub labels: Vec<Label>,
}

impl Default for Board {
    fn default() -> Self {
        let lanes = ["Backlog", "To do", "In progress", "Review", "Done"];
        Self {
            lanes: (1..)
                .zip(lanes)
                .map(|(id, name)| Lane {
                    id,
                    name: name.into(),
                    done: name == "Done",
                })
                .collect(),
            labels: [
                ("bug", "e8746f"),
                ("feature", "98c379"),
                ("docs", "6cb8f0"),
                ("idea", "c678dd"),
            ]
            .map(|(name, color)| Label {
                name: name.into(),
                color: color.into(),
            })
            .into(),
        }
    }
}

impl Board {
    pub fn lane(&self, id: u32) -> Option<&Lane> {
        self.lanes.iter().find(|l| l.id == id)
    }

    /// The lane a task is shown in: its own, or the first when that is gone.
    pub fn lane_of(&self, task: &Task) -> Option<&Lane> {
        self.lane(task.lane).or(self.lanes.first())
    }

    pub fn lane_named(&self, name: &str) -> Option<&Lane> {
        let name = name.trim().to_lowercase();
        self.lanes.iter().find(|l| l.name.to_lowercase() == name)
    }

    pub fn label(&self, name: &str) -> Option<&Label> {
        self.labels.iter().find(|l| l.name == name)
    }

    /// Make the labels that are not there yet.
    pub fn add_labels(&mut self, names: &[String]) {
        for name in names {
            if self.label(name).is_none() {
                self.labels.push(Label {
                    name: name.clone(),
                    color: COLORS[self.labels.len() % COLORS.len()].into(),
                });
            }
        }
    }

    pub fn add_lane(&mut self, name: &str) {
        let id = self.lanes.iter().map(|l| l.id).max().unwrap_or(0) + 1;
        self.lanes.push(Lane {
            id,
            name: name.trim().into(),
            done: false,
        });
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Priority {
    Low,
    Medium,
    High,
    Urgent,
}

impl Priority {
    pub const ALL: [Self; 4] = [Self::Urgent, Self::High, Self::Medium, Self::Low];

    pub fn key(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Urgent => "urgent",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Low => "Low",
            Self::Medium => "Medium",
            Self::High => "High",
            Self::Urgent => "Urgent",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim().to_lowercase();
        Self::ALL.into_iter().find(|p| p.key() == text)
    }
}

/// One line of a task's checklist.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    pub id: u64,
    pub text: String,
    #[serde(default)]
    pub done: bool,
}

/// An image of a task or of a comment: a file in the task's folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Image {
    /// The name it is shown by.
    pub name: String,
    /// The file's name in the task's folder of images.
    pub file: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Comment {
    pub id: u64,
    /// Who wrote it: [`YOU`], or an agent's name.
    pub by: String,
    pub body: String,
    pub at: i64,
    #[serde(default)]
    pub edited: bool,
    /// The agent's session it was written in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<Image>,
}

/// Something that happened to a task: a move, a label.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub at: i64,
    pub by: String,
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Task {
    /// The row's, unique over all projects.
    #[serde(skip)]
    pub id: i64,
    #[serde(skip)]
    pub project: i64,
    pub title: String,
    /// Markdown.
    pub body: String,
    /// When it was done. `None` while it is open.
    pub closed_at: Option<i64>,
    pub archived: bool,
    pub lane: u32,
    /// Where it is in its lane: smaller is higher.
    pub pos: f64,
    /// The labels' names.
    pub labels: Vec<String>,
    pub priority: Option<Priority>,
    pub due: Option<Date>,
    pub steps: Vec<Step>,
    pub branch: Option<String>,
    /// What it is about. The memories about a task say so themselves, as `task:<id>`.
    pub about: Vec<Thing>,
    pub images: Vec<Image>,
    pub comments: Vec<Comment>,
    pub events: Vec<Event>,
    /// Who made it.
    pub by: String,
    pub created_at: i64,
    pub updated_at: i64,
    /// The last id given to a step or a comment.
    last_id: u64,
}

impl Task {
    pub fn new(project: i64, title: &str, by: &str, lane: &Lane) -> Self {
        let at = now();
        let mut task = Self {
            project,
            title: title.trim().chars().take(TITLE_MAX).collect(),
            by: by.into(),
            created_at: at,
            updated_at: at,
            lane: lane.id,
            closed_at: lane.done.then_some(at),
            ..Self::default()
        };
        task.log(by, "made this");
        task
    }

    pub fn done(&self) -> bool {
        self.closed_at.is_some()
    }

    /// Whether the board counts it: not done and not put away.
    pub fn open(&self) -> bool {
        !self.done() && !self.archived
    }

    pub fn overdue(&self, today: Date) -> bool {
        self.open() && self.due.is_some_and(|due| due < today)
    }

    /// This task as a memory says what it is about.
    pub fn thing(&self) -> Thing {
        Thing::new("task", &self.id.to_string())
    }

    pub fn steps_done(&self) -> usize {
        self.steps.iter().filter(|s| s.done).count()
    }

    fn next_id(&mut self) -> u64 {
        self.last_id += 1;
        self.last_id
    }

    /// Note something that happened.
    pub fn log(&mut self, by: &str, text: impl Into<String>) {
        self.events.push(Event {
            at: now(),
            by: by.into(),
            text: text.into(),
        });
        let cut = self.events.len().saturating_sub(EVENTS_MAX);
        self.events.drain(..cut);
    }

    pub fn comment(&mut self, by: &str, body: &str, session: Option<&str>) -> &mut Comment {
        let id = self.next_id();
        let at = self.comments.len();
        self.comments.push(Comment {
            id,
            by: by.into(),
            body: body.trim().into(),
            at: now(),
            edited: false,
            session: session.map(str::to_string),
            images: Vec::new(),
        });
        &mut self.comments[at]
    }

    pub fn add_step(&mut self, text: &str) {
        let id = self.next_id();
        self.steps.push(Step {
            id,
            text: text.trim().into(),
            done: false,
        });
    }

    /// Put it in a lane. One that is done closes it, and leaving one opens it again.
    fn enter(&mut self, lane: &Lane, from: &str, by: &str) {
        if self.lane == lane.id {
            return;
        }
        self.lane = lane.id;
        if lane.done != self.done() {
            self.closed_at = lane.done.then(now);
        }
        self.log(by, format!("moved this from {from} to {}", lane.name));
    }

    /// Put it away, or take it out again.
    pub fn archive(&mut self, archived: bool, by: &str) {
        self.archived = archived;
        self.log(
            by,
            if archived {
                "archived this"
            } else {
                "took this out of the archive"
            },
        );
    }

    /// Set the field `of` finds and say so, when it differs.
    pub fn set<T: PartialEq>(
        &mut self,
        by: &str,
        name: &str,
        value: T,
        of: impl FnOnce(&mut Self) -> &mut T,
    ) {
        let field = of(self);
        if *field != value {
            *field = value;
            self.log(by, format!("changed the {name}"));
        }
    }

    /// Whether it holds every word of `query`, in lower case.
    pub fn matches(&self, query: &str) -> bool {
        let mut hay = format!("#{}\n{}\n{}\n", self.id, self.title, self.words());
        for thing in &self.about {
            hay.push_str(&thing.text());
            hay.push('\n');
        }
        let hay = hay.to_lowercase();
        query.split_whitespace().all(|word| hay.contains(word))
    }

    /// Its words beside the title, for the search.
    fn words(&self) -> String {
        let mut words = vec![self.body.as_str()];
        words.extend(self.labels.iter().map(String::as_str));
        words.extend(self.steps.iter().map(|s| s.text.as_str()));
        words.extend(self.comments.iter().map(|c| c.body.as_str()));
        words.retain(|w| !w.trim().is_empty());
        words.join("\n")
    }

    /// The task as the extractor reads it. `None` when it says no more than its title.
    fn reading(&self) -> Option<String> {
        if self.body.trim().is_empty() && self.comments.iter().all(|c| c.body.is_empty()) {
            return None;
        }
        let mut text = format!("{}\n\n{}\n", self.title, self.body.trim());
        for step in &self.steps {
            let mark = if step.done { 'x' } else { ' ' };
            text.push_str(&format!("- [{mark}] {}\n", step.text));
        }
        for comment in self.comments.iter().filter(|c| !c.body.is_empty()) {
            text.push_str(&format!("\nComment by {}:\n{}\n", comment.by, comment.body));
        }
        Some(text)
    }
}

/// The place between two cards. `None` for the lane's top or foot.
pub fn between(before: Option<f64>, after: Option<f64>) -> f64 {
    match (before, after) {
        (Some(a), Some(b)) => f64::midpoint(a, b),
        (Some(a), None) => a + GAP,
        (None, Some(b)) => b - GAP,
        (None, None) => GAP,
    }
}

/// A task that is done and that the extractor has not read as it is now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unread {
    pub id: i64,
    pub title: String,
    pub text: String,
    /// When it was done, in seconds.
    pub dated: i64,
    /// What [`Db::mark_learned`] takes.
    pub hash: String,
}

fn row(row: &Row<'_>) -> rusqlite::Result<(i64, i64, String)> {
    Ok((row.get(0)?, row.get(1)?, row.get(2)?))
}

fn task((id, project, body): (i64, i64, String)) -> io::Result<Task> {
    let task: Task = serde_json::from_str(&body).map_err(io::Error::other)?;
    Ok(Task {
        id,
        project,
        ..task
    })
}

fn hash(text: &str) -> String {
    blake3::hash(text.as_bytes()).to_hex()[..32].to_string()
}

impl Db {
    fn tasks_where(&self, clause: &str, args: &[&dyn rusqlite::ToSql]) -> io::Result<Vec<Task>> {
        let mut statement = self
            .conn()
            .prepare(&format!("SELECT id, project, body FROM tasks {clause}"))
            .map_err(error)?;
        let rows = statement.query_map(args, row).map_err(error)?;
        rows.map(|found| task(found.map_err(error)?)).collect()
    }

    /// The tasks of a project, or of all of them, the newest change first.
    pub fn tasks(&self, project: Option<i64>) -> io::Result<Vec<Task>> {
        self.tasks_where(
            "WHERE ?1 IS NULL OR project = ?1 ORDER BY updated DESC, id DESC",
            &[&project],
        )
    }

    pub fn task(&self, id: i64) -> io::Result<Option<Task>> {
        Ok(self.tasks_where("WHERE id = ?1", &[&id])?.pop())
    }

    /// How many open tasks each project has.
    pub fn task_counts(&self) -> io::Result<HashMap<i64, usize>> {
        let mut statement = self
            .conn()
            .prepare("SELECT project, count(*) FROM tasks WHERE open GROUP BY project")
            .map_err(error)?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get(0)?,
                    usize::try_from(row.get::<_, i64>(1)?).unwrap_or(0),
                ))
            })
            .map_err(error)?;
        rows.collect::<Result<_, _>>().map_err(error)
    }

    /// The place at the foot of a lane.
    fn foot(&self, project: i64, lane: u32) -> io::Result<f64> {
        self.conn()
            .query_row(
                "SELECT max(json_extract(body, '$.pos')) FROM tasks
                 WHERE project = ?1 AND json_extract(body, '$.lane') = ?2",
                params![project, lane],
                |row| row.get::<_, Option<f64>>(0),
            )
            .map(|last| between(last, None))
            .map_err(error)
    }

    /// Add a task at the foot of its lane. Its id is set.
    pub fn add_task(&self, task: &mut Task) -> io::Result<()> {
        if task.title.is_empty() {
            return Err(io::Error::other("a task needs a title"));
        }
        self.atomic(|| {
            task.pos = self.foot(task.project, task.lane)?;
            self.conn()
                .execute(
                    "INSERT INTO tasks (project, open, updated, title, words, body)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![
                        task.project,
                        task.open(),
                        task.updated_at,
                        task.title,
                        task.words(),
                        serde_json::to_string(task).map_err(io::Error::other)?
                    ],
                )
                .map_err(error)?;
            task.id = self.conn().last_insert_rowid();
            Ok(())
        })
    }

    /// Change a task. `None` when it is gone. One that `how` leaves as it was is not
    /// written.
    pub fn change_task(&self, id: i64, how: impl FnOnce(&mut Task)) -> io::Result<Option<Task>> {
        self.atomic(|| {
            let Some(before) = self.task(id)? else {
                return Ok(None);
            };
            let mut task = before.clone();
            how(&mut task);
            if task == before {
                return Ok(Some(task));
            }
            task.updated_at = now();
            self.conn()
                .execute(
                    "UPDATE tasks SET project = ?2, open = ?3, updated = ?4, title = ?5,
                                      words = ?6, body = ?7 WHERE id = ?1",
                    params![
                        id,
                        task.project,
                        task.open(),
                        task.updated_at,
                        task.title,
                        task.words(),
                        serde_json::to_string(&task).map_err(io::Error::other)?
                    ],
                )
                .map_err(error)?;
            Ok(Some(task))
        })
    }

    /// Move a task to a lane of its board: to `pos`, or to the lane's foot.
    pub fn move_task(
        &self,
        id: i64,
        lane: u32,
        pos: Option<f64>,
        by: &str,
    ) -> io::Result<Option<Task>> {
        self.atomic(|| {
            let Some(task) = self.task(id)? else {
                return Ok(None);
            };
            let board = self.board(task.project)?;
            let to = board
                .lane(lane)
                .ok_or_else(|| io::Error::other("that lane is gone"))?;
            let from = board.lane_of(&task).map_or("", |l| l.name.as_str());
            let pos = match pos {
                Some(pos) => pos,
                None if task.lane == lane => task.pos,
                None => self.foot(task.project, lane)?,
            };
            self.change_task(id, |task| {
                task.enter(to, from, by);
                task.pos = pos;
            })
        })
    }

    /// Move a task to another project's board: to the lane of the same name, or the first
    /// that leaves it open or done as it is. What it is about by a path or a commit means
    /// nothing there and is only kept in its activity.
    pub fn send_task(&self, id: i64, project: i64, by: &str) -> io::Result<()> {
        self.atomic(|| {
            let task = self
                .task(id)?
                .ok_or_else(|| io::Error::other(format!("there is no task {id}")))?;
            if task.project == project {
                return Ok(());
            }
            let name = |id: i64| -> io::Result<String> {
                self.project(id)?
                    .map(|p| p.name)
                    .ok_or_else(|| io::Error::other(format!("there is no project {id}")))
            };
            let (from, to) = (name(task.project)?, name(project)?);
            let here = self.board(task.project)?;
            let mut board = self.board(project)?;
            let lane = here
                .lane_of(&task)
                .and_then(|l| board.lane_named(&l.name))
                .filter(|l| l.done == task.done())
                .or_else(|| board.lanes.iter().find(|l| l.done == task.done()))
                .or(board.lanes.first())
                .map(|l| l.id)
                .ok_or_else(|| io::Error::other("that board has no lanes"))?;
            let pos = self.foot(project, lane)?;
            let had = board.labels.len();
            board.add_labels(&task.labels);
            if board.labels.len() != had {
                self.change_board(project, |b| b.labels = board.labels)?;
            }
            self.change_task(id, |task| {
                let bound = |t: &Thing| matches!(t.kind.as_str(), "file" | "doc" | "commit");
                let mut text = format!("moved this from {from} to {to}");
                let left: Vec<String> = task
                    .about
                    .iter()
                    .filter(|t| bound(t))
                    .map(Thing::text)
                    .collect();
                if !left.is_empty() {
                    text.push_str(&format!("; there it was about {}", left.join(", ")));
                }
                task.about.retain(|t| !bound(t));
                (task.project, task.lane, task.pos, task.branch) = (project, lane, pos, None);
                task.log(by, text);
            })?;
            Ok(())
        })
    }

    /// Delete a task with its images. The memories about it stay.
    pub fn delete_task(&self, id: i64) -> io::Result<()> {
        self.conn()
            .execute("DELETE FROM tasks WHERE id = ?1", [id])
            .map_err(error)?;
        self.drop_images(id);
        Ok(())
    }

    // ----- boards -----

    /// A project's board. One nobody changed has the usual lanes.
    pub fn board(&self, project: i64) -> io::Result<Board> {
        let body: Option<String> = self
            .conn()
            .query_row(
                "SELECT body FROM boards WHERE project = ?1",
                [project],
                |row| row.get(0),
            )
            .optional()
            .map_err(error)?;
        body.map_or_else(
            || Ok(Board::default()),
            |body| serde_json::from_str(&body).map_err(io::Error::other),
        )
    }

    pub fn change_board(&self, project: i64, how: impl FnOnce(&mut Board)) -> io::Result<()> {
        self.atomic(|| {
            let before = self.board(project)?;
            let mut board = before.clone();
            how(&mut board);
            if board == before {
                return Ok(());
            }
            self.conn()
                .execute(
                    "INSERT INTO boards (project, body) VALUES (?1, ?2)
                     ON CONFLICT (project) DO UPDATE SET body = ?2",
                    params![
                        project,
                        serde_json::to_string(&board).map_err(io::Error::other)?
                    ],
                )
                .map(|_| ())
                .map_err(error)
        })
    }

    /// Delete a lane. Its tasks go to the first of the others, open or done as they are,
    /// whatever that lane does to a task that is moved to it. The last lane stays.
    pub fn delete_lane(&self, project: i64, id: u32, by: &str) -> io::Result<()> {
        self.atomic(|| {
            let board = self.board(project)?;
            let (Some(gone), Some(to)) = (board.lane(id), board.lanes.iter().find(|l| l.id != id))
            else {
                return Err(io::Error::other("a board keeps at least one lane"));
            };
            for task in self.tasks(Some(project))? {
                if task.lane != id {
                    continue;
                }
                let pos = self.foot(project, to.id)?;
                self.change_task(task.id, |task| {
                    (task.lane, task.pos) = (to.id, pos);
                    task.log(
                        by,
                        format!("deleted the lane {}: this is in {} now", gone.name, to.name),
                    );
                })?;
            }
            self.change_board(project, |board| board.lanes.retain(|l| l.id != id))
        })
    }

    // ----- images -----

    /// The folder of a task's images, beside the database.
    pub fn task_images(&self, task: i64) -> PathBuf {
        self.conn()
            .path()
            .and_then(|file| Path::new(file).parent())
            .unwrap_or(Path::new("."))
            .join("task-images")
            .join(task.to_string())
    }

    /// Keep an image for a task, for the task or a comment to hold.
    pub fn keep_image(&self, task: i64, name: &str, bytes: &[u8]) -> io::Result<Image> {
        let dir = self.task_images(task);
        std::fs::create_dir_all(&dir)?;
        let ending = Path::new(name)
            .extension()
            .and_then(|e| e.to_str())
            .filter(|e| e.len() <= 5 && e.chars().all(|c| c.is_ascii_alphanumeric()))
            .map_or_else(|| "png".into(), str::to_lowercase);
        // The same image given twice is two files: each is deleted on its own. Nothing given
        // as a name reaches the file system.
        let mut key = blake3::Hasher::new();
        key.update(bytes)
            .update(&jiff::Timestamp::now().as_nanosecond().to_le_bytes());
        let file = format!("{}.{ending}", &key.finalize().to_hex()[..32]);
        std::fs::write(dir.join(&file), bytes)?;
        Ok(Image {
            name: name.into(),
            file,
        })
    }

    /// Delete the images a task has no more.
    pub fn drop_image(&self, task: i64, image: &Image) {
        let _ = std::fs::remove_file(self.task_images(task).join(&image.file));
    }

    pub(crate) fn drop_images(&self, task: i64) {
        let _ = std::fs::remove_dir_all(self.task_images(task));
    }

    // ----- learning -----

    /// The done tasks of a project that the extractor has not read as they are now, the
    /// oldest first. One that changed after `before` (in seconds) is left for later: it may
    /// be written to still.
    pub fn tasks_to_learn(&self, project: i64, before: i64) -> io::Result<Vec<Unread>> {
        let mut read: HashMap<i64, String> = HashMap::new();
        {
            let mut statement = self
                .conn()
                .prepare("SELECT id, learned FROM tasks WHERE project = ?1 AND learned <> ''")
                .map_err(error)?;
            let rows = statement
                .query_map([project], |row| Ok((row.get(0)?, row.get(1)?)))
                .map_err(error)?;
            for found in rows {
                let (id, hash) = found.map_err(error)?;
                read.insert(id, hash);
            }
        }
        let tasks = self.tasks_where(
            "WHERE project = ?1 AND NOT open AND updated <= ?2 ORDER BY updated, id",
            &[&project, &before.saturating_mul(1000)],
        )?;
        Ok(tasks
            .into_iter()
            .filter_map(|task| {
                let dated = task.closed_at? / 1000;
                let text = task.reading()?;
                let hash = hash(&text);
                (read.get(&task.id) != Some(&hash)).then_some(Unread {
                    id: task.id,
                    title: task.title,
                    text,
                    dated,
                    hash,
                })
            })
            .collect())
    }

    pub fn mark_learned(&self, task: i64, hash: &str) -> io::Result<()> {
        self.conn()
            .execute(
                "UPDATE tasks SET learned = ?2 WHERE id = ?1",
                params![task, hash],
            )
            .map(|_| ())
            .map_err(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::{Kind, Memory, NewRecord, Query, WordHash};
    use crate::projects::GLOBAL;
    use crate::testing::{clear, db, scratch};

    fn board_of(root: &Path) -> (Db, i64, Board) {
        let db = Db::open(&db(root)).unwrap();
        let project = db.add_project(root).unwrap().id;
        let board = db.board(project).unwrap();
        (db, project, board)
    }

    fn add(db: &Db, project: i64, title: &str, lane: &Lane) -> Task {
        let mut task = Task::new(project, title, YOU, lane);
        db.add_task(&mut task).unwrap();
        task
    }

    #[test]
    fn a_task_moves_closes_and_opens_again_and_keeps_what_two_writers_did() {
        let root = scratch("tasks");
        let (one, project, board) = board_of(&root);
        let two = Db::open(&db(&root)).unwrap();
        let lanes = &board.lanes;
        let a = add(&one, project, "  Page the lists ", &lanes[0]);
        let b = add(&one, project, "Second", &lanes[0]);
        assert_eq!(a.title, "Page the lists");
        assert!(a.pos < b.pos, "a new task goes to the foot");
        assert_eq!(one.task_counts().unwrap()[&project], 2);

        one.change_task(a.id, |t| t.comment(YOU, "One", None).edited = false)
            .unwrap();
        two.change_task(a.id, |t| {
            t.comment("claude-code", "Two", Some("s1"));
        })
        .unwrap();
        let task = one.task(a.id).unwrap().unwrap();
        assert_eq!(task.comments.len(), 2);
        assert_ne!(task.comments[0].id, task.comments[1].id);

        let done = one
            .move_task(a.id, lanes[4].id, None, "claude-code")
            .unwrap()
            .unwrap();
        assert!(done.done() && !done.open());
        let last = done.events.last().unwrap();
        assert_eq!(last.text, "moved this from Backlog to Done");
        assert_eq!(last.by, "claude-code");
        assert_eq!(one.task_counts().unwrap()[&project], 1);
        let again = one.move_task(a.id, lanes[1].id, None, YOU).unwrap();
        assert!(again.unwrap().open());
        assert!(one.move_task(a.id, 99, None, YOU).is_err());

        // A change that changes nothing is not one.
        let before = one.task(b.id).unwrap().unwrap();
        one.change_task(b.id, |t| {
            t.set(YOU, "title", "Second".into(), |t| &mut t.title)
        })
        .unwrap();
        assert_eq!(one.task(b.id).unwrap().unwrap(), before);
        assert!(
            one.add_task(&mut Task::new(project, " ", YOU, &lanes[0]))
                .is_err()
        );
        drop((one, two));
        clear(&root);
    }

    #[test]
    fn a_deleted_lane_leaves_its_tasks_as_they_are() {
        let root = scratch("tasks-lanes");
        let (db, project, board) = board_of(&root);
        let done = add(&db, project, "Done long ago", &board.lanes[4]);
        db.delete_lane(project, board.lanes[4].id, YOU).unwrap();
        let task = db.task(done.id).unwrap().unwrap();
        assert_eq!(task.lane, board.lanes[0].id);
        assert!(task.done(), "it is not open again");
        for lane in &board.lanes[..3] {
            db.delete_lane(project, lane.id, YOU).unwrap();
        }
        assert!(db.delete_lane(project, board.lanes[3].id, YOU).is_err());
        // Another board is as it was.
        assert_eq!(db.board(GLOBAL).unwrap().lanes.len(), 5);
        drop(db);
        clear(&root);
    }

    #[test]
    fn a_task_sent_to_another_project_keeps_what_means_something_there() {
        let root = scratch("tasks-send");
        let (db, project, board) = board_of(&root);
        let mut task = Task::new(project, "Move me", YOU, &board.lanes[2]);
        task.about = vec![Thing::new("file", "a.rs"), Thing::new("concept", "api")];
        task.labels = vec!["odd".into()];
        db.add_task(&mut task).unwrap();
        db.send_task(task.id, GLOBAL, YOU).unwrap();
        let sent = db.task(task.id).unwrap().unwrap();
        assert_eq!(sent.project, GLOBAL);
        assert_eq!(sent.lane, board.lanes[2].id);
        assert_eq!(sent.about, [Thing::new("concept", "api")]);
        assert!(sent.events.last().unwrap().text.contains("file:a.rs"));
        assert!(db.board(GLOBAL).unwrap().label("odd").is_some());
        drop(db);
        clear(&root);
    }

    #[test]
    fn search_finds_tasks_and_a_memory_can_be_about_one() {
        let root = scratch("tasks-search");
        let (db, project, board) = board_of(&root);
        let mut task = Task::new(project, "Throttle the importer", YOU, &board.lanes[1]);
        task.body = "It floods the queue.".into();
        db.add_task(&mut task).unwrap();
        let memory = Memory::on(db, project).unwrap();
        let find = |words: &str, history: bool| {
            memory
                .recall(
                    &Query {
                        words,
                        history,
                        ..Query::default()
                    },
                    None,
                )
                .unwrap()
                .len()
        };
        assert_eq!(find("queue", false), 1);
        memory
            .db()
            .change_task(task.id, |t| t.body = "It floods the broker.".into())
            .unwrap();
        assert_eq!((find("queue", false), find("broker", false)), (0, 1));
        memory
            .db()
            .change_task(task.id, |t| t.archived = true)
            .unwrap();
        assert_eq!((find("broker", false), find("broker", true)), (0, 1));

        // Its vector goes when its words change, and it is given another.
        assert_eq!(memory.embed_missing(&WordHash, 9).unwrap(), (1, 0));
        assert_eq!(memory.embed_missing(&WordHash, 9).unwrap(), (0, 0));
        memory
            .db()
            .change_task(task.id, |t| t.title = "Slow the importer".into())
            .unwrap();
        assert_eq!(memory.embed_missing(&WordHash, 9).unwrap(), (1, 0));

        let id = memory
            .remember(
                &NewRecord {
                    kind: Some(Kind::Fact),
                    text: "The importer sends everything at once.".into(),
                    origin: "user".into(),
                    source: "user".into(),
                    about: vec![task.thing()],
                    ..NewRecord::default()
                },
                &|_| true,
                None,
            )
            .unwrap()
            .unwrap()
            .id();
        assert_eq!(memory.records_about(&task.thing()).unwrap()[0].id, id);
        memory.db().delete_task(task.id).unwrap();
        assert!(memory.record(id).unwrap().unwrap().about.is_empty());
        assert_eq!(find("importer", true), 1, "the memory stays");
        drop(memory);
        clear(&root);
    }

    #[test]
    fn only_done_tasks_that_say_something_are_learned_from_and_once() {
        let root = scratch("tasks-learn");
        let (db, project, board) = board_of(&root);
        let later = now() / 1000 + 10;
        let bare = add(&db, project, "Only a title", &board.lanes[4]);
        let task = add(&db, project, "Page the lists", &board.lanes[1]);
        db.change_task(task.id, |t| t.body = "At most 100 rows.".into())
            .unwrap();
        assert!(db.tasks_to_learn(project, later).unwrap().is_empty());
        db.move_task(task.id, board.lanes[4].id, None, YOU).unwrap();
        assert!(db.tasks_to_learn(project, later - 3600).unwrap().is_empty());
        let unread = db.tasks_to_learn(project, later).unwrap();
        assert_eq!(unread.len(), 1);
        assert!(unread[0].text.contains("At most 100 rows."));
        db.mark_learned(task.id, &unread[0].hash).unwrap();
        assert!(db.tasks_to_learn(project, later).unwrap().is_empty());
        // Moving it about says nothing new; a comment does.
        db.change_task(task.id, |t| t.archived = true).unwrap();
        assert!(db.tasks_to_learn(project, later).unwrap().is_empty());
        db.change_task(bare.id, |t| {
            t.comment(YOU, "The client crashed with 500.", None);
        })
        .unwrap();
        assert_eq!(db.tasks_to_learn(project, later).unwrap()[0].id, bare.id);
        drop(db);
        clear(&root);
    }

    #[test]
    fn images_go_with_their_task_and_with_their_project() {
        let root = scratch("tasks-images");
        let (db, project, board) = board_of(&root);
        let task = add(&db, project, "Look at this", &board.lanes[0]);
        let image = db.keep_image(task.id, "../../shot.PNG", b"x").unwrap();
        assert!(!image.file.contains('/') && image.file.ends_with(".png"));
        assert!(db.task_images(task.id).join(&image.file).is_file());
        db.remove_project(project).unwrap();
        assert!(!db.task_images(task.id).exists());
        assert!(db.task(task.id).unwrap().is_none());
        drop(db);
        clear(&root);
    }

    #[test]
    fn a_database_from_before_tasks_is_brought_up_to_date() {
        let root = scratch("tasks-migrate");
        let file = db(&root);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        {
            let old = rusqlite::Connection::open(&file).unwrap();
            old.execute_batch(crate::memory::SCHEMA).unwrap();
            old.pragma_update(None, "user_version", 1).unwrap();
            old.execute(
                "INSERT INTO projects (name, root, created) VALUES ('p', '/p', 0)",
                [],
            )
            .unwrap();
        }
        let db = Db::open(&file).unwrap();
        assert_eq!(db.projects().unwrap().len(), 2);
        assert!(db.tasks(None).unwrap().is_empty());
        drop(db);
        clear(&root);
    }
}
