//! The tools for the task board: `task_list`, `task_read`, `task_create`, `task_update` and
//! `task_comment`. An agent can do all a user can but delete.

use std::path::PathBuf;

use serde_json::{Value, json};

use super::{Ctx, Offered, Tool, said, text_of};
use crate::db::Db;
use crate::memory::{Memory, State, Thing, day};
use crate::projects::{GLOBAL, Project};
use crate::tasks::{Board, Date, Image, Priority, Task, YOU, parse_date};

/// The most tasks one answer lists.
const LISTED: usize = 100;
/// How many lines of its activity a task is read with.
const EVENTS: usize = 20;

const ABOUT: &str = "Things it is about: file:<path>, doc:<path>, commit:<hash>, url:<address>, \
                     concept:<name> or task:<id>. Paths are from the project's root";

fn words(about: &str) -> Value {
    json!({"type": "array", "items": {"type": "string"}, "description": about})
}

fn numbers(about: &str) -> Value {
    json!({"type": "array", "items": {"type": "integer"}, "description": about})
}

fn priorities(more: &[&str]) -> Value {
    let mut all: Vec<&str> = Priority::ALL.map(Priority::key).into();
    all.extend(more);
    json!(all)
}

pub const LIST: Tool = Tool {
    name: "task_list",
    about: "The tasks on this project's board and the global one: what is to be done, in the \
            user's own lanes. Lists the open ones unless `state` says otherwise, in the \
            board's order, and names each board's lanes.",
    offered: Offered::Agents,
    reads: true,
    schema: || {
        json!({"type": "object", "properties": {
            "query": {"type": "string", "description": "Words the task must hold"},
            "state": {"type": "string", "enum": ["open", "done", "archived", "all"], "description": "Which tasks (default open)"},
            "lane": {"type": "string", "description": "Only in this lane, by its name"},
            "label": {"type": "string", "description": "Only with this label"},
            "priority": {"type": "string", "enum": priorities(&[])},
            "due_by": {"type": "string", "description": "Only what is due on this day (2026-12-31) or before"},
            "about": {"type": "string", "description": "Only what is about this thing, such as file:<path>"},
            "all_projects": {"type": "boolean", "description": "Of every project, not only this one"},
        }})
    },
};

pub const READ: Tool = Tool {
    name: "task_read",
    about: "One task in full: description, checklist, what it is about, images (files you can \
            read), comments, activity, and the memories about it. `task:12` anywhere names the \
            task with the id 12. Read a task before you work on it.",
    offered: Offered::Agents,
    reads: true,
    schema: || {
        json!({"type": "object", "required": ["task"], "properties": {
            "task": {"type": "integer", "description": "The task's id"},
        }})
    },
};

pub const CREATE: Tool = Tool {
    name: "task_create",
    about: "Put a task on the board, marked as made by you. Use it when the user asks for one, \
            or to note work that is left over; not for what you are about to do anyway, and not \
            for what should be remembered (use `remember`).",
    offered: Offered::Agents,
    reads: false,
    schema: || {
        json!({"type": "object", "required": ["title"], "properties": {
            "title": {"type": "string", "description": "A short name"},
            "description": {"type": "string", "description": "Markdown"},
            "lane": {"type": "string", "description": "The lane's name (default: the first)"},
            "labels": words("Labels; a new one is made"),
            "priority": {"type": "string", "enum": priorities(&[])},
            "due": {"type": "string", "description": "A day, as 2026-12-31"},
            "steps": words("A checklist: one short text for each step"),
            "about": words(ABOUT),
            "memories": numbers("The ids of memories that belong to it"),
            "scope": {"type": "string", "enum": ["project", "global"], "description": "`global` for what belongs to no project. Default: project"},
        }})
    },
};

