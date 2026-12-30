//! Memory: what is remembered about a project, kept in the database ([`crate::db`]).
//!
//! - **Sources and chunks.** Every document is cut at its headings; a chunk is one section,
//!   with its hash, indexed for full-text search.
//! - **Links** between the things of the project (a document names a file), worked out with
//!   no model.
//! - **Records**: short statements (a decision, a rule, a fact) with their reason and the
//!   passage they rest on, linked to the things they are about. A record that a newer one
//!   contradicts is closed and points at its replacement; it is never deleted by that.
//! - **Vectors**: one per chunk and record, from an [`Embedder`], kept as a BLOB of `f32`
//!   and compared in Rust.
//! - **Origins**: where a file an agent wrote came from.
//! - **Jobs and runs**: the ingest jobs, and each run of the extractor with its cost.
//!
//! A [`Memory`] is one project's view of the database. Its searches see the global project
//! too, or every project when asked. Nothing here calls a model: agents and the extractor
//! propose, and [`Memory::remember`] decides what is written.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io;
use std::path::Path;

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::db::{Db, error};
use crate::docs::Section;
use crate::projects::{GLOBAL, Project};
use crate::tasks::Task;

pub mod transfer;

/// The tables: the database's first schema step.
pub const SCHEMA: &str = "
    CREATE TABLE app      (key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;
    CREATE TABLE projects (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL,
                           root TEXT UNIQUE, created INTEGER NOT NULL,
                           settings TEXT NOT NULL DEFAULT '{}');
    INSERT INTO projects (id, name, root, created) VALUES (1, 'Global', NULL, 0);

    CREATE TABLE mem_sources (id INTEGER PRIMARY KEY,
                              project INTEGER NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
                              kind TEXT NOT NULL, key TEXT NOT NULL,
                              hash TEXT NOT NULL, dated INTEGER NOT NULL DEFAULT 0,
                              UNIQUE (project, kind, key));
    CREATE TABLE mem_chunks  (id INTEGER PRIMARY KEY,
                              source INTEGER NOT NULL REFERENCES mem_sources (id) ON DELETE CASCADE,
                              ord INTEGER NOT NULL, heading TEXT NOT NULL, line INTEGER NOT NULL,
                              text TEXT NOT NULL, hash TEXT NOT NULL,
                              extracted INTEGER NOT NULL DEFAULT 0);
    CREATE INDEX mem_chunks_source ON mem_chunks (source);
    CREATE VIRTUAL TABLE mem_chunks_fts USING fts5(heading, text, content='mem_chunks',
                                                   content_rowid='id');
    CREATE TRIGGER mem_chunks_ai AFTER INSERT ON mem_chunks BEGIN
        INSERT INTO mem_chunks_fts (rowid, heading, text) VALUES (new.id, new.heading, new.text);
    END;
    CREATE TRIGGER mem_chunks_ad AFTER DELETE ON mem_chunks BEGIN
        INSERT INTO mem_chunks_fts (mem_chunks_fts, rowid, heading, text)
            VALUES ('delete', old.id, old.heading, old.text);
        DELETE FROM mem_vectors WHERE kind = 'chunk' AND id = old.id;
    END;

    -- AUTOINCREMENT: agents keep a record's id, so it is never given to another one.
    CREATE TABLE mem_records (id INTEGER PRIMARY KEY AUTOINCREMENT,
                              project INTEGER NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
                              kind TEXT NOT NULL, text TEXT NOT NULL,
                              why TEXT NOT NULL DEFAULT '', origin TEXT NOT NULL,
                              sources TEXT NOT NULL DEFAULT '[]', chunk INTEGER,
                              created INTEGER NOT NULL, dated INTEGER NOT NULL,
                              state TEXT NOT NULL DEFAULT 'current', closed_at INTEGER,
                              replaced_by INTEGER, closed_by_job INTEGER,
                              pinned INTEGER NOT NULL DEFAULT 0,
                              edited INTEGER NOT NULL DEFAULT 0,
                              job INTEGER, session TEXT);
    CREATE INDEX mem_records_project ON mem_records (project, state);
    CREATE VIRTUAL TABLE mem_records_fts USING fts5(text, why, content='mem_records',
                                                    content_rowid='id');
    CREATE TRIGGER mem_records_ai AFTER INSERT ON mem_records BEGIN
        INSERT INTO mem_records_fts (rowid, text, why) VALUES (new.id, new.text, new.why);
    END;
    CREATE TRIGGER mem_records_ad AFTER DELETE ON mem_records BEGIN
        INSERT INTO mem_records_fts (mem_records_fts, rowid, text, why)
            VALUES ('delete', old.id, old.text, old.why);
        DELETE FROM mem_vectors WHERE kind = 'record' AND id = old.id;
        DELETE FROM mem_links WHERE origin = 'record:' || old.id;
    END;
    CREATE TRIGGER mem_records_au AFTER UPDATE OF text, why ON mem_records BEGIN
        INSERT INTO mem_records_fts (mem_records_fts, rowid, text, why)
            VALUES ('delete', old.id, old.text, old.why);
        INSERT INTO mem_records_fts (rowid, text, why) VALUES (new.id, new.text, new.why);
    END;

    -- A link from one thing to another. `origin` is the record's id for what a record is
    -- about ('record:12'), or the name of what derived it ('derived').
    CREATE TABLE mem_links (id INTEGER PRIMARY KEY,
                            project INTEGER NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
                            a_kind TEXT NOT NULL, a_id TEXT NOT NULL,
                            rel TEXT NOT NULL, b_kind TEXT NOT NULL, b_id TEXT NOT NULL,
                            label TEXT NOT NULL DEFAULT '', origin TEXT NOT NULL);
    CREATE INDEX mem_links_a ON mem_links (a_kind, a_id);
    CREATE INDEX mem_links_b ON mem_links (b_kind, b_id);
    CREATE INDEX mem_links_origin ON mem_links (origin);

    CREATE TABLE mem_vectors (kind TEXT NOT NULL, id INTEGER NOT NULL, model TEXT NOT NULL,
                              vector BLOB NOT NULL, PRIMARY KEY (kind, id)) WITHOUT ROWID;
    CREATE TABLE mem_origins (id INTEGER PRIMARY KEY,
                              project INTEGER NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
                              path TEXT NOT NULL, at INTEGER NOT NULL,
                              session TEXT NOT NULL, body TEXT NOT NULL);
    CREATE INDEX mem_origins_path ON mem_origins (project, path);
    -- The sections the extractor has read, by their hash: a document that leaves the
    -- checkout for a while (another branch) is not read again when it is back.
    CREATE TABLE mem_read    (project INTEGER NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
                              kind TEXT NOT NULL, key TEXT NOT NULL, hash TEXT NOT NULL,
                              PRIMARY KEY (project, kind, key, hash)) WITHOUT ROWID;
    CREATE TABLE mem_jobs    (id INTEGER PRIMARY KEY AUTOINCREMENT,
                              project INTEGER NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
                              body TEXT NOT NULL);
    -- What a job added to a record that was already there, so undoing the job takes it back.
    CREATE TABLE mem_merges  (id INTEGER PRIMARY KEY,
                              job INTEGER NOT NULL REFERENCES mem_jobs (id) ON DELETE CASCADE,
                              record INTEGER NOT NULL, source TEXT NOT NULL,
                              about TEXT NOT NULL DEFAULT '[]');
    CREATE INDEX mem_merges_job ON mem_merges (job);
    CREATE TABLE mem_runs    (id INTEGER PRIMARY KEY AUTOINCREMENT,
                              project INTEGER NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
                              at INTEGER NOT NULL, job INTEGER, body TEXT NOT NULL);
";

/// Seconds since 1970, now.
pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// A day as `2026-12-16`, from seconds since 1970.
pub fn day(at: i64) -> String {
    // Civil date from days (Howard Hinnant's algorithm).
    let days = at.div_euclid(86_400) + 719_468;
    let era = days.div_euclid(146_097);
    let doe = days.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Something a record or a link can be about.
///
/// `file` and `doc` are named by their path from the project's root, `commit` by its hash,
/// `url` by itself, `concept` by a free name (a subsystem, a tool, a convention), and `task`
/// by its number.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Thing {
    pub kind: String,
    pub id: String,
}

impl Thing {
    pub fn new(kind: &str, id: &str) -> Self {
        Self {
            kind: kind.to_string(),
            id: id.to_string(),
        }
    }

    /// Read `kind:id`. The id may hold colons (`url:https://example.com`).
    pub fn parse(text: &str) -> Option<Self> {
        let (kind, id) = text.trim().split_once(':')?;
        let (kind, id) = (kind.trim(), id.trim());
        (matches!(kind, "file" | "doc" | "commit" | "url" | "concept" | "task") && !id.is_empty())
            .then(|| Self::new(kind, id))
    }

    /// `kind:id`, as [`Self::parse`] reads it.
    pub fn text(&self) -> String {
        format!("{}:{}", self.kind, self.id)
    }
}

/// What a record says.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Decision,
    Rule,
    /// Something that is so: how a system behaves, where a thing is.
    Fact,
    /// How the user wants things done.
    Preference,
    Change,
    Recipe,
    Question,
    /// What a file or another thing is, and why it is so.
    What,
}

impl Kind {
    pub const ALL: [Self; 8] = [
        Self::Decision,
        Self::Rule,
        Self::Fact,
        Self::Preference,
        Self::Change,
        Self::Recipe,
        Self::Question,
        Self::What,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::Decision => "decision",
            Self::Rule => "rule",
            Self::Fact => "fact",
            Self::Preference => "preference",
            Self::Change => "change",
            Self::Recipe => "recipe",
            Self::Question => "question",
            Self::What => "what",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Decision => "Decision",
            Self::Rule => "Rule",
            Self::Fact => "Fact",
            Self::Preference => "Preference",
            Self::Change => "Change",
            Self::Recipe => "Recipe",
            Self::Question => "Question",
            Self::What => "What it is",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim().to_ascii_lowercase();
        Self::ALL
            .into_iter()
            .find(|k| k.key() == text || (text == "open question" && *k == Self::Question))
    }
}

/// Whether a record still holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum State {
    Current,
    /// A newer record replaced it. Kept as history.
    Closed,
    /// The user said it is wrong or not wanted. Kept so that it is not written again.
    Dismissed,
}

impl State {
    pub fn key(self) -> &'static str {
        match self {
            Self::Current => "current",
            Self::Closed => "closed",
            Self::Dismissed => "dismissed",
        }
    }

    fn parse(text: &str) -> Self {
        match text {
            "closed" => Self::Closed,
            "dismissed" => Self::Dismissed,
            _ => Self::Current,
        }
    }
}

/// One thing that is remembered.
#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    pub id: i64,
    pub project: i64,
    pub kind: Kind,
    pub text: String,
    /// The reason, when one was given.
    pub why: String,
    /// Who wrote it: `extracted`, `user`, or the agent's name (`claude-code`, `opencode`).
    pub origin: String,
    /// Where it comes from, as shown: `docs/ART.md › Budgets`. Several when more than one
    /// document says it.
    pub sources: Vec<String>,
    pub chunk: Option<i64>,
    pub created: i64,
    /// When what it says was written: the document's date for an extracted record.
    pub dated: i64,
    pub state: State,
    pub closed_at: Option<i64>,
    pub replaced_by: Option<i64>,
    pub pinned: bool,
    pub edited: bool,
    pub job: Option<i64>,
    pub session: Option<String>,
    pub about: Vec<Thing>,
}

/// A record to write.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NewRecord {
    pub kind: Option<Kind>,
    pub text: String,
    pub why: String,
    pub origin: String,
    pub source: String,
    pub chunk: Option<i64>,
    /// 0 means now.
    pub dated: i64,
    pub job: Option<i64>,
    pub session: Option<String>,
    pub about: Vec<Thing>,
}

/// What became of a record that was offered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Written {
    New(i64),
    /// A current record already says it: the source was added to that one.
    Merged(i64),
}

impl Written {
    pub fn id(&self) -> i64 {
        match self {
            Self::New(id) | Self::Merged(id) => *id,
        }
    }
}

/// Turns text into vectors. The vectors of one model are comparable with each other only.
pub trait Embedder: Send + Sync {
    /// The model's name, kept with each vector.
    fn model(&self) -> &str;
    /// One vector per text. They need not be normalised.
    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String>;
    /// The cosine from which a passage counts as a match for a question.
    fn floor(&self) -> f32 {
        0.55
    }
    /// The cosine from which two statements say the same thing.
    fn same(&self) -> f32 {
        0.9
    }
}

