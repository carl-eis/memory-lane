//! `mlane`: Memory Lane for agents and scripts. Every command prints JSON; an error is one
//! line on standard error and exit code 1.

mod mcp;
mod model;

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand};
use memory_client::{Ask, Daemon, SOON};
use memory_core::memory::transfer::Export;
use memory_core::memory::{Kind, State};
use memory_core::tools::{Ctx, record_json};
use memory_core::turns::{self, Turn};
use memory_core::{Db, GLOBAL, Memory, Project, db, git};
use memory_service::embed;

use model::Shared;
use serde_json::{Value, json};

#[derive(Parser)]
#[command(
    name = "mlane",
    version,
    about = "Memory for coding agents: what was decided, learned and asked for, by project",
    long_about = None
)]
struct Cli {
    /// Work as if started in this folder
    #[arg(short = 'C', long, global = true, value_name = "FOLDER")]
    folder: Option<PathBuf>,
    /// Who is asking, kept with what is written
    #[arg(long, global = true, default_value = "user", env = "MEMORY_LANE_AGENT")]
    agent: String,
    #[command(subcommand)]
    command: Command,
}

#[derive(Args)]
struct What {
    /// What it is about, such as file:src/main.rs or concept:parser. May be repeated
    #[arg(long, short)]
    about: Vec<String>,
    /// The reason
    #[arg(long)]
    why: Option<String>,
    /// Where it comes from
    #[arg(long)]
    source: Option<String>,
}

#[derive(Subcommand)]
enum Command {
    /// Search memories and documents
    Recall {
        /// What to look for, in plain words
        query: Vec<String>,
        /// Raise what is linked to this; alone, list its memories
        #[arg(long, short)]
        about: Option<String>,
        /// Also what was replaced since
        #[arg(long)]
        history: bool,
        /// Look in every project
        #[arg(long)]
        all: bool,
        #[arg(long, short = 'n', default_value_t = 12)]
        limit: usize,
    },
    /// Write a memory
    Remember {
        #[arg(value_parser = kind)]
        kind: String,
        text: String,
        #[command(flatten)]
        what: What,
        /// For every project
        #[arg(long)]
        global: bool,
    },
    /// Replace a memory that is no longer true
    Supersede {
        old: i64,
        #[arg(value_parser = kind)]
        kind: String,
        text: String,
        #[command(flatten)]
        what: What,
    },
    /// List this project's memories, newest first
    List {
        #[arg(long, value_parser = kind)]
        kind: Option<String>,
        /// Also replaced and dismissed ones
        #[arg(long)]
        history: bool,
        /// Of every project
        #[arg(long)]
        all: bool,
        /// The global ones
        #[arg(long, conflicts_with = "all")]
        global: bool,
    },
    /// Show one memory
    Show {
        id: i64,
    },
    /// Pin a memory, so that nothing replaces it
    Pin {
        id: i64,
    },
    Unpin {
        id: i64,
    },
    /// Hide a memory, and refuse it when it is offered again
    Dismiss {
        id: i64,
    },
    /// Make a replaced or dismissed memory current again
    Reopen {
        id: i64,
    },
    /// Remove a memory for good
    Delete {
        id: i64,
    },
    /// Move a memory to another project, or to `global`
    Move {
        id: i64,
        project: String,
    },
    /// The task board
    #[command(subcommand)]
    Task(Box<TaskCommand>),
    /// Projects
    #[command(subcommand)]
    Project(ProjectCommand),
    /// Read this project's documents into the index now
    Index,
    /// Where a file came from: the sessions that wrote it
    Origins {
        file: Option<String>,
    },
    /// Write this project's memories to a file (`-` for standard output)
    Export {
        file: PathBuf,
    },
    /// Take a memory file into this project
    Import {
        file: PathBuf,
    },
    /// Search by meaning: on (downloads a model, about 130 MB), off or status
    Meaning {
        #[arg(value_parser = ["on", "off", "status"], default_value = "status")]
        state: String,
    },
    /// The background service: start, stop, pause, resume or status
    Daemon {
        #[arg(value_parser = ["start", "stop", "pause", "resume", "status"], default_value = "status")]
        what: String,
    },
    /// Record a finished turn of an agent, given as JSON on standard input
    Turn,
    /// Run the MCP server on standard input and output
    Mcp {
        /// The agent's session
        #[arg(long)]
        session: Option<String>,
        /// Serve the run of the extractor with this number
        #[arg(long, hide = true)]
        run: Option<i64>,
    },
}

