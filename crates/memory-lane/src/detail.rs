//! One memory in full: what it says, what it rests on, and what can be done with it.

use std::path::Path;

use eframe::egui::{ComboBox, Label, RichText, TextEdit, Ui};
use memory_core::memory::{Kind, Record, State, Thing, day};
use memory_core::tools::canon;

use crate::app::{Action, App};
use crate::theme;
use crate::widgets::{chip, confirm, dim, kind_colors, state_label, title};

/// A memory as it is written or changed.
#[derive(Clone, Debug)]
pub struct Draft {
    /// The record that is changed. `None` writes a new one.
    pub id: Option<i64>,
    pub kind: Kind,
    pub text: String,
    pub why: String,
    /// What it is about, one thing a line.
    pub about: String,
    /// The things it was about already, which are kept though their file may be gone.
    before: Vec<Thing>,
}

impl Default for Draft {
    fn default() -> Self {
        Self {
            id: None,
            kind: Kind::Fact,
            text: String::new(),
            why: String::new(),
            about: String::new(),
            before: Vec::new(),
        }
    }
}

impl Draft {
    /// A new memory about something.
    pub fn about(thing: Thing) -> Self {
        Self {
            about: thing.text(),
            ..Self::default()
        }
    }

    fn of(record: &Record) -> Self {
        Self {
            id: Some(record.id),
            kind: record.kind,
            text: record.text.clone(),
            why: record.why.clone(),
            about: record
                .about
                .iter()
                .map(Thing::text)
                .collect::<Vec<_>>()
                .join("\n"),
            before: record.about.clone(),
        }
    }

    /// What it is about, checked against the project's folder.
    pub fn things(&self, root: Option<&Path>) -> Result<Vec<Thing>, String> {
        self.about
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(|text| {
                // A word alone is a concept.
                let thing = Thing::parse(text).unwrap_or_else(|| Thing::new("concept", text));
                if self.before.contains(&thing) {
                    return Ok(thing);
                }
                canon(root, &thing).ok_or_else(|| format!("`{text}` was not found."))
            })
            .collect()
    }
}

fn who(origin: &str) -> String {
    match origin {
        "extracted" => "read from the project".into(),
        "user" => "written by hand".into(),
        agent => format!("written by {agent}"),
    }
}

/// A source as the user reads it.
fn source_label(source: &str) -> String {
    match source.split_once(':') {
        Some(("doc", rest)) => rest.replacen('#', " › ", 1),
        Some(("session", id)) => format!("session {id}"),
        _ => match source {
            "user" => "you".into(),
            other => other.into(),
        },
    }
}

impl App {
    pub fn detail(&mut self, ui: &mut Ui, todo: &mut Vec<Action>) {
        if let Some(mut draft) = self.draft.take() {
            if edit(ui, &mut draft, todo) {
                self.draft = Some(draft);
            }
            return;
        }
        let record = self.selected.and_then(|id| {
            // Of the list when it is there, which was read already.
            self.data
                .records
                .iter()
                .find(|r| r.id == id)
                .cloned()
                .or_else(|| self.memory().record(id).ok().flatten())
        });
        let Some(record) = record else {
            dim(ui, "Select a memory to read it in full.");
            return;
        };
        ui.horizontal(|ui| {
            let (fg, bg) = kind_colors(record.kind);
            chip(ui, record.kind.label(), fg, bg);
            if let Some((state, color)) = state_label(&record) {
                ui.label(RichText::new(state).font(theme::body(11.0)).color(color));
            }
            dim(ui, format!("{} · #{}", day(record.dated), record.id));
        });
        ui.add_space(8.0);
        ui.add(
            Label::new(
                RichText::new(&record.text)
                    .font(theme::body(14.0))
                    .color(theme::TEXT),
            )
            .wrap(),
        );
        if !record.why.is_empty() {
            ui.add_space(6.0);
            ui.add(
                Label::new(RichText::new(format!("Why: {}", record.why)).color(theme::LABEL))
                    .wrap(),
            );
        }
        ui.add_space(12.0);
        self.actions(ui, &record, todo);
        ui.add_space(8.0);
        if !record.about.is_empty() {
            ui.add_space(8.0);
            title(ui, "About");
            ui.horizontal_wrapped(|ui| {
                for thing in &record.about {
                    if thing.kind == "task" {
                        self.task_chip(ui, thing, todo);
                        continue;
                    }
                    let (fg, bg) = if thing.kind == "concept" {
                        (theme::TEXT_DIM, theme::RAISED)
                    } else {
                        (theme::BLUE, theme::BLUE_BG)
                    };
                    if chip(ui, &thing.text(), fg, bg)
                        .on_hover_text("Show everything about this")
                        .clicked()
                    {
                        todo.push(Action::About(Some(thing.clone())));
                    }
                }
            });
        }
        ui.add_space(8.0);
        title(ui, "Where it comes from");
        dim(ui, who(&record.origin));
        for source in &record.sources {
            if *source != record.origin {
                dim(ui, source_label(source));
            }
        }
        if let Some(passage) = record
            .chunk
            .and_then(|chunk| self.memory().passage(chunk).ok().flatten())
        {
            ui.add_space(6.0);
            self.passage(ui, &passage);
        }
        self.replaced(ui, &record, todo);
    }