pub const UPDATE: Tool = Tool {
    name: "task_update",
    about: "Change a task. Give only what changes; it is marked as yours. Move a task you work \
            on to the lane that fits as you go, and tick its steps; a lane that is \"done\" \
            closes it.",
    offered: Offered::Agents,
    reads: false,
    schema: || {
        json!({"type": "object", "required": ["task"], "properties": {
            "task": {"type": "integer", "description": "The task's id"},
            "lane": {"type": "string", "description": "Move it to this lane, by its name"},
            "title": {"type": "string"},
            "description": {"type": "string", "description": "Markdown; replaces the description"},
            "labels": words("Replaces the labels; a new one is made"),
            "priority": {"type": "string", "enum": priorities(&["none"])},
            "due": {"type": "string", "description": "A day, as 2026-12-31; empty for none"},
            "add_steps": words("Steps to add to the checklist"),
            "tick": numbers("The ids of steps that are done"),
            "untick": numbers("The ids of steps that are not done after all"),
            "remove_steps": numbers("The ids of steps to take off"),
            "add_about": words(ABOUT),
            "remove_about": words("Things it is not about after all"),
            "add_memories": numbers("The ids of memories that belong to it"),
            "remove_memories": numbers("The ids of memories that do not"),
            "branch": {"type": "string", "description": "The git branch the work is on; empty for none"},
            "archived": {"type": "boolean", "description": "Put it away, or take it out again"},
        }})
    },
};

pub const COMMENT: Tool = Tool {
    name: "task_comment",
    about: "Write a comment on a task, in Markdown and under your name: what you found, what you \
            did, what is left.",
    offered: Offered::Agents,
    reads: false,
    schema: || {
        json!({"type": "object", "required": ["task", "body"], "properties": {
            "task": {"type": "integer", "description": "The task's id"},
            "body": {"type": "string", "description": "Markdown"},
        }})
    },
};

/// A list of texts, without the empty ones. `None` when it was not given.
fn texts(args: &Value, name: &str) -> Option<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for text in args.get(name)?.as_array()?.iter().filter_map(Value::as_str) {
        let text = text.trim();
        if !text.is_empty() && !out.iter().any(|t| t == text) {
            out.push(text.to_string());
        }
    }
    Some(out)
}

fn ids(args: &Value, name: &str) -> Vec<i64> {
    args.get(name)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_i64)
        .collect()
}

fn priority(args: &Value) -> Result<Option<Priority>, String> {
    match text_of(args, "priority") {
        "" | "none" => Ok(None),
        text => Priority::parse(text)
            .map(Some)
            .ok_or_else(|| format!("`{text}` is not a priority: low, medium, high or urgent.")),
    }
}

fn date(args: &Value, name: &str) -> Result<Option<Date>, String> {
    match text_of(args, name) {
        "" => Ok(None),
        text => parse_date(text).map(Some),
    }
}

fn lane_id(board: &Board, name: &str) -> Result<u32, String> {
    board.lane_named(name).map(|l| l.id).ok_or_else(|| {
        let names: Vec<&str> = board.lanes.iter().map(|l| l.name.as_str()).collect();
        format!(
            "There is no lane `{name}`. The lanes are: {}.",
            names.join(", ")
        )
    })
}

/// A task as a list shows it. What is not said is what is usual.
pub fn task_json(task: &Task, board: &Board, project: &str) -> Value {
    let mut out = json!({
        "id": task.id,
        "title": task.title,
        "project": project,
        "lane": board.lane_of(task).map_or("", |l| l.name.as_str()),
        "state": if task.done() { "done" } else { "open" },
    });
    if task.archived {
        out["archived"] = json!(true);
    }
    if let Some(priority) = task.priority {
        out["priority"] = json!(priority.key());
    }
    if let Some(due) = task.due {
        out["due"] = json!(due.to_string());
    }
    if !task.labels.is_empty() {
        out["labels"] = json!(task.labels);
    }
    if !task.steps.is_empty() {
        out["steps_done"] = json!(format!("{} of {}", task.steps_done(), task.steps.len()));
    }
    if !task.about.is_empty() {
        out["about"] = json!(task.about.iter().map(Thing::text).collect::<Vec<_>>());
    }
    if !task.comments.is_empty() {
        out["comments"] = json!(task.comments.len());
    }
    out
}

