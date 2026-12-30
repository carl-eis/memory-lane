//! The Tasks page: a project's board, or every project's together, and the window of one
//! task. Taken from Asset Studio's Issues page, without GitHub.
//!
//! Nothing is changed while the page draws. What a click asks for is an [`Act`], carried out
//! after the frame's drawing.

pub mod pictures;
pub mod pieces;
mod view;
mod window;

use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use eframe::egui;
use memory_core::chats::Chat;
use memory_core::memory::{Found, Query, Record, State, Thing};
use memory_core::tasks::{self, Date, Image, Label, Lane, Priority, Step, Task, YOU, between};
use memory_core::tools::canon;
use memory_core::{Memory, Project};

use crate::app::{Action, Scope};
use pictures::{Picture, Source, Taken, Thumbs};
use pieces::{one_line, pick_day};

pub use pictures::ENDINGS;

/// How long the line that says what was done stays.
const TOAST: Duration = Duration::from_secs(7);

/// A change, carried out after the frame's drawing.
pub type Act = Box<dyn FnOnce(&Memory, &mut Board) -> io::Result<()> + Send>;

fn act(
    todo: &mut Vec<Action>,
    what: impl FnOnce(&Memory, &mut Board) -> io::Result<()> + Send + 'static,
) {
    todo.push(Action::Board(Box::new(what)));
}

/// Change one task.
fn change(todo: &mut Vec<Action>, id: i64, how: impl FnOnce(&mut Task) + Send + 'static) {
    act(todo, move |memory, _| {
        memory.db().change_task(id, how).map(|_| ())
    });
}

/// What the page reads of the rest of the window.
pub struct Env<'a> {
    pub projects: &'a [Project],
    pub memory: &'a Memory,
    pub scope: Scope,
    pub today: Date,
    pub chats: &'a [Chat],
    /// The background service runs.
    pub running: bool,
}

impl Env<'_> {
    fn project(&self, id: i64) -> Option<&Project> {
        self.projects.iter().find(|p| p.id == id)
    }

    fn name(&self, id: i64) -> &str {
        self.project(id).map_or("", |p| p.name.as_str())
    }
}

/// Which days due are shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Due {
    #[default]
    Any,
    Overdue,
    Week,
    None,
}

impl Due {
    const ALL: [Self; 4] = [Self::Any, Self::Overdue, Self::Week, Self::None];

