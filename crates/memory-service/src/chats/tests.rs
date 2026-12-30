use super::*;
use memory_core::chats::{Choice, Reply};
use memory_core::tasks::Task;
use memory_core::testing::{clear, db as file, scratch};
use std::sync::Mutex;
use std::sync::mpsc::Receiver;

type Hear = Arc<dyn Fn(Heard) + Send + Sync>;

/// An agent that was started: what it is told, and how it speaks.
struct Stage {
    start: Start,
    ink: Receiver<String>,
    heard: Hear,
}

impl Stage {
    fn say(&self, line: &Value) {
        (self.heard)(Heard::Line(line.to_string()));
    }

    fn told(&self) -> Vec<Value> {
        self.ink
            .try_iter()
            .map(|line| serde_json::from_str(&line).unwrap())
            .filter(|line: &Value| line["request"]["subtype"] != "get_context_usage")
            .collect()
    }

    fn text(&self, text: &str) {
        self.say(&json!({"type": "assistant", "parent_tool_use_id": null,
            "message": {"content": [{"type": "text", "text": text}]}}));
    }

    fn write(&self, path: &Path) {
        std::fs::write(path, "x").unwrap();
        self.say(
            &json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [
            {"type": "tool_use", "id": "w", "name": "Write", "input": {"file_path": path}}]}}),
        );
        self.say(&json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": "w"}]}}));
    }

    fn ask(&self, id: &str, tool: &str, input: &Value) {
        self.say(
            &json!({"type": "control_request", "request_id": id, "request": {
            "subtype": "can_use_tool", "tool_name": tool, "input": input}}),
        );
    }

    fn done(&self) {
        self.say(&json!({"type": "result", "subtype": "success", "total_cost_usd": 0.25}));
    }
}

#[derive(Default)]
struct Stages(Mutex<Vec<Stage>>);

impl Agents for Stages {
    fn start(
        &self,
        agent: memory::Agent,
        start: &Start,
        heard: Hear,
    ) -> Result<(Box<dyn Agent>, Process), String> {
        let (pen, ink) = mpsc::channel();
        let boxed: Box<dyn Agent> = match agent {
            memory::Agent::ClaudeCode => Box::new(Claude::new(pen, &start.choice)),
            memory::Agent::Opencode => Box::new(Opencode::new(pen, start)),
        };
        self.0.lock().unwrap().push(Stage {
            start: start.clone(),
            ink,
            heard,
        });
        Ok((boxed, Process::none()))
    }

    fn terminal(&self, _: memory::Agent, _: &Path, _: &str) -> Result<(), String> {
        Ok(())
    }
}

struct Play {
    root: PathBuf,
    chats: Option<Chats>,
    stages: Arc<Stages>,
    news: Arc<Mutex<Vec<News>>>,
    db: Db,
    project: i64,
}

impl Play {
    fn new(name: &str) -> Self {
        let root = scratch(name);
        std::fs::create_dir_all(&root).unwrap();
        let db = Db::open(&file(&root)).unwrap();
        let project = db.add_project(&root).unwrap().id;
        let mut play = Self {
            root,
            chats: None,
            stages: Arc::default(),
            news: Arc::default(),
            db,
            project,
        };
        play.run();
        play
    }

    fn run(&mut self) {
        self.chats = None;
        let news = Arc::clone(&self.news);
        let agents: Arc<dyn Agents> = Arc::clone(&self.stages) as _;
        let chats = Chats::start(&file(&self.root), agents, move |n| {
            news.lock().unwrap().push(n);
        });
        self.chats = Some(chats.unwrap());
    }

    fn ask(&self, what: Do) -> Answer {
        self.chats.as_ref().unwrap().ask(what)
    }

    fn new_chat(&self, task: Option<i64>, agent: memory::Agent) -> i64 {
        let new = Do::New {
            project: self.project,
            task,
            agent: Some(agent),
            draft: String::new(),
        };
        self.ask(new).unwrap().as_i64().unwrap()
    }

    fn send(&self, chat: i64, text: &str) {
        let message = Message {
            text: text.into(),
            ..Message::default()
        };
        self.ask(Do::Send { chat, message }).unwrap();
    }

