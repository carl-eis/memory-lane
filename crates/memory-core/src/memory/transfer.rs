//! Memory as a file: what one project has learned, written out so that someone else with
//! the same project can take it in and need not pay to read the documents again.
//!
//! The file holds the records with what they are about, which sections the extractor has
//! read (by their hash), and where the files agents wrote came from. It does not hold the
//! chunks, the derived links or the vectors: each machine makes those from its own checkout
//! for free. Nor the jobs and runs, which say what one person spent.
//!
//! Taking a file in only adds. A record that is already there, in any state, is left as it
//! is; a current one gains the file's sources and things. The whole import is a job, so
//! it can be undone like an ingest job.

use std::collections::{BTreeSet, HashMap};
use std::io;

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::{Job, JobState, Kind, Memory, State, Thing, error, normal, now};

/// What an export says it is.
pub const FORMAT: &str = "memory-lane";
/// The newest layout of the file this build reads and the one it writes.
pub const VERSION: u32 = 1;

/// A memory file.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Export {
    pub format: String,
    pub version: u32,
    /// When it was written, in seconds since 1970.
    #[serde(default)]
    pub exported: i64,
    /// The project's name, to show. Nothing is checked against it.
    #[serde(default)]
    pub project: String,
    #[serde(default)]
    pub records: Vec<ExportRecord>,
    /// The sections the extractor has read.
    #[serde(default)]
    pub read: Vec<ReadMark>,
    #[serde(default)]
    pub origins: Vec<ExportOrigin>,
}

/// A record in a memory file. Its `id` only names it inside the file.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ExportRecord {
    pub id: i64,
    pub kind: String,
    pub text: String,
    #[serde(default)]
    pub why: String,
    #[serde(default)]
    pub origin: String,
    #[serde(default)]
    pub sources: Vec<String>,
    /// The section it rests on.
    #[serde(default)]
    pub rests_on: Option<Passage>,
    #[serde(default)]
    pub created: i64,
    #[serde(default)]
    pub dated: i64,
    /// `current`, `closed` or `dismissed`.
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub closed_at: Option<i64>,
    /// The record of this file that replaced it.
    #[serde(default)]
    pub replaced_by: Option<i64>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub edited: bool,
    #[serde(default)]
    pub session: Option<String>,
    /// What it is about, each as `kind:id`.
    #[serde(default)]
    pub about: Vec<String>,
}

/// A section of a source, by its heading.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Passage {
    pub kind: String,
    pub key: String,
    pub heading: String,
}

/// A section the extractor has read: the source and the hash the section had.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadMark {
    pub kind: String,
    pub key: String,
    pub hash: String,
}

/// Where a file an agent wrote came from.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ExportOrigin {
    pub path: String,
    pub at: i64,
    #[serde(default)]
    pub session: String,
    pub body: serde_json::Value,
}

/// What an import did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Imported {
    /// The job that stands for the import, when it changed anything that can be undone.
    pub job: Option<i64>,
    /// Records that were not there.
    pub added: usize,
    /// Records that were there already.
    pub same: usize,
    /// Records the file holds that could not be read.
    pub skipped: usize,
    /// Sections that now count as read.
    pub read: usize,
    pub origins: usize,
}

impl Export {
    /// Read a memory file's text.
    pub fn parse(text: &str) -> Result<Self, String> {
        let export: Self =
            serde_json::from_str(text).map_err(|e| format!("not a memory file: {e}"))?;
        if export.format != FORMAT {
            return Err("not a memory file of Memory Lane".into());
        }
        if export.version > VERSION {
            return Err(format!(
                "the file was written by a newer Memory Lane (layout {}, this one reads up to {VERSION})",
                export.version
            ));
        }
        Ok(export)
    }

    /// The file's text.
    pub fn text(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }
}

