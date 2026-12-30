//! How the desktop app and `mlane` talk to the daemon, `memory-laned`.
//!
//! The memories are not reached through it: every program opens the database itself, so all
//! of them work while the daemon is stopped. The daemon is asked for what only it has: the
//! embedding model, and what the background work is doing.
//!
//! A message is one line of JSON over a named pipe (Windows) or a Unix socket beside the
//! database. A connection either asks and is answered, one question at a time, or it
//! watches: after [`Ask::Watch`] only the daemon writes, an [`Event`] a line.

mod start;

use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use interprocess::local_socket::{Name, Stream, prelude::*};
use memory_core::chats::{Do, Happened, Tally};
use memory_core::memory::{Agent, Embedder};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use start::{Lock, beside, ensure, log_panics, running, spawn, stop};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// How long an answer is waited for that needs no work.
pub const SOON: Duration = Duration::from_secs(2);

/// The model for search by meaning.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "is")]
pub enum Model {
    #[default]
    Off,
    Downloading,
    Loading,
    Ready {
        name: String,
        /// The least likeness that counts as one.
        floor: f32,
        /// The likeness from which two statements say the same.
        same: f32,
    },
    Failed {
        why: String,
    },
}

/// What the daemon is doing.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub version: String,
    /// In a few words; empty when idle.
    pub doing: String,
    /// The last thing that went wrong.
    pub error: Option<String>,
    /// The texts that still have no vector.
    pub to_embed: usize,
    pub paused: bool,
    pub model: Model,
    /// What learning has spent today, in dollars.
    pub spent: f64,
    /// The open tasks whose day has passed.
    pub overdue: usize,
    /// Whether it starts at login. `None` where that cannot be told.
    pub at_login: Option<bool>,
    /// What the open chats are doing.
    pub chats: Tally,
}

/// What a window is to show.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum View {
    /// What it shows now.
    #[default]
    Window,
    /// The tasks of all projects.
    Tasks,
    Chats,
    Chat(i64),
}

impl View {
    /// As the desktop app's arguments.
    pub fn args(self) -> Vec<String> {
        match self {
            Self::Window => Vec::new(),
            Self::Tasks => vec!["--tasks".into()],
            Self::Chats => vec!["--chats".into()],
            Self::Chat(id) => vec!["--chat".into(), id.to_string()],
        }
    }

    pub fn from_args(args: impl Iterator<Item = String>) -> Self {
        let args: Vec<String> = args.collect();
        let has = |flag: &str| args.iter().position(|arg| arg == flag);
        if let Some(at) = has("--chat")
            && let Some(id) = args.get(at + 1).and_then(|id| id.parse().ok())
        {
            Self::Chat(id)
        } else if has("--chats").is_some() {
            Self::Chats
        } else if has("--tasks").is_some() {
            Self::Tasks
        } else {
            Self::Window
        }
    }
}

/// A question or a wish.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "ask")]
pub enum Ask {
    /// Answered with a [`State`].
    State,
    /// Send events from now on. `window` marks a window that can be brought to the front.
    Watch {
        window: bool,
    },
    /// Something changed: look for work now.
    Poke,
    Pause {
        on: bool,
    },
    AtLogin {
        on: bool,
    },
    /// Answered with a vector for each text.
    Embed {
        texts: Vec<String>,
    },
    /// Answered with why the agent cannot learn with this model, or null.
    NotReady {
        agent: Agent,
        model: String,
    },
    /// Bring the window to the front, or open one.
    Show {
        view: View,
    },
    /// Something about a chat. [`Do::New`] is answered with its number.
    Chat {
        what: Do,
    },
    /// Whether a window is what the user looks at: they are not notified then. It is said
    /// again now and then, so that a window that crashed does not count for long.
    Front {
        on: bool,
    },
    /// End the daemon. A run that goes on is stopped.
    Quit,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Event {
    State(State),
    /// Come to the front.
    Show {
        view: View,
    },
    /// Told to windows only.
    Chat(Happened),
    /// Nothing happened. Sent now and then, to find out who is gone.
    StillHere,
}

pub type Answer = Result<Value, String>;

/// Where the daemon of a database listens.
pub fn name(file: &Path) -> io::Result<Name<'static>> {
    #[cfg(windows)]
    {
        use interprocess::local_socket::GenericNamespaced;
        // The same file may be named in several ways.
        let whole = whole(file).to_string_lossy().to_lowercase();
        // FNV-1a: the same in every build, unlike the standard library's hash.
        let hash = whole.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, b| {
            (hash ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
        });
        format!("memory-lane-{hash:016x}").to_ns_name::<GenericNamespaced>()
    }
    #[cfg(not(windows))]
    {
        use interprocess::local_socket::GenericFilePath;
        whole(file)
            .with_extension("sock")
            .to_fs_name::<GenericFilePath>()
    }
}