/// A stand-in [`Embedder`] that needs no model: words hashed into a few buckets. Texts
/// that share words come out close. It is for tests and for trying the pipeline, not for
/// search by meaning.
#[derive(Clone, Copy, Debug, Default)]
pub struct WordHash;

impl Embedder for WordHash {
    fn model(&self) -> &str {
        "word-hash-64"
    }

    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
        Ok(texts
            .iter()
            .map(|text| {
                let mut v = vec![0.0_f32; 64];
                for word in words(text) {
                    let h = blake3::hash(word.as_bytes());
                    v[usize::from(h.as_bytes()[0]) % 64] += 1.0;
                }
                v
            })
            .collect())
    }

    fn floor(&self) -> f32 {
        0.3
    }

    fn same(&self) -> f32 {
        0.95
    }
}

/// How a hit was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    Keyword,
    Meaning,
    Both,
}

impl How {
    pub fn label(self) -> &'static str {
        match self {
            Self::Keyword => "keyword",
            Self::Meaning => "meaning",
            Self::Both => "keyword + meaning",
        }
    }
}

/// What a hit is.
#[derive(Clone, Debug, PartialEq)]
pub enum Found {
    Record(Box<Record>),
    /// A passage of a document.
    Passage {
        chunk: i64,
        project: i64,
        /// The source's kind (`doc`, `turn`) and key.
        source: (String, String),
        heading: String,
        line: usize,
        text: String,
    },
    Task(Box<Task>),
}

/// One answer to [`Memory::recall`].
#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub found: Found,
    pub how: How,
    /// The best cosine, when it was found by meaning.
    pub cosine: Option<f32>,
    pub score: f32,
}

/// What to look for.
#[derive(Clone, Debug, Default)]
pub struct Query<'a> {
    pub words: &'a str,
    /// Raise what is linked to this.
    pub about: Option<&'a Thing>,
    /// Include closed records.
    pub history: bool,
    /// Leave passages and tasks out.
    pub records_only: bool,
    /// Leave tasks out.
    pub no_tasks: bool,
    /// Look in every project, not only this one and the global one.
    pub everywhere: bool,
    pub limit: usize,
}

/// A link between two things.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct LinkRow {
    pub a: Thing,
    pub rel: String,
    pub b: Thing,
    pub label: String,
}

/// A chunk that waits for the extractor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pending {
    pub chunk: i64,
    pub source_kind: String,
    pub source_key: String,
    pub dated: i64,
    pub heading: String,
    pub line: usize,
    pub text: String,
}

/// Where a file an agent wrote came from.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Origin {
    #[serde(skip)]
    pub id: i64,
    #[serde(skip)]
    pub path: String,
    #[serde(skip)]
    pub at: i64,
    #[serde(skip)]
    pub session: String,
    /// The file was not there before the turn.
    #[serde(default)]
    pub created: bool,
    /// The session's title.
    #[serde(default)]
    pub title: String,
    /// What was asked in the turn.
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub model: String,
    /// The agent: `claude-code`, `opencode`.
    #[serde(default)]
    pub agent: String,
    /// What was attached to the message.
    #[serde(default)]
    pub with: Vec<String>,
    #[serde(default)]
    pub branch: String,
    /// The tools that wrote the file, in order.
    #[serde(default)]
    pub tools: Vec<String>,
}

/// Which documents an ingest job reads again.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Only sections that were never read, or changed since.
    #[default]
    NewAndChanged,
    /// Every section in scope.
    Everything,
}

/// Where an ingest job is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    #[default]
    Queued,
    /// Cutting, indexing and embedding. No model run.
    Indexing,
    Extracting,
    /// The sample is done: waiting for the user to continue, change or undo.
    Sampled,
    Paused,
    /// The spend for the job was reached.
    OutOfBudget,
    Done,
    Cancelled,
    Undone,
}

impl JobState {
    /// The job still has work it would do by itself.
    pub fn running(self) -> bool {
        matches!(self, Self::Queued | Self::Indexing | Self::Extracting)
    }

    /// The job can be taken up again.
    pub fn resumable(self) -> bool {
        matches!(self, Self::Sampled | Self::Paused | Self::OutOfBudget)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Indexing => "indexing",
            Self::Extracting => "reading",
            Self::Sampled => "sample ready",
            Self::Paused => "paused",
            Self::OutOfBudget => "spend reached",
            Self::Done => "done",
            Self::Cancelled => "cancelled",
            Self::Undone => "undone",
        }
    }
}

/// An ingest job: its options and how far it is.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Job {
    #[serde(skip)]
    pub id: i64,
    pub created: i64,
    pub state: JobState,
    /// The documents to read, oldest first.
    pub files: Vec<String>,
    pub mode: Mode,
    pub kinds: Vec<Kind>,
    /// Stop after this many documents and show what was written. `None` reads all.
    pub sample: Option<usize>,
    #[serde(default)]
    pub agent: Agent,
    pub model: String,
    /// The most to spend, in USD.
    pub budget: f64,
    /// How many of `files` are done.
    #[serde(default)]
    pub done: usize,
    #[serde(default)]
    pub sampled: bool,
    #[serde(default)]
    pub written: usize,
    #[serde(default)]
    pub closed: usize,
    #[serde(default)]
    pub refused: usize,
    #[serde(default)]
    pub spent: f64,
    #[serde(default)]
    pub error: Option<String>,
    /// The job is a memory file that was taken in, not a reading of documents: the
    /// file's name. `files` are then the documents the file said were read.
    #[serde(default)]
    pub import: Option<String>,
    /// The records of an import that came pinned or edited. Undoing the import removes
    /// them too: it was not this user who pinned them.
    #[serde(default)]
    pub given: Vec<i64>,
}

/// One run of the extractor.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Run {
    #[serde(skip)]
    pub id: i64,
    #[serde(skip)]
    pub at: i64,
    #[serde(skip)]
    pub job: Option<i64>,
    /// What was read, as shown.
    pub source: String,
    /// The source's kind (`doc`, `turn`) and key.
    #[serde(default)]
    pub source_kind: String,
    #[serde(default)]
    pub source_key: String,
    /// The source's date: what a record of this run is dated.
    #[serde(default)]
    pub dated: i64,
    /// The kinds of record this run may write. Empty is all.
    #[serde(default)]
    pub kinds: Vec<Kind>,
    pub sections: usize,
    /// How often the run called the memory tools.
    #[serde(default)]
    pub calls: usize,
    pub model: String,
    #[serde(default)]
    pub written: usize,
    #[serde(default)]
    pub merged: usize,
    #[serde(default)]
    pub closed: usize,
    /// What was refused, and why.
    #[serde(default)]
    pub refused: Vec<String>,
    #[serde(default)]
    pub cost: f64,
    #[serde(default)]
    pub seconds: u64,
    #[serde(default)]
    pub error: Option<String>,
    /// Still going.
    #[serde(default)]
    pub open: bool,
}

/// An agent that can run the extractor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Agent {
    #[default]
    ClaudeCode,
    Opencode,
}

impl Agent {
    pub const ALL: [Self; 2] = [Self::ClaudeCode, Self::Opencode];

    pub fn label(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::Opencode => "opencode",
        }
    }

    /// The model to start from. opencode has none: left out, it picks one by itself, which
    /// may be a paid one.
    pub fn default_model(self) -> &'static str {
        match self {
            Self::ClaudeCode => "haiku",
            Self::Opencode => "",
        }
    }
}

/// A project's settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Read the project's Markdown, so that searches find its passages. No model.
    pub documents: bool,
    /// Folders nothing is read from, from the project's root.
    pub excluded: Vec<String>,
    /// The background extractor is on. It sends text to a model, and may cost money.
    pub extract: bool,
    pub agent: Agent,
    /// The extractor's model, as the agent names it.
    pub model: String,
    /// USD per day for the background extractor.
    pub budget: f64,
    /// Record where the files agents write came from. No model.
    pub origins: bool,
    /// Describe what an agent made or changed, when extraction is on.
    pub describe: bool,
    /// Read the tasks that are done, when extraction is on.
    pub tasks: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            documents: true,
            excluded: Vec::new(),
            extract: false,
            agent: Agent::default(),
            model: Agent::default().default_model().into(),
            budget: 1.0,
            origins: true,
            describe: true,
            tasks: true,
        }
    }
}

impl Settings {
    /// Whether a file is under a folder that was left out.
    pub fn excludes(&self, path: &str) -> bool {
        self.excluded.iter().any(|folder| {
            let folder = folder.trim_matches('/');
            !folder.is_empty()
                && (path == folder
                    || path
                        .strip_prefix(folder)
                        .is_some_and(|rest| rest.starts_with('/')))
        })
    }
}

/// A project's counts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub current: BTreeMap<String, usize>,
    pub pinned: usize,
    pub closed: usize,
    pub dismissed: usize,
    /// Sources by kind.
    pub sources: BTreeMap<String, usize>,
    pub chunks: usize,
    /// Chunks the extractor has not read.
    pub waiting: usize,
    pub vectors: usize,
}

/// Why a record was not written.
pub type Refusal = String;

/// The words of a text, lower case, without the ones that say nothing.
fn words(text: &str) -> Vec<String> {
    const STOP: [&str; 44] = [
        "a", "an", "and", "are", "as", "at", "be", "by", "did", "do", "does", "each", "for",
        "from", "give", "giving", "has", "have", "how", "in", "is", "it", "its", "of", "on", "or",
        "our", "own", "should", "so", "that", "the", "their", "this", "to", "was", "we", "were",
        "what", "when", "where", "which", "why", "with",
    ];
    text.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|w| w.chars().count() > 1)
        .map(str::to_lowercase)
        .filter(|w| !STOP.contains(&w.as_str()))
        .collect()
}

/// A full-text query that finds any of the words of `text`, each allowed to be cut short.
/// Each word is quoted, so nothing typed is read as search syntax.
fn fts_query(text: &str) -> Option<String> {
    let mut seen = BTreeSet::new();
    let terms: Vec<String> = words(text)
        .into_iter()
        .filter(|w| seen.insert(w.clone()))
        .map(|w| format!("\"{}\"*", w.replace('"', "")))
        .collect();
    (!terms.is_empty()).then(|| terms.join(" OR "))
}

/// A statement without what does not change what it says: case, spacing, and the marks
/// around words. Every word counts: "retry 3 times" is not "retry 5 times", "from X" is not
/// "to X", and C++ is not C#.
fn normal(text: &str) -> String {
    text.to_lowercase()
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| ".,;:!?\"'`()".contains(c)))
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn unit(mut v: Vec<f32>) -> Vec<f32> {
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        for x in &mut v {
            *x /= norm;
        }
    }
    v
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() {
        return 0.0;
    }
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

/// The numbers a text names, in order: `800`, `2.5`, `512`.
fn numbers(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut current = String::new();
    let chars: Vec<char> = text.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        let inside = (*c == '.' || *c == ',')
            && !current.is_empty()
            && chars.get(i + 1).is_some_and(char::is_ascii_digit);
        if c.is_ascii_digit() {
            current.push(*c);
        } else if inside {
            // 1,500 and 1500 are the same number; 2.5 keeps its point.
            if *c == '.' {
                current.push('.');
            }
        } else if !current.is_empty() {
            found.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        found.push(current);
    }
    found
}

