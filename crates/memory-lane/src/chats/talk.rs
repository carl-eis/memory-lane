//! What was said in a chat, as Asset Studio draws it.

use std::time::Duration;

use eframe::egui::{
    self, Align, Color32, CursorIcon, Frame, Label, Layout, Margin, Rect, RichText, ScrollArea,
    Sense, Stroke, TextEdit, Ui, pos2, vec2,
};
use memory_core::chats::{Chat, Decision, Do, Item, Question, Reply, Status, one_line, tool_label};
use memory_core::memory::now;

use super::{Env, Panel, Pick, files};
use crate::app::Action;
use crate::board::pictures::Picture;
use crate::markdown;
use crate::theme;
use crate::widgets::chip;

/// Lines this close to the end are always drawn: they change.
const FRESH: usize = 4;

/// A box around something that was said.
fn bubble<R>(
    ui: &mut Ui,
    fill: Color32,
    border: Color32,
    add: impl FnOnce(&mut Ui) -> R,
) -> egui::InnerResponse<R> {
    Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(8)
        .inner_margin(Margin::symmetric(10, 7))
        .show(ui, add)
}

fn primary(text: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(text).strong().color(theme::ON_BLUE)).fill(theme::BLUE)
}

impl Panel {
    pub(super) fn conversation(
        &mut self,
        ui: &mut Ui,
        env: &Env<'_>,
        chat: &Chat,
        todo: &mut Vec<Action>,
    ) {
        ScrollArea::vertical()
            .auto_shrink(false)
            .stick_to_bottom(true)
            .id_salt(("chat", chat.id))
            .show(ui, |ui| {
                ui.set_width(ui.available_width() - 8.0);
                ui.spacing_mut().item_spacing.y = 8.0;
                if chat.blank() {
                    self.who(ui, env, chat, todo);
                }
                // Taken out while it is drawn, and put back.
                let Some(items) = self.said.remove(&chat.id) else {
                    if !chat.blank() {
                        ui.spinner();
                    }
                    return;
                };
                self.lines(ui, env, chat, &items, todo);
                self.said.insert(chat.id, items);
                if let Some(since) = chat.since {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        let what = if chat.status == Status::NeedsYou {
                            "Waiting for you"
                        } else {
                            "Working"
                        };
                        let text = format!("{what} · {}", span(now() - since));
                        ui.label(RichText::new(text).size(12.0).color(theme::MUTED));
                    });
                    ui.ctx().request_repaint_after(Duration::from_millis(500));
                }
            });
    }

    fn lines(
        &mut self,
        ui: &mut Ui,
        env: &Env<'_>,
        chat: &Chat,
        items: &[Item],
        todo: &mut Vec<Action>,
    ) {
        let width = ui.available_width();
        if (self.heights.width - width).abs() > 0.5 {
            self.heights.width = width;
            self.heights.of.clear();
        }
        let mut at = 0;
        while at < items.len() {
            let run = items[at..]
                .iter()
                .take_while(|item| matches!(item, Item::Tool { .. }))
                .count();
            let next = at + run.max(1);
            // A long conversation is drawn only where it is seen.
            if next + FRESH < items.len()
                && let Some(height) = self.heights.of.get(&at)
            {
                let place = Rect::from_min_size(ui.cursor().min, vec2(width, *height));
                if !ui.clip_rect().expand(200.0).intersects(place) {
                    ui.allocate_space(place.size());
                    at = next;
                    continue;
                }
            }
            let drawn = ui.push_id((chat.id, at), |ui| {
                ui.set_width(width);
                if run >= 2 {
                    self.tools(ui, chat.id, at, &items[at..next]);
                } else {
                    self.line(ui, env, chat, &items[at], todo);
                }
            });
            self.heights.of.insert(at, drawn.response.rect.height());
            at = next;
        }
    }

    /// A run of tool calls: one line that unfolds.
    fn tools(&mut self, ui: &mut Ui, chat: i64, at: usize, run: &[Item]) {
        let open = self.unfolded.contains(&(chat, at));
        if tool_run(ui, run, open) {
            if open {
                self.unfolded.remove(&(chat, at));
            } else {
                self.unfolded.insert((chat, at));
            }
        }
        if open {
            ui.indent("tools", |ui| {
                for item in run {
                    tool_row(ui, item);
                }
            });
        }
    }

    fn line(
        &mut self,
        ui: &mut Ui,
        env: &Env<'_>,
        chat: &Chat,
        item: &Item,
        todo: &mut Vec<Action>,
    ) {
        let width = ui.available_width();
        match item {
            Item::User { text, with, images } => {
                let files = files(env.db, chat.id, images);
                // The bubble sits at the right; inside it the words go down from the left.
                let said = ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                    bubble(ui, theme::ROW_SELECTED, theme::BORDER_HI, |ui| {
                        ui.set_max_width(width * 0.85 - 22.0);
                        ui.with_layout(Layout::top_down(Align::Min), |ui| {
                            if !with.is_empty() {
                                ui.horizontal_wrapped(|ui| {
                                    for one in with {
                                        let label = one_line(&one.label, 34);
                                        chip(ui, &label, theme::AMBER, theme::AMBER_BG)
                                            .on_hover_text(&one.text);
                                    }
                                });
                            }
                            if !files.is_empty() {
                                ui.horizontal_wrapped(|ui| {
                                    for n in 0..files.len() {
                                        self.image(ui, &files, n, vec2(120.0, 80.0));
                                    }
                                });
                            }
                            if !text.is_empty() {
                                ui.add(Label::new(RichText::new(text).color(theme::TEXT)).wrap());
                            }
                        });
                    })
                });
                copy_menu(&said.inner.response, text);
            }
            Item::Text { text } => {
                let said = ui.scope(|ui| markdown::show(ui, &mut self.cache, text, 13.0));
                copy_menu(&said.response, text);
            }
            Item::Tool { .. } => tool_row(ui, item),
            Item::Approve {
                ask,
                tool,
                detail,
                plan,
                open,
                allowed,
            } => {
                let (fill, border) = if *open {
                    (theme::BLUE_BG, theme::BLUE)
                } else {
                    (theme::CARD, theme::BORDER_HI)
                };
                bubble(ui, fill, border, |ui| {
                    ui.set_width(width - 22.0);
                    let who = chat.agent.label();
                    let line = if *plan {
                        format!("{who} has a plan")
                    } else {
                        format!("{who} wants to use {}", tool_label(tool))
                    };
                    ui.label(RichText::new(line).size(12.0).color(theme::TEXT_DIM));
                    // Long, it scrolls and is not cut: all of it is what is allowed.
                    ScrollArea::vertical()
                        .id_salt("detail")
                        .max_height(if *plan { 420.0 } else { 220.0 })
                        .show(ui, |ui| {
                            if *plan {
                                markdown::show(ui, &mut self.cache, detail, 13.0);
                            } else {
                                let text = RichText::new(detail).font(theme::mono(12.0));
                                ui.add(Label::new(text.color(theme::TEXT)).wrap());
                            }
                        });
                    if !*open {
                        let (word, color) = match allowed {
                            Some(true) => ("Allowed", theme::GREEN),
                            Some(false) => ("Denied", theme::RED),
                            None => ("Not answered", theme::MUTED),
                        };
                        ui.label(RichText::new(word).size(12.0).color(color));
                        return;
                    }
                    ui.horizontal_wrapped(|ui| {
                        let mut answer = |decision| {
                            todo.push(Action::Chat(Do::Answer {
                                chat: chat.id,
                                ask: ask.clone(),
                                decision,
                            }));
                        };
                        let yes = if *plan { "Go ahead" } else { "Allow once" };
                        if ui.add(primary(yes)).clicked() {
                            answer(Decision::Allow);
                        }
                        if !*plan
                            && ui
                                .button("Always in this chat")
                                .on_hover_text(format!(
                                    "Allow {} without asking, whatever it is used for, until \
                                     the background service ends",
                                    tool_label(tool)
                                ))
                                .clicked()
                        {
                            answer(Decision::Always);
                        }
                        let no = if *plan { "Keep planning" } else { "Deny" };
                        if ui.button(no).clicked() {
                            answer(Decision::Deny);
                        }
                    });
                });
            }
            Item::Questions {
                ask,
                questions,
                open,
                answers,
            } => {
                let picks = self.picks.entry((chat.id, ask.clone())).or_default();
                picks.resize_with(questions.len(), Pick::default);
                let card = Card {
                    who: chat.agent.label(),
                    questions,
                    open: *open,
                    answers: answers.as_deref(),
                };
                if let Some(decision) = card.ui(ui, picks) {
                    todo.push(Action::Chat(Do::Answer {
                        chat: chat.id,
                        ask: ask.clone(),
                        decision,
                    }));
                }
            }
            Item::Note { text } => {
                ui.add(Label::new(RichText::new(text).size(12.0).color(theme::MUTED)).wrap());
            }
        }
    }

    /// A small copy of an image, which opens it.
    pub(super) fn image(
        &mut self,
        ui: &mut Ui,
        files: &[(std::path::PathBuf, String)],
        n: usize,
        size: egui::Vec2,
    ) {
        let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
        self.thumbs.paint(ui, &files[n].0, rect, 6.0);
        ui.painter().rect_stroke(
            rect,
            6.0,
            Stroke::new(1.0, theme::BORDER_HI),
            egui::StrokeKind::Inside,
        );
        let name = files[n].1.clone();
        resp.widget_info(move || {
            egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Image {name}"))
        });
        if resp
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(&files[n].1)
            .clicked()
        {
            self.picture = Some(Picture::open(files.to_vec(), n, ui.ctx()));
        }
    }
}

