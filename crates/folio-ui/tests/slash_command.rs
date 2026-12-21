//! BDD scenarios for the `/query` slash command that converts the current block's type.
//!
//! Typing `/` at the start of a convertible prose or screenplay block opens the caret-anchored
//! "Turn into" popup. Enter, Tab or a click converts the block and removes the `/query` text.

use folio_core::{BlockType, DocPos, Key, KeyStroke, Modifiers};
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::FontLibrary;
use folio_ui::app::{FolioApp, FolioBootConfig, Message};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use tempfile::TempDir;

fn shared_fonts() -> FontLibrary {
    static FONTS: OnceLock<FontLibrary> = OnceLock::new();
    FONTS.get_or_init(FontLibrary::load_default).clone()
}

fn shared_spell_dict() -> Arc<SpellDictionary> {
    static DICT: OnceLock<Arc<SpellDictionary>> = OnceLock::new();
    Arc::clone(DICT.get_or_init(|| {
        Arc::new(SpellDictionary::load_default().unwrap_or_else(SpellDictionary::empty))
    }))
}

fn boot_with(markdown: &str) -> (FolioApp, TempDir) {
    let tmp = TempDir::new().expect("tempdir");
    let path: PathBuf = tmp.path().join("alpha.md");
    fs::write(&path, markdown).expect("write fixture");
    let (app, _task) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict: shared_spell_dict(),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![path],
        settings_path: Some(tmp.path().join("settings.json")),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    (app, tmp)
}

/// Boots a document whose block 1 is an empty paragraph with the caret in it.
fn boot_with_empty_paragraph() -> (FolioApp, TempDir) {
    let (mut app, tmp) = boot_with("Intro.");
    app.press_enter_at(0, 6);
    app.set_active_cursor_and_mark(DocPos::new(1, 0), None);
    (app, tmp)
}

fn type_str(app: &mut FolioApp, text: &str) {
    for ch in text.chars() {
        let stroke = if ch == ' ' {
            KeyStroke::new(Key::Space, Modifiers::NONE)
        } else {
            KeyStroke::plain(ch)
        };
        app.dispatch_editor_key_stroke(stroke);
    }
}

fn press(app: &mut FolioApp, key: Key) {
    app.dispatch_editor_key_stroke(KeyStroke::new(key, Modifiers::NONE));
}

fn blocks(app: &FolioApp) -> Vec<(BlockType, String)> {
    app.inspect_ui_state().active_doc_blocks
}

fn popup_keys(app: &FolioApp) -> Option<Vec<String>> {
    app.active_autocomplete_snapshot().map(|(_, keys)| keys)
}

#[test]
fn typing_slash_in_empty_paragraph_offers_turn_into_candidates_without_the_current_type() {
    let (mut app, _tmp) = boot_with_empty_paragraph();
    type_str(&mut app, "/");
    let keys = popup_keys(&app).expect("`/` must open the popup");
    assert_eq!(keys.first().map(String::as_str), Some("heading1"));
    assert!(keys.len() > 1);
    assert!(
        !keys.iter().any(|k| k == "text"),
        "the block's current type must not be offered: {keys:?}"
    );
}

#[test]
fn typing_a_query_narrows_candidates_and_enter_converts_to_the_top_one() {
    let (mut app, _tmp) = boot_with_empty_paragraph();
    type_str(&mut app, "/head");
    let keys = popup_keys(&app).expect("popup open");
    assert_eq!(keys.first().map(String::as_str), Some("heading1"));
    assert!(!keys.iter().any(|k| k == "quote"), "{keys:?}");

    press(&mut app, Key::Enter);

    assert!(popup_keys(&app).is_none(), "accepting closes the popup");
    assert_eq!(
        blocks(&app)[1],
        (BlockType::Heading1, String::new()),
        "`/head` must be removed and the block converted"
    );
    assert_eq!(
        app.active_tab_cursor_and_mark().map(|(c, _)| c),
        Some(DocPos::new(1, 0))
    );
}

