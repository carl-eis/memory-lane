//! The database: one SQLite file for every project, `memory.db` in the app's data folder.
//!
//! The desktop app, the CLI and an MCP server for each agent all have the file open at once.
//! It is in WAL mode, so a reader never waits for a writer, and every write that depends on
//! what it read first runs in [`Db::atomic`], which takes the write lock before reading.

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, TransactionBehavior};

/// The database's file name.
pub const DB_FILE: &str = "memory.db";

/// The schema, one step per version. A step is never changed once released: a new one is
/// added, and `PRAGMA user_version` says how many a database has had.
const MIGRATIONS: &[&str] = &[
    crate::memory::SCHEMA,
    crate::tasks::SCHEMA,
    crate::chats::SCHEMA,
];

/// SQLite's error as this crate reports its own.
pub fn error(e: rusqlite::Error) -> io::Error {
    io::Error::other(e)
}

/// Where the database is: `MEMORY_LANE_DB` when it is set, else in [`crate::data_dir`].
pub fn default_file() -> io::Result<PathBuf> {
    if let Some(file) = std::env::var_os("MEMORY_LANE_DB").filter(|f| !f.is_empty()) {
        return Ok(PathBuf::from(file));
    }
    crate::data_dir()
        .map(|dir| dir.join(DB_FILE))
        .ok_or_else(|| io::Error::other("the user's data folder was not found"))
}

/// An open connection.
pub struct Db {
    conn: Connection,
}

impl Db {
    /// Open the database, making it when it is not there.
    pub fn open(file: &Path) -> io::Result<Self> {
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut conn = Connection::open(file).map_err(error)?;
        conn.busy_timeout(Duration::from_secs(10)).map_err(error)?;
        // A transaction that reads and then writes must not find the file changed between.
        conn.set_transaction_behavior(TransactionBehavior::Immediate);
        conn.pragma_update(None, "foreign_keys", true)
            .map_err(error)?;
        let mode: String = conn
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .map_err(error)?;
        if mode != "wal" {
            conn.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()))
                .map_err(error)?;
        }
        // Safe from corruption in WAL mode; a power cut may lose the last commits.
        conn.pragma_update(None, "synchronous", "NORMAL")
            .map_err(error)?;
        Self::migrate(&mut conn)?;
        Ok(Self { conn })
    }

    fn version(conn: &Connection) -> io::Result<usize> {
        conn.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
            .map(|v| usize::try_from(v).unwrap_or(usize::MAX))
            .map_err(error)
    }

    fn migrate(conn: &mut Connection) -> io::Result<()> {
        let version = Self::version(conn)?;
        if version == MIGRATIONS.len() {
            return Ok(());
        }
        if version > MIGRATIONS.len() {
            return Err(io::Error::other(
                "the database was written by a later version of Memory Lane",
            ));
        }
        let tx = conn.transaction().map_err(error)?;
        // Another process may have done it while this one waited for the lock.
        let version = Self::version(&tx)?;
        for (n, step) in MIGRATIONS.iter().enumerate().skip(version) {
            tx.execute_batch(step).map_err(error)?;
            tx.pragma_update(
                None,
                "user_version",
                i64::try_from(n + 1).unwrap_or(i64::MAX),
            )
            .map_err(error)?;
        }
        tx.commit().map_err(error)
    }

    pub(crate) fn conn(&self) -> &Connection {
        &self.conn
    }

    pub(crate) fn conn_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }

    /// The folder the database is in, with what is kept beside it.
    pub fn folder(&self) -> PathBuf {
        self.conn
            .path()
            .and_then(|file| Path::new(file).parent())
            .unwrap_or(Path::new("."))
            .to_path_buf()
    }

    /// Run `work` with the write lock held: all of it is written, or none. Inside another
    /// call it is part of that one.
    pub(crate) fn atomic<T>(&self, work: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
        if !self.conn.is_autocommit() {
            return work();
        }
        self.conn.execute_batch("BEGIN IMMEDIATE").map_err(error)?;
        match work() {
            Ok(done) => match self.conn.execute_batch("COMMIT").map_err(error) {
                Ok(()) => Ok(done),
                Err(e) => {
                    let _ = self.conn.execute_batch("ROLLBACK");
                    Err(e)
                }
            },
            Err(e) => {
                let _ = self.conn.execute_batch("ROLLBACK");
                Err(e)
            }
        }
    }

    /// A number that changes when another connection, of any process, has written.
    pub fn data_version(&self) -> io::Result<i64> {
        self.conn
            .query_row("PRAGMA data_version", [], |row| row.get(0))
            .map_err(error)
    }

    /// A setting of the app, not of one project.
    pub fn app_setting(&self, key: &str) -> io::Result<Option<String>> {
        self.conn
            .query_row("SELECT value FROM app WHERE key = ?1", [key], |row| {
                row.get(0)
            })
            .optional()
            .map_err(error)
    }

    pub fn set_app_setting(&self, key: &str, value: &str) -> io::Result<()> {
        self.conn
            .execute(
                "INSERT INTO app (key, value) VALUES (?1, ?2)
                 ON CONFLICT (key) DO UPDATE SET value = ?2",
                [key, value],
            )
            .map(|_| ())
            .map_err(error)
    }

    /// Whether search by meaning is on: the embedding model is used, and downloaded when it
    /// is not there.
    pub fn meaning(&self) -> bool {
        self.app_setting("meaning")
            .is_ok_and(|v| v.as_deref() == Some("on"))
    }

    pub fn set_meaning(&self, on: bool) -> io::Result<()> {
        self.set_app_setting("meaning", if on { "on" } else { "off" })
    }

    /// Whether the user put off the background work: indexing, vectors and learning.
    pub fn paused(&self) -> bool {
        self.app_setting("paused")
            .is_ok_and(|v| v.as_deref() == Some("on"))
    }

    pub fn set_paused(&self, on: bool) -> io::Result<()> {
        self.set_app_setting("paused", if on { "on" } else { "off" })
    }
}
