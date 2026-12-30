//! Helpers for tests, here and in the crates on top of this one.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use crate::Memory;

/// A fresh, empty folder under the system's temporary folder. What earlier runs of the tests
/// left there is removed once it is an hour old.
pub fn scratch(name: &str) -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let all = std::env::temp_dir().join("memory-lane-tests");
    if n == 0 {
        let old = |entry: &std::fs::DirEntry| {
            entry
                .metadata()
                .and_then(|m| m.modified())
                .is_ok_and(|at| at.elapsed().is_ok_and(|age| age.as_secs() > 3600))
        };
        for entry in std::fs::read_dir(&all).into_iter().flatten().flatten() {
            if old(&entry) {
                clear(&entry.path());
            }
        }
    }
    let dir = all.join(format!("{name}-{}-{n}", std::process::id()));
    clear(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    crate::projects::real(&dir)
}

/// Remove what a test left in a [`scratch`] folder. The database must be closed: Windows
/// keeps a folder with an open file.
pub fn clear(dir: &Path) {
    let _ = std::fs::remove_dir_all(dir);
}

/// Write `text` to `path` under `root`, creating its folders.
pub fn write(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// The database a test keeps for the project folder `root`: a file of its own.
pub fn db(root: &Path) -> PathBuf {
    root.join(".test-data").join(crate::db::DB_FILE)
}

/// The memory of the project at `root`, in the test's own database.
pub fn open(root: &Path) -> std::io::Result<Memory> {
    Memory::of_folder(&db(root), root)
}
