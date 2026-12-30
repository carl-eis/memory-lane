//! A project's settings.

use eframe::egui::{DragValue, RichText, TextEdit, Ui};
use memory_core::memory::Agent;
use memory_service::extract::Runner;

use crate::activity::agent_and_model;
use crate::app::{Action, App};
use crate::theme;
use crate::widgets::{card, confirm, dim, title, warn};

impl App {
    pub fn settings(&mut self, ui: &mut Ui, todo: &mut Vec<Action>) {
        let Some(project) = self.project().cloned() else {
            return;
        };
        card(ui, |ui| {
            title(ui, "Project");
            ui.horizontal(|ui| {
                let label = ui.label("Name");
                let field = ui
                    .add(TextEdit::singleline(&mut self.name).desired_width(260.0))
                    .labelled_by(label.id);
                if field.lost_focus() && self.name.trim() != project.name {
                    if self.name.trim().is_empty() {
                        self.name.clone_from(&project.name);
                    } else {
                        todo.push(Action::Rename(project.id, self.name.clone()));
                    }
                }
            });
            if let Some(root) = &project.root {
                dim(ui, root.display().to_string());
                if !root.is_dir() {
                    warn(ui, "The folder is not there. What was learned is kept.");
                }
            }
        });
        ui.add_space(8.0);
        card(ui, |ui| {
            title(ui, "Documents");
            ui.checkbox(
                &mut self.edited.documents,
                "Index the project's Markdown, so that searches find it",
            );
            dim(
                ui,
                "This is done on this machine and sends nothing anywhere.",
            );
            ui.add_space(4.0);
            ui.label(RichText::new("Folders to leave out, one a line").color(theme::LABEL));
            let mut folders = self.edited.excluded.join("\n");
            if ui
                .add(
                    TextEdit::multiline(&mut folders)
                        .desired_rows(2)
                        .desired_width(360.0),
                )
                .changed()
            {
                self.edited.excluded = folders.split('\n').map(str::to_string).collect();
            }
        });
        ui.add_space(8.0);
        card(ui, |ui| {
            title(ui, "Learning in the background");
            ui.checkbox(
                &mut self.edited.extract,
                "Have an agent read what is new and write down what matters",
            );
            ui.checkbox(
                &mut self.edited.tasks,
                "Also read tasks once they are done, with their comments",
            );
            dim(
                ui,
                "It reads documents that are new or changed, and turns of agents that wrote \
                 files. Their text is sent to the agent's model, which may cost money.",
            );
            ui.add_space(4.0);
            agent_and_model(ui, &mut self.edited.agent, &mut self.edited.model);
            if self.edited.agent == Agent::Opencode {
                dim(
                    ui,
                    "Name the model as opencode does (`opencode models` lists them). A local \
                     model costs nothing.",
                );
            }
            ui.horizontal(|ui| {
                ui.label("Spend at most");
                ui.add(
                    DragValue::new(&mut self.edited.budget)
                        .prefix("$")
                        .suffix(" a day")
                        .speed(0.05)
                        .range(0.05..=50.0)
                        .fixed_decimals(2),
                );
            });
            if self.edited.extract
                && let Some(why) = self
                    .programs
                    .not_ready(self.edited.agent, &self.edited.model)
            {
                warn(ui, why);
            }
        });
        ui.add_space(8.0);
        card(ui, |ui| {
            title(ui, "Files agents write");
            ui.checkbox(
                &mut self.edited.origins,
                "Record which session and request each file came from",
            );
            ui.checkbox(
                &mut self.edited.describe,
                "When learning is on, also describe what was made and why",
            );
            dim(ui, "The agents' plugins report this.");
        });
        ui.add_space(8.0);
        if self.edited != self.data.settings {
            ui.horizontal(|ui| {
                if ui.button("Save settings").clicked() {
                    let mut settings = self.edited.clone();
                    settings.excluded.retain(|f| !f.trim().is_empty());
                    todo.push(Action::Settings(Box::new(settings)));
                }
                if ui.button("Discard changes").clicked() {
                    self.edited = self.data.settings.clone();
                }
            });
            ui.add_space(8.0);
        }
        card(ui, |ui| {
            title(ui, "Memory file");
            dim(
                ui,
                "Everything this project has learned, to share or to keep. Taking a file in only \
                 adds, and can be undone under Activity.",
            );
            ui.horizontal(|ui| {
                if ui.button("Export…").clicked() {
                    let name = format!("{}-memory.json", project.name);
                    self.ask(ui.ctx(), move || {
                        rfd::FileDialog::new()
                            .set_file_name(name)
                            .add_filter("Memory file", &["json"])
                            .save_file()
                            .map(Action::Export)
                    });
                }
                if ui.button("Import…").clicked() {
                    self.ask(ui.ctx(), || {
                        rfd::FileDialog::new()
                            .add_filter("Memory file", &["json"])
                            .pick_file()
                            .map(Action::Import)
                    });
                }
            });
        });
        ui.add_space(8.0);
        card(ui, |ui| {
            title(ui, "Remove");
            dim(
                ui,
                "Neither touches the project's folder. Neither can be undone.",
            );
            ui.push_id(project.id, |ui| {
                if confirm(ui, "Forget everything learned…", "Remove all its memories") {
                    todo.push(Action::Forget);
                }
                if confirm(ui, "Remove the project…", "Remove it and its memories") {
                    todo.push(Action::RemoveProject(project.id));
                }
            });
        });
    }
}
