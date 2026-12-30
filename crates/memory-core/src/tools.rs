//! The tools agents use: `recall`, `remember` and `supersede`, those of the task board
//! (`board`), and `find_files` for the extractor. The MCP server and the CLI both answer with these.
//!
//! What an agent says is a proposal: things it links to must exist, and
//! [`Memory::remember`] refuses what is empty, repeated or dismissed.

mod board;

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::db::Db;
use crate::memory::{
    Embedder, Found, Hit, Kind, Memory, NewRecord, Query, Record, State, Thing, Written, day, now,
};
use crate::projects::{GLOBAL, Project};
use crate::turns::file_in;
use crate::{files, git};

/// Who asks, and from where.
pub struct Ctx<'a> {
    /// The database's file.
    pub file: &'a Path,
    /// The folder the agent works in.
    pub folder: &'a Path,
    pub embedder: Option<&'a dyn Embedder>,
    /// The agent's name, kept with what it writes.
    pub agent: &'a str,
    pub session: Option<&'a str>,
    /// The run of the extractor this is, which says where its records come from.
    pub run: Option<i64>,
}

/// Who has a tool.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Offered {
    Everyone,
    /// The user's agents, not the extractor.
    Agents,
    Extractor,
}

/// One tool, as MCP describes it.
pub struct Tool {
    pub name: &'static str,
    pub about: &'static str,
    pub offered: Offered,
    /// It changes nothing.
    pub reads: bool,
    schema: fn() -> Value,
}

const ABOUT: &str = "Things it is about: file:<path>, doc:<path>, commit:<hash>, url:<address>, \
                     concept:<name> or task:<id>. Paths are from the project's root";

fn kinds() -> Value {
    json!(Kind::ALL.map(Kind::key))
}

/// Every tool. [`tools_for`] says which ones a server offers.
pub const TOOLS: [Tool; 9] = [
    Tool {
        name: "recall",
        about: "Search memory: what earlier sessions and the user recorded (decisions, rules, \
                facts, preferences, recipes, open questions, changes), passages of the \
                project's documents, and tasks on the board. Use it before starting work and before making a choice \
                that may have been made already. Searches this project and the global \
                memories. Give `about` to raise what is linked to one thing; `about` alone \
                lists that thing's memories.",
        offered: Offered::Everyone,
        reads: true,
        schema: || {
            json!({"type": "object", "properties": {
                "query": {"type": "string", "description": "What to look for, in plain words"},
                "about": {"type": "string", "description": "One thing: file:<path>, doc:<path>, commit:<hash>, url:<address>, concept:<name> or task:<id>"},
                "history": {"type": "boolean", "description": "Also return memories that were replaced since"},
                "all_projects": {"type": "boolean", "description": "Look in every project, not only this one"},
                "limit": {"type": "integer", "minimum": 1, "maximum": 50, "description": "At most this many (default 12)"},
            }})
        },
    },
    Tool {
        name: "remember",
        about: "Write one memory that will still matter in a later session: a decision and its \
                reason, a rule, a fact that was hard to find out, a preference the user stated, \
                a recipe, an open question. One fact, in one or two plain sentences that stand \
                on their own. Never secrets, and nothing the code itself says or that is stale \
                in days. Call `recall` first; when a memory says otherwise, use `supersede`. \
                One that repeats a current memory is merged into it.",
        offered: Offered::Everyone,
        reads: false,
        schema: || {
            json!({"type": "object", "required": ["kind", "text"], "properties": {
                "kind": {"type": "string", "enum": kinds()},
                "text": {"type": "string", "description": "The memory, 8 to 600 characters"},
                "why": {"type": "string", "description": "The reason, when one was given"},
                "about": {"type": "array", "items": {"type": "string"}, "description": ABOUT},
                "scope": {"type": "string", "enum": ["project", "global"], "description": "`global` for what holds in every project, such as the user's preferences. Default: project"},
                "source": {"type": "string", "description": "Where it comes from, when not this conversation"},
                "section": {"type": "string", "description": "Only for the extractor: the heading it comes from"},
            }})
        },
    },
    Tool {
        name: "supersede",
        about: "Replace a memory that is no longer true: `old` is closed and kept as history, \
                pointing at the new one. A pinned memory is not replaced: tell the user \
                instead.",
        offered: Offered::Everyone,
        reads: false,
        schema: || {
            json!({"type": "object", "required": ["old", "kind", "text"], "properties": {
                "old": {"type": "integer", "description": "The id of the memory that is no longer true"},
                "kind": {"type": "string", "enum": kinds()},
                "text": {"type": "string", "description": "What is true now, 8 to 600 characters"},
                "why": {"type": "string", "description": "Why it changed"},
                "about": {"type": "array", "items": {"type": "string"}, "description": "Left out, the old memory's things are kept"},
                "source": {"type": "string"},
                "section": {"type": "string", "description": "Only for the extractor: the heading it comes from"},
            }})
        },
    },
    Tool {
        name: "find_files",
        about: "Find files of the project whose path holds every word of `query`.",
        offered: Offered::Extractor,
        reads: true,
        schema: || {
            json!({"type": "object", "required": ["query"], "properties": {
                "query": {"type": "string", "description": "Parts of the path"},
            }})
        },
    },
    board::LIST,
    board::READ,
    board::CREATE,
    board::UPDATE,
    board::COMMENT,
];