#[test]
fn arrow_down_then_enter_converts_to_the_second_candidate() {
    let (mut app, _tmp) = boot_with_empty_paragraph();
    type_str(&mut app, "/head");
    let keys = popup_keys(&app).expect("popup open");
    assert_eq!(keys.get(1).map(String::as_str), Some("heading2"));
    press(&mut app, Key::ArrowDown);
    press(&mut app, Key::Enter);
    assert_eq!(blocks(&app)[1], (BlockType::Heading2, String::new()));
}

#[test]
fn tab_accepts_like_enter() {
    let (mut app, _tmp) = boot_with_empty_paragraph();
    type_str(&mut app, "/quote");
    press(&mut app, Key::Tab);
    assert_eq!(blocks(&app)[1], (BlockType::Quote, String::new()));
}

#[test]
fn converting_keeps_the_text_that_follows_the_caret() {
    let (mut app, _tmp) = boot_with("Intro.\n\nTail text.");
    app.set_active_cursor_and_mark(DocPos::new(1, 0), None);
    type_str(&mut app, "/quote");
    assert_eq!(
        popup_keys(&app).and_then(|k| k.first().cloned()).as_deref(),
        Some("quote")
    );
    press(&mut app, Key::Enter);
    assert_eq!(blocks(&app)[1], (BlockType::Quote, "Tail text.".to_owned()));
    assert_eq!(
        app.active_tab_cursor_and_mark().map(|(c, _)| c),
        Some(DocPos::new(1, 0))
    );
}

#[test]
fn clicking_a_row_converts_to_that_candidate() {
    let (mut app, _tmp) = boot_with_empty_paragraph();
    type_str(&mut app, "/head");
    let _ = app.update(Message::AcceptAutocompleteIndex(1));
    assert!(popup_keys(&app).is_none());
    assert_eq!(blocks(&app)[1], (BlockType::Heading2, String::new()));
}

#[test]
fn accepting_records_the_chosen_type_in_block_type_usage() {
    let (mut app, _tmp) = boot_with_empty_paragraph();
    type_str(&mut app, "/quote");
    press(&mut app, Key::Enter);
    assert!(
        app.block_type_usage_snapshot()
            .iter()
            .any(|(key, _)| key == "quote"),
        "a slash conversion counts as a block type choice"
    );
}

#[test]
fn escape_leaves_the_typed_text_and_typing_on_does_not_reopen_the_popup() {
    let (mut app, _tmp) = boot_with_empty_paragraph();
    type_str(&mut app, "/he");
    assert!(popup_keys(&app).is_some());
    press(&mut app, Key::Escape);
    assert!(popup_keys(&app).is_none());
    assert_eq!(blocks(&app)[1].1, "/he");

    type_str(&mut app, "ad");
    assert!(
        popup_keys(&app).is_none(),
        "same trigger run stays dismissed"
    );
    assert_eq!(blocks(&app)[1].1, "/head");
}

#[test]
fn deleting_the_slash_after_escape_lets_a_new_slash_open_the_popup_again() {
    let (mut app, _tmp) = boot_with_empty_paragraph();
    type_str(&mut app, "/he");
    press(&mut app, Key::Escape);
    for _ in 0..3 {
        press(&mut app, Key::Backspace);
    }
    assert_eq!(blocks(&app)[1].1, "");
    type_str(&mut app, "/");
    assert!(
        popup_keys(&app).is_some(),
        "a fresh trigger run opens again"
    );
}

#[test]
fn slash_inside_running_text_never_opens_the_popup() {
    let (mut app, _tmp) = boot_with("Intro.\n\nand");
    app.set_active_cursor_and_mark(DocPos::new(1, 3), None);
    type_str(&mut app, "/or");
    assert!(popup_keys(&app).is_none());
    assert_eq!(blocks(&app)[1].1, "and/or");
}

#[test]
fn a_second_slash_closes_the_popup() {
    let (mut app, _tmp) = boot_with_empty_paragraph();
    type_str(&mut app, "/");
    assert!(popup_keys(&app).is_some());
    type_str(&mut app, "/");
    assert!(popup_keys(&app).is_none());
}

#[test]
fn code_blocks_never_open_the_popup() {
    let (mut app, _tmp) = boot_with("Intro.\n\n```\nlet x = 1;\n```");
    assert_eq!(blocks(&app)[1].0, BlockType::Code);
    app.set_active_cursor_and_mark(DocPos::new(1, 0), None);
    type_str(&mut app, "/head");
    assert!(popup_keys(&app).is_none());
}

