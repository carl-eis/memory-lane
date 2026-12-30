//! The window, driven without one: widgets are found by their label and clicked.

mod chats;

use std::path::{Path, PathBuf};

use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use memory_client::{Model, State as Doing};
use memory_core::memory::State;
use memory_core::tasks::today;
use memory_core::testing::{clear, db, scratch, write};
use memory_core::tools::Ctx;
use memory_core::{Db, GLOBAL, Memory};
use serde_json::json;

use crate::app::{App, Page, Scope};
use crate::link::Link;
use crate::theme;

/// A project folder with two documents and some memories, as an agent would leave them.
fn filled(name: &str) -> (PathBuf, PathBuf) {
    let root = scratch(name).join("harbour");
    write(
        &root,
        "docs/api.md",
        "# API\n\n## Paging\n\nLists hold 100 rows.\n",
    );
    write(&root, "src/paging.rs", "fn page() {}\n");
    let file = db(&root);
    Db::open(&file).unwrap().add_project(&root).unwrap();
    let tell = |tool: &str, args: serde_json::Value| {
        Ctx {
            file: &file,
            folder: &root,
            embedder: None,
            agent: "claude-code",
            session: Some("s1"),
            run: None,
        }
        .call(tool, &args)
        .unwrap()
        .unwrap()
    };
    let old = tell(
        "remember",
        json!({"kind": "rule", "text": "List endpoints return at most 500 rows.",
            "about": ["file:src/paging.rs", "concept:api"]}),
    )["written"]
        .clone();
    tell(
        "supersede",
        json!({"old": old, "kind": "rule", "text": "List endpoints return at most 100 rows.",
            "why": "The mobile client ran out of memory with 500."}),
    );
    tell(
        "remember",
        json!({"kind": "decision", "text": "Storage is SQLite, not Postgres.",
            "why": "It must work offline.", "about": ["concept:storage"]}),
    );
    tell(
        "remember",
        json!({"kind": "preference", "text": "Commit messages are short.", "scope": "global"}),
    );
    (root, file)
}

fn harness(file: &Path) -> Harness<'static, App> {
    let file = file.to_path_buf();
    let mut first = true;
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1280.0, 800.0))
        .with_max_steps(64)
        .build_ui_state(
            move |ui, app: &mut App| {
                if std::mem::take(&mut first) {
                    theme::install(ui.ctx());
                    return;
                }
                app.draw(ui);
            },
            App::new(&file, Link::none(&file)).unwrap(),
        );
    settle(&mut harness);
    harness
}

/// The window asks to be drawn again each second, so it never comes to rest.
fn settle(harness: &mut Harness<'_, App>) {
    harness.run_steps(4);
}

fn click(harness: &mut Harness<'_, App>, label: &str) {
    harness.get_by_label(label).click();
    settle(harness);
}

/// Type at the end of a field.
fn write_in(harness: &mut Harness<'_, App>, label: &str, text: &str) {
    harness.get_by_label(label).focus();
    settle(harness);
    harness.get_by_label(label).type_text(text);
    settle(harness);
}

/// Keep a picture when `MEMORY_LANE_SHOTS` names a folder, to look at.
fn shot(harness: &mut Harness<'_, App>, name: &str) {
    if let Some(folder) = std::env::var_os("MEMORY_LANE_SHOTS") {
        let image = harness.render().unwrap();
        image
            .save(Path::new(&folder).join(format!("{name}.png")))
            .unwrap();
    }
}