#[derive(Subcommand)]
enum TaskCommand {
    /// List the open tasks of this project and the global ones
    List {
        /// Words the task must hold
        words: Vec<String>,
        #[arg(long, value_parser = ["open", "done", "archived", "all"], default_value = "open")]
        state: String,
        #[arg(long)]
        lane: Option<String>,
        #[arg(long)]
        label: Option<String>,
        #[arg(long, value_parser = ["urgent", "high", "medium", "low"])]
        priority: Option<String>,
        /// Due on this day (2026-12-31) or before
        #[arg(long)]
        due_by: Option<String>,
        /// Only what is about this thing, such as file:src/main.rs
        #[arg(long)]
        about: Option<String>,
        /// Of every project
        #[arg(long)]
        all: bool,
    },
    /// Show one task with its comments and memories
    Show { task: i64 },
    /// Put a task on the board
    Add {
        title: String,
        #[command(flatten)]
        with: TaskParts,
        /// A step of its checklist; give it again for more
        #[arg(long)]
        step: Vec<String>,
        /// The id of a memory that belongs to it
        #[arg(long)]
        memory: Vec<i64>,
        /// On the global board
        #[arg(long)]
        global: bool,
    },
    /// Change a task
    Edit {
        task: i64,
        #[arg(long)]
        title: Option<String>,
        #[command(flatten)]
        with: TaskParts,
        /// Not about this thing after all
        #[arg(long)]
        not_about: Vec<String>,
        /// The git branch the work is on; empty for none
        #[arg(long)]
        branch: Option<String>,
        /// Add a step to its checklist
        #[arg(long)]
        step: Vec<String>,
        /// Tick the step with this id
        #[arg(long)]
        tick: Vec<i64>,
        #[arg(long)]
        untick: Vec<i64>,
        #[arg(long)]
        remove_step: Vec<i64>,
        /// The id of a memory that belongs to it
        #[arg(long)]
        memory: Vec<i64>,
        /// The id of a memory that does not
        #[arg(long)]
        not_memory: Vec<i64>,
    },
    /// Move a task to a lane
    Move { task: i64, lane: String },
    /// Comment on a task, in Markdown
    Comment { task: i64, text: String },
    /// Put a task away
    Archive { task: i64 },
    /// Take a task out of the archive
    Unarchive { task: i64 },
}

#[derive(clap::Args)]
struct TaskParts {
    /// In Markdown
    #[arg(long, short)]
    description: Option<String>,
    /// The lane's name
    #[arg(long)]
    lane: Option<String>,
    /// A label; give it again for more. In an edit they replace the ones there are
    #[arg(long)]
    label: Vec<String>,
    #[arg(long, value_parser = ["urgent", "high", "medium", "low", "none"])]
    priority: Option<String>,
    /// A day, as 2026-12-31; empty for none
    #[arg(long)]
    due: Option<String>,
    /// A thing it is about, such as file:src/main.rs; give it again for more
    #[arg(long)]
    about: Vec<String>,
}

impl TaskCommand {
    /// The tool that does it, and what it is given.
    fn call(self) -> (&'static str, Value) {
        let parts = |with: TaskParts| {
            let mut args = json!({});
            for (name, value) in [
                ("description", with.description),
                ("lane", with.lane),
                ("priority", with.priority),
                ("due", with.due),
            ] {
                if let Some(value) = value {
                    args[name] = json!(value);
                }
            }
            if !with.label.is_empty() {
                args["labels"] = json!(with.label);
            }
            (args, with.about)
        };
        match self {
            Self::List {
                words,
                state,
                lane,
                label,
                priority,
                due_by,
                about,
                all,
            } => (
                "task_list",
                json!({"query": words.join(" "), "state": state, "lane": lane, "label": label,
                    "priority": priority, "due_by": due_by, "about": about,
                    "all_projects": all}),
            ),
            Self::Show { task } => ("task_read", json!({"task": task})),
            Self::Add {
                title,
                with,
                step,
                memory,
                global,
            } => {
                let (mut args, about) = parts(with);
                args["title"] = json!(title);
                args["about"] = json!(about);
                args["steps"] = json!(step);
                args["memories"] = json!(memory);
                args["scope"] = json!(if global { "global" } else { "project" });
                ("task_create", args)
            }
            Self::Edit {
                task,
                title,
                with,
                not_about,
                branch,
                step,
                tick,
                untick,
                remove_step,
                memory,
                not_memory,
            } => {
                let (mut args, about) = parts(with);
                args["task"] = json!(task);
                args["title"] = json!(title);
                args["branch"] = json!(branch);
                args["add_about"] = json!(about);
                args["remove_about"] = json!(not_about);
                args["add_steps"] = json!(step);
                args["tick"] = json!(tick);
                args["untick"] = json!(untick);
                args["remove_steps"] = json!(remove_step);
                args["add_memories"] = json!(memory);
                args["remove_memories"] = json!(not_memory);
                ("task_update", args)
            }
            Self::Move { task, lane } => ("task_update", json!({"task": task, "lane": lane})),
            Self::Comment { task, text } => ("task_comment", json!({"task": task, "body": text})),
            Self::Archive { task } => ("task_update", json!({"task": task, "archived": true})),
            Self::Unarchive { task } => ("task_update", json!({"task": task, "archived": false})),
        }
    }
}

