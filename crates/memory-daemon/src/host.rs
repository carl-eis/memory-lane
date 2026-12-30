//! What the daemon holds: the background service, the embedding model, and those who want to
//! know how it goes.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use memory_client::{Answer, Ask, Event, Model, State, VERSION, View};
use memory_core::chats::{Chat, Happened, Tally};
use memory_core::memory::Embedder;
use memory_core::tasks::{midnight, today};
use memory_core::{Db, GLOBAL, Memory};
use memory_service::chats::{Agents, Alert, Chats, News as Said};
use memory_service::extract::Runner;
use memory_service::service::Service;
use serde_json::json;

/// How often the database is looked at for changes of other programs.
const LOOK: Duration = Duration::from_secs(1);
/// How often what depends on the clock or the system is counted again.
const RECOUNT: Duration = Duration::from_secs(60);
/// A window that was started this recently is still opening.
const OPENING: Duration = Duration::from_secs(4);
/// How long a window that said it is at the front counts as that.
const FRONT: Duration = Duration::from_secs(40);

/// Called when a notification is clicked.
pub type Clicked = Box<dyn Fn() + Send + Sync>;
pub type Notify = dyn Fn(Alert, Clicked) + Send + Sync;
pub type Load = dyn Fn() -> Result<Arc<dyn Embedder>, String> + Send + Sync;

/// What the daemon does outside itself. Tests put something else in its place.
pub struct World {
    pub runner: Arc<dyn Runner>,
    /// Whether the model is on this machine.
    pub downloaded: fn() -> bool,
    pub load: Box<Load>,
    /// Open the desktop app.
    pub open: Box<dyn Fn(View) -> io::Result<()> + Send + Sync>,
    /// The agents of the chats.
    pub agents: Arc<dyn Agents>,
    /// Show a notification, and call back when it is clicked.
    pub notify: Box<Notify>,
    pub login: Option<Box<dyn Login>>,
}

/// The system's list of what starts at login.
pub trait Login: Send + Sync {
    fn is_on(&self) -> bool;
    fn set(&self, on: bool) -> Result<(), String>;
}

/// What the tray is told.
#[derive(Debug)]
pub enum News {
    State(Box<State>),
    Quit,
}

/// An event for one who watches, and whom to tell whether it was delivered.
pub type Letter = (Event, Option<Sender<bool>>);

struct Watcher {
    window: bool,
    tx: Sender<Letter>,
}

/// Those who watch, and the chats as they were told of last: under one lock, so that who
/// comes misses nothing.
#[derive(Default)]
struct Watchers {
    all: Vec<Watcher>,
    chats: Vec<Chat>,
}

#[derive(Default)]
struct Slot {
    model: Model,
    embedder: Option<Arc<dyn Embedder>>,
    /// Counts the times it was turned on or off, so that a model that is read too late is
    /// let go.
    turn: u64,
}

pub struct Host {
    file: PathBuf,
    world: World,
    service: Mutex<Option<Service>>,
    model: Mutex<Slot>,
    state: Mutex<State>,
    watchers: Mutex<Watchers>,
    chats: Mutex<Option<Chats>>,
    /// Until when a window counts as the one the user looks at.
    front: Mutex<Option<Instant>>,
    opened: Mutex<Option<Instant>>,
    /// Wakes the thread that sees what changed.
    wake: Mutex<Option<Sender<()>>>,
    tell: Box<dyn Fn(News) + Send + Sync>,
}

