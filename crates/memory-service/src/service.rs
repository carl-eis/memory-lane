//! The background service of the daemon: one thread that keeps every project's
//! documents cut and indexed, gives texts their vectors, and runs the extractor.
//!
//! Only one runs at a time on a machine, whatever number of daemons there is: the extractor
//! spends money, and must not read a document twice.

use std::collections::HashMap;
use std::fs::File;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use memory_core::memory::{Agent, Embedder, Job, JobState, Kind, Mode, Pending, Run, now};
use memory_core::{Db, GLOBAL, Memory, Project, files, git};

use crate::extract::{Runner, Task, prompt};

/// The most text one run of the extractor is given, in characters.
const BATCH_CHARS: usize = 40_000;
/// The most one run may spend, whatever is left of the day's or the job's limit.
const RUN_BUDGET: f64 = 1.0;
/// How often the background extractor tries a source that fails.
const TRIES: u32 = 3;
/// How long the background extractor rests after a run that failed.
const REST: Duration = Duration::from_secs(5 * 60);
/// A document that was saved this recently is not read yet: it is still being written.
const QUIET: Duration = Duration::from_secs(120);
/// How often a project's folder is looked at.
const LOOK: Duration = Duration::from_secs(30);

enum Msg {
    /// The model, or none.
    Embedder(Option<Arc<dyn Embedder>>),
    /// Look for work now: a job was started, a setting changed.
    Poke,
}

/// What the service is doing, for the daemon.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    /// In a few words; empty when idle.
    pub doing: String,
    /// The last thing that went wrong.
    pub error: Option<String>,
    /// The texts that still have no vector.
    pub to_embed: usize,
}

/// The handle of the thread. Dropping it ends the thread, and a run that goes on.
pub struct Service {
    tx: Option<Sender<Msg>>,
    status: Arc<Mutex<Status>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Service {
    /// Start the thread. `wake` is called when there is news.
    pub fn start(
        file: &Path,
        runner: Arc<dyn Runner>,
        wake: impl Fn() + Send + 'static,
    ) -> io::Result<Self> {
        let (tx, rx) = mpsc::channel();
        let status = Arc::new(Mutex::new(Status::default()));
        let worker = Worker {
            file: file.to_path_buf(),
            rx,
            status: Arc::clone(&status),
            wake: Box::new(wake),
            embedder: None,
            fresh_embedder: false,
            runner,
            seen: HashMap::new(),
            look_at: None,
            rest_until: None,
            failed: HashMap::new(),
            alive: true,
        };
        // Before the caller goes on: a job it adds now is not one that was left half done.
        let lock = worker.lock();
        if lock.is_some() {
            worker.tidy()?;
        }
        let thread = std::thread::Builder::new()
            .name("memory".into())
            .spawn(move || worker.run(lock))?;
        Ok(Self {
            tx: Some(tx),
            status,
            thread: Some(thread),
        })
    }

    pub fn status(&self) -> Status {
        self.status.lock().map(|s| s.clone()).unwrap_or_default()
    }

    fn send(&self, msg: Msg) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(msg);
        }
    }

    pub fn embedder(&self, embedder: Option<Arc<dyn Embedder>>) {
        self.send(Msg::Embedder(embedder));
    }

    pub fn poke(&self) {
        self.send(Msg::Poke);
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        // The thread ends when nobody can send to it. It is waited for, so that a run is
        // stopped and written down before the daemon is gone.
        self.tx = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// What was last seen of a project's folder.
#[derive(Default)]
struct Seen {
    /// The files, the documents' dates and sizes, the settings and the commit.
    print: Option<u64>,
    dates: Option<(String, HashMap<String, i64>)>,
}

struct Worker {
    file: PathBuf,
    rx: Receiver<Msg>,
    status: Arc<Mutex<Status>>,
    wake: Box<dyn Fn() + Send>,
    embedder: Option<Arc<dyn Embedder>>,
    fresh_embedder: bool,
    runner: Arc<dyn Runner>,
    seen: HashMap<i64, Seen>,
    /// When the folders are looked at again. `None` is now.
    look_at: Option<Instant>,
    /// The background extractor rests until then.
    rest_until: Option<Instant>,
    /// How often each source failed in the background: project, kind and key.
    failed: HashMap<(i64, String, String), u32>,
    /// The service's handle is still there.
    alive: bool,
}

/// One run, as it is asked for by a job or by the background.
struct Order<'a> {
    job: Option<i64>,
    agent: Agent,
    model: &'a str,
    budget: f64,
    kinds: &'a [Kind],
}