#[test]
fn a_memory_is_found_read_pinned_and_edited() {
    let (root, file) = filled("ui-memories");
    let mut ui = harness(&file);
    assert_eq!(ui.state().shown.len(), 3, "the replaced one is hidden");
    shot(&mut ui, "all");

    let id = Db::open(&file)
        .unwrap()
        .find_project(&root)
        .unwrap()
        .unwrap()
        .id;
    ui.get_by_label("harbour 2").click();
    settle(&mut ui);
    assert_eq!(ui.state().scope, Scope::Project(id));
    assert_eq!(ui.state().shown.len(), 2);

    // Its row: the words themselves are a label in it.
    ui.get_by_role_and_label(
        egui::accesskit::Role::Button,
        "List endpoints return at most 100 rows.",
    )
    .click();
    settle(&mut ui);
    ui.get_by_label("Why: The mobile client ran out of memory with 500.");
    ui.get_by_label("Replaces");
    click(&mut ui, "Pin");
    shot(&mut ui, "detail");
    let memory = Memory::open(&file, id).unwrap();
    let selected = ui.state().selected.unwrap();
    assert!(memory.record(selected).unwrap().unwrap().pinned);

    click(&mut ui, "Edit");
    write_in(&mut ui, "Why", " Seen in May.");
    click(&mut ui, "Save");
    let record = memory.record(selected).unwrap().unwrap();
    assert!(record.why.contains("Seen in May.") && record.edited);
    assert_eq!(record.about.len(), 2, "its links are kept");

    click(&mut ui, "Dismiss");
    assert_eq!(
        memory.record(selected).unwrap().unwrap().state,
        State::Dismissed
    );
    assert_eq!(ui.state().shown.len(), 1);

    // What another program writes shows up by itself.
    Memory::open(&file, GLOBAL)
        .unwrap()
        .move_to(ui.state().shown[0].id, GLOBAL)
        .unwrap();
    settle(&mut ui);
    assert!(ui.state().shown.is_empty());
    drop((ui, memory));
    clear(root.parent().unwrap());
}

#[test]
fn a_memory_is_written_by_hand_and_refused_when_it_says_nothing() {
    let (root, file) = filled("ui-new");
    let mut ui = harness(&file);
    ui.get_by_label("harbour 2").click();
    settle(&mut ui);
    click(&mut ui, "New");
    write_in(&mut ui, "What to remember", "short");
    click(&mut ui, "Save");
    assert!(ui.state().said.as_ref().unwrap().1, "an error is shown");
    write_in(&mut ui, "What to remember", " no more: this says something");
    write_in(&mut ui, "About", "file:src/none.rs");
    click(&mut ui, "Save");
    let said = &ui.state().said.as_ref().unwrap().0;
    assert!(said.contains("not found"), "{said} {:?}", ui.state().draft);
    assert!(ui.state().draft.is_some(), "what was typed is not lost");
    shot(&mut ui, "new");
    drop(ui);
    clear(root.parent().unwrap());
}

#[test]
fn the_other_pages_show_the_project() {
    let (root, file) = filled("ui-pages");
    let mut ui = harness(&file);
    ui.get_by_label("harbour 2").click();
    settle(&mut ui);
    let project = Db::open(&file).unwrap().find_project(&root).unwrap();
    let mut memory = Memory::open(&file, project.unwrap().id).unwrap();
    memory_service::index(&mut memory, &root).unwrap();
    drop(memory);
    settle(&mut ui);
    ui.state_mut().search = "rows".into();
    ui.state_mut().find().unwrap();
    settle(&mut ui);
    assert!(
        !ui.state().passages.is_empty(),
        "{:?} {:?}",
        ui.state().data.documents,
        ui.state().data.projects
    );
    ui.get_by_label("In the documents");
    shot(&mut ui, "search");

    click(&mut ui, "Activity");
    click(&mut ui, "Read documents with an agent…");
    ui.get_by_label("Nothing is read while the background service is not running.");
    shot(&mut ui, "activity");

    click(&mut ui, "Settings");
    assert_eq!(ui.state().page, Page::Settings);
    click(
        &mut ui,
        "Index the project's Markdown, so that searches find it",
    );
    click(&mut ui, "Save settings");
    shot(&mut ui, "settings");
    let id = Db::open(&file)
        .unwrap()
        .find_project(&root)
        .unwrap()
        .unwrap()
        .id;
    assert!(!Memory::open(&file, id).unwrap().settings().documents);
    drop(ui);
    clear(root.parent().unwrap());
}

