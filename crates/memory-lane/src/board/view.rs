//! The board as it is drawn: its toolbar, lanes and cards.

use eframe::egui::{
    self, Align, Align2, Color32, CursorIcon, Key, Layout, Popup, PopupCloseBehavior, Rect,
    RichText, ScrollArea, Sense, Stroke, TextEdit, Ui, pos2, vec2,
};
use memory_core::tasks::{Label, Priority, Task};

use super::pieces::*;
use super::{Board, Column, DropAt, Due, Env, Scope, TOAST, act, between};
use crate::app::Action;
use crate::theme;

const LANE_W: f32 = 246.0;
const LANE_GAP: f32 = 12.0;
const THUMB_H: f32 = 92.0;
/// How many labels the toolbar shows as chips; the rest are in a menu.
const LABELS_SHOWN: usize = 5;

/// A card as it was drawn: its task, its rectangle, and its place in the lane.
type CardAt = (i64, Rect, f64);

impl Board {
    pub(super) fn page(
        &mut self,
        ui: &mut Ui,
        env: &Env<'_>,
        list: &[Task],
        todo: &mut Vec<Action>,
    ) {
        ui.spacing_mut().item_spacing.y = 0.0;
        let page = ui.max_rect();
        let mut board = page;
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(14, 0))
            .show(ui, |ui| {
                ui.add_space(8.0);
                self.toolbar(ui, env, list, todo);
                ui.add_space(8.0);
                hline(ui, ui.cursor().top(), page.x_range(), theme::BORDER);
                ui.add_space(14.0);
                board = ui.available_rect_before_wrap();
                self.lanes(ui, env, list, todo);
            });
        self.toast(ui, board, todo);
    }

    fn toolbar(&mut self, ui: &mut Ui, env: &Env<'_>, list: &[Task], todo: &mut Vec<Action>) {
        ui.horizontal(|ui| {
            ui.set_height(28.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                self.new_task(ui, env, todo);
                let away = list.iter().filter(|t| t.archived).count();
                if chip(
                    ui,
                    &format!("Archived · {away}"),
                    None,
                    self.filter.archived,
                )
                .on_hover_text("Show what was put away")
                .clicked()
                {
                    self.filter.archived = !self.filter.archived;
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    self.search(ui);
                });
            });
        });
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            self.filters(ui, list);
        });
    }

    fn search(&mut self, ui: &mut Ui) {
        let field = ui.add(
            TextEdit::singleline(&mut self.filter.query)
                .hint_text("Search tasks and comments")
                .desired_width(ui.available_width().min(320.0) - 34.0)
                .margin(egui::Margin {
                    left: 26,
                    right: 8,
                    top: 5,
                    bottom: 5,
                }),
        );
        let c = pos2(field.rect.left() + 14.0, field.rect.center().y - 1.0);
        let p = ui.painter();
        p.circle_stroke(c, 4.2, Stroke::new(1.5, theme::MUTED));
        p.line_segment(
            [c + vec2(3.2, 3.2), c + vec2(6.5, 6.5)],
            Stroke::new(1.5, theme::MUTED),
        );
    }

    fn new_task(&mut self, ui: &mut Ui, env: &Env<'_>, todo: &mut Vec<Action>) {
        let button = btn(ui, "+ New task", true);
        if let Scope::Project(project) = env.scope {
            if button.clicked()
                && let Some(lane) = self.boards.get(&project).and_then(|b| b.lanes.first())
            {
                self.filter.archived = false;
                self.adding = Some((lane.id, String::new()));
                self.focus = true;
            }
            return;
        }
        Popup::menu(&button).show(|ui| {
            muted(ui, "In which project?");
            ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                for project in env.projects {
                    if ui.button(&project.name).clicked() {
                        let id = project.id;
                        act(todo, move |memory, board| {
                            let id = Self::create(memory, id, None, "New task")?;
                            board.show(memory, id);
                            Ok(())
                        });
                        ui.close();
                    }
                }
            });
        });
    }

    fn filters(&mut self, ui: &mut Ui, list: &[Task]) {
        let text = self.filter.priority.map_or("Priority", Priority::label);
        let button = chip(
            ui,
            &format!("{text} ▾"),
            self.filter.priority.map(priority_color),
            self.filter.priority.is_some(),
        );
        Popup::menu(&button).show(|ui| {
            ui.selectable_value(&mut self.filter.priority, None, "Any priority");
            for priority in Priority::ALL {
                ui.selectable_value(&mut self.filter.priority, Some(priority), priority.label());
            }
        });
        let on = self.filter.due != Due::Any;
        let text = if on { self.filter.due.label() } else { "Due" };
        let button = chip(ui, &format!("{text} ▾"), None, on);
        Popup::menu(&button).show(|ui| {
            for due in Due::ALL {
                ui.selectable_value(&mut self.filter.due, due, due.label());
            }
        });
        // The labels that tasks on the board have, the most used first.
        let mut used: Vec<(usize, &Label)> = Vec::new();
        let mut boards: Vec<_> = self.boards.iter().collect();
        boards.sort_by_key(|(id, _)| **id);
        for label in boards.iter().flat_map(|(_, b)| &b.labels) {
            if used.iter().any(|(_, l)| l.name == label.name) {
                continue;
            }
            let n = list
                .iter()
                .filter(|t| t.archived == self.filter.archived && t.labels.contains(&label.name))
                .count();
            if n > 0 || self.filter.labels.contains(&label.name) {
                used.push((n, label));
            }
        }
        used.sort_by_key(|(n, _)| std::cmp::Reverse(*n));
        let mut toggle = None;
        for (_, label) in used.iter().take(LABELS_SHOWN) {
            let on = self.filter.labels.contains(&label.name);
            if chip(ui, &label.name, Some(color_of(Some(label))), on)
                .on_hover_text("Show only the tasks with this label")
                .clicked()
            {
                toggle = Some(label.name.clone());
            }
        }
        if used.len() > LABELS_SHOWN {
            let more = format!("+{} ▾", used.len() - LABELS_SHOWN);
            Popup::menu(&chip(ui, &more, None, false))
                .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                .show(|ui| {
                    for (n, label) in used.iter().skip(LABELS_SHOWN) {
                        let mut on = self.filter.labels.contains(&label.name);
                        if ui
                            .checkbox(&mut on, format!("{} · {n}", label.name))
                            .clicked()
                        {
                            toggle = Some(label.name.clone());
                        }
                    }
                });
        }
        if let Some(name) = toggle {
            match self.filter.labels.iter().position(|l| *l == name) {
                Some(at) => {
                    self.filter.labels.remove(at);
                }
                None => self.filter.labels.push(name),
            }
        }
    }

    fn lanes(&mut self, ui: &mut Ui, env: &Env<'_>, list: &[Task], todo: &mut Vec<Action>) {
        // The foot keeps room for the bar that scrolls the lanes sideways.
        let height = (ui.available_height() - 20.0).max(160.0);
        let columns = self.columns.clone();
        let all = env.scope == Scope::All;
        let mut drawn: Vec<(Rect, Vec<CardAt>)> = Vec::new();
        ScrollArea::horizontal()
            .id_salt("lanes")
            .auto_shrink(false)
            .show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = LANE_GAP;
                    for (n, column) in columns.iter().enumerate() {
                        let mut cards: Vec<&Task> = list
                            .iter()
                            // The board of all shows what is to be done.
                            .filter(|t| !all || t.archived || !t.done())
                            .filter(|t| self.filter.takes(t, env.today))
                            .filter(|t| {
                                let lane = self.lane(t).map(|l| l.id);
                                column
                                    .lanes
                                    .iter()
                                    .any(|(p, l)| *p == t.project && Some(*l) == lane)
                            })
                            .collect();
                        if all {
                            // The projects' own orders say nothing of each other: what is
                            // urgent comes first, then what is due.
                            cards.sort_by(|a, b| {
                                b.priority
                                    .cmp(&a.priority)
                                    .then(a.due.is_none().cmp(&b.due.is_none()))
                                    .then(a.due.cmp(&b.due))
                                    .then(b.updated_at.cmp(&a.updated_at))
                            });
                        } else {
                            cards.sort_by(|a, b| a.pos.total_cmp(&b.pos));
                        }
                        drawn.push(self.lane_ui(
                            ui,
                            env,
                            (n, column),
                            &cards,
                            (columns.len(), height),
                            todo,
                        ));
                    }
                    if let Scope::Project(project) = env.scope {
                        self.new_lane(ui, project, todo);
                    }
                });
            });
        self.dragging(ui, env, list, &columns, &drawn, todo);
    }

    /// One lane: a panel as tall as its cards. Returns the lane's whole column, down to the
    /// foot of the board, where a dragged card may be let go, and its cards.
    fn lane_ui(
        &mut self,
        ui: &mut Ui,
        env: &Env<'_>,
        (n, column): (usize, &Column),
        cards: &[&Task],
        (count, height): (usize, f32),
        todo: &mut Vec<Action>,
    ) -> (Rect, Vec<CardAt>) {
        let over = self.drop_at.is_some_and(|d| d.column == n);
        let (fill, border) = if over {
            (HOT_BG, HOT_BORDER)
        } else {
            (theme::PANEL, theme::DIVIDER)
        };
        let frame = egui::Frame::new()
            .fill(fill)
            .stroke(Stroke::new(1.0, border))
            .corner_radius(10)
            .inner_margin(egui::Margin {
                left: 8,
                right: 8,
                top: 0,
                bottom: 8,
            });
        let mut drawn = Vec::new();
        let top_left = ui.cursor().min;
        // The lane itself, on one project's board.
        let own = match env.scope {
            Scope::Project(project) => Some((project, column.lanes[0].1)),
            Scope::All => None,
        };
        ui.allocate_ui_with_layout(vec2(LANE_W, height), Layout::top_down(Align::Min), |ui| {
            frame.show(ui, |ui| {
                // The frame's border is outside its margin.
                ui.set_width(LANE_W - 18.0);
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.push_id(("lane", own.map_or(n as u32, |(_, id)| id)), |ui| {
                    self.lane_head(ui, own, column, (n, count), cards.len(), todo);
                    let adding = own.is_some_and(|(_, lane)| {
                        self.adding.as_ref().is_some_and(|(l, _)| *l == lane)
                    });
                    let foot = if own.is_none() || self.filter.archived {
                        0.0
                    } else if adding {
                        78.0
                    } else {
                        38.0
                    };
                    ScrollArea::vertical()
                        .id_salt("cards")
                        .max_height((height - 50.0 - foot).max(40.0))
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 8.0;
                            for task in cards {
                                let rect = self.card(ui, env, task, todo);
                                drawn.push((task.id, rect, task.pos));
                            }
                        });
                    if own.is_none() && cards.is_empty() {
                        ui.add_space(4.0);
                        hint(
                            ui,
                            if column.done {
                                "What is done is on each project's own board."
                            } else {
                                "Nothing here."
                            },
                        );
                    }
                    if let Some((project, lane)) = own
                        && !self.filter.archived
                    {
                        if !cards.is_empty() {
                            ui.add_space(8.0);
                        }
                        self.add_task(ui, project, lane, todo);
                    }
                });
            });
        });
        (Rect::from_min_size(top_left, vec2(LANE_W, height)), drawn)
    }

    /// A lane's top row: its name, how many cards it shows, and its menu.
    fn lane_head(
        &mut self,
        ui: &mut Ui,
        own: Option<(i64, u32)>,
        column: &Column,
        (index, count): (usize, usize),
        cards: usize,
        todo: &mut Vec<Action>,
    ) {
        let renaming =
            own.is_some_and(|(_, id)| self.renaming.as_ref().is_some_and(|(lane, _)| *lane == id));
        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), 40.0),
            Layout::right_to_left(Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if let Some((project, id)) = own {
                    self.lane_menu(ui, (project, id), column, (index, count), todo);
                }
                if column.done && !renaming {
                    ui.label(RichText::new("done").size(10.5).color(theme::MUTED))
                        .on_hover_text("A task moved here is done. Moved out, it is open again.");
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add_space(4.0);
                    if let (true, Some((project, id)), Some((_, name))) =
                        (renaming, own, self.renaming.as_mut())
                    {
                        let field = ui.add(
                            TextEdit::singleline(name)
                                .font(theme::strong(13.0))
                                .desired_width(ui.available_width() - 4.0),
                        );
                        if std::mem::take(&mut self.focus) {
                            field.request_focus();
                        }
                        if field.lost_focus() {
                            let name = name.trim().to_string();
                            self.renaming = None;
                            if ui.input(|i| i.key_pressed(Key::Enter)) && !name.is_empty() {
                                Self::change_lane(todo, project, id, move |lane| lane.name = name);
                            }
                        }
                        return;
                    }
                    // Room for the count first, so a long name is cut and not the count.
                    let room = (ui.available_width() - 30.0).max(20.0);
                    ui.scope(|ui| {
                        ui.set_max_width(room);
                        ui.add(
                            egui::Label::new(
                                RichText::new(&column.name)
                                    .font(theme::strong(13.0))
                                    .color(theme::TEXT),
                            )
                            .truncate(),
                        );
                    });
                    ui.label(
                        RichText::new(cards.to_string())
                            .font(theme::mono(11.0))
                            .color(theme::MUTED),
                    );
                });
            },
        );
        ui.add_space(2.0);
    }

    fn change_lane(
        todo: &mut Vec<Action>,
        project: i64,
        id: u32,
        how: impl FnOnce(&mut memory_core::tasks::Lane) + Send + 'static,
    ) {
        act(todo, move |memory, _| {
            memory.db().change_board(project, |board| {
                if let Some(lane) = board.lanes.iter_mut().find(|l| l.id == id) {
                    how(lane);
                }
            })
        });
    }

    fn lane_menu(
        &mut self,
        ui: &mut Ui,
        (project, id): (i64, u32),
        column: &Column,
        (index, count): (usize, usize),
        todo: &mut Vec<Action>,
    ) {
        let menu = ui
            .add(
                egui::Button::new(RichText::new("···").size(12.0).color(theme::MUTED))
                    .frame_when_inactive(false)
                    .min_size(vec2(24.0, 22.0)),
            )
            .on_hover_text(format!("Rename, move or delete {}", column.name));
        Popup::menu(&menu).show(|ui| {
            if ui.button("Rename").clicked() {
                self.renaming = Some((id, column.name.clone()));
                self.focus = true;
                ui.close();
            }
            for (text, possible, right) in [
                ("Move left", index > 0, false),
                ("Move right", index + 1 < count, true),
            ] {
                if ui.add_enabled(possible, egui::Button::new(text)).clicked() {
                    act(todo, move |memory, _| {
                        memory.db().change_board(project, |board| {
                            let lanes = &mut board.lanes;
                            let Some(at) = lanes.iter().position(|l| l.id == id) else {
                                return;
                            };
                            let to = if right { at + 1 } else { at.wrapping_sub(1) };
                            if to < lanes.len() {
                                lanes.swap(at, to);
                            }
                        })
                    });
                    ui.close();
                }
            }
            let mut done = column.done;
            if ui
                .checkbox(&mut done, "Tasks moved here are done")
                .on_hover_text("The tasks in it stay as they are until they are moved.")
                .clicked()
            {
                Self::change_lane(todo, project, id, move |lane| lane.done = done);
                ui.close();
            }
            ui.separator();
            if ui
                .add_enabled(
                    count > 1,
                    egui::Button::new(RichText::new("Delete lane").color(theme::RED)),
                )
                .on_hover_text(
                    "Its tasks go to the first of the other lanes, open or done as they are.",
                )
                .clicked()
            {
                act(todo, move |memory, _| {
                    memory
                        .db()
                        .delete_lane(project, id, memory_core::tasks::YOU)
                });
                ui.close();
            }
        });
    }

    /// "+ Add task" at the foot of a lane: a click turns it into a field for the title.
    fn add_task(&mut self, ui: &mut Ui, project: i64, lane: u32, todo: &mut Vec<Action>) {
        let Some((_, title)) = self.adding.as_mut().filter(|(l, _)| *l == lane) else {
            let size = vec2(ui.available_width(), 30.0);
            if dashed_box(ui, size, 6.0, "+ Add task", 12.0, true).clicked() {
                self.adding = Some((lane, String::new()));
                self.focus = true;
            }
            return;
        };
        let field = ui.add(
            TextEdit::multiline(title)
                .hint_text("A name for the task, then Enter")
                .return_key(None)
                .desired_rows(3)
                .desired_width(f32::INFINITY),
        );
        if std::mem::take(&mut self.focus) {
            field.request_focus();
        }
        if field.has_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            // The field stays for the next one.
            let title = std::mem::take(title).replace('\n', " ");
            if !title.trim().is_empty() {
                act(todo, move |memory, _| {
                    Self::create(memory, project, Some(lane), &title).map(|_| ())
                });
            }
        } else if field.lost_focus()
            && (title.trim().is_empty() || ui.input(|i| i.key_pressed(Key::Escape)))
        {
            self.adding = None;
        }
    }

    fn new_lane(&mut self, ui: &mut Ui, project: i64, todo: &mut Vec<Action>) {
        ui.allocate_ui_with_layout(vec2(180.0, 42.0), Layout::top_down(Align::Min), |ui| {
            let Some(name) = &mut self.new_lane else {
                if dashed_box(ui, vec2(150.0, 42.0), 10.0, "+ Add lane", 12.0, false)
                    .on_hover_text("A new lane at the right")
                    .clicked()
                {
                    self.new_lane = Some(String::new());
                    self.focus = true;
                }
                return;
            };
            ui.add_space(7.0);
            let field = ui.add(
                TextEdit::singleline(name)
                    .hint_text("The lane's name, then Enter")
                    .desired_width(180.0),
            );
            if std::mem::take(&mut self.focus) {
                field.request_focus();
            }
            if field.lost_focus() {
                let name = std::mem::take(name);
                self.new_lane = None;
                if ui.input(|i| i.key_pressed(Key::Enter)) && !name.trim().is_empty() {
                    act(todo, move |memory, _| {
                        memory.db().change_board(project, |b| b.add_lane(&name))
                    });
                }
            }
        });
    }

    /// One card: a click opens the task, a drag moves it. Returns where it is.
    fn card(&mut self, ui: &mut Ui, env: &Env<'_>, task: &Task, todo: &mut Vec<Action>) -> Rect {
        let id = ui.make_persistent_id(("card", task.id));
        let hovered = ui.ctx().read_response(id).is_some_and(|r| r.hovered());
        let frame = egui::Frame::new()
            .fill(theme::CARD)
            .stroke(Stroke::new(
                1.0,
                if hovered { CARD_HOVER } else { CARD_BORDER },
            ))
            .corner_radius(8)
            .inner_margin(egui::Margin::symmetric(11, 10));
        let inner = frame.show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.style_mut().interaction.selectable_labels = false;
            ui.spacing_mut().item_spacing = vec2(6.0, 8.0);
            if self.drag == Some(task.id) {
                ui.set_opacity(0.4);
            }
            self.card_ui(ui, env, task);
        });
        let resp = ui.interact(inner.response.rect, id, Sense::click_and_drag());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &task.title));
        let resp = resp.on_hover_cursor(if self.filter.archived {
            CursorIcon::PointingHand
        } else {
            CursorIcon::Grab
        });
        let (task_id, archived) = (task.id, task.archived);
        let open = |todo: &mut Vec<Action>| {
            act(todo, move |memory, board| {
                board.show(memory, task_id);
                Ok(())
            });
        };
        if resp.clicked() {
            open(todo);
        }
        if resp.drag_started() && !self.filter.archived {
            self.drag = Some(task_id);
        }
        resp.context_menu(|ui| {
            if ui.button("Open").clicked() {
                open(todo);
                ui.close();
            }
            ui.menu_button("Move to", |ui| {
                let board = self.boards.get(&task.project);
                for to in board.into_iter().flat_map(|b| &b.lanes) {
                    if to.id != task.lane && ui.button(&to.name).clicked() {
                        let to = to.id;
                        act(todo, move |memory, board| {
                            board.move_card(memory, task_id, to, None)
                        });
                        ui.close();
                    }
                }
            });
            let text = if archived {
                "Take out of the archive"
            } else {
                "Archive"
            };
            if ui.button(text).clicked() {
                act(todo, move |memory, board| {
                    board.archive(memory, task_id, !archived)
                });
                ui.close();
            }
        });
        resp.rect
    }

    fn card_ui(&mut self, ui: &mut Ui, env: &Env<'_>, task: &Task) {
        if let Some(image) = task.images.first() {
            // The first image, from edge to edge at the card's top.
            let path = env.memory.db().task_images(task.id).join(&image.file);
            let size = vec2(ui.available_width(), THUMB_H - 10.0);
            let (r, _) = ui.allocate_exact_size(size, Sense::hover());
            let full = Rect::from_min_max(r.min - vec2(11.0, 10.0), r.max + vec2(11.0, 0.0));
            let round = egui::CornerRadius {
                nw: 7,
                ne: 7,
                sw: 0,
                se: 0,
            };
            self.thumbs.paint(ui, &path, full, round);
            hline(ui, full.bottom() - 0.5, full.x_range(), CARD_BORDER);
        }
        if env.scope == Scope::All {
            ui.label(
                RichText::new(env.name(task.project))
                    .font(theme::strong(10.5))
                    .color(theme::LABEL),
            );
        }
        if !task.labels.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
                for name in &task.labels {
                    lab(ui, name, color_of(self.label(task.project, name)), false);
                }
            });
        }
        let color = if task.done() {
            theme::LABEL
        } else {
            theme::TEXT
        };
        ui.add(egui::Label::new(RichText::new(&task.title).size(13.0).color(color)).wrap());
        let images =
            task.images.len() + task.comments.iter().map(|c| c.images.len()).sum::<usize>();
        // Only what there is: most cards are a title.
        if task.priority.is_some()
            || task.due.is_some()
            || !task.about.is_empty()
            || !task.comments.is_empty()
            || images > 0
        {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(10.0, 4.0);
                if let Some(priority) = task.priority {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        let color = priority_color(priority);
                        dot(ui, color);
                        ui.label(RichText::new(priority.label()).size(11.0).color(color));
                    });
                }
                if let Some(due) = task.due {
                    let color = due_color(due, env.today, task.open());
                    let tip = format!("Due {due}");
                    meta(ui, Mark::Due, &day_text(due, env.today), color, false, &tip);
                }
                if !task.about.is_empty() {
                    let things: Vec<String> = task.about.iter().map(|t| t.text()).collect();
                    let tip = format!("About:\n{}", things.join("\n"));
                    let n = task.about.len().to_string();
                    meta(ui, Mark::About, &n, theme::MUTED, false, &tip);
                }
                for (mark, n, tip) in [
                    (Mark::Comments, task.comments.len(), "Comments"),
                    (Mark::Images, images, "Images"),
                ] {
                    if n > 0 {
                        meta(ui, mark, &n.to_string(), theme::MUTED, false, tip);
                    }
                }
            });
        }
        if !task.steps.is_empty() {
            let (done, of) = (task.steps_done(), task.steps.len());
            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), 14.0),
                Layout::right_to_left(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    ui.label(
                        RichText::new(format!("{done} of {of}"))
                            .size(11.0)
                            .color(theme::LABEL),
                    );
                    progress_bar(ui, 4.0, done, of);
                },
            );
        }
        if let Some(branch) = &task.branch {
            ui.add(
                egui::Label::new(
                    RichText::new(branch)
                        .font(theme::mono(10.5))
                        .color(theme::MUTED),
                )
                .truncate(),
            );
        }
    }

    /// The card that is dragged: where it would go is shown, and letting go puts it there.
    fn dragging(
        &mut self,
        ui: &mut Ui,
        env: &Env<'_>,
        list: &[Task],
        columns: &[Column],
        drawn: &[(Rect, Vec<CardAt>)],
        todo: &mut Vec<Action>,
    ) {
        let Some(id) = self.drag else {
            self.drop_at = None;
            return;
        };
        let pointer = ui.ctx().pointer_interact_pos();
        self.drop_at = pointer.and_then(|pointer| {
            let column = drawn.iter().position(|(r, _)| r.contains(pointer))?;
            let (rect, cards) = &drawn[column];
            let others: Vec<&CardAt> = cards.iter().filter(|c| c.0 != id).collect();
            let at = others
                .iter()
                .position(|c| pointer.y < c.1.center().y)
                .unwrap_or(others.len());
            let before = at.checked_sub(1).and_then(|i| others.get(i));
            let after = others.get(at);
            let y = match (after, before) {
                (Some(next), _) => next.1.top() - 4.0,
                (None, Some(last)) => last.1.bottom() + 4.0,
                (None, None) => rect.top() + 44.0,
            };
            Some(DropAt {
                column,
                pos: (env.scope != Scope::All)
                    .then(|| between(before.map(|c| c.2), after.map(|c| c.2))),
                line: (rect.left() + 10.0, rect.right() - 10.0, y),
            })
        });
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        let painter = ui.ctx().layer_painter(egui::LayerId::new(
            egui::Order::Tooltip,
            egui::Id::unique("task_drag"),
        ));
        if let Some(drop) = self.drop_at.filter(|d| d.pos.is_some()) {
            let (left, right, y) = drop.line;
            painter.line_segment(
                [pos2(left, y), pos2(right, y)],
                Stroke::new(2.0, theme::AMBER),
            );
        }
        if let (Some(pointer), Some(task)) = (pointer, list.iter().find(|t| t.id == id)) {
            let galley = painter.layout(
                task.title.clone(),
                theme::body(13.0),
                theme::TEXT,
                LANE_W - 40.0,
            );
            let r =
                Rect::from_min_size(pointer + vec2(10.0, 8.0), galley.size() + vec2(22.0, 20.0));
            painter.rect(
                r,
                8.0,
                theme::CARD,
                Stroke::new(1.0, HOT_BORDER),
                egui::StrokeKind::Inside,
            );
            painter.galley(r.min + vec2(11.0, 10.0), galley, theme::TEXT);
        }
        if !ui.input(|i| i.pointer.any_down()) {
            self.drag = None;
            if let Some(drop) = self.drop_at.take() {
                let column = columns[drop.column].clone();
                act(todo, move |memory, board| {
                    board.move_to_column(memory, id, &column, drop.pos)
                });
            }
        }
    }

    /// The line at the foot of the board that says what was just done, with its Undo.
    fn toast(&mut self, ui: &Ui, board: Rect, todo: &mut Vec<Action>) {
        let Some(toast) = &self.toast else { return };
        if toast.at.elapsed() > TOAST {
            self.toast = None;
            return;
        }
        let mut close = false;
        egui::Area::new(egui::Id::unique("task_toast"))
            .order(egui::Order::Foreground)
            .pivot(Align2::CENTER_BOTTOM)
            .fixed_pos(board.center_bottom() - vec2(0.0, 22.0))
            .show(ui.ctx(), |ui| {
                egui::Frame::new()
                    .fill(Color32::from_rgb(0x1A, 0x1E, 0x23))
                    .stroke(Stroke::new(1.0, CARD_HOVER))
                    .corner_radius(8)
                    .inner_margin(egui::Margin::symmetric(14, 9))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 12.0;
                            ui.label(RichText::new(&toast.text).size(12.5).color(theme::TEXT));
                            if toast.undo.is_some() && small_btn(ui, "Undo").clicked() {
                                act(todo, |memory, board| board.undo(memory));
                            }
                            close = link(ui, "✕", theme::MUTED).clicked();
                        });
                    });
            });
        if close {
            self.toast = None;
        }
    }
}