/// `45 s`, `12 min`.
fn span(seconds: i64) -> String {
    match seconds.max(0) {
        s @ 0..=99 => format!("{s} s"),
        s => format!("{} min", s / 60),
    }
}

/// An agent's questions: each with its choices and "Other", then Send. Once answered, the
/// card keeps the questions with what was answered.
struct Card<'a> {
    who: &'a str,
    questions: &'a [Question],
    open: bool,
    answers: Option<&'a [Reply]>,
}

impl Card<'_> {
    fn ui(&self, ui: &mut Ui, picks: &mut [Pick]) -> Option<Decision> {
        let (fill, border) = if self.open {
            (theme::BLUE_BG, theme::BLUE)
        } else {
            (theme::CARD, theme::BORDER_HI)
        };
        let width = ui.available_width();
        let several = self.questions.len() != 1;
        let mut decision = None;
        bubble(ui, fill, border, |ui| {
            ui.set_width(width - 22.0);
            ui.spacing_mut().item_spacing.y = 5.0;
            let what = if several {
                "has questions"
            } else {
                "has a question"
            };
            let line = format!("{} {what}", self.who);
            ui.label(RichText::new(line).size(12.0).color(theme::TEXT_DIM));
            for (at, question) in self.questions.iter().enumerate() {
                ui.push_id(at, |ui| self.question(ui, at, question, &mut picks[at]));
            }
            if !self.open {
                return;
            }
            ui.add_space(3.0);
            let ready: Option<Vec<Reply>> = self
                .questions
                .iter()
                .zip(picks.iter())
                .map(|(question, pick)| pick.reply(question))
                .collect();
            ui.horizontal_wrapped(|ui| {
                let text = if several {
                    "Send answers"
                } else {
                    "Send answer"
                };
                if ui
                    .add_enabled(ready.is_some(), primary(text))
                    .on_disabled_hover_text("Pick or type an answer to each question")
                    .clicked()
                {
                    decision = ready.map(Decision::Answers);
                }
                if ui
                    .button("Skip")
                    .on_hover_text(format!("{} goes on without an answer", self.who))
                    .clicked()
                {
                    decision = Some(Decision::Deny);
                }
            });
        });
        decision
    }

    fn question(&self, ui: &mut Ui, at: usize, question: &Question, pick: &mut Pick) {
        if at > 0 {
            ui.add_space(4.0);
        }
        if !question.header.is_empty() {
            let text = RichText::new(question.header.to_uppercase());
            ui.label(text.font(theme::strong(10.5)).color(theme::BLUE));
        }
        let text = RichText::new(&question.text).font(theme::strong(13.5));
        ui.add(Label::new(text.color(theme::TEXT)).wrap());
        if !self.open {
            let (text, color) = match self.answers.and_then(|a| a.get(at)) {
                Some(answer) => (answer.text(), theme::GREEN),
                None => ("Not answered".into(), theme::MUTED),
            };
            ui.add(Label::new(RichText::new(text).size(13.0).color(color)).wrap());
            return;
        }
        if question.multi {
            let text = RichText::new("Pick any that apply");
            ui.label(text.size(11.5).color(theme::MUTED));
        }
        for (n, (label, about)) in question.options.iter().enumerate() {
            let on = pick.chosen.contains(&n);
            if choice_row(ui, question.multi, on, label, about).clicked() {
                pick.toggle(n, question.multi);
            }
        }
        let mut focus = false;
        let free = question.options.is_empty();
        if !free
            && choice_row(
                ui,
                question.multi,
                pick.other,
                "Other…",
                "Answer in your own words",
            )
            .clicked()
        {
            pick.toggle_other(question.multi);
            focus = pick.other;
        }
        if free || pick.other {
            let typed = ui.add(
                TextEdit::multiline(&mut pick.typed)
                    .hint_text("Your answer")
                    .desired_rows(1)
                    .desired_width(f32::INFINITY),
            );
            // After it is drawn: it gives up the keys on a click elsewhere, and the one that
            // picked "Other" is that.
            if focus {
                typed.request_focus();
            }
        }
    }
}