    /// Do something with the agent started last.
    fn stage<T>(&self, with: impl FnOnce(&Stage) -> T) -> T {
        with(self.stages.0.lock().unwrap().last().unwrap())
    }

    /// The chat and what was said, once all that the agents said was taken in.
    fn see(&self, chat: i64) -> (Chat, Vec<Item>) {
        self.ask(Do::Show { chat }).unwrap();
        // The news of a step come after its answer: another round makes sure of them.
        self.ask(Do::Show { chat }).unwrap();
        let news = self.news.lock().unwrap();
        let items = news.iter().rev().find_map(|n| match n {
            News::Happened(Happened::All { chat: c, items }) if *c == chat => Some(items.clone()),
            _ => None,
        });
        let found = news.iter().rev().find_map(|n| match n {
            News::Happened(Happened::Chats(all)) => all.iter().find(|c| c.id == chat).cloned(),
            _ => None,
        });
        (found.unwrap(), items.unwrap())
    }

    fn alerts(&self) -> Vec<String> {
        let news = self.news.lock().unwrap();
        news.iter()
            .filter_map(|n| match n {
                News::Alert(alert) => Some(alert.text.clone()),
                News::Happened(_) | News::Learn => None,
            })
            .collect()
    }

    fn end(mut self) {
        self.chats = None;
        let root = self.root.clone();
        drop(self);
        clear(&root);
    }
}

const CLAUDE: memory::Agent = memory::Agent::ClaudeCode;

#[test]
fn a_chat_works_on_its_task_and_keeps_it_up_to_date() {
    let play = Play::new("chats-task");
    let board = play.db.board(play.project).unwrap();
    let mut task = Task::new(play.project, "Paging", YOU, &board.lanes[0]);
    play.db.add_task(&mut task).unwrap();
    let memory = Memory::open(&file(&play.root), play.project).unwrap();
    let mut settings = memory.settings();
    settings.extract = true;
    memory.set_settings(&settings).unwrap();

    let chat = play.new_chat(Some(task.id), CLAUDE);
    play.send(chat, "Work on it");
    let told = play.stage(Stage::told);
    let text = told[0]["message"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains(&format!("task {}", task.id)) && text.contains("task_comment"));
    assert!(text.contains("move it to Review") && text.ends_with("Work on it"));
    let now = play.db.task(task.id).unwrap().unwrap();
    assert_eq!(board.lane(now.lane).unwrap().name, "In progress");

    play.stage(|s| {
        s.say(&json!({"type": "system", "subtype": "init", "session_id": "ses", "model": "m"}));
        s.text("I look.");
        s.write(&play.root.join("a.txt"));
        s.text("Paging works now.");
        s.done();
    });
    let (state, items) = play.see(chat);
    assert_eq!((state.status, state.cost), (Status::Idle, 0.25));
    assert_eq!(state.session.as_deref(), Some("ses"));
    assert!(state.unread && state.title == "Work on it");
    // What the user sees is what they wrote.
    assert!(matches!(&items[0], Item::User { text, .. } if text == "Work on it"));
    assert!(matches!(
        &items[2],
        Item::Tool {
            done: Some(true),
            ..
        }
    ));
    let now = play.db.task(task.id).unwrap().unwrap();
    assert_eq!(
        now.comments.len(),
        1,
        "a run that changed files is reported"
    );
    assert_eq!(now.comments[0].body, "Paging works now.");
    assert_eq!(now.comments[0].by, "claude-code");
    assert_eq!(play.alerts(), ["Paging works now."]);
    // The turn waits for the extractor, which this project has on.
    assert_eq!(memory.pending(&["turn"], None).unwrap().len(), 1);
    drop(memory);

    // The second message has no brief, and an agent that comments itself is not doubled.
    play.send(chat, "And the tests");
    let told = play.stage(Stage::told);
    assert_eq!(told[0]["message"]["content"][0]["text"], "And the tests");
    play.db
        .change_task(task.id, |t| {
            t.comment("claude-code", "Tests are written.", None);
        })
        .unwrap();
    play.stage(|s| {
        s.write(&play.root.join("b.txt"));
        s.text("Done.");
        s.done();
    });
    play.see(chat);
    assert_eq!(play.db.task(task.id).unwrap().unwrap().comments.len(), 2);

    // A question that is answered is no progress.
    play.send(chat, "What is paging?");
    play.stage(|s| {
        s.text("It is this.");
        s.done();
    });
    play.see(chat);
    assert_eq!(play.db.task(task.id).unwrap().unwrap().comments.len(), 2);

    // The comments of runs before do not stand for this one.
    std::thread::sleep(Duration::from_millis(5));
    play.send(chat, "One more");
    play.stage(|s| {
        s.write(&play.root.join("c.txt"));
        s.text("And that too.");
        s.done();
    });
    play.see(chat);
    let comments = play.db.task(task.id).unwrap().unwrap().comments;
    assert_eq!(comments.len(), 3);
    assert_eq!(comments[2].body, "And that too.");
    play.end();
}