fn name_of(project: Option<&Project>) -> String {
    match project {
        Some(p) if p.is_global() => "global".into(),
        Some(p) => p.name.clone(),
        None => String::new(),
    }
}

impl Ctx<'_> {
    /// The name on what it does. An agent cannot sign as the user.
    fn signature(&self) -> &str {
        if self.agent.eq_ignore_ascii_case(YOU) {
            "agent"
        } else {
            self.agent
        }
    }

    fn task_db(&self) -> Result<Db, String> {
        Db::open(self.file).map_err(said)
    }

    /// The task an agent names: `12`, `"12"`, `"#12"` or `"task:12"`.
    fn task_id(args: &Value) -> Result<i64, String> {
        let named = args
            .get("task")
            .ok_or("`task` is missing: the task's id.")?;
        let text = named
            .as_str()
            .map_or_else(|| named.to_string(), str::to_string);
        text.trim()
            .trim_start_matches("task:")
            .trim_start_matches('#')
            .parse()
            .map_err(|_| format!("`{text}` is not a task's id."))
    }

    fn task_named(&self, db: &Db, args: &Value) -> Result<Task, String> {
        let id = Self::task_id(args)?;
        db.task(id)
            .map_err(said)?
            .ok_or_else(|| format!("There is no task {id}. `task_list` lists them."))
    }

    /// The folder paths of a task of `project` are from.
    fn task_root(&self, db: &Db, project: i64) -> Result<Option<PathBuf>, String> {
        let here = db.find_project(self.folder).map_err(said)?;
        if project == GLOBAL {
            return Ok(None);
        }
        // In the agent's own project, the worktree it works in.
        if here.as_ref().is_some_and(|p| p.id == project) {
            return Ok(Some(self.root(here.as_ref())));
        }
        Ok(db.project(project).map_err(said)?.and_then(|p| p.root))
    }

    fn task_things(
        &self,
        db: &Db,
        project: i64,
        names: Option<Vec<String>>,
    ) -> Result<Vec<Thing>, String> {
        let root = self.task_root(db, project)?;
        let mut things = Vec::new();
        for text in names.unwrap_or_default() {
            let thing = self.thing(db, root.as_deref(), &text)?;
            if !things.contains(&thing) {
                things.push(thing);
            }
        }
        Ok(things)
    }

    fn brief(db: &Db, task: &Task) -> Result<Value, String> {
        let project = db.project(task.project).map_err(said)?;
        let board = db.board(task.project).map_err(said)?;
        Ok(task_json(task, &board, &name_of(project.as_ref())))
    }

    pub(super) fn task_list(&self, args: &Value) -> Result<Value, String> {
        let db = self.task_db()?;
        let here = db.find_project(self.folder).map_err(said)?.map(|p| p.id);
        let everywhere = args["all_projects"].as_bool().unwrap_or(false);
        let state = text_of(args, "state");
        if !matches!(state, "" | "open" | "done" | "archived" | "all") {
            return Err(format!(
                "`{state}` is not a state: open, done, archived or all."
            ));
        }
        let query = text_of(args, "query").to_lowercase();
        let (lane, label) = (text_of(args, "lane"), text_of(args, "label"));
        let (priority, due) = (priority(args)?, date(args, "due_by")?);
        let about = match text_of(args, "about") {
            "" => None,
            text => {
                let root = self.task_root(&db, here.unwrap_or(GLOBAL))?;
                Some(self.thing(&db, root.as_deref(), text)?)
            }
        };
        let (mut boards, mut tasks, mut lane_known) = (json!({}), Vec::new(), lane.is_empty());
        let mut total = 0;
        for project in db.projects().map_err(said)? {
            if !(everywhere || project.is_global() || Some(project.id) == here) {
                continue;
            }
            let board = db.board(project.id).map_err(said)?;
            let name = name_of(Some(&project));
            let only = if lane.is_empty() {
                None
            } else {
                board.lane_named(lane).map(|l| l.id)
            };
            lane_known |= only.is_some();
            let mut found: Vec<Task> = db
                .tasks(Some(project.id))
                .map_err(said)?
                .into_iter()
                .filter(|t| match state {
                    "all" => true,
                    "done" => t.done() && !t.archived,
                    "archived" => t.archived,
                    _ => t.open(),
                })
                .filter(|t| lane.is_empty() || board.lane_of(t).map(|l| l.id) == only)
                .filter(|t| label.is_empty() || t.labels.iter().any(|l| l == label))
                .filter(|t| priority.is_none() || t.priority == priority)
                .filter(|t| due.is_none_or(|by| t.due.is_some_and(|due| due <= by)))
                .filter(|t| about.as_ref().is_none_or(|thing| t.about.contains(thing)))
                .filter(|t| t.matches(&query))
                .collect();
            let place = |t: &Task| board.lanes.iter().position(|l| l.id == t.lane);
            found.sort_by(|a, b| place(a).cmp(&place(b)).then(a.pos.total_cmp(&b.pos)));
            // A board without tasks is worth naming only where the agent works.
            if !found.is_empty() || Some(project.id) == here {
                let lanes: Vec<&str> = board.lanes.iter().map(|l| l.name.as_str()).collect();
                boards[&name] = json!(lanes);
            }
            total += found.len();
            tasks.extend(found.iter().map(|t| task_json(t, &board, &name)));
        }
        if !lane_known {
            return Err(format!("No board here has a lane `{lane}`."));
        }
        tasks.truncate(LISTED);
        let mut out = json!({"lanes": boards, "tasks": tasks});
        if total > LISTED {
            out["more"] = json!(total - LISTED);
        }
        Ok(out)
    }

    pub(super) fn task_read(&self, args: &Value) -> Result<Value, String> {
        let db = self.task_db()?;
        let task = self.task_named(&db, args)?;
        let mut out = Self::brief(&db, &task)?;
        let folder = db.task_images(task.id);
        let images = |images: &[Image]| -> Vec<Value> {
            images
                .iter()
                .map(|i| json!({"name": i.name, "file": folder.join(&i.file)}))
                .collect()
        };
        let at = |millis: i64| day(millis / 1000);
        out["description"] = json!(task.body);
        out["made_by"] = json!(task.by);
        out["made"] = json!(at(task.created_at));
        if let Some(branch) = &task.branch {
            out["branch"] = json!(branch);
        }
        if !task.steps.is_empty() {
            out["steps"] = task
                .steps
                .iter()
                .map(|s| json!({"id": s.id, "text": s.text, "done": s.done}))
                .collect();
        }
        if !task.images.is_empty() {
            out["images"] = json!(images(&task.images));
        }
        out["comments"] = task
            .comments
            .iter()
            .map(|c| {
                let mut said = json!({"by": c.by, "at": at(c.at), "body": c.body});
                if !c.images.is_empty() {
                    said["images"] = json!(images(&c.images));
                }
                said
            })
            .collect();
        out["activity"] = task.events[task.events.len().saturating_sub(EVENTS)..]
            .iter()
            .map(|e| format!("{} · {} {}", at(e.at), e.by, e.text))
            .collect();
        let memories: Vec<Value> = Memory::on(db, task.project)
            .and_then(|m| m.records_about(&task.thing()))
            .map_err(said)?
            .iter()
            .filter(|r| r.state == State::Current)
            .map(|r| json!({"id": r.id, "kind": r.kind.key(), "text": r.text}))
            .collect();
        out["memories"] = json!(memories);
        Ok(out)
    }

    /// Link memories to a task, or take them off it.
    fn relate(memory: &Memory, task: &Task, ids: &[i64], on: bool) -> Result<(), String> {
        for id in ids {
            memory.relate(*id, &task.thing(), on).map_err(said)?;
        }
        Ok(())
    }

    fn check_memories(memory: &Memory, ids: &[i64]) -> Result<(), String> {
        for id in ids {
            if memory.record(*id).map_err(said)?.is_none() {
                return Err(format!("There is no memory {id}."));
            }
        }
        Ok(())
    }

    pub(super) fn task_create(&self, args: &Value) -> Result<Value, String> {
        let title = text_of(args, "title");
        if title.is_empty() {
            return Err("`title` is missing.".into());
        }
        let db = self.task_db()?;
        let project = match text_of(args, "scope") {
            "global" => GLOBAL,
            "" | "project" => {
                db.ensure_project(self.folder)
                    .map_err(|e| format!("Not made: {e}."))?
                    .id
            }
            other => return Err(format!("`{other}` is not a scope: `project` or `global`.")),
        };
        let board = db.board(project).map_err(said)?;
        let lane = match text_of(args, "lane") {
            "" => board.lanes.first(),
            name => board.lane(lane_id(&board, name)?),
        }
        .ok_or("The board has no lanes.")?;
        let mut task = Task::new(project, title, self.signature(), lane);
        task.body = text_of(args, "description").into();
        task.priority = priority(args)?;
        task.due = date(args, "due")?;
        task.labels = texts(args, "labels").unwrap_or_default();
        task.about = self.task_things(&db, project, texts(args, "about"))?;
        for step in texts(args, "steps").unwrap_or_default() {
            task.add_step(&step);
        }
        let memories = ids(args, "memories");
        let memory = Memory::on(db, project).map_err(said)?;
        Self::check_memories(&memory, &memories)?;
        let db = memory.db();
        db.change_board(project, |b| b.add_labels(&task.labels))
            .map_err(said)?;
        db.add_task(&mut task).map_err(said)?;
        Self::relate(&memory, &task, &memories, true)?;
        Self::brief(db, &task)
    }

    pub(super) fn task_update(&self, args: &Value) -> Result<Value, String> {
        let db = self.task_db()?;
        let task = self.task_named(&db, args)?;
        let given = |name: &str| args.get(name).is_some_and(|v| !v.is_null());
        // Everything is checked before anything is written.
        let board = db.board(task.project).map_err(said)?;
        let lane = match text_of(args, "lane") {
            "" => None,
            name => Some(lane_id(&board, name)?),
        };
        let (priority, due) = (priority(args)?, date(args, "due")?);
        if given("title") && text_of(args, "title").is_empty() {
            return Err("A task needs a title.".into());
        }
        let labels = texts(args, "labels");
        let add = self.task_things(&db, task.project, texts(args, "add_about"))?;
        let remove = texts(args, "remove_about").unwrap_or_default();
        let steps = ["tick", "untick", "remove_steps"].map(|name| ids(args, name));
        for id in steps.iter().flatten() {
            if !task.steps.iter().any(|s| i64::try_from(s.id) == Ok(*id)) {
                return Err(format!("Task {} has no step {id}.", task.id));
            }
        }
        let [tick, untick, drop] = steps;
        let (link, unlink) = (ids(args, "add_memories"), ids(args, "remove_memories"));
        let memory = Memory::on(db, task.project).map_err(said)?;
        Self::check_memories(&memory, &link)?;
        Self::check_memories(&memory, &unlink)?;
        let db = memory.db();
        if let Some(labels) = &labels {
            db.change_board(task.project, |b| b.add_labels(labels))
                .map_err(said)?;
        }
        let gone = || format!("Task {} is gone: the user deleted it.", task.id);
        let by = self.signature();
        db.change_task(task.id, |task| {
            if given("title") {
                let title = text_of(args, "title")
                    .chars()
                    .take(crate::tasks::TITLE_MAX)
                    .collect();
                task.set(by, "title", title, |t| &mut t.title);
            }
            if given("description") {
                let body = text_of(args, "description").to_string();
                task.set(by, "description", body, |t| &mut t.body);
            }
            if let Some(labels) = labels {
                task.set(by, "labels", labels, |t| &mut t.labels);
            }
            if given("priority") {
                task.set(by, "priority", priority, |t| &mut t.priority);
            }
            if given("due") {
                task.set(by, "due date", due, |t| &mut t.due);
            }
            if given("branch") {
                let branch = Some(text_of(args, "branch").to_string()).filter(|b| !b.is_empty());
                task.set(by, "branch", branch, |t| &mut t.branch);
            }
            let mut about = task.about.clone();
            about.extend(add.into_iter().filter(|t| !task.about.contains(t)));
            about.retain(|t| !remove.contains(&t.text()));
            task.set(by, "context", about, |t| &mut t.about);
            let has = |ids: &[i64], id: u64| ids.iter().any(|i| u64::try_from(*i) == Ok(id));
            let mut list = task.steps.clone();
            list.retain(|s| !has(&drop, s.id));
            for step in &mut list {
                if has(&tick, step.id) != has(&untick, step.id) {
                    step.done = has(&tick, step.id);
                }
            }
            task.set(by, "checklist", list, |t| &mut t.steps);
            let new = texts(args, "add_steps").unwrap_or_default();
            for step in &new {
                task.add_step(step);
            }
            if !new.is_empty() {
                task.log(by, "added to the checklist");
            }
            if let Some(archived) = args.get("archived").and_then(Value::as_bool)
                && archived != task.archived
            {
                task.archive(archived, by);
            }
        })
        .map_err(said)?
        .ok_or_else(gone)?;
        if let Some(lane) = lane {
            db.move_task(task.id, lane, None, by)
                .map_err(said)?
                .ok_or_else(gone)?;
        }
        Self::relate(&memory, &task, &link, true)?;
        Self::relate(&memory, &task, &unlink, false)?;
        let after = db.task(task.id).map_err(said)?.ok_or_else(gone)?;
        Self::brief(db, &after)
    }

    pub(super) fn task_comment(&self, args: &Value) -> Result<Value, String> {
        let body = text_of(args, "body");
        if body.is_empty() {
            return Err("`body` is missing: the comment, in Markdown.".into());
        }
        let db = self.task_db()?;
        let id = Self::task_id(args)?;
        // An agent cannot sign as the user.
        let by = if self.agent == YOU {
            "agent"
        } else {
            self.agent
        };
        let task = db
            .change_task(id, |task| {
                task.comment(by, body, self.session);
            })
            .map_err(said)?
            .ok_or_else(|| format!("There is no task {id}. `task_list` lists them."))?;
        Ok(json!({"task": task.id, "comments": task.comments.len()}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{clear, db, scratch, write};

    #[test]
    fn what_is_learned_from_a_task_says_so_and_is_about_it() {
        use crate::memory::Run;
        use crate::testing::open;
        let root = scratch("task-run");
        let memory = open(&root).unwrap();
        let project = memory.project_id();
        let board = memory.db().board(project).unwrap();
        let mut task = Task::new(project, "Page the lists", YOU, &board.lanes[4]);
        memory.db().add_task(&mut task).unwrap();
        let run = memory
            .add_run(
                None,
                &Run {
                    source_kind: "task".into(),
                    source_key: task.id.to_string(),
                    dated: 1000,
                    open: true,
                    ..Run::default()
                },
            )
            .unwrap();
        let file = db(&root);
        let ctx = Ctx {
            file: &file,
            folder: &root,
            embedder: None,
            agent: "x",
            session: None,
            run: Some(run),
        };
        let args = json!({"kind": "rule", "text": "Lists are paged by cursor.", "section": "Why"});
        let id = ctx.call("remember", &args).unwrap().unwrap()["written"]
            .as_i64()
            .unwrap();
        let record = memory.record(id).unwrap().unwrap();
        assert_eq!(record.sources, [format!("task:{}", task.id)]);
        assert_eq!(record.about, [task.thing()]);
        // The board is not what the extractor looks through.
        let hits = ctx.call("recall", &json!({"query": "page lists"})).unwrap();
        let hits = hits.unwrap()["hits"].as_array().unwrap().clone();
        assert!(hits.iter().all(|h| h.get("task").is_none()));
        drop(memory);
        clear(&root);
    }

    #[test]
    fn an_agent_makes_reads_changes_and_finds_a_task() {
        let root = scratch("task-tools");
        write(&root, "src/api.rs", "fn api() {}\n");
        let file = db(&root);
        let ctx = Ctx {
            file: &file,
            folder: &root,
            embedder: None,
            agent: "opencode",
            session: Some("s1"),
            run: None,
        };
        let call = |tool: &str, args: Value| ctx.call(tool, &args).unwrap();
        let ok = |tool: &str, args: Value| call(tool, args).unwrap();

        // Looking makes no project, and a mistake makes no task.
        assert_eq!(ok("task_list", json!({}))["tasks"], json!([]));
        assert!(Db::open(&file).unwrap().projects().unwrap().len() == 1);
        let memory = ok(
            "remember",
            json!({"kind": "rule", "text": "The API pages at 100 rows."}),
        )["written"]
            .as_i64()
            .unwrap();
        for bad in [
            json!({"title": ""}),
            json!({"title": "x", "lane": "Nowhere"}),
            json!({"title": "x", "due": "tomorrow"}),
            json!({"title": "x", "about": ["file:src/none.rs"]}),
            json!({"title": "x", "about": ["task:99"]}),
            json!({"title": "x", "memories": [99]}),
        ] {
            assert!(call("task_create", bad.clone()).is_err(), "{bad}");
        }
        assert_eq!(ok("task_list", json!({"state": "all"}))["tasks"], json!([]));

        let made = ok(
            "task_create",
            json!({"title": "Page the lists", "lane": "to do", "labels": ["api"],
                "priority": "high", "due": "2026-12-31", "steps": ["Write it", "Test it"],
                "about": ["file:src/api.rs"], "memories": [memory]}),
        );
        let id = made["id"].as_i64().unwrap();
        assert_eq!(made["lane"], "To do");
        assert_eq!(made["due"], "2026-12-31");
        let read = ok("task_read", json!({"task": format!("task:{id}")}));
        assert_eq!(read["memories"][0]["id"], memory);
        assert_eq!(read["made_by"], "opencode");
        let step = read["steps"][0]["id"].clone();

        // A step that is not there stops the whole change.
        assert!(
            call(
                "task_update",
                json!({"task": id, "tick": [99], "title": "No"})
            )
            .is_err()
        );
        let after = ok(
            "task_update",
            json!({"task": id, "tick": [step], "lane": "Done", "due": "", "priority": "none",
                "add_steps": ["Say so"], "description": "At most 100 rows."}),
        );
        assert_eq!(after["title"], "Page the lists");
        assert_eq!(after["state"], "done");
        assert_eq!(after["steps_done"], "1 of 3");
        assert!(after.get("due").is_none() && after.get("priority").is_none());
        ok(
            "task_comment",
            json!({"task": id, "body": "Paged by cursor."}),
        );
        let read = ok("task_read", json!({"task": id}));
        assert_eq!(read["comments"][0]["by"], "opencode");
        assert_eq!(ok("task_list", json!({}))["tasks"], json!([]));
        assert_eq!(
            ok(
                "task_list",
                json!({"state": "done", "about": "file:src/api.rs"})
            )["tasks"][0]["id"],
            id
        );

        // The search of memory finds it too, and says that it is a task.
        let hits = ok("recall", json!({"query": "cursor"}));
        assert_eq!(hits["hits"][0]["task"]["id"], id);
        let about = ok("recall", json!({"about": format!("task:{id}")}));
        assert_eq!(about["hits"][0]["memory"]["id"], memory);
        ok(
            "task_update",
            json!({"task": id, "remove_memories": [memory]}),
        );
        assert_eq!(ok("task_read", json!({"task": id}))["memories"], json!([]));

        // There is no way for an agent to delete one, and the extractor has no board.
        assert!(ctx.call("task_delete", &json!({"task": id})).is_none());
        let run = Ctx {
            run: Some(1),
            ..ctx
        };
        assert!(run.call("task_list", &json!({})).is_none());
        clear(&root);
    }
}
