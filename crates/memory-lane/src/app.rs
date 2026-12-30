//! The window: projects at the left, and the memories, tasks, activity or settings of the
//! selected one beside them.
//!
//! The database is read on this thread: it is a local file and a page is a few queries. It
//! is read again only when something was written, here or by another program. What a click
//! asks for is an [`Action`], carried out after the frame is drawn.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui::{self, Button, Color32, Frame, Label, Margin, RichText, ScrollArea, Sense, Ui};
use memory_client::{Ask, Model, State as Doing};
use memory_core::memory::transfer::Export;
use memory_core::memory::{
    Embedder, Found, Job, JobState, Kind, NewRecord, Origin, Query, Record, Run, Settings, State,
    Thing,
};
use memory_core::tasks::{Task, today};
use memory_core::{GLOBAL, Memory, Project};

use crate::activity::Ingest;
use crate::board::{self, Act, Board, ENDINGS};
use crate::detail::Draft;
use crate::link::Link;
use crate::theme;
use crate::widgets::{dim, title, warn};

/// How often the window looks whether another program wrote to the database.
const LOOK: Duration = Duration::from_secs(1);

/// What the page shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Memories,
    Tasks,
    Activity,
    Settings,
}

impl Page {
    /// The pages of a scope. What an agent reads and learns belongs to one project.
    fn of(scope: Scope) -> &'static [(Self, &'static str)] {
        const PAGES: [(Page, &str); 4] = [
            (Page::Memories, "Memories"),
            (Page::Tasks, "Tasks"),
            (Page::Activity, "Activity"),
            (Page::Settings, "Settings"),
        ];
        match scope {
            // The settings there are the app's.
            Scope::All => &[PAGES[0], PAGES[1], PAGES[3]],
            Scope::Project(GLOBAL) => &PAGES[..2],
            Scope::Project(_) => &PAGES,
        }
    }
}

/// Whose memories are shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    All,
    Project(i64),
}

/// What the user did, carried out after the frame's drawing.
pub enum Action {
    Go(Scope),
    Select(i64),
    /// Show only what is about this.
    About(Option<Thing>),
    Pin(i64, bool),
    Dismiss(i64),
    Reopen(i64),
    Delete(i64),
    Move(i64, i64),
    Save(Box<Draft>),
    AddProject(PathBuf),
    Rename(i64, String),
    RemoveProject(i64),
    Settings(Box<Settings>),
    Meaning(bool),
    Start(Box<Job>),
    JobState(i64, JobState),
    JobBudget(i64, f64),
    Undo(i64),
    Forget,
    Export(PathBuf),
    Import(PathBuf),
    /// Show a task in its window.
    OpenTask(i64),
    /// Show a memory on its page.
    OpenMemory(i64),
    /// Write a memory about something, in this project.
    Remember(i64, Thing),
    /// Pick image files for a task, and add them.
    PickImages(i64),
    AddImages(i64, Vec<PathBuf>),
    /// A change on the board.
    Board(Act),
    /// Ask the background service for something.
    Daemon(Ask),
    StartDaemon,
}

/// What was read from the database for the selected scope.
#[derive(Default)]
pub struct Data {
    pub projects: Vec<Project>,
    pub counts: HashMap<i64, usize>,
    /// The open tasks of each project.
    pub tasks: HashMap<i64, usize>,
    pub records: Vec<Record>,
    pub settings: Settings,
    pub jobs: Vec<Job>,
    pub runs: Vec<Run>,
    pub origins: Vec<Origin>,
    /// Documents: path, date, sections, sections the extractor has not read.
    pub documents: Vec<(String, i64, usize, usize)>,
}

pub struct App {
    memory: Memory,
    pub link: Link,
    /// The model that the list was searched with.
    model: Model,
    /// Whether search by meaning is on.
    pub meaning: bool,
    pub scope: Scope,
    pub page: Page,
    pub data: Data,
    /// `PRAGMA data_version` when `data` was read.
    version: i64,
    stale: bool,
    pub search: String,
    pub kind: Option<Kind>,
    pub about: Option<Thing>,
    /// Show replaced and dismissed records too.
    pub history: bool,
    /// The records of the search or the filters, in order, and the passages found.
    pub shown: Vec<Record>,
    pub passages: Vec<Found>,
    /// The tasks the search found.
    pub found_tasks: Vec<Task>,
    pub board: Board,
    pub selected: Option<i64>,
    pub draft: Option<Draft>,
    pub ingest: Option<Ingest>,
    /// The settings as they are edited; saved when they differ.
    pub edited: Settings,
    pub name: String,
    /// What the last action said, and whether it is an error.
    pub said: Option<(String, bool)>,
    /// A dialog of the system that is open, on its own thread.
    dialog: Arc<Mutex<Option<Action>>>,
}

