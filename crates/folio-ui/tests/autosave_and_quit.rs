//! Level 1 BDD scenarios for bounded 1-second atomic autosave, bold primary/gray tab dots,
//! bottom status bar indicator, Settings toggle, crash recovery, and unified `Save?` dialog.

use folio_core::{
    AutosaveState, DocPos, Key, KeyStroke, KeymapMode, Modifiers, TabSaveState, atomic_write_bytes,
    autosave_filename_for_path, untitled_autosave_filename,
};
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::FontLibrary;
use folio_ui::app::{
    FolioApp, FolioBootConfig, Message, STATUS_AUTOSAVE_INDICATOR_ID, ShortcutContext,
    ShortcutDispatch, UNSAVED_CHANGES_DIALOG_ID, UNSAVED_DIALOG_CANCEL_ID,
    UNSAVED_DIALOG_DISCARD_ID, UNSAVED_DIALOG_SAVE_ID, UnsavedDialogAction, map_global_shortcut,
    tab_autosaved_dot_id, tab_dirty_dot_id,
};
use folio_ui::doc_widget::DocumentSignal;
use iced::{Event, Size, keyboard};
use iced_test::{Simulator, selector};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, UNIX_EPOCH};
use tempfile::TempDir;

const BASE_CLOCK_MS: u64 = 1_700_000_000_000;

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

fn ensure_cpu_backend() {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| {
        if std::env::var_os("ICED_TEST_BACKEND").is_none() {
            // SAFETY: executed once before any Simulator initializes.
            unsafe {
                std::env::set_var("ICED_TEST_BACKEND", "tiny-skia");
            }
        }
    });
}

fn write_stamped(path: &std::path::Path, content: &str, mtime_ms: u64) {
    atomic_write_bytes(
        path,
        content.as_bytes(),
        Some(UNIX_EPOCH + Duration::from_millis(mtime_ms)),
    )
    .or_else(|_| {
        fs::write(path, content)?;
        let f = fs::OpenOptions::new().write(true).open(path)?;
        f.set_modified(UNIX_EPOCH + Duration::from_millis(mtime_ms))
    })
    .expect("write stamped file");
}

fn boot_app(tmp: &TempDir, cli_paths: Vec<PathBuf>, clock_ms: u64) -> FolioApp {
    ensure_cpu_backend();
    let (mut app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict: shared_spell_dict(),
        personal_dict: PersonalDictionary::load_from_path(&tmp.path().join("dict.txt")),
        cli_paths,
        settings_path: Some(tmp.path().join("settings.json")),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    app.set_autosave_clock_ms(Some(clock_ms));
    app
}

fn build_sim(app: &FolioApp) -> Simulator<'_, Message> {
    Simulator::with_size(
        iced::Settings::default(),
        Size::new(1280.0, 800.0),
        app.view(),
    )
}