/// A file's path without links and dots. The file itself may not be there yet.
fn whole(file: &Path) -> PathBuf {
    let folder = file.parent().and_then(|f| f.canonicalize().ok());
    match (folder, file.file_name()) {
        (Some(folder), Some(name)) => folder.join(name),
        _ => file.to_path_buf(),
    }
}

/// Write one message.
pub fn write_line(to: &mut impl Write, message: &impl Serialize) -> io::Result<()> {
    let mut line = serde_json::to_vec(message)?;
    line.push(b'\n');
    to.write_all(&line)?;
    to.flush()
}

/// Read one message. An ended connection is an error.
pub fn read_line<T: DeserializeOwned>(from: &mut impl BufRead) -> io::Result<T> {
    let mut line = String::new();
    if from.read_line(&mut line)? == 0 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(serde_json::from_str(&line)?)
}

type Question = (Ask, Sender<io::Result<Answer>>);

/// The daemon of a database, as another program sees it. It connects when it is first
/// asked, and again when the daemon was started anew.
///
/// The connection belongs to a thread, so that a daemon that hangs is waited for only as
/// long as the asker likes: a pipe has no timeout of its own.
pub struct Daemon {
    file: PathBuf,
    line: Mutex<Option<Sender<Question>>>,
}

impl Daemon {
    pub fn new(file: &Path) -> Self {
        Self {
            file: file.to_path_buf(),
            line: Mutex::default(),
        }
    }

    fn connect(&self) -> Sender<Question> {
        let (tx, rx) = mpsc::channel::<Question>();
        let file = self.file.clone();
        std::thread::spawn(move || {
            let mut stream = None;
            for (ask, answer) in rx {
                let mut go = || {
                    let stream = match &mut stream {
                        Some(stream) => stream,
                        none => none.insert(BufReader::new(Stream::connect(name(&file)?)?)),
                    };
                    write_line(stream.get_mut(), &ask)?;
                    read_line(stream)
                };
                let said = go();
                let ended = said.is_err();
                if answer.send(said).is_err() || ended {
                    return;
                }
            }
        });
        tx
    }

    /// Ask, and wait for the answer. An error of the connection means that no daemon runs,
    /// or none that answers in time; what the daemon itself refuses is in the [`Answer`].
    pub fn ask(&self, ask: &Ask, wait: Duration) -> io::Result<Answer> {
        let mut line = self
            .line
            .lock()
            .map_err(|_| io::Error::other("a question to the daemon failed"))?;
        loop {
            let old = line.is_some();
            let to = line.get_or_insert_with(|| self.connect());
            let (tx, rx) = mpsc::channel();
            let said = if to.send((ask.clone(), tx)).is_ok() {
                rx.recv_timeout(wait)
            } else {
                Err(RecvTimeoutError::Disconnected)
            };
            let error = match said {
                Ok(Ok(answer)) => return Ok(answer),
                Ok(Err(e)) => e,
                Err(RecvTimeoutError::Disconnected) => io::ErrorKind::ConnectionReset.into(),
                Err(RecvTimeoutError::Timeout) => {
                    *line = None;
                    return Err(io::ErrorKind::TimedOut.into());
                }
            };
            *line = None;
            // The daemon it was connected to may be gone, and another one there.
            if !old {
                return Err(error);
            }
        }
    }