impl Worker {
    fn take(&mut self, msg: Msg) {
        match msg {
            Msg::Embedder(embedder) => {
                self.fresh_embedder = embedder.is_some();
                self.embedder = embedder;
            }
            Msg::Poke => {
                self.rest_until = None;
                self.look_at = None;
            }
        }
    }

    /// Take in what was sent. `false` when the service is gone.
    fn listen(&mut self, wait: Duration) -> bool {
        match self.rx.recv_timeout(wait) {
            Ok(msg) => self.take(msg),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => self.alive = false,
        }
        while let Ok(msg) = self.rx.try_recv() {
            self.take(msg);
        }
        self.alive
    }

    fn tell(&self, change: impl FnOnce(&mut Status)) {
        if let Ok(mut status) = self.status.lock() {
            let before = status.clone();
            change(&mut status);
            if *status != before {
                drop(status);
                (self.wake)();
            }
        }
    }

    fn say(&self, doing: &str) {
        self.tell(|s| s.doing = doing.to_string());
    }

    fn fail(&self, error: Option<String>) {
        self.tell(|s| s.error = error);
    }

    /// `lock` is held until the thread ends; the system lets go of it when the app dies.
    fn run(mut self, mut lock: Option<File>) {
        let mut wait = Duration::from_millis(20);
        while self.listen(wait) {
            if lock.is_none() {
                lock = self.lock();
                if lock.is_none() {
                    self.say("Another Memory Lane does the background work");
                    wait = Duration::from_secs(5);
                    continue;
                }
                self.say("");
                if let Err(e) = self.tidy() {
                    self.fail(Some(e.to_string()));
                }
            }
            wait = match self.tick() {
                Ok(true) => Duration::from_millis(10),
                Ok(false) => Duration::from_secs(2),
                Err(e) => {
                    self.fail(Some(e.to_string()));
                    Duration::from_secs(10)
                }
            };
        }
    }

    fn lock(&self) -> Option<File> {
        let folder = self.file.parent()?;
        std::fs::create_dir_all(folder).ok()?;
        let file = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(folder.join("service.lock"))
            .ok()?;
        file.try_lock().is_ok().then_some(file)
    }

    fn projects(&self) -> io::Result<Vec<(Project, PathBuf)>> {
        Ok(Db::open(&self.file)?
            .projects()?
            .into_iter()
            .filter_map(|p| {
                let root = p.root.clone()?;
                Some((p, root))
            })
            .collect())
    }

    /// What the last run of the app left half done. A run that was open takes no more
    /// records, and a job that was reading waits for the user: it spends money, so it does
    /// not start again by itself.
    fn tidy(&self) -> io::Result<()> {
        let mut memory = Memory::open(&self.file, GLOBAL)?;
        for (project, _) in self.projects()? {
            memory.look_at(project.id);
            for run in memory.runs(40)?.into_iter().filter(|run| run.open) {
                memory.change_run(run.id, |run| {
                    run.open = false;
                    run.error = Some("Memory Lane closed before the run ended.".into());
                })?;
            }
            for job in memory.jobs()?.into_iter().filter(|j| j.state.running()) {
                memory.change_job(job.id, |job| {
                    job.state = JobState::Paused;
                    job.error = Some("Memory Lane closed while the job ran.".into());
                })?;
            }
        }
        Ok(())
    }

