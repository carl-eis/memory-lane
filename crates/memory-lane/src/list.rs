//! The list of memories, with its search and filters.

use eframe::egui::{self, Frame, Margin, RichText, ScrollArea, Sense, Stroke, TextEdit, Ui, vec2};
use memory_core::memory::{Found, Kind, day};
use memory_core::tasks::Task;

use crate::app::{Action, App, Scope, line};
use crate::detail::Draft;
use crate::theme;
use crate::widgets::{chip, dim, kind_colors, state_label, title};

const ROW: f32 = 50.0;

impl App {
    pub fn list(&mut self, ui: &mut Ui, todo: &mut Vec<Action>) {
        Frame::new()
            .inner_margin(Margin::symmetric(14, 10))
            .show(ui, |ui| self.filters(ui, todo));
        if self.shown.is_empty() && self.passages.is_empty() && self.found_tasks.is_empty() {
            Frame::new().inner_margin(14).show(ui, |ui| {
                let filtered =
                    !self.search.trim().is_empty() || self.kind.is_some() || self.about.is_some();
                dim(
                    ui,
                    if filtered {
                        "Nothing was found."
                    } else {
                        "No memories yet. They are listed here once an agent saves one, or you \
                         write one with New."
                    },
                );
            });
            return;
        }
        let passages = std::mem::take(&mut self.passages);
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            // Only the rows in view are drawn: there may be thousands.
            let top = ui.cursor().top();
            let clip = ui.clip_rect();
            let count = self.shown.len();
            let first = (((clip.top() - top) / ROW).floor().max(0.0) as usize).min(count);
            let last = (((clip.bottom() - top) / ROW).ceil().max(0.0) as usize).min(count);
            ui.add_space(first as f32 * ROW);
            for n in first..last {
                self.row(ui, n, todo);
            }
            ui.add_space((count - last) as f32 * ROW);
            if !self.found_tasks.is_empty() {
                Frame::new().inner_margin(14).show(ui, |ui| {
                    title(ui, "On the board");
                    ui.add_space(6.0);
                    for task in &self.found_tasks {
                        self.found_task(ui, task, todo);
                    }
                });
            }
            if !passages.is_empty() {
                Frame::new().inner_margin(14).show(ui, |ui| {
                    title(ui, "In the documents");
                    ui.add_space(6.0);
                    for passage in &passages {
                        self.passage(ui, passage);
                        ui.add_space(8.0);
                    }
                });
            }
        });
        self.passages = passages;
    }

    fn filters(&mut self, ui: &mut Ui, todo: &mut Vec<Action>) {
        let mut changed = false;
        ui.horizontal(|ui| {
            let can_write = self.scope != Scope::All;
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(can_write, egui::Button::new("New"))
                    .on_hover_text("Write a memory")
                    .on_disabled_hover_text("Select a project or Global first")
                    .clicked()
                {
                    self.draft = Some(Draft::default());
                    self.selected = None;
                }
                let search = TextEdit::singleline(&mut self.search)
                    .hint_text("Search memories, tasks and documents")
                    .desired_width(f32::INFINITY);
                changed |= ui.add(search).changed();
            });
        });
        ui.add_space(2.0);
        ui.horizontal_wrapped(|ui| {
            changed |= ui
                .selectable_value(&mut self.kind, None, "All kinds")
                .changed();
            for kind in Kind::ALL {
                changed |= ui
                    .selectable_value(&mut self.kind, Some(kind), kind.label())
                    .changed();
            }
            changed |= ui
                .checkbox(&mut self.history, "Replaced and dismissed")
                .changed();
        });
        if let Some(thing) = &self.about {
            ui.horizontal(|ui| {
                dim(ui, "About");
                if chip(
                    ui,
                    &format!("{}  ×", thing.text()),
                    theme::BLUE,
                    theme::BLUE_BG,
                )
                .on_hover_text("Show the others too")
                .clicked()
                {
                    todo.push(Action::About(None));
                }
            });
        }
        if changed && let Err(e) = self.find() {
            self.said = Some((e.to_string(), true));
        }
    }

    fn row(&self, ui: &mut Ui, n: usize, todo: &mut Vec<Action>) {
        let record = &self.shown[n];
        let here = self.selected == Some(record.id);
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::Button, true, here, &record.text)
        });
        let fill = if here {
            Some(theme::ROW_SELECTED)
        } else if response.hovered() {
            Some(theme::ROW_HOVER)
        } else {
            None
        };
        if let Some(fill) = fill {
            ui.painter().rect_filled(rect, 0, fill);
        }
        ui.painter().hline(
            rect.x_range(),
            rect.bottom(),
            Stroke::new(1.0, theme::ROW_RULE),
        );
        let inner = rect.shrink2(vec2(14.0, 7.0));
        let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(inner));
        ui.spacing_mut().item_spacing.y = 4.0;
        let color = if state_label(record).is_some_and(|(_, c)| c == theme::MUTED) {
            theme::MUTED
        } else {
            theme::TEXT
        };
        line(&mut ui, RichText::new(&record.text).color(color));
        ui.horizontal(|ui| {
            let small =
                |text: String, color| RichText::new(text).font(theme::body(10.0)).color(color);
            ui.label(small(
                record.kind.label().into(),
                kind_colors(record.kind).0,
            ));
            ui.label(small(day(record.dated), theme::MUTED));
            if let Some((state, color)) = state_label(record) {
                ui.label(small(state.into(), color));
            }
            if self.scope == Scope::All {
                ui.label(small(
                    self.project_name(record.project).into(),
                    theme::LABEL,
                ));
            }
            let about: Vec<String> = record
                .about
                .iter()
                .map(|t| {
                    if t.kind == "task" {
                        format!("task {}", t.id)
                    } else {
                        t.id.clone()
                    }
                })
                .collect();
            line(ui, small(about.join("  "), theme::MUTED));
        });
        if response.clicked() {
            todo.push(Action::Select(record.id));
        }
    }

    /// A task the search found. A click opens it.
    fn found_task(&self, ui: &mut Ui, task: &Task, todo: &mut Vec<Action>) {
        let state = match (task.archived, task.done()) {
            (true, _) => "archived",
            (_, true) => "done",
            _ => "open",
        };
        let mut place = format!("Task {} · {state}", task.id);
        if self.scope == Scope::All {
            place = format!("{} · {place}", self.project_name(task.project));
        }
        ui.horizontal(|ui| {
            if ui.link(RichText::new(&task.title)).clicked() {
                todo.push(Action::OpenTask(task.id));
            }
            dim(ui, place);
        });
    }

    pub fn passage(&self, ui: &mut Ui, passage: &Found) {
        let Found::Passage {
            source,
            heading,
            line,
            text,
            project,
            ..
        } = passage
        else {
            return;
        };
        crate::widgets::card(ui, |ui| {
            let mut place = if source.0 == "doc" {
                format!("{}:{line}", source.1)
            } else {
                "A turn of an agent".to_string()
            };
            if self.scope == Scope::All {
                place = format!("{} · {place}", self.project_name(*project));
            }
            ui.label(
                RichText::new(place)
                    .font(theme::mono(10.0))
                    .color(theme::BLUE),
            );
            if !heading.is_empty() {
                title(ui, heading);
            }
            let short: String = text.chars().take(500).collect();
            let more = if short.len() < text.len() { "…" } else { "" };
            dim(ui, format!("{short}{more}"));
        });
    }
}