#[test]
fn it_asks_the_user_and_remembers_always() {
    let play = Play::new("chats-ask");
    let chat = play.new_chat(None, CLAUDE);
    play.send(chat, "Go");
    play.stage(|s| {
        s.told();
        s.ask("ours", "mcp__memory-lane__recall", &json!({}));
        s.ask("a", "Bash", &json!({"command": "cargo test"}));
    });
    let (state, items) = play.see(chat);
    assert_eq!(state.status, Status::NeedsYou);
    assert_eq!(state.asks.as_deref(), Some("asks to use Bash: cargo test"));
    assert!(matches!(
        items.last(),
        Some(Item::Approve { open: true, .. })
    ));
    assert_eq!(play.alerts(), ["Claude Code asks to use Bash: cargo test"]);
    let told = play.stage(Stage::told);
    assert_eq!(told.len(), 1, "Memory Lane's own tools need no question");

    let answer = |ask: &str, decision| {
        play.ask(Do::Answer {
            chat,
            ask: ask.into(),
            decision,
        })
    };
    answer("a", Decision::Always).unwrap();
    assert!(answer("a", Decision::Allow).is_err(), "answered once");
    play.stage(|s| s.ask("b", "Bash", &json!({"command": "ls"})));
    let (state, _) = play.see(chat);
    assert_eq!(state.status, Status::Working);
    let told = play.stage(Stage::told);
    assert_eq!(told.len(), 2);
    assert_eq!(told[1]["response"]["response"]["behavior"], "allow");

    play.stage(|s| {
        s.ask(
            "q",
            "AskUserQuestion",
            &json!({"questions": [{"question": "Which?", "options": [{"label": "A"}]}]}),
        );
    });
    assert_eq!(play.see(chat).0.asks.as_deref(), Some("asks: Which?"));
    let reply = Reply {
        picked: vec!["A".into()],
        typed: String::new(),
    };
    answer("q", Decision::Answers(vec![reply])).unwrap();
    let told = play.stage(Stage::told);
    let answers = &told[0]["response"]["response"]["updatedInput"]["answers"];
    assert_eq!(answers["Which?"], "A");

    // A plan that is accepted ends plan mode.
    let choice = Choice {
        mode: Permit::Plan,
        ..Choice::default()
    };
    play.ask(Do::Choose { chat, choice }).unwrap();
    play.stage(|s| s.ask("p", "ExitPlanMode", &json!({"plan": "1. a"})));
    play.see(chat);
    answer("p", Decision::Allow).unwrap();
    assert_eq!(play.see(chat).0.choice.mode, Permit::Ask);
    play.end();
}

