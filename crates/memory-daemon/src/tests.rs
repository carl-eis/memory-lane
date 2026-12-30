//! The daemon over its real pipe or socket, in this process, with nothing real behind it.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use memory_client::{Ask, Daemon, Event, Lock, Model, SOON, State, Watch, running, stop};
use memory_core::memory::{Agent, Embedder, WordHash};
use memory_core::tasks::{Task, YOU};
use memory_core::testing::{clear, db, scratch};
use memory_core::{Db, GLOBAL};
use memory_service::extract::Programs;

use crate::AtLogin;
use crate::host::{Host, Login, News, World};
use crate::server::Server;

struct Switch(Arc<AtomicBool>);

impl Login for Switch {
    fn is_on(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    fn set(&self, on: bool) -> Result<(), String> {
        self.0.store(on, Ordering::SeqCst);
        Ok(())
    }
}

/// A daemon without a tray, which ends when it is told to.
struct Running {
    opened: Arc<Mutex<Vec<bool>>>,
    login: Arc<AtomicBool>,
    loads: Arc<AtomicUsize>,
    thread: Option<std::thread::JoinHandle<()>>,
    file: PathBuf,
}

fn start(file: &Path) -> Running {
    let opened: Arc<Mutex<Vec<bool>>> = Arc::default();
    let login = Arc::new(AtomicBool::new(false));
    let loads = Arc::new(AtomicUsize::new(0));
    let (windows, tries) = (Arc::clone(&opened), Arc::clone(&loads));
    let world = World {
        runner: Arc::new(Programs::default()),
        downloaded: || true,
        // The first time it fails.
        load: Box::new(move || {
            if tries.fetch_add(1, Ordering::SeqCst) == 0 {
                return Err("no network".into());
            }
            Ok(Arc::new(WordHash) as Arc<dyn Embedder>)
        }),
        open: Box::new(move |tasks| {
            windows.lock().unwrap().push(tasks);
            Ok(())
        }),
        login: Some(Box::new(Switch(Arc::clone(&login)))),
    };
    let lock = Lock::take(file).unwrap().expect("no other runs");
    let (tx, rx) = std::sync::mpsc::channel();
    let host = Host::start(file, world, move |news| {
        let _ = tx.send(news);
    })
    .unwrap();
    let server = Server::start(file, &host).unwrap();
    let thread = std::thread::spawn(move || {
        while !matches!(rx.recv().unwrap(), News::Quit) {}
        host.end();
        drop((server, lock));
    });
    Running {
        opened,
        login,
        loads,
        thread: Some(thread),
        file: file.to_path_buf(),
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(thread) = self.thread.take() {
            let _ = stop(&self.file);
            let _ = thread.join();
        }
    }
}

/// Read events until the state is as it should be.
fn until(watch: &mut Watch, what: &str, right: impl Fn(&State) -> bool) -> State {
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(10) {
        if let Event::State(state) = watch.wait().unwrap()
            && right(&state)
        {
            return state;
        }
    }
    panic!("never: {what}");
}

#[test]
fn it_tells_what_changes_and_does_what_it_is_asked() {
    let root = scratch("daemon");
    let file = db(&root);
    let daemon = Arc::new(Daemon::new(&file));
    assert!(daemon.state().is_err() && !running(&file));
    let going = start(&file);
    assert!(running(&file));
    assert!(Lock::take(&file).unwrap().is_none(), "there is one at most");
    let mut watch = Watch::start(&file, false).unwrap();
    let state = until(&mut watch, "the first state", |_| true);
    assert_eq!((state.model, state.at_login), (Model::Off, Some(false)));

    // What other programs write is seen.
    let db = Db::open(&file).unwrap();
    let board = db.board(GLOBAL).unwrap();
    let mut task = Task::new(GLOBAL, "Renew the domain", YOU, &board.lanes[0]);
    task.due = Some("2020-01-01".parse().unwrap());
    db.add_task(&mut task).unwrap();
    until(&mut watch, "an overdue task", |s| s.overdue == 1);

    daemon.ask(&Ask::Pause { on: true }, SOON).unwrap().unwrap();
    assert!(db.paused());
    until(&mut watch, "a pause", |s| s.paused);
    daemon
        .ask(&Ask::AtLogin { on: true }, SOON)
        .unwrap()
        .unwrap();
    until(&mut watch, "at login", |s| s.at_login == Some(true));
    assert!(going.login.load(Ordering::SeqCst));

    // The model is read when the switch says so, and tried again when it failed.
    let ask = Ask::Embed {
        texts: vec!["a".into()],
    };
    assert!(daemon.ask(&ask, SOON).unwrap().is_err());
    db.set_meaning(true).unwrap();
    until(
        &mut watch,
        "a failure",
        |s| matches!(&s.model, Model::Failed { why } if why == "no network"),
    );
    daemon.ask(&Ask::Poke, SOON).unwrap().unwrap();
    let state = until(&mut watch, "a model", |s| {
        matches!(s.model, Model::Ready { .. })
    });
    let remote = daemon.embedder(&state.model).unwrap();
    let texts = ["one text".to_string(), "another".to_string()];
    let (here, there) = (
        WordHash.embed(&texts).unwrap(),
        remote.embed(&texts).unwrap(),
    );
    assert_eq!((here, WordHash.floor()), (there, remote.floor()));
    assert_eq!(remote.same(), WordHash.same());
    db.set_meaning(false).unwrap();
    until(&mut watch, "no model", |s| s.model == Model::Off);
    assert!(remote.embed(&texts).is_err());
    assert_eq!(going.loads.load(Ordering::SeqCst), 2);

    let why: Option<String> = daemon
        .get(
            &Ask::NotReady {
                agent: Agent::Opencode,
                model: String::new(),
            },
            SOON,
        )
        .unwrap();
    assert!(why.unwrap().contains("not found"));

    // Those who watch and those who ask find out that it ended.
    assert!(stop(&file).unwrap());
    assert!(!running(&file) && !stop(&file).unwrap());
    while watch.wait().is_ok() {}
    assert!(daemon.state().is_err());
    drop((going, db));

    // One that asked before finds the next daemon.
    let going = start(&file);
    assert!(daemon.state().unwrap().paused, "a pause lasts");
    drop((going, daemon));
    clear(&root);
}

#[test]
fn a_window_that_is_open_comes_to_the_front_and_else_one_is_opened() {
    let root = scratch("daemon-show");
    let file = db(&root);
    let going = start(&file);
    let daemon = Daemon::new(&file);
    let show = |tasks| daemon.ask(&Ask::Show { tasks }, SOON * 3).unwrap().unwrap();
    // Something that only watches is no window.
    let mut watch = Watch::start(&file, false).unwrap();
    show(true);
    show(true);
    assert_eq!(*going.opened.lock().unwrap(), [true], "not two at once");
    let mut window = Watch::start(&file, true).unwrap();
    let mut closed = Watch::start(&file, true).unwrap();
    until(&mut window, "a state", |_| true);
    until(&mut closed, "a state", |_| true);
    drop(closed);
    // The system takes a moment to close it.
    std::thread::sleep(Duration::from_millis(300));
    show(true);
    loop {
        if let Event::Show { tasks } = window.wait().unwrap() {
            assert!(tasks);
            break;
        }
    }
    assert_eq!(going.opened.lock().unwrap().len(), 1);
    drop((going, daemon));
    // A pipe closes on Windows when all in it is read. The threads that wait for that are
    // shared by both ends here, so one that is not read would hold up the other test.
    for watch in [&mut watch, &mut window] {
        while watch.wait().is_ok() {}
    }
    clear(&root);
}

/// Writes to the system's own list, under another name. Run it by hand:
/// `cargo test -p memory-daemon -- --ignored`.
#[test]
#[ignore = "changes what starts at login, for a moment"]
fn starting_at_login_is_written_and_taken_back() {
    let login = AtLogin::new("Memory Lane test").unwrap();
    assert!(!login.is_on());
    login.set(true).unwrap();
    let on = login.is_on();
    login.set(false).unwrap();
    assert!(on && !login.is_on());
}
