//! What was read and written in a project: its documents, the jobs that read them, each run
//! of the extractor with its cost, and where the agents' files came from.

use std::collections::BTreeSet;

use eframe::egui::{self, ComboBox, DragValue, ProgressBar, RichText, ScrollArea, TextEdit, Ui};
use memory_core::memory::{Agent, Job, JobState, Mode, Settings, day, now};
use memory_service::extract::Runner;

use crate::app::{Action, App};
use crate::theme;
use crate::widgets::{card, count, dim, title, warn};

/// The choices of a job, before it starts.
pub struct Ingest {
    files: BTreeSet<String>,
    filter: String,
    everything: bool,
    sample: bool,
    agent: Agent,
    model: String,
    budget: f64,
}

impl Ingest {
    fn new(settings: &Settings, documents: &[(String, i64, usize, usize)]) -> Self {
        Self {
            files: documents
                .iter()
                .filter(|(.., waiting)| *waiting > 0)
                .map(|(path, ..)| path.clone())
                .collect(),
            filter: String::new(),
            everything: false,
            sample: true,
            agent: settings.agent,
            model: settings.model.clone(),
            budget: 1.0,
        }
    }
}

pub fn agent_and_model(ui: &mut Ui, agent: &mut Agent, model: &mut String) {
    ui.horizontal(|ui| {
        let before = *agent;
        ComboBox::from_id_salt("agent")
            .selected_text(agent.label())
            .show_ui(ui, |ui| {
                for one in Agent::ALL {
                    ui.selectable_value(agent, one, one.label());
                }
            });
        if *agent != before {
            // One agent's name for a model means nothing to the other.
            *model = agent.default_model().into();
        }
        ui.add(
            TextEdit::singleline(model)
                .desired_width(220.0)
                .hint_text(match agent {
                    Agent::ClaudeCode => "haiku",
                    Agent::Opencode => "provider/model",
                }),
        );
    });
}

impl App {
    pub fn activity(&mut self, ui: &mut Ui, todo: &mut Vec<Action>) {
        let sections: usize = self.data.documents.iter().map(|d| d.2).sum();
        let waiting: usize = self.data.documents.iter().map(|d| d.3).sum();
        card(ui, |ui| {
            title(ui, "Documents");
            if self.data.documents.is_empty() {
                dim(
                    ui,
                    "No Markdown was found in the project's folder, or reading documents is off \
                     in its settings.",
                );
                return;
            }
            dim(
                ui,
                format!(
                    "{}, {}. Searches find them already. An agent can also read them and write \
                     down the decisions, rules and facts they hold: {} not read yet.",
                    count(self.data.documents.len(), "document"),
                    count(sections, "section"),
                    count(waiting, "section")
                ),
            );
            ui.add_space(4.0);
            if self.ingest.is_none() {
                if ui.button("Read documents with an agent…").clicked() {
                    self.ingest = Some(Ingest::new(&self.data.settings, &self.data.documents));
                }
            } else {
                self.ingest_form(ui, todo);
            }
        });
        for job in &self.data.jobs {
            ui.add_space(8.0);
            ui.push_id(job.id, |ui| job_card(ui, job, todo));
        }
        if !self.data.runs.is_empty() {
            ui.add_space(12.0);
            title(ui, "Runs");
            let day_ago = now() - 86_400;
            let today: f64 = self
                .data
                .runs
                .iter()
                .filter(|r| r.job.is_none() && r.at >= day_ago)
                .map(|r| r.cost)
                .sum();
            dim(
                ui,
                format!("The background extractor spent ${today:.2} in the last day."),
            );
            for run in &self.data.runs {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(day(run.at))
                            .font(theme::mono(10.0))
                            .color(theme::MUTED),
                    );
                    ui.label(RichText::new(&run.source).color(theme::TEXT_DIM));
                    let mut text = format!(
                        "{} written, {} merged, {} replaced · ${:.4} · {} s · {}",
                        run.written, run.merged, run.closed, run.cost, run.seconds, run.model
                    );
                    if run.open {
                        text = "reading…".into();
                    }
                    let label = dim(ui, text);
                    if !run.refused.is_empty() {
                        label.on_hover_text(format!("Refused:\n{}", run.refused.join("\n")));
                    }
                });
                if let Some(error) = &run.error {
                    warn(ui, error);
                }
            }
        }
        if !self.data.origins.is_empty() {
            ui.add_space(12.0);
            title(ui, "Files agents wrote");
            for origin in &self.data.origins {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(day(origin.at))
                            .font(theme::mono(10.0))
                            .color(theme::MUTED),
                    );
                    ui.label(RichText::new(&origin.path).color(theme::TEXT_DIM));
                    let verb = if origin.created { "made" } else { "changed" };
                    dim(ui, format!("{verb} by {} · {}", origin.agent, origin.title))
                        .on_hover_text(&origin.prompt);
                });
            }
        }
    }

    fn ingest_form(&mut self, ui: &mut Ui, todo: &mut Vec<Action>) {
        let Some(mut form) = self.ingest.take() else {
            return;
        };
        let mut open = true;
        ui.separator();
        ui.horizontal(|ui| {
            ui.add(
                TextEdit::singleline(&mut form.filter)
                    .desired_width(220.0)
                    .hint_text("Filter by path"),
            );
            let shown: Vec<String> = self
                .data
                .documents
                .iter()
                .filter(|d| d.0.to_lowercase().contains(&form.filter.to_lowercase()))
                .map(|d| d.0.clone())
                .collect();
            if ui.button("Tick these").clicked() {
                form.files.extend(shown.iter().cloned());
            }
            if ui.button("Untick these").clicked() {
                form.files.retain(|f| !shown.contains(f));
            }
        });
        ScrollArea::vertical()
            .id_salt("documents")
            .max_height(220.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for (path, dated, sections, waiting) in &self.data.documents {
                    if !path.to_lowercase().contains(&form.filter.to_lowercase()) {
                        continue;
                    }
                    ui.horizontal(|ui| {
                        let mut on = form.files.contains(path);
                        if ui.checkbox(&mut on, path).changed() {
                            if on {
                                form.files.insert(path.clone());
                            } else {
                                form.files.remove(path);
                            }
                        }
                        let date = if *dated > 0 {
                            day(*dated)
                        } else {
                            "not committed".into()
                        };
                        dim(
                            ui,
                            format!(
                                "{}, {waiting} not read · {date}",
                                count(*sections, "section")
                            ),
                        );
                    });
                }
            });
        ui.add_space(4.0);
        agent_and_model(ui, &mut form.agent, &mut form.model);
        ui.checkbox(
            &mut form.sample,
            "Stop after 5 documents to look at the result",
        );
        ui.checkbox(
            &mut form.everything,
            "Read sections again that were read before",
        );
        ui.horizontal(|ui| {
            ui.label("Spend at most");
            ui.add(
                DragValue::new(&mut form.budget)
                    .prefix("$")
                    .speed(0.1)
                    .range(0.05..=50.0)
                    .fixed_decimals(2),
            );
        });
        let files: Vec<String> = form.files.iter().cloned().collect();
        let (sections, chars) = self
            .memory()
            .waiting_chars(&files, form.everything)
            .unwrap_or_default();
        dim(
            ui,
            format!(
                "{}, {}, about {} tokens of text to read. The text is \
                 sent to the agent's model.",
                count(files.len(), "document"),
                count(sections, "section"),
                chars / 4
            ),
        );
        let not_ready = self.programs.not_ready(form.agent, &form.model);
        if let Some(why) = &not_ready {
            warn(ui, why);
        }
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    sections > 0 && not_ready.is_none(),
                    egui::Button::new("Start"),
                )
                .clicked()
            {
                // Oldest first, as the documents are listed: a newer one overrides an older.
                let files = self
                    .data
                    .documents
                    .iter()
                    .map(|d| d.0.clone())
                    .filter(|f| form.files.contains(f))
                    .collect();
                todo.push(Action::Start(Box::new(Job {
                    created: now(),
                    files,
                    mode: if form.everything {
                        Mode::Everything
                    } else {
                        Mode::NewAndChanged
                    },
                    sample: form.sample.then_some(5),
                    agent: form.agent,
                    model: form.model.trim().to_string(),
                    budget: form.budget,
                    ..Job::default()
                })));
            }
            open = !ui.button("Cancel").clicked();
        });
        if open {
            self.ingest = Some(form);
        }
    }
}