impl App {
    pub fn new(file: &Path, link: Link) -> io::Result<Self> {
        let memory = Memory::open(file, GLOBAL)?;
        let mut app = Self {
            memory,
            link,
            model: Model::Off,
            meaning: false,
            scope: Scope::All,
            page: Page::Memories,
            data: Data::default(),
            version: 0,
            stale: true,
            search: String::new(),
            kind: None,
            about: None,
            history: false,
            shown: Vec::new(),
            passages: Vec::new(),
            found_tasks: Vec::new(),
            board: Board::default(),
            selected: None,
            draft: None,
            ingest: None,
            edited: Settings::default(),
            name: String::new(),
            said: None,
            dialog: Arc::default(),
        };
        app.read()?;
        Ok(app)
    }

    /// The project that is looked at, unless it is all of them.
    pub fn project(&self) -> Option<&Project> {
        let Scope::Project(id) = self.scope else {
            return None;
        };
        self.data.projects.iter().find(|p| p.id == id)
    }

    pub fn project_name(&self, id: i64) -> &str {
        self.data
            .projects
            .iter()
            .find(|p| p.id == id)
            .map_or("", |p| p.name.as_str())
    }

    pub fn memory(&self) -> &Memory {
        &self.memory
    }

    /// Read what the window shows.
    fn read(&mut self) -> io::Result<()> {
        self.version = self.memory.db().data_version()?;
        self.stale = false;
        self.meaning = self.memory.db().meaning();
        self.data.projects = self.memory.db().projects()?;
        self.data.counts = self.memory.db().memory_counts()?;
        self.data.tasks = self.memory.db().task_counts()?;
        if self.project().is_none() {
            // The project was removed, here or by another program.
            self.scope = Scope::All;
        }
        match self.scope {
            Scope::All => {
                self.memory.look_at(GLOBAL);
                self.data.records = self.memory.records_everywhere()?;
            }
            Scope::Project(id) => {
                self.memory.look_at(id);
                self.data.records = self.memory.records()?;
                let settings = self.memory.settings();
                if settings != self.data.settings {
                    self.edited = settings.clone();
                    self.data.settings = settings;
                }
                self.data.jobs = self.memory.jobs()?;
                self.data.runs = self.memory.runs(50)?;
                self.data.origins = self.memory.origins(50)?;
                self.data.documents = self.memory.documents()?;
            }
        }
        self.board
            .read(&self.memory, &self.data.projects, self.scope)?;
        self.find()
    }

    /// Fill the list from the search and the filters.
    pub fn find(&mut self) -> io::Result<()> {
        let keep = |r: &Record| {
            (self.history || r.state == State::Current)
                && self.kind.is_none_or(|k| r.kind == k)
                && self.about.as_ref().is_none_or(|t| r.about.contains(t))
        };
        let mut passages = Vec::new();
        let mut tasks = Vec::new();
        let shown = if self.search.trim().is_empty() {
            self.data
                .records
                .iter()
                .filter(|r| keep(r))
                .cloned()
                .collect()
        } else {
            let hits = self.memory.recall(
                &Query {
                    words: &self.search,
                    about: self.about.as_ref(),
                    history: self.history,
                    everywhere: self.scope == Scope::All,
                    limit: 60,
                    ..Query::default()
                },
                self.link.embedder().as_ref().map(|e| e as &dyn Embedder),
            )?;
            let mut shown = Vec::new();
            for hit in hits {
                match hit.found {
                    Found::Record(record) if keep(&record) => shown.push(*record),
                    Found::Record(_) => {}
                    passage @ Found::Passage { .. } => passages.push(passage),
                    Found::Task(task) => tasks.push(*task),
                }
            }
            // Agents never get a dismissed memory back, so the search leaves them out.
            if self.history {
                let words: Vec<String> = self
                    .search
                    .split_whitespace()
                    .map(str::to_lowercase)
                    .collect();
                shown.extend(
                    self.data
                        .records
                        .iter()
                        .filter(|r| r.state == State::Dismissed && keep(r))
                        .filter(|r| {
                            let text = format!("{} {}", r.text, r.why).to_lowercase();
                            words.iter().all(|w| text.contains(w))
                        })
                        .cloned(),
                );
            }
            // Filters are for memories; a passage has no kind.
            if self.kind.is_some() || self.about.is_some() {
                passages.clear();
                tasks.clear();
            }
            passages.truncate(8);
            tasks.truncate(8);
            shown
        };
        self.shown = shown;
        self.passages = passages;
        self.found_tasks = tasks;
        Ok(())
    }

