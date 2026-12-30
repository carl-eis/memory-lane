//! The daemon over its real pipe or socket, in this process, with nothing real behind it.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use memory_client::{Ask, Daemon, Event, Lock, Model, SOON, State, View, Watch, running, stop};
use memory_core::chats::{Do, Happened, Item, Message, Status};
use memory_core::memory::{Agent, Embedder, WordHash};
use memory_core::tasks::{Task, YOU};
use memory_core::testing::{clear, db, scratch};
use memory_core::{Db, GLOBAL};
use memory_service::chats::Alert;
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
    opened: Arc<Mutex<Vec<View>>>,
    alerts: Arc<Mutex<Vec<Alert>>>,
    login: Arc<AtomicBool>,
    loads: Arc<AtomicUsize>,
    thread: Option<std::thread::JoinHandle<()>>,
    file: PathBuf,
}

fn start(file: &Path) -> Running {
    start_with(file, Programs::default())
}

fn start_with(file: &Path, agents: Programs) -> Running {
    let opened: Arc<Mutex<Vec<View>>> = Arc::default();
    let alerts: Arc<Mutex<Vec<Alert>>> = Arc::default();
    let told = Arc::clone(&alerts);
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
        open: Box::new(move |view| {
            windows.lock().unwrap().push(view);
            Ok(())
        }),
        agents: Arc::new(agents),
        // The user clicks at once.
        notify: Box::new(move |alert, clicked| {
            told.lock().unwrap().push(alert);
            clicked();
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
        alerts,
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
    let show = || {
        let ask = Ask::Show { view: View::Tasks };
        daemon.ask(&ask, SOON * 3).unwrap().unwrap()
    };
    // Something that only watches is no window.
    let mut watch = Watch::start(&file, false).unwrap();
    show();
    show();
    assert_eq!(
        *going.opened.lock().unwrap(),
        [View::Tasks],
        "not two at once"
    );
    let mut window = Watch::start(&file, true).unwrap();
    let mut closed = Watch::start(&file, true).unwrap();
    until(&mut window, "a state", |_| true);
    until(&mut closed, "a state", |_| true);
    drop(closed);
    // The system takes a moment to close it.
    std::thread::sleep(Duration::from_millis(300));
    show();
    loop {
        if let Event::Show { view } = window.wait().unwrap() {
            assert_eq!(view, View::Tasks);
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

/// A program that says what Claude Code would, whatever it is told.
fn stand_in(folder: &Path) -> PathBuf {
    let lines = [
        r#"{"type":"system","subtype":"init","session_id":"ses","model":"m"}"#,
        r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Hello."}]}}"#,
        r#"{"type":"result","subtype":"success","total_cost_usd":0.5}"#,
    ];
    if cfg!(windows) {
        let says: String = lines.iter().map(|l| format!("echo {l}\r\n")).collect();
        let file = folder.join("claude.cmd");
        let text = format!("@echo off\r\nset /p x=\r\n{says}ping -n 60 127.0.0.1 >nul\r\n");
        std::fs::write(&file, text).unwrap();
        return file;
    }
    let says: String = lines.iter().map(|l| format!("echo '{l}'\n")).collect();
    let file = folder.join("claude");
    std::fs::write(&file, format!("#!/bin/sh\nread x\n{says}sleep 60\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    file
}

#[test]
fn a_chat_goes_on_without_a_window_and_tells_when_it_is_done() {
    let root = scratch("daemon-chat");
    std::fs::create_dir_all(&root).unwrap();
    let file = db(&root);
    let agents = Programs {
        claude: Some(stand_in(&root)),
        ..Programs::default()
    };
    let going = start_with(&file, agents);
    let daemon = Daemon::new(&file);
    let project = Db::open(&file).unwrap().add_project(&root).unwrap().id;
    let new = |project| Ask::Chat {
        what: Do::New {
            project,
            task: None,
            agent: Some(Agent::ClaudeCode),
            draft: String::new(),
        },
    };
    assert!(daemon.ask(&new(GLOBAL), SOON).unwrap().is_err());
    let send = |chat| {
        let message = Message {
            text: "Hi".into(),
            ..Message::default()
        };
        let what = Do::Send { chat, message };
        daemon.ask(&Ask::Chat { what }, SOON).unwrap().unwrap();
    };
    let waited = |what: &str, right: &dyn Fn() -> bool| {
        let started = Instant::now();
        while !right() {
            assert!(started.elapsed() < Duration::from_secs(20), "never: {what}");
            std::thread::sleep(Duration::from_millis(30));
        }
    };
    let chat: i64 = daemon.get(&new(project), SOON).unwrap();
    send(chat);
    waited("a click", &|| {
        going.opened.lock().unwrap().contains(&View::Chat(chat))
    });
    assert_eq!(going.alerts.lock().unwrap()[0].text, "Hello.");
    waited("a mark", &|| daemon.state().unwrap().chats.unread == 1);

    // A window that comes later is told of it, and then of all that is new.
    let mut window = Watch::start(&file, true).unwrap();
    let on = Ask::Front { on: true };
    daemon.ask(&on, SOON).unwrap().unwrap();
    loop {
        if let Event::Chat(Happened::Chats(chats)) = window.wait().unwrap() {
            assert_eq!((chats[0].id, chats[0].cost), (chat, 0.5));
            break;
        }
    }
    let second: i64 = daemon.get(&new(project), SOON).unwrap();
    send(second);
    let mut said = false;
    loop {
        match window.wait().unwrap() {
            Event::Chat(Happened::Item { chat, item, .. }) if chat == second => {
                said |= item
                    == Item::Text {
                        text: "Hello.".into(),
                    };
            }
            Event::Chat(Happened::Chats(chats)) => {
                let it = chats.iter().find(|c| c.id == second).unwrap();
                if it.status == Status::Idle {
                    break;
                }
            }
            _ => {}
        }
    }
    assert!(said, "what was said comes before the end");
    std::thread::sleep(Duration::from_millis(200));
    let count = going.alerts.lock().unwrap().len();
    assert_eq!(count, 1, "nobody is notified of what they look at");
    drop((going, daemon));
    while window.wait().is_ok() {}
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
