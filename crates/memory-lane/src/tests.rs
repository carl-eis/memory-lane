//! The window, driven without one: widgets are found by their label and clicked.

use std::path::{Path, PathBuf};

use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use memory_core::memory::State;
use memory_core::testing::{clear, db, scratch, write};
use memory_core::tools::Ctx;
use memory_core::{Db, GLOBAL, Memory};
use memory_service::extract::Programs;
use serde_json::json;

use crate::app::{App, Page, Scope};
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
            App::new(&egui::Context::default(), &file, Programs::default()).unwrap(),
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
    for _ in 0..100 {
        if !ui.state().data.documents.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
        settle(&mut ui);
    }
    ui.state_mut().search = "rows".into();
    ui.state_mut().find().unwrap();
    settle(&mut ui);
    assert!(
        !ui.state().passages.is_empty(),
        "{:?} {:?} {:?}",
        ui.state().data.documents,
        ui.state().data.projects,
        ui.state().status()
    );
    ui.get_by_label("In the documents");
    shot(&mut ui, "search");

    click(&mut ui, "Activity");
    click(&mut ui, "Read documents with an agent…");
    ui.get_by_label("Claude Code was not found on this machine.");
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