    /// A task the memory is about, by its title. A click opens it.
    fn task_chip(&self, ui: &mut Ui, thing: &Thing, todo: &mut Vec<Action>) {
        let id = thing.id.parse().unwrap_or(0);
        let task = match self.board.get(id) {
            Some(task) => Some(task.title.clone()),
            None => (self.memory().db().task(id).ok().flatten()).map(|t| t.title),
        };
        let title = task.unwrap_or_else(|| "a deleted task".into());
        let short: String = title.chars().take(60).collect();
        if chip(
            ui,
            &format!("Task {id} · {short}"),
            theme::AMBER,
            theme::AMBER_BG,
        )
        .on_hover_text("Open the task")
        .clicked()
        {
            todo.push(Action::OpenTask(id));
        }
    }

    fn actions(&mut self, ui: &mut Ui, record: &Record, todo: &mut Vec<Action>) {
        let id = record.id;
        ui.horizontal_wrapped(|ui| {
            if ui.button("Edit").clicked() {
                self.draft = Some(Draft::of(record));
            }
            if self.link.state().is_some()
                && ui
                    .button("Add to the chat")
                    .on_hover_text("Send it with the next message of the chat that is shown")
                    .clicked()
            {
                let one = crate::chats::of_record(record);
                todo.push(Action::Attach(record.project, one));
            }
            if record.state == State::Current {
                let label = if record.pinned { "Unpin" } else { "Pin" };
                if ui
                    .button(label)
                    .on_hover_text("A pinned memory is never replaced by an agent")
                    .clicked()
                {
                    todo.push(Action::Pin(id, !record.pinned));
                }
                if ui
                    .button("Dismiss")
                    .on_hover_text("Hide it, and refuse it when an agent offers it again")
                    .clicked()
                {
                    todo.push(Action::Dismiss(id));
                }
            } else if ui.button("Make current").clicked() {
                todo.push(Action::Reopen(id));
            }
            ComboBox::from_id_salt("move")
                .selected_text("Move to…")
                .width(90.0)
                .show_ui(ui, |ui| {
                    for project in &self.data.projects {
                        if project.id != record.project
                            && ui.selectable_label(false, &project.name).clicked()
                        {
                            todo.push(Action::Move(id, project.id));
                        }
                    }
                });
            ui.push_id(id, |ui| {
                if confirm(ui, "Delete", "Delete for good") {
                    todo.push(Action::Delete(id));
                }
            });
        });
    }

    /// The memory that replaced this one, and those it replaced.
    fn replaced(&self, ui: &mut Ui, record: &Record, todo: &mut Vec<Action>) {
        let find = |id: i64| self.data.records.iter().find(|r| r.id == id);
        let mut link = |ui: &mut Ui, label: &str, other: &Record| {
            ui.add_space(8.0);
            title(ui, label);
            if ui.link(&other.text).clicked() {
                todo.push(Action::Select(other.id));
            }
            if !other.why.is_empty() {
                dim(ui, format!("Why: {}", other.why));
            }
        };
        if let Some(by) = record.replaced_by.and_then(find) {
            link(ui, "Replaced by", by);
        }
        for old in &self.data.records {
            if old.replaced_by == Some(record.id) {
                link(ui, "Replaces", old);
            }
        }
    }
}

/// The form of a memory. Returns whether it stays open.
fn edit(ui: &mut Ui, draft: &mut Draft, todo: &mut Vec<Action>) -> bool {
    title(
        ui,
        if draft.id.is_some() {
            "Edit the memory"
        } else {
            "New memory"
        },
    );
    ui.add_space(6.0);
    if draft.id.is_none() {
        ui.horizontal_wrapped(|ui| {
            for kind in Kind::ALL {
                ui.selectable_value(&mut draft.kind, kind, kind.label());
            }
        });
        ui.add_space(4.0);
    }
    let field = |ui: &mut Ui, label: &str, text: &mut String, rows: usize, hint: &str| {
        let name = ui.label(RichText::new(label).color(theme::LABEL));
        ui.add(
            TextEdit::multiline(text)
                .desired_rows(rows)
                .desired_width(f32::INFINITY)
                .hint_text(hint),
        )
        .labelled_by(name.id);
        ui.add_space(4.0);
    };
    field(
        ui,
        "What to remember",
        &mut draft.text,
        4,
        "One fact, in one or two sentences",
    );
    field(ui, "Why", &mut draft.why, 2, "The reason, if there is one");
    field(
        ui,
        "About",
        &mut draft.about,
        3,
        "One a line: file:src/main.rs, or a word",
    );
    let mut open = true;
    ui.horizontal(|ui| {
        if ui.button("Save").clicked() {
            // It comes back when it cannot be saved.
            todo.push(Action::Save(Box::new(draft.clone())));
            open = false;
        }
        if ui.button("Cancel").clicked() {
            open = false;
        }
    });
    open
}
