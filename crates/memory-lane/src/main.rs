//! Memory Lane: the desktop app, to sort through memories, plan tasks and organise projects.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod activity;
mod app;
mod board;
mod chats;
mod detail;
mod link;
mod list;
mod markdown;
mod settings;
#[cfg(test)]
mod tests;
mod theme;
mod widgets;

use eframe::egui;

/// The window and taskbar icon (`assets/icon`, drawn by `tools/icon/make_icon.py`). The
/// executable's own icon is embedded by `build.rs`.
fn app_icon() -> egui::IconData {
    eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon/memory-lane.png"))
        .expect("the bundled icon is a valid PNG")
}

fn main() -> eframe::Result {
    memory_client::log_panics("Memory Lane");
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Memory Lane")
            .with_icon(app_icon())
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([900.0, 560.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Memory Lane",
        options,
        Box::new(|cc| {
            theme::install(&cc.egui_ctx);
            let file = memory_core::db::default_file()?;
            let link = link::Link::open(&file, &cc.egui_ctx);
            let mut app = app::App::new(&file, link)?;
            // The tray's menu and a notification say what to open it on.
            app.view(
                memory_client::View::from_args(std::env::args()),
                &cc.egui_ctx,
            );
            Ok(Box::new(app))
        }),
    )
}