    fn tell(&mut self, text: impl Into<String>) {
        self.said = Some((text.into(), false));
    }

    fn carry_out(&mut self, action: Action, ctx: &egui::Context) -> io::Result<()> {
        self.stale = true;
        match action {
            Action::Go(scope) => {
                if self.scope != scope {
                    self.scope = scope;
                    self.selected = None;
                    self.about = None;
                    self.ingest = None;
                    self.draft = None;
                    self.board.leave(&self.memory);
                    // The settings page is filled again from the project.
                    self.data.settings = Settings::default();
                    self.edited = Settings::default();
                    self.name = self.project().map(|p| p.name.clone()).unwrap_or_default();
                }
                if !Page::of(scope).iter().any(|(page, _)| *page == self.page) {
                    self.page = Page::Memories;
                }
            }
            Action::Select(id) => {
                self.selected = Some(id);
                self.draft = None;
            }
            Action::About(thing) => {
                self.about = thing;
                self.page = Page::Memories;
            }
            Action::Board(act) => act(&self.memory, &mut self.board)?,
            Action::OpenTask(id) => {
                let task = self
                    .memory
                    .db()
                    .task(id)?
                    .ok_or_else(|| io::Error::other("The task was deleted."))?;
                if self.scope != Scope::All && self.scope != Scope::Project(task.project) {
                    self.carry_out(Action::Go(Scope::Project(task.project)), ctx)?;
                }
                self.page = Page::Tasks;
                self.board.show(&self.memory, id);
            }
            Action::OpenMemory(id) => {
                self.page = Page::Memories;
                self.carry_out(Action::Select(id), ctx)?;
            }
            Action::Remember(project, thing) => {
                self.carry_out(Action::Go(Scope::Project(project)), ctx)?;
                self.page = Page::Memories;
                self.selected = None;
                self.draft = Some(Draft::about(thing));
            }
            Action::PickImages(id) => self.ask(ctx, move || {
                rfd::FileDialog::new()
                    .set_title("Add images to the task")
                    .add_filter("Images", &ENDINGS)
                    .pick_files()
                    .map(|files| Action::AddImages(id, files))
            }),
            Action::AddImages(id, files) => self.board.take_files(ctx, id, false, files),
            Action::Pin(id, on) => self.memory.pin(id, on)?,
            Action::Dismiss(id) => self.memory.dismiss(id)?,
            Action::Reopen(id) => self.memory.reopen(id)?,
            Action::Delete(id) => {
                self.memory.delete(id)?;
                self.selected = None;
            }
            Action::Move(id, project) => {
                self.memory.move_to(id, project)?;
                self.tell(format!("Moved to {}.", self.project_name(project)));
            }
            Action::Save(draft) => self.save(*draft)?,
            Action::AddProject(folder) => {
                let project = self.memory.db().add_project(&folder)?;
                self.data.projects = self.memory.db().projects()?;
                self.carry_out(Action::Go(Scope::Project(project.id)), ctx)?;
                self.link.poke();
            }
            Action::Rename(id, name) => self.memory.db().rename_project(id, &name)?,
            Action::RemoveProject(id) => {
                self.memory.db().remove_project(id)?;
                self.carry_out(Action::Go(Scope::All), ctx)?;
                self.tell("The project was removed. Its folder was not touched.");
            }
            Action::Settings(settings) => {
                self.memory.set_settings(&settings)?;
                self.link.poke();
            }
            Action::Meaning(on) => {
                self.memory.db().set_meaning(on)?;
                self.link.poke();
            }
            Action::Daemon(ask) => self.link.ask(&ask)?,
            Action::StartDaemon => self.link.start(),
            Action::Start(job) => {
                self.memory.add_job(&job)?;
                self.ingest = None;
                self.link.poke();
            }
            Action::JobState(id, state) => {
                self.memory.change_job(id, |job| {
                    job.state = state;
                    job.error = None;
                })?;
                self.link.poke();
            }
            Action::JobBudget(id, more) => {
                self.memory.change_job(id, |job| {
                    job.budget += more;
                    job.state = JobState::Extracting;
                    job.error = None;
                })?;
                self.link.poke();
            }
            Action::Undo(id) => {
                let kept = self.memory.undo_job(id)?.len();
                self.tell(if kept == 0 {
                    "The job was undone.".to_string()
                } else {
                    format!("The job was undone. {kept} pinned or edited memories were kept.")
                });
            }
            Action::Forget => {
                self.memory.forget_learned()?;
                self.selected = None;
                self.tell("The project's memories were removed.");
            }
            Action::Export(file) => {
                let export = self.memory.export()?;
                std::fs::write(&file, export.text())?;
                self.tell(format!("{} memories were written.", export.records.len()));
            }
            Action::Import(file) => {
                let text = std::fs::read_to_string(&file)?;
                let export = Export::parse(&text).map_err(io::Error::other)?;
                let label = file
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let done = self.memory.import(&export, &label)?;
                self.tell(format!(
                    "{} memories were added, {} were here already.",
                    done.added, done.same
                ));
            }
        }
        Ok(())
    }