#[test]
fn bounded_one_second_autosave_flushes_during_continuous_typing_and_updates_dot_and_status_bar() {
    let tmp = TempDir::new().expect("tempdir");
    let doc_path = tmp.path().join("essay.md");
    write_stamped(&doc_path, "# Essay\n\nOriginal paragraph.", BASE_CLOCK_MS);

    let mut app = boot_app(&tmp, vec![doc_path.clone()], BASE_CLOCK_MS);
    let tab_id = app.inspect_ui_state().panes[0].tab_save_states[0].0;
    assert_eq!(app.active_doc_save_state(), TabSaveState::Clean);
    assert!(!app.has_autosave_timer_armed());

    // Edit at t = 0, then again at t = 300 ms and t = 650 ms (continuous typing).
    app.insert_text_in_active_pane(" Alpha");
    assert_eq!(app.active_doc_save_state(), TabSaveState::Dirty);
    assert!(app.has_autosave_timer_armed());
    {
        let mut sim = build_sim(&app);
        assert!(sim.find(selector::id(tab_dirty_dot_id(tab_id))).is_ok());
        assert!(sim.find(selector::id(tab_autosaved_dot_id(tab_id))).is_err());
        assert!(sim.find(selector::id(STATUS_AUTOSAVE_INDICATOR_ID)).is_err());
    }

    app.advance_autosave_clock_ms(300);
    app.insert_text_in_active_pane(" Beta");
    app.advance_autosave_clock_ms(350);
    app.insert_text_in_active_pane(" Gamma");
    // Still at t = 650 ms (< AUTOSAVE_FLUSH_DELAY_MS = 800 ms from first edit): must stay Dirty.
    assert_eq!(app.active_doc_save_state(), TabSaveState::Dirty);
    let cache_path = app.autosave_dir().join(autosave_filename_for_path(&doc_path));
    assert!(!cache_path.exists());

    // Crossing t = 800 ms (AUTOSAVE_FLUSH_DELAY_MS, reserving 200 ms I/O margin inside the 1s bound)
    // flushes ALL three edits atomically before 1,000 ms elapses.
    app.advance_autosave_clock_ms(150);
    app.flush_autosave_worker_sync();
    assert_eq!(app.active_doc_save_state(), TabSaveState::Autosaved);
    assert!(matches!(
        app.active_doc_autosave_state(),
        AutosaveState::Autosaved { .. }
    ));
    assert!(!app.has_autosave_timer_armed(), "0% idle CPU once autosaved");
    assert!(cache_path.is_file(), "autosave file must exist on disk");
    let cached = fs::read_to_string(&cache_path).expect("read autosave");
    assert!(cached.contains("Alpha Beta Gamma"));
    {
        let mut sim = build_sim(&app);
        assert!(sim.find(selector::id(tab_dirty_dot_id(tab_id))).is_err());
        assert!(sim.find(selector::id(tab_autosaved_dot_id(tab_id))).is_ok());
        assert!(sim.find(selector::id(STATUS_AUTOSAVE_INDICATOR_ID)).is_ok());
        assert!(sim.find("Autosaved").is_ok());
    }

    // Explicit Save clears dot, hides status indicator, and deletes cache file.
    app.save_active_document_to_path(doc_path.clone())
        .expect("save essay");
    assert_eq!(app.active_doc_save_state(), TabSaveState::Clean);
    assert!(!cache_path.exists(), "explicit save must delete autosave cache");
    {
        let mut sim = build_sim(&app);
        assert!(sim.find(selector::id(tab_dirty_dot_id(tab_id))).is_err());
        assert!(sim.find(selector::id(tab_autosaved_dot_id(tab_id))).is_err());
        assert!(sim.find(selector::id(STATUS_AUTOSAVE_INDICATOR_ID)).is_err());
    }
}

#[test]
fn path_backed_open_restores_newer_autosave_and_discards_older_or_equal_autosave() {
    let tmp = TempDir::new().expect("tempdir");
    let doc_path = tmp.path().join("chapter.md");
    write_stamped(&doc_path, "# Chapter\n\nSaved version.", BASE_CLOCK_MS);

    // Simulate NTP backward clock step BEFORE autosave flush: autosave_mtime < file_mtime,
    // yet base_sha256 matches unchanged target file -> crash recovery MUST still restore!
    let mut app = boot_app(&tmp, vec![doc_path.clone()], BASE_CLOCK_MS - 5_000);
    app.insert_text_in_active_pane(" Crashed draft addition.");
    app.advance_autosave_clock_ms(800);
    app.flush_autosave_worker_sync();
    let cache_path = app.autosave_dir().join(autosave_filename_for_path(&doc_path));
    assert!(cache_path.is_file());

    // Simulate hard crash & relaunch: base_sha256 matches target file -> restore even with backward clock!
    drop(app);
    let recovered = boot_app(&tmp, vec![doc_path.clone()], BASE_CLOCK_MS + 2_000);
    assert_eq!(recovered.active_doc_save_state(), TabSaveState::Autosaved);
    let text = recovered.inspect_ui_state().active_doc_blocks[1].1.clone();
    assert!(text.contains("Crashed draft addition."));
    drop(recovered);

    // External edit changes target file content -> reopen discards stale cache (.md + .meta) and loads disk.
    write_stamped(&doc_path, "# Chapter\n\nExternal update.", BASE_CLOCK_MS - 9_000);
    let reopened = boot_app(&tmp, vec![doc_path.clone()], BASE_CLOCK_MS + 6_000);
    assert_eq!(reopened.active_doc_save_state(), TabSaveState::Clean);
    assert!(
        !cache_path.exists(),
        "stale autosave whose base_sha256 mismatches modified target file must be deleted on open"
    );
    assert_eq!(
        reopened.inspect_ui_state().active_doc_blocks[1].1,
        "External update."
    );
}