#[derive(Subcommand)]
enum ProjectCommand {
    /// Every project
    List,
    /// Add a folder
    Add { folder: Option<PathBuf> },
    /// Rename a project, given by name, number or folder
    Rename { project: String, name: String },
    /// Remove a project with all its memories and tasks. The folder is not touched
    Remove {
        project: String,
        /// Do it
        #[arg(long)]
        yes: bool,
    },
}

fn kind(text: &str) -> Result<String, String> {
    Kind::parse(text)
        .map(|k| k.key().to_string())
        .ok_or_else(|| format!("one of: {}", Kind::ALL.map(Kind::key).join(", ")))
}

/// Start, stop or ask the background service. `status` starts none.
fn daemon(file: &Path, what: &str) -> io::Result<Value> {
    match what {
        "start" => {
            memory_client::ensure(file)?;
        }
        "stop" => return Ok(json!({"running": false, "stopped": memory_client::stop(file)?})),
        "pause" | "resume" => {
            // Kept in the database, where a daemon that starts later finds it.
            Db::open(file)?.set_paused(what == "pause")?;
        }
        _ => {}
    }
    let paused = Db::open(file)?.paused();
    let daemon = Daemon::new(file);
    if matches!(what, "pause" | "resume") {
        // Without one there is nobody to tell.
        let _ = daemon.ask(&Ask::Poke, SOON);
    }
    let Ok(state) = daemon.state() else {
        return Ok(json!({"running": false, "paused": paused}));
    };
    let mut out = serde_json::to_value(state)?;
    out["running"] = json!(true);
    out["paused"] = json!(paused);
    Ok(out)
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(Value::Null) => ExitCode::SUCCESS,
        Ok(answer) => {
            let text = serde_json::to_string_pretty(&answer).unwrap_or_default();
            // A reader that left (`| head`) is not an error.
            let _ = writeln!(io::stdout(), "{text}");
            ExitCode::SUCCESS
        }
        Err(why) => {
            eprintln!("error: {why}");
            ExitCode::FAILURE
        }
    }
}

fn said(e: io::Error) -> String {
    e.to_string()
}

fn project_json(project: &Project, count: usize) -> Value {
    json!({"id": project.id, "name": project.name, "folder": project.root, "memories": count})
}

/// The project a user means: `global`, a number, a name or a folder.
fn named(db: &Db, text: &str) -> Result<Project, String> {
    let projects = db.projects().map_err(said)?;
    if text.eq_ignore_ascii_case("global") {
        return Ok(projects[0].clone());
    }
    if let Ok(id) = text.parse::<i64>()
        && let Some(project) = projects.iter().find(|p| p.id == id)
    {
        return Ok(project.clone());
    }
    let by_name: Vec<&Project> = projects.iter().filter(|p| p.name == text).collect();
    match by_name.as_slice() {
        [one] => return Ok((*one).clone()),
        [] => {}
        _ => {
            return Err(format!(
                "{} projects are called `{text}`; give the number",
                by_name.len()
            ));
        }
    }
    if Path::new(text).is_dir()
        && let Some(project) = db.find_project(Path::new(text)).map_err(said)?
    {
        return Ok(project);
    }
    Err(format!("there is no project `{text}`"))
}

