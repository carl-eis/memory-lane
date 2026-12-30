//! Try the real extractor on a folder's documents, in a database of its own, and print what
//! it wrote. It runs the agent for real, which may cost money: at most the limit given.
//!
//! ```text
//! cargo run -p memory-service --example extract -- FOLDER claude-code haiku 0.10
//! ```

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use memory_core::memory::{Agent, Job, JobState, now};
use memory_core::{Db, Memory};
use memory_service::extract::Programs;
use memory_service::service::Service;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [folder, agent, model, budget] = args.as_slice() else {
        return Err("give FOLDER AGENT MODEL USD".into());
    };
    let folder = PathBuf::from(folder);
    let data = std::env::temp_dir().join(format!("memory-lane-try-{}", std::process::id()));
    let file = data.join("memory.db");
    let project = Db::open(&file)?.add_project(&folder)?;
    let mut memory = Memory::open(&file, project.id)?;
    let root = project.root.ok_or("the project has no folder")?;
    memory_service::index(&mut memory, &root)?;
    let agent = if agent == "opencode" {
        Agent::Opencode
    } else {
        Agent::ClaudeCode
    };
    let files: Vec<String> = memory.documents()?.into_iter().map(|d| d.0).collect();
    // An example is built beside `target/debug`, not in it.
    let mut programs = Programs::find();
    if let Some(mlane) = std::env::var_os("MLANE") {
        programs.mlane = Some(mlane.into());
    }
    println!("{programs:#?}");
    let service = Service::start(&file, Arc::new(programs), || {})?;
    let id = memory.add_job(&Job {
        created: now(),
        files,
        agent,
        model: model.clone(),
        budget: budget.parse()?,
        ..Job::default()
    })?;
    service.poke();
    let job = loop {
        std::thread::sleep(Duration::from_millis(200));
        let job = memory.job(id)?.ok_or("the job is gone")?;
        if !job.state.running() {
            break job;
        }
    };
    drop(service);
    println!(
        "{:?}: {} documents, ${:.4} {:?}",
        job.state, job.done, job.spent, job.error
    );
    for run in memory.runs(20)? {
        println!(
            "run {} {}: {} calls, {} written, {} closed, {}s, refused {:?}, error {:?}",
            run.id,
            run.source,
            run.calls,
            run.written,
            run.closed,
            run.seconds,
            run.refused,
            run.error
        );
    }
    for record in memory.records()? {
        println!(
            "- {:?} [{:?}] {} (why: {}) about {:?} from {:?}",
            record.kind,
            record.state,
            record.text,
            record.why,
            record.about.iter().map(|t| t.text()).collect::<Vec<_>>(),
            record.sources
        );
    }
    drop(memory);
    std::fs::remove_dir_all(data)?;
    if job.state == JobState::Done {
        Ok(())
    } else {
        Err("the job did not finish".into())
    }
}