#[test]
fn untitled_draft_autosaves_recovers_on_boot_and_cleans_up_on_save_as_or_dont_save() {
    let tmp = TempDir::new().expect("tempdir");
    let mut app = boot_app(&tmp, Vec::new(), BASE_CLOCK_MS);
    let pane = app.workspace.focused_pane;

    // Creating a new untitled tab without editing creates zero autosave files.
    let _ = app.update(Message::NewTabInPane(pane));
    app.advance_autosave_clock_ms(2_000);
    app.flush_autosave_worker_sync();
    assert_eq!(app.active_doc_save_state(), TabSaveState::Clean);

    // Editing the untitled draft and waiting 1 second writes untitled-<slot>.md.
    app.insert_text_in_active_pane("Unsaved novel opening.");
    app.advance_autosave_clock_ms(1_000);
    app.flush_autosave_worker_sync();
    let slot = app
        .active_doc_untitled_slot()
        .expect("edited untitled doc must have slot")
        .to_owned();
    let untitled_cache = app.autosave_dir().join(untitled_autosave_filename(&slot));
    assert!(untitled_cache.is_file());

    // Crash & relaunch with no CLI args recovers the untitled draft in Autosaved state.
    drop(app);
    let mut recovered = boot_app(&tmp, Vec::new(), BASE_CLOCK_MS + 3_000);
    assert_eq!(recovered.active_doc_save_state(), TabSaveState::Autosaved);
    let body_joined: String = recovered
        .inspect_ui_state()
        .active_doc_blocks
        .iter()
        .map(|(_, t)| t.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(body_joined.contains("Unsaved novel opening."));

    // Save As writes the target file and removes untitled-<slot>.md.
    let saved_path = tmp.path().join("novel.md");
    recovered
        .save_active_document_to_path(saved_path.clone())
        .expect("save as");
    assert!(!untitled_cache.exists(), "Save As must delete untitled autosave");
    assert_eq!(recovered.active_doc_save_state(), TabSaveState::Clean);
    assert!(fs::read_to_string(&saved_path).expect("read").contains("Unsaved novel opening."));
}

#[test]
fn ctrl_q_window_close_and_tab_close_open_unified_save_dialog_and_dont_save_erases_old_and_new_caches() {
    let tmp = TempDir::new().expect("tempdir");
    let alpha = tmp.path().join("alpha.md");
    let beta = tmp.path().join("beta.md");
    write_stamped(&alpha, "# Alpha\n\nAlpha body.", BASE_CLOCK_MS);
    write_stamped(&beta, "# Beta\n\nBeta body.", BASE_CLOCK_MS);

    // Global Ctrl+Q maps to Message::RequestQuit in both CUA and Emacs modes.
    let ctrl_q = Event::Keyboard(keyboard::Event::KeyPressed {
        key: keyboard::Key::Character("q".into()),
        modified_key: keyboard::Key::Character("q".into()),
        physical_key: keyboard::key::Physical::Code(keyboard::key::Code::KeyQ),
        location: keyboard::Location::Standard,
        modifiers: keyboard::Modifiers::CTRL,
        text: None,
        repeat: false,
    });
    for mode in [KeymapMode::Cua, KeymapMode::Emacs] {
        let ctx = ShortcutContext {
            keymap_mode: mode,
            command_palette_open: false,
            has_dismissable_overlay: false,
            block_menu_open: false,
        };
        assert!(matches!(
            map_global_shortcut(&ctrl_q, ctx),
            ShortcutDispatch::Intercept(Message::RequestQuit)
        ));
    }

    let mut app = boot_app(&tmp, vec![alpha.clone(), beta.clone()], BASE_CLOCK_MS);
    let pane = app.workspace.focused_pane;

    // Modify alpha (leave Autosaved) and beta (leave DirtyPending with a pre-existing OLDER cache).
    let _ = app.update(Message::SelectTab(pane, 0));
    app.insert_text_in_active_pane(" alpha-edit");
    app.advance_autosave_clock_ms(1_000);
    app.flush_autosave_worker_sync();
    let alpha_cache = app.autosave_dir().join(autosave_filename_for_path(&alpha));
    assert!(alpha_cache.is_file());

    let beta_cache = app.autosave_dir().join(autosave_filename_for_path(&beta));
    write_stamped(&beta_cache, "# Beta\n\nOlder cache.", BASE_CLOCK_MS - 5_000);
    let _ = app.update(Message::SelectTab(pane, 1));
    app.insert_text_in_active_pane(" beta-edit");

    // Closing last tab of dirty beta opens Save? dialog; Cancel leaves tab and cache untouched.
    let _ = app.update(Message::CloseTab(pane, 1));
    assert!(app.is_unsaved_changes_dialog_open());
    assert_eq!(app.unsaved_changes_dialog_docs().len(), 1);
    {
        let mut sim = build_sim(&app);
        assert!(sim.find(selector::id(UNSAVED_CHANGES_DIALOG_ID)).is_ok());
        assert!(sim.find(selector::id(UNSAVED_DIALOG_SAVE_ID)).is_ok());
        assert!(sim.find(selector::id(UNSAVED_DIALOG_DISCARD_ID)).is_ok());
        assert!(sim.find(selector::id(UNSAVED_DIALOG_CANCEL_ID)).is_ok());
    }
    let _ = app.update(Message::UnsavedDialog(UnsavedDialogAction::Cancel));
    assert!(!app.is_unsaved_changes_dialog_open());
    assert_eq!(app.inspect_ui_state().panes[0].tabs.len(), 2);
    assert!(beta_cache.is_file());

    // Multi-doc RequestQuit (and WindowClose) opens one summary dialog listing both alpha and beta.
    let _ = app.update(Message::WindowClose);
    assert!(app.is_unsaved_changes_dialog_open());
    assert_eq!(app.unsaved_changes_dialog_docs().len(), 2);
    {
        let mut sim = build_sim(&app);
        assert!(sim.find("Save All").is_ok());
        assert!(sim.find("Don't Save").is_ok());
    }

    // Choosing Don't Save unconditionally deletes BOTH newer (alpha) and older (beta) autosave files.
    let _ = app.update(Message::UnsavedDialog(UnsavedDialogAction::Discard));
    assert!(!app.is_unsaved_changes_dialog_open());
    assert!(app.has_committed_quit());
    assert!(!alpha_cache.exists(), "Don't Save must erase newer autosave");
    assert!(!beta_cache.exists(), "Don't Save must erase older autosave too");
}

#[test]
fn settings_autosave_toggle_disables_writes_and_persists_across_relaunch() {
    let tmp = TempDir::new().expect("tempdir");
    let doc_path = tmp.path().join("notes.md");
    write_stamped(&doc_path, "# Notes\n\nBody.", BASE_CLOCK_MS);

    let mut app = boot_app(&tmp, vec![doc_path.clone()], BASE_CLOCK_MS);
    assert!(app.settings.writing.autosave_enabled);

    let _ = app.update(Message::SetAutosave(false));
    assert!(!app.settings.writing.autosave_enabled);
    app.insert_text_in_active_pane(" offline edit");
    assert!(!app.has_autosave_timer_armed());
    app.advance_autosave_clock_ms(5_000);
    app.flush_autosave_worker_sync();
    let cache_path = app.autosave_dir().join(autosave_filename_for_path(&doc_path));
    assert!(!cache_path.exists(), "disabled autosave must not write cache files");

    // Re-enabling immediately flushes the overdue edit.
    let _ = app.update(Message::SetAutosave(true));
    app.flush_autosave_worker_sync();
    assert!(cache_path.is_file(), "re-enabling autosave must flush overdue dirty doc");

    // Toggling off again persists across relaunch.
    let _ = app.update(Message::SetAutosave(false));
    drop(app);
    let relaunched = boot_app(&tmp, vec![doc_path], BASE_CLOCK_MS + 10_000);
    assert!(!relaunched.settings.writing.autosave_enabled);
}

#[test]
fn mid_word_body_prose_keystroke_after_autosave_and_save_flips_dot_and_arms_autosave() {
    let tmp = TempDir::new().expect("tempdir");
    let doc_path = tmp.path().join("alpha.md");
    write_stamped(&doc_path, "# Alpha\n\nInitial alpha text.", BASE_CLOCK_MS);

    let mut app = boot_app(&tmp, vec![doc_path.clone()], BASE_CLOCK_MS);
    let pane = app.workspace.focused_pane;
    let tab_id = app.inspect_ui_state().panes[0].tab_save_states[0].0;

    // First edit + autosave so doc.version() > 1 and autosave_state == Autosaved.
    app.insert_text_in_active_pane(" first");
    app.advance_autosave_clock_ms(800);
    app.flush_autosave_worker_sync();
    assert_eq!(app.active_doc_save_state(), TabSaveState::Autosaved);
    assert!(!app.has_autosave_timer_armed());

    // Place caret mid-word inside body prose ("alpha" -> "alpyha") and send a real KeyStroke
    // on the mid-word fast path (unchanged word count and unchanged block count).
    app.set_active_cursor_and_mark(DocPos::new(1, 11), None);
    let _ = app.update(Message::Document(DocumentSignal::KeyStroke {
        pane_id: pane.0,
        stroke: KeyStroke::new(Key::Char('y'), Modifiers::NONE),
        external_clipboard: None,
    }));

    assert_eq!(
        app.active_doc_save_state(),
        TabSaveState::Dirty,
        "mid-word body-prose keystroke after Autosaved must immediately switch dot to Dirty"
    );
    assert!(
        app.has_autosave_timer_armed(),
        "mid-word body-prose keystroke after Autosaved must re-arm the autosave timer"
    );
    {
        let mut sim = build_sim(&app);
        assert!(sim.find(selector::id(tab_dirty_dot_id(tab_id))).is_ok());
        assert!(sim.find(selector::id(tab_autosaved_dot_id(tab_id))).is_err());
        assert!(sim.find(selector::id(STATUS_AUTOSAVE_INDICATOR_ID)).is_err());
    }

    // Advancing 800 ms flushes the mid-word edit into the autosave file.
    app.advance_autosave_clock_ms(800);
    app.flush_autosave_worker_sync();
    let cache_path = app.autosave_dir().join(autosave_filename_for_path(&doc_path));
    assert!(
        fs::read_to_string(&cache_path)
            .expect("read autosave")
            .contains("alpyha")
    );

    // Explicit Save leaves doc.version() > 1 and Clean; a subsequent mid-word KeyStroke must
    // also flip Clean -> Dirty and arm the autosave timer.
    app.save_active_document_to_path(doc_path.clone())
        .expect("save");
    assert_eq!(app.active_doc_save_state(), TabSaveState::Clean);
    let _ = app.update(Message::Document(DocumentSignal::KeyStroke {
        pane_id: pane.0,
        stroke: KeyStroke::new(Key::Char('z'), Modifiers::NONE),
        external_clipboard: None,
    }));
    assert_eq!(
        app.active_doc_save_state(),
        TabSaveState::Dirty,
        "mid-word body-prose keystroke after explicit Save must mark doc Dirty"
    );
    assert!(app.has_autosave_timer_armed());
}

#[test]
fn save_dialog_uses_singular_subtitle_syncs_live_autosave_and_dismisses_on_escape() {
    let tmp = TempDir::new().expect("tempdir");
    let doc_path = tmp.path().join("single.md");
    write_stamped(&doc_path, "# Single\n\nBody.", BASE_CLOCK_MS);

    let mut app = boot_app(&tmp, vec![doc_path], BASE_CLOCK_MS);
    app.insert_text_in_active_pane(" pending");
    assert_eq!(app.active_doc_save_state(), TabSaveState::Dirty);

    // Open single-doc Save? dialog while autosave is still pending.
    let _ = app.update(Message::RequestQuit);
    assert!(app.is_unsaved_changes_dialog_open());
    assert!(!app.unsaved_changes_dialog_docs()[0].autosaved);
    {
        let mut sim = build_sim(&app);
        assert!(
            sim.find("Choosing Don't Save discards your unsaved edits and deletes any autosave backup for this document.")
                .is_ok(),
            "single-doc Save? dialog must use singular subtitle copy"
        );
        assert!(sim.find("Unsaved").is_ok());
    }

    // Background autosave completing while dialog is open refreshes the row live to Autosaved.
    app.advance_autosave_clock_ms(800);
    app.flush_autosave_worker_sync();
    assert!(
        app.unsaved_changes_dialog_docs()[0].autosaved,
        "open Save? dialog row must sync to Autosaved when background flush completes"
    );

    // Pressing Escape through the live rendered view dismisses the Save? dialog cleanly.
    let esc_msgs: Vec<Message> = {
        let mut sim = build_sim(&app);
        sim.simulate([Event::Keyboard(keyboard::Event::KeyPressed {
            key: keyboard::Key::Named(keyboard::key::Named::Escape),
            modified_key: keyboard::Key::Named(keyboard::key::Named::Escape),
            physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Escape),
            location: keyboard::Location::Standard,
            modifiers: keyboard::Modifiers::empty(),
            text: None,
            repeat: false,
        })]);
        sim.into_messages().collect()
    };
    assert!(
        esc_msgs.iter().any(|m| matches!(m, Message::DismissOverlay)),
        "Escape key on Save? dialog must emit Message::DismissOverlay"
    );
    for msg in esc_msgs {
        let _ = app.update(msg);
    }
    assert!(
        !app.is_unsaved_changes_dialog_open(),
        "Escape key must dismiss the open Save? dialog"
    );
}
