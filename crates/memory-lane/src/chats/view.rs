//! The panel's frame: its head, the open chats, the list of all of them, and what stands in
//! the way of a chat.

use std::time::Duration;

use eframe::egui::{
    self, Align, Color32, Frame, Key, Layout, Margin, Modifiers, Popup, RichText, ScrollArea,
    Sense, Stroke, Ui, vec2,
};
use memory_core::chats::{Chat, Do, Status, one_line};
use memory_core::memory::Agent;

use super::{Env, Panel};
use crate::app::Action;
use crate::board::pieces::{age, btn, child, dot, link, muted, small_btn};
use crate::theme;
use crate::widgets::{confirm, dim, title, warn};

pub fn color(chat: &Chat) -> Color32 {
    match chat.status {
        Status::NeedsYou => theme::RED,
        Status::Working => theme::BLUE,
        _ if chat.unread => theme::GREEN,
        Status::Idle => theme::GREY,
        Status::New => theme::FAINT,
    }
}

/// What a chat does, in a few words.
fn doing(chat: &Chat) -> String {
    match chat.status {
        Status::NeedsYou => chat.asks.clone().unwrap_or_else(|| "needs you".into()),
        Status::Working => "working".into(),
        _ if chat.jobs > 0 => format!("{} in the background", chat.jobs),
        _ if chat.unread => "finished".into(),
        Status::Idle => age(chat.updated * 1000, memory_core::tasks::now()),
        Status::New => "nothing said yet".into(),
    }
}

impl Panel {
    pub fn ui(&mut self, ui: &mut Ui, env: &Env<'_>, todo: &mut Vec<Action>) {
        self.keys(ui.ctx(), env, todo);
        ui.spacing_mut().item_spacing.y = 6.0;
        self.head(ui, env, todo);
        if !env.running {
            ui.add_space(8.0);
            if env.starting {
                ui.horizontal(|ui| {
                    ui.spinner();
                    dim(ui, "Starting the background service");
                });
                return;
            }
            warn(
                ui,
                "The background service runs the chats, and it is not running.",
            );
            if ui.button("Start it").clicked() {
                todo.push(Action::StartDaemon);
            }
            return;
        }
        if self.listing {
            self.list(ui, env, todo);
            return;
        }
        self.tabs(ui, todo);
        self.alert(ui, todo);
        let Some(chat) = self.chat().cloned() else {
            self.welcome(ui, env, todo);
            return;
        };
        if !self.said.contains_key(&chat.id) && self.asked.insert(chat.id) {
            todo.push(Action::Chat(Do::Show { chat: chat.id }));
        }
        if chat.unread && env.looks {
            // Once: the daemon tells the list anew.
            if let Some(chat) = self.all.iter_mut().find(|c| c.id == chat.id) {
                chat.unread = false;
            }
            todo.push(Action::Chat(Do::Seen { chat: chat.id }));
        }
        self.strip(ui, env, &chat, todo);
        // The composer first: the conversation takes what it leaves.
        let panel = ui.available_rect_before_wrap();
        egui::Panel::bottom("composer")
            .show_separator_line(false)
            .frame(Frame::new().inner_margin(Margin {
                top: 8,
                ..Margin::ZERO
            }))
            .show(ui, |ui| self.composer(ui, env, &chat, panel, todo));
        self.conversation(ui, env, &chat, todo);
        if self.picture.as_mut().is_some_and(|p| p.ui(ui.ctx())) {
            self.picture = None;
        }
    }

    fn keys(&mut self, ctx: &egui::Context, env: &Env<'_>, todo: &mut Vec<Action>) {
        if !env.looks || !env.running {
            return;
        }
        let open: Vec<i64> = self.opened().map(|c| c.id).collect();
        let here = open.iter().position(|id| Some(*id) == self.shown);
        let pressed = |mods, key| ctx.input_mut(|i| i.consume_key(mods, key));
        let mut to = None;
        // The longer one first: Ctrl+Tab would take it too.
        if pressed(Modifiers::CTRL | Modifiers::SHIFT, Key::Tab) {
            to = here.map(|at| (at + open.len() - 1) % open.len());
        } else if pressed(Modifiers::CTRL, Key::Tab) {
            to = here.map(|at| (at + 1) % open.len());
        }
        let digits = [
            Key::Num1,
            Key::Num2,
            Key::Num3,
            Key::Num4,
            Key::Num5,
            Key::Num6,
            Key::Num7,
            Key::Num8,
            Key::Num9,
        ];
        for (at, key) in digits.into_iter().enumerate() {
            if pressed(Modifiers::COMMAND, key) {
                to = Some(at);
            }
        }
        if let Some(id) = to.and_then(|at| open.get(at)) {
            self.show(Some(*id), todo);
        }
    }