    /// One round of work. `true` when there is more to do at once.
    fn tick(&mut self) -> io::Result<bool> {
        let mut memory = Memory::open(&self.file, GLOBAL)?;
        // Asked before each step, so that a pause waits for one run at most.
        if memory.db().paused() {
            self.say("");
            return Ok(false);
        }
        let projects = self.projects()?;
        if self.look_at.is_none_or(|at| Instant::now() >= at) {
            for (project, root) in &projects {
                memory.look_at(project.id);
                if let Err(e) = self.look(&mut memory, project, root) {
                    self.fail(Some(format!("{}: {e}", project.name)));
                }
                if !self.listen(Duration::ZERO) {
                    return Ok(false);
                }
            }
            self.look_at = Some(Instant::now() + LOOK);
        }
        let mut more = false;
        if let Some(embedder) = self.embedder.clone() {
            if std::mem::take(&mut self.fresh_embedder) {
                memory.drop_other_vectors(embedder.model())?;
            }
            let (done, waiting) = memory.embed_missing(embedder.as_ref(), 24)?;
            self.tell(|s| s.to_embed = waiting);
            if done > 0 && waiting > 0 {
                self.say(&format!("Learning meanings · {waiting} to go"));
            }
            // Nothing embedded with texts waiting: the model failed. Try later.
            more = waiting > 0 && done > 0;
        }
        for (project, root) in &projects {
            memory.look_at(project.id);
            if self.extract(&mut memory, project, root)? {
                return Ok(true);
            }
        }
        if !more {
            self.say("");
        }
        Ok(more)
    }

    /// Bring a project's documents and links in step with its folder, when that changed.
    fn look(&mut self, memory: &mut Memory, project: &Project, root: &Path) -> io::Result<()> {
        if !root.is_dir() {
            // Moved, or a drive that is not there: what is known is kept.
            return Ok(());
        }
        let settings = memory.settings();
        let all = files::list(root);
        let (documents, saved) = files::documents(root, &all, &settings);
        let head = git::head(root).unwrap_or_default();
        let mut hasher = DefaultHasher::new();
        (&all, saved, &head).hash(&mut hasher);
        let print = hasher.finish();
        let seen = self.seen.entry(project.id).or_default();
        if seen.print == Some(print) {
            return Ok(());
        }
        // The history is read again only when there is a new commit.
        if seen.dates.as_ref().is_none_or(|(at, _)| *at != head) {
            seen.dates = Some((head, git::document_dates(root)));
        }
        let none = HashMap::new();
        let dates = seen.dates.as_ref().map_or(&none, |(_, dates)| dates);
        let sections = files::read(root, &documents);
        memory.sync_docs(&sections, dates, &settings)?;
        memory.set_links("derived", &files::mention_links(&sections, &all))?;
        seen.print = Some(print);
        (self.wake)();
        Ok(())
    }

