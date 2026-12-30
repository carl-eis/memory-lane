//! Small drawing pieces of the board and the task's window, taken from Asset Studio.

use eframe::egui::{
    self, Align, Align2, Color32, Layout, Rect, RichText, Role, Sense, Stroke, Ui, UiBuilder, pos2,
    vec2,
};
use memory_core::tasks::{Date, Label, Priority, YOU};

use crate::theme;

/// A card's border, and a thumbnail's.
pub const CARD_BORDER: Color32 = Color32::from_rgb(0x26, 0x2B, 0x31);
/// A card's border under the pointer.
pub const CARD_HOVER: Color32 = Color32::from_rgb(0x3A, 0x40, 0x47);
/// The border of what is switched on, and of the lane a card is dragged over.
pub const HOT_BORDER: Color32 = Color32::from_rgb(0x8A, 0x6A, 0x2A);
/// The lane a card is dragged over.
pub const HOT_BG: Color32 = Color32::from_rgb(0x16, 0x14, 0x0F);
/// An agent's comment.
pub const AGENT_BG: Color32 = Color32::from_rgb(0x17, 0x15, 0x0F);
pub const AGENT_BORDER: Color32 = Color32::from_rgb(0x3A, 0x31, 0x1E);
/// The task's window, and its right column.
pub const WINDOW_BG: Color32 = Color32::from_rgb(0x12, 0x14, 0x17);
pub const SIDE_BG: Color32 = Color32::from_rgb(0x0F, 0x11, 0x14);
/// Where an image goes before it is there.
pub const THUMB_BG: Color32 = Color32::from_rgb(0x1A, 0x20, 0x26);
/// The faintest text: a time, a hint.
pub const HINT: Color32 = Color32::from_rgb(0x6B, 0x73, 0x7C);

/// Draw into `rect` with a top-down layout, clipped to it.
pub fn child<R>(ui: &mut Ui, rect: Rect, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::top_down(Align::Min)),
        |ui| {
            ui.set_clip_rect(rect.intersect(ui.clip_rect()));
            add(ui)
        },
    )
    .inner
}

pub fn hline(ui: &Ui, y: f32, x: egui::Rangef, color: Color32) {
    ui.painter().hline(x, y, Stroke::new(1.0, color));
}

/// A caption in capitals.
pub fn cap(ui: &mut Ui, text: &str) {
    ui.label(
        RichText::new(text.to_uppercase())
            .font(theme::strong(10.0))
            .color(theme::LABEL),
    );
}

/// A caption with its controls at the right.
pub fn cap_row(ui: &mut Ui, text: &str, controls: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            controls(ui);
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| cap(ui, text));
        });
    });
}