    fn head(&mut self, ui: &mut Ui, env: &Env<'_>, todo: &mut Vec<Action>) {
        ui.horizontal(|ui| {
            title(ui, if self.listing { "All chats" } else { "Chat" });
            let tally = self.tally().text();
            if !tally.is_empty() {
                muted(ui, tally);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if small_btn(ui, "✕")
                    .on_hover_text("Close the panel")
                    .clicked()
                {
                    todo.push(Action::ShowChats(false));
                }
                if !env.running {
                    return;
                }
                let text = if self.listing { "Back" } else { "All chats" };
                if small_btn(ui, text).clicked() {
                    self.listing = !self.listing;
                }
                self.new_button(ui, env, todo, false);
            });
        });
    }

    /// Start a chat in the project that is looked at, or in one that is chosen.
    fn new_button(&self, ui: &mut Ui, env: &Env<'_>, todo: &mut Vec<Action>, large: bool) {
        let draw = |ui: &mut Ui, text: &str| {
            if large {
                btn(ui, text, true)
            } else {
                small_btn(ui, text)
            }
        };
        let new = |project| Action::NewChat {
            project,
            task: None,
            draft: String::new(),
        };
        if let Some(project) = env.here() {
            if draw(ui, "New chat")
                .on_hover_text(format!("In {}", project.name))
                .clicked()
            {
                todo.push(new(project.id));
            }
            return;
        }
        let button = draw(ui, "New chat ▾");
        Popup::menu(&button).show(|ui| {
            muted(ui, "In which project?");
            ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                let mut any = false;
                for project in env.projects.iter().filter(|p| p.root.is_some()) {
                    any = true;
                    if ui.button(&project.name).clicked() {
                        todo.push(new(project.id));
                    }
                }
                if !any {
                    dim(ui, "Add a project's folder first.");
                }
            });
        });
    }

    fn welcome(&self, ui: &mut Ui, env: &Env<'_>, todo: &mut Vec<Action>) {
        ui.add_space(16.0);
        dim(
            ui,
            "Talk with Claude Code or opencode about a project. The agent works in the project's \
             folder and has its memories and tasks. It goes on when you close this window.",
        );
        self.new_button(ui, env, todo, true);
    }

    /// The open chats, when there are several.
    fn tabs(&mut self, ui: &mut Ui, todo: &mut Vec<Action>) {
        let open: Vec<Chat> = self.opened().cloned().collect();
        if open.len() < 2 {
            return;
        }
        ScrollArea::horizontal()
            .id_salt("chat_tabs")
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    for (at, chat) in open.iter().enumerate() {
                        let here = self.shown == Some(chat.id);
                        let name = one_line(chat.name(), 22);
                        let resp = crate::board::pieces::chip(ui, &name, Some(color(chat)), here);
                        let key = if at < 9 {
                            format!("\nCtrl+{}", at + 1)
                        } else {
                            String::new()
                        };
                        let resp =
                            resp.on_hover_text(format!("{} · {}{key}", chat.name(), doing(chat)));
                        if here && self.focus {
                            resp.scroll_to_me(None);
                        }
                        if resp.clicked() {
                            self.show(Some(chat.id), todo);
                        }
                        resp.context_menu(|ui| {
                            if ui.button("Close").clicked() {
                                todo.push(Action::Chat(Do::Close { chat: chat.id }));
                                ui.close();
                            }
                        });
                    }
                });
            });
    }

    /// Another chat needs the user.
    fn alert(&mut self, ui: &mut Ui, todo: &mut Vec<Action>) {
        let other = self
            .opened()
            .find(|c| c.status == Status::NeedsYou && self.shown != Some(c.id))
            .cloned();
        let Some(other) = other else { return };
        Frame::new()
            .fill(theme::RED_BG)
            .stroke(Stroke::new(1.0, theme::RED))
            .corner_radius(6)
            .inner_margin(Margin::symmetric(8, 4))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if link(ui, "Show it", theme::TEXT).clicked() {
                            self.show(Some(other.id), todo);
                        }
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            let text = format!("{} {}", other.name(), doing(&other));
                            ui.add(egui::Label::new(RichText::new(text).size(12.0)).truncate());
                        });
                    });
                });
            });
    }

    /// Which chat this is.
    fn strip(&mut self, ui: &mut Ui, env: &Env<'_>, chat: &Chat, todo: &mut Vec<Action>) {
        Frame::new()
            .fill(theme::BAR)
            .corner_radius(6)
            .inner_margin(Margin::symmetric(8, 4))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let more = small_btn(ui, "…").on_hover_text("More");
                        Popup::menu(&more).show(|ui| {
                            let quiet = chat.session.is_some() && chat.status <= Status::Idle;
                            if ui
                                .add_enabled(quiet, egui::Button::new("Open in a terminal"))
                                .on_hover_text(
                                    "Go on with this conversation in the system's terminal",
                                )
                                .on_disabled_hover_text("Once something was said and it is done")
                                .clicked()
                            {
                                todo.push(Action::Chat(Do::Terminal { chat: chat.id }));
                            }
                            if ui
                                .button("Close the chat")
                                .on_hover_text("It ends the agent. The chat stays in the list.")
                                .clicked()
                            {
                                todo.push(Action::Chat(Do::Close { chat: chat.id }));
                            }
                        });
                        if let Some(task) = chat.task
                            && link(ui, &format!("task {task}"), theme::AMBER)
                                .on_hover_text("Open the task it works on")
                                .clicked()
                        {
                            todo.push(Action::OpenTask(task));
                        }
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            dot(ui, color(chat));
                            let project = env.project(chat.project).map_or("", |p| &p.name);
                            let line = egui::Label::new(
                                RichText::new(chat.name()).size(12.5).color(theme::TEXT),
                            )
                            .truncate();
                            ui.add(line).on_hover_text(format!(
                                "{}\n{} in {project}",
                                chat.name(),
                                chat.agent.label()
                            ));
                            if ui.available_width() > 60.0 {
                                let facts = RichText::new(format!("{project} · {}", doing(chat)))
                                    .size(11.5)
                                    .color(theme::MUTED);
                                ui.add(egui::Label::new(facts).truncate());
                            }
                        });
                    });
                });
            });
    }

    fn list(&mut self, ui: &mut Ui, env: &Env<'_>, todo: &mut Vec<Action>) {
        ui.add(
            egui::TextEdit::singleline(&mut self.search)
                .hint_text("Find a chat")
                .desired_width(f32::INFINITY),
        );
        let words = self.search.trim().to_lowercase();
        let all = self.all.clone();
        let project = |chat: &Chat| env.project(chat.project).map_or("", |p| p.name.as_str());
        let fits = |chat: &&Chat| {
            words.is_empty()
                || chat.name().to_lowercase().contains(&words)
                || project(chat).to_lowercase().contains(&words)
        };
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            for (open, name) in [(true, "Open"), (false, "Recent")] {
                let some: Vec<&Chat> = all.iter().filter(|c| c.open == open).filter(fits).collect();
                if some.is_empty() {
                    continue;
                }
                ui.add_space(4.0);
                crate::board::pieces::cap(ui, name);
                for chat in some {
                    ui.push_id(chat.id, |ui| self.row(ui, chat, project(chat), todo));
                }
            }
            if all.is_empty() {
                dim(ui, "There are no chats yet.");
            }
        });
    }

    fn row(&mut self, ui: &mut Ui, chat: &Chat, project: &str, todo: &mut Vec<Action>) {
        let size = vec2(ui.available_width(), 42.0);
        let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
        let here = self.shown == Some(chat.id);
        let fill = if here {
            theme::ROW_SELECTED
        } else if resp.hovered() {
            theme::ROW_HOVER
        } else {
            Color32::TRANSPARENT
        };
        ui.painter().rect_filled(rect, 6.0, fill);
        child(ui, rect.shrink2(vec2(8.0, 4.0)), |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.spacing_mut().interact_size.y = 17.0;
            ui.horizontal(|ui| {
                dot(ui, color(chat));
                crate::app::line(ui, RichText::new(chat.name()).color(theme::TEXT));
            });
            ui.horizontal(|ui| {
                ui.add_space(13.0);
                let facts = format!("{project} · {} · {}", chat.agent.label(), doing(chat));
                crate::app::line(ui, RichText::new(facts).size(11.0).color(theme::MUTED));
            });
        });
        let name = chat.name().to_string();
        resp.widget_info(move || {
            egui::WidgetInfo::selected(egui::Role::Button, true, here, format!("Chat {name}"))
        });
        if resp.clicked() {
            self.show(Some(chat.id), todo);
        }
        resp.context_menu(|ui| {
            if chat.open && ui.button("Close").clicked() {
                todo.push(Action::Chat(Do::Close { chat: chat.id }));
                ui.close();
            }
            if confirm(ui, "Delete", "Delete it for good") {
                todo.push(Action::Chat(Do::Delete { chat: chat.id }));
                ui.close();
            }
        });
    }

    /// Who works on this: shown until something was said.
    pub(super) fn who(&self, ui: &mut Ui, env: &Env<'_>, chat: &Chat, todo: &mut Vec<Action>) {
        ui.add_space(8.0);
        crate::board::pieces::cap(ui, "Who should work on this?");
        ui.horizontal(|ui| {
            for agent in Agent::ALL {
                let on = chat.agent == agent;
                if btn(ui, agent.label(), on).clicked() && !on {
                    todo.push(Action::Chat(Do::Agent {
                        chat: chat.id,
                        agent,
                    }));
                }
            }
        });
        let folder = env
            .project(chat.project)
            .and_then(|p| p.root.as_ref())
            .map(|root| root.display().to_string())
            .unwrap_or_default();
        muted(ui, format!("It works in {folder}, on what is there now."));
        if let Some(task) = chat.task {
            muted(
                ui,
                format!(
                    "It is told of task {task}: to tick its steps, to comment on what was done, \
                     and to move it to Review when it is finished. Your first message moves the \
                     task to In progress."
                ),
            );
        }
        ui.ctx().request_repaint_after(Duration::from_secs(1));
    }
}