/// The tools of a server for an agent, or for a run of the extractor.
pub fn tools_for(extractor: bool) -> impl Iterator<Item = &'static Tool> {
    TOOLS.iter().filter(move |t| match t.offered {
        Offered::Everyone => true,
        Offered::Agents => !extractor,
        Offered::Extractor => extractor,
    })
}

impl Tool {
    pub fn json(&self) -> Value {
        json!({
            "name": self.name,
            "description": self.about,
            "inputSchema": (self.schema)(),
            "annotations": {"readOnlyHint": self.reads, "destructiveHint": false,
                            "openWorldHint": false},
        })
    }
}

/// A record, as agents and scripts read it.
pub fn record_json(record: &Record) -> Value {
    let mut out = json!({
        "id": record.id,
        "kind": record.kind.key(),
        "text": record.text,
        "about": record.about.iter().map(Thing::text).collect::<Vec<_>>(),
        "sources": record.sources,
        "dated": day(record.dated),
        "written_by": record.origin,
    });
    // What is not said is what is usual: fewer words for an agent to read.
    if !record.why.is_empty() {
        out["why"] = json!(record.why);
    }
    if record.state != State::Current {
        out["state"] = json!(record.state.key());
    }
    if record.pinned {
        out["pinned"] = json!(true);
    }
    if let Some(by) = record.replaced_by {
        out["replaced_by"] = json!(by);
    }
    out
}

fn hit_json(db: &Db, hit: &Hit, project: &dyn Fn(i64) -> String) -> Value {
    let mut out = match &hit.found {
        Found::Record(record) => {
            json!({"memory": record_json(record), "project": project(record.project)})
        }
        Found::Passage {
            source,
            heading,
            line,
            text,
            project: id,
            ..
        } => {
            let short: String = text.chars().take(1200).collect();
            json!({"passage": {"from": format!("{}:{}", source.0, source.1),
                "heading": heading, "line": line, "text": short}, "project": project(*id)})
        }
        Found::Task(task) => {
            let board = db.board(task.project).unwrap_or_default();
            let name = project(task.project);
            json!({"task": board::task_json(task, &board, &name), "project": name})
        }
    };
    out["found_by"] = json!(hit.how.label());
    out
}

fn text_of<'a>(args: &'a Value, name: &str) -> &'a str {
    args.get(name).and_then(Value::as_str).unwrap_or("").trim()
}

fn said(e: std::io::Error) -> String {
    format!("Memory could not be read or written: {e}")
}

/// The thing as memory keeps it, or `None` when there is no such thing. A concept is a name
/// and always exists; a file must be in the checkout at `root`.
pub fn canon(root: Option<&Path>, thing: &Thing) -> Option<Thing> {
    let id = thing.id.trim();
    match thing.kind.as_str() {
        "file" | "doc" => {
            let path = file_in(root?, id)?;
            // One name for one file, whichever the agent called it.
            Some(Thing::new(
                if files::is_document(&path) {
                    "doc"
                } else {
                    "file"
                },
                &path,
            ))
        }
        "commit" => ((7..=40).contains(&id.len()) && id.chars().all(|c| c.is_ascii_hexdigit()))
            .then(|| Thing::new("commit", &id.to_lowercase())),
        "url" => ((id.starts_with("https://") || id.starts_with("http://"))
            && id.len() <= 500
            && !id.contains(char::is_whitespace))
        .then(|| Thing::new("url", id)),
        "concept" => (!id.is_empty() && id.chars().count() <= 60)
            .then(|| Thing::new("concept", &id.to_lowercase())),
        // Whether there is such a task is for the caller, who has the database.
        "task" => (id.trim_start_matches('#').parse::<i64>().ok())
            .map(|id| Thing::new("task", &id.to_string())),
        _ => None,
    }
}

