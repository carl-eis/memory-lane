//! The chats' panel, with a daemon that only notes what it is asked.

use memory_client::{Ask, View};
use memory_core::chats::{
    Attached, Chat, Decision, Do, Happened, Item, Message, Permit, Question, Status,
};
use memory_core::memory::{Agent, now};

use super::*;
use crate::link::NEW;

fn project(root: &Path, file: &Path) -> i64 {
    let db = Db::open(file).unwrap();
    db.find_project(root).unwrap().unwrap().id
}

fn chat(id: i64, project: i64, title: &str) -> Chat {
    Chat {
        id,
        project,
        title: title.into(),
        open: true,
        status: Status::Idle,
        prompts: 1,
        session: Some("ses".into()),
        updated: now(),
        ..Chat::default()
    }
}

fn tell(ui: &mut Harness<'_, App>, happened: Happened) {
    ui.state().link.tell(happened);
    settle(ui);
}

/// What the chats were asked for, without what comes by itself.
fn asked(ui: &Harness<'_, App>) -> Vec<Do> {
    let all = ui.state().link.asked();
    all.into_iter()
        .filter_map(|ask| match ask {
            Ask::Chat { what } => Some(what),
            _ => None,
        })
        .filter(|what| !matches!(what, Do::Seen { .. } | Do::Show { .. } | Do::Draft { .. }))
        .collect()
}

/// A window with a daemon and the panel open.
fn open(file: &Path) -> Harness<'static, App> {
    let mut ui = harness(file);
    ui.state().link.put(Doing::default());
    settle(&mut ui);
    click(&mut ui, "Chat");
    ui
}

fn tool(id: &str, name: &str, detail: &str, done: Option<bool>) -> Item {
    Item::Tool {
        id: id.into(),
        name: name.into(),
        detail: detail.into(),
        done,
    }
}

#[test]
fn a_conversation_is_shown_and_answered() {
    let (root, file) = filled("ui-chat");
    let id = project(&root, &file);
    let mut ui = open(&file);
    shot(&mut ui, "chat-none");
    let mut it = Chat {
        status: Status::NeedsYou,
        asks: Some("asks to use Bash: cargo test".into()),
        since: Some(now() - 75),
        tokens: 64_000,
        window: 200_000,
        cost: 0.42,
        ..chat(1, id, "Make the paging configurable")
    };
    tell(
        &mut ui,
        Happened::Chats(vec![it.clone(), chat(2, id, "Release notes")]),
    );
    let question = Question {
        header: "Limit".into(),
        text: "How many rows at most?".into(),
        options: vec![
            ("100".into(), "As it is now".into()),
            ("250".into(), String::new()),
        ],
        multi: false,
    };
    let items = vec![
        Item::User {
            text: "Make the page size a setting. Keep the limit.".into(),
            with: vec![Attached {
                label: "memory 2 · List endpoints return…".into(),
                text: "memory 2 (rule): List endpoints return at most 100 rows.".into(),
            }],
            images: Vec::new(),
        },
        Item::Text {
            text: "I look at how it is **now**.".into(),
        },
        tool("a", "mcp__memory-lane__recall", "paging", Some(true)),
        tool("b", "Read", "src/paging.rs", Some(true)),
        tool("c", "Edit", "src/paging.rs", Some(false)),
        Item::Text {
            text: "It is in `src/paging.rs`:\n\n1. `page()` has it fixed\n2. nothing reads a \
                   setting"
                .into(),
        },
        Item::Questions {
            ask: "q".into(),
            questions: vec![question],
            open: true,
            answers: None,
        },
        Item::Approve {
            ask: "p".into(),
            tool: "Bash".into(),
            detail: "cargo test -p harbour".into(),
            plan: false,
            open: true,
            allowed: None,
        },
    ];
    tell(&mut ui, Happened::All { chat: 1, items });
    shot(&mut ui, "chat");
    ui.get_by_label("Claude Code wants to use Bash");
    ui.get_by_label("cargo test -p harbour");
    click(&mut ui, "3 tools");
    ui.get_by_label("memory-lane · recall");
    click(&mut ui, "3 tools");

    assert!(
        {
            use egui_kittest::kittest::NodeT;
            ui.get_by_label("Send answer")
                .accesskit_node()
                .is_disabled()
        },
        "nothing is chosen yet"
    );
    click(&mut ui, "Choose 250");
    click(&mut ui, "Send answer");
    click(&mut ui, "Allow once");
    let answers: Vec<(String, Decision)> = asked(&ui)
        .into_iter()
        .map(|what| match what {
            Do::Answer { ask, decision, .. } => (ask, decision),
            other => panic!("{other:?}"),
        })
        .collect();
    assert!(matches!(&answers[0], (q, Decision::Answers(a)) if q == "q" && a[0].picked == ["250"]));
    assert_eq!(answers[1], ("p".into(), Decision::Allow));

    // While it works a message is queued, and Esc stops the turn.
    it.status = Status::Working;
    it.asks = None;
    it.waiting = vec![Message {
        id: 9,
        text: "Then write the notes".into(),
        ..Message::default()
    }];
    tell(&mut ui, Happened::Chats(vec![it.clone()]));
    ui.get_by_label("Queued · 1 message · sent when Claude Code is done");
    write_in(&mut ui, "Message", "And a test");
    shot(&mut ui, "chat-queue");
    ui.key_press(egui::Key::Enter);
    settle(&mut ui);
    let sent = asked(&ui);
    assert!(matches!(&sent[..], [Do::Send { chat: 1, message }] if message.text == "And a test"));
    // The box is empty again, so what waits can be taken back into it.
    ui.get_by_role_and_label(egui::accesskit::Role::Button, "Edit")
        .click();
    settle(&mut ui);
    assert_eq!(
        asked(&ui),
        [Do::Unqueue {
            chat: 1,
            message: 9
        }]
    );
    ui.key_press(egui::Key::Escape);
    settle(&mut ui);
    assert_eq!(asked(&ui), [Do::Stop { chat: 1 }]);
    drop(ui);
    clear(root.parent().unwrap());
}