impl Memory {
    /// Everything the project has learned, as a memory file.
    pub fn export(&self) -> io::Result<Export> {
        let conn = self.db.conn();
        let mut records = Vec::new();
        // Oldest first, so that a record comes before the one that replaced it.
        for record in self.records_where("WHERE project = ?1 ORDER BY id", &[&self.project])? {
            let rests_on = match record.chunk {
                Some(chunk) => conn
                    .query_row(
                        "SELECT s.kind, s.key, c.heading FROM mem_chunks c
                         JOIN mem_sources s ON s.id = c.source WHERE c.id = ?1",
                        [chunk],
                        |row| {
                            Ok(Passage {
                                kind: row.get(0)?,
                                key: row.get(1)?,
                                heading: row.get(2)?,
                            })
                        },
                    )
                    .optional()
                    .map_err(error)?,
                None => None,
            };
            records.push(ExportRecord {
                id: record.id,
                kind: record.kind.key().into(),
                text: record.text,
                why: record.why,
                origin: record.origin,
                sources: record.sources,
                rests_on,
                created: record.created,
                dated: record.dated,
                state: record.state.key().into(),
                closed_at: record.closed_at,
                replaced_by: record.replaced_by,
                pinned: record.pinned,
                edited: record.edited,
                session: record.session,
                // A task's number means nothing in another database.
                about: record
                    .about
                    .iter()
                    .filter(|t| t.kind != "task")
                    .map(Thing::text)
                    .collect(),
            });
        }
        let read = {
            let mut statement = conn
                .prepare(
                    "SELECT kind, key, hash FROM mem_read WHERE project = ?1
                     ORDER BY kind, key, hash",
                )
                .map_err(error)?;
            let rows = statement
                .query_map([self.project], |row| {
                    Ok(ReadMark {
                        kind: row.get(0)?,
                        key: row.get(1)?,
                        hash: row.get(2)?,
                    })
                })
                .map_err(error)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(error)?
        };
        let origins = {
            let mut statement = conn
                .prepare(
                    "SELECT path, at, session, body FROM mem_origins WHERE project = ?1
                     ORDER BY at, id",
                )
                .map_err(error)?;
            let rows = statement
                .query_map([self.project], |row| {
                    Ok(ExportOrigin {
                        path: row.get(0)?,
                        at: row.get(1)?,
                        session: row.get(2)?,
                        body: serde_json::from_str(&row.get::<_, String>(3)?)
                            .unwrap_or(serde_json::Value::Null),
                    })
                })
                .map_err(error)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(error)?
        };
        Ok(Export {
            format: FORMAT.into(),
            version: VERSION,
            exported: now(),
            project: self.project()?.name,
            records,
            read,
            origins,
        })
    }

    /// Take a memory file in. `label` names it on the job that stands for the import:
    /// the file's name. All of it is written, or none.
    pub fn import(&self, export: &Export, label: &str) -> io::Result<Imported> {
        self.db.atomic(|| self.import_all(export, label))
    }

    fn import_all(&self, export: &Export, label: &str) -> io::Result<Imported> {
        let conn = self.db.conn();
        let mut done = Imported::default();
        let mut job = Job {
            created: now(),
            state: JobState::Done,
            import: Some(label.to_string()),
            ..Job::default()
        };
        job.id = self.add_job(&job)?;

        // The records that are there, by their words. A current one is preferred: it is
        // the one that gains the file's sources.
        let mut known: HashMap<String, (i64, State)> = HashMap::new();
        for record in self.records_where("WHERE project = ?1 ORDER BY id", &[&self.project])? {
            let slot = known
                .entry(normal(&record.text))
                .or_insert((record.id, record.state));
            if record.state == State::Current {
                *slot = (record.id, record.state);
            }
        }
        // The file's ids to this database's.
        let mut ids: HashMap<i64, i64> = HashMap::new();
        let mut replaced: Vec<(i64, i64)> = Vec::new();
        let mut merged = false;
        for record in &export.records {
            let text = record.text.trim();
            let Some(kind) = Kind::parse(&record.kind) else {
                done.skipped += 1;
                continue;
            };
            if text.is_empty() {
                done.skipped += 1;
                continue;
            }
            let state = State::parse(&record.state);
            let about: Vec<Thing> = record
                .about
                .iter()
                .filter_map(|t| Thing::parse(t))
                .collect();
            let words = normal(text);
            if let Some(&(id, here)) = known.get(&words) {
                ids.insert(record.id, id);
                done.same += 1;
                if here == State::Current && state == State::Current {
                    merged |= self.merge_into(job.id, id, &record.sources, &about)?;
                }
                continue;
            }
            let chunk = match &record.rests_on {
                Some(at) => self.chunk_at(&at.kind, &at.key, &at.heading)?,
                None => None,
            };
            let at = now();
            conn.execute(
                "INSERT INTO mem_records (kind, text, why, origin, sources, chunk, created, dated,
                                          state, closed_at, pinned, edited, job, session,
                                          project)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
                params![
                    kind.key(),
                    text,
                    record.why.trim(),
                    if record.origin.is_empty() {
                        "user"
                    } else {
                        &record.origin
                    },
                    serde_json::to_string(&record.sources).unwrap_or_default(),
                    chunk,
                    if record.created > 0 {
                        record.created
                    } else {
                        at
                    },
                    if record.dated > 0 { record.dated } else { at },
                    state.key(),
                    (state != State::Current).then(|| record.closed_at.unwrap_or(at)),
                    record.pinned,
                    record.edited,
                    job.id,
                    record.session,
                    self.project,
                ],
            )
            .map_err(error)?;
            let id = conn.last_insert_rowid();
            self.set_about(id, &about)?;
            ids.insert(record.id, id);
            known.insert(words, (id, state));
            if let Some(by) = record.replaced_by {
                replaced.push((id, by));
            }
            if record.pinned || record.edited {
                job.given.push(id);
            }
            done.added += 1;
        }
        for (id, by) in replaced {
            // A record never points at itself, which two records of the same words would
            // make it do.
            if let Some(by) = ids.get(&by).filter(|by| **by != id) {
                conn.execute(
                    "UPDATE mem_records SET replaced_by = ?2 WHERE id = ?1",
                    params![id, by],
                )
                .map_err(error)?;
            }
        }

