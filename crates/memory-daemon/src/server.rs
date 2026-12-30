//! Listens for the desktop app and `mlane`, on the pipe or socket of the database.
//!
//! Only programs of the same user can connect: a socket is in the user's own folder, and a
//! Windows pipe can be written to only by who made it (and administrators).

use std::io::{self, BufReader};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::time::Duration;

use interprocess::local_socket::{Listener, ListenerOptions, Stream, prelude::*};
use memory_client::{Answer, Ask, Event, name, read_line, write_line};
use serde_json::json;

use crate::host::Host;

/// How often one who watches hears something, so that who is gone is found out.
const BEAT: Duration = Duration::from_secs(20);

/// Listens until it is dropped.
pub struct Server {
    file: PathBuf,
    ended: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Server {
    /// The caller holds the database's [`memory_client::Lock`], so a socket that is there
    /// was left by a daemon that died.
    pub fn start(file: &Path, host: &Arc<Host>) -> io::Result<Self> {
        let listener = ListenerOptions::new()
            .name(name(file)?)
            .try_overwrite(true)
            .create_sync()?;
        let ended = Arc::new(AtomicBool::new(false));
        let (host, over) = (Arc::clone(host), Arc::clone(&ended));
        let thread = std::thread::Builder::new()
            .name("server".into())
            .spawn(move || listen(&listener, &host, &over))?;
        Ok(Self {
            file: file.to_path_buf(),
            ended,
            thread: Some(thread),
        })
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.ended.store(true, Ordering::SeqCst);
        // The thread waits for someone to connect.
        let woken = name(&self.file).and_then(Stream::connect);
        if let (Ok(_), Some(thread)) = (woken, self.thread.take()) {
            let _ = thread.join();
        }
    }
}

fn listen(listener: &Listener, host: &Arc<Host>, ended: &AtomicBool) {
    for stream in listener.incoming() {
        if ended.load(Ordering::SeqCst) {
            return;
        }
        match stream {
            Ok(stream) => {
                let host = Arc::clone(host);
                std::thread::spawn(move || {
                    // An error is the other's end, which needs no word.
                    let _ = serve(BufReader::new(stream), &host);
                });
            }
            Err(e) => {
                eprintln!("a connection failed: {e}");
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

fn serve(mut stream: BufReader<Stream>, host: &Arc<Host>) -> io::Result<()> {
    loop {
        let ask = match read_line::<Ask>(&mut stream) {
            Ok(ask) => ask,
            // What a newer program asks for is refused, and the next question heard.
            Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                let no: Answer = Err(format!("The daemon does not know this: {e}"));
                write_line(stream.get_mut(), &no)?;
                continue;
            }
            Err(e) => return Err(e),
        };
        if host.ended() {
            // The connection closes: who asks looks for the next daemon.
            return Ok(());
        }
        match ask {
            Ask::Watch { window } => return watch(stream.get_mut(), host, window),
            Ask::Quit => {
                let yes: Answer = Ok(json!(null));
                let told = write_line(stream.get_mut(), &yes);
                host.quit();
                return told;
            }
            ask => write_line(stream.get_mut(), &host.answer(ask))?,
        }
    }
}

fn watch(stream: &mut Stream, host: &Host, window: bool) -> io::Result<()> {
    let events = host.watch(window);
    loop {
        let (event, delivered) = match events.recv_timeout(BEAT) {
            Ok(letter) => letter,
            Err(RecvTimeoutError::Timeout) => (Event::StillHere, None),
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        };
        let told = write_line(stream, &event);
        if let Some(delivered) = delivered {
            let _ = delivered.send(told.is_ok());
        }
        told?;
    }
}