fn to_blob(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

fn from_blob(bytes: &[u8]) -> Vec<f32> {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect()
}

fn hash(text: &str) -> String {
    blake3::hash(text.as_bytes()).to_hex()[..32].to_string()
}

/// One project's memory, on an open database.
pub struct Memory {
    db: Db,
    project: i64,
}

const RECORD_COLUMNS: &str =
    "id, project, kind, text, why, origin, sources, chunk, created, dated, state,
    closed_at, replaced_by, pinned, edited, job, session";

impl Memory {
    /// The memory of a project that is known by its number.
    pub fn open(file: &Path, project: i64) -> io::Result<Self> {
        Self::on(Db::open(file)?, project)
    }

    /// The memory of the project `folder` is in, which is made when it is not there.
    pub fn of_folder(file: &Path, folder: &Path) -> io::Result<Self> {
        let db = Db::open(file)?;
        let project = db.ensure_project(folder)?.id;
        Ok(Self { db, project })
    }

    pub fn on(db: Db, project: i64) -> io::Result<Self> {
        if db.project(project)?.is_none() {
            return Err(io::Error::other(format!("there is no project {project}")));
        }
        Ok(Self { db, project })
    }

    /// The same connection, looking at another project.
    pub fn look_at(&mut self, project: i64) {
        self.project = project;
    }

    pub fn db(&self) -> &Db {
        &self.db
    }

    pub fn project_id(&self) -> i64 {
        self.project
    }

    pub fn project(&self) -> io::Result<Project> {
        self.db
            .project(self.project)?
            .ok_or_else(|| io::Error::other("the project was removed"))
    }

    // ----- settings -----

    pub fn settings(&self) -> Settings {
        self.db
            .conn()
            .query_row(
                "SELECT settings FROM projects WHERE id = ?1",
                [self.project],
                |row| row.get::<_, String>(0),
            )
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn set_settings(&self, settings: &Settings) -> io::Result<()> {
        let text = serde_json::to_string(settings).map_err(io::Error::other)?;
        self.db
            .conn()
            .execute(
                "UPDATE projects SET settings = ?2 WHERE id = ?1",
                params![self.project, text],
            )
            .map(|_| ())
            .map_err(error)
    }

    // ----- sources and chunks -----

    /// Bring the chunks of one source in step with `sections`. A section whose text did
    /// not change keeps its chunk, and with it whether the extractor has read it. Returns
    /// how many chunks are new.
    pub fn sync_source(
        &mut self,
        kind: &str,
        key: &str,
        dated: i64,
        sections: &[(String, usize, String)],
    ) -> io::Result<usize> {
        let whole = hash(
            &sections
                .iter()
                .map(|(h, _, t)| format!("{h}\n{t}"))
                .collect::<Vec<_>>()
                .join("\u{1}"),
        );
        let project = self.project;
        let tx = self.db.conn_mut().transaction().map_err(error)?;
        let known: Option<(i64, String)> = tx
            .query_row(
                "SELECT id, hash FROM mem_sources WHERE kind = ?1 AND key = ?2 AND project = ?3",
                params![kind, key, project],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(error)?;
        if let Some((id, old)) = &known
            && *old == whole
        {
            tx.execute(
                "UPDATE mem_sources SET dated = ?2 WHERE id = ?1 AND dated <> ?2 AND ?2 > 0",
                params![id, dated],
            )
            .map_err(error)?;
            tx.commit().map_err(error)?;
            return Ok(0);
        }
        let source = if let Some((id, _)) = known {
            tx.execute(
                "UPDATE mem_sources SET hash = ?2, dated = ?3 WHERE id = ?1",
                params![id, whole, dated],
            )
            .map_err(error)?;
            id
        } else {
            tx.execute(
                "INSERT INTO mem_sources (kind, key, hash, dated, project)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![kind, key, whole, dated, project],
            )
            .map_err(error)?;
            tx.last_insert_rowid()
        };
        // The chunks that are there, by hash. One is used once: a document may say the
        // same thing under two headings.
        let mut old: HashMap<String, Vec<i64>> = HashMap::new();
        {
            let mut statement = tx
                .prepare("SELECT id, hash FROM mem_chunks WHERE source = ?1 ORDER BY ord")
                .map_err(error)?;
            let rows = statement
                .query_map([source], |row| {
                    Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(error)?;
            for row in rows {
                let (id, hash) = row.map_err(error)?;
                old.entry(hash).or_default().push(id);
            }
        }
        let mut added = 0;
        for (ord, (heading, line, text)) in sections.iter().enumerate() {
            let chunk_hash = hash(&format!("{heading}\n{text}"));
            let ord = i64::try_from(ord).unwrap_or(i64::MAX);
            let line = i64::try_from(*line).unwrap_or(0);
            if let Some(id) = old.get_mut(&chunk_hash).and_then(Vec::pop) {
                tx.execute(
                    "UPDATE mem_chunks SET ord = ?2, line = ?3 WHERE id = ?1",
                    params![id, ord, line],
                )
                .map_err(error)?;
            } else {
                tx.execute(
                    "INSERT INTO mem_chunks (source, ord, heading, line, text, hash, extracted)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, EXISTS (SELECT 1 FROM mem_read
                             WHERE kind = ?7 AND key = ?8 AND hash = ?6 AND project = ?9))",
                    params![
                        source, ord, heading, line, text, chunk_hash, kind, key, project
                    ],
                )
                .map_err(error)?;
                added += 1;
            }
        }
        for id in old.into_values().flatten() {
            tx.execute("DELETE FROM mem_chunks WHERE id = ?1", [id])
                .map_err(error)?;
        }
        tx.commit().map_err(error)?;
        Ok(added)
    }

    /// Bring the documents in step with the index's sections. `dates` says when each file
    /// was last committed. A document that is gone loses its chunks; the records that rest
    /// on them stay. Returns how many chunks are new.
    pub fn sync_docs(
        &mut self,
        sections: &[Section],
        dates: &HashMap<String, i64>,
        settings: &Settings,
    ) -> io::Result<usize> {
        let mut by_file: BTreeMap<&str, Vec<(String, usize, String)>> = BTreeMap::new();
        // A heading is kept with the headings above it: "Kits › Crypt".
        let mut trail: Vec<(u8, &str)> = Vec::new();
        let mut file = "";
        for section in sections {
            if section.file != file {
                file = &section.file;
                trail.clear();
            }
            if settings.excludes(&section.file) {
                continue;
            }
            while trail
                .last()
                .is_some_and(|(level, _)| *level >= section.level)
            {
                trail.pop();
            }
            if section.level > 0 {
                trail.push((section.level, &section.heading));
            }
            if section.text.trim().is_empty() {
                continue;
            }
            let heading = trail
                .iter()
                .map(|(_, h)| *h)
                .collect::<Vec<_>>()
                .join(" › ");
            by_file.entry(&section.file).or_default().push((
                heading,
                section.line,
                section.text.trim().to_string(),
            ));
        }
        let mut added = 0;
        for (file, sections) in &by_file {
            let dated = dates.get(*file).copied().unwrap_or(0);
            added += self.sync_source("doc", file, dated, sections)?;
        }
        let gone: Vec<i64> = {
            let mut statement = self
                .db
                .conn()
                .prepare("SELECT id, key FROM mem_sources WHERE kind = 'doc' AND project = ?1")
                .map_err(error)?;
            let rows = statement
                .query_map([self.project], |row| {
                    Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(error)?;
            rows.flatten()
                .filter(|(_, key)| !by_file.contains_key(key.as_str()))
                .map(|(id, _)| id)
                .collect()
        };
        for id in gone {
            self.drop_source(id)?;
        }
        Ok(added)
    }

    /// Forget a source and its chunks. The records that rest on them stay.
    pub fn drop_source_key(&self, kind: &str, key: &str) -> io::Result<()> {
        // A turn is read once and never comes back: its marks go with it.
        if kind == "turn" {
            self.db
                .conn()
                .execute(
                    "DELETE FROM mem_read WHERE kind = ?1 AND key = ?2 AND project = ?3",
                    params![kind, key, self.project],
                )
                .map_err(error)?;
        }
        let id: Option<i64> = self
            .db
            .conn()
            .query_row(
                "SELECT id FROM mem_sources WHERE kind = ?1 AND key = ?2 AND project = ?3",
                params![kind, key, self.project],
                |row| row.get(0),
            )
            .optional()
            .map_err(error)?;
        id.map_or(Ok(()), |id| self.drop_source(id))
    }

    /// The chunk of a source under a heading: the heading as given, or one that ends
    /// with it.
    pub fn chunk_at(&self, kind: &str, key: &str, heading: &str) -> io::Result<Option<i64>> {
        let mut statement = self
            .db
            .conn()
            .prepare(
                "SELECT c.id, c.heading FROM mem_chunks c JOIN mem_sources s ON s.id = c.source
                 WHERE s.kind = ?1 AND s.key = ?2 AND s.project = ?3 ORDER BY c.ord",
            )
            .map_err(error)?;
        let rows = statement
            .query_map(params![kind, key, self.project], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(error)?;
        let chunks: Vec<(i64, String)> = rows.flatten().collect();
        let heading = heading.trim();
        Ok(chunks
            .iter()
            .find(|(_, h)| h == heading)
            .or_else(|| {
                chunks
                    .iter()
                    .find(|(_, h)| !heading.is_empty() && h.ends_with(heading))
            })
            .map(|(id, _)| *id))
    }

    fn drop_source(&self, id: i64) -> io::Result<()> {
        // Chunks go with their source; the FTS rows and the vectors go with the chunks.
        self.db
            .conn()
            .execute("DELETE FROM mem_sources WHERE id = ?1", [id])
            .map(|_| ())
            .map_err(error)
    }

    /// The chunks the extractor has not read, oldest document first, a document's sections
    /// in order. `kinds` are the source kinds wanted; `files`, when given, the documents.
    pub fn pending(&self, kinds: &[&str], files: Option<&[String]>) -> io::Result<Vec<Pending>> {
        let mut statement = self
            .db
            .conn()
            .prepare(
                "SELECT c.id, s.kind, s.key, s.dated, c.heading, c.line, c.text
                 FROM mem_chunks c JOIN mem_sources s ON s.id = c.source
                 WHERE c.extracted = 0 AND s.project = ?1 ORDER BY s.dated, s.key, c.ord",
            )
            .map_err(error)?;
        let rows = statement
            .query_map([self.project], |row| {
                Ok(Pending {
                    chunk: row.get(0)?,
                    source_kind: row.get(1)?,
                    source_key: row.get(2)?,
                    dated: row.get(3)?,
                    heading: row.get(4)?,
                    line: usize::try_from(row.get::<_, i64>(5)?).unwrap_or(0),
                    text: row.get(6)?,
                })
            })
            .map_err(error)?;
        let files: Option<HashSet<&str>> = files.map(|f| f.iter().map(String::as_str).collect());
        Ok(rows
            .flatten()
            .filter(|p| kinds.contains(&p.source_kind.as_str()))
            .filter(|p| {
                files
                    .as_ref()
                    .is_none_or(|f| p.source_kind != "doc" || f.contains(p.source_key.as_str()))
            })
            .collect())
    }

    /// Say that the extractor has read these chunks.
    pub fn mark_extracted(&self, chunks: &[i64]) -> io::Result<()> {
        for chunk in chunks {
            let conn = self.db.conn();
            conn.execute("UPDATE mem_chunks SET extracted = 1 WHERE id = ?1", [chunk])
                .map_err(error)?;
            conn.execute(
                "INSERT OR IGNORE INTO mem_read (project, kind, key, hash)
                 SELECT s.project, s.kind, s.key, c.hash FROM mem_chunks c
                 JOIN mem_sources s ON s.id = c.source WHERE c.id = ?1",
                [chunk],
            )
            .map_err(error)?;
        }
        Ok(())
    }

    /// Have the extractor read these documents again.
    pub fn forget_extraction(&self, files: &[String]) -> io::Result<()> {
        for file in files {
            self.db
                .conn()
                .execute(
                    "UPDATE mem_chunks SET extracted = 0 WHERE source IN
                       (SELECT id FROM mem_sources WHERE kind = 'doc' AND key = ?1
                          AND project = ?2)",
                    params![file, self.project],
                )
                .map_err(error)?;
            self.db
                .conn()
                .execute(
                    "DELETE FROM mem_read WHERE kind = 'doc' AND key = ?1 AND project = ?2",
                    params![file, self.project],
                )
                .map_err(error)?;
        }
        Ok(())
    }

    /// The documents memory knows, with their date and how many sections wait.
    pub fn documents(&self) -> io::Result<Vec<(String, i64, usize, usize)>> {
        let mut statement = self
            .db
            .conn()
            .prepare(
                "SELECT s.key, s.dated, count(c.id), coalesce(sum(c.extracted = 0), 0)
                 FROM mem_sources s LEFT JOIN mem_chunks c ON c.source = s.id
                 WHERE s.kind = 'doc' AND s.project = ?1 GROUP BY s.id ORDER BY s.dated, s.key",
            )
            .map_err(error)?;
        let rows = statement
            .query_map([self.project], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    usize::try_from(row.get::<_, i64>(2)?).unwrap_or(0),
                    usize::try_from(row.get::<_, i64>(3)?).unwrap_or(0),
                ))
            })
            .map_err(error)?;
        rows.collect::<Result<_, _>>().map_err(error)
    }

    /// How many characters of text wait in these documents: what an estimate is made from.
    pub fn waiting_chars(&self, files: &[String], everything: bool) -> io::Result<(usize, usize)> {
        let wanted: HashSet<&str> = files.iter().map(String::as_str).collect();
        let mut statement = self
            .db
            .conn()
            .prepare(
                "SELECT s.key, length(c.text), c.extracted FROM mem_chunks c
                 JOIN mem_sources s ON s.id = c.source
                 WHERE s.kind = 'doc' AND s.project = ?1",
            )
            .map_err(error)?;
        let rows = statement
            .query_map([self.project], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, bool>(2)?,
                ))
            })
            .map_err(error)?;
        let (mut sections, mut chars) = (0, 0);
        for (key, length, extracted) in rows.flatten() {
            if wanted.contains(key.as_str()) && (everything || !extracted) {
                sections += 1;
                chars += usize::try_from(length).unwrap_or(0);
            }
        }
        Ok((sections, chars))
    }

    // ----- links -----

    /// Replace the links that `origin` derived.
    pub fn set_links(&mut self, origin: &str, links: &[LinkRow]) -> io::Result<()> {
        let project = self.project;
        let tx = self.db.conn_mut().transaction().map_err(error)?;
        tx.execute(
            "DELETE FROM mem_links WHERE origin = ?1 AND project = ?2",
            params![origin, project],
        )
        .map_err(error)?;
        {
            let mut insert = tx
                .prepare(
                    "INSERT INTO mem_links (a_kind, a_id, rel, b_kind, b_id, label, origin,
                                            project)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                )
                .map_err(error)?;
            for link in links {
                insert
                    .execute(params![
                        link.a.kind,
                        link.a.id,
                        link.rel,
                        link.b.kind,
                        link.b.id,
                        link.label,
                        origin,
                        project
                    ])
                    .map_err(error)?;
            }
        }
        tx.commit().map_err(error)
    }

    /// The derived links that touch `thing`, either way round.
    pub fn links_of(&self, thing: &Thing) -> io::Result<Vec<LinkRow>> {
        let mut statement = self
            .db
            .conn()
            .prepare(
                "SELECT a_kind, a_id, rel, b_kind, b_id, label FROM mem_links
                 WHERE origin NOT LIKE 'record:%' AND project = ?3
                   AND ((a_kind = ?1 AND a_id = ?2) OR (b_kind = ?1 AND b_id = ?2))
                 ORDER BY rel, b_kind, b_id, a_kind, a_id",
            )
            .map_err(error)?;
        let rows = statement
            .query_map(params![thing.kind, thing.id, self.project], |row| {
                Ok(LinkRow {
                    a: Thing {
                        kind: row.get(0)?,
                        id: row.get(1)?,
                    },
                    rel: row.get(2)?,
                    b: Thing {
                        kind: row.get(3)?,
                        id: row.get(4)?,
                    },
                    label: row.get(5)?,
                })
            })
            .map_err(error)?;
        rows.collect::<Result<_, _>>().map_err(error)
    }

    /// The things one derived link away from `thing`.
    pub fn neighbours(&self, thing: &Thing) -> io::Result<BTreeSet<Thing>> {
        Ok(self
            .links_of(thing)?
            .into_iter()
            .map(|link| if link.a == *thing { link.b } else { link.a })
            .collect())
    }

    fn about(&self, record: i64) -> io::Result<Vec<Thing>> {
        let mut statement = self
            .db
            .conn()
            .prepare("SELECT b_kind, b_id FROM mem_links WHERE origin = ?1 ORDER BY id")
            .map_err(error)?;
        let rows = statement
            .query_map([format!("record:{record}")], |row| {
                Ok(Thing {
                    kind: row.get(0)?,
                    id: row.get(1)?,
                })
            })
            .map_err(error)?;
        rows.collect::<Result<_, _>>().map_err(error)
    }

    fn set_about(&self, record: i64, about: &[Thing]) -> io::Result<()> {
        let origin = format!("record:{record}");
        let conn = self.db.conn();
        conn.execute("DELETE FROM mem_links WHERE origin = ?1", [&origin])
            .map_err(error)?;
        let mut seen = BTreeSet::new();
        for thing in about {
            if seen.insert(thing) {
                conn.execute(
                    "INSERT INTO mem_links (a_kind, a_id, rel, b_kind, b_id, label, origin,
                                            project)
                     SELECT 'record', ?1, 'about', ?2, ?3, '', ?4, project
                     FROM mem_records WHERE id = CAST(?1 AS INTEGER)",
                    params![record.to_string(), thing.kind, thing.id, origin],
                )
                .map_err(error)?;
            }
        }
        Ok(())
    }

    // ----- records -----

    fn records_where(
        &self,
        clause: &str,
        args: &[&dyn rusqlite::ToSql],
    ) -> io::Result<Vec<Record>> {
        let mut statement = self
            .db
            .conn()
            .prepare(&format!(
                "SELECT {RECORD_COLUMNS} FROM mem_records {clause}"
            ))
            .map_err(error)?;
        let rows = statement
            .query_map(args, |row| {
                Ok(Record {
                    id: row.get(0)?,
                    project: row.get(1)?,
                    kind: Kind::parse(&row.get::<_, String>(2)?).unwrap_or(Kind::Fact),
                    text: row.get(3)?,
                    why: row.get(4)?,
                    origin: row.get(5)?,
                    sources: serde_json::from_str(&row.get::<_, String>(6)?).unwrap_or_default(),
                    chunk: row.get(7)?,
                    created: row.get(8)?,
                    dated: row.get(9)?,
                    state: State::parse(&row.get::<_, String>(10)?),
                    closed_at: row.get(11)?,
                    replaced_by: row.get(12)?,
                    pinned: row.get(13)?,
                    edited: row.get(14)?,
                    job: row.get(15)?,
                    session: row.get(16)?,
                    about: Vec::new(),
                })
            })
            .map_err(error)?;
        let mut records: Vec<Record> = rows.collect::<Result<_, _>>().map_err(error)?;
        for record in &mut records {
            record.about = self.about(record.id)?;
        }
        Ok(records)
    }

    /// One record, of any project.
    pub fn record(&self, id: i64) -> io::Result<Option<Record>> {
        Ok(self.records_where("WHERE id = ?1", &[&id])?.pop())
    }

    /// The project's records, newest first: pinned ones lead.
    pub fn records(&self) -> io::Result<Vec<Record>> {
        self.records_where(
            "WHERE project = ?1 ORDER BY pinned DESC, dated DESC, id DESC",
            &[&self.project],
        )
    }

    /// Every project's records, in the same order.
    pub fn records_everywhere(&self) -> io::Result<Vec<Record>> {
        self.records_where("ORDER BY pinned DESC, dated DESC, id DESC", &[])
    }

    /// The records about `thing`, current ones first (pinned, then newest), then history.
    pub fn records_about(&self, thing: &Thing) -> io::Result<Vec<Record>> {
        self.records_where(
            "WHERE id IN (SELECT CAST(a_id AS INTEGER) FROM mem_links
                          WHERE a_kind = 'record' AND b_kind = ?1 AND b_id = ?2)
               AND state <> 'dismissed' AND (?1 = 'task' OR project IN (?3, ?4))
             ORDER BY state = 'closed', pinned DESC, dated DESC, id DESC",
            &[&thing.kind, &thing.id, &self.project, &GLOBAL],
        )
    }

    fn vector(&self, kind: &str, id: i64, model: &str) -> io::Result<Option<Vec<f32>>> {
        self.db
            .conn()
            .query_row(
                "SELECT vector FROM mem_vectors WHERE kind = ?1 AND id = ?2 AND model = ?3",
                params![kind, id, model],
                |row| row.get::<_, Vec<u8>>(0),
            )
            .optional()
            .map(|blob| blob.map(|b| from_blob(&b)))
            .map_err(error)
    }

    fn put_vector(&self, kind: &str, id: i64, model: &str, vector: &[f32]) -> io::Result<()> {
        self.db
            .conn()
            .execute(
                "INSERT OR REPLACE INTO mem_vectors (kind, id, model, vector)
                 VALUES (?1, ?2, ?3, ?4)",
                params![kind, id, model, to_blob(vector)],
            )
            .map(|_| ())
            .map_err(error)
    }

    /// The record that already says `text`, among current and dismissed ones: by the same
    /// words, or, with an embedder, by meaning among the records that share a thing with it
    /// (among all of them when it is about nothing).
    fn same_as(
        &self,
        text: &str,
        about: &[Thing],
        vector: Option<(&[f32], &dyn Embedder)>,
        except: Option<i64>,
    ) -> io::Result<Option<Record>> {
        let wanted = normal(text);
        let mut candidates =
            self.records_where("WHERE state <> 'closed' AND project = ?1", &[&self.project])?;
        candidates.retain(|r| Some(r.id) != except);
        if let Some(found) = candidates.iter().find(|r| normal(&r.text) == wanted) {
            return Ok(Some(found.clone()));
        }
        // Two statements that differ in a number are not the same, however close they
        // read: "at most 800 triangles" and "at most 600 triangles".
        let figures = numbers(text);
        let Some((vector, embedder)) = vector else {
            return Ok(None);
        };
        let mut best: Option<(f32, &Record)> = None;
        for record in &candidates {
            if !about.is_empty() && !record.about.iter().any(|t| about.contains(t)) {
                continue;
            }
            let Some(other) = self.vector("record", record.id, embedder.model())? else {
                continue;
            };
            let cosine = dot(vector, &other);
            if cosine >= embedder.same()
                && numbers(&record.text) == figures
                && best.is_none_or(|(b, _)| cosine > b)
            {
                best = Some((cosine, record));
            }
        }
        Ok(best.map(|(_, record)| record.clone()))
    }

    /// Write a record, unless it should not be written.
    ///
    /// `known` says whether a thing exists in the project; a record about something that
    /// does not is refused, which is the worst thing memory could hold. A record that
    /// repeats a current one adds its source to that one. A record the user dismissed is
    /// not written again.
    pub fn remember(
        &self,
        new: &NewRecord,
        known: &dyn Fn(&Thing) -> bool,
        embedder: Option<&dyn Embedder>,
    ) -> io::Result<Result<Written, Refusal>> {
        self.db.atomic(|| self.write(new, known, embedder, None))
    }

    /// [`Memory::remember`], with one record left out of the search for a repeat: the one
    /// being replaced.
    fn write(
        &self,
        new: &NewRecord,
        known: &dyn Fn(&Thing) -> bool,
        embedder: Option<&dyn Embedder>,
        except: Option<i64>,
    ) -> io::Result<Result<Written, Refusal>> {
        let text = new.text.trim();
        let Some(kind) = new.kind else {
            return Ok(Err(format!(
                "the kind must be one of: {}",
                Kind::ALL.map(Kind::key).join(", ")
            )));
        };
        if text.chars().count() < 8 {
            return Ok(Err("the record says nothing".into()));
        }
        if text.chars().count() > 600 {
            return Ok(Err(
                "a record is one statement, at most 600 characters; split it".into(),
            ));
        }
        if let Some(missing) = new.about.iter().find(|thing| !known(thing)) {
            return Ok(Err(format!(
                "{} does not exist in the project; look it up first",
                missing.text()
            )));
        }
        let vector = match embedder {
            Some(embedder) => embedder
                .embed(&[text.to_string()])
                .ok()
                .and_then(|mut v| v.pop())
                .map(unit),
            None => None,
        };
        let pair = vector.as_deref().zip(embedder);
        if let Some(same) = self.same_as(text, &new.about, pair, except)? {
            if same.state == State::Dismissed {
                return Ok(Err(format!(
                    "record {} says this and was dismissed by the user",
                    same.id
                )));
            }
            let mut sources = same.sources.clone();
            if !new.source.is_empty() && !sources.contains(&new.source) {
                sources.push(new.source.clone());
                self.db
                    .conn()
                    .execute(
                        "UPDATE mem_records SET sources = ?2 WHERE id = ?1",
                        params![same.id, serde_json::to_string(&sources).unwrap_or_default()],
                    )
                    .map_err(error)?;
            }
            let added: Vec<Thing> = new
                .about
                .iter()
                .filter(|thing| !same.about.contains(thing))
                .cloned()
                .collect();
            let mut about = same.about.clone();
            about.extend(added.iter().cloned());
            self.set_about(same.id, &about)?;
            // A job's part in a record that was there before it is kept, to be undone.
            if let Some(job) = new.job
                && same.job != Some(job)
            {
                let source = if same.sources.contains(&new.source) {
                    ""
                } else {
                    new.source.as_str()
                };
                let added: Vec<String> = added.iter().map(Thing::text).collect();
                self.db
                    .conn()
                    .execute(
                        "INSERT INTO mem_merges (job, record, source, about) VALUES (?1, ?2, ?3, ?4)",
                        params![job, same.id, source, serde_json::to_string(&added).unwrap_or_default()],
                    )
                    .map_err(error)?;
            }
            return Ok(Ok(Written::Merged(same.id)));
        }
        let at = now();
        let sources: Vec<&str> = if new.source.is_empty() {
            Vec::new()
        } else {
            vec![&new.source]
        };
        self.db
            .conn()
            .execute(
                "INSERT INTO mem_records (kind, text, why, origin, sources, chunk, created, dated,
                                          job, session, project)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    kind.key(),
                    text,
                    new.why.trim(),
                    if new.origin.is_empty() {
                        "user"
                    } else {
                        &new.origin
                    },
                    serde_json::to_string(&sources).unwrap_or_default(),
                    new.chunk,
                    at,
                    if new.dated > 0 { new.dated } else { at },
                    new.job,
                    new.session,
                    self.project
                ],
            )
            .map_err(error)?;
        let id = self.db.conn().last_insert_rowid();
        self.set_about(id, &new.about)?;
        if let (Some(vector), Some(embedder)) = (vector, embedder) {
            self.put_vector("record", id, embedder.model(), &vector)?;
        }
        Ok(Ok(Written::New(id)))
    }

    /// Close `old` because `new` says otherwise now, and write `new`. The old record stays
    /// as history and points at its replacement.
    pub fn supersede(
        &self,
        old: i64,
        new: &NewRecord,
        known: &dyn Fn(&Thing) -> bool,
        embedder: Option<&dyn Embedder>,
    ) -> io::Result<Result<Written, Refusal>> {
        self.db.atomic(|| self.replace(old, new, known, embedder))
    }

    fn replace(
        &self,
        old: i64,
        new: &NewRecord,
        known: &dyn Fn(&Thing) -> bool,
        embedder: Option<&dyn Embedder>,
    ) -> io::Result<Result<Written, Refusal>> {
        let Some(before) = self.record(old)? else {
            return Ok(Err(format!("there is no record {old}")));
        };
        if before.project != self.project {
            return Ok(Err(if before.project == GLOBAL {
                format!("record {old} is a global one; replace it in the global scope")
            } else {
                format!("record {old} belongs to another project")
            }));
        }
        if before.state != State::Current {
            return Ok(Err(format!("record {old} is not current")));
        }
        if before.pinned {
            return Ok(Err(format!(
                "record {old} is pinned by the user; it is not replaced"
            )));
        }
        // An older document does not close what a newer one says.
        if new.dated > 0 && new.dated < before.dated {
            return Ok(Err(format!(
                "record {old} is newer than this source; the newer statement stands"
            )));
        }
        let mut new = new.clone();
        if new.about.is_empty() {
            new.about.clone_from(&before.about);
        }
        if normal(&new.text) == normal(&before.text) {
            return Ok(Err(format!(
                "record {old} already says exactly this; nothing is replaced"
            )));
        }
        // The record being replaced is not a repeat of its own correction, however close
        // the two read.
        let written = match self.write(&new, known, embedder, Some(old))? {
            Ok(written) => written,
            Err(refusal) => return Ok(Err(refusal)),
        };
        if written.id() != old {
            self.db
                .conn()
                .execute(
                    "UPDATE mem_records SET state = 'closed', closed_at = ?2, replaced_by = ?3,
                                            closed_by_job = ?4 WHERE id = ?1",
                    params![old, now(), written.id(), new.job],
                )
                .map_err(error)?;
        }
        Ok(Ok(written))
    }

    pub fn pin(&self, id: i64, pinned: bool) -> io::Result<()> {
        self.db
            .conn()
            .execute(
                "UPDATE mem_records SET pinned = ?2 WHERE id = ?1",
                params![id, pinned],
            )
            .map(|_| ())
            .map_err(error)
    }

    /// Change a record's words. It counts as the user's from then on.
    pub fn edit(
        &self,
        id: i64,
        text: &str,
        why: &str,
        embedder: Option<&dyn Embedder>,
    ) -> io::Result<()> {
        self.db
            .conn()
            .execute(
                "UPDATE mem_records SET text = ?2, why = ?3, edited = 1 WHERE id = ?1",
                params![id, text.trim(), why.trim()],
            )
            .map_err(error)?;
        self.db
            .conn()
            .execute(
                "DELETE FROM mem_vectors WHERE kind = 'record' AND id = ?1",
                [id],
            )
            .map_err(error)?;
        if let Some(embedder) = embedder
            && let Ok(mut vectors) = embedder.embed(&[text.trim().to_string()])
            && let Some(vector) = vectors.pop()
        {
            self.put_vector("record", id, embedder.model(), &unit(vector))?;
        }
        Ok(())
    }

    /// Dismiss a record: it is hidden, and nothing that says the same is written again.
    pub fn dismiss(&self, id: i64) -> io::Result<()> {
        self.set_state(id, State::Dismissed)
    }

    /// Make a closed or dismissed record current again.
    pub fn reopen(&self, id: i64) -> io::Result<()> {
        self.set_state(id, State::Current)
    }

    fn set_state(&self, id: i64, state: State) -> io::Result<()> {
        self.db
            .conn()
            .execute(
                "UPDATE mem_records SET state = ?2, closed_at = ?3, replaced_by = NULL,
                                        closed_by_job = NULL WHERE id = ?1",
                params![id, state.key(), (state != State::Current).then(now)],
            )
            .map(|_| ())
            .map_err(error)
    }

    /// Remove a record for good. Only for what was just written by mistake ("Undo").
    pub fn delete(&self, id: i64) -> io::Result<()> {
        self.db.atomic(|| {
            let conn = self.db.conn();
            conn.execute(
                "UPDATE mem_records SET state = 'current', closed_at = NULL, replaced_by = NULL,
                                        closed_by_job = NULL WHERE replaced_by = ?1",
                [id],
            )
            .map_err(error)?;
            // Its links and its vector go with it.
            conn.execute("DELETE FROM mem_records WHERE id = ?1", [id])
                .map(|_| ())
                .map_err(error)
        })
    }

    /// Move a record to another project. What it is about by a path or a commit means
    /// nothing there, so those links become sources, which say where they were.
    pub fn move_to(&self, id: i64, project: i64) -> io::Result<()> {
        self.db.atomic(|| {
            let Some(record) = self.record(id)? else {
                return Err(io::Error::other(format!("there is no record {id}")));
            };
            if record.project == project {
                return Ok(());
            }
            if self.db.project(project)?.is_none() {
                return Err(io::Error::other(format!("there is no project {project}")));
            }
            let from = self
                .db
                .project(record.project)?
                .map(|p| p.name)
                .unwrap_or_default();
            let (bound, free): (Vec<Thing>, Vec<Thing>) = record
                .about
                .into_iter()
                .partition(|t| matches!(t.kind.as_str(), "file" | "doc" | "commit"));
            let mut sources = record.sources;
            sources.extend(bound.iter().map(|t| format!("{} in {from}", t.text())));
            self.db
                .conn()
                .execute(
                    "UPDATE mem_records SET project = ?2, sources = ?3, chunk = NULL,
                                            replaced_by = NULL WHERE id = ?1",
                    params![
                        id,
                        project,
                        serde_json::to_string(&sources).unwrap_or_default()
                    ],
                )
                .map_err(error)?;
            self.set_about(id, &free)
        })
    }

    /// Say what a record is about.
    pub fn set_things(&self, id: i64, about: &[Thing]) -> io::Result<()> {
        self.db.atomic(|| self.set_about(id, about))
    }

    /// Say that a record is about `thing`, or that it is not.
    pub fn relate(&self, id: i64, thing: &Thing, on: bool) -> io::Result<()> {
        self.db.atomic(|| {
            let mut about = self.about(id)?;
            about.retain(|t| t != thing);
            if on {
                about.push(thing.clone());
            }
            self.set_about(id, &about)
        })
    }

    /// Forget everything that was learned: records, runs, jobs, and what the extractor has
    /// read. Chunks, derived links, vectors of chunks and origins stay.
    pub fn forget_learned(&self) -> io::Result<()> {
        self.db.atomic(|| {
            for sql in [
                "DELETE FROM mem_records WHERE project = ?1",
                "DELETE FROM mem_runs WHERE project = ?1",
                "DELETE FROM mem_jobs WHERE project = ?1",
                "DELETE FROM mem_read WHERE project = ?1",
                "UPDATE tasks SET learned = NULL WHERE project = ?1",
                "UPDATE mem_chunks SET extracted = 0
                 WHERE source IN (SELECT id FROM mem_sources WHERE project = ?1)",
            ] {
                self.db.conn().execute(sql, [self.project]).map_err(error)?;
            }
            Ok(())
        })
    }

    // ----- vectors and recall -----

    /// Embed up to `limit` records, chunks and tasks, of every project, that have no vector
    /// of the embedder's model.
    /// Returns how many were embedded and how many still wait.
    pub fn embed_missing(
        &self,
        embedder: &dyn Embedder,
        limit: usize,
    ) -> io::Result<(usize, usize)> {
        let model = embedder.model();
        let mut todo: Vec<(&str, i64, String)> = Vec::new();
        for (kind, sql) in [
            (
                "record",
                "SELECT id, text FROM mem_records WHERE state <> 'dismissed'
                   AND id NOT IN (SELECT id FROM mem_vectors WHERE kind = 'record' AND model = ?1)",
            ),
            (
                "chunk",
                "SELECT id, heading || '\n' || text FROM mem_chunks
                 WHERE id NOT IN (SELECT id FROM mem_vectors WHERE kind = 'chunk' AND model = ?1)",
            ),
            (
                "task",
                "SELECT id, title || '\n' || words FROM tasks
                 WHERE id NOT IN (SELECT id FROM mem_vectors WHERE kind = 'task' AND model = ?1)",
            ),
        ] {
            let mut statement = self.db.conn().prepare(sql).map_err(error)?;
            let rows = statement
                .query_map([model], |row| {
                    Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(error)?;
            for (id, text) in rows.flatten() {
                todo.push((kind, id, text));
            }
        }
        let waiting = todo.len();
        todo.truncate(limit);
        if todo.is_empty() {
            return Ok((0, 0));
        }
        // A long section is cut: the models read a few hundred words.
        let texts: Vec<String> = todo
            .iter()
            .map(|(_, _, text)| text.chars().take(2000).collect())
            .collect();
        let vectors = embedder.embed(&texts).map_err(io::Error::other)?;
        for ((kind, id, _), vector) in todo.iter().zip(vectors) {
            self.put_vector(kind, *id, model, &unit(vector))?;
        }
        Ok((todo.len(), waiting - todo.len()))
    }

    /// Drop the vectors of every model but this one.
    pub fn drop_other_vectors(&self, model: &str) -> io::Result<()> {
        self.db
            .conn()
            .execute("DELETE FROM mem_vectors WHERE model <> ?1", [model])
            .map(|_| ())
            .map_err(error)
    }

    /// The projects a query looks in: this one and the global one, or all.
    fn scope(&self, everywhere: bool, column: &str) -> String {
        if everywhere {
            "1".into()
        } else {
            format!("{column} IN ({}, {GLOBAL})", self.project)
        }
    }

    fn keyword_ids(&self, sql: &str, query: &str) -> io::Result<Vec<i64>> {
        let mut statement = self.db.conn().prepare(sql).map_err(error)?;
        let rows = statement
            .query_map([query], |row| row.get(0))
            .map_err(error)?;
        rows.collect::<Result<_, _>>().map_err(error)
    }

    /// Find records, passages and tasks. Two lists are made, one by the words and one by meaning
    /// (when there is an embedder), and merged by position in each. What is linked to
    /// `about`, or one link away from it, and what is pinned, is raised.
    pub fn recall(
        &self,
        query: &Query<'_>,
        embedder: Option<&dyn Embedder>,
    ) -> io::Result<Vec<Hit>> {
        const EACH: usize = 40;
        let limit = if query.limit == 0 { 12 } else { query.limit };
        // (kind, id) -> (score, keyword, cosine)
        let mut merged: HashMap<(&str, i64), (f32, bool, Option<f32>)> = HashMap::new();
        if let Some(fts) = fts_query(query.words) {
            // Which rows may be found is part of the search: another project's best matches
            // must not use up this one's places. Records that are not to be shown neither.
            let states = if query.history {
                "r.state <> 'dismissed'"
            } else {
                "r.state = 'current'"
            };
            let records = format!(
                "SELECT r.id FROM mem_records_fts f JOIN mem_records r ON r.id = f.rowid
                 WHERE mem_records_fts MATCH ?1 AND {states} AND {}
                 ORDER BY f.rank LIMIT {EACH}",
                self.scope(query.everywhere, "r.project")
            );
            let chunks = format!(
                "SELECT c.id FROM mem_chunks_fts f JOIN mem_chunks c ON c.id = f.rowid
                 JOIN mem_sources s ON s.id = c.source
                 WHERE mem_chunks_fts MATCH ?1 AND {}
                 ORDER BY f.rank LIMIT {EACH}",
                self.scope(query.everywhere, "s.project")
            );
            let tasks = format!(
                "SELECT t.id FROM tasks_fts f JOIN tasks t ON t.id = f.rowid
                 WHERE tasks_fts MATCH ?1 AND {}
                 ORDER BY f.rank LIMIT {EACH}",
                self.scope(query.everywhere, "t.project")
            );
            for (kind, sql) in [("record", records), ("chunk", chunks), ("task", tasks)] {
                for (rank, id) in self.keyword_ids(&sql, &fts)?.into_iter().enumerate() {
                    let entry = merged.entry((kind, id)).or_insert((0.0, false, None));
                    entry.0 += 1.0 / (60.0 + rank as f32);
                    entry.1 = true;
                }
            }
        }
        if let Some(embedder) = embedder
            && !query.words.trim().is_empty()
            && let Ok(mut vectors) = embedder.embed(&[query.words.to_string()])
            && let Some(vector) = vectors.pop()
        {
            let vector = unit(vector);
            let mut near: Vec<(f32, &str, i64)> = Vec::new();
            let mut statement = self
                .db
                .conn()
                .prepare(&format!(
                    "SELECT v.kind, v.id, v.vector FROM mem_vectors v
                     JOIN mem_records r ON r.id = v.id
                     WHERE v.kind = 'record' AND v.model = ?1 AND {}
                     UNION ALL
                     SELECT v.kind, v.id, v.vector FROM mem_vectors v
                     JOIN mem_chunks c ON c.id = v.id JOIN mem_sources s ON s.id = c.source
                     WHERE v.kind = 'chunk' AND v.model = ?1 AND {}
                     UNION ALL
                     SELECT v.kind, v.id, v.vector FROM mem_vectors v
                     JOIN tasks t ON t.id = v.id
                     WHERE v.kind = 'task' AND v.model = ?1 AND {}",
                    self.scope(query.everywhere, "r.project"),
                    self.scope(query.everywhere, "s.project"),
                    self.scope(query.everywhere, "t.project")
                ))
                .map_err(error)?;
            let rows = statement
                .query_map([embedder.model()], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, Vec<u8>>(2)?,
                    ))
                })
                .map_err(error)?;
            for (kind, id, blob) in rows.flatten() {
                let cosine = dot(&vector, &from_blob(&blob));
                if cosine >= embedder.floor() {
                    near.push((
                        cosine,
                        match kind.as_str() {
                            "record" => "record",
                            "task" => "task",
                            _ => "chunk",
                        },
                        id,
                    ));
                }
            }
            near.sort_by(|a, b| b.0.total_cmp(&a.0));
            for (rank, (cosine, kind, id)) in near.into_iter().take(EACH).enumerate() {
                let entry = merged.entry((kind, id)).or_insert((0.0, false, None));
                entry.0 += 1.0 / (60.0 + rank as f32);
                entry.2 = Some(cosine);
            }
        }
        let near: BTreeSet<Thing> = match query.about {
            Some(thing) => self.neighbours(thing)?,
            None => BTreeSet::new(),
        };
        let mut hits = Vec::new();
        for ((kind, id), (mut score, keyword, cosine)) in merged {
            let how = match (keyword, cosine.is_some()) {
                (true, true) => How::Both,
                (false, true) => How::Meaning,
                _ => How::Keyword,
            };
            let found = if kind == "record" {
                let Some(record) = self.record(id)? else {
                    continue;
                };
                if record.state == State::Dismissed
                    || (record.state == State::Closed && !query.history)
                {
                    continue;
                }
                if let Some(thing) = query.about {
                    if record.about.contains(thing) {
                        score *= 1.6;
                    } else if record.about.iter().any(|t| near.contains(t)) {
                        score *= 1.25;
                    }
                }
                if record.pinned {
                    score *= 1.25;
                }
                // A statement is worth more than the passage it was drawn from.
                score *= 1.1;
                Found::Record(Box::new(record))
            } else if kind == "task" {
                if query.records_only || query.no_tasks {
                    continue;
                }
                let Some(task) = self.db.task(id)?.filter(|t| query.history || !t.archived) else {
                    continue;
                };
                if query.about.is_some_and(|thing| task.about.contains(thing)) {
                    score *= 1.6;
                }
                // What is done is mostly history; what it taught is in the memories.
                if task.done() {
                    score *= 0.8;
                }
                Found::Task(Box::new(task))
            } else {
                if query.records_only {
                    continue;
                }
                let Some(passage) = self.passage(id)? else {
                    continue;
                };
                if let (Some(thing), Found::Passage { source, .. }) = (query.about, &passage)
                    && thing.kind == "doc"
                    && thing.id == source.1
                {
                    score *= 1.6;
                }
                passage
            };
            hits.push(Hit {
                found,
                how,
                cosine,
                score,
            });
        }
        hits.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| dated(&b.found).cmp(&dated(&a.found)))
        });
        hits.truncate(limit);
        Ok(hits)
    }

    /// A chunk as a passage.
    pub fn passage(&self, chunk: i64) -> io::Result<Option<Found>> {
        self.db
            .conn()
            .query_row(
                "SELECT s.kind, s.key, c.heading, c.line, c.text, s.project FROM mem_chunks c
                 JOIN mem_sources s ON s.id = c.source WHERE c.id = ?1",
                [chunk],
                |row| {
                    Ok(Found::Passage {
                        chunk,
                        project: row.get(5)?,
                        source: (row.get(0)?, row.get(1)?),
                        heading: row.get(2)?,
                        line: usize::try_from(row.get::<_, i64>(3)?).unwrap_or(0),
                        text: row.get(4)?,
                    })
                },
            )
            .optional()
            .map_err(error)
    }

    // ----- origins -----

    /// Record where a file an agent wrote came from.
    pub fn add_origin(&self, path: &str, session: &str, origin: &Origin) -> io::Result<i64> {
        let body = serde_json::to_string(origin).map_err(io::Error::other)?;
        self.db
            .conn()
            .execute(
                "INSERT INTO mem_origins (path, at, session, body, project)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    path,
                    if origin.at > 0 { origin.at } else { now() },
                    session,
                    body,
                    self.project
                ],
            )
            .map_err(error)?;
        Ok(self.db.conn().last_insert_rowid())
    }

    /// What is known of where `path` came from, oldest first.
    pub fn origins_of(&self, path: &str) -> io::Result<Vec<Origin>> {
        let mut statement = self
            .db
            .conn()
            .prepare(
                "SELECT id, at, session, body FROM mem_origins
                 WHERE path = ?1 AND project = ?2 ORDER BY at, id",
            )
            .map_err(error)?;
        let rows = statement
            .query_map(params![path, self.project], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ))
            })
            .map_err(error)?;
        Ok(rows
            .flatten()
            .map(|(id, at, session, body)| {
                let mut origin: Origin = serde_json::from_str(&body).unwrap_or_default();
                origin.id = id;
                origin.at = at;
                origin.session = session;
                origin.path = path.to_string();
                origin
            })
            .collect())
    }

    /// The latest origins of the project's files, newest first.
    pub fn origins(&self, limit: usize) -> io::Result<Vec<Origin>> {
        let mut statement = self
            .db
            .conn()
            .prepare(
                "SELECT id, path, at, session, body FROM mem_origins WHERE project = ?1
                 ORDER BY at DESC, id DESC LIMIT ?2",
            )
            .map_err(error)?;
        let rows = statement
            .query_map(
                params![self.project, i64::try_from(limit).unwrap_or(i64::MAX)],
                |row| {
                    let body: String = row.get(4)?;
                    let mut origin: Origin = serde_json::from_str(&body).unwrap_or_default();
                    origin.id = row.get(0)?;
                    origin.path = row.get(1)?;
                    origin.at = row.get(2)?;
                    origin.session = row.get(3)?;
                    Ok(origin)
                },
            )
            .map_err(error)?;
        rows.collect::<Result<_, _>>().map_err(error)
    }

    // ----- jobs and runs -----

    pub fn add_job(&self, job: &Job) -> io::Result<i64> {
        let body = serde_json::to_string(job).map_err(io::Error::other)?;
        self.db
            .conn()
            .execute(
                "INSERT INTO mem_jobs (body, project) VALUES (?1, ?2)",
                params![body, self.project],
            )
            .map_err(error)?;
        Ok(self.db.conn().last_insert_rowid())
    }

    pub fn put_job(&self, job: &Job) -> io::Result<()> {
        let body = serde_json::to_string(job).map_err(io::Error::other)?;
        self.db
            .conn()
            .execute(
                "UPDATE mem_jobs SET body = ?2 WHERE id = ?1",
                params![job.id, body],
            )
            .map(|_| ())
            .map_err(error)
    }

    /// Change a job as it is now, whoever wrote it last.
    pub fn change_job(&self, id: i64, change: impl FnOnce(&mut Job)) -> io::Result<()> {
        self.db.atomic(|| {
            let Some(mut job) = self.job(id)? else {
                return Ok(());
            };
            change(&mut job);
            self.put_job(&job)
        })
    }

    /// The project's jobs, newest first.
    pub fn jobs(&self) -> io::Result<Vec<Job>> {
        let mut statement = self
            .db
            .conn()
            .prepare("SELECT id, body FROM mem_jobs WHERE project = ?1 ORDER BY id DESC")
            .map_err(error)?;
        let rows = statement
            .query_map([self.project], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(error)?;
        Ok(rows
            .flatten()
            .filter_map(|(id, body)| {
                let mut job: Job = serde_json::from_str(&body).ok()?;
                job.id = id;
                Some(job)
            })
            .collect())
    }

    pub fn job(&self, id: i64) -> io::Result<Option<Job>> {
        Ok(self.jobs()?.into_iter().find(|job| job.id == id))
    }

    /// Undo a job: its records are removed and the records it closed are current again.
    /// Records of the job that were pinned or edited since are kept, and returned.
    pub fn undo_job(&self, id: i64) -> io::Result<Vec<Record>> {
        self.db.atomic(|| self.undo(id))
    }

    fn undo(&self, id: i64) -> io::Result<Vec<Record>> {
        let records = self.records_where("WHERE job = ?1", &[&id])?;
        let given = self.job(id)?.map(|job| job.given).unwrap_or_default();
        let (kept, gone): (Vec<Record>, Vec<Record>) = records
            .into_iter()
            .partition(|r| (r.pinned || r.edited) && !given.contains(&r.id));
        for record in &gone {
            self.delete(record.id)?;
        }
        // What the job closed in favour of a record that is kept stays closed.
        self.db
            .conn()
            .execute(
                "UPDATE mem_records SET state = 'current', closed_at = NULL, replaced_by = NULL,
                                        closed_by_job = NULL
                 WHERE closed_by_job = ?1
                   AND (replaced_by IS NULL
                        OR replaced_by NOT IN (SELECT id FROM mem_records))",
                [id],
            )
            .map_err(error)?;
        // What the job added to records that were there before it is taken back.
        let merges: Vec<(i64, String, String)> = {
            let mut statement = self
                .db
                .conn()
                .prepare("SELECT record, source, about FROM mem_merges WHERE job = ?1")
                .map_err(error)?;
            let rows = statement
                .query_map([id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
                .map_err(error)?;
            rows.flatten().collect()
        };
        for (record, source, about) in merges {
            let Some(before) = self.record(record)? else {
                continue;
            };
            let added: Vec<String> = serde_json::from_str(&about).unwrap_or_default();
            let sources: Vec<&String> = before
                .sources
                .iter()
                .filter(|s| source.is_empty() || **s != source)
                .collect();
            self.db
                .conn()
                .execute(
                    "UPDATE mem_records SET sources = ?2 WHERE id = ?1",
                    params![record, serde_json::to_string(&sources).unwrap_or_default()],
                )
                .map_err(error)?;
            let kept: Vec<Thing> = before
                .about
                .into_iter()
                .filter(|thing| !added.contains(&thing.text()))
                .collect();
            self.set_about(record, &kept)?;
        }
        self.db
            .conn()
            .execute("DELETE FROM mem_merges WHERE job = ?1", [id])
            .map_err(error)?;
        if let Some(mut job) = self.job(id)? {
            // The documents are read again by a later job.
            self.forget_extraction(&job.files[..job.done.min(job.files.len())])?;
            job.state = JobState::Undone;
            self.put_job(&job)?;
        }
        Ok(kept)
    }

    pub fn add_run(&self, job: Option<i64>, run: &Run) -> io::Result<i64> {
        let body = serde_json::to_string(run).map_err(io::Error::other)?;
        self.db
            .conn()
            .execute(
                "INSERT INTO mem_runs (at, job, body, project) VALUES (?1, ?2, ?3, ?4)",
                params![now(), job, body, self.project],
            )
            .map_err(error)?;
        Ok(self.db.conn().last_insert_rowid())
    }

    pub fn put_run(&self, run: &Run) -> io::Result<()> {
        let body = serde_json::to_string(run).map_err(io::Error::other)?;
        self.db
            .conn()
            .execute(
                "UPDATE mem_runs SET body = ?2 WHERE id = ?1",
                params![run.id, body],
            )
            .map(|_| ())
            .map_err(error)
    }

    /// Change a run as it is now, whoever wrote it last.
    pub fn change_run(&self, id: i64, change: impl FnOnce(&mut Run)) -> io::Result<()> {
        self.db.atomic(|| {
            let Some(mut run) = self.run(id)? else {
                return Ok(());
            };
            change(&mut run);
            self.put_run(&run)
        })
    }

    pub fn run(&self, id: i64) -> io::Result<Option<Run>> {
        Ok(self
            .runs_where("WHERE id = ?1 AND project = ?2", &[&id, &self.project])?
            .pop())
    }

    /// The latest runs, newest first.
    pub fn runs(&self, limit: usize) -> io::Result<Vec<Run>> {
        self.runs_where(
            &format!("WHERE project = ?1 ORDER BY id DESC LIMIT {limit}"),
            &[&self.project],
        )
    }

    fn runs_where(&self, clause: &str, args: &[&dyn rusqlite::ToSql]) -> io::Result<Vec<Run>> {
        let mut statement = self
            .db
            .conn()
            .prepare(&format!("SELECT id, at, job, body FROM mem_runs {clause}"))
            .map_err(error)?;
        let rows = statement
            .query_map(args, |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                    row.get::<_, String>(3)?,
                ))
            })
            .map_err(error)?;
        Ok(rows
            .flatten()
            .filter_map(|(id, at, job, body)| {
                let mut run: Run = serde_json::from_str(&body).ok()?;
                run.id = id;
                run.at = at;
                run.job = job;
                Some(run)
            })
            .collect())
    }

    /// What the background extractor (runs of no job) has spent since `since`.
    pub fn spent_since(&self, since: i64) -> io::Result<f64> {
        Ok(self
            .runs_where(
                "WHERE at >= ?1 AND job IS NULL AND project = ?2",
                &[&since, &self.project],
            )?
            .iter()
            .map(|run| run.cost)
            .sum())
    }

    /// What all runs of the extractor, of every project and job, have spent since `since`.
    pub fn spent_everywhere(&self, since: i64) -> io::Result<f64> {
        Ok(self
            .runs_where("WHERE at >= ?1", &[&since])?
            .iter()
            // The sum of nothing is -0.0.
            .fold(0.0, |sum, run| sum + run.cost))
    }

    pub fn counts(&self) -> io::Result<Counts> {
        let mut counts = Counts::default();
        let conn = self.db.conn();
        let mut statement = conn
            .prepare(
                "SELECT kind, state, pinned, count(*) FROM mem_records WHERE project = ?1
                 GROUP BY 1, 2, 3",
            )
            .map_err(error)?;
        let rows = statement
            .query_map([self.project], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, bool>(2)?,
                    usize::try_from(row.get::<_, i64>(3)?).unwrap_or(0),
                ))
            })
            .map_err(error)?;
        for (kind, state, pinned, n) in rows.flatten() {
            match State::parse(&state) {
                State::Current => {
                    *counts.current.entry(kind).or_default() += n;
                    if pinned {
                        counts.pinned += n;
                    }
                }
                State::Closed => counts.closed += n,
                State::Dismissed => counts.dismissed += n,
            }
        }
        let mut statement = conn
            .prepare("SELECT kind, count(*) FROM mem_sources WHERE project = ?1 GROUP BY kind")
            .map_err(error)?;
        let rows = statement
            .query_map([self.project], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    usize::try_from(row.get::<_, i64>(1)?).unwrap_or(0),
                ))
            })
            .map_err(error)?;
        counts.sources = rows.flatten().collect();
        let one = |sql: &str| -> io::Result<usize> {
            conn.query_row(sql, [self.project], |row| row.get::<_, i64>(0))
                .map(|n| usize::try_from(n).unwrap_or(0))
                .map_err(error)
        };
        counts.chunks = one("SELECT count(*) FROM mem_chunks c
             JOIN mem_sources s ON s.id = c.source WHERE s.project = ?1")?;
        counts.waiting = one("SELECT count(*) FROM mem_chunks c
             JOIN mem_sources s ON s.id = c.source
             WHERE s.project = ?1 AND c.extracted = 0")?;
        counts.vectors = one("SELECT count(*) FROM mem_vectors v WHERE
             (v.kind = 'record' AND v.id IN (SELECT id FROM mem_records WHERE project = ?1))
             OR (v.kind = 'chunk' AND v.id IN (SELECT c.id FROM mem_chunks c
                 JOIN mem_sources s ON s.id = c.source WHERE s.project = ?1))")?;
        Ok(counts)
    }
}

fn dated(found: &Found) -> i64 {
    match found {
        Found::Record(record) => record.dated,
        Found::Passage { .. } => 0,
        Found::Task(task) => task.updated_at / 1000,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::docs::sections;
    use crate::testing::{open, scratch};

    fn any(_: &Thing) -> bool {
        true
    }

    fn rule(text: &str, about: &[&str]) -> NewRecord {
        NewRecord {
            kind: Some(Kind::Rule),
            text: text.into(),
            origin: "extracted".into(),
            source: "docs/ART.md › Budgets".into(),
            about: about.iter().filter_map(|t| Thing::parse(t)).collect(),
            ..NewRecord::default()
        }
    }

    const ART: &str = "# Art bible\n\nIntro.\n\n## Budgets\n\nProps: at most 800 triangles, \
        pivot at the base.\n\n## Kits\n\n### Crypt\n\nCold greys and one rust accent.\n";

    #[test]
    fn a_document_is_cut_at_its_headings_and_only_changed_sections_are_new() {
        let dir = scratch("mem-chunks");
        let mut memory = open(&dir).unwrap();
        let settings = Settings::default();
        let dates = HashMap::from([("docs/ART.md".to_string(), 100_i64)]);
        let cut = sections("docs/ART.md", ART);
        assert_eq!(memory.sync_docs(&cut, &dates, &settings).unwrap(), 3);
        assert_eq!(
            memory.sync_docs(&cut, &dates, &settings).unwrap(),
            0,
            "unchanged"
        );
        let pending = memory.pending(&["doc"], None).unwrap();
        assert_eq!(
            pending
                .iter()
                .map(|p| p.heading.as_str())
                .collect::<Vec<_>>(),
            [
                "Art bible",
                "Art bible › Budgets",
                "Art bible › Kits › Crypt"
            ]
        );
        assert_eq!(pending[0].dated, 100);
        memory
            .mark_extracted(&pending.iter().map(|p| p.chunk).collect::<Vec<_>>())
            .unwrap();
        assert!(memory.pending(&["doc"], None).unwrap().is_empty());

        // One section changes: one chunk is new, and only it waits.
        let changed = ART.replace("800 triangles", "600 triangles");
        let cut = sections("docs/ART.md", &changed);
        assert_eq!(memory.sync_docs(&cut, &dates, &settings).unwrap(), 1);
        let pending = memory.pending(&["doc"], None).unwrap();
        assert_eq!(pending.len(), 1);
        assert!(pending[0].text.contains("600"));
        assert_eq!(memory.counts().unwrap().chunks, 3);

        // A folder that is left out, and a document that is gone.
        let excluded = Settings {
            excluded: vec!["docs".into()],
            ..Settings::default()
        };
        memory.sync_docs(&cut, &dates, &excluded).unwrap();
        assert_eq!(memory.counts().unwrap().chunks, 0);
        // An open file cannot be deleted on Windows.
        drop(memory);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_record_is_checked_before_it_is_written() {
        let dir = scratch("mem-records");
        let memory = open(&dir).unwrap();
        let known = |thing: &Thing| thing.id != "src/nope";

        let id = memory
            .remember(
                &rule("Props have at most 800 triangles.", &["concept:prop"]),
                &known,
                None,
            )
            .unwrap()
            .unwrap();
        assert_eq!(id, Written::New(1));
        // Something that does not exist.
        let refused = memory
            .remember(&rule("The nope is blue.", &["file:src/nope"]), &known, None)
            .unwrap();
        assert!(refused.unwrap_err().contains("does not exist"));
        // No kind, no words.
        assert!(
            memory
                .remember(&NewRecord::default(), &known, None)
                .unwrap()
                .is_err()
        );
        assert!(
            memory
                .remember(&rule("short", &[]), &known, None)
                .unwrap()
                .is_err()
        );

        // The same statement from another document adds a source.
        let mut again = rule("Props have at most 800 triangles", &["concept:kit:crypt"]);
        again.source = "docs/PROPS.md › Limits".into();
        assert_eq!(
            memory.remember(&again, &known, None).unwrap().unwrap(),
            Written::Merged(1)
        );
        let record = memory.record(1).unwrap().unwrap();
        assert_eq!(
            record.sources,
            ["docs/ART.md › Budgets", "docs/PROPS.md › Limits"]
        );
        assert_eq!(record.about.len(), 2);

        // Dismissed: not written again.
        memory.dismiss(1).unwrap();
        let refused = memory.remember(&again, &known, None).unwrap();
        assert!(refused.unwrap_err().contains("dismissed"));
        assert!(
            memory
                .records_about(&Thing::new("concept", "prop"))
                .unwrap()
                .is_empty()
        );
        // An open file cannot be deleted on Windows.
        drop(memory);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_newer_record_closes_the_older_and_history_keeps_both() {
        let dir = scratch("mem-supersede");
        let memory = open(&dir).unwrap();
        let rifle = Thing::new("concept", "rifle");
        let mut old = rule("Each rifle gets its own 1024 texture.", &["concept:rifle"]);
        old.dated = 100;
        let old_id = memory.remember(&old, &any, None).unwrap().unwrap().id();

        // An older document cannot close it.
        let mut older = rule("Rifles use hand-painted 2048 textures.", &[]);
        older.dated = 50;
        assert!(
            memory
                .supersede(old_id, &older, &any, None)
                .unwrap()
                .is_err()
        );

        let mut new = rule("Rifles share the 512 rifle atlas.", &[]);
        new.dated = 200;
        new.why = "The per-weapon textures cost 40 MB.".into();
        let new_id = memory
            .supersede(old_id, &new, &any, None)
            .unwrap()
            .unwrap()
            .id();
        let about = memory.records_about(&rifle).unwrap();
        assert_eq!(about.len(), 2);
        assert_eq!((about[0].id, about[0].state), (new_id, State::Current));
        assert_eq!((about[1].id, about[1].state), (old_id, State::Closed));
        assert_eq!(about[1].replaced_by, Some(new_id));
        assert_eq!(
            about[0].about,
            std::slice::from_ref(&rifle),
            "the links are carried over"
        );
        // Closed already.
        assert!(memory.supersede(old_id, &new, &any, None).unwrap().is_err());

        // A pinned record is not replaced.
        memory.pin(new_id, true).unwrap();
        let mut newer = rule("Rifles share a 256 atlas.", &[]);
        newer.dated = 300;
        assert!(
            memory
                .supersede(new_id, &newer, &any, None)
                .unwrap()
                .is_err()
        );

        // "Undo" of the replacement opens the old one again.
        memory.delete(new_id).unwrap();
        let about = memory.records_about(&rifle).unwrap();
        assert_eq!(about.len(), 1);
        assert_eq!(about[0].state, State::Current);
        // An open file cannot be deleted on Windows.
        drop(memory);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn recall_merges_words_and_meaning_and_raises_what_is_linked() {
        let dir = scratch("mem-recall");
        let mut memory = open(&dir).unwrap();
        let cut = sections("docs/ART.md", ART);
        memory
            .sync_docs(&cut, &HashMap::new(), &Settings::default())
            .unwrap();
        let embedder = WordHash;
        memory
            .remember(
                &rule(
                    "Crypt props use cold greys with one rust accent.",
                    &["concept:kit:crypt"],
                ),
                &any,
                Some(&embedder),
            )
            .unwrap()
            .unwrap();
        memory
            .remember(
                &rule("Rifles share the 512 rifle atlas.", &["file:src/scarx"]),
                &any,
                Some(&embedder),
            )
            .unwrap()
            .unwrap();
        assert_eq!(memory.embed_missing(&embedder, 100).unwrap(), (3, 0));
        assert_eq!(memory.embed_missing(&embedder, 100).unwrap(), (0, 0));

        // A question in plain words: the stop words do not get in the way.
        let query = Query {
            words: "why do the rifles share an atlas?",
            ..Query::default()
        };
        let hits = memory.recall(&query, Some(&embedder)).unwrap();
        let Found::Record(first) = &hits[0].found else {
            panic!("a record first: {hits:?}");
        };
        assert!(first.text.contains("512"));
        assert_eq!(hits[0].how, How::Both);

        // Keywords alone find the passage and the record of the crypt.
        let query = Query {
            words: "rust accent",
            ..Query::default()
        };
        let hits = memory.recall(&query, None).unwrap();
        assert_eq!(hits.len(), 2);
        assert!(hits.iter().all(|h| h.how == How::Keyword));
        assert!(matches!(&hits[0].found, Found::Record(r) if r.text.contains("Crypt")));
        assert!(
            matches!(&hits[1].found, Found::Passage { heading, .. } if heading.ends_with("Crypt"))
        );

        // What is about the thing asked for comes first.
        memory
            .remember(
                &rule(
                    "The atlas of the handguns is 256 wide.",
                    &["concept:handgun"],
                ),
                &any,
                Some(&embedder),
            )
            .unwrap()
            .unwrap();
        let scarx = Thing::new("file", "src/scarx");
        let query = Query {
            words: "atlas",
            about: Some(&scarx),
            records_only: true,
            ..Query::default()
        };
        let hits = memory.recall(&query, None).unwrap();
        assert!(matches!(&hits[0].found, Found::Record(r) if r.about.contains(&scarx)));
        assert_eq!(hits.len(), 2);

        // Nothing typed is read as search syntax.
        let query = Query {
            words: "\"atlas\" AND (NOT",
            ..Query::default()
        };
        assert!(!memory.recall(&query, None).unwrap().is_empty());
        // An open file cannot be deleted on Windows.
        drop(memory);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_near_statement_is_one_record_when_there_is_an_embedder() {
        let dir = scratch("mem-near");
        let memory = open(&dir).unwrap();
        let embedder = WordHash;
        let first = rule(
            "Props have at most 800 triangles and the pivot at the base.",
            &[],
        );
        memory
            .remember(&first, &any, Some(&embedder))
            .unwrap()
            .unwrap();
        // The same words in another order.
        let again = rule(
            "Pivot at the base, and at most 800 triangles: props have that.",
            &[],
        );
        assert_eq!(
            memory
                .remember(&again, &any, Some(&embedder))
                .unwrap()
                .unwrap(),
            Written::Merged(1)
        );
        let other = rule("Rifles share the 512 rifle atlas.", &[]);
        assert_eq!(
            memory
                .remember(&other, &any, Some(&embedder))
                .unwrap()
                .unwrap(),
            Written::New(2)
        );
        // An open file cannot be deleted on Windows.
        drop(memory);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_what_says_nothing_is_ignored_when_two_statements_are_compared() {
        assert_eq!(normal("Retry `3` times."), normal("retry 3  times"));
        for (a, b) in [
            ("Retry 3 times", "Retry 5 times"),
            ("Migrate from Postgres", "Migrate to Postgres"),
            ("The core is in C++", "The core is in C#"),
            ("Plan A is used", "Plan B is used"),
        ] {
            assert_ne!(normal(a), normal(b));
        }
    }

    /// An embedder for which every two texts mean the same: the worst case for a
    /// correction, which differs from what it corrects by a number.
    struct AllAlike;

    impl Embedder for AllAlike {
        fn model(&self) -> &str {
            "all-alike"
        }

        fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
            Ok(texts.iter().map(|_| vec![1.0, 0.0]).collect())
        }
    }

    #[test]
    fn a_correction_is_not_merged_into_what_it_corrects() {
        let root = scratch("memory-correction");
        let memory = open(&root).unwrap();
        let old = memory
            .remember(
                &rule("Props have at most 800 triangles.", &[]),
                &any,
                Some(&AllAlike),
            )
            .unwrap()
            .unwrap()
            .id();
        let new = memory
            .supersede(
                old,
                &rule("Props have at most 600 triangles.", &[]),
                &any,
                Some(&AllAlike),
            )
            .unwrap()
            .unwrap();
        assert!(matches!(new, Written::New(id) if id != old), "{new:?}");
        let before = memory.record(old).unwrap().unwrap();
        assert_eq!(before.state, State::Closed);
        assert_eq!(before.replaced_by, Some(new.id()));
        assert_eq!(
            memory.record(new.id()).unwrap().unwrap().text,
            "Props have at most 600 triangles."
        );
        // The very same words replace nothing.
        let again = memory
            .supersede(
                new.id(),
                &rule("props have at most 600 triangles", &[]),
                &any,
                Some(&AllAlike),
            )
            .unwrap();
        assert!(again.unwrap_err().contains("already says exactly this"));
        // Without `supersede` too: another number is another record, the same number is not.
        let other = memory
            .remember(
                &rule("Props have at most 400 triangles.", &[]),
                &any,
                Some(&AllAlike),
            )
            .unwrap()
            .unwrap();
        assert!(matches!(other, Written::New(_)), "{other:?}");
        let same = memory
            .remember(
                &rule("A prop never has more than 600 triangles.", &[]),
                &any,
                Some(&AllAlike),
            )
            .unwrap()
            .unwrap();
        assert_eq!(same, Written::Merged(new.id()));
        assert_eq!(numbers("1,500 tris, 2.5 m, v2."), ["1500", "2.5", "2"]);
    }

    #[test]
    fn what_was_read_stays_read_when_a_document_goes_and_comes_back() {
        let root = scratch("memory-read-marks");
        let mut memory = open(&root).unwrap();
        let docs = sections("docs/ART.md", ART);
        let dates = HashMap::new();
        let settings = Settings::default();
        memory.sync_docs(&docs, &dates, &settings).unwrap();
        let pending = memory.pending(&["doc"], None).unwrap();
        let all = pending.len();
        // One section is left unread.
        let read: Vec<i64> = pending.iter().skip(1).map(|p| p.chunk).collect();
        memory.mark_extracted(&read).unwrap();
        // Another branch has no such document; then the first branch is back.
        memory.sync_docs(&[], &dates, &settings).unwrap();
        assert!(memory.documents().unwrap().is_empty());
        memory.sync_docs(&docs, &dates, &settings).unwrap();
        assert_eq!(memory.pending(&["doc"], None).unwrap().len(), 1);
        // Reading everything again is still possible, and a full reset forgets the marks.
        memory
            .forget_extraction(&["docs/ART.md".to_string()])
            .unwrap();
        assert_eq!(memory.pending(&["doc"], None).unwrap().len(), all);
    }

    #[test]
    fn undoing_a_job_takes_back_what_it_added_to_older_records() {
        let root = scratch("memory-merge-undo");
        let memory = open(&root).unwrap();
        let mine = memory
            .remember(
                &rule("Props have at most 800 triangles.", &["concept:props"]),
                &any,
                None,
            )
            .unwrap()
            .unwrap()
            .id();
        let job = memory.add_job(&Job::default()).unwrap();
        let merged = memory
            .remember(
                &NewRecord {
                    job: Some(job),
                    source: "doc:docs/NEW.md".into(),
                    ..rule("Props have at most 800 triangles.", &["concept:crypt kit"])
                },
                &any,
                None,
            )
            .unwrap()
            .unwrap();
        assert_eq!(merged, Written::Merged(mine));
        let record = memory.record(mine).unwrap().unwrap();
        assert_eq!(record.sources.len(), 2);
        assert_eq!(record.about.len(), 2);
        memory.undo_job(job).unwrap();
        let record = memory.record(mine).unwrap().unwrap();
        assert_eq!(record.sources, vec!["docs/ART.md › Budgets".to_string()]);
        assert_eq!(record.about, vec![Thing::new("concept", "props")]);
    }

    #[test]
    fn a_job_can_be_undone_and_keeps_what_the_user_touched() {
        let dir = scratch("mem-undo");
        let memory = open(&dir).unwrap();
        let before = memory
            .remember(
                &rule("Each rifle gets its own 1024 texture.", &[]),
                &any,
                None,
            )
            .unwrap()
            .unwrap()
            .id();
        let job = memory
            .add_job(&Job {
                files: vec!["docs/ART.md".into()],
                state: JobState::Done,
                done: 1,
                ..Job::default()
            })
            .unwrap();
        let of_job = |text: &str| NewRecord {
            job: Some(job),
            ..rule(text, &[])
        };
        let replacement = memory
            .supersede(
                before,
                &of_job("Rifles share the 512 rifle atlas."),
                &any,
                None,
            )
            .unwrap()
            .unwrap()
            .id();
        let kept = memory
            .remember(&of_job("Handguns share one 256 atlas."), &any, None)
            .unwrap()
            .unwrap()
            .id();
        let gone = memory
            .remember(&of_job("Shotguns have no atlas at all."), &any, None)
            .unwrap()
            .unwrap()
            .id();
        memory.pin(kept, true).unwrap();

        let left = memory.undo_job(job).unwrap();
        assert_eq!(left.iter().map(|r| r.id).collect::<Vec<_>>(), [kept]);
        assert!(memory.record(gone).unwrap().is_none());
        assert!(memory.record(replacement).unwrap().is_none());
        let reopened = memory.record(before).unwrap().unwrap();
        assert_eq!(
            (reopened.state, reopened.replaced_by),
            (State::Current, None)
        );
        assert_eq!(memory.job(job).unwrap().unwrap().state, JobState::Undone);
        // An open file cannot be deleted on Windows.
        drop(memory);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn links_origins_runs_and_settings_are_kept() {
        let dir = scratch("mem-rest");
        let mut memory = open(&dir).unwrap();
        let scarx = Thing::new("file", "src/scarx");
        let atlas = Thing::new("file", "assets/rifle_atlas.png");
        let link = LinkRow {
            a: scarx.clone(),
            rel: "uses".into(),
            b: atlas.clone(),
            label: "texture".into(),
        };
        memory
            .set_links("derived:entities", std::slice::from_ref(&link))
            .unwrap();
        memory
            .set_links("derived:entities", std::slice::from_ref(&link))
            .unwrap();
        assert_eq!(memory.links_of(&atlas).unwrap(), [link]);
        assert_eq!(
            memory.neighbours(&atlas).unwrap(),
            BTreeSet::from([scarx.clone()])
        );
        // A record about the entity is one link away from the atlas.
        memory
            .remember(
                &rule(
                    "The SCAR-X shares the 512 rifle atlas.",
                    &["file:src/scarx"],
                ),
                &any,
                None,
            )
            .unwrap()
            .unwrap();
        assert_eq!(memory.records_about(&scarx).unwrap().len(), 1);
        assert!(
            memory
                .links_of(&scarx)
                .unwrap()
                .iter()
                .all(|l| l.rel == "uses")
        );

        let origin = Origin {
            created: true,
            prompt: "Make an ammo crate".into(),
            tools: vec!["Write".into()],
            ..Origin::default()
        };
        memory
            .add_origin("assets/props/AmmoCrate.obj", "s1", &origin)
            .unwrap();
        let origins = memory.origins_of("assets/props/AmmoCrate.obj").unwrap();
        assert_eq!(origins.len(), 1);
        assert!(origins[0].created && origins[0].session == "s1");
        assert_eq!(memory.origins(10).unwrap(), origins);

        let run = memory
            .add_run(
                None,
                &Run {
                    source: "docs/ART.md".into(),
                    cost: 0.25,
                    ..Run::default()
                },
            )
            .unwrap();
        assert!((memory.spent_since(0).unwrap() - 0.25).abs() < 1e-9);
        assert_eq!(memory.run(run).unwrap().unwrap().source, "docs/ART.md");
        assert!(memory.spent_since(now() + 10).unwrap() < 1e-9);
        assert_eq!(
            memory.spent_everywhere(0).unwrap(),
            memory.spent_since(0).unwrap()
        );
        assert!(
            memory
                .spent_everywhere(now() + 10)
                .unwrap()
                .is_sign_positive()
        );

        let mut settings = memory.settings();
        assert!(!settings.extract && settings.origins);
        settings.extract = true;
        settings.excluded = vec!["docs/legal/".into()];
        memory.set_settings(&settings).unwrap();
        let settings = memory.settings();
        assert!(settings.extract);
        assert!(settings.excludes("docs/legal/NDA.md") && !settings.excludes("docs/legalese.md"));

        memory.forget_learned().unwrap();
        assert!(memory.records().unwrap().is_empty());
        assert_eq!(
            memory.links_of(&atlas).unwrap().len(),
            1,
            "derived links stay"
        );
        // An open file cannot be deleted on Windows.
        drop(memory);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