    /// Step the project's job that runs, or read one source in the background. `true` when
    /// a run was made or a job moved.
    fn extract(&mut self, memory: &mut Memory, project: &Project, root: &Path) -> io::Result<bool> {
        // The oldest job first: they are done in the order they were asked for.
        if let Some(job) = memory.jobs()?.into_iter().rev().find(|j| j.state.running()) {
            self.step(memory, project, root, job)?;
            (self.wake)();
            return Ok(true);
        }
        let settings = memory.settings();
        if !settings.extract || self.rest_until.is_some_and(|until| Instant::now() < until) {
            return Ok(false);
        }
        let mut pending: Vec<Pending> = memory
            .pending(&["turn", "doc"], None)?
            .into_iter()
            .filter(|p| p.source_kind != "doc" || !being_written(&root.join(&p.source_key)))
            // A source that failed again and again is left alone: each try costs.
            .filter(|p| {
                self.failed
                    .get(&(project.id, p.source_kind.clone(), p.source_key.clone()))
                    .is_none_or(|tries| *tries < TRIES)
            })
            .collect();
        let task = if pending.is_empty() && settings.tasks {
            self.done_task(memory, project)?
        } else {
            None
        };
        if let Some((task, _)) = &task {
            pending.push(task.clone());
        }
        let Some(batch) = first_batch(&pending) else {
            return Ok(false);
        };
        if let Some(why) = self.runner.not_ready(settings.agent, &settings.model) {
            // No run is logged for a run that could not start.
            self.fail(Some(why));
            self.rest_until = Some(Instant::now() + REST);
            return Ok(false);
        }
        let left = settings.budget - memory.spent_since(now() - 86_400)?;
        if left <= 0.0 {
            return Ok(false);
        }
        let source = (
            project.id,
            batch[0].source_kind.clone(),
            batch[0].source_key.clone(),
        );
        let order = Order {
            job: None,
            agent: settings.agent,
            model: &settings.model,
            budget: left.min(RUN_BUDGET),
            kinds: &[],
        };
        let run = self.read(memory, project, root, batch, &order)?;
        let mut error = run.error.clone();
        if error.is_none() {
            self.failed.remove(&source);
            if let Some((task, hash)) = &task {
                memory
                    .db()
                    .mark_learned(task.source_key.parse().unwrap_or(0), hash)?;
            }
        } else {
            let tries = self.failed.entry(source).or_default();
            *tries += 1;
            if *tries >= TRIES {
                error = error.map(|why| {
                    format!(
                        "{why} {} failed {TRIES} times and is left alone until Memory Lane \
                         starts again.",
                        run.source
                    )
                });
            }
            self.rest_until = Some(Instant::now() + REST);
        }
        let ok = error.is_none();
        self.fail(error);
        (self.wake)();
        Ok(ok)
    }

    /// The next task that is done and was not read, as one source, with the hash that says
    /// it was. A task that changed a moment ago is left for later.
    fn done_task(
        &self,
        memory: &Memory,
        project: &Project,
    ) -> io::Result<Option<(Pending, String)>> {
        let quiet = i64::try_from(QUIET.as_secs()).unwrap_or(0);
        Ok(memory
            .db()
            .tasks_to_learn(project.id, now() - quiet)?
            .into_iter()
            .map(|task| {
                let pending = Pending {
                    chunk: 0,
                    source_kind: "task".into(),
                    source_key: task.id.to_string(),
                    dated: task.dated,
                    heading: task.title,
                    line: 0,
                    text: task.text.chars().take(BATCH_CHARS).collect(),
                };
                (pending, task.hash)
            })
            .find(|(p, _)| {
                self.failed
                    .get(&(project.id, "task".into(), p.source_key.clone()))
                    .is_none_or(|tries| *tries < TRIES)
            }))
    }

    /// Move a job one step: one run of the extractor at most.
    fn step(
        &mut self,
        memory: &mut Memory,
        project: &Project,
        root: &Path,
        mut job: Job,
    ) -> io::Result<()> {
        if matches!(job.state, JobState::Queued | JobState::Indexing) {
            if job.mode == Mode::Everything {
                memory.forget_extraction(&job.files)?;
            }
            job.state = JobState::Extracting;
            return keep(memory, job);
        }
        // The next document that still has sections to read.
        let mut batch = Vec::new();
        while job.done < job.files.len() {
            let file = std::slice::from_ref(&job.files[job.done]);
            batch = memory.pending(&["doc"], Some(file))?;
            if !batch.is_empty() {
                break;
            }
            job.done += 1;
        }
        if job.done >= job.files.len() {
            job.state = JobState::Done;
        } else if job.sample.is_some_and(|n| !job.sampled && job.done >= n) {
            job.sampled = true;
            job.state = JobState::Sampled;
        } else if job.spent >= job.budget {
            job.state = JobState::OutOfBudget;
        } else if let Some(why) = self.runner.not_ready(job.agent, &job.model) {
            job.state = JobState::Paused;
            job.error = Some(why);
        }
        if job.state != JobState::Extracting {
            return keep(memory, job);
        }
        keep(memory, job.clone())?;
        let batch = first_batch(&batch).unwrap_or(&batch);
        let order = Order {
            job: Some(job.id),
            agent: job.agent,
            model: &job.model,
            budget: (job.budget - job.spent).min(RUN_BUDGET),
            kinds: &job.kinds,
        };
        let run = self.read(memory, project, root, batch, &order)?;
        job.written += run.written;
        job.closed += run.closed;
        job.refused += run.refused.len();
        job.spent += run.cost;
        if run.error.is_none() {
            job.error = None;
            let file = std::slice::from_ref(&job.files[job.done]);
            if memory.pending(&["doc"], Some(file))?.is_empty() {
                job.done += 1;
            }
        } else {
            // The job waits for the user: a run that fails again would only spend more.
            job.error = run.error;
            job.state = if job.spent >= job.budget {
                JobState::OutOfBudget
            } else {
                JobState::Paused
            };
        }
        keep(memory, job)
    }