#[test]
fn messages_queue_and_wait_after_a_stop() {
    let play = Play::new("chats-queue");
    let chat = play.new_chat(None, CLAUDE);
    for text in ["one", "two", "three", "four"] {
        play.send(chat, text);
    }
    let (state, _) = play.see(chat);
    assert_eq!(state.waiting.len(), 3);
    // One goes into the turn that runs.
    let three = state.waiting[1].id;
    play.ask(Do::Now {
        chat,
        message: three,
    })
    .unwrap();
    assert_eq!(play.stage(Stage::told).len(), 2);
    // A turn that ends well sends the next, without telling of an end.
    play.stage(Stage::done);
    let (state, items) = play.see(chat);
    assert_eq!((state.waiting.len(), state.status), (1, Status::Working));
    assert!(matches!(items.last(), Some(Item::User { text, .. }) if text == "two"));
    assert!(play.alerts().is_empty());

    play.stage(|s| {
        s.told();
        s.ask("a", "Bash", &json!({"command": "ls"}));
    });
    play.see(chat);
    play.ask(Do::Stop { chat }).unwrap();
    let told = play.stage(Stage::told);
    assert_eq!(told[0]["response"]["response"]["behavior"], "deny");
    assert_eq!(told[1]["request"]["subtype"], "interrupt");
    play.stage(|s| s.say(&json!({"type": "result", "subtype": "error", "is_error": true})));
    let (state, items) = play.see(chat);
    assert!(state.held && state.status == Status::Idle);
    assert_eq!(
        items.last(),
        Some(&Item::Note {
            text: "Stopped.".into()
        })
    );
    // Let go, it goes on with the same agent.
    play.ask(Do::Next { chat }).unwrap();
    let (state, _) = play.see(chat);
    assert!(state.waiting.is_empty() && state.status == Status::Working);
    assert_eq!(play.stages.0.lock().unwrap().len(), 1);
    play.end();
}

#[test]
fn an_agent_that_does_not_stop_is_ended() {
    let play = Play::new("chats-stubborn");
    let chat = play.new_chat(None, CLAUDE);
    play.send(chat, "Go");
    play.stage(|s| s.say(&json!({"type": "system", "subtype": "init", "session_id": "ses"})));
    play.ask(Do::Stop { chat }).unwrap();
    assert_eq!(play.see(chat).0.status, Status::Working);
    std::thread::sleep(PATIENCE + Duration::from_millis(500));
    assert_eq!(play.see(chat).0.status, Status::Idle);
    // The last words of the one that was ended are not heard.
    play.stage(|s| s.text("late"));
    let (_, items) = play.see(chat);
    assert!(!items.iter().any(|i| matches!(i, Item::Text { .. })));
    // The next message goes on with the conversation.
    play.send(chat, "Again");
    let resumed = play.stage(|s| s.start.resume.clone());
    assert_eq!(resumed.as_deref(), Some("ses"));
    play.end();
}

#[test]
fn a_program_that_ends_says_why_and_another_mode_starts_anew() {
    let play = Play::new("chats-ends");
    let chat = play.new_chat(None, CLAUDE);
    play.send(chat, "Go");
    play.stage(|s| {
        (s.heard)(Heard::Error("not signed in".into()));
        (s.heard)(Heard::Ended);
    });
    let (state, items) = play.see(chat);
    assert_eq!(state.status, Status::Idle);
    assert_eq!(
        items.last(),
        Some(&Item::Note {
            text: "Claude Code ended: not signed in".into()
        })
    );
    play.send(chat, "Go");
    play.stage(Stage::done);
    play.see(chat);
    let choice = Choice {
        mode: Permit::Auto,
        ..Choice::default()
    };
    play.ask(Do::Choose {
        chat,
        choice: choice.clone(),
    })
    .unwrap();
    play.send(chat, "Go");
    assert_eq!(play.stages.0.lock().unwrap().len(), 3);
    assert_eq!(play.stage(|s| s.start.choice.clone()), choice);
    // The costs of all its agents add up.
    play.stage(Stage::done);
    assert_eq!(play.see(chat).0.cost, 0.5);
    play.end();
}