/// A lock whose holder panicked still holds what it held.
fn hold<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Host {
    /// Start the background work. `tell` is called with what changes.
    pub fn start(
        file: &Path,
        world: World,
        tell: impl Fn(News) + Send + Sync + 'static,
    ) -> io::Result<Arc<Self>> {
        let (wake, woken) = mpsc::channel();
        let news = wake.clone();
        let service = Service::start(file, Arc::clone(&world.runner), move || {
            let _ = news.send(());
        })?;
        let host = Arc::new(Self {
            file: file.to_path_buf(),
            world,
            service: Mutex::new(Some(service)),
            model: Mutex::default(),
            state: Mutex::default(),
            watchers: Mutex::default(),
            chats: Mutex::default(),
            front: Mutex::default(),
            opened: Mutex::default(),
            wake: Mutex::new(Some(wake)),
            tell: Box::new(tell),
        });
        let hears = Arc::downgrade(&host);
        let chats = Chats::start(file, Arc::clone(&host.world.agents), move |said| {
            if let Some(host) = hears.upgrade() {
                host.chat_said(said);
            }
        })?;
        *hold(&host.chats) = Some(chats);
        let mut eye = Eye::new(&host)?;
        eye.look(&host)?;
        let watching = Arc::downgrade(&host);
        std::thread::Builder::new()
            .name("state".into())
            .spawn(move || {
                loop {
                    match woken.recv_timeout(LOOK) {
                        Err(RecvTimeoutError::Disconnected) => return,
                        Ok(()) | Err(RecvTimeoutError::Timeout) => {
                            while woken.try_recv().is_ok() {}
                        }
                    }
                    let Some(host) = watching.upgrade() else {
                        return;
                    };
                    if let Err(e) = eye.look(&host) {
                        eprintln!("the database could not be read: {e}");
                    }
                }
            })?;
        Ok(host)
    }

    pub fn state(&self) -> State {
        hold(&self.state).clone()
    }

    fn wake(&self) {
        if let Some(wake) = &*hold(&self.wake) {
            let _ = wake.send(());
        }
    }

    fn poke(&self) {
        if let Some(service) = &*hold(&self.service) {
            service.poke();
        }
        self.wake();
    }

    pub fn ended(&self) -> bool {
        hold(&self.service).is_none()
    }

    /// Answer what needs no connection. [`Ask::Watch`] and [`Ask::Quit`] are the server's.
    pub fn answer(self: &Arc<Self>, ask: Ask) -> Answer {
        let said = |e: io::Error| e.to_string();
        match ask {
            Ask::State => serde_json::to_value(self.state()).map_err(|e| e.to_string()),
            Ask::Poke => {
                // A model that could not be read or downloaded is tried again.
                let mut slot = hold(&self.model);
                if matches!(slot.model, Model::Failed { .. }) {
                    slot.model = Model::Off;
                }
                drop(slot);
                self.poke();
                Ok(json!(null))
            }
            Ask::Pause { on } => {
                Db::open(&self.file)
                    .and_then(|db| db.set_paused(on))
                    .map_err(said)?;
                self.poke();
                Ok(json!(null))
            }
            Ask::AtLogin { on } => {
                let login = self
                    .world
                    .login
                    .as_ref()
                    .ok_or("This system has no list of programs that start at login.")?;
                login.set(on)?;
                hold(&self.state).at_login = None;
                self.wake();
                Ok(json!(null))
            }
            Ask::Embed { texts } => {
                let embedder = hold(&self.model).embedder.clone();
                let embedder = embedder.ok_or("The model is not read.")?;
                Ok(json!(embedder.embed(&texts)?))
            }
            Ask::NotReady { agent, model } => Ok(json!(self.world.runner.not_ready(agent, &model))),
            Ask::Show { view } => self.show(view).map(|()| json!(null)).map_err(said),
            Ask::Chat { what } => match &*hold(&self.chats) {
                Some(chats) => chats.ask(what),
                None => Err("The daemon is ending.".into()),
            },
            Ask::Front { on } => {
                *hold(&self.front) = on.then(|| Instant::now() + FRONT);
                Ok(json!(null))
            }
            Ask::Watch { .. } | Ask::Quit => Err("not a question".into()),
        }
    }

    /// Bring the last window that was opened to the front, or open one.
    pub fn show(&self, view: View) -> io::Result<()> {
        let windows: Vec<Sender<Letter>> = hold(&self.watchers)
            .all
            .iter()
            .rev()
            .filter(|w| w.window)
            .map(|w| w.tx.clone())
            .collect();
        for window in windows {
            let (tx, delivered) = mpsc::channel();
            // One that was closed is found out only by writing to it.
            if window.send((Event::Show { view }, Some(tx))).is_ok()
                && delivered.recv_timeout(memory_client::SOON) == Ok(true)
            {
                return Ok(());
            }
        }
        let mut opened = hold(&self.opened);
        if opened.is_some_and(|at| at.elapsed() < OPENING) {
            return Ok(());
        }
        (self.world.open)(view)?;
        *opened = Some(Instant::now());
        Ok(())
    }

    /// The events from now on. The first is the state.
    pub fn watch(&self, window: bool) -> Receiver<Letter> {
        let (tx, rx) = mpsc::channel();
        // Both at once, so that no change falls between them.
        let state = hold(&self.state);
        let _ = tx.send((Event::State(state.clone()), None));
        let mut watchers = hold(&self.watchers);
        if window {
            let chats = Happened::Chats(watchers.chats.clone());
            let _ = tx.send((Event::Chat(chats), None));
        }
        watchers.all.push(Watcher { window, tx });
        rx
    }

    /// Pass on what a chat tells.
    fn chat_said(self: &Arc<Self>, said: Said) {
        match said {
            Said::Happened(happened) => {
                let mut watchers = hold(&self.watchers);
                let mut counted = false;
                if let Happened::Chats(chats) = &happened {
                    counted = Tally::of(chats) != Tally::of(&watchers.chats);
                    watchers.chats.clone_from(chats);
                }
                let tell = |w: &Watcher| {
                    !w.window || w.tx.send((Event::Chat(happened.clone()), None)).is_ok()
                };
                watchers.all.retain(tell);
                drop(watchers);
                if counted {
                    self.wake();
                }
            }
            Said::Learn => self.poke(),
            Said::Alert(alert) => {
                let looks = hold(&self.front).is_some_and(|until| Instant::now() < until);
                if looks || !Db::open(&self.file).is_ok_and(|db| db.notify()) {
                    return;
                }
                let (host, view) = (Arc::downgrade(self), View::Chat(alert.chat));
                let clicked = move || {
                    let Some(host) = host.upgrade() else { return };
                    // Not on the system's thread.
                    std::thread::spawn(move || {
                        if let Err(e) = host.show(view) {
                            eprintln!("the window could not be shown: {e}");
                        }
                    });
                };
                (self.world.notify)(alert, Box::new(clicked));
            }
        }
    }

    /// End the work: a run that goes on is stopped and written down.
    pub fn end(&self) {
        let chats = hold(&self.chats).take();
        drop(chats);
        *hold(&self.wake) = None;
        let service = hold(&self.service).take();
        drop(service);
        // Their connections close, which is how they find out.
        hold(&self.watchers).all.clear();
    }

    pub fn quit(&self) {
        (self.tell)(News::Quit);
    }

    /// Read the model, or let go of it, as the switch says.
    fn follow_switch(self: &Arc<Self>, on: bool) {
        let mut slot = hold(&self.model);
        if on == (slot.model != Model::Off) {
            return;
        }
        slot.turn += 1;
        if !on {
            slot.model = Model::Off;
            slot.embedder = None;
            drop(slot);
            self.embedder(None);
            return;
        }
        slot.model = if (self.world.downloaded)() {
            Model::Loading
        } else {
            Model::Downloading
        };
        let turn = slot.turn;
        let host = Arc::clone(self);
        std::thread::spawn(move || {
            let loaded = (host.world.load)();
            let mut slot = hold(&host.model);
            if slot.turn != turn {
                return;
            }
            match loaded {
                Ok(model) => {
                    slot.model = Model::Ready {
                        name: model.model().to_string(),
                        floor: model.floor(),
                        same: model.same(),
                    };
                    slot.embedder = Some(Arc::clone(&model));
                    drop(slot);
                    host.embedder(Some(model));
                }
                Err(why) => {
                    slot.model = Model::Failed { why };
                    drop(slot);
                }
            }
            host.wake();
        });
    }

    fn embedder(&self, model: Option<Arc<dyn Embedder>>) {
        if let Some(service) = &*hold(&self.service) {
            service.embedder(model);
        }
    }
}