    fn label(self) -> &'static str {
        match self {
            Self::Any => "Any day",
            Self::Overdue => "Overdue",
            Self::Week => "Within a week",
            Self::None => "No day",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Filter {
    pub query: String,
    pub labels: Vec<String>,
    pub priority: Option<Priority>,
    pub due: Due,
    /// Show what was put away in place of the rest.
    pub archived: bool,
}

impl Filter {
    fn takes(&self, task: &Task, today: Date) -> bool {
        task.archived == self.archived
            && self.labels.iter().all(|l| task.labels.contains(l))
            && (self.priority.is_none() || task.priority == self.priority)
            && match self.due {
                Due::Any => true,
                Due::Overdue => task.overdue(today),
                Due::Week => {
                    let week = today.saturating_add(jiff::Span::new().days(7));
                    !task.done() && task.due.is_some_and(|due| due <= week)
                }
                Due::None => task.due.is_none(),
            }
            && task.matches(&self.query.to_lowercase())
    }
}

/// A lane as it is drawn. On the board of every project it is the lanes of one name.
#[derive(Clone, Debug, PartialEq)]
struct Column {
    name: String,
    done: bool,
    /// Each project's lane.
    lanes: Vec<(i64, u32)>,
}

/// What the line at the board's foot takes back.
#[derive(Clone, Copy, Debug)]
enum Undo {
    Move { id: i64, lane: u32, pos: f64 },
    Archive { id: i64, archived: bool },
}

struct Toast {
    text: String,
    undo: Option<Undo>,
    at: Instant,
}

/// Where a dragged card would go.
#[derive(Clone, Copy, Debug, PartialEq)]
struct DropAt {
    column: usize,
    /// `None` on the board of every project, whose order is not one board's.
    pos: Option<f64>,
    /// The line that shows it.
    line: (f32, f32, f32),
}

/// The fields of the task's window while they are written.
#[derive(Default)]
struct Detail {
    of: i64,
    title: String,
    /// The description, while it is edited.
    body: Option<String>,
    label: String,
    step: String,
    /// The step whose text is edited.
    editing_step: Option<(u64, String)>,
    comment: String,
    /// The comment's field has the cursor: a pasted image is the comment's.
    commenting: bool,
    comment_images: Vec<Image>,
    /// The comment that is edited.
    editing: Option<(u64, String)>,
    about: String,
    branch: Option<String>,
    /// The branch that is checked out.
    checked_out: Option<String>,
    /// The memories about the task, and those the search for more found.
    memories: Vec<Record>,
    search: String,
    found: Vec<Record>,
    deleting: bool,
    picture: Option<Picture>,
}

impl Detail {
    /// Something is being written that closing the window would lose.
    fn writing(&self) -> bool {
        self.body.is_some() || self.editing.is_some() || self.editing_step.is_some()
    }
}

/// An image that was read on a thread, for a task or its new comment.
struct Kept {
    task: i64,
    comment: bool,
    image: Taken,
}

pub struct Board {
    pub tasks: Vec<Task>,
    /// Each shown project's lanes and labels.
    boards: HashMap<i64, tasks::Board>,
    columns: Vec<Column>,
    pub filter: Filter,
    /// The task whose window is open.
    pub open: Option<i64>,
    detail: Detail,
    /// Comments that were begun in windows that are closed.
    begun: HashMap<i64, String>,
    /// The lane a task is written in.
    adding: Option<(u32, String)>,
    renaming: Option<(u32, String)>,
    new_lane: Option<String>,
    /// The field that was just opened takes the cursor.
    focus: bool,
    drag: Option<i64>,
    drop_at: Option<DropAt>,
    toast: Option<Toast>,
    thumbs: Thumbs,
    cache: egui_commonmark::CommonMarkCache,
    keep: Sender<Kept>,
    kept: Receiver<Kept>,
}

impl Default for Board {
    fn default() -> Self {
        let (keep, kept) = mpsc::channel();
        Self {
            tasks: Vec::new(),
            boards: HashMap::new(),
            columns: Vec::new(),
            filter: Filter::default(),
            open: None,
            detail: Detail::default(),
            begun: HashMap::new(),
            adding: None,
            renaming: None,
            new_lane: None,
            focus: false,
            drag: None,
            drop_at: None,
            toast: None,
            thumbs: Thumbs::default(),
            cache: egui_commonmark::CommonMarkCache::default(),
            keep,
            kept,
        }
    }
}

/// The lanes of several boards, one for each name. A name that is new goes after the one
/// before it on its own board.
fn columns<'a>(boards: impl Iterator<Item = (i64, &'a tasks::Board)>) -> Vec<Column> {
    let mut out: Vec<Column> = Vec::new();
    for (project, board) in boards {
        let mut next = 0;
        for lane in &board.lanes {
            let same = |c: &Column| {
                c.name.to_lowercase() == lane.name.to_lowercase()
                    // Two lanes of one board stay two.
                    && c.lanes.iter().all(|(p, _)| *p != project)
            };
            if let Some(at) = out.iter().position(same) {
                out[at].lanes.push((project, lane.id));
                out[at].done &= lane.done;
                next = at + 1;
            } else {
                let column = Column {
                    name: lane.name.clone(),
                    done: lane.done,
                    lanes: vec![(project, lane.id)],
                };
                out.insert(next, column);
                next += 1;
            }
        }
    }
    out
}

impl Board {
    /// Read the tasks of what is looked at.
    pub fn read(&mut self, memory: &Memory, projects: &[Project], scope: Scope) -> io::Result<()> {
        let db = memory.db();
        let one = match scope {
            Scope::All => None,
            Scope::Project(id) => Some(id),
        };
        self.tasks = db.tasks(one)?;
        self.boards.clear();
        for project in projects {
            if one.is_none_or(|id| id == project.id) {
                self.boards.insert(project.id, db.board(project.id)?);
            }
        }
        // A project without open tasks adds no lanes to the board of all.
        let busy = |id: i64| self.tasks.iter().any(|t| t.project == id && t.open());
        let shown: Vec<_> = projects
            .iter()
            .filter(|p| one.is_some() || busy(p.id))
            .filter_map(|p| Some((p.id, self.boards.get(&p.id)?)))
            .collect();
        self.columns = if shown.is_empty() {
            columns([(0, &tasks::Board::default())].into_iter())
        } else {
            columns(shown.into_iter())
        };
        if let Some(id) = self.open {
            if self.get(id).is_none() {
                // Deleted, here or by another window.
                self.close(memory);
            } else {
                self.detail.memories =
                    memory.records_about(&Thing::new("task", &id.to_string()))?;
            }
        }
        Ok(())
    }

