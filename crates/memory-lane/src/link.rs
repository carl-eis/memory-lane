//! The window's side of the daemon: what it is doing, and what the window asks of it.
//!
//! The window reads and writes the database itself, so all but learning, indexing and search
//! by meaning works while the daemon is stopped.

use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use eframe::egui;
use memory_client::{Ask, Daemon, Event, Remote, SOON, State, Watch, ensure};
use memory_core::memory::Agent;

/// How often a daemon that is gone is looked for.
const LOOK: Duration = Duration::from_secs(2);
/// How long an answer about an agent holds. Programs come and go.
const KNOWN: Duration = Duration::from_secs(10);

#[derive(Default)]
struct News {
    /// What the daemon does; `None` while none runs.
    state: Option<State>,
    starting: bool,
    /// Why it could not be started.
    error: Option<String>,
    /// The window was asked to the front, on the tasks or not.
    show: Option<bool>,
}

type Known = HashMap<(Agent, String), (Option<String>, Instant)>;

pub struct Link {
    daemon: Arc<Daemon>,
    news: Arc<Mutex<News>>,
    /// Asks the thread to start the daemon.
    start: Option<Sender<()>>,
    known: Mutex<Known>,
}

fn hold<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Link {
    /// A link to nothing: no daemon is started or looked for.
    pub fn none(file: &Path) -> Self {
        Self {
            daemon: Arc::new(Daemon::new(file)),
            news: Arc::default(),
            start: None,
            known: Mutex::default(),
        }
    }

    /// Start the daemon unless it runs, and follow what it does.
    pub fn open(file: &Path, ctx: &egui::Context) -> Self {
        let mut link = Self::none(file);
        let (start, asked) = mpsc::channel();
        let _ = start.send(());
        hold(&link.news).starting = true;
        link.start = Some(start);
        let (file, news, ctx) = (file.to_path_buf(), Arc::clone(&link.news), ctx.clone());
        std::thread::spawn(move || {
            loop {
                // One that the user ended stays so, until the user starts it.
                match asked.recv_timeout(LOOK) {
                    Ok(()) => {
                        let started = ensure(&file);
                        let mut news = hold(&news);
                        news.starting = false;
                        news.error = started.err().map(|e| e.to_string());
                        drop(news);
                        ctx.request_repaint();
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                }
                let Ok(mut watch) = Watch::start(&file, true) else {
                    continue;
                };
                while let Ok(event) = watch.wait() {
                    let mut news = hold(&news);
                    match event {
                        Event::State(state) => {
                            news.state = Some(state);
                            news.error = None;
                        }
                        Event::Show { tasks } => news.show = Some(tasks),
                        Event::StillHere => continue,
                    }
                    drop(news);
                    ctx.request_repaint();
                }
                hold(&news).state = None;
                ctx.request_repaint();
            }
        });
        link
    }

    pub fn state(&self) -> Option<State> {
        hold(&self.news).state.clone()
    }

    pub fn starting(&self) -> bool {
        hold(&self.news).starting
    }

    pub fn error(&self) -> Option<String> {
        hold(&self.news).error.clone()
    }

    /// Whether the window was asked to the front since this was last called, and if so
    /// whether on the tasks.
    pub fn shown(&self) -> Option<bool> {
        hold(&self.news).show.take()
    }

    pub fn start(&self) {
        if let Some(start) = &self.start {
            hold(&self.news).starting = true;
            let _ = start.send(());
        }
    }

    /// Ask for something that is done at once.
    pub fn ask(&self, ask: &Ask) -> io::Result<()> {
        if hold(&self.news).state.is_none() {
            return Err(io::Error::other("The background service is not running."));
        }
        self.daemon
            .ask(ask, SOON)?
            .map(|_| ())
            .map_err(io::Error::other)
    }

    /// Say that there may be work. Without a daemon it is found when one starts.
    pub fn poke(&self) {
        let _ = self.ask(&Ask::Poke);
    }

    pub fn embedder(&self) -> Option<Remote> {
        self.daemon.embedder(&self.state()?.model)
    }

    /// Why an agent cannot learn with a model, if it cannot. It is asked for in each frame,
    /// so answers are kept for a while.
    pub fn not_ready(&self, agent: Agent, model: &str) -> Option<String> {
        if self.state().is_none() {
            return Some("Nothing is read while the background service is not running.".into());
        }
        let mut known = hold(&self.known);
        let key = (agent, model.to_string());
        if let Some((why, at)) = known.get(&key)
            && at.elapsed() < KNOWN
        {
            return why.clone();
        }
        let ask = Ask::NotReady {
            agent,
            model: model.to_string(),
        };
        let why = self
            .daemon
            .get(&ask, SOON)
            .unwrap_or_else(|e| Some(format!("The background service did not answer: {e}")));
        if known.len() > 200 {
            known.clear();
        }
        known.insert(key, (why.clone(), Instant::now()));
        why
    }

    /// Put a state in place of a daemon's.
    #[cfg(test)]
    pub fn put(&self, state: State) {
        hold(&self.news).state = Some(state);
    }
}
