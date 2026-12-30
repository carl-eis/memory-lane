//! The window of one task: its description, checklist, images and comments, and at the right
//! what it is about, its memories and its branch.

use std::path::PathBuf;

use eframe::egui::{
    self, Align, Color32, CursorIcon, Key, Layout, Popup, PopupCloseBehavior, RichText, ScrollArea,
    Sense, Stroke, TextEdit, Ui, vec2,
};
use memory_core::tasks::{Comment, Event, Image, Priority, Task, YOU, now};

use super::pictures::is_image;
use super::pieces::*;
use super::{
    Action, Board, Env, Found, Picture, Query, Source, State, Step, Thing, act, canon, change,
    pick_day,
};
use crate::{markdown, theme};

const SIDE_W: f32 = 320.0;

/// A field that is done with Enter. `Some` once, with what was typed.
fn entered(ui: &mut Ui, text: &mut String, hint: &str) -> Option<String> {
    let field = ui.add(
        TextEdit::singleline(text)
            .hint_text(hint)
            .desired_width(f32::INFINITY),
    );
    if field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) && !text.trim().is_empty() {
        field.request_focus();
        return Some(std::mem::take(text).trim().to_string());
    }
    None
}

impl Board {
    pub(super) fn window(
        &mut self,
        ctx: &egui::Context,
        env: &Env<'_>,
        task: &Task,
        todo: &mut Vec<Action>,
    ) {
        self.images_given(ctx, task.id);
        let screen = ctx.content_rect();
        let size = vec2(
            (screen.width() - 40.0).clamp(560.0, 1120.0),
            (screen.height() - 40.0).clamp(380.0, 800.0),
        );
        let side_w = SIDE_W.min(size.x * 0.36);
        let frame = egui::Frame::new()
            .fill(WINDOW_BG)
            .stroke(Stroke::new(1.0, theme::BUTTON_BORDER))
            .corner_radius(12);
        let modal = egui::Modal::new(egui::Id::unique("task"))
            .backdrop_color(Color32::from_rgba_unmultiplied(5, 6, 8, 184))
            .frame(frame)
            .show(ctx, |ui| {
                let (full, _) = ui.allocate_exact_size(size, Sense::hover());
                let (head, rest) = full.split_top_bottom_at_y(full.top() + 92.0);
                let (main, side) = rest.split_left_right_at_x(rest.right() - side_w);
                let round = egui::CornerRadius {
                    nw: 0,
                    ne: 0,
                    sw: 0,
                    se: 11,
                };
                ui.painter().rect_filled(side, round, SIDE_BG);
                hline(ui, head.bottom() - 0.5, head.x_range(), theme::BORDER);
                ui.painter()
                    .vline(side.left(), side.y_range(), Stroke::new(1.0, theme::BORDER));
                let close = child(ui, head.shrink2(vec2(18.0, 0.0)), |ui| {
                    self.head(ui, task, todo)
                });
                child(ui, main.shrink2(vec2(20.0, 0.0)), |ui| {
                    ScrollArea::vertical()
                        .id_salt("task_main")
                        .auto_shrink(false)
                        .show(ui, |ui| {
                            // The scroll bar has the right edge.
                            ui.set_max_width(ui.available_width() - 12.0);
                            ui.add_space(16.0);
                            self.main(ui, env, task, todo);
                            ui.add_space(18.0);
                        });
                });
                child(ui, side.shrink2(vec2(1.0, 0.0)), |ui| {
                    ScrollArea::vertical()
                        .id_salt("task_side")
                        .auto_shrink(false)
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            self.side(ui, env, task, todo);
                        });
                });
                close
            });
        // Escape and a click beside it do not throw away what is being written.
        if modal.inner || (modal.should_close() && !self.detail.writing()) {
            act(todo, |memory, board| {
                board.close(memory);
                Ok(())
            });
        }
        if self.detail.picture.as_mut().is_some_and(|p| p.ui(ctx)) {
            self.detail.picture = None;
        }
    }

    /// Images pasted or dropped while the window is open are the task's, or the comment's
    /// while the comment is written.
    fn images_given(&self, ctx: &egui::Context, id: i64) {
        let mut given = Vec::new();
        ctx.input_mut(|i| {
            i.events.retain(|event| match event {
                egui::Event::PasteImage(image) => {
                    given.push(Source::Pasted(image.clone()));
                    false
                }
                _ => true,
            });
            let dropped: Vec<PathBuf> = std::mem::take(&mut i.raw.dropped_files)
                .iter()
                .map(|f| f.path().to_path_buf())
                .filter(|p| is_image(p))
                .collect();
            given.extend(dropped.into_iter().map(Source::File));
        });
        if !given.is_empty() {
            self.take_images(ctx, id, self.detail.commenting, given);
        }
    }

    /// The window's top: the lane, the labels and the ways out, and under them the name.
    /// Returns whether it is to be closed.
    fn head(&mut self, ui: &mut Ui, task: &Task, todo: &mut Vec<Action>) -> bool {
        let id = task.id;
        let mut close = false;
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.add_space(14.0);
        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), 28.0),
            Layout::right_to_left(Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                close = btn(ui, "✕", false).on_hover_text("Close (Esc)").clicked();
                let archived = task.archived;
                if btn(ui, if archived { "Unarchive" } else { "Archive" }, false)
                    .on_hover_text(if archived {
                        "Put it back on the board"
                    } else {
                        "Put it away: off the board, kept under Archived"
                    })
                    .clicked()
                {
                    act(todo, move |memory, board| {
                        board.archive(memory, id, !archived)
                    });
                    close |= !archived;
                }
                if self.detail.deleting {
                    if link(ui, "Cancel", theme::MUTED).clicked() {
                        self.detail.deleting = false;
                    }
                    if link(ui, "Delete for good", theme::RED)
                        .on_hover_text(
                            "Deletes it with its images and comments. The memories about it stay.",
                        )
                        .clicked()
                    {
                        act(todo, move |memory, board| {
                            board.close(memory);
                            board.begun.remove(&id);
                            memory.db().delete_task(id)
                        });
                    }
                } else if link(ui, "Delete", theme::MUTED).clicked() {
                    self.detail.deleting = true;
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    self.head_left(ui, task, todo);
                });
            },
        );
        ui.add_space(8.0);
        let field = egui::Id::unique("task_title");
        if !ui.memory(|m| m.has_focus(field)) && self.detail.title != task.title {
            // Opened, or changed elsewhere.
            self.detail.title.clone_from(&task.title);
        }
        let title = ui.add(
            TextEdit::singleline(&mut self.detail.title)
                .id(field)
                .font(theme::strong(20.0))
                .text_color(theme::TEXT)
                .frame(egui::Frame::NONE)
                .margin(egui::Margin::ZERO)
                .desired_width(f32::INFINITY),
        );
        if title.lost_focus() {
            let typed: String = self.detail.title.trim().to_string();
            if typed.is_empty() {
                self.detail.title.clone_from(&task.title);
            } else if typed != task.title {
                change(todo, id, move |task| {
                    task.set(YOU, "title", typed, |t| &mut t.title);
                });
            }
        }
        close
    }

    fn head_left(&mut self, ui: &mut Ui, task: &Task, todo: &mut Vec<Action>) {
        let id = task.id;
        ui.spacing_mut().item_spacing.x = 8.0;
        let board = self.boards.get(&task.project);
        let here = self.lane(task).map(|l| (l.id, l.name.clone()));
        let (here, name) = here.unwrap_or_default();
        let button =
            chip(ui, &format!("{name} ▾"), None, true).on_hover_text("Move it to another lane");
        Popup::menu(&button).show(|ui| {
            for to in board.into_iter().flat_map(|b| &b.lanes) {
                if ui.selectable_label(to.id == here, &to.name).clicked() && to.id != here {
                    let to = to.id;
                    act(todo, move |memory, board| {
                        board.move_card(memory, id, to, None)
                    });
                }
            }
        });
        let mut toggle = None;
        for name in &task.labels {
            if lab(ui, name, color_of(self.label(task.project, name)), true)
                .on_hover_text("Click to take it off")
                .clicked()
            {
                toggle = Some(name.clone());
            }
        }
        let add = dashed_box(ui, vec2(52.0, 20.0), 6.0, "+ label", 11.0, false);
        Popup::menu(&add)
            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_min_width(190.0);
                ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                    for label in board.into_iter().flat_map(|b| &b.labels) {
                        let mut on = task.labels.contains(&label.name);
                        let text = RichText::new(&label.name).color(color_of(Some(label)));
                        if ui.checkbox(&mut on, text).clicked() {
                            toggle = Some(label.name.clone());
                        }
                    }
                });
                ui.separator();
                if let Some(name) = entered(ui, &mut self.detail.label, "A new label, then Enter")
                    && !task.labels.contains(&name)
                {
                    toggle = Some(name);
                }
            });
        if let Some(name) = toggle {
            let project = task.project;
            act(todo, move |memory, _| {
                let db = memory.db();
                db.change_board(project, |b| b.add_labels(std::slice::from_ref(&name)))?;
                db.change_task(id, |task| {
                    if let Some(at) = task.labels.iter().position(|l| *l == name) {
                        task.labels.remove(at);
                        task.log(YOU, format!("took off the label {name}"));
                    } else {
                        task.log(YOU, format!("added the label {name}"));
                        task.labels.push(name);
                    }
                })
                .map(|_| ())
            });
        }
        let by = match who(&task.by).0 {
            "You" => "you",
            "The command line" => "the command line",
            name => name,
        };
        let mut origin = format!("#{id} · made by {by} {}", age(task.created_at, now()));
        if task.archived {
            origin.push_str(" · archived");
        }
        ui.add(egui::Label::new(RichText::new(origin).size(11.5).color(theme::MUTED)).truncate());
    }

    fn main(&mut self, ui: &mut Ui, env: &Env<'_>, task: &Task, todo: &mut Vec<Action>) {
        let id = task.id;
        ui.spacing_mut().item_spacing.y = 8.0;
        self.description(ui, task, todo);
        ui.add_space(8.0);
        self.checklist(ui, task, todo);
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            cap(ui, "Images");
            hint(ui, "paste or drop");
        });
        if self.images(ui, env, id, &task.images, Row::Task, todo) {
            todo.push(Action::PickImages(id));
        }
        ui.add_space(8.0);
        cap(ui, "Comments and activity");
        self.activity(ui, env, task, todo);
        self.new_comment(ui, env, id, todo);
    }

    fn description(&mut self, ui: &mut Ui, task: &Task, todo: &mut Vec<Action>) {
        let id = task.id;
        let editing = self.detail.body.is_some();
        cap_row(ui, "Description", |ui| {
            if !editing && small_btn(ui, "Edit").clicked() {
                self.detail.body = Some(task.body.clone());
            }
        });
        if let Some(body) = &mut self.detail.body {
            ui.add(
                TextEdit::multiline(body)
                    .font(theme::mono(12.5))
                    .hint_text("What is to be done, in Markdown")
                    .desired_rows(8)
                    .desired_width(f32::INFINITY),
            );
            ui.horizontal(|ui| {
                if btn(ui, "Save", true).clicked() {
                    let body = self.detail.body.take().unwrap_or_default();
                    change(todo, id, move |task| {
                        task.set(YOU, "description", body, |t| &mut t.body);
                    });
                } else if btn(ui, "Cancel", false).clicked() {
                    self.detail.body = None;
                }
            });
        } else if task.body.trim().is_empty() {
            muted(ui, "No description yet.");
        } else {
            ui.push_id("description", |ui| {
                markdown::show(ui, &mut self.cache, &task.body, 13.5);
            });
        }
    }

    fn checklist(&mut self, ui: &mut Ui, task: &Task, todo: &mut Vec<Action>) {
        let id = task.id;
        let text = if task.steps.is_empty() {
            "Checklist".to_string()
        } else {
            format!("Checklist · {} of {}", task.steps_done(), task.steps.len())
        };
        cap(ui, &text);
        if !task.steps.is_empty() {
            progress_bar(ui, 4.0, task.steps_done(), task.steps.len());
        }
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            for (n, step) in task.steps.iter().enumerate() {
                self.step(ui, id, (n, task.steps.len()), step, todo);
            }
            if let Some(text) = entered(ui, &mut self.detail.step, "Add a step, then Enter") {
                change(todo, id, move |task| task.add_step(&text));
            }
        });
    }

    fn step(
        &mut self,
        ui: &mut Ui,
        id: i64,
        (n, count): (usize, usize),
        step: &Step,
        todo: &mut Vec<Action>,
    ) {
        let this = step.id;
        let with = move |todo: &mut Vec<Action>, how: Box<dyn FnOnce(&mut Step) + Send>| {
            change(todo, id, move |task| {
                if let Some(step) = task.steps.iter_mut().find(|s| s.id == this) {
                    how(step);
                }
            });
        };
        ui.horizontal(|ui| {
            let mut done = step.done;
            let box_ = ui.checkbox(&mut done, "");
            box_.widget_info(|| {
                egui::WidgetInfo::selected(egui::Role::CheckBox, true, step.done, &step.text)
            });
            if box_.clicked() {
                with(todo, Box::new(move |step| step.done = done));
            }
            if let Some((_, text)) = self
                .detail
                .editing_step
                .as_mut()
                .filter(|(edited, _)| *edited == this)
            {
                let field = ui.add(TextEdit::singleline(text).desired_width(f32::INFINITY));
                if std::mem::take(&mut self.focus) {
                    field.request_focus();
                }
                if field.lost_focus() {
                    let text = text.trim().to_string();
                    self.detail.editing_step = None;
                    if !text.is_empty() && !ui.input(|i| i.key_pressed(Key::Escape)) {
                        with(todo, Box::new(move |step| step.text = text));
                    }
                }
                return;
            }
            let mut text = RichText::new(&step.text).size(13.0).color(theme::TEXT_DIM);
            if step.done {
                text = text.color(theme::MUTED).strikethrough();
            }
            let label = ui
                .add(
                    egui::Label::new(text)
                        .wrap()
                        .selectable(false)
                        .sense(Sense::click()),
                )
                .on_hover_cursor(CursorIcon::Text)
                .on_hover_text("Click to change it, right-click for more");
            if label.clicked() {
                self.detail.editing_step = Some((this, step.text.clone()));
                self.focus = true;
            }
            label.context_menu(|ui| {
                for (text, possible, to) in [
                    ("Move up", n > 0, n.wrapping_sub(1)),
                    ("Move down", n + 1 < count, n + 1),
                ] {
                    if ui.add_enabled(possible, egui::Button::new(text)).clicked() {
                        change(todo, id, move |task| {
                            let at = task.steps.iter().position(|s| s.id == this);
                            if let Some(at) = at.filter(|_| to < task.steps.len()) {
                                task.steps.swap(at, to);
                            }
                        });
                        ui.close();
                    }
                }
                if ui
                    .button(RichText::new("Remove").color(theme::RED))
                    .clicked()
                {
                    change(todo, id, move |task| task.steps.retain(|s| s.id != this));
                    ui.close();
                }
            });
        });
    }

    /// A row of images as small copies. A click shows one large. With [`Row::Task`] a
    /// "+ Image" ends it: whether it was clicked is returned.
    fn images(
        &mut self,
        ui: &mut Ui,
        env: &Env<'_>,
        id: i64,
        images: &[Image],
        row: Row,
        todo: &mut Vec<Action>,
    ) -> bool {
        let folder = env.memory.db().task_images(id);
        let mut clicked = false;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            for (at, image) in images.iter().enumerate() {
                let (r, resp) = ui.allocate_exact_size(vec2(120.0, 80.0), Sense::click());
                self.thumbs.paint(ui, &folder.join(&image.file), r, 6.0);
                let border = if resp.hovered() {
                    HOT_BORDER
                } else {
                    theme::BORDER_HI
                };
                ui.painter().rect_stroke(
                    r,
                    6.0,
                    Stroke::new(1.0, border),
                    egui::StrokeKind::Inside,
                );
                resp.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::Button, true, &image.name)
                });
                let resp = resp
                    .on_hover_text(format!("{}\nRight-click to remove it", image.name))
                    .on_hover_cursor(CursorIcon::PointingHand);
                if resp.clicked() {
                    let all = images
                        .iter()
                        .map(|i| (folder.join(&i.file), i.name.clone()))
                        .collect();
                    self.detail.picture = Some(Picture::open(all, at, ui.ctx()));
                }
                resp.context_menu(|ui| {
                    if ui.button("Remove the image").clicked() {
                        let image = image.clone();
                        act(todo, move |memory, board| {
                            memory.db().change_task(id, |task| match row {
                                Row::Task => {
                                    task.images.retain(|i| i.file != image.file);
                                    task.log(YOU, format!("removed the image {}", image.name));
                                }
                                Row::Comment(comment) => {
                                    for c in &mut task.comments {
                                        if c.id == comment {
                                            c.images.retain(|i| i.file != image.file);
                                        }
                                    }
                                }
                                Row::New => {}
                            })?;
                            board.detail.comment_images.retain(|i| i.file != image.file);
                            memory.db().drop_image(id, &image);
                            Ok(())
                        });
                        ui.close();
                    }
                });
            }
            if row == Row::Task {
                clicked = dashed_box(ui, vec2(80.0, 80.0), 6.0, "+ Image", 12.0, false)
                    .on_hover_text("Pick image files. Ctrl+V adds the clipboard's image.")
                    .clicked();
            }
        });
        clicked
    }

    /// The comments and what happened, in the order it happened.
    fn activity(&mut self, ui: &mut Ui, env: &Env<'_>, task: &Task, todo: &mut Vec<Action>) {
        enum Entry<'a> {
            Said(&'a Comment),
            Done(&'a Event),
        }
        let mut entries: Vec<(i64, Entry<'_>)> = task
            .events
            .iter()
            .map(|e| (e.at, Entry::Done(e)))
            .chain(task.comments.iter().map(|c| (c.at, Entry::Said(c))))
            .collect();
        entries.sort_by_key(|(at, _)| *at);
        let now = now();
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 10.0;
            for (_, entry) in &entries {
                match entry {
                    Entry::Done(event) => {
                        let (by, color) = who(&event.by);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            ui.add_space(4.0);
                            let agent = color == theme::AMBER;
                            dot(ui, if agent { theme::AMBER } else { theme::FAINT });
                            muted(ui, format!("{by} {}", event.text));
                            hint(ui, age(event.at, now));
                        });
                    }
                    Entry::Said(comment) => self.comment(ui, env, task.id, comment, now, todo),
                }
            }
        });
    }

    fn comment(
        &mut self,
        ui: &mut Ui,
        env: &Env<'_>,
        id: i64,
        comment: &Comment,
        now: i64,
        todo: &mut Vec<Action>,
    ) {
        let this = comment.id;
        let (fill, border) = if who(&comment.by).1 != theme::AMBER {
            (theme::CARD, CARD_BORDER)
        } else {
            (AGENT_BG, AGENT_BORDER)
        };
        egui::Frame::new()
            .fill(fill)
            .stroke(Stroke::new(1.0, border))
            .corner_radius(8)
            .inner_margin(egui::Margin::symmetric(12, 10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 6.0;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let (by, color) = who(&comment.by);
                    let name = ui.label(RichText::new(by).font(theme::strong(12.0)).color(color));
                    if let Some(session) = &comment.session {
                        name.on_hover_text(format!("Session {session}"));
                    }
                    let edited = if comment.edited { " · edited" } else { "" };
                    hint(ui, format!("{}{edited}", age(comment.at, now)));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let menu = ui
                            .add(
                                egui::Button::new(RichText::new("···").size(12.0).color(HINT))
                                    .frame_when_inactive(false),
                            )
                            .on_hover_text("Edit or delete");
                        Popup::menu(&menu).show(|ui| {
                            if ui.button("Edit").clicked() {
                                self.detail.editing = Some((this, comment.body.clone()));
                                ui.close();
                            }
                            if ui
                                .button(RichText::new("Delete").color(theme::RED))
                                .clicked()
                            {
                                act(todo, move |memory, _| {
                                    let mut gone = Vec::new();
                                    memory.db().change_task(id, |task| {
                                        let at = task.comments.iter().position(|c| c.id == this);
                                        if let Some(at) = at {
                                            gone = task.comments.remove(at).images;
                                            task.log(YOU, "deleted a comment");
                                        }
                                    })?;
                                    for image in &gone {
                                        memory.db().drop_image(id, image);
                                    }
                                    Ok(())
                                });
                                ui.close();
                            }
                        });
                    });
                });
                if let Some((_, body)) = self.detail.editing.as_mut().filter(|(c, _)| *c == this) {
                    ui.add(
                        TextEdit::multiline(body)
                            .desired_rows(3)
                            .desired_width(f32::INFINITY),
                    );
                    let body = body.trim().to_string();
                    ui.horizontal(|ui| {
                        if btn(ui, "Save", true).clicked() {
                            self.detail.editing = None;
                            change(todo, id, move |task| {
                                let found = task.comments.iter_mut().find(|c| c.id == this);
                                if let Some(comment) = found.filter(|c| c.body != body) {
                                    comment.body = body;
                                    comment.edited = true;
                                }
                            });
                        } else if btn(ui, "Cancel", false).clicked() {
                            self.detail.editing = None;
                        }
                    });
                } else {
                    ui.push_id(("comment", this), |ui| {
                        markdown::show(ui, &mut self.cache, &comment.body, 13.0);
                    });
                }
                if !comment.images.is_empty() {
                    self.images(ui, env, id, &comment.images, Row::Comment(this), todo);
                }
            });
    }

    fn new_comment(&mut self, ui: &mut Ui, env: &Env<'_>, id: i64, todo: &mut Vec<Action>) {
        egui::Frame::new()
            .fill(theme::BG)
            .stroke(Stroke::new(1.0, theme::BORDER_HI))
            .corner_radius(8)
            .inner_margin(egui::Margin::symmetric(12, 10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 8.0;
                let field = ui.add(
                    TextEdit::multiline(&mut self.detail.comment)
                        .hint_text("Comment in Markdown. Paste images here.")
                        .frame(egui::Frame::NONE)
                        .margin(egui::Margin::ZERO)
                        .desired_rows(2)
                        .desired_width(f32::INFINITY),
                );
                self.detail.commenting = field.has_focus();
                if !self.detail.comment_images.is_empty() {
                    let images = self.detail.comment_images.clone();
                    self.images(ui, env, id, &images, Row::New, todo);
                }
                let mut post = field.has_focus()
                    && ui.input(|i| i.modifiers.command && i.key_pressed(Key::Enter));
                let ready = !self.detail.comment.trim().is_empty()
                    || !self.detail.comment_images.is_empty();
                ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                    post |= ui
                        .add_enabled_ui(ready, |ui| btn(ui, "Comment", false))
                        .inner
                        .on_hover_text("Ctrl+Enter posts it too")
                        .clicked();
                });
                if post && ready {
                    let body = std::mem::take(&mut self.detail.comment);
                    let images = std::mem::take(&mut self.detail.comment_images);
                    change(todo, id, move |task| {
                        task.comment(YOU, &body, None).images = images;
                    });
                }
            });
    }

    /// The right column.
    fn side(&mut self, ui: &mut Ui, env: &Env<'_>, task: &Task, todo: &mut Vec<Action>) {
        let id = task.id;
        side_section(ui, true, |ui| Self::work(ui, env, task, todo));
        side_section(ui, false, |ui| self.plan(ui, env, task, todo));
        side_section(ui, false, |ui| self.about(ui, env, task, todo));
        side_section(ui, false, |ui| self.memories(ui, task, todo));
        side_section(ui, false, |ui| {
            cap(ui, "Branch");
            let set = |todo: &mut Vec<Action>, name: &str| {
                let name = Some(name.trim().to_string()).filter(|b| !b.is_empty());
                change(todo, id, move |task| {
                    task.set(YOU, "branch", name, |t| &mut t.branch);
                });
            };
            if let Some(typed) = &mut self.detail.branch {
                let field = ui.add(
                    TextEdit::singleline(typed)
                        .font(theme::mono(12.0))
                        .hint_text("A branch's name, then Enter")
                        .desired_width(f32::INFINITY),
                );
                if std::mem::take(&mut self.focus) {
                    field.request_focus();
                }
                if field.lost_focus() {
                    if ui.input(|i| i.key_pressed(Key::Enter)) {
                        set(todo, typed);
                    }
                    self.detail.branch = None;
                }
                return;
            }
            if let Some(branch) = &task.branch {
                let text = RichText::new(branch).font(theme::mono(12.0));
                ui.add(egui::Label::new(text.color(theme::TEXT_DIM)).truncate());
            }
            ui.horizontal_wrapped(|ui| {
                if let Some(current) = &self.detail.checked_out
                    && task.branch.as_ref() != Some(current)
                    && link(ui, &format!("Link {}", one_line(current, 30)), theme::BLUE)
                        .on_hover_text("The branch that is checked out")
                        .clicked()
                {
                    set(todo, current);
                }
                let text = if task.branch.is_some() {
                    "Change…"
                } else {
                    "Other…"
                };
                if link(ui, text, theme::MUTED).clicked() {
                    self.detail.branch = Some(task.branch.clone().unwrap_or_default());
                    self.focus = true;
                }
            });
        });
    }

    /// Have an agent work on it.
    fn work(ui: &mut Ui, env: &Env<'_>, task: &Task, todo: &mut Vec<Action>) {
        // The newest of its chats.
        let chat = env
            .chats
            .iter()
            .filter(|c| c.task == Some(task.id))
            .max_by_key(|c| c.updated);
        let folder = env.project(task.project).is_some_and(|p| p.root.is_some());
        let why = if folder {
            "The background service runs the chats, and it is not running."
        } else {
            "An agent works in a project's folder. Move the task to a project that has one."
        };
        let can = folder && env.running;
        let new = Action::NewChat {
            project: task.project,
            task: Some(task.id),
            draft: format!("Work on the task “{}”.", one_line(&task.title, 200)),
        };
        ui.add_enabled_ui(can, |ui| {
            ui.horizontal(|ui| {
                let Some(chat) = chat else {
                    if btn(ui, "Work on this", true)
                        .on_hover_text(
                            "Open a chat with an agent that has this task. Nothing is sent \
                             until you say so.",
                        )
                        .on_disabled_hover_text(why)
                        .clicked()
                    {
                        todo.push(new);
                    }
                    return;
                };
                if btn(ui, "Show the chat", true)
                    .on_hover_text(chat.name())
                    .on_disabled_hover_text(why)
                    .clicked()
                {
                    todo.push(Action::OpenChat(Some(chat.id)));
                }
                if btn(ui, "New chat", false)
                    .on_disabled_hover_text(why)
                    .clicked()
                {
                    todo.push(new);
                }
            });
        });
        if can
            && link(ui, "Add to the chat", theme::MUTED)
                .on_hover_text("Send it with the next message of the chat that is shown")
                .clicked()
        {
            todo.push(Action::Attach(task.project, crate::chats::of_task(task)));
        }
    }

    /// The priority, the day it is due, and the project.
    fn plan(&mut self, ui: &mut Ui, env: &Env<'_>, task: &Task, todo: &mut Vec<Action>) {
        let id = task.id;
        let row = |ui: &mut Ui, name: &str, add: &mut dyn FnMut(&mut Ui)| {
            ui.horizontal(|ui| {
                ui.allocate_ui_with_layout(
                    vec2(64.0, 22.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.set_min_width(64.0);
                        ui.label(RichText::new(name).size(12.0).color(theme::LABEL));
                    },
                );
                add(ui);
            });
        };
        row(ui, "Priority", &mut |ui| {
            let text = task.priority.map_or("None", Priority::label);
            let button = chip(
                ui,
                &format!("{text} ▾"),
                task.priority.map(priority_color),
                false,
            );
            Popup::menu(&button).show(|ui| {
                let all = Priority::ALL.into_iter().map(Some).chain([None]);
                for priority in all {
                    let text = priority.map_or("None", Priority::label);
                    if ui
                        .selectable_label(task.priority == priority, text)
                        .clicked()
                    {
                        change(todo, id, move |task| {
                            task.set(YOU, "priority", priority, |t| &mut t.priority);
                        });
                    }
                }
            });
        });
        row(ui, "Due", &mut |ui| {
            let (text, dot) = task.due.map_or_else(
                || ("Set a day".to_string(), None),
                |due| {
                    let color = due_color(due, env.today, task.open());
                    (day_text(due, env.today), Some(color))
                },
            );
            let button = chip(ui, &format!("{text} ▾"), dot, false);
            Popup::menu(&button)
                .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                .show(|ui| {
                    if let Some(due) = pick_day(ui, task.due, env.today) {
                        change(todo, id, move |task| {
                            task.set(YOU, "due date", due, |t| &mut t.due);
                        });
                        ui.close();
                    }
                });
        });
        row(ui, "Project", &mut |ui| {
            let button = chip(
                ui,
                &format!("{} ▾", one_line(env.name(task.project), 26)),
                None,
                false,
            )
            .on_hover_text("Move it to another project's board");
            Popup::menu(&button).show(|ui| {
                ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                    for project in env.projects {
                        let here = project.id == task.project;
                        if ui.selectable_label(here, &project.name).clicked() && !here {
                            let (to, name) = (project.id, project.name.clone());
                            act(todo, move |memory, board| {
                                memory.db().send_task(id, to, YOU)?;
                                board.say(format!("Moved to {name}"), None);
                                Ok(())
                            });
                        }
                    }
                });
            });
        });
    }

    fn about(&mut self, ui: &mut Ui, env: &Env<'_>, task: &Task, todo: &mut Vec<Action>) {
        let id = task.id;
        cap(ui, "About");
        for thing in &task.about {
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if link(ui, "✕", HINT)
                        .on_hover_text("It is not about this")
                        .clicked()
                    {
                        let gone = thing.clone();
                        change(todo, id, move |task| {
                            task.about.retain(|t| *t != gone);
                            task.log(YOU, format!("took off {}", gone.text()));
                        });
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        let text = RichText::new(thing.text()).font(theme::mono(11.5));
                        if ui
                            .add(
                                egui::Label::new(text.color(theme::TEXT_DIM))
                                    .truncate()
                                    .sense(Sense::click()),
                            )
                            .on_hover_cursor(CursorIcon::PointingHand)
                            .on_hover_text(if thing.kind == "task" {
                                "Open that task"
                            } else {
                                "Show the memories about this"
                            })
                            .clicked()
                        {
                            todo.push(match (thing.kind.as_str(), thing.id.parse()) {
                                ("task", Ok(task)) => Action::OpenTask(task),
                                _ => Action::About(Some(thing.clone())),
                            });
                        }
                    });
                });
            });
        }
        if let Some(text) = entered(ui, &mut self.detail.about, "file:src/main.rs, or a word") {
            // A word alone is a concept.
            let thing = Thing::parse(&text).unwrap_or_else(|| Thing::new("concept", &text));
            let root = env.project(task.project).and_then(|p| p.root.as_deref());
            let known = canon(root, &thing).filter(|t| {
                t.kind != "task"
                    || (t.id.parse().ok())
                        .is_some_and(|id| env.memory.db().task(id).is_ok_and(|t| t.is_some()))
            });
            match known {
                Some(thing) => change(todo, id, move |task| {
                    if !task.about.contains(&thing) {
                        task.log(YOU, format!("added {}", thing.text()));
                        task.about.push(thing);
                    }
                }),
                None => {
                    self.detail.about = text;
                    act(todo, |_, _| {
                        Err(std::io::Error::other("There is no such thing."))
                    });
                }
            }
        }
    }

    /// The memories about it, and a search for others to link.
    fn memories(&mut self, ui: &mut Ui, task: &Task, todo: &mut Vec<Action>) {
        let (id, thing) = (task.id, task.thing());
        cap_row(ui, "Memories", |ui| {
            if small_btn(ui, "Write one")
                .on_hover_text("Write a memory about this task")
                .clicked()
            {
                todo.push(Action::Remember(task.project, thing.clone()));
            }
        });
        let shown: Vec<_> = self
            .detail
            .memories
            .iter()
            .filter(|r| r.state == State::Current)
            .collect();
        for record in &shown {
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                    if link(ui, "✕", HINT)
                        .on_hover_text("Take it off this task. The memory stays.")
                        .clicked()
                    {
                        let (record, thing) = (record.id, thing.clone());
                        act(todo, move |memory, _| memory.relate(record, &thing, false));
                    }
                    ui.with_layout(Layout::left_to_right(Align::Min), |ui| {
                        let text = RichText::new(one_line(&record.text, 140)).size(12.0);
                        if ui
                            .add(
                                egui::Label::new(text.color(theme::TEXT_DIM))
                                    .wrap()
                                    .sense(Sense::click()),
                            )
                            .on_hover_cursor(CursorIcon::PointingHand)
                            .on_hover_text("Open the memory")
                            .clicked()
                        {
                            todo.push(Action::OpenMemory(record.id));
                        }
                    });
                });
            });
        }
        let field = ui.add(
            TextEdit::singleline(&mut self.detail.search)
                .hint_text("Find a memory to link")
                .desired_width(f32::INFINITY),
        );
        if field.changed() {
            let (words, project) = (self.detail.search.clone(), task.project);
            act(todo, move |memory, board| {
                let hits = memory.recall(
                    &Query {
                        words: &words,
                        records_only: true,
                        everywhere: memory.project_id() != project,
                        limit: 20,
                        ..Query::default()
                    },
                    None,
                )?;
                board.detail.found = hits
                    .into_iter()
                    .filter_map(|hit| match hit.found {
                        Found::Record(record) => Some(*record),
                        _ => None,
                    })
                    .collect();
                Ok(())
            });
        }
        if self.detail.search.trim().is_empty() {
            return;
        }
        let mut linked = false;
        for record in (self.detail.found.iter())
            .filter(|r| !r.about.contains(&thing))
            .take(6)
        {
            if ui
                .add(
                    egui::Button::new(RichText::new(one_line(&record.text, 90)).size(12.0))
                        .wrap()
                        .min_size(vec2(ui.available_width(), 0.0)),
                )
                .on_hover_text("Link it to this task")
                .clicked()
            {
                linked = true;
                let (record, thing) = (record.id, thing.clone());
                act(todo, move |memory, _| {
                    memory.relate(record, &thing, true)?;
                    memory
                        .db()
                        .change_task(id, |t| t.log(YOU, format!("linked the memory {record}")))
                        .map(|_| ())
                });
            }
        }
        if linked {
            self.detail.search.clear();
        }
    }
}

/// Whose images a row shows.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Row {
    Task,
    Comment(u64),
    /// The comment that is written.
    New,
}