    /// The things as they are, when every task among them is there.
    fn known_tasks(&self, things: Vec<Thing>) -> Result<Vec<Thing>, String> {
        for thing in things.iter().filter(|t| t.kind == "task") {
            let id = thing.id.parse().unwrap_or(0);
            if self
                .memory
                .db()
                .task(id)
                .map_err(|e| e.to_string())?
                .is_none()
            {
                return Err(format!("There is no task {id}."));
            }
        }
        Ok(things)
    }

    fn save(&mut self, draft: Draft) -> io::Result<()> {
        let things = draft.things(self.memory.project()?.root.as_deref());
        let about = match things.and_then(|things| self.known_tasks(things)) {
            Ok(about) => about,
            Err(why) => {
                self.draft = Some(draft);
                return Err(io::Error::other(why));
            }
        };
        if let Some(id) = draft.id {
            let text = draft.text.trim();
            if !(8..=600).contains(&text.chars().count()) {
                self.draft = Some(draft);
                return Err(io::Error::other("A memory has 8 to 600 characters."));
            }
            self.memory.edit(
                id,
                text,
                &draft.why,
                self.link.embedder().as_ref().map(|e| e as &dyn Embedder),
            )?;
            self.memory.set_things(id, &about)?;
            self.draft = None;
            return Ok(());
        }
        let new = NewRecord {
            kind: Some(draft.kind),
            text: draft.text.clone(),
            why: draft.why.clone(),
            origin: "user".into(),
            source: "user".into(),
            about,
            ..NewRecord::default()
        };
        match self.memory.remember(
            &new,
            &|_| true,
            self.link.embedder().as_ref().map(|e| e as &dyn Embedder),
        )? {
            Ok(written) => {
                self.selected = Some(written.id());
                self.draft = None;
                Ok(())
            }
            Err(why) => {
                self.draft = Some(draft);
                Err(io::Error::other(format!("Not written: {why}.")))
            }
        }
    }

    /// Open a dialog of the system without stopping the window.
    pub fn ask(&self, ctx: &egui::Context, ask: impl FnOnce() -> Option<Action> + Send + 'static) {
        let (slot, wake) = (Arc::clone(&self.dialog), ctx.clone());
        // macOS allows a dialog on the main thread only.
        if cfg!(target_os = "macos") {
            if let (Some(action), Ok(mut slot)) = (ask(), slot.lock()) {
                *slot = Some(action);
            }
            return;
        }
        std::thread::spawn(move || {
            if let (Some(action), Ok(mut slot)) = (ask(), slot.lock()) {
                *slot = Some(action);
            }
            wake.request_repaint();
        });
    }

    fn pump(&mut self, ctx: &egui::Context) {
        // What was found by words alone is looked for again once the model is there.
        let model = self.link.state().map(|s| s.model).unwrap_or_default();
        if model != self.model {
            self.model = model;
            self.stale = true;
        }
        let asked = self.dialog.lock().ok().and_then(|mut slot| slot.take());
        if let Some(action) = asked {
            self.act(vec![action], ctx);
        }
        match self.board.poll(&self.memory) {
            Ok(changed) => self.stale |= changed,
            Err(e) => self.said = Some((e.to_string(), true)),
        }
        let changed = self
            .memory
            .db()
            .data_version()
            .is_ok_and(|v| v != self.version);
        if (changed || self.stale)
            && let Err(e) = self.read()
        {
            self.said = Some((e.to_string(), true));
        }
        ctx.request_repaint_after(LOOK);
    }