/// Tasks as an agent and a user would leave them. Returns the id of the fullest one.
fn with_tasks(root: &Path, file: &Path) -> i64 {
    let tell = |tool: &str, args: serde_json::Value| {
        Ctx {
            file,
            folder: root,
            embedder: None,
            agent: "claude-code",
            session: Some("s1"),
            run: None,
        }
        .call(tool, &args)
        .unwrap()
        .unwrap()
    };
    let soon = today().tomorrow().unwrap().to_string();
    let id = tell(
        "task_create",
        json!({"title": "Page every list endpoint", "lane": "In progress",
            "labels": ["feature", "api"], "priority": "high", "due": soon,
            "description": "Lists return **everything** today.\n\n- cursor, not offset\n- 100 rows at most",
            "steps": ["Orders", "Customers", "Say so in the docs"],
            "about": ["file:src/paging.rs", "concept:api"], "memories": [2]}),
    )["id"]
        .as_i64()
        .unwrap();
    tell(
        "task_comment",
        json!({"task": id, "body": "Orders are done. Customers need an index on `created`."}),
    );
    let first = tell("task_read", json!({"task": id}))["steps"][0]["id"].clone();
    tell(
        "task_update",
        json!({"task": id, "tick": [first], "branch": "paging"}),
    );
    for args in [
        json!({"title": "The map flickers when it is zoomed out", "labels": ["bug"],
            "priority": "urgent", "due": "2026-01-05", "lane": "To do"}),
        json!({"title": "Decide where backups go", "labels": ["idea"]}),
        json!({"title": "Write the release notes", "lane": "Done"}),
        json!({"title": "Renew the domain", "scope": "global", "priority": "medium"}),
    ] {
        tell("task_create", args);
    }
    id
}

fn picture(file: &Path) {
    image::RgbaImage::from_fn(320, 200, |x, y| {
        image::Rgba([(x / 2) as u8, 90, y as u8 + 40, 255])
    })
    .save(file)
    .unwrap();
}

/// A button by its name: the words on it may be a label of their own too.
fn press(ui: &mut Harness<'_, App>, name: &str) {
    ui.get_by_role_and_label(egui::accesskit::Role::Button, name)
        .click();
    settle(ui);
}

#[test]
fn the_board_shows_moves_and_changes_tasks() {
    let (root, file) = filled("ui-board");
    let id = with_tasks(&root, &file);
    let db = Db::open(&file).unwrap();
    let task = || db.task(id).unwrap().unwrap();
    let mut ui = harness(&file);
    click(&mut ui, "Tasks");
    shot(&mut ui, "board-all");
    assert!(
        ui.query_by_label("Write the release notes").is_none(),
        "what is done is not on the board of all"
    );
    press(&mut ui, "harbour 3");
    ui.get_by_role_and_label(egui::accesskit::Role::Button, "Write the release notes");
    press(&mut ui, "Decide where backups go");
    assert!(ui.state().board.open.is_some());
    press(&mut ui, "✕");
    assert!(ui.state().board.open.is_none());
    shot(&mut ui, "board");

    // Dragged to another lane, and back with Undo.
    let from = ui
        .get_by_role_and_label(egui::accesskit::Role::Button, "Page every list endpoint")
        .rect()
        .center();
    let to = ui.get_by_label("Review").rect().center() + egui::vec2(0.0, 60.0);
    ui.drag_at(from);
    settle(&mut ui);
    ui.hover_at(from + egui::vec2(30.0, 10.0));
    settle(&mut ui);
    ui.hover_at(to);
    settle(&mut ui);
    shot(&mut ui, "board-drag");
    ui.drop_at(to);
    settle(&mut ui);
    let board = db.board(task().project).unwrap();
    assert_eq!(board.lane_of(&task()).unwrap().name, "Review");
    press(&mut ui, "Undo");
    assert_eq!(board.lane_of(&task()).unwrap().name, "In progress");

    // A new task from a lane's foot.
    press(&mut ui, "+ New task");
    let field = |ui: &Harness<'_, App>| ui.state().board.tasks.len();
    let before = field(&ui);
    ui.event(egui::Event::Text("Try the new board".into()));
    settle(&mut ui);
    ui.key_press(egui::Key::Enter);
    settle(&mut ui);
    assert_eq!(field(&ui), before + 1);
    ui.get_by_role_and_label(egui::accesskit::Role::Button, "Try the new board");

    // A filter hides the others.
    press(&mut ui, "bug");
    assert!(ui.query_by_label("Try the new board").is_none());
    press(&mut ui, "bug");
    drop((ui, db));
    clear(root.parent().unwrap());
}