    /// Another project is looked at: what was being written on this board is not for it.
    pub fn leave(&mut self, memory: &Memory) {
        self.close(memory);
        (self.adding, self.renaming, self.new_lane) = (None, None, None);
        (self.drag, self.drop_at) = (None, None);
        self.filter.labels.clear();
    }

    pub fn get(&self, id: i64) -> Option<&Task> {
        self.tasks.iter().find(|t| t.id == id)
    }

    fn lane(&self, task: &Task) -> Option<&Lane> {
        self.boards.get(&task.project)?.lane_of(task)
    }

    fn label(&self, project: i64, name: &str) -> Option<&Label> {
        self.boards.get(&project)?.label(name)
    }

    /// Show a line at the foot of the board for a while.
    fn say(&mut self, text: String, undo: Option<Undo>) {
        self.toast = Some(Toast {
            text,
            undo,
            at: Instant::now(),
        });
    }

    /// Open a task's window. What was begun in another is kept for when it is back.
    pub fn show(&mut self, memory: &Memory, id: i64) {
        if self.open == Some(id) {
            return;
        }
        self.close(memory);
        self.open = Some(id);
        self.detail.of = id;
        self.detail.comment = self.begun.remove(&id).unwrap_or_default();
        // The project's branch, for a click to link it.
        self.detail.checked_out = memory
            .db()
            .task(id)
            .and_then(|task| task.map_or(Ok(None), |t| memory.db().project(t.project)))
            .ok()
            .flatten()
            .and_then(|p| memory_core::git::branch(&p.root?));
    }

    /// Whether a task's window lies over the page.
    pub fn over(&self) -> bool {
        self.open.is_some()
    }

    pub fn close(&mut self, memory: &Memory) {
        let Some(id) = self.open.take() else { return };
        let detail = std::mem::take(&mut self.detail);
        if !detail.comment.trim().is_empty() {
            self.begun.insert(id, detail.comment);
        }
        for image in &detail.comment_images {
            memory.db().drop_image(id, image);
        }
    }

    /// Move a card to a lane and a place in it, with an Undo.
    fn move_card(
        &mut self,
        memory: &Memory,
        id: i64,
        lane: u32,
        pos: Option<f64>,
    ) -> io::Result<()> {
        let Some(before) = memory.db().task(id)? else {
            return Ok(());
        };
        let Some(after) = memory.db().move_task(id, lane, pos, YOU)? else {
            return Ok(());
        };
        if before.lane != after.lane {
            let name = self.lane(&after).map_or("", |l| l.name.as_str());
            let done = if after.done() { " · done" } else { "" };
            self.say(
                format!("Moved “{}” to {name}{done}", one_line(&after.title, 40)),
                Some(Undo::Move {
                    id,
                    lane: before.lane,
                    pos: before.pos,
                }),
            );
        }
        Ok(())
    }

    /// Move a card to a column of the board of every project.
    fn move_to_column(
        &mut self,
        memory: &Memory,
        id: i64,
        column: &Column,
        pos: Option<f64>,
    ) -> io::Result<()> {
        let Some(task) = self.get(id) else {
            return Ok(());
        };
        match column.lanes.iter().find(|(p, _)| *p == task.project) {
            Some((_, lane)) => self.move_card(memory, id, *lane, pos),
            None => {
                self.say(
                    format!("Its board has no lane called {}", column.name),
                    None,
                );
                Ok(())
            }
        }
    }

    fn archive(&mut self, memory: &Memory, id: i64, archived: bool) -> io::Result<()> {
        let Some(task) = memory
            .db()
            .change_task(id, |task| task.archive(archived, YOU))?
        else {
            return Ok(());
        };
        let title = one_line(&task.title, 40);
        self.say(
            if archived {
                format!("Archived “{title}”")
            } else {
                format!("“{title}” is on the board again")
            },
            Some(Undo::Archive {
                id,
                archived: !archived,
            }),
        );
        Ok(())
    }