    fn act(&mut self, actions: Vec<Action>, ctx: &egui::Context) {
        for action in actions {
            self.said = None;
            if let Err(e) = self.carry_out(action, ctx) {
                self.said = Some((e.to_string(), true));
            }
            ctx.request_repaint();
        }
    }

    pub fn draw(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        self.pump(&ctx);
        let mut todo = Vec::new();
        egui::Panel::bottom("status")
            .frame(
                Frame::new()
                    .fill(theme::BAR)
                    .inner_margin(Margin::symmetric(14, 6)),
            )
            .show(ui, |ui| self.status_line(ui, &mut todo));
        egui::Panel::left("projects")
            .default_size(220.0)
            .size_range(160.0..=400.0)
            .frame(Frame::new().fill(theme::PANEL).inner_margin(10))
            .show(ui, |ui| self.sidebar(ui, &mut todo));
        egui::Panel::top("header")
            .frame(
                Frame::new()
                    .fill(theme::BAR)
                    .inner_margin(Margin::symmetric(14, 8)),
            )
            .show(ui, |ui| self.header(ui, &mut todo));
        match self.page {
            Page::Memories => {
                egui::Panel::right("detail")
                    .default_size(400.0)
                    .size_range(300.0..=700.0)
                    .frame(Frame::new().fill(theme::PANEL).inner_margin(14))
                    .show(ui, |ui| {
                        ScrollArea::vertical()
                            .auto_shrink(false)
                            .show(ui, |ui| self.detail(ui, &mut todo));
                    });
                egui::CentralPanel::no_frame()
                    .frame(Frame::new().fill(theme::BG))
                    .show(ui, |ui| self.list(ui, &mut todo));
            }
            Page::Tasks => {
                egui::CentralPanel::no_frame()
                    .frame(Frame::new().fill(theme::BG))
                    .show(ui, |ui| {
                        let env = board::Env {
                            projects: &self.data.projects,
                            memory: &self.memory,
                            scope: self.scope,
                            today: today(),
                        };
                        self.board.ui(ui, &env, &mut todo);
                    });
            }
            Page::Activity | Page::Settings => {
                egui::CentralPanel::no_frame()
                    .frame(Frame::new().fill(theme::BG).inner_margin(14))
                    .show(ui, |ui| {
                        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                            ui.set_max_width(820.0);
                            if self.page == Page::Activity {
                                self.activity(ui, &mut todo);
                            } else if self.scope == Scope::All {
                                self.app_settings(ui, &mut todo);
                            } else {
                                self.settings(ui, &mut todo);
                            }
                        });
                    });
            }
        }
        self.act(todo, &ctx);
    }

    fn sidebar(&mut self, ui: &mut Ui, todo: &mut Vec<Action>) {
        ui.horizontal(|ui| {
            title(ui, "Projects");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .button("Add…")
                    .on_hover_text("Add a project's folder")
                    .clicked()
                {
                    self.ask(ui.ctx(), || {
                        rfd::FileDialog::new()
                            .set_title("Add a project")
                            .pick_folder()
                            .map(Action::AddProject)
                    });
                }
            });
        });
        ui.add_space(4.0);
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            // How many there are of what the page shows.
            let counts = if self.page == Page::Tasks {
                &self.data.tasks
            } else {
                &self.data.counts
            };
            let all: usize = counts.values().sum();
            if row(ui, "All projects", all, self.scope == Scope::All, None) {
                todo.push(Action::Go(Scope::All));
            }
            for project in &self.data.projects {
                let missing = project.root.as_ref().is_some_and(|root| !root.is_dir());
                let hover = match &project.root {
                    None => "What holds in every project, such as your preferences".to_string(),
                    Some(root) if missing => format!("{} is not there", root.display()),
                    Some(root) => root.display().to_string(),
                };
                let here = self.scope == Scope::Project(project.id);
                let count = counts.get(&project.id).copied().unwrap_or(0);
                if row(ui, &project.name, count, here, Some((&hover, missing))) {
                    todo.push(Action::Go(Scope::Project(project.id)));
                }
                if project.is_global() {
                    ui.add_space(4.0);
                    ui.separator();
                    ui.add_space(2.0);
                }
            }
            if self.data.projects.len() == 1 {
                dim(
                    ui,
                    "Add a folder, or let an agent save its first memory in one.",
                );
            }
        });
    }

    fn header(&mut self, ui: &mut Ui, todo: &mut Vec<Action>) {
        ui.horizontal(|ui| {
            let name = self
                .project()
                .map_or("All projects", |p| p.name.as_str())
                .to_string();
            ui.label(
                RichText::new(name)
                    .font(theme::strong(14.0))
                    .color(theme::TEXT),
            );
            ui.add_space(8.0);
            for (page, label) in Page::of(self.scope) {
                if ui.selectable_label(self.page == *page, *label).clicked() {
                    self.page = *page;
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.page == Page::Memories {
                    self.meaning(ui, todo);
                }
            });
        });
    }

    /// The switch of search by meaning, which is the app's, not one project's.
    pub fn meaning(&self, ui: &mut Ui, todo: &mut Vec<Action>) {
        let mut on = self.meaning;
        let hover = "Also find memories that say the same in other words. It uses a small model \
                     on this machine, downloaded once (about 130 MB). Nothing is sent anywhere.";
        if ui
            .checkbox(&mut on, "Search by meaning")
            .on_hover_text(hover)
            .changed()
        {
            todo.push(Action::Meaning(on));
        }
        match &self.model {
            Model::Loading => {
                ui.spinner();
                dim(ui, "Reading the model");
            }
            Model::Downloading => {
                ui.spinner();
                dim(ui, "Downloading the model");
            }
            Model::Failed { why } => {
                warn(ui, "The model could not be read").on_hover_text(why);
                if ui.small_button("Try again").clicked() {
                    todo.push(Action::Daemon(Ask::Poke));
                }
            }
            Model::Off | Model::Ready { .. } => {}
        }
    }

    /// Come to the front when the tray's icon was clicked.
    fn come_forward(&mut self, ctx: &egui::Context) {
        let Some(tasks) = self.link.shown() else {
            return;
        };
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        if tasks {
            self.act(vec![Action::Go(Scope::All)], ctx);
            self.show_tasks();
        }
    }

    /// The tasks of all projects, which the tray's menu asks for.
    pub fn show_tasks(&mut self) {
        self.page = Page::Tasks;
    }

    fn status_line(&self, ui: &mut Ui, todo: &mut Vec<Action>) {
        ui.horizontal(|ui| {
            let status = self.link.state();
            if let Some((said, error)) = &self.said {
                ui.label(
                    RichText::new(said)
                        .font(theme::body(11.0))
                        .color(if *error { theme::RED } else { theme::GREEN }),
                );
                return;
            }
            let Some(status) = status else {
                if self.link.starting() {
                    dim(ui, "Starting the background service");
                } else {
                    let line = warn(ui, "The background service is not running");
                    if let Some(why) = self.link.error() {
                        line.on_hover_text(why);
                    }
                    if ui.small_button("Start").clicked() {
                        todo.push(Action::StartDaemon);
                    }
                }
                return;
            };
            if status.paused {
                dim(ui, "Background work is paused");
                if ui.small_button("Resume").clicked() {
                    todo.push(Action::Daemon(Ask::Pause { on: false }));
                }
            } else if let Some(error) = &status.error {
                warn(ui, error.as_str());
            } else {
                dim(ui, idle(&status));
            }
        });
    }
}

