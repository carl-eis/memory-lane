//! The window: projects at the left, the memories of the selected one beside them.
//!
//! Only the frame is here so far. Both lists are empty until `memory-core` has storage.

use eframe::egui::{self, Frame, Margin, RichText, Ui};

use crate::theme;

pub struct MemoryLaneApp;

impl eframe::App for MemoryLaneApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        egui::Panel::top("header")
            .frame(
                Frame::new()
                    .fill(theme::BAR)
                    .inner_margin(Margin::symmetric(14, 10)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Memory Lane")
                            .font(theme::strong(14.0))
                            .color(theme::TEXT),
                    );
                    ui.label(
                        RichText::new(concat!("v", env!("CARGO_PKG_VERSION")))
                            .font(theme::mono(10.0))
                            .color(theme::MUTED),
                    );
                });
            });

        egui::Panel::left("projects")
            .default_size(240.0)
            .frame(Frame::new().fill(theme::PANEL).inner_margin(14))
            .show(ui, |ui| {
                heading(ui, "Projects");
                ui.label(RichText::new("No projects yet").color(theme::MUTED));
                // The panel is as wide as it is dragged, not as its text.
                ui.allocate_space(ui.available_size());
            });

        egui::CentralPanel::no_frame()
            .frame(Frame::new().fill(theme::BG).inner_margin(14))
            .show(ui, |ui| {
                heading(ui, "Memories");
                ui.label(
                    RichText::new(
                        "No memories yet. They will be listed here once agents save them.",
                    )
                    .color(theme::MUTED),
                );
            });
    }
}

fn heading(ui: &mut Ui, text: &str) {
    ui.label(
        RichText::new(text)
            .font(theme::strong(12.0))
            .color(theme::TEXT_DIM),
    );
}