#[test]
fn a_tasks_window_shows_and_changes_all_of_it() {
    let (root, file) = filled("ui-task");
    let id = with_tasks(&root, &file);
    let db = Db::open(&file).unwrap();
    let task = || db.task(id).unwrap().unwrap();
    let mut ui = harness(&file);
    press(&mut ui, "harbour 2");
    click(&mut ui, "Tasks");
    press(&mut ui, "Page every list endpoint");
    assert_eq!(ui.state().board.open, Some(id));

    let png = root.join("shot.png");
    picture(&png);
    let ctx = ui.ctx.clone();
    ui.state()
        .board
        .take_files(&ctx, id, false, vec![png, root.join("src/paging.rs")]);
    for _ in 0..100 {
        settle(&mut ui);
        if !task().images.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(task().images.len(), 1, "a file that is no image is refused");
    std::thread::sleep(std::time::Duration::from_millis(300));
    settle(&mut ui);
    shot(&mut ui, "task");

    ui.get_by_role_and_label(egui::accesskit::Role::CheckBox, "Customers")
        .click();
    settle(&mut ui);
    assert_eq!(task().steps_done(), 2);

    press(&mut ui, "Edit");
    press(&mut ui, "Save");
    let events = task().events.len();
    press(&mut ui, "High ▾");
    press(&mut ui, "Low");
    press(&mut ui, "Tomorrow ▾");
    shot(&mut ui, "task-day");
    press(&mut ui, "Today");
    assert_eq!(task().due, Some(today()));
    assert_eq!(task().events.len(), events + 2, "each change is told once");

    // The memory it came with, and there the way back.
    ui.get_by_label("List endpoints return at most 100 rows.")
        .click();
    settle(&mut ui);
    assert_eq!(ui.state().page, Page::Memories);
    shot(&mut ui, "memory-of-task");
    ui.get_by_label(&format!("Task {id} · Page every list endpoint"))
        .click();
    settle(&mut ui);
    assert_eq!(ui.state().board.open, Some(id));
    assert_eq!(ui.state().page, Page::Tasks);

    // A picture, large.
    press(&mut ui, "shot.png");
    std::thread::sleep(std::time::Duration::from_millis(300));
    settle(&mut ui);
    shot(&mut ui, "task-picture");
    ui.key_press(egui::Key::Escape);
    settle(&mut ui);

    assert_eq!(
        ui.state().board.open,
        Some(id),
        "only the picture is closed"
    );

    // Deleting asks once more, and takes its images along.
    let folder = db.task_images(id);
    assert!(folder.is_dir());
    press(&mut ui, "Delete");
    press(&mut ui, "Delete for good");
    assert!(db.task(id).unwrap().is_none() && !folder.exists());
    assert_eq!(ui.state().board.open, None);
    drop((ui, db));
    clear(root.parent().unwrap());
}

#[test]
fn the_search_of_memories_finds_tasks() {
    let (root, file) = filled("ui-find-task");
    let id = with_tasks(&root, &file);
    let mut ui = harness(&file);
    ui.state_mut().search = "index customers".into();
    ui.state_mut().find().unwrap();
    settle(&mut ui);
    ui.get_by_label("On the board");
    shot(&mut ui, "search-tasks");
    click(&mut ui, "Page every list endpoint");
    assert_eq!(ui.state().board.open, Some(id));
    drop(ui);
    clear(root.parent().unwrap());
}

#[test]
fn the_apps_settings_show_the_background_service() {
    let (root, file) = filled("ui-daemon");
    let mut ui = harness(&file);
    ui.get_by_label("The background service is not running");
    click(&mut ui, "Settings");
    ui.get_by_label("It is not running.");
    ui.get_by_label("Start it");
    ui.state().link.put(Doing {
        doing: "Reading docs/api.md · harbour".into(),
        spent: 0.12,
        model: Model::Loading,
        at_login: Some(false),
        ..Doing::default()
    });
    settle(&mut ui);
    ui.get_by_label("Reading docs/api.md · harbour · $0.12 spent today");
    ui.get_by_label("Reading the model");
    shot(&mut ui, "app-settings");
    ui.state().link.put(Doing {
        paused: true,
        ..Doing::default()
    });
    settle(&mut ui);
    ui.get_by_label("Background work is paused");
    // The switch is kept in the database, where the background service sees it.
    click(&mut ui, "Search by meaning");
    assert!(Db::open(&file).unwrap().meaning());
    // One project's settings are its own.
    ui.get_by_label("harbour 2").click();
    settle(&mut ui);
    ui.get_by_label("Learning in the background");
    drop(ui);
    clear(root.parent().unwrap());
}
