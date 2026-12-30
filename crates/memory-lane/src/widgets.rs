//! Small pieces the pages share.

use eframe::egui::{self, Color32, Frame, Label, Margin, Response, RichText, Sense, Stroke, Ui};
use memory_core::memory::{Kind, Record, State};

use crate::theme;

/// A kind's colours: text and fill.
pub fn kind_colors(kind: Kind) -> (Color32, Color32) {
    match kind {
        Kind::Decision => (theme::AMBER, theme::AMBER_BG),
        Kind::Rule | Kind::Preference => (theme::BLUE, theme::BLUE_BG),
        Kind::Recipe | Kind::Fact => (theme::GREEN, theme::GREEN_BG),
        Kind::Question => (theme::RED, theme::RED_BG),
        Kind::Change | Kind::What => (theme::TEXT_DIM, theme::RAISED),
    }
}

/// A word in a box. It can be clicked when the caller looks at the response.
pub fn chip(ui: &mut Ui, text: &str, fg: Color32, bg: Color32) -> Response {
    Frame::new()
        .fill(bg)
        .corner_radius(4)
        .inner_margin(Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.add(
                Label::new(RichText::new(text).font(theme::body(11.0)).color(fg))
                    .selectable(false)
                    .sense(Sense::click()),
            )
        })
        .inner
}

pub fn title(ui: &mut Ui, text: &str) {
    ui.label(
        RichText::new(text)
            .font(theme::strong(12.0))
            .color(theme::TEXT_DIM),
    );
}

/// A caption or a hint.
pub fn dim(ui: &mut Ui, text: impl Into<String>) -> Response {
    ui.add(
        Label::new(
            RichText::new(text)
                .font(theme::body(11.0))
                .color(theme::MUTED),
        )
        .wrap(),
    )
}

pub fn warn(ui: &mut Ui, text: impl Into<String>) -> Response {
    ui.add(
        Label::new(
            RichText::new(text)
                .font(theme::body(11.0))
                .color(theme::RED),
        )
        .wrap(),
    )
}

/// What a record's state adds to its row.
pub fn state_label(record: &Record) -> Option<(&'static str, Color32)> {
    match record.state {
        State::Current if record.pinned => Some(("pinned", theme::AMBER)),
        State::Current => None,
        State::Closed => Some(("replaced", theme::MUTED)),
        State::Dismissed => Some(("dismissed", theme::MUTED)),
    }
}

pub fn card(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(theme::CARD)
        .stroke(Stroke::new(1.0, theme::BORDER))
        .corner_radius(8)
        .inner_margin(12)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
}

/// `1 document`, `2 documents`.
pub fn count(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

/// A button that asks once more before it does what cannot be undone.
pub fn confirm(ui: &mut Ui, label: &str, sure: &str) -> bool {
    let id = ui.scope_id().with(label);
    let asked = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
    if !asked {
        if ui.button(label).clicked() {
            ui.data_mut(|d| d.insert_temp(id, true));
        }
        return false;
    }
    let mut done = false;
    ui.horizontal(|ui| {
        done = ui
            .add(egui::Button::new(RichText::new(sure).color(theme::RED)).fill(theme::RED_BG))
            .clicked();
        if done || ui.button("Cancel").clicked() {
            ui.data_mut(|d| d.remove::<bool>(id));
        }
    });
    done
}
