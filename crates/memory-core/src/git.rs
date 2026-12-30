//! What is asked of git. Every answer is optional: a project need not be in a repository.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Keep a console window from flashing up when a program is started from a program without one.
pub fn quiet(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    #[cfg(not(windows))]
    let _ = command;
}

/// Run git in `folder` and return what it printed, or `None` when it failed or is not there.
fn run(folder: &Path, args: &[&str]) -> Option<String> {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(folder)
        // Names are printed as they are, not quoted and escaped.
        .args(["-c", "core.quotepath=off"])
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::piped());
    quiet(&mut command);
    let output = command.output().ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn folder(out: &str) -> Option<PathBuf> {
    let dir = PathBuf::from(out.trim_end_matches(['\r', '\n']));
    dir.is_dir().then_some(dir)
}

/// The top folder of the checkout `folder` is in.
pub fn top(dir: &Path) -> Option<PathBuf> {
    folder(&run(dir, &["rev-parse", "--show-toplevel"])?)
}

/// The main folder of the repository `folder` is in, which all its worktrees share. A bare
/// repository is its own.
pub fn repository(dir: &Path) -> Option<PathBuf> {
    let common = folder(&run(
        dir,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?)?;
    if common.file_name().is_some_and(|n| n == ".git") {
        common.parent().map(Path::to_path_buf)
    } else {
        Some(common)
    }
}

/// The branch, or `None` when detached.
pub fn branch(dir: &Path) -> Option<String> {
    run(dir, &["symbolic-ref", "--short", "-q", "HEAD"]).map(|out| out.trim().to_string())
}

/// The commit `HEAD` is at.
pub fn head(dir: &Path) -> Option<String> {
    run(dir, &["rev-parse", "HEAD"]).map(|out| out.trim().to_string())
}

/// Every file git knows or would add, from `dir`, with `/`. Ignored files are left out.
pub fn files(dir: &Path) -> Option<Vec<String>> {
    run(dir, &["ls-files", "-z", "-co", "--exclude-standard"]).map(|out| {
        out.split('\0')
            .filter(|f| !f.is_empty())
            .map(str::to_string)
            .collect()
    })
}

/// Whether git has `path` in its index. A file that was just made does not.
pub fn tracked(dir: &Path, path: &str) -> bool {
    run(dir, &["ls-files", "--error-unmatch", "--", path]).is_some()
}

/// When each document of the checkout was last committed, in seconds since 1970. One pass
/// over the history; a file that was never committed is not in the map.
pub fn document_dates(dir: &Path) -> HashMap<String, i64> {
    let mut dates = HashMap::new();
    let Some(out) = run(
        dir,
        &[
            "log",
            "--format=%x01%ct",
            "--name-only",
            "--no-renames",
            "--relative",
            "--",
            "*.md",
            "*.markdown",
            "*.mdx",
        ],
    ) else {
        return dates;
    };
    let mut at = 0_i64;
    for line in out.lines() {
        if let Some(stamp) = line.strip_prefix('\u{1}') {
            at = stamp.trim().parse().unwrap_or(0);
        } else if !line.trim().is_empty() {
            // The log is newest first: the first time a file is named is its last commit.
            dates.entry(line.trim().to_string()).or_insert(at);
        }
    }
    dates
}