/// One choice of a question: a round mark (one of them) or a square one (any of them), the
/// label, and what it means under it. The whole row is the button.
fn choice_row(ui: &mut Ui, multi: bool, on: bool, label: &str, about: &str) -> egui::Response {
    let (fill, border) = if on {
        (theme::ROW_SELECTED, theme::BLUE)
    } else {
        (theme::CARD, theme::BORDER_HI)
    };
    let width = ui.available_width();
    let row = Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(6)
        .inner_margin(Margin::symmetric(8, 5))
        .show(ui, |ui| {
            ui.set_width(width - 18.0);
            ui.horizontal_top(|ui| {
                let (mark, _) = ui.allocate_exact_size(vec2(14.0, 18.0), Sense::hover());
                let (center, color) = (mark.center(), if on { theme::BLUE } else { theme::LABEL });
                let line = Stroke::new(1.2, color);
                let painter = ui.painter();
                if multi {
                    let square = Rect::from_center_size(center, vec2(11.0, 11.0));
                    painter.rect_stroke(square, 2, line, egui::StrokeKind::Inside);
                    if on {
                        painter.rect_filled(square.shrink(2.5), 1, color);
                    }
                } else {
                    painter.circle_stroke(center, 5.5, line);
                    if on {
                        painter.circle_filled(center, 3.0, color);
                    }
                }
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    let words = |text: &str, size: f32, color: Color32| {
                        Label::new(RichText::new(text).size(size).color(color))
                            .selectable(false)
                            .wrap()
                    };
                    ui.add(words(label, 13.0, theme::TEXT));
                    if !about.is_empty() {
                        ui.add(words(about, 12.0, theme::MUTED));
                    }
                });
            });
        })
        .response;
    let resp = row
        .interact(Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    let name = format!("Choose {label}");
    resp.widget_info(move || egui::WidgetInfo::selected(egui::Role::Button, true, on, &name));
    resp
}