    /// Ask for something that is answered with a `T`.
    pub fn get<T: DeserializeOwned>(&self, ask: &Ask, wait: Duration) -> io::Result<T> {
        let answer = self.ask(ask, wait)?.map_err(io::Error::other)?;
        Ok(serde_json::from_value(answer)?)
    }

    pub fn state(&self) -> io::Result<State> {
        self.get(&Ask::State, SOON)
    }

    /// The daemon's model, when it is read.
    pub fn embedder(self: &Arc<Self>, model: &Model) -> Option<Remote> {
        let Model::Ready { name, floor, same } = model else {
            return None;
        };
        Some(Remote {
            daemon: Arc::clone(self),
            name: name.clone(),
            floor: *floor,
            same: *same,
        })
    }
}

/// The daemon's embedding model.
pub struct Remote {
    daemon: Arc<Daemon>,
    name: String,
    floor: f32,
    same: f32,
}

impl Embedder for Remote {
    fn model(&self) -> &str {
        &self.name
    }

    fn floor(&self) -> f32 {
        self.floor
    }

    fn same(&self) -> f32 {
        self.same
    }

    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
        // A search waits for a moment and then goes by words alone. Many texts take longer.
        let wait = SOON + Duration::from_secs(texts.len() as u64);
        let ask = Ask::Embed {
            texts: texts.to_vec(),
        };
        let vectors: Vec<Vec<f32>> = self.daemon.get(&ask, wait).map_err(|e| e.to_string())?;
        if vectors.len() == texts.len() {
            Ok(vectors)
        } else {
            Err("the daemon gave too few vectors".into())
        }
    }
}

/// The events of a daemon.
pub struct Watch(BufReader<Stream>);

impl Watch {
    pub fn start(file: &Path, window: bool) -> io::Result<Self> {
        let mut stream = BufReader::new(Stream::connect(name(file)?)?);
        write_line(stream.get_mut(), &Ask::Watch { window })?;
        Ok(Self(stream))
    }

    /// Wait for the next event. An error means that the daemon is gone.
    pub fn wait(&mut self) -> io::Result<Event> {
        read_line(&mut self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_are_one_line_and_an_old_state_is_still_read() {
        let mut line = Vec::new();
        let ask = Ask::Embed {
            texts: vec!["two\nlines".into()],
        };
        write_line(&mut line, &ask).unwrap();
        assert_eq!(line.iter().filter(|b| **b == b'\n').count(), 1);
        assert_eq!(read_line::<Ask>(&mut line.as_slice()).unwrap(), ask);
        // A daemon of another version may leave something out.
        let state: State = serde_json::from_str(r#"{"doing":"x","new":1}"#).unwrap();
        assert_eq!(state.doing, "x");
        assert_eq!(state.model, Model::Off);
    }

    #[test]
    fn a_view_goes_through_the_arguments() {
        for view in [View::Window, View::Tasks, View::Chats, View::Chat(7)] {
            assert_eq!(View::from_args(view.args().into_iter()), view);
        }
        let what = Do::Answer {
            chat: 1,
            ask: "a".into(),
            decision: memory_core::chats::Decision::Allow,
        };
        let mut line = Vec::new();
        write_line(&mut line, &Ask::Chat { what: what.clone() }).unwrap();
        let read: Ask = read_line(&mut line.as_slice()).unwrap();
        assert_eq!(read, Ask::Chat { what });
    }

    #[test]
    fn without_a_daemon_the_answer_is_an_error_at_once() {
        let folder = memory_core::testing::scratch("client");
        let daemon = Daemon::new(&folder.join("memory.db"));
        let started = std::time::Instant::now();
        assert!(daemon.state().is_err());
        assert!(daemon.state().is_err());
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(!running(&folder.join("memory.db")));
        memory_core::testing::clear(&folder);
    }
}