impl Ctx<'_> {
    /// The top of the checkout the agent works in: a worktree's, when it is in one.
    fn root(&self, project: Option<&Project>) -> PathBuf {
        git::top(self.folder)
            .or_else(|| project.and_then(|p| p.root.clone()))
            .unwrap_or_else(|| self.folder.to_path_buf())
    }

    fn thing(&self, db: &Db, root: Option<&Path>, text: &str) -> Result<Thing, String> {
        let thing = Thing::parse(text).ok_or_else(|| {
            format!(
                "`{text}` is not a thing. Write `file:<path>`, `doc:<path>`, `commit:<hash>`, \
                 `url:<address>`, `concept:<name>` or `task:<id>`."
            )
        })?;
        let known = canon(root, &thing);
        if let Some(id) = known.as_ref().filter(|t| t.kind == "task").map(|t| &t.id)
            && db.task(id.parse().unwrap_or(0)).map_err(said)?.is_none()
        {
            return Err(format!("There is no task {id}."));
        }
        known.ok_or_else(|| {
            if root.is_none() && matches!(thing.kind.as_str(), "file" | "doc") {
                format!("`{text}`: a global memory is not about one project's file.")
            } else {
                format!(
                    "`{text}` was not found. Paths are from the project's root; for something \
                     without a file use `concept:<name>`."
                )
            }
        })
    }

    /// `recall`: search records and passages.
    fn recall(&self, args: &Value) -> Result<Value, String> {
        let words = text_of(args, "query");
        let db = Db::open(self.file).map_err(said)?;
        // A search makes no project: one that is not known has only the global memories.
        let project = db.find_project(self.folder).map_err(said)?;
        let about = match text_of(args, "about") {
            "" => None,
            text => Some(self.thing(&db, Some(&self.root(project.as_ref())), text)?),
        };
        let flag = |name: &str| args.get(name).and_then(Value::as_bool).unwrap_or(false);
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .map_or(12, |n| n.clamp(1, 50) as usize);
        let memory = Memory::on(db, project.as_ref().map_or(GLOBAL, |p| p.id)).map_err(said)?;
        if let Some(run) = self.run {
            // A run that asks is a run that reached its tools.
            memory.change_run(run, |run| run.calls += 1).map_err(said)?;
        }
        let names = memory.db().projects().map_err(said)?;
        let name = |id: i64| {
            names
                .iter()
                .find(|p| p.id == id)
                .map_or_else(String::new, |p| {
                    if p.is_global() {
                        "global".into()
                    } else {
                        p.name.clone()
                    }
                })
        };
        if words.is_empty() {
            let thing = about.as_ref().ok_or("Give `query`, `about`, or both.")?;
            let mut hits: Vec<Value> = memory
                .records_about(thing)
                .map_err(said)?
                .iter()
                .filter(|r| r.state == State::Current || flag("history"))
                .take(limit)
                .map(|r| json!({"memory": record_json(r), "project": name(r.project)}))
                .collect();
            if self.run.is_none() {
                let tasks = memory.db().tasks(None).map_err(said)?;
                let tasks = tasks
                    .into_iter()
                    .filter(|t| t.about.contains(thing) && (flag("history") || !t.archived))
                    .filter(|t| t.project == GLOBAL || t.project == memory.project_id());
                for task in tasks.take(limit.saturating_sub(hits.len())) {
                    let board = memory.db().board(task.project).map_err(said)?;
                    let name = name(task.project);
                    hits.push(json!({"task": board::task_json(&task, &board, &name),
                        "project": name}));
                }
            }
            return Ok(json!({"hits": hits}));
        }
        let hits = memory
            .recall(
                &Query {
                    words,
                    about: about.as_ref(),
                    history: flag("history"),
                    everywhere: flag("all_projects"),
                    // The extractor looks for memories that say the same.
                    no_tasks: self.run.is_some(),
                    limit,
                    ..Query::default()
                },
                self.embedder,
            )
            .map_err(said)?;
        Ok(
            json!({"hits": hits.iter().map(|h| hit_json(memory.db(), h, &name)).collect::<Vec<_>>()}),
        )
    }

    /// `remember` and, with `old`, `supersede`: offer a record.
    fn offer(&self, args: &Value, supersede: bool) -> Result<Value, String> {
        let db = Db::open(self.file).map_err(said)?;
        let old = args.get("old").and_then(Value::as_i64);
        if supersede && old.is_none() {
            return Err("`old` is missing: the id of the memory that is no longer true.".into());
        }
        let global = match text_of(args, "scope") {
            "global" if self.run.is_some() => {
                return Err("The extractor writes to its own project only.".into());
            }
            "global" => true,
            "" | "project" => false,
            other => return Err(format!("`{other}` is not a scope: `project` or `global`.")),
        };
        let mut memory = Memory::on(db, GLOBAL).map_err(said)?;
        // A replacement goes where what it replaces is, when that is in the global scope.
        let global = global
            || old.is_some_and(|id| {
                self.run.is_none()
                    && memory
                        .record(id)
                        .is_ok_and(|r| r.is_some_and(|r| r.project == GLOBAL))
            });
        let project = if global {
            None
        } else {
            let project = memory
                .db()
                .ensure_project(self.folder)
                .map_err(|e| format!("Not written: {e}."))?;
            memory.look_at(project.id);
            Some(project)
        };
        let answer = self.offer_in(&memory, project.as_ref(), args, old);
        if let Some(run) = self.run {
            memory
                .change_run(run, |run| {
                    run.calls += 1;
                    match &answer {
                        Ok(Written::New(_)) => {
                            run.written += 1;
                            run.closed += usize::from(supersede);
                        }
                        Ok(Written::Merged(_)) => run.merged += 1,
                        Err(why) if run.refused.len() < 60 => {
                            let said: String = text_of(args, "text").chars().take(120).collect();
                            run.refused.push(format!("{said}: {why}"));
                        }
                        Err(_) => {}
                    }
                })
                .map_err(said)?;
        }
        answer.map(|written| match written {
            Written::New(id) => json!({"written": id}),
            Written::Merged(id) => json!({"merged_into": id,
                "note": "A current memory already says this. Its sources now include this one."}),
        })
    }

    fn offer_in(
        &self,
        memory: &Memory,
        project: Option<&Project>,
        args: &Value,
        old: Option<i64>,
    ) -> Result<Written, String> {
        let kind = Kind::parse(text_of(args, "kind"));
        let root = project.map(|p| self.root(Some(p)));
        let mut about = Vec::new();
        for text in args
            .get("about")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            let thing = self.thing(memory.db(), root.as_deref(), text)?;
            if !about.contains(&thing) {
                about.push(thing);
            }
        }
        let mut new = NewRecord {
            kind,
            text: text_of(args, "text").to_string(),
            why: text_of(args, "why").to_string(),
            about,
            ..NewRecord::default()
        };
        if let Some(id) = self.run {
            let run = memory
                .run(id)
                .map_err(said)?
                .filter(|run| run.open)
                .ok_or_else(|| format!("Run {id} is not open."))?;
            if let Some(kind) = kind
                && !run.kinds.is_empty()
                && !run.kinds.contains(&kind)
            {
                return Err(format!(
                    "This run does not collect `{}` memories.",
                    kind.key()
                ));
            }
            let task = run.source_kind == "task";
            // A task has no sections. What was learned from it is about it.
            let section = if task { "" } else { text_of(args, "section") };
            let from = Thing::new("task", &run.source_key);
            if task && !new.about.contains(&from) {
                new.about.push(from);
            }
            let session = run.source_key.split('#').next().unwrap_or("");
            new.origin = "extracted".into();
            new.chunk = memory
                .chunk_at(&run.source_kind, &run.source_key, section)
                .map_err(said)?;
            new.source = if run.source_kind == "turn" {
                format!("session:{session}")
            } else if section.is_empty() {
                format!("{}:{}", run.source_kind, run.source_key)
            } else {
                format!("{}:{}#{section}", run.source_kind, run.source_key)
            };
            new.session = (run.source_kind == "turn").then(|| session.to_string());
            new.dated = run.dated;
            new.job = run.job;
        } else {
            new.origin = self.agent.to_string();
            new.source = match (text_of(args, "source"), self.session) {
                ("", Some(session)) => format!("session:{session}"),
                ("", None) => self.agent.to_string(),
                (given, _) => given.to_string(),
            };
            new.session = self.session.map(str::to_string);
            new.dated = now();
        }
        // Every thing was checked above, against the project as it is now.
        let known = |_: &Thing| true;
        let done = match old {
            Some(old) => memory.supersede(old, &new, &known, self.embedder),
            None => memory.remember(&new, &known, self.embedder),
        };
        done.map_err(said)?
            .map_err(|refusal| format!("Not written: {refusal}."))
    }

    fn find_files(&self, args: &Value) -> Result<Value, String> {
        let words: Vec<String> = text_of(args, "query")
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        if words.is_empty() {
            return Err("Give `query`: parts of the path.".into());
        }
        let mut found: Vec<String> = files::list(&self.root(None))
            .into_iter()
            .filter(|path| {
                let path = path.to_lowercase();
                words.iter().all(|w| path.contains(w))
            })
            .collect();
        let more = found.len().saturating_sub(40);
        found.truncate(40);
        Ok(json!({"files": found, "more": more}))
    }

    /// Answer a tool. `None` when `tool` is not one this context offers.
    pub fn call(&self, tool: &str, args: &Value) -> Option<Result<Value, String>> {
        tools_for(self.run.is_some()).find(|t| t.name == tool)?;
        Some(match tool {
            "recall" => self.recall(args),
            "remember" => self.offer(args, false),
            "supersede" => self.offer(args, true),
            "task_list" => self.task_list(args),
            "task_read" => self.task_read(args),
            "task_create" => self.task_create(args),
            "task_update" => self.task_update(args),
            "task_comment" => self.task_comment(args),
            _ => self.find_files(args),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::{Run, WordHash};
    use crate::testing::{db, open, scratch, write};

    fn ctx<'a>(file: &'a Path, folder: &'a Path) -> Ctx<'a> {
        Ctx {
            file,
            folder,
            embedder: None,
            agent: "claude-code",
            session: Some("s1"),
            run: None,
        }
    }

    #[test]
    fn things_must_be_in_the_project() {
        let root = scratch("things");
        write(&root, "docs/kits.md", "# Kits\n");
        write(&root, "src/main.rs", "fn main() {}\n");
        let ok = |text: &str| canon(Some(&root), &Thing::parse(text).unwrap()).map(|t| t.text());
        assert_eq!(ok("doc:docs/kits.md").as_deref(), Some("doc:docs/kits.md"));
        assert_eq!(ok("file:docs/kits.md").as_deref(), Some("doc:docs/kits.md"));
        assert_eq!(
            ok("file:./src/main.rs").as_deref(),
            Some("file:src/main.rs")
        );
        assert_eq!(ok("file:src/none.rs"), None);
        assert_eq!(ok("file:../outside.png"), None);
        assert_eq!(ok("file:C:/Windows/win.ini"), None);
        assert_eq!(ok("file:/etc/hostname"), None);
        assert_eq!(
            ok("concept:The Parser").as_deref(),
            Some("concept:the parser")
        );
        assert_eq!(ok("commit:ABCDEF1").as_deref(), Some("commit:abcdef1"));
        assert_eq!(ok("commit:not-a-hash"), None);
        assert!(ok("url:https://example.com/a?b=c").is_some());
        assert_eq!(ok("url:javascript:alert(1)"), None);
        assert!(Thing::parse("entity:x").is_none());
    }

    #[test]
    fn the_tools_write_refuse_find_and_replace() {
        let root = scratch("tools");
        write(&root, "docs/api.md", "# API\n\nThe public API.\n");
        let file = db(&root);
        let embedder = WordHash;
        let ctx = Ctx {
            embedder: Some(&embedder),
            ..ctx(&file, &root)
        };
        let call = |tool: &str, args: Value| ctx.call(tool, &args).unwrap();
        // Looking makes no project.
        assert_eq!(
            call("recall", json!({"query": "api"})).unwrap()["hits"],
            json!([])
        );
        assert_eq!(Db::open(&file).unwrap().projects().unwrap().len(), 1);

        let written = call(
            "remember",
            json!({"kind": "rule", "text": "API responses are paged at 100 rows.",
                "why": "The mobile client runs out of memory.",
                "about": ["concept:API", "doc:docs/api.md"]}),
        )
        .unwrap();
        let id = written["written"].as_i64().unwrap();
        let refused = call(
            "remember",
            json!({"kind": "rule", "text": "Something about a file that is not there.",
                "about": ["file:nope.rs"]}),
        );
        assert!(refused.unwrap_err().contains("was not found"));
        assert!(
            call(
                "remember",
                json!({"kind": "omen", "text": "A long enough text."})
            )
            .is_err()
        );

        let found = call("recall", json!({"query": "how are responses paged?"})).unwrap();
        assert_eq!(found["hits"][0]["memory"]["id"], id);
        assert_eq!(found["hits"][0]["memory"]["written_by"], "claude-code");
        assert_eq!(found["hits"][0]["memory"]["sources"], json!(["session:s1"]));
        let about = call("recall", json!({"about": "concept:api"})).unwrap();
        assert_eq!(about["hits"].as_array().unwrap().len(), 1);
        assert!(call("recall", json!({})).is_err());

        let new = call(
            "supersede",
            json!({"old": id, "kind": "rule", "text": "API responses are paged at 50 rows."}),
        )
        .unwrap()["written"]
            .clone();
        let found = call("recall", json!({"query": "paged", "history": true})).unwrap();
        assert_eq!(found["hits"].as_array().unwrap().len(), 2);
        let found = call("recall", json!({"query": "paged"})).unwrap();
        assert_eq!(found["hits"].as_array().unwrap().len(), 1);
        assert_eq!(found["hits"][0]["memory"]["id"], new);
        assert!(
            call(
                "supersede",
                json!({"kind": "rule", "text": "No old one given."})
            )
            .is_err()
        );
        // The extractor's tool is not an agent's.
        assert!(ctx.call("find_files", &json!({"query": "api"})).is_none());
    }

    #[test]
    fn global_memories_are_seen_in_every_project_and_a_projects_only_there() {
        let base = scratch("scopes");
        let (a, b) = (base.join("a"), base.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let file = db(&base);
        let hits = |folder: &Path, args: Value| -> Vec<String> {
            ctx(&file, folder).call("recall", &args).unwrap().unwrap()["hits"]
                .as_array()
                .unwrap()
                .iter()
                .map(|h| h["memory"]["text"].as_str().unwrap().to_string())
                .collect()
        };
        let write = |folder: &Path, args: Value| {
            ctx(&file, folder).call("remember", &args).unwrap().unwrap()["written"]
                .as_i64()
                .unwrap()
        };
        let everywhere = write(
            &a,
            json!({"kind": "preference", "text": "Commit messages are short.", "scope": "global"}),
        );
        let in_a = write(
            &a,
            json!({"kind": "fact", "text": "Commit hooks run the linter in a."}),
        );
        write(
            &b,
            json!({"kind": "fact", "text": "Commit hooks run the tests in b."}),
        );
        let query = json!({"query": "commit"});
        let of_a = hits(&a, query.clone());
        assert_eq!(of_a.len(), 2);
        assert!(of_a.iter().all(|t| !t.contains("in b")));
        assert_eq!(hits(&b, query).len(), 2);
        assert_eq!(
            hits(&b, json!({"query": "commit", "all_projects": true})).len(),
            3
        );
        // The same words may be true in two projects, each with its own record.
        let again = write(
            &b,
            json!({"kind": "fact", "text": "Commit hooks run the linter in a."}),
        );
        assert_ne!(again, in_a);

        // Another project's record is not replaced; a global one is, where it is.
        let replace = |old: i64| {
            ctx(&file, &b)
                .call(
                    "supersede",
                    &json!({"old": old, "kind": "preference", "text": "Commit messages say why."}),
                )
                .unwrap()
        };
        assert!(replace(in_a).unwrap_err().contains("another project"));
        let new = replace(everywhere).unwrap()["written"].as_i64().unwrap();
        let memory = Memory::open(&file, GLOBAL).unwrap();
        assert_eq!(memory.record(new).unwrap().unwrap().project, GLOBAL);

        // A file of one project means nothing in the global scope.
        std::fs::write(a.join("x.rs"), "").unwrap();
        let refused = ctx(&file, &a)
            .call(
                "remember",
                &json!({"kind": "fact", "text": "The file x is empty.", "scope": "global",
                    "about": ["file:x.rs"]}),
            )
            .unwrap();
        assert!(refused.unwrap_err().contains("global"));

        // Moved to another project, a link to a file becomes a source that says where.
        let id = write(
            &a,
            json!({"kind": "fact", "text": "The file x stays empty.",
                "about": ["file:x.rs", "concept:x"]}),
        );
        memory.move_to(id, GLOBAL).unwrap();
        let moved = memory.record(id).unwrap().unwrap();
        assert_eq!(moved.project, GLOBAL);
        assert_eq!(moved.about, [Thing::new("concept", "x")]);
        assert_eq!(moved.sources[1], "file:x.rs in a");
        assert!(hits(&b, json!({"query": "stays empty"})).len() == 1);

        // A project that is removed takes its own with it, and nothing else.
        let b_id = memory.db().find_project(&b).unwrap().unwrap().id;
        memory.db().remove_project(b_id).unwrap();
        assert!(hits(&a, json!({"query": "tests", "all_projects": true})).is_empty());
        assert!(!hits(&a, json!({"query": "linter"})).is_empty());
    }

    #[test]
    fn a_runs_records_carry_its_source_and_are_counted() {
        let root = scratch("run");
        write(
            &root,
            "docs/kits.md",
            "# Kits\n\n## Crypt\n\nStay under 1500 lines.\n",
        );
        let mut memory = open(&root).unwrap();
        memory
            .sync_docs(
                &files::read(&root, &["docs/kits.md".into()]),
                &[("docs/kits.md".to_string(), 1000)].into(),
                &memory.settings(),
            )
            .unwrap();
        let run = memory
            .add_run(
                None,
                &Run {
                    source_kind: "doc".into(),
                    source_key: "docs/kits.md".into(),
                    dated: 1000,
                    kinds: vec![Kind::Rule],
                    open: true,
                    ..Run::default()
                },
            )
            .unwrap();
        let file = db(&root);
        let ctx = Ctx {
            run: Some(run),
            ..ctx(&file, &root)
        };
        let written = ctx
            .call(
                "remember",
                &json!({"kind": "rule", "text": "Crypt files stay under 1500 lines.",
                    "about": ["concept:crypt"], "section": "Crypt"}),
            )
            .unwrap()
            .unwrap();
        let record = memory
            .record(written["written"].as_i64().unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(record.origin, "extracted");
        assert_eq!(record.sources, ["doc:docs/kits.md#Crypt"]);
        assert_eq!(record.dated, 1000);
        assert!(record.chunk.is_some());
        // A kind the run does not collect is refused and listed; so is the global scope.
        for args in [
            json!({"kind": "decision", "text": "The crypt kit is modular."}),
            json!({"kind": "rule", "text": "Every kit is modular.", "scope": "global"}),
        ] {
            assert!(ctx.call("remember", &args).unwrap().is_err());
        }
        let files = ctx.call("find_files", &json!({"query": "kit MD"})).unwrap();
        assert_eq!(files.unwrap()["files"], json!(["docs/kits.md"]));
        ctx.call("recall", &json!({"query": "crypt"}))
            .unwrap()
            .unwrap();
        let after = memory.run(run).unwrap().unwrap();
        assert_eq!((after.written, after.refused.len(), after.calls), (1, 1, 3));
        // A closed run takes nothing more.
        memory.change_run(run, |r| r.open = false).unwrap();
        assert!(
            ctx.call(
                "remember",
                &json!({"kind": "rule", "text": "Doors are 2 metres high."})
            )
            .unwrap()
            .is_err()
        );
    }

    #[test]
    fn many_writers_lose_nothing_and_a_repeat_stays_one_record() {
        let root = scratch("writers");
        let file = db(&root);
        Db::open(&file).unwrap().ensure_project(&root).unwrap();
        std::thread::scope(|scope| {
            for worker in 0..6 {
                let (file, root) = (&file, &root);
                scope.spawn(move || {
                    for n in 0..10 {
                        let ctx = ctx(file, root);
                        for text in [
                            format!("Worker {worker} wrote its statement number {n}."),
                            format!("Every worker says statement {n}."),
                        ] {
                            ctx.call("remember", &json!({"kind": "fact", "text": text}))
                                .unwrap()
                                .unwrap();
                        }
                    }
                });
            }
        });
        assert_eq!(open(&root).unwrap().records().unwrap().len(), 60 + 10);
    }
}