#[test]
fn chats_are_there_after_a_restart() {
    let mut play = Play::new("chats-restart");
    let chat = play.new_chat(None, CLAUDE);
    play.send(chat, "Go");
    play.stage(|s| {
        s.say(&json!({"type": "system", "subtype": "init", "session_id": "ses"}));
        s.say(
            &json!({"type": "stream_event", "parent_tool_use_id": null, "event":
            {"type": "content_block_delta", "delta": {"type": "text_delta", "text": "Half"}}}),
        );
    });
    play.see(chat);
    play.send(chat, "Later");
    let blank = play.new_chat(None, CLAUDE);
    play.run();
    let (state, items) = play.see(chat);
    assert_eq!(state.status, Status::Idle);
    assert!(state.held, "what was queued does not start by itself");
    assert!(items.contains(&Item::Text {
        text: "Half".into()
    }));
    assert!(matches!(items.last(), Some(Item::Note { text }) if text.contains("ended")));

    // One in which nothing was said is not kept in the history.
    play.ask(Do::Close { chat: blank }).unwrap();
    assert!(play.ask(Do::Show { chat: blank }).is_err());
    play.ask(Do::Close { chat }).unwrap();
    assert!(!play.see(chat).0.open);
    play.send(chat, "Go on");
    assert!(play.see(chat).0.open);
    play.end();
}

#[test]
fn opencode_asks_only_what_its_mode_leaves_to_ask() {
    let play = Play::new("chats-opencode");
    let chat = play.new_chat(None, memory::Agent::Opencode);
    let choice = Choice {
        mode: Permit::Edits,
        ..Choice::default()
    };
    play.ask(Do::Choose { chat, choice }).unwrap();
    play.send(chat, "Go");
    let permission = |id: u64, name: &str, kind: &str| {
        json!({"id": id, "method": "session/request_permission", "params": {
            "toolCall": {"name": name, "kind": kind, "rawInput": {"path": "a"}},
            "options": [{"optionId": "once", "kind": "allow_once"}]}})
    };
    play.stage(|s| {
        s.say(&json!({"id": 1, "result": {}}));
        s.say(&json!({"id": 2, "result": {"sessionId": "ses"}}));
        s.say(&permission(10, "write", "edit"));
        s.say(&permission(11, "memory-lane_task_list", "other"));
        s.say(&permission(12, "shell", "execute"));
    });
    let (state, items) = play.see(chat);
    assert_eq!(state.status, Status::NeedsYou);
    let asked = items.iter().filter(|i| matches!(i, Item::Approve { .. }));
    assert_eq!(asked.count(), 1);
    // It takes one prompt at a time.
    play.send(chat, "More");
    let message = play.see(chat).0.waiting[0].id;
    assert!(play.ask(Do::Now { chat, message }).is_err());
    play.end();
}

#[test]
fn a_chat_needs_a_folder_that_is_there() {
    let play = Play::new("chats-folder");
    let new = |project| Do::New {
        project,
        task: None,
        agent: None,
        draft: String::new(),
    };
    let global = play.ask(new(memory_core::projects::GLOBAL)).unwrap_err();
    assert!(global.contains("folder"), "{global}");
    assert!(play.ask(new(99)).is_err());
    play.end();
}

/// A real program behind the pipes: what it is sent comes back, and it ends with the chat.
#[test]
fn a_process_is_spoken_to_and_ended() {
    let (tx, rx) = mpsc::channel();
    let heard: Hear = Arc::new(move |heard| {
        let _ = tx.send(match heard {
            Heard::Line(line) => Some(line),
            Heard::Error(_) => return,
            Heard::Ended => None,
        });
    });
    let command = if cfg!(windows) {
        let mut command = std::process::Command::new("cmd");
        command.args([
            "/c",
            "set /p x= & call echo %^x% & ping -n 60 127.0.0.1 >nul",
        ]);
        command
    } else {
        let mut command = std::process::Command::new("sh");
        command.args(["-c", "read x; echo $x; sleep 60"]);
        command
    };
    let began = Instant::now();
    let (process, pen) = Process::spawn(command, heard).unwrap();
    pen.send("hello".into()).unwrap();
    let line = rx.recv_timeout(Duration::from_secs(20)).unwrap();
    assert_eq!(line.unwrap().trim(), "hello");
    drop(process);
    assert_eq!(rx.recv_timeout(Duration::from_secs(20)).unwrap(), None);
    assert!(began.elapsed() < Duration::from_secs(40));
}