/// What the background service is doing, in a few words.
pub fn idle(status: &Doing) -> &str {
    if status.doing.is_empty() {
        "Up to date"
    } else {
        &status.doing
    }
}

/// A project's row. Returns whether it was clicked.
fn row(ui: &mut Ui, name: &str, count: usize, here: bool, hover: Option<(&str, bool)>) -> bool {
    let missing = hover.is_some_and(|(_, missing)| missing);
    let color = if missing {
        theme::FAINT
    } else if here {
        theme::AMBER
    } else {
        theme::TEXT_DIM
    };
    let fill = if here {
        theme::AMBER_BG
    } else {
        Color32::TRANSPARENT
    };
    let width = ui.available_width();
    let button = Button::new(RichText::new(name).color(color))
        .right_text(
            RichText::new(count.to_string())
                .font(theme::mono(10.0))
                .color(theme::MUTED),
        )
        .fill(fill)
        .stroke(egui::Stroke::NONE)
        .truncate()
        .min_size(egui::vec2(width, 26.0));
    let mut response = ui.add(button);
    if let Some((text, _)) = hover {
        response = response.on_hover_text(text);
    }
    response.clicked()
}

/// A line that is cut where the row ends.
pub fn line(ui: &mut Ui, text: RichText) {
    ui.add(
        Label::new(text)
            .truncate()
            .selectable(false)
            .sense(Sense::hover()),
    );
}

impl eframe::App for App {
    /// Also called while the window is minimised, when nothing is drawn.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.come_forward(ctx);
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.draw(ui);
    }
}