    /// Run the extractor over `batch`, the sections of one source.
    fn read(
        &mut self,
        memory: &mut Memory,
        project: &Project,
        root: &Path,
        batch: &[Pending],
        order: &Order<'_>,
    ) -> io::Result<Run> {
        let first = &batch[0];
        let shown = match first.source_kind.as_str() {
            "turn" => "a turn of an agent".to_string(),
            "task" => format!("the task “{}”", first.heading),
            _ => first.source_key.clone(),
        };
        let id = memory.add_run(
            order.job,
            &Run {
                source: shown.clone(),
                source_kind: first.source_kind.clone(),
                source_key: first.source_key.clone(),
                dated: first.dated,
                kinds: order.kinds.to_vec(),
                sections: batch.len(),
                model: format!("{} · {}", order.agent.label(), order.model),
                open: true,
                ..Run::default()
            },
        )?;
        self.say(&format!("Reading {shown} · {}", project.name));
        let started = Instant::now();
        let task = Task {
            agent: order.agent,
            model: order.model.to_string(),
            prompt: prompt(batch, order.kinds, &project.name),
            budget: order.budget,
            run: id,
            folder: root.to_path_buf(),
            db: self.file.clone(),
        };
        let runner = Arc::clone(&self.runner);
        let outcome = runner.run(&task, &mut || {
            // The service goes on listening: the app may close, the user may cancel.
            if !self.listen(Duration::ZERO) {
                return Some("Memory Lane closed.".into());
            }
            let job = memory.job(order.job?).ok().flatten();
            job.is_none_or(|job| matches!(job.state, JobState::Cancelled | JobState::Undone))
                .then(|| "The job was cancelled.".into())
        });
        memory.change_run(id, |run| {
            run.open = false;
            run.seconds = started.elapsed().as_secs();
            match outcome {
                Ok(cost) => run.cost = cost,
                Err((cost, why)) => {
                    run.cost = cost;
                    run.error = Some(why);
                }
            }
            // A run that ended well without once calling a tool never reached them (or did
            // not do the work): its sections are not read.
            if run.error.is_none() && run.calls == 0 {
                run.error =
                    Some("The run used none of its tools, so nothing counts as read.".into());
            }
        })?;
        let run = memory
            .run(id)?
            .ok_or_else(|| io::Error::other("the project was removed while it was read"))?;
        if run.error.is_none() && first.source_kind != "task" {
            let chunks: Vec<i64> = batch.iter().map(|p| p.chunk).collect();
            memory.mark_extracted(&chunks)?;
            // A turn is read once. Its origin stays; its words are not kept.
            if first.source_kind == "turn" {
                memory.drop_source_key("turn", &first.source_key)?;
            }
        }
        Ok(run)
    }
}