        // What was read. A section of this checkout with the same words counts as read.
        let mut documents = BTreeSet::new();
        for mark in &export.read {
            let new = conn
                .execute(
                    "INSERT OR IGNORE INTO mem_read (kind, key, hash, project)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![mark.kind, mark.key, mark.hash, self.project],
                )
                .map_err(error)?;
            if new == 0 {
                continue;
            }
            done.read += 1;
            if mark.kind == "doc" {
                documents.insert(mark.key.clone());
            }
            conn.execute(
                "UPDATE mem_chunks SET extracted = 1 WHERE hash = ?3 AND source IN
                   (SELECT id FROM mem_sources WHERE kind = ?1 AND key = ?2 AND project = ?4)",
                params![mark.kind, mark.key, mark.hash, self.project],
            )
            .map_err(error)?;
        }

        for origin in &export.origins {
            done.origins += conn
                .execute(
                    "INSERT INTO mem_origins (path, at, session, body, project)
                     SELECT ?1, ?2, ?3, ?4, ?5 WHERE NOT EXISTS
                       (SELECT 1 FROM mem_origins
                        WHERE path = ?1 AND at = ?2 AND session = ?3 AND project = ?5)",
                    params![
                        origin.path,
                        origin.at,
                        origin.session,
                        origin.body.to_string(),
                        self.project
                    ],
                )
                .map_err(error)?;
        }

