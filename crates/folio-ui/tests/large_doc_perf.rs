//! Behavioral and algorithmic regression tests ensuring large manuscripts stay O(1)/O(log B)
//! on typing, convergence ticks, background spellchecking, and parallel Markdown loading.

use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::FontLibrary;
use folio_ui::FolioApp;
use folio_ui::app::{FolioBootConfig, Message};
use iced::Size;
use iced::keyboard::{self, key::Named};
use iced_test::Simulator;
use std::fs;
use std::sync::Arc;
use tempfile::tempdir;

fn boot_markdown_app(markdown: &str) -> (FolioApp, tempfile::TempDir) {
    let dir = tempdir().expect("tempdir");
    let doc_path = dir.path().join("manuscript.md");
    fs::write(&doc_path, markdown).expect("write markdown");
    let (app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: FontLibrary::load_default(),
        spell_dict: Arc::new(SpellDictionary::empty()),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![doc_path],
        settings_path: Some(dir.path().join("settings.json")),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    (app, dir)
}

fn send_typewrite(app: &mut FolioApp, text: &str) {
    let mut sim = Simulator::with_size(
        iced::Settings::default(),
        Size::new(1280.0, 800.0),
        app.view(),
    );
    sim.typewrite(text);
    for msg in sim.into_messages() {
        let _ = app.update(msg);
    }
}

fn send_named_key(app: &mut FolioApp, key: Named) {
    let mut sim = Simulator::with_size(
        iced::Settings::default(),
        Size::new(1280.0, 800.0),
        app.view(),
    );
    sim.tap_key(keyboard::Key::Named(key));
    for msg in sim.into_messages() {
        let _ = app.update(msg);
    }
}

#[test]
fn large_doc_typing_with_outline_open_skips_eager_heading_materialization() {
    // 1,200 sections * 3 blocks = 3,600 blocks (> VIRTUAL_WINDOW_BLOCK_THRESHOLD = 2,000).
    let mut md = String::with_capacity(200_000);
    for i in 1..=1_200 {
        md.push_str(&format!(
            "# Chapter {i}\n\nParagraph {i} body text.\n\n- Item {i}\n\n"
        ));
    }
    let (mut app, _dir) = boot_markdown_app(&md);

    if !app.inspect_ui_state().panels.outline_open {
        let _ = app.update(Message::ToggleOutline);
    }
    assert!(app.inspect_ui_state().panels.outline_open);

    let doc_id = *app.documents.keys().next().expect("active doc");
    assert!(
        app.documents[&doc_id].headings.is_empty(),
        "above VIRTUAL_WINDOW_BLOCK_THRESHOLD, DocumentMap queries BlockSumTree directly without eagerly allocating open.headings"
    );

    // Type a full word + space (emits DocumentMutated) plus Enter and Backspace.
    send_typewrite(&mut app, "hello ");
    assert!(
        app.documents[&doc_id].headings.is_empty(),
        "typing a word boundary with Outline open must NOT trigger O(B) extract_headings"
    );

    send_named_key(&mut app, Named::Enter);
    send_named_key(&mut app, Named::Backspace);
    assert!(
        app.documents[&doc_id].headings.is_empty(),
        "Enter/Backspace with Outline open must NOT trigger O(B) extract_headings"
    );
}

#[test]
fn small_doc_editing_heading_keeps_outline_headings_in_sync() {
    let (mut app, _dir) = boot_markdown_app("# Intro\n\nBody paragraph.\n");
    if !app.inspect_ui_state().panels.outline_open {
        let _ = app.update(Message::ToggleOutline);
    }

    // Cursor starts at block 0, offset 0 (the `# Intro` heading); type `"First "`.
    send_typewrite(&mut app, "First ");

    let snap = app.inspect_ui_state();
    assert_eq!(
        snap.active_doc_headings,
        vec![(1, "First Intro".to_owned())]
    );
}