    /// Take back what the line at the foot says.
    fn undo(&mut self, memory: &Memory) -> io::Result<()> {
        match self.toast.take().and_then(|t| t.undo) {
            Some(Undo::Move { id, lane, pos }) => {
                memory.db().move_task(id, lane, Some(pos), YOU)?;
            }
            Some(Undo::Archive { id, archived }) => {
                memory
                    .db()
                    .change_task(id, |task| task.archive(archived, YOU))?;
            }
            None => {}
        }
        Ok(())
    }

    /// A new task at the foot of a lane. Returns its id.
    fn create(memory: &Memory, project: i64, lane: Option<u32>, title: &str) -> io::Result<i64> {
        let board = memory.db().board(project)?;
        let lane = lane
            .and_then(|id| board.lane(id))
            .or(board.lanes.first())
            .ok_or_else(|| io::Error::other("the board has no lanes"))?;
        let mut task = Task::new(project, title, YOU, lane);
        memory.db().add_task(&mut task)?;
        Ok(task.id)
    }

    /// Read images for a task on a thread; [`Self::poll`] takes them in.
    pub fn take_images(&self, ctx: &egui::Context, id: i64, comment: bool, from: Vec<Source>) {
        let (keep, ctx) = (self.keep.clone(), ctx.clone());
        std::thread::spawn(move || {
            for source in from {
                let _ = keep.send(Kept {
                    task: id,
                    comment,
                    image: pictures::take(source),
                });
                ctx.request_repaint();
            }
        });
    }

    pub fn take_files(&self, ctx: &egui::Context, id: i64, comment: bool, files: Vec<PathBuf>) {
        let from = files.into_iter().map(Source::File).collect();
        self.take_images(ctx, id, comment, from);
    }

    /// Keep the images that were read. Returns whether a task was changed.
    pub fn poll(&mut self, memory: &Memory) -> io::Result<bool> {
        let mut changed = false;
        while let Ok(kept) = self.kept.try_recv() {
            let (name, bytes) = match kept.image {
                Ok(image) => image,
                Err(why) => {
                    self.say(format!("The image was not added. {why}"), None);
                    continue;
                }
            };
            let comment = kept.comment && self.open == Some(kept.task);
            if (kept.comment && !comment) || memory.db().task(kept.task)?.is_none() {
                // The comment it was for is gone.
                continue;
            }
            let image = memory.db().keep_image(kept.task, &name, &bytes)?;
            if comment {
                self.detail.comment_images.push(image);
            } else {
                memory.db().change_task(kept.task, |task| {
                    task.log(YOU, format!("added the image {name}"));
                    task.images.push(image);
                })?;
                changed = true;
            }
        }
        Ok(changed)
    }

    /// Draw the page.
    pub fn ui(&mut self, ui: &mut egui::Ui, env: &Env<'_>, todo: &mut Vec<Action>) {
        // The tasks are taken out while they are drawn, so one can be read while the
        // page's own state changes.
        let list = std::mem::take(&mut self.tasks);
        self.page(ui, env, &list, todo);
        if let Some(task) = self.open.and_then(|id| list.iter().find(|t| t.id == id)) {
            self.window(ui.ctx(), env, task, todo);
        }
        self.tasks = list;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn board(names: &[&str]) -> tasks::Board {
        let mut board = tasks::Board::default();
        board.lanes.clear();
        for name in names {
            board.add_lane(name);
        }
        board
    }

    #[test]
    fn lanes_of_one_name_are_one_column_and_the_others_keep_their_place() {
        let (a, b) = (
            board(&["Backlog", "Doing", "Done"]),
            board(&["backlog", "Blocked", "Doing", "Doing", "Done"]),
        );
        let columns = columns([(1, &a), (2, &b)].into_iter());
        let names: Vec<&str> = columns.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["Backlog", "Blocked", "Doing", "Doing", "Done"]);
        assert_eq!(columns[0].lanes, [(1, 1), (2, 1)]);
        assert_eq!(columns[1].lanes, [(2, 2)]);
        assert_eq!(columns[3].lanes, [(2, 4)]);
    }
}
