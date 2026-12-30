//! Starting and stopping the daemon, and starting programs that outlive their starter.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::{Ask, Daemon, SOON, State, VERSION};

/// How long a daemon may take to start or to end.
const PATIENCE: Duration = Duration::from_secs(10);

/// A program of Memory Lane: they are installed in one folder.
pub fn beside(name: &str) -> io::Result<PathBuf> {
    let me = std::env::current_exe()?;
    let program = me.with_file_name(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    if program.is_file() {
        Ok(program)
    } else {
        Err(io::Error::other(format!(
            "`{name}` was not found beside {}",
            me.display()
        )))
    }
}

/// Do not pass this program's own input and output on to those it starts. What they are
/// given on purpose is a copy, and is not touched by this.
#[cfg(windows)]
fn keep_output() {
    use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
    use windows_sys::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };
    for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: both calls take plain values. A handle that is missing is refused, which
        // leaves nothing to do.
        unsafe {
            SetHandleInformation(GetStdHandle(which), HANDLE_FLAG_INHERIT, 0);
        }
    }
}

/// Start a program that goes on when this one ends, on the same database.
pub fn spawn(program: &Path, args: &[&str], file: &Path) -> io::Result<()> {
    let mut command = Command::new(program);
    command
        .args(args)
        .env("MEMORY_LANE_DB", file)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // The folder this was started in may be one that is to be removed.
    if let Some(folder) = program.parent() {
        command.current_dir(folder);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        command.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
        // Else it would hold this program's output open, and who reads that would wait
        // for as long as the daemon runs.
        keep_output();
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Ctrl+C in this one's terminal is not for it.
        command.process_group(0);
    }
    let mut child = command.spawn()?;
    // Waited for, so that no zombie stays on Unix.
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// Held by a daemon while it runs. The system lets go of it when the daemon dies.
pub struct Lock(#[allow(dead_code)] File);

impl Lock {
    pub fn take(file: &Path) -> io::Result<Option<Self>> {
        if let Some(folder) = file.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(file.with_extension("daemon.lock"))?;
        Ok(lock.try_lock().is_ok().then_some(Self(lock)))
    }
}

/// Whether a daemon runs for this database, or is still ending.
pub fn running(file: &Path) -> bool {
    // Looking must not leave a file behind.
    file.with_extension("daemon.lock").is_file() && Lock::take(file).is_ok_and(|l| l.is_none())
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) -> io::Result<()> {
    let until = Instant::now() + PATIENCE;
    while !done() {
        if Instant::now() > until {
            return Err(io::Error::other(format!("the daemon did not {what}")));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

/// End the daemon and wait until it is gone. `false` when none ran.
pub fn stop(file: &Path) -> io::Result<bool> {
    if !running(file) {
        return Ok(false);
    }
    // One that starts just now listens in a moment.
    let daemon = Daemon::new(file);
    let mut asked = false;
    wait_for("end", || {
        asked = asked || daemon.ask(&Ask::Quit, SOON).is_ok();
        !running(file)
    })?;
    Ok(true)
}

/// See to it that a daemon of this version runs, and return what it does.
pub fn ensure(file: &Path) -> io::Result<State> {
    let daemon = Daemon::new(file);
    match daemon.state() {
        Ok(state) if state.version == VERSION => return Ok(state),
        // Memory Lane was updated while it ran.
        Ok(_) => {
            stop(file)?;
        }
        Err(_) => {}
    }
    if !running(file) {
        spawn(&beside("memory-laned")?, &[], file)?;
    }
    let mut state = None;
    wait_for("start", || {
        state = daemon.state().ok();
        state.is_some()
    })?;
    state.ok_or_else(|| io::Error::other("the daemon did not start"))
}

/// Write a panic's message and where it happened to `crash.log` in the app's data folder, as
/// well as to the console. A release build has no console on Windows (`windows_subsystem`),
/// so a panic would close the program and say nothing.
pub fn log_panics(program: &'static str) {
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
            "[unix time {when}] {program} {VERSION} crashed: {info}\n{}\n\n",
            std::backtrace::Backtrace::force_capture(),
        );
        if let Ok(mut f) = File::options()
            .create(true)
            .append(true)
            .open(dir.join("crash.log"))
        {
            let _ = f.write_all(text.as_bytes());
        }
    }));
}