fn job_card(ui: &mut Ui, job: &Job, todo: &mut Vec<Action>) {
    card(ui, |ui| {
        ui.horizontal(|ui| {
            title(
                ui,
                &match &job.import {
                    Some(file) => format!("Import of {file}"),
                    None => format!("Reading {}", count(job.files.len(), "document")),
                },
            );
            let color = match job.state {
                JobState::Done => theme::GREEN,
                JobState::Sampled | JobState::Paused | JobState::OutOfBudget => theme::AMBER,
                _ => theme::MUTED,
            };
            ui.label(RichText::new(job.state.label()).color(color));
            dim(ui, day(job.created));
        });
        if job.import.is_none() {
            if !matches!(job.state, JobState::Done | JobState::Undone) {
                let part = job.done as f32 / job.files.len().max(1) as f32;
                ui.add(
                    ProgressBar::new(part)
                        .desired_height(6.0)
                        .fill(theme::AMBER),
                );
            }
            dim(
                ui,
                format!(
                    "{} of {} read · {} written, {} replaced, {} refused · ${:.4} of ${:.2} · {} {}",
                    job.done,
                    job.files.len(),
                    job.written,
                    job.closed,
                    job.refused,
                    job.spent,
                    job.budget,
                    job.agent.label(),
                    job.model
                ),
            );
        } else {
            dim(ui, format!("{} memories were added", job.written));
        }
        if let Some(error) = &job.error {
            warn(ui, error);
        }
        ui.horizontal(|ui| {
            let mut state = |ui: &mut Ui, label: &str, state: JobState| {
                if ui.button(label).clicked() {
                    todo.push(Action::JobState(job.id, state));
                }
            };
            match job.state {
                s if s.running() => {
                    state(ui, "Pause", JobState::Paused);
                    state(ui, "Cancel", JobState::Cancelled);
                }
                JobState::Sampled | JobState::Paused => {
                    state(ui, "Continue", JobState::Extracting);
                    state(ui, "Cancel", JobState::Cancelled);
                }
                JobState::OutOfBudget => {
                    state(ui, "Cancel", JobState::Cancelled);
                    if ui.button("Allow $1 more").clicked() {
                        todo.push(Action::JobBudget(job.id, 1.0));
                    }
                }
                _ => {}
            }
            // A job that reads is stopped first: its run is still writing.
            if !job.state.running()
                && job.state != JobState::Undone
                && ui
                    .button("Undo")
                    .on_hover_text(
                        "Remove what it wrote and bring back what it replaced. Memories you \
                         pinned or edited since are kept.",
                    )
                    .clicked()
            {
                todo.push(Action::Undo(job.id));
            }
        });
    });
}