/// Say what a painted button is, for screen readers and tests.
fn named(resp: egui::Response, on: bool, text: &str) -> egui::Response {
    let text = text.to_string();
    resp.widget_info(move || egui::WidgetInfo::selected(Role::Button, true, on, &text));
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A label's colour: six hex digits.
pub fn color_of(label: Option<&Label>) -> Color32 {
    label
        .and_then(|l| u32::from_str_radix(l.color.trim_start_matches('#'), 16).ok())
        .map_or(theme::GREY, |rgb| {
            Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
        })
}

/// A label on a card or a task: a small pill, tinted with its colour. As a `button` it can
/// be clicked.
pub fn lab(ui: &mut Ui, name: &str, color: Color32, button: bool) -> egui::Response {
    let galley = ui
        .painter()
        .layout_no_wrap(name.to_string(), theme::strong(10.5), color);
    let (r, resp) = ui.allocate_exact_size(
        galley.size() + vec2(14.0, 4.0),
        if button {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    ui.painter()
        .rect_filled(r, r.height() / 2.0, theme::alpha(color, 0.15));
    ui.painter().galley(r.min + vec2(7.0, 2.0), galley, color);
    if button {
        named(resp, false, name)
    } else {
        resp
    }
}

/// A chip of the toolbar: an outline, a dot in front when it stands for a label, amber
/// while it is on.
pub fn chip(ui: &mut Ui, text: &str, dot: Option<Color32>, on: bool) -> egui::Response {
    let color = if on { theme::AMBER } else { theme::TEXT_DIM };
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_string(), theme::body(11.5), color);
    let lead = if dot.is_some() { 13.0 } else { 0.0 };
    let (r, resp) =
        ui.allocate_exact_size(vec2(galley.size().x + 20.0 + lead, 22.0), Sense::click());
    let (fill, border) = if on {
        (theme::AMBER_BG, HOT_BORDER)
    } else if resp.hovered() {
        (Color32::TRANSPARENT, theme::FAINT)
    } else {
        (Color32::TRANSPARENT, theme::BORDER_HI)
    };
    let p = ui.painter();
    p.rect(
        r,
        11.0,
        fill,
        Stroke::new(1.0, border),
        egui::StrokeKind::Inside,
    );
    if let Some(dot) = dot {
        p.circle_filled(pos2(r.left() + 13.5, r.center().y), 3.5, dot);
    }
    p.galley(
        pos2(r.left() + 10.0 + lead, r.center().y - galley.size().y / 2.0),
        galley,
        color,
    );
    named(resp, on, text)
}

/// A button: an outline, amber while `on`.
pub fn btn(ui: &mut Ui, text: &str, on: bool) -> egui::Response {
    sized_btn(ui, text, on, 12.0, 28.0)
}

/// A button for a caption's row: [`btn`], smaller.
pub fn small_btn(ui: &mut Ui, text: &str) -> egui::Response {
    sized_btn(ui, text, false, 11.0, 20.0)
}

fn sized_btn(ui: &mut Ui, text: &str, on: bool, size: f32, height: f32) -> egui::Response {
    let (fill, border, color) = if on {
        (theme::AMBER_BG, theme::AMBER_BORDER, theme::AMBER)
    } else {
        (Color32::TRANSPARENT, theme::BUTTON_BORDER, theme::TEXT_DIM)
    };
    ui.add(
        egui::Button::new(RichText::new(text).size(size).color(color))
            .fill(fill)
            .stroke(Stroke::new(1.0, border))
            .corner_radius(6)
            .min_size(vec2(height, height)),
    )
    .on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A button drawn as a dashed box, for adding something: `left` puts its text at the
/// left, as at the foot of a lane; otherwise it is in the middle.
pub fn dashed_box(
    ui: &mut Ui,
    size: egui::Vec2,
    radius: f32,
    text: &str,
    font: f32,
    left: bool,
) -> egui::Response {
    use std::f32::consts::{FRAC_PI_2, PI};
    let (r, resp) = ui.allocate_exact_size(size, Sense::click());
    let rr = r.shrink(0.5);
    // The outline: a quarter circle at each corner, joined by the sides.
    let corners = [
        (rr.right() - radius, rr.top() + radius, -FRAC_PI_2),
        (rr.right() - radius, rr.bottom() - radius, 0.0),
        (rr.left() + radius, rr.bottom() - radius, FRAC_PI_2),
        (rr.left() + radius, rr.top() + radius, PI),
    ];
    let mut path = Vec::with_capacity(21);
    for (cx, cy, from) in corners {
        for i in 0..=4 {
            let a = from + FRAC_PI_2 * i as f32 / 4.0;
            path.push(pos2(cx + radius * a.cos(), cy + radius * a.sin()));
        }
    }
    path.push(path[0]);
    let (line, color) = if resp.hovered() {
        (theme::FAINT, theme::TEXT_DIM)
    } else {
        (theme::BORDER_HI, theme::MUTED)
    };
    let p = ui.painter();
    p.extend(egui::Shape::dashed_line(
        &path,
        Stroke::new(1.0, line),
        4.0,
        3.0,
    ));
    let (at, align) = if left {
        (pos2(r.left() + 11.0, r.center().y), Align2::LEFT_CENTER)
    } else {
        (r.center(), Align2::CENTER_CENTER)
    };
    p.text(at, align, text, theme::body(font), color);
    named(resp, false, text)
}

/// A small round mark before a line.
pub fn dot(ui: &mut Ui, color: Color32) {
    let (r, _) = ui.allocate_exact_size(vec2(7.0, 7.0), Sense::hover());
    ui.painter().circle_filled(r.center(), 3.5, color);
}

/// What a count on a card is of.
#[derive(Clone, Copy)]
pub enum Mark {
    /// What it is about: two links of a chain.
    About,
    /// Comments: a speech bubble.
    Comments,
    /// Images: a frame with a hill.
    Images,
    /// The day it is due: a calendar's leaf.
    Due,
}

/// Draw `mark` in the 12-point square centred on `c`.
fn paint_mark(p: &egui::Painter, mark: Mark, c: egui::Pos2, color: Color32) {
    let s = Stroke::new(1.3, color);
    let at = |x: f32, y: f32| c + vec2(x, y);
    match mark {
        Mark::About => {
            p.circle_stroke(at(-2.1, 2.1), 2.9, s);
            p.circle_stroke(at(2.1, -2.1), 2.9, s);
        }
        Mark::Comments => {
            p.add(egui::Shape::closed_line(
                vec![
                    at(-5.0, -4.5),
                    at(5.0, -4.5),
                    at(5.0, 2.5),
                    at(-1.5, 2.5),
                    at(-5.0, 5.5),
                ],
                s,
            ));
        }
        Mark::Due => {
            let leaf = Rect::from_center_size(at(0.0, 0.5), vec2(10.0, 9.0));
            p.rect_stroke(leaf, 1.5, s, egui::StrokeKind::Middle);
            p.line_segment([at(-5.0, -1.2), at(5.0, -1.2)], s);
        }
        Mark::Images => {
            p.rect_stroke(
                Rect::from_center_size(c, vec2(11.0, 9.0)),
                1.5,
                s,
                egui::StrokeKind::Middle,
            );
            p.add(egui::Shape::line(
                vec![
                    at(-5.0, 3.0),
                    at(-2.0, 0.0),
                    at(0.5, 2.5),
                    at(2.5, 0.5),
                    at(5.0, 3.0),
                ],
                s,
            ));
        }
    }
}

/// A count on a card with its mark in front.
pub fn meta(ui: &mut Ui, mark: Mark, text: &str, color: Color32, mono: bool, tip: &str) {
    let font = if mono {
        theme::mono(11.0)
    } else {
        theme::body(11.0)
    };
    let galley = ui.painter().layout_no_wrap(text.to_string(), font, color);
    let (r, resp) = ui.allocate_exact_size(vec2(galley.size().x + 16.0, 14.0), Sense::hover());
    paint_mark(
        ui.painter(),
        mark,
        pos2(r.left() + 6.0, r.center().y),
        color,
    );
    ui.painter().galley(
        pos2(r.left() + 16.0, r.center().y - galley.size().y / 2.0),
        galley,
        color,
    );
    if !tip.is_empty() {
        resp.on_hover_text(tip);
    }
}

/// A bar that shows how much of something is done, as wide as the space that is left.
pub fn progress_bar(ui: &mut Ui, height: f32, done: usize, of: usize) {
    let (bar, _) =
        ui.allocate_exact_size(vec2(ui.available_width().max(20.0), height), Sense::hover());
    ui.painter().rect_filled(bar, height / 2.0, CARD_BORDER);
    if of > 0 && done > 0 {
        let mut fill = bar;
        fill.set_width(bar.width() * done as f32 / of as f32);
        ui.painter().rect_filled(fill, height / 2.0, theme::AMBER);
    }
}

/// A link: text that is clicked.
pub fn link(ui: &mut Ui, text: &str, color: Color32) -> egui::Response {
    ui.add(egui::Button::new(RichText::new(text).size(11.5).color(color)).frame(false))
        .on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub fn muted(ui: &mut Ui, text: impl Into<String>) {
    ui.add(egui::Label::new(RichText::new(text).size(11.5).color(theme::MUTED)).wrap());
}

/// The faintest words: a hint under a list.
pub fn hint(ui: &mut Ui, text: impl Into<String>) {
    ui.add(egui::Label::new(RichText::new(text).size(11.0).color(HINT)).wrap());
}

/// Who did something, as it is shown, and in which colour.
pub fn who(user: &str) -> (&str, Color32) {
    if user == YOU {
        ("You", theme::TEXT)
    } else if user == "user" {
        // `mlane` without a name: the user, or an agent that did not say who it is.
        ("The command line", theme::BLUE)
    } else {
        (user, theme::AMBER)
    }
}

/// One part of the task window's right column, with a rule over it unless it is the
/// first.
pub fn side_section(ui: &mut Ui, first: bool, add: impl FnOnce(&mut Ui)) {
    if !first {
        hline(
            ui,
            ui.cursor().top(),
            ui.max_rect().x_range(),
            theme::DIVIDER,
        );
    }
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(16, 14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 8.0;
            add(ui);
        });
}

pub fn priority_color(priority: Priority) -> Color32 {
    match priority {
        Priority::Urgent => theme::RED,
        Priority::High => theme::AMBER,
        Priority::Medium => theme::BLUE,
        Priority::Low => theme::MUTED,
    }
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// A day as it is read: `Today`, `Tomorrow`, `31 Dec`, with the year when it is another.
pub fn day_text(day: Date, today: Date) -> String {
    if day == today {
        return "Today".into();
    }
    if today.tomorrow().is_ok_and(|t| t == day) {
        return "Tomorrow".into();
    }
    let month = &MONTHS[usize::from(day.month().unsigned_abs()) - 1][..3];
    if day.year() == today.year() {
        format!("{} {month}", day.day())
    } else {
        format!("{} {month} {}", day.day(), day.year())
    }
}

/// The colour of a due day: red when it is past, amber when it is near.
pub fn due_color(due: Date, today: Date, open: bool) -> Color32 {
    if !open {
        theme::MUTED
    } else if due < today {
        theme::RED
    } else if due == today || today.tomorrow().is_ok_and(|t| t == due) {
        theme::AMBER
    } else {
        theme::MUTED
    }
}

/// How long ago something was, from milliseconds.
pub fn age(then: i64, now: i64) -> String {
    match now.saturating_sub(then).max(0) / 1000 {
        0..60 => "just now".into(),
        s @ 60..3600 => format!("{} min ago", s / 60),
        s @ 3600..86_400 => format!("{} h ago", s / 3600),
        s @ 86_400..2_678_400 => format!("{} d ago", s / 86_400),
        _ => memory_core::memory::day(then / 1000),
    }
}

/// `text` on one line, cut after `max` characters.
pub fn one_line(text: &str, max: usize) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= max {
        return text;
    }
    let cut: String = text.chars().take(max.saturating_sub(1)).collect();
    format!("{}…", cut.trim_end())
}

/// Pick a day in a menu: the near ones by name, the others in a month. `Some(None)` takes
/// the day away.
pub fn pick_day(ui: &mut Ui, day: Option<Date>, today: Date) -> Option<Option<Date>> {
    let mut picked = None;
    ui.set_width(224.0);
    ui.horizontal_wrapped(|ui| {
        let week = today.saturating_add(jiff::Span::new().days(7));
        let near = [("Today", Some(today)), ("Tomorrow", today.tomorrow().ok())];
        for (text, to) in near.into_iter().chain([("In a week", Some(week))]) {
            if small_btn(ui, text).clicked() {
                picked = Some(to);
            }
        }
        if day.is_some() && small_btn(ui, "None").clicked() {
            picked = Some(None);
        }
    });
    ui.separator();
    let id = ui.scope_id().with("month");
    let first = ui
        .data(|d| d.get_temp::<Date>(id))
        .unwrap_or_else(|| day.unwrap_or(today).first_of_month());
    let mut shown = first;
    ui.horizontal(|ui| {
        if small_btn(ui, "‹")
            .on_hover_text("The month before")
            .clicked()
        {
            shown = first.saturating_sub(jiff::Span::new().months(1));
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if small_btn(ui, "›").on_hover_text("The next month").clicked() {
                shown = first.saturating_add(jiff::Span::new().months(1));
            }
            ui.centered_and_justified(|ui| {
                let month = MONTHS[usize::from(first.month().unsigned_abs()) - 1];
                ui.label(RichText::new(format!("{month} {}", first.year())).size(12.0));
            });
        });
    });
    ui.data_mut(|d| d.insert_temp(id, shown));
    egui::Grid::new("days")
        .min_col_width(28.0)
        .spacing(vec2(4.0, 2.0))
        .show(ui, |ui| {
            for name in ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"] {
                ui.vertical_centered(|ui| ui.label(RichText::new(name).size(10.0).color(HINT)));
            }
            ui.end_row();
            let before = first.weekday().to_monday_zero_offset();
            for _ in 0..before {
                ui.label("");
            }
            for n in 1..=first.days_in_month() {
                let Ok(this) = Date::new(first.year(), first.month(), n) else {
                    continue;
                };
                let color = if day == Some(this) || this == today {
                    theme::AMBER
                } else {
                    theme::TEXT_DIM
                };
                let fill = if day == Some(this) {
                    theme::AMBER_BG
                } else {
                    Color32::TRANSPARENT
                };
                let button =
                    egui::Button::new(RichText::new(n.to_string()).size(11.0).color(color))
                        .fill(fill)
                        .stroke(Stroke::NONE)
                        .min_size(vec2(27.0, 22.0));
                if ui.add(button).clicked() {
                    picked = Some(Some(this));
                }
                if (before + n) % 7 == 0 {
                    ui.end_row();
                }
            }
        });
    picked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_day_is_told_by_how_near_it_is() {
        let day = |y, m, d| Date::new(y, m, d).unwrap();
        let today = day(2026, 12, 31);
        assert_eq!(day_text(today, today), "Today");
        assert_eq!(day_text(day(2027, 1, 1), today), "Tomorrow");
        assert_eq!(day_text(day(2026, 12, 1), today), "1 Dec");
        assert_eq!(day_text(day(2027, 2, 3), today), "3 Feb 2027");
        assert_eq!(due_color(day(2026, 12, 30), today, true), theme::RED);
        assert_eq!(due_color(day(2026, 12, 30), today, false), theme::MUTED);
        assert_eq!(due_color(day(2027, 1, 1), today, true), theme::AMBER);
        assert_eq!(age(0, 59_000), "just now");
        assert_eq!(age(0, 7_200_000), "2 h ago");
        assert_eq!(one_line("a  b\nc", 9), "a b c");
        assert_eq!(one_line("abcdef", 4), "abc…");
    }
}