#[test]
fn a_task_is_worked_on_in_a_chat() {
    let (root, file) = filled("ui-chat-task");
    let id = project(&root, &file);
    let task = with_tasks(&root, &file);
    let mut ui = harness(&file);
    ui.state().link.put(Doing::default());
    ui.state_mut().chats.open = true;
    let ctx = ui.ctx.clone();
    ui.state_mut().view(View::Tasks, &ctx);
    settle(&mut ui);
    let title = Db::open(&file).unwrap().task(task).unwrap().unwrap().title;
    ui.state_mut().run(crate::app::Action::OpenTask(task), &ctx);
    settle(&mut ui);
    shot(&mut ui, "task-work");
    click(&mut ui, "Work on this");
    let new = asked(&ui);
    let [
        Do::New {
            project,
            task: of,
            draft,
            ..
        },
    ] = &new[..]
    else {
        panic!("{new:?}");
    };
    assert_eq!((*project, *of), (id, Some(task)));
    assert!(draft.contains(&title));
    // The daemon has it now: the words wait in the box, for the user to send or change.
    let blank = Chat {
        task: Some(task),
        draft: draft.clone(),
        status: Status::New,
        prompts: 0,
        session: None,
        ..chat(NEW, id, "")
    };
    tell(&mut ui, Happened::Chats(vec![blank]));
    tell(
        &mut ui,
        Happened::All {
            chat: NEW,
            items: Vec::new(),
        },
    );
    ui.get_by_label("WHO SHOULD WORK ON THIS?");
    shot(&mut ui, "chat-new");
    click(&mut ui, "opencode");
    assert_eq!(
        asked(&ui),
        [Do::Agent {
            chat: NEW,
            agent: Agent::Opencode
        }]
    );
    click(&mut ui, "Ask first ▾");
    shot(&mut ui, "chat-modes");
    ui.get_by_role_and_label(egui::accesskit::Role::Button, "Plan only")
        .click();
    settle(&mut ui);
    let choose = asked(&ui);
    assert!(
        matches!(&choose[..], [Do::Choose { choice, .. }] if choice.mode == Permit::Plan),
        "{choose:?}"
    );
    click(&mut ui, "Send");
    let sent = asked(&ui);
    assert!(matches!(&sent[..], [Do::Send { message, .. }] if message.text.contains(&title)));

    // The task knows of its chat.
    ui.state_mut().run(crate::app::Action::OpenTask(task), &ctx);
    settle(&mut ui);
    ui.get_by_label("Show the chat");
    // It goes with the next message of any chat.
    click(&mut ui, "Add to the chat");
    ui.get_by_label_contains(&format!("task {task} ·"));
    drop(ui);
    clear(root.parent().unwrap());
}

#[test]
fn chats_are_listed_found_and_come_to_the_eye() {
    let (root, file) = filled("ui-chat-list");
    let id = project(&root, &file);
    let mut ui = open(&file);
    let needs = Chat {
        status: Status::NeedsYou,
        asks: Some("has a plan to look at".into()),
        ..chat(2, id, "Move the storage")
    };
    let old = Chat {
        open: false,
        ..chat(3, id, "Rename the client")
    };
    tell(
        &mut ui,
        Happened::Chats(vec![chat(1, id, "Notes"), old.clone()]),
    );
    tell(
        &mut ui,
        Happened::Chats(vec![chat(1, id, "Notes"), needs, old]),
    );
    ui.get_by_label("Chat · 1 needs you");
    ui.get_by_label("Move the storage has a plan to look at");
    shot(&mut ui, "chat-alert");
    click(&mut ui, "Show it");
    assert_eq!(ui.state().chats.chat().unwrap().id, 2);
    ui.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Num1);
    settle(&mut ui);
    assert_eq!(ui.state().chats.chat().unwrap().id, 1);
    click(&mut ui, "All chats");
    shot(&mut ui, "chat-list");
    click(&mut ui, "Chat Rename the client");
    assert_eq!(ui.state().chats.chat().unwrap().id, 3);
    drop(ui);
    clear(root.parent().unwrap());
}
