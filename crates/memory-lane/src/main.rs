//! Memory Lane: the desktop app, to sort through memories and organise projects.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod theme;

use eframe::egui;

/// Write a panic's message and where it happened to `crash.log` in the app's data folder, as
/// well as to the console. A release build has no console on Windows (`windows_subsystem`),
/// so a panic would close the window and say nothing.
fn log_panics() {
    let console = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        use std::io::Write;
        console(info);
        let Some(dir) = memory_core::data_dir() else {
            return;
        };
        let _ = std::fs::create_dir_all(&dir);
        let when = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let text = format!(
            "[unix time {when}] Memory Lane {} crashed: {info}\n{}\n\n",
            env!("CARGO_PKG_VERSION"),
            std::backtrace::Backtrace::force_capture(),
        );
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("crash.log"))
        {
            let _ = f.write_all(text.as_bytes());
        }
    }));
}

fn main() -> eframe::Result {
    log_panics();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Memory Lane")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([800.0, 500.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Memory Lane",
        options,
        Box::new(|cc| {
            theme::install(&cc.egui_ctx);
            Ok(Box::new(app::MemoryLaneApp))
        }),
    )
}