/// Sees what changed, for the tray and for those who watch.
struct Eye {
    memory: Memory,
    version: Option<i64>,
    counted: Option<Instant>,
}

impl Eye {
    fn new(host: &Host) -> io::Result<Self> {
        Ok(Self {
            memory: Memory::open(&host.file, GLOBAL)?,
            version: None,
            counted: None,
        })
    }

    fn look(&mut self, host: &Arc<Host>) -> io::Result<()> {
        let db = self.memory.db();
        host.follow_switch(db.meaning());
        let mut state = host.state();
        state.version = VERSION.into();
        state.paused = db.paused();
        if let Some(service) = &*hold(&host.service) {
            let status = service.status();
            (state.doing, state.error, state.to_embed) =
                (status.doing, status.error, status.to_embed);
        }
        state.model = hold(&host.model).model.clone();
        state.chats = Tally::of(&hold(&host.watchers).chats);
        let version = Some(db.data_version()?);
        if self.version != version || self.counted.is_none_or(|at| at.elapsed() >= RECOUNT) {
            let day = today();
            let late = |t: &memory_core::tasks::Task| t.open() && t.overdue(day);
            state.overdue = db.tasks(None)?.iter().filter(|t| late(t)).count();
            state.spent = self.memory.spent_everywhere(midnight())?;
            // The user can change it in the system's settings too.
            state.at_login = None;
            self.version = version;
            self.counted = Some(Instant::now());
        }
        if state.at_login.is_none() {
            state.at_login = host.world.login.as_ref().map(|login| login.is_on());
        }
        let mut now = hold(&host.state);
        if *now == state {
            return Ok(());
        }
        now.clone_from(&state);
        let mut watchers = hold(&host.watchers);
        watchers
            .all
            .retain(|w| w.tx.send((Event::State(state.clone()), None)).is_ok());
        drop(watchers);
        drop(now);
        (host.tell)(News::State(Box::new(state)));
        Ok(())
    }
}