/// Save a job, keeping what the user decided meanwhile: a pause or a cancel in the window is
/// written by the window.
fn keep(memory: &Memory, job: Job) -> io::Result<()> {
    memory.change_job(job.id, |latest| {
        let mut job = job;
        let ended = matches!(latest.state, JobState::Cancelled | JobState::Undone);
        if ended || (!latest.state.running() && job.state.running()) {
            job.state = latest.state;
        }
        // A larger spend the user allowed meanwhile is kept too.
        job.budget = job.budget.max(latest.budget);
        *latest = job;
    })
}

/// Whether a document was saved a moment ago.
fn being_written(path: &Path) -> bool {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|at| at.elapsed().ok())
        .is_some_and(|age| age < QUIET)
}

/// The sections of the first source in `pending`, as many as one run takes.
fn first_batch(pending: &[Pending]) -> Option<&[Pending]> {
    let first = pending.first()?;
    let mut chars = 0;
    let mut end = 0;
    for p in pending {
        if p.source_kind != first.source_kind || p.source_key != first.source_key {
            break;
        }
        chars += p.text.chars().count();
        if end > 0 && chars > BATCH_CHARS {
            break;
        }
        end += 1;
    }
    Some(&pending[..end])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extract::Outcome;
    use memory_core::memory::{Settings, WordHash};
    use memory_core::testing::{clear, db, open, scratch, write};
    use memory_core::tools::Ctx;
    use serde_json::json;

    /// A runner in an agent's place. It calls the tools as a run does unless it is
    /// `silent`, and answers with `outcome`.
    struct Fake {
        silent: bool,
        outcome: Outcome,
        ready: bool,
        /// Go on until it is stopped.
        hangs: bool,
    }

    impl Default for Fake {
        fn default() -> Self {
            Self {
                silent: false,
                outcome: Ok(0.01),
                ready: true,
                hangs: false,
            }
        }
    }

    impl Runner for Fake {
        fn not_ready(&self, _: Agent, _: &str) -> Option<String> {
            (!self.ready).then(|| "no agent was found".into())
        }

        fn run(&self, task: &Task, stop: &mut dyn FnMut() -> Option<String>) -> Outcome {
            assert!(task.budget > 0.0 && task.budget <= RUN_BUDGET);
            if self.hangs {
                loop {
                    if let Some(why) = stop() {
                        return Err((task.budget, why));
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
            if !self.silent {
                Ctx {
                    file: &task.db,
                    folder: &task.folder,
                    embedder: None,
                    agent: "test",
                    session: None,
                    run: Some(task.run),
                }
                .call("recall", &json!({"query": "anything"}))
                .unwrap()
                .unwrap();
            }
            self.outcome.clone()
        }
    }

    fn project(name: &str, docs: &[&str]) -> PathBuf {
        let root = scratch(name);
        for doc in docs {
            write(&root, doc, &format!("# {doc}\n\nThe words of {doc}.\n"));
        }
        Db::open(&db(&root)).unwrap().add_project(&root).unwrap();
        root
    }

    fn start(root: &Path, fake: Fake) -> Service {
        Service::start(&db(root), Arc::new(fake), || {}).unwrap()
    }

    fn wait_for(root: &Path, done: impl Fn(&Memory) -> bool) -> Memory {
        for _ in 0..800 {
            let memory = open(root).unwrap();
            if done(&memory) {
                return memory;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the service did not get there");
    }

    fn add_job(memory: &Memory, files: &[&str], sample: Option<usize>) -> i64 {
        memory
            .add_job(&Job {
                files: files.iter().map(|f| (*f).to_string()).collect(),
                sample,
                budget: 1.0,
                ..Job::default()
            })
            .unwrap()
    }

    fn state(memory: &Memory, id: i64) -> JobState {
        memory.job(id).unwrap().unwrap().state
    }

    #[test]
    fn documents_are_indexed_and_a_job_stops_at_its_sample_and_goes_on() {
        let root = project("job", &["docs/a.md", "docs/b.md", "docs/c.md"]);
        let service = start(&root, Fake::default());
        service.embedder(Some(Arc::new(WordHash)));
        let memory = wait_for(&root, |m| m.counts().is_ok_and(|c| c.vectors == 3));
        // Nothing is read until a job says so: the switch is off.
        assert!(memory.runs(10).unwrap().is_empty());
        let id = add_job(&memory, &["docs/a.md", "docs/b.md", "docs/c.md"], Some(2));
        service.poke();
        let memory = wait_for(&root, |m| state(m, id) == JobState::Sampled);
        let job = memory.job(id).unwrap().unwrap();
        assert_eq!((job.done, job.sampled), (2, true));
        assert!((job.spent - 0.02).abs() < 1e-9);
        assert_eq!(memory.runs(10).unwrap().len(), 2);
        // The user continues.
        memory
            .change_job(id, |job| job.state = JobState::Extracting)
            .unwrap();
        service.poke();
        let memory = wait_for(&root, |m| state(m, id) == JobState::Done);
        assert!(memory.pending(&["doc"], None).unwrap().is_empty());

        // A document that is saved again is read into the index by itself.
        write(&root, "docs/a.md", "# A\n\nCompletely new words here.\n");
        service.poke();
        wait_for(&root, |m| {
            m.pending(&["doc"], None)
                .is_ok_and(|p| p.iter().any(|p| p.text.contains("Completely")))
        });
        drop((service, memory));
        clear(&root);
    }

    #[test]
    fn a_run_that_fails_or_does_nothing_pauses_the_job_and_leaves_the_document_unread() {
        for (name, fake, why, spent) in [
            (
                "fails",
                Fake {
                    outcome: Err((0.02, "no credit".into())),
                    ..Fake::default()
                },
                "no credit",
                0.02,
            ),
            (
                "silent",
                Fake {
                    silent: true,
                    ..Fake::default()
                },
                "none of its tools",
                0.01,
            ),
            (
                "not-ready",
                Fake {
                    ready: false,
                    ..Fake::default()
                },
                "no agent was found",
                0.0,
            ),
        ] {
            let root = project(name, &["a.md"]);
            let service = start(&root, fake);
            let memory = wait_for(&root, |m| m.documents().is_ok_and(|d| d.len() == 1));
            let id = add_job(&memory, &["a.md"], None);
            service.poke();
            let memory = wait_for(&root, |m| state(m, id) == JobState::Paused);
            let job = memory.job(id).unwrap().unwrap();
            assert!(job.error.as_ref().unwrap().contains(why), "{:?}", job.error);
            assert_eq!(job.done, 0);
            // A failed run is still paid for; one that did not start is not even logged.
            assert!((job.spent - spent).abs() < 1e-9);
            assert_eq!(memory.runs(9).unwrap().is_empty(), name == "not-ready");
            assert_eq!(memory.pending(&["doc"], None).unwrap().len(), 1);
            drop((service, memory));
            clear(&root);
        }
    }

    #[test]
    fn nothing_is_done_while_it_is_paused() {
        let root = project("paused", &["a.md"]);
        let memory = open(&root).unwrap();
        memory.db().set_paused(true).unwrap();
        let service = start(&root, Fake::default());
        let id = add_job(&memory, &["a.md"], None);
        service.poke();
        std::thread::sleep(Duration::from_millis(300));
        assert!(memory.documents().unwrap().is_empty());
        assert_eq!(state(&memory, id), JobState::Queued);
        memory.db().set_paused(false).unwrap();
        service.poke();
        let memory = wait_for(&root, |m| state(m, id) == JobState::Done);
        assert_eq!(memory.documents().unwrap().len(), 1);
        drop((service, memory));
        clear(&root);
    }

    #[test]
    fn a_cancelled_job_and_a_closed_app_stop_the_run() {
        let hangs = || Fake {
            hangs: true,
            ..Fake::default()
        };
        let running = |m: &Memory| m.runs(1).is_ok_and(|r| r.iter().any(|r| r.open));
        let root = project("cancel", &["a.md"]);
        let service = start(&root, hangs());
        let memory = wait_for(&root, |m| m.documents().is_ok_and(|d| d.len() == 1));
        let id = add_job(&memory, &["a.md"], None);
        service.poke();
        let memory = wait_for(&root, running);
        memory
            .change_job(id, |job| job.state = JobState::Cancelled)
            .unwrap();
        let memory = wait_for(&root, |m| m.job(id).unwrap().unwrap().spent > 0.0);
        assert_eq!(state(&memory, id), JobState::Cancelled);
        assert!(
            memory.runs(1).unwrap()[0]
                .error
                .as_ref()
                .unwrap()
                .contains("cancelled")
        );

        let id = add_job(&memory, &["a.md"], None);
        service.poke();
        wait_for(&root, running);
        drop(service);
        let memory = open(&root).unwrap();
        assert!(!running(&memory), "it was written down before the app went");
        // It was charged its whole limit, so that is what the job waits for.
        assert_eq!(state(&memory, id), JobState::OutOfBudget);
        drop(memory);
        clear(&root);
    }

    #[test]
    fn the_background_extractor_keeps_to_the_days_limit_and_only_one_service_works() {
        let root = project("daily", &["a.md", "b.md", "c.md"]);
        let memory = open(&root).unwrap();
        memory
            .set_settings(&Settings {
                extract: true,
                budget: 0.02,
                ..Settings::default()
            })
            .unwrap();
        // They were not saved a moment ago.
        for doc in ["a.md", "b.md", "c.md"] {
            let old = std::time::SystemTime::now() - Duration::from_secs(3600);
            File::options()
                .write(true)
                .open(root.join(doc))
                .unwrap()
                .set_modified(old)
                .unwrap();
        }
        let first = start(&root, Fake::default());
        let memory = wait_for(&root, |m| m.runs(9).is_ok_and(|r| r.len() == 2));
        let second = start(&root, Fake::default());
        for _ in 0..200 {
            if !second.status().doing.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(second.status().doing.contains("Another Memory Lane"));
        first.poke();
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(
            memory.runs(9).unwrap().len(),
            2,
            "two runs used the day's limit"
        );
        assert_eq!(memory.pending(&["doc"], None).unwrap().len(), 1);
        drop((first, second, memory));
        clear(&root);
    }

    #[test]
    fn a_task_that_is_done_is_read_once_when_learning_is_on() {
        use memory_core::tasks::{Task as Work, YOU};
        let root = project("learn-tasks", &[]);
        let memory = open(&root).unwrap();
        let project = memory.project_id();
        let board = memory.db().board(project).unwrap();
        let mut ids = Vec::new();
        for (title, lane) in [("Page the lists", 4), ("Not yet", 0)] {
            let mut task = Work::new(project, title, YOU, &board.lanes[lane]);
            task.body = "At most 100 rows.".into();
            // Not a moment ago.
            task.updated_at -= 600_000;
            memory.db().add_task(&mut task).unwrap();
            ids.push(task.id);
        }
        let service = start(&root, Fake::default());
        std::thread::sleep(Duration::from_millis(300));
        assert!(memory.runs(9).unwrap().is_empty(), "learning is off");
        memory
            .set_settings(&Settings {
                extract: true,
                ..Settings::default()
            })
            .unwrap();
        service.poke();
        let read = |m: &Memory| m.runs(9).unwrap().iter().filter(|r| !r.open).count();
        let memory = wait_for(&root, |m| read(m) == 1);
        service.poke();
        std::thread::sleep(Duration::from_millis(500));
        let runs = memory.runs(9).unwrap();
        assert_eq!(runs.len(), 1, "it is read once, and the open one not");
        assert_eq!(runs[0].source_kind, "task");
        assert_eq!(runs[0].source_key, ids[0].to_string());
        assert!(runs[0].source.contains("Page the lists"));
        drop((service, memory));
        clear(&root);
    }
}
