//! `memory-laned`, Memory Lane's daemon: it keeps documents indexed, runs the extractor and
//! holds the embedding model, behind an icon in the system tray.
//!
//! The desktop app starts it, and the system does at login when the user wants that. There is
//! one for each database. `--no-tray` leaves the icon out.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod host;
mod notify;
mod server;
mod tray;

use std::path::Path;
use std::sync::{Arc, mpsc};

use auto_launch::{AutoLaunch, AutoLaunchBuilder};
use memory_client::Lock;
use memory_service::{chats, embed, extract};

use host::{Host, Login, News, World};
use server::Server;

/// The daemon in the system's list of programs that start at login, for this user alone.
struct AtLogin(AutoLaunch);

impl AtLogin {
    fn new(name: &str) -> Option<Self> {
        let me = std::env::current_exe().ok()?;
        let mut builder = AutoLaunchBuilder::new();
        builder.set_app_name(name).set_app_path(me.to_str()?);
        #[cfg(windows)]
        builder.set_windows_enable_mode(auto_launch::WindowsEnableMode::CurrentUser);
        builder.build().ok().map(Self)
    }
}

impl Login for AtLogin {
    fn is_on(&self) -> bool {
        self.0.is_enabled().unwrap_or(false)
    }

    fn set(&self, on: bool) -> Result<(), String> {
        if on {
            self.0.enable()
        } else {
            self.0.disable()
        }
        .map_err(|e| e.to_string())
    }
}

fn world(file: &Path) -> World {
    let database = file.to_path_buf();
    World {
        runner: extract::programs(),
        downloaded: embed::downloaded,
        load: Box::new(embed::load),
        open: Box::new(move |view| {
            let args = view.args();
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            memory_client::spawn(&memory_client::beside("memory-lane")?, &args, &database)
        }),
        agents: Arc::new(chats::Installed),
        notify: Box::new(notify::show),
        login: AtLogin::new("Memory Lane").map(|login| Box::new(login) as Box<dyn Login>),
    }
}

fn run() -> Result<(), String> {
    let said = |e: std::io::Error| e.to_string();
    let file = memory_core::db::default_file().map_err(said)?;
    let Some(_lock) = Lock::take(&file).map_err(said)? else {
        eprintln!("a daemon runs already for {}", file.display());
        return Ok(());
    };
    if std::env::args().any(|arg| arg == "--no-tray") {
        let (tx, rx) = mpsc::channel();
        let host = Host::start(&file, world(&file), move |news| {
            let _ = tx.send(news);
        })
        .map_err(said)?;
        let _server = Server::start(&file, &host).map_err(said)?;
        while !matches!(rx.recv(), Ok(News::Quit) | Err(_)) {}
        host.end();
        return Ok(());
    }
    let events = tray::Loop::new()?;
    let host = Host::start(&file, world(&file), events.teller()).map_err(said)?;
    let _server = Server::start(&file, &host).map_err(said)?;
    let ran = events.run(&host);
    host.end();
    ran
}

fn main() -> std::process::ExitCode {
    memory_client::log_panics("The daemon of Memory Lane");
    if let Err(why) = run() {
        eprintln!("error: {why}");
        return std::process::ExitCode::FAILURE;
    }
    std::process::ExitCode::SUCCESS
}

#[cfg(test)]
mod tests;
