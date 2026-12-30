//! The message box with what goes with a message, the queue, the mode and the model.

use eframe::egui::{
    self, Align, Color32, Frame, Key, Layout, Margin, Popup, PopupCloseBehavior, Rect, RichText,
    ScrollArea, Sense, Stroke, TextEdit, Ui, vec2,
};
use memory_core::chats::{Chat, Choice, Do, Message, Permit, Status, one_line};
use memory_core::memory::Agent;

use super::{Env, Panel, files, things};
use crate::app::Action;
use crate::board::pictures::{Source, is_image};
use crate::board::pieces::{link, muted, small_btn};
use crate::theme;
use crate::widgets::count;

/// What Claude Code calls its models, and the efforts it takes.
const CLAUDE: [(&str, &str); 4] = [
    ("opus", "Opus"),
    ("sonnet", "Sonnet"),
    ("haiku", "Haiku"),
    ("fable", "Fable"),
];
const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// `12.3k`.
fn tokens(n: u64) -> String {
    match n {
        0..=999 => n.to_string(),
        1000..=999_999 => format!("{:.0}k", n as f64 / 1000.0),
        _ => format!("{:.1}M", n as f64 / 1_000_000.0),
    }
}

impl Panel {
    pub(super) fn composer(
        &mut self,
        ui: &mut Ui,
        env: &Env<'_>,
        chat: &Chat,
        panel: Rect,
        todo: &mut Vec<Action>,
    ) {
        let busy = chat.status >= Status::Working;
        let input = self.inputs.entry(chat.id).or_insert_with(|| super::Input {
            text: chat.draft.clone(),
            kept: chat.draft.clone(),
            ..super::Input::default()
        });
        let any = !input.text.trim().is_empty() || !input.images.is_empty();
        self.context(ui, env, chat);
        self.queue(ui, chat, !any, todo);
        let hovering = env.looks && ui.input(|i| !i.raw.hovered_files.is_empty());
        self.images_given(ui, env, chat, panel);
        let mut send = false;
        let mut stop = false;
        let border = if hovering {
            theme::AMBER_BORDER
        } else {
            theme::BORDER_HI
        };
        Frame::new()
            .fill(theme::BG)
            .stroke(Stroke::new(1.0, border))
            .corner_radius(10)
            .inner_margin(Margin::symmetric(10, 8))
            .show(ui, |ui| {
                self.images(ui, env, chat);
                let hint = if hovering {
                    "Drop the image here to send it with the message".to_string()
                } else if busy {
                    format!("Queue a message for {}", chat.agent.label())
                } else {
                    format!("Message {}", chat.agent.label())
                };
                let Some(input) = self.inputs.get_mut(&chat.id) else {
                    return;
                };
                let edit = ScrollArea::vertical()
                    .id_salt("draft")
                    .max_height(220.0)
                    .show(ui, |ui| {
                        ui.add(
                            TextEdit::multiline(&mut input.text)
                                // One of its own, so that the field keeps the keys when
                                // something appears before it.
                                .id(egui::Id::unique("chat_message"))
                                .frame(Frame::NONE)
                                .hint_text(hint)
                                .desired_rows(2)
                                .desired_width(f32::INFINITY)
                                .return_key(egui::KeyboardShortcut::new(
                                    egui::Modifiers::SHIFT,
                                    Key::Enter,
                                )),
                        )
                    })
                    .inner;
                edit.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::MultilineTextInput, true, "Message")
                });
                if edit.lost_focus() {
                    // Esc stops the turn only from here: elsewhere it closes things. egui
                    // takes the keys off a field on Esc; it gets them back.
                    if busy && ui.input(|i| i.key_pressed(Key::Escape)) {
                        stop = true;
                        self.focus = true;
                    }
                    self.keep_draft(todo);
                }
                if std::mem::take(&mut self.focus) {
                    edit.request_focus();
                }
                send |= edit.has_focus()
                    && ui.input(|i| i.key_pressed(Key::Enter) && !i.modifiers.shift);
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    self.mode_menu(ui, chat, todo);
                    self.model_menu(ui, chat, todo);
                    if small_btn(ui, "+ Image")
                        .on_hover_text("Or paste one with Ctrl+V, or drop a file on the chat")
                        .clicked()
                    {
                        todo.push(Action::PickChatImages(chat.id));
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let (text, color, fill) = if busy {
                            ("Queue", theme::AMBER, theme::AMBER_BG)
                        } else {
                            ("Send", theme::ON_AMBER, theme::AMBER)
                        };
                        let button = egui::Button::new(RichText::new(text).strong().color(color))
                            .fill(fill)
                            .corner_radius(8)
                            .min_size(vec2(56.0, 26.0));
                        send |= ui
                            .add_enabled(any, button)
                            .on_hover_text(if busy {
                                "Enter queues it: it is sent when this turn is done"
                            } else {
                                "Enter sends; Shift+Enter makes a new line"
                            })
                            .clicked();
                        if busy {
                            stop |= small_btn(ui, "Stop")
                                .on_hover_text(
                                    "End the turn (Esc in the message box). The conversation can \
                                     go on.",
                                )
                                .clicked();
                        }
                    });
                });
            });
        if stop {
            todo.push(Action::Chat(Do::Stop { chat: chat.id }));
        }
        let reading = self.inputs.get(&chat.id).is_some_and(|i| i.reading > 0);
        if send && any && !reading {
            let message = self.message(chat.id);
            todo.push(Action::Chat(Do::Send {
                chat: chat.id,
                message,
            }));
        }
        self.foot(ui, chat, todo);
    }

    /// What goes with the message.
    fn context(&mut self, ui: &mut Ui, env: &Env<'_>, chat: &Chat) {
        ui.horizontal_wrapped(|ui| {
            let input = self.inputs.entry(chat.id).or_default();
            let mut off = None;
            for (n, one) in input.with.iter().enumerate() {
                let label = format!("{}  ✕", one_line(&one.label, 34));
                if crate::widgets::chip(ui, &label, theme::AMBER, theme::AMBER_BG)
                    .on_hover_text(format!(
                        "{}\nIt goes with the next message. A click takes it off.",
                        one.text
                    ))
                    .clicked()
                {
                    off = Some(n);
                }
            }
            if let Some(n) = off {
                input.with.remove(n);
            }
            let add = link(ui, "@ Add context", theme::LABEL)
                .on_hover_text("Find a task or a memory to send with the message");
            let shown = Popup::menu(&add)
                .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                .show(|ui| {
                    ui.set_width(340.0);
                    let all = self
                        .things
                        .get_or_insert_with(|| things(env.file, chat.project));
                    let field = ui.add(
                        TextEdit::singleline(&mut self.search)
                            .hint_text("Find a task or a memory")
                            .desired_width(f32::INFINITY),
                    );
                    if add.clicked() {
                        field.request_focus();
                    }
                    let words = self.search.to_lowercase();
                    let fits = |text: &str| {
                        let text = text.to_lowercase();
                        words.split_whitespace().all(|w| text.contains(w))
                    };
                    let mut taken = None;
                    ScrollArea::vertical().max_height(280.0).show(ui, |ui| {
                        let found = all.iter().filter(|one| fits(&one.text));
                        let mut none = true;
                        for one in found.take(40) {
                            none = false;
                            let row = egui::Button::new(&one.label).frame(false).truncate();
                            if ui.add(row).on_hover_text(&one.text).clicked() {
                                taken = Some(one.clone());
                            }
                        }
                        if none {
                            muted(ui, "Nothing is like this.");
                        }
                    });
                    if let Some(one) = taken {
                        if !input.with.contains(&one) {
                            input.with.push(one);
                        }
                        self.focus = true;
                        ui.close();
                    }
                });
            if shown.is_none() && self.things.take().is_some() {
                self.search.clear();
            }
        });
    }

    fn images_given(&mut self, ui: &Ui, env: &Env<'_>, chat: &Chat, panel: Rect) {
        if !env.looks {
            return;
        }
        let focus = ui.memory(|m| m.has_focus(egui::Id::unique("chat_message")));
        let mut given = Vec::new();
        ui.input_mut(|i| {
            // A page may take images too: this is for those meant for the chat.
            let over = i.pointer.latest_pos().is_some_and(|at| panel.contains(at));
            if focus || over {
                i.events.retain(|event| match event {
                    egui::Event::PasteImage(image) => {
                        given.push(Source::Pasted(image.clone()));
                        false
                    }
                    _ => true,
                });
            }
            let dropped: Vec<_> = i
                .raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .filter(|path| is_image(path))
                .collect();
            if !dropped.is_empty() {
                i.raw.dropped_files.clear();
                given.extend(dropped.into_iter().map(Source::File));
            }
        });
        if !given.is_empty() {
            self.take_images(ui.ctx(), chat.id, given);
        }
    }

    /// The images over the words.
    fn images(&mut self, ui: &mut Ui, env: &Env<'_>, chat: &Chat) {
        let Some(input) = self.inputs.get(&chat.id) else {
            return;
        };
        let reading = input.reading;
        if input.images.is_empty() && reading == 0 {
            return;
        }
        let files = files(env.db, chat.id, &input.images);
        let mut off = None;
        ui.horizontal_wrapped(|ui| {
            for n in 0..files.len() {
                ui.vertical(|ui| {
                    ui.set_width(64.0);
                    self.image(ui, &files, n, vec2(64.0, 64.0));
                    ui.push_id(n, |ui| {
                        if link(ui, "Take off", theme::MUTED).clicked() {
                            off = Some(n);
                        }
                    });
                });
            }
            for _ in 0..reading {
                ui.spinner();
            }
        });
        if let (Some(n), Some(input)) = (off, self.inputs.get_mut(&chat.id)) {
            input.images.remove(n);
        }
    }

    fn queue(&mut self, ui: &mut Ui, chat: &Chat, free: bool, todo: &mut Vec<Action>) {
        if chat.waiting.is_empty() {
            return;
        }
        let busy = chat.status >= Status::Working;
        let mut edit: Option<Message> = None;
        Frame::new()
            .fill(theme::RAISED)
            .stroke(Stroke::new(1.0, theme::BORDER))
            .corner_radius(8)
            .inner_margin(Margin::symmetric(8, 6))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let what = count(chat.waiting.len(), "message");
                    let (line, color) = if chat.held {
                        (format!("Queued · {what} · held"), theme::RED)
                    } else {
                        let who = chat.agent.label();
                        (
                            format!("Queued · {what} · sent when {who} is done"),
                            theme::MUTED,
                        )
                    };
                    let line = ui.label(RichText::new(line).size(11.5).color(color));
                    if chat.held {
                        line.on_hover_text(
                            "The turn was stopped or failed, so the queue waits. A message of \
                             your own lets it go on after that one.",
                        );
                    }
                    if chat.held && !busy && link(ui, "Send next", theme::BLUE).clicked() {
                        todo.push(Action::Chat(Do::Next { chat: chat.id }));
                    }
                });
                for message in &chat.waiting {
                    ui.push_id(message.id, |ui| {
                        ui.horizontal(|ui| {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let unqueue = Action::Chat(Do::Unqueue {
                                    chat: chat.id,
                                    message: message.id,
                                });
                                if link(ui, "✕", theme::MUTED)
                                    .on_hover_text("Drop this message")
                                    .clicked()
                                {
                                    todo.push(unqueue);
                                } else if free
                                    && link(ui, "Edit", theme::TEXT_DIM)
                                        .on_hover_text("Take it back into the message box")
                                        .clicked()
                                {
                                    todo.push(unqueue);
                                    edit = Some(message.clone());
                                }
                                if busy
                                    && chat.agent == Agent::ClaudeCode
                                    && link(ui, "Send now", theme::AMBER)
                                        .on_hover_text(
                                            "Claude reads it in the turn that runs, once the \
                                             tools it is using are done",
                                        )
                                        .clicked()
                                {
                                    todo.push(Action::Chat(Do::Now {
                                        chat: chat.id,
                                        message: message.id,
                                    }));
                                }
                                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                    let words = if message.text.is_empty() {
                                        count(message.images.len(), "image")
                                    } else {
                                        one_line(&message.text, 200)
                                    };
                                    let text = RichText::new(words).size(12.5);
                                    ui.add(
                                        egui::Label::new(text.color(theme::TEXT_DIM)).truncate(),
                                    )
                                    .on_hover_text(&message.text);
                                });
                            });
                        });
                    });
                }
            });
        if let Some(message) = edit {
            self.select_input(chat.id, &message);
        }
    }

    fn mode_menu(&self, ui: &mut Ui, chat: &Chat, todo: &mut Vec<Action>) {
        let now = chat.choice.mode;
        let button = small_btn(ui, &format!("{} ▾", now.label()))
            .on_hover_text("What it may do without asking");
        Popup::menu(&button).show(|ui| {
            ui.set_width(300.0);
            for mode in Permit::ALL {
                if pick(ui, mode == now, mode.label(), mode.about(chat.agent)) {
                    choose(todo, chat, |c| c.mode = mode);
                    ui.close();
                }
            }
            muted(ui, "It holds from the next message on.");
        });
    }

    /// The models of an agent: what to call each by, and its name.
    fn models(&self, agent: Agent) -> Vec<(String, String)> {
        match agent {
            Agent::ClaudeCode => CLAUDE.map(|(id, name)| (id.into(), name.into())).into(),
            Agent::Opencode => self
                .offers
                .get(&agent)
                .map(|o| o.models.clone())
                .unwrap_or_default(),
        }
    }

    fn model_menu(&mut self, ui: &mut Ui, chat: &Chat, todo: &mut Vec<Action>) {
        let models = self.models(chat.agent);
        let now = &chat.choice;
        let named = |id: &str| {
            let known = models.iter().find(|(i, _)| i == id);
            known.map_or_else(|| id.to_string(), |(_, name)| name.clone())
        };
        let mut text = match (now.model.is_empty(), chat.model.is_empty()) {
            (false, _) => named(&now.model),
            (true, false) => named(&chat.model),
            (true, true) => "Default model".into(),
        };
        if !now.effort.is_empty() {
            text.push_str(&format!(" · {}", now.effort));
        }
        let button = small_btn(ui, &format!("{} ▾", one_line(&text, 26)))
            .on_hover_text("The model, and how much it thinks");
        let shown = Popup::menu(&button)
            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_width(320.0);
                if models.len() > 8 {
                    let field = ui.add(
                        TextEdit::singleline(&mut self.models)
                            .hint_text("Find a model")
                            .desired_width(f32::INFINITY),
                    );
                    if button.clicked() {
                        field.request_focus();
                    }
                }
                let words = self.models.to_lowercase();
                ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                    if words.is_empty()
                        && pick(ui, now.model.is_empty(), "Default", "As it is set up")
                    {
                        choose(todo, chat, |c| c.model.clear());
                    }
                    for (id, name) in &models {
                        let whole = format!("{name} {id}").to_lowercase();
                        if words.split_whitespace().all(|w| whole.contains(w))
                            && pick(ui, *id == now.model, name, id)
                        {
                            choose(todo, chat, |c| c.model.clone_from(id));
                        }
                    }
                    if models.is_empty() {
                        muted(ui, "Its models are listed here once it was started.");
                    }
                });
                let efforts: Vec<String> = match chat.agent {
                    Agent::ClaudeCode => EFFORTS.map(str::to_string).into(),
                    Agent::Opencode => self
                        .offers
                        .get(&chat.agent)
                        .map(|o| o.efforts.clone())
                        .unwrap_or_default(),
                };
                if efforts.is_empty() {
                    return;
                }
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    muted(ui, "Effort");
                    let on = now.effort.is_empty();
                    if ui.selectable_label(on, "default").clicked() {
                        choose(todo, chat, |c| c.effort.clear());
                    }
                    for effort in &efforts {
                        if ui.selectable_label(now.effort == *effort, effort).clicked() {
                            choose(todo, chat, |c| c.effort.clone_from(effort));
                        }
                    }
                });
            });
        if shown.is_none() {
            self.models.clear();
        }
    }

    /// How full the context is, and what the chat cost.
    fn foot(&self, ui: &mut Ui, chat: &Chat, todo: &mut Vec<Action>) {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let mono = |text: String| {
                RichText::new(text)
                    .font(theme::mono(11.0))
                    .color(theme::MUTED)
            };
            if chat.window > 0 {
                let share = (chat.tokens as f32 / chat.window as f32).clamp(0.0, 1.0);
                let color = if share > 0.8 {
                    theme::RED
                } else if share > 0.6 {
                    theme::AMBER
                } else {
                    theme::BLUE
                };
                ui.label(mono("context".into()));
                let (bar, _) = ui.allocate_exact_size(vec2(64.0, 4.0), Sense::hover());
                ui.painter().rect_filled(bar, 2.0, theme::TRACK);
                let mut used = bar;
                used.set_width(bar.width() * share);
                ui.painter().rect_filled(used, 2.0, color);
                ui.label(mono(format!("{:.0}%", share * 100.0)))
                    .on_hover_text(format!(
                        "{} of {} tokens",
                        tokens(chat.tokens),
                        tokens(chat.window)
                    ));
            }
            if chat.cost > 0.0 {
                ui.label(mono(format!("${:.2}", chat.cost)))
                    .on_hover_text("What the chat cost, as the agent counts it");
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let can = chat.agent == Agent::ClaudeCode
                    && chat.session.is_some()
                    && chat.status == Status::Idle;
                if can
                    && link(ui, "/compact", theme::BLUE)
                        .on_hover_text("Summarise the conversation so far to free the context")
                        .clicked()
                {
                    let message = Message {
                        text: "/compact".into(),
                        ..Message::default()
                    };
                    todo.push(Action::Chat(Do::Send {
                        chat: chat.id,
                        message,
                    }));
                }
            });
        });
    }
}

fn choose(todo: &mut Vec<Action>, chat: &Chat, how: impl FnOnce(&mut Choice)) {
    let mut choice = chat.choice.clone();
    how(&mut choice);
    todo.push(Action::Chat(Do::Choose {
        chat: chat.id,
        choice,
    }));
}

/// A row of a menu: what it is, and what that means under it.
fn pick(ui: &mut Ui, on: bool, name: &str, about: &str) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 38.0), Sense::click());
    let fill = if on {
        theme::AMBER_BG
    } else if resp.hovered() {
        theme::ROW_HOVER
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, 6.0, fill);
    crate::board::pieces::child(ui, rect.shrink2(vec2(8.0, 3.0)), |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        let color = if on { theme::AMBER } else { theme::TEXT };
        crate::app::line(ui, RichText::new(name).size(12.5).color(color));
        crate::app::line(ui, RichText::new(about).size(11.0).color(theme::MUTED));
    });
    let name = name.to_string();
    resp.widget_info(move || egui::WidgetInfo::selected(egui::Role::Button, true, on, &name));
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}