fn run(cli: Cli) -> Result<Value, String> {
    let file = db::default_file().map_err(said)?;
    let folder = match cli.folder {
        Some(folder) if !folder.is_dir() => {
            return Err(format!("{} is not a folder", folder.display()));
        }
        Some(folder) => folder,
        None => std::env::current_dir().map_err(said)?,
    };
    let open = || Db::open(&file).map_err(said);
    // What a command does to the project it is started in needs that project.
    let here = || -> Result<Memory, String> {
        let db = open()?;
        let project = db
            .find_project(&folder)
            .map_err(said)?
            .ok_or("this folder is in no project yet; `mlane project add` makes it one")?;
        Memory::on(db, project.id).map_err(said)
    };
    let tool = |name: &str, args: Value| -> Result<Value, String> {
        let model = Shared::new(&file).get(&open()?);
        Ctx {
            file: &file,
            folder: &folder,
            embedder: model.as_deref(),
            agent: &cli.agent,
            session: None,
            run: None,
        }
        .call(name, &args)
        .unwrap_or_else(|| Err("no such tool".into()))
    };
    // A change to one memory, whose project does not matter.
    let change = |id: i64, change: &dyn Fn(&Memory) -> io::Result<()>| -> Result<Value, String> {
        let memory = Memory::on(open()?, GLOBAL).map_err(said)?;
        if memory.record(id).map_err(said)?.is_none() {
            return Err(format!("there is no memory {id}"));
        }
        change(&memory).map_err(said)?;
        Ok(match memory.record(id).map_err(said)? {
            Some(record) => record_json(&record),
            None => json!({"deleted": id}),
        })
    };
    match cli.command {
        Command::Recall {
            query,
            about,
            history,
            all,
            limit,
        } => tool(
            "recall",
            json!({"query": query.join(" "), "about": about, "history": history,
                "all_projects": all, "limit": limit}),
        ),
        Command::Remember {
            kind,
            text,
            what,
            global,
        } => tool(
            "remember",
            json!({"kind": kind, "text": text, "why": what.why, "about": what.about,
                "source": what.source, "scope": if global { "global" } else { "project" }}),
        ),
        Command::Supersede {
            old,
            kind,
            text,
            what,
        } => tool(
            "supersede",
            json!({"old": old, "kind": kind, "text": text, "why": what.why,
                "about": what.about, "source": what.source}),
        ),
        Command::List {
            kind,
            history,
            all,
            global,
        } => {
            let records = if all {
                Memory::on(open()?, GLOBAL)
                    .and_then(|m| m.records_everywhere())
                    .map_err(said)?
            } else if global {
                Memory::on(open()?, GLOBAL)
                    .and_then(|m| m.records())
                    .map_err(said)?
            } else {
                here()?.records().map_err(said)?
            };
            Ok(records
                .iter()
                .filter(|r| history || r.state == State::Current)
                .filter(|r| kind.as_ref().is_none_or(|k| r.kind.key() == k))
                .map(record_json)
                .collect())
        }
        Command::Show { id } => change(id, &|_| Ok(())),
        Command::Pin { id } => change(id, &|m| m.pin(id, true)),
        Command::Unpin { id } => change(id, &|m| m.pin(id, false)),
        Command::Dismiss { id } => change(id, &|m| m.dismiss(id)),
        Command::Reopen { id } => change(id, &|m| m.reopen(id)),
        Command::Delete { id } => change(id, &|m| m.delete(id)),
        Command::Move { id, project } => {
            let to = named(&open()?, &project)?.id;
            change(id, &|m| m.move_to(id, to))
        }
        Command::Task(command) => {
            let (name, args) = command.call();
            tool(name, args)
        }
        Command::Project(command) => projects(&open()?, &folder, command),
        Command::Index => {
            let mut memory = here()?;
            let root = memory
                .project()
                .map_err(said)?
                .root
                .ok_or("the global memories have no documents")?;
            let new = memory_service::index(&mut memory, &root).map_err(said)?;
            let mut embedded = 0;
            if let Some(model) = Shared::new(&file).get(memory.db()) {
                loop {
                    let (done, left) = memory.embed_missing(model.as_ref(), 32).map_err(said)?;
                    embedded += done;
                    if done == 0 || left == 0 {
                        break;
                    }
                }
            }
            let counts = memory.counts().map_err(said)?;
            Ok(
                json!({"documents": counts.sources.get("doc").copied().unwrap_or(0),
                "sections": counts.chunks, "new_sections": new, "embedded": embedded}),
            )
        }
        Command::Origins { file } => {
            let memory = here()?;
            let origins = match file {
                None => memory.origins(50),
                Some(file) => {
                    let root = git::top(&folder)
                        .or(memory.project().map_err(said)?.root)
                        .unwrap_or_else(|| folder.clone());
                    let path = turns::relative(&root, &file)
                        .ok_or_else(|| format!("`{file}` is not in the project"))?;
                    memory.origins_of(&path)
                }
            }
            .map_err(said)?;
            Ok(origins
                .iter()
                .map(|o| {
                    let mut out = serde_json::to_value(o).unwrap_or_default();
                    out["path"] = json!(o.path);
                    out["at"] = json!(o.at);
                    out["session"] = json!(o.session);
                    out
                })
                .collect())
        }
        Command::Export { file } => {
            let export = here()?.export().map_err(said)?;
            if file.as_os_str() == "-" {
                return serde_json::to_value(export).map_err(|e| e.to_string());
            }
            std::fs::write(&file, export.text()).map_err(|e| format!("{}: {e}", file.display()))?;
            Ok(json!({"memories": export.records.len(), "file": file}))
        }
        Command::Import { file } => {
            let text =
                std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
            let export = Export::parse(&text)?;
            let project = open()?.ensure_project(&folder).map_err(said)?;
            let label = file
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let done = Memory::on(open()?, project.id)
                .and_then(|m| m.import(&export, &label))
                .map_err(said)?;
            Ok(
                json!({"added": done.added, "same": done.same, "skipped": done.skipped,
                "origins": done.origins}),
            )
        }
        Command::Meaning { state } => {
            let db = open()?;
            match state.as_str() {
                "on" => {
                    if !embed::downloaded() {
                        eprintln!("downloading the model (about 130 MB)…");
                    }
                    embed::load()?;
                    db.set_meaning(true).map_err(said)?;
                }
                "off" => db.set_meaning(false).map_err(said)?,
                _ => {}
            }
            Ok(json!({"meaning": if db.meaning() { "on" } else { "off" },
                "model_downloaded": embed::downloaded()}))
        }
        Command::Daemon { what } => daemon(&file, &what).map_err(said),
        Command::Turn => {
            // A run of the extractor is not work on the project.
            if std::env::var_os("MEMORY_LANE_EXTRACTOR").is_some() {
                return Ok(json!({"skipped": "a run of the extractor"}));
            }
            let mut text = String::new();
            io::stdin().read_to_string(&mut text).map_err(said)?;
            let turn: Turn = serde_json::from_str(text.trim_start_matches('\u{feff}'))
                .map_err(|e| format!("not a turn: {e}"))?;
            let root = git::top(&folder).unwrap_or_else(|| folder.clone());
            // A turn that wrote nothing here makes no project.
            if !turn
                .files
                .iter()
                .any(|f| turns::file_in(&root, &f.path).is_some())
            {
                return Ok(json!({"made": [], "changed": [], "queued": false}));
            }
            let mut memory = Memory::of_folder(&file, &folder).map_err(said)?;
            let done = turns::record(&mut memory, &root, &turn).map_err(said)?;
            serde_json::to_value(done).map_err(|e| e.to_string())
        }
        Command::Mcp { session, run } => {
            mcp::Server::new(&file, &folder, session, run)
                .serve(io::stdin().lock(), io::stdout().lock())
                .map_err(said)?;
            Ok(Value::Null)
        }
    }
}