        if done.added == 0 && done.read == 0 && !merged {
            // Nothing to undo: no job is left behind.
            conn.execute("DELETE FROM mem_jobs WHERE id = ?1", [job.id])
                .map_err(error)?;
            return Ok(done);
        }
        // Undoing the job has these documents read again.
        job.files = documents.into_iter().collect();
        job.done = job.files.len();
        job.written = done.added;
        self.put_job(&job)?;
        done.job = Some(job.id);
        Ok(done)
    }

    /// Add sources and things to a record that is there. Returns whether anything was
    /// added. What is added is kept for the job, to be taken back when it is undone.
    fn merge_into(
        &self,
        job: i64,
        id: i64,
        sources: &[String],
        about: &[Thing],
    ) -> io::Result<bool> {
        let Some(before) = self.record(id)? else {
            return Ok(false);
        };
        let mut all = before.sources.clone();
        let mut new_sources = Vec::new();
        for source in sources {
            if !source.is_empty() && !all.contains(source) {
                all.push(source.clone());
                new_sources.push(source.clone());
            }
        }
        let mut things = before.about.clone();
        let mut new_things = Vec::new();
        for thing in about {
            if !things.contains(thing) {
                things.push(thing.clone());
                new_things.push(thing.text());
            }
        }
        if new_sources.is_empty() && new_things.is_empty() {
            return Ok(false);
        }
        let conn = self.db.conn();
        if !new_sources.is_empty() {
            conn.execute(
                "UPDATE mem_records SET sources = ?2 WHERE id = ?1",
                params![id, serde_json::to_string(&all).unwrap_or_default()],
            )
            .map_err(error)?;
        }
        if !new_things.is_empty() {
            self.set_about(id, &things)?;
        }
        // One row for each source, as an undo takes back one source per row; the things
        // go with the first.
        let mut rows: Vec<&str> = new_sources.iter().map(String::as_str).collect();
        if rows.is_empty() {
            rows.push("");
        }
        for (n, source) in rows.into_iter().enumerate() {
            let about = if n == 0 { new_things.as_slice() } else { &[] };
            conn.execute(
                "INSERT INTO mem_merges (job, record, source, about) VALUES (?1, ?2, ?3, ?4)",
                params![
                    job,
                    id,
                    source,
                    serde_json::to_string(about).unwrap_or_default()
                ],
            )
            .map_err(error)?;
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::docs::sections;
    use crate::memory::{NewRecord, Settings};
    use crate::testing::{open, scratch};

    const ART: &str = "# Art bible\n\nIntro.\n\n## Budgets\n\nProps: at most 800 triangles, \
        pivot at the base.\n\n## Kits\n\nCold greys and one rust accent.\n";

    fn any(_: &Thing) -> bool {
        true
    }

    fn new(kind: Kind, text: &str, about: &[&str]) -> NewRecord {
        NewRecord {
            kind: Some(kind),
            text: text.into(),
            why: "the art bible says so".into(),
            origin: "extracted".into(),
            source: "docs/ART.md › Budgets".into(),
            about: about.iter().filter_map(|t| Thing::parse(t)).collect(),
            ..NewRecord::default()
        }
    }

    /// A memory with the art bible cut into chunks.
    fn with_art(name: &str) -> Memory {
        let mut memory = open(&scratch(name)).unwrap();
        let dates = HashMap::from([("docs/ART.md".to_string(), 100_i64)]);
        memory
            .sync_docs(&sections("docs/ART.md", ART), &dates, &Settings::default())
            .unwrap();
        memory
    }

    /// One studio's memory: a rule that replaced an older one, a pinned decision, a
    /// dismissed record, the art bible read, and a file's origin.
    fn learned() -> Memory {
        let memory = with_art("mem-export-from");
        let pending = memory.pending(&["doc"], None).unwrap();
        let budgets = pending
            .iter()
            .find(|p| p.heading.ends_with("Budgets"))
            .unwrap()
            .chunk;
        let old = memory
            .remember(
                &new(
                    Kind::Rule,
                    "Props have at most 900 triangles",
                    &["concept:props"],
                ),
                &any,
                None,
            )
            .unwrap()
            .unwrap()
            .id();
        let mut rule = new(
            Kind::Rule,
            "Props have at most 800 triangles",
            &["concept:props"],
        );
        rule.chunk = Some(budgets);
        memory.supersede(old, &rule, &any, None).unwrap().unwrap();
        let pinned = memory
            .remember(
                &new(
                    Kind::Decision,
                    "The crypt kit uses cold greys",
                    &["concept:crypt"],
                ),
                &any,
                None,
            )
            .unwrap()
            .unwrap()
            .id();
        memory.pin(pinned, true).unwrap();
        let wrong = memory
            .remember(
                &new(Kind::Rule, "Every prop glows in the dark", &[]),
                &any,
                None,
            )
            .unwrap()
            .unwrap()
            .id();
        memory.dismiss(wrong).unwrap();
        memory
            .mark_extracted(&pending.iter().map(|p| p.chunk).collect::<Vec<_>>())
            .unwrap();
        memory
            .add_origin(
                "models/crate.obj",
                "s1",
                &crate::memory::Origin {
                    at: 50,
                    created: true,
                    prompt: "a wooden crate".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        memory
    }

    #[test]
    fn an_export_taken_in_elsewhere_gives_the_same_memory_and_nothing_waits_to_be_read() {
        let from = learned();
        let file = from.export().unwrap().text();
        let export = Export::parse(&file).unwrap();
        assert!(export.project.contains("mem-export-from"));
        assert_eq!(export.records.len(), 4);
        assert_eq!(export.read.len(), 3);

        // Someone else, with the same documents and nothing learned.
        let to = with_art("mem-export-to");
        assert_eq!(to.pending(&["doc"], None).unwrap().len(), 3);
        let done = to.import(&export, "dread-memory.json").unwrap();
        assert_eq!((done.added, done.same, done.skipped), (4, 0, 0));
        assert_eq!((done.read, done.origins), (3, 1));
        assert!(
            to.pending(&["doc"], None).unwrap().is_empty(),
            "the documents need not be read again"
        );

        let strip = |memory: &Memory| -> Vec<_> {
            memory
                .records()
                .unwrap()
                .into_iter()
                .map(|r| {
                    (
                        r.kind, r.text, r.why, r.sources, r.state, r.pinned, r.about, r.dated,
                    )
                })
                .collect()
        };
        assert_eq!(strip(&to), strip(&from));
        let records = to.records().unwrap();
        let rule = records.iter().find(|r| r.text.contains("800")).unwrap();
        let old = records.iter().find(|r| r.text.contains("900")).unwrap();
        assert_eq!(old.state, State::Closed);
        assert_eq!(
            old.replaced_by,
            Some(rule.id),
            "the history points the same way"
        );
        assert_eq!(
            rule.chunk,
            to.chunk_at("doc", "docs/ART.md", "Budgets").unwrap(),
            "it rests on this checkout's section"
        );
        let origins = to.origins_of("models/crate.obj").unwrap();
        assert_eq!(origins.len(), 1);
        assert_eq!(origins[0].prompt, "a wooden crate");
        assert_eq!(origins[0].at, 50);

        // The same file again changes nothing and leaves no job.
        let again = to.import(&export, "dread-memory.json").unwrap();
        assert_eq!(
            (again.added, again.same, again.read, again.origins),
            (0, 4, 0, 0)
        );
        assert_eq!(again.job, None);
        assert_eq!(to.jobs().unwrap().len(), 1);
    }

    #[test]
    fn an_import_adds_to_what_is_there_and_can_be_undone() {
        let export = learned().export().unwrap();
        let to = with_art("mem-import-undo");
        // This studio knows one of the rules already, from elsewhere, and one of its own.
        let mut mine = new(
            Kind::Rule,
            "Props have at most 800 triangles",
            &["concept:budget"],
        );
        mine.source = "docs/NOTES.md".into();
        let shared = to.remember(&mine, &any, None).unwrap().unwrap().id();
        to.remember(&new(Kind::Rule, "Doors open inwards", &[]), &any, None)
            .unwrap()
            .unwrap();

        let done = to.import(&export, "dread-memory.json").unwrap();
        assert_eq!((done.added, done.same), (3, 1));
        let job = to.job(done.job.unwrap()).unwrap().unwrap();
        assert_eq!(job.state, JobState::Done);
        assert_eq!(job.import.as_deref(), Some("dread-memory.json"));
        assert_eq!(job.written, 3);
        let record = to.record(shared).unwrap().unwrap();
        assert_eq!(record.sources, ["docs/NOTES.md", "docs/ART.md › Budgets"]);
        assert_eq!(record.about.len(), 2, "it is about what both said");
        // The closed record of the file points at the one that was here.
        let old = to
            .records()
            .unwrap()
            .into_iter()
            .find(|r| r.text.contains("900"))
            .unwrap();
        assert_eq!(old.replaced_by, Some(shared));
        assert_eq!(to.records().unwrap().len(), 5);

        // A record pinned here since the import is kept, as for an ingest job. One that
        // came pinned is not: it was not pinned here.
        to.pin(old.id, true).unwrap();
        let kept = to.undo_job(done.job.unwrap()).unwrap();
        assert_eq!(kept.len(), 1);
        assert!(kept[0].text.contains("900"));
        let left = to.records().unwrap();
        assert_eq!(left.len(), 3);
        let record = to.record(shared).unwrap().unwrap();
        assert_eq!(record.sources, ["docs/NOTES.md"]);
        assert_eq!(record.about, [Thing::new("concept", "budget")]);
        assert_eq!(
            to.pending(&["doc"], None).unwrap().len(),
            3,
            "the documents are to be read again"
        );
    }

    #[test]
    fn a_file_that_is_not_a_memory_file_is_refused() {
        assert!(Export::parse("{}").is_err());
        assert!(Export::parse("not json").is_err());
        assert!(Export::parse(r#"{"format":"something-else","version":1}"#).is_err());
        let newer = format!(r#"{{"format":"{FORMAT}","version":{}}}"#, VERSION + 1);
        assert!(Export::parse(&newer).unwrap_err().contains("newer"));
        // A record of a kind this build does not know is left out, not guessed at.
        let odd = format!(
            r#"{{"format":"{FORMAT}","version":1,"records":[
                {{"id":1,"kind":"prophecy","text":"The crypt will flood"}},
                {{"id":2,"kind":"rule","text":"Doors open inwards"}}]}}"#
        );
        let to = open(&scratch("mem-import-odd")).unwrap();
        let done = to
            .import(&Export::parse(&odd).unwrap(), "odd.json")
            .unwrap();
        assert_eq!((done.added, done.skipped), (1, 1));
        let records = to.records().unwrap();
        assert_eq!(records[0].origin, "user");
        assert_eq!(records[0].state, State::Current);
    }
}