#[test]
fn the_blocks_current_type_is_not_a_candidate() {
    let (mut app, _tmp) = boot_with("# Title\n\nBody.");
    assert_eq!(blocks(&app)[0].0, BlockType::Heading1);
    app.set_active_cursor_and_mark(DocPos::new(0, 0), None);
    type_str(&mut app, "/heading");
    let keys = popup_keys(&app).expect("popup open");
    assert!(!keys.iter().any(|k| k == "heading1"), "{keys:?}");
    assert!(keys.iter().any(|k| k == "heading2"), "{keys:?}");
}

#[test]
fn a_query_that_matches_nothing_closes_the_popup() {
    let (mut app, _tmp) = boot_with_empty_paragraph();
    type_str(&mut app, "/zzzzqx");
    assert!(popup_keys(&app).is_none());
    assert_eq!(blocks(&app)[1].1, "/zzzzqx");
}

#[test]
fn choosing_metadata_removes_the_query_and_asks_for_confirmation_before_converting() {
    let (mut app, _tmp) = boot_with("Intro.\n\nBody.");
    app.set_active_cursor_and_mark(DocPos::new(1, 0), None);
    type_str(&mut app, "/metadata");
    assert_eq!(
        popup_keys(&app).and_then(|k| k.first().cloned()).as_deref(),
        Some("document_metadata")
    );
    press(&mut app, Key::Enter);
    assert_eq!(blocks(&app)[1], (BlockType::Text, "Body.".to_owned()));
    assert_eq!(app.active_doc_metadata_snapshot().map(|_| ()), None);

    let _ = app.update(Message::ConfirmConvertToMetadata);
    assert!(app.active_doc_metadata_snapshot().is_some());
}

#[test]
fn undo_after_a_slash_conversion_restores_the_original_block_type() {
    let (mut app, _tmp) = boot_with_empty_paragraph();
    type_str(&mut app, "/quote");
    press(&mut app, Key::Enter);
    assert_eq!(blocks(&app)[1].0, BlockType::Quote);
    for _ in 0..2 {
        app.dispatch_editor_key_stroke(KeyStroke::ctrl('z'));
        if blocks(&app)[1].0 == BlockType::Text {
            return;
        }
    }
    panic!("at most two undo steps must restore the paragraph");
}

#[test]
fn escape_dismissal_stays_scoped_to_the_same_block_and_longer_prefix() {
    // Given two paragraphs and a slash popup dismissed on `/he` in paragraph 1
    let (mut app, _tmp) = boot_with_empty_paragraph();
    type_str(&mut app, "/he");
    assert!(app.active_autocomplete_snapshot().is_some());
    press(&mut app, Key::Escape);
    assert!(app.active_autocomplete_snapshot().is_none());

    // When the user backspaces to `/h` (no longer starts with `/he`), the popup reopens
    press(&mut app, Key::Backspace);
    assert!(
        app.active_autocomplete_snapshot().is_some(),
        "backspacing shorter than the dismissed prefix must reopen the slash popup"
    );

    // When dismissed again and moved to a new block via Enter, typing `/` in the new block opens it
    press(&mut app, Key::Escape);
    press(&mut app, Key::Enter);
    type_str(&mut app, "/");
    assert!(
        app.active_autocomplete_snapshot().is_some(),
        "dismissal in an earlier block must not suppress `/` in another block"
    );
}

#[test]
fn clearing_the_trigger_resets_dismissal_so_retyping_same_query_reopens_popup() {
    let (mut app, _tmp) = boot_with_empty_paragraph();
    type_str(&mut app, "/");
    assert!(app.active_autocomplete_snapshot().is_some());
    press(&mut app, Key::Escape);
    assert!(app.active_autocomplete_snapshot().is_none());

    // Delete the bare slash so no slash trigger exists, then retype `/`
    press(&mut app, Key::Backspace);
    type_str(&mut app, "/");
    assert!(
        app.active_autocomplete_snapshot().is_some(),
        "retyping `/` after deleting a dismissed bare `/` must reopen the popup"
    );
}