fn projects(db: &Db, folder: &Path, command: ProjectCommand) -> Result<Value, String> {
    let counts = db.memory_counts().map_err(said)?;
    let show = |p: &Project| project_json(p, counts.get(&p.id).copied().unwrap_or(0));
    match command {
        ProjectCommand::List => Ok(db.projects().map_err(said)?.iter().map(show).collect()),
        ProjectCommand::Add { folder: given } => {
            let given = given.unwrap_or_else(|| folder.to_path_buf());
            db.add_project(&given).map(|p| show(&p)).map_err(said)
        }
        ProjectCommand::Rename { project, name } => {
            let id = named(db, &project)?.id;
            db.rename_project(id, &name).map_err(said)?;
            Ok(db
                .project(id)
                .map_err(said)?
                .as_ref()
                .map_or(Value::Null, show))
        }
        ProjectCommand::Remove { project, yes } => {
            let project = named(db, &project)?;
            if !yes {
                return Err(format!(
                    "this removes `{}`, its {} memories and its {} tasks for good; add --yes",
                    project.name,
                    counts.get(&project.id).copied().unwrap_or(0),
                    db.tasks(Some(project.id)).map_err(said)?.len()
                ));
            }
            db.remove_project(project.id).map_err(said)?;
            Ok(json!({"removed": show(&project)}))
        }
    }
}