/// A message's right-click menu: the whole of it goes to the clipboard, as it was written. A
/// part of it is selected with the mouse and copied with Ctrl+C.
fn copy_menu(said: &egui::Response, text: &str) {
    said.container_context_menu(|ui| {
        if ui.button("Copy message").clicked() {
            ui.ctx().copy_text(text.to_owned());
            ui.close();
        }
    });
}

/// The mark and colour of a tool call's state.
fn mark(done: Option<bool>) -> (&'static str, Color32) {
    match done {
        None => ("…", theme::MUTED),
        Some(true) => ("✓", theme::GREEN),
        Some(false) => ("✕", theme::RED),
    }
}

/// One tool call on a line: its state, its name and what it was given.
fn tool_row(ui: &mut Ui, item: &Item) {
    let Item::Tool {
        name, detail, done, ..
    } = item
    else {
        return;
    };
    let width = ui.available_width();
    bubble(ui, theme::PANEL, theme::BORDER, |ui| {
        ui.set_width(width - 22.0);
        ui.horizontal(|ui| {
            let (m, color) = mark(*done);
            ui.label(RichText::new(m).color(color));
            let mono = |text: &str| RichText::new(text).font(theme::mono(12.0));
            ui.label(mono(&tool_label(name)).color(theme::TEXT_DIM));
            ui.add(Label::new(mono(detail).color(theme::MUTED)).truncate())
                .on_hover_text(detail.as_str());
        });
    });
}

/// A folded run of tool calls: how many, their names, and whether all went well. Returns
/// whether it was clicked.
fn tool_run(ui: &mut Ui, run: &[Item], open: bool) -> bool {
    let mut names: Vec<String> = Vec::new();
    let mut state = Some(true);
    for item in run {
        if let Item::Tool { name, done, .. } = item {
            let label = tool_label(name);
            let short = label.rsplit(" · ").next().unwrap_or_default().to_string();
            if !names.contains(&short) {
                names.push(short);
            }
            state = match (state, done) {
                (Some(false), _) | (_, Some(false)) => Some(false),
                (None, _) | (_, None) => None,
                _ => Some(true),
            };
        }
    }
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::click());
    let fill = if resp.hovered() {
        theme::ROW_HOVER
    } else {
        theme::PANEL
    };
    let p = ui.painter().with_clip_rect(r.intersect(ui.clip_rect()));
    p.rect(
        r,
        6.0,
        fill,
        Stroke::new(1.0, theme::BORDER),
        egui::StrokeKind::Inside,
    );
    let (m, color) = mark(state);
    let count = format!("{} tools", run.len());
    let mut x = r.left() + 10.0;
    for (text, font, color, gap) in [
        (
            if open { "▾" } else { "▸" },
            theme::body(12.0),
            theme::MUTED,
            8.0,
        ),
        (m, theme::body(13.0), color, 8.0),
        (&count, theme::mono(12.0), theme::TEXT_DIM, 10.0),
        (&names.join(" · "), theme::mono(12.0), theme::MUTED, 0.0),
    ] {
        let drawn = p.text(
            pos2(x, r.center().y),
            egui::Align2::LEFT_CENTER,
            text,
            font,
            color,
        );
        x = drawn.right() + gap;
    }
    resp.widget_info(move || egui::WidgetInfo::selected(egui::Role::Button, true, open, &count));
    resp.on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(if open {
            "Fold the tool calls"
        } else {
            "Show each tool call"
        })
        .clicked()
}
