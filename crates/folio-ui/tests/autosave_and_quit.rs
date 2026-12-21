//! Level 1 BDD scenarios for bounded 1-second atomic autosave, bold primary/gray tab dots,
//! bottom status bar indicator, Settings toggle, crash recovery, and unified `Save?` dialog.

use folio_core::{
    AUTOSAVE_FLUSH_DELAY_MS, AUTOSAVE_IO_BUDGET_MS, AutosaveState, DocPos, EditorCommand, Key,
    KeyStroke, KeymapMode, Modifiers, TabSaveState, atomic_write_bytes, autosave_filename_for_path,
    untitled_autosave_filename,
};
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::FontLibrary;
use folio_ui::app::{
    FolioApp, FolioBootConfig, Message, STATUS_AUTOSAVE_INDICATOR_ID, ShortcutContext,
    ShortcutDispatch, ShortcutOverlayState, UNSAVED_CHANGES_DIALOG_ID, UNSAVED_DIALOG_CANCEL_ID,
    UNSAVED_DIALOG_DISCARD_ID, UNSAVED_DIALOG_SAVE_ID, UnsavedDialogAction, WorkerEvent,
    autosave_deadline_stream_with, map_global_shortcut, remaining_autosave_wait_ms,
    tab_autosaved_dot_id, tab_dirty_dot_id,
};
use folio_ui::doc_widget::DocumentSignal;
use folio_ui::workspace::TabId;
use iced::futures::StreamExt;
use iced::{Event, Size, keyboard};
use iced_test::{Simulator, selector};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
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
    let _ = app.update(Message::SetHideStatusBarInFocus(false));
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
            overlay: ShortcutOverlayState::None,
        };
        assert!(matches!(
            map_global_shortcut(&ctrl_q, ctx),
            ShortcutDispatch::Intercept(Message::RequestQuit)
        ));
        // Ctrl+Alt+Q and Ctrl+Shift+Q must NOT trigger RequestQuit.
        for extra_mods in [
            keyboard::Modifiers::CTRL | keyboard::Modifiers::ALT,
            keyboard::Modifiers::CTRL | keyboard::Modifiers::SHIFT,
        ] {
            let non_quit = Event::Keyboard(keyboard::Event::KeyPressed {
                key: keyboard::Key::Character("q".into()),
                modified_key: keyboard::Key::Character("q".into()),
                physical_key: keyboard::key::Physical::Code(keyboard::key::Code::KeyQ),
                location: keyboard::Location::Standard,
                modifiers: extra_mods,
                text: None,
                repeat: false,
            });
            assert!(matches!(
                map_global_shortcut(&non_quit, ctx),
                ShortcutDispatch::PassThrough
            ));
        }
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
    assert!(!app.has_committed_quit());
}

#[test]
fn save_dialog_save_all_cancelled_save_as_and_split_pane_tab_close() {
    let tmp = TempDir::new().expect("tempdir");
    let alpha = tmp.path().join("alpha.md");
    let clean_beta = tmp.path().join("clean_beta.md");
    write_stamped(&alpha, "# Alpha\n\nBody.", BASE_CLOCK_MS);
    write_stamped(&clean_beta, "# Beta\n\nClean.", BASE_CLOCK_MS);

    let mut app = boot_app(&tmp, vec![alpha.clone(), clean_beta.clone()], BASE_CLOCK_MS);
    assert!(!app.has_committed_quit());
    assert_eq!(app.autosave_dir(), tmp.path().join("autosave"));
    assert_ne!(tab_dirty_dot_id(TabId(1)), tab_autosaved_dot_id(TabId(1)));
    assert_ne!(tab_dirty_dot_id(TabId(1)), tab_dirty_dot_id(TabId(2)));
    assert_ne!(
        tab_autosaved_dot_id(TabId(1)),
        tab_autosaved_dot_id(TabId(2))
    );

    // Edit path-backed alpha: must never allocate an untitled slot, and flushed mtime matches virtual clock.
    let pane = app.workspace.focused_pane;
    let _ = app.update(Message::SelectTab(pane, 0));
    app.insert_text_in_active_pane(" updated");
    assert_eq!(app.active_doc_untitled_slot(), None);
    app.advance_autosave_clock_ms(800);
    app.flush_autosave_worker_sync();
    assert_eq!(app.active_doc_untitled_slot(), None);
    let alpha_cache = app.autosave_dir().join(autosave_filename_for_path(&alpha));
    let stamped_mtime = fs::metadata(&alpha_cache)
        .and_then(|m| m.modified())
        .expect("autosave mtime");
    assert_eq!(
        stamped_mtime,
        UNIX_EPOCH + Duration::from_millis(BASE_CLOCK_MS + 800)
    );

    // Splitting a pane sharing dirty alpha and closing one view closes immediately without Save?
    // and keeps the shared document open in the surviving pane.
    let alpha_doc_id = app.workspace.active_tab_of(pane).expect("alpha tab").doc_id;
    let _ = app.update(Message::Document(DocumentSignal::AppCommand {
        pane_id: pane.0,
        command: EditorCommand::SplitPaneRight,
    }));
    let second_pane = app.workspace.focused_pane;
    assert_ne!(second_pane, pane);
    let _ = app.update(Message::CloseTab(second_pane, 0));
    assert!(!app.is_unsaved_changes_dialog_open());
    assert!(app.documents.contains_key(&alpha_doc_id));

    // Closing the last tab of a clean document closes immediately without opening Save?.
    let root_pane = app.workspace.focused_pane;
    let beta_doc_id = app.workspace.tabs_of(root_pane).expect("tabs")[1].doc_id;
    let _ = app.update(Message::CloseTab(root_pane, 1));
    assert!(!app.is_unsaved_changes_dialog_open());
    assert!(app.tab_models.values().all(|t| t.doc_id != beta_doc_id.0));
    assert_eq!(app.workspace.tabs_of(root_pane).expect("tabs").len(), 1);

    // Attempting to close the unclosable sole tab in a single-pane workspace is a no-op (no Save? dialog).
    let _ = app.update(Message::CloseTab(root_pane, 0));
    assert!(!app.is_unsaved_changes_dialog_open());
    assert_eq!(app.workspace.tabs_of(root_pane).expect("tabs").len(), 1);

    // Add a dirty untitled draft and test Save All via Save? dialog: cancelled picker aborts quit;
    // confirmed Save As path saves BOTH alpha and untitled, deletes caches, and commits quit.
    let _ = app.update(Message::NewTabInPane(root_pane));
    app.insert_text_in_active_pane("Untitled story");
    app.advance_autosave_clock_ms(800);
    app.flush_autosave_worker_sync();
    let untitled_slot = app
        .active_doc_untitled_slot()
        .expect("untitled slot")
        .to_owned();
    let untitled_cache = app
        .autosave_dir()
        .join(untitled_autosave_filename(&untitled_slot));
    assert!(untitled_cache.is_file());

    app.set_save_as_picker_override(Some(Arc::new(|_| None)));
    let _ = app.update(Message::RequestQuit);
    assert!(app.is_unsaved_changes_dialog_open());
    let _ = app.update(Message::UnsavedDialog(UnsavedDialogAction::Save));
    assert!(
        !app.has_committed_quit(),
        "cancelling Save As picker during Save All must abort quit"
    );

    let saved_untitled = tmp.path().join("story_saved.md");
    let saved_target = saved_untitled.clone();
    app.set_save_as_picker_override(Some(Arc::new(move |_| Some(saved_target.clone()))));
    let _ = app.update(Message::RequestQuit);
    let _ = app.update(Message::UnsavedDialog(UnsavedDialogAction::Save));
    assert!(app.has_committed_quit());
    assert!(!alpha_cache.exists());
    assert!(!untitled_cache.exists());
    assert!(fs::read_to_string(&alpha).expect("alpha").contains("updated"));
    assert!(
        fs::read_to_string(&saved_untitled)
            .expect("story_saved")
            .contains("Untitled story")
    );
}

#[test]
fn boot_recovery_allocates_distinct_untitled_slots_loads_headings_and_handles_missing_or_dir_paths() {
    let tmp = TempDir::new().expect("tempdir");
    let doc_path = tmp.path().join("chapter.md");
    write_stamped(&doc_path, "# Boot Heading\n\nBody text.", BASE_CLOCK_MS);

    let mut app = boot_app(&tmp, vec![doc_path.clone()], BASE_CLOCK_MS);
    assert_eq!(
        app.inspect_ui_state().active_doc_headings,
        vec![(1, "Boot Heading".to_owned())]
    );

    // Edit path-backed doc plus TWO untitled drafts so both untitled slots are distinct and valid.
    let pane = app.workspace.focused_pane;
    app.insert_text_in_active_pane(" edited");
    let _ = app.update(Message::NewTabInPane(pane));
    app.insert_text_in_active_pane("First draft");
    let slot_one = app.active_doc_untitled_slot().expect("slot 1").to_owned();
    let _ = app.update(Message::NewTabInPane(pane));
    app.insert_text_in_active_pane("Second draft");
    let slot_two = app.active_doc_untitled_slot().expect("slot 2").to_owned();
    assert_ne!(slot_one, slot_two);
    assert!(slot_one.parse::<u64>().is_ok() && slot_two.parse::<u64>().is_ok());

    app.advance_autosave_clock_ms(800);
    app.flush_autosave_worker_sync();
    drop(app);

    // Relaunching with `doc_path` recovers the path-backed doc AND both untitled tabs as Autosaved.
    let recovered = boot_app(&tmp, vec![doc_path], BASE_CLOCK_MS + 2_000);
    let snap = recovered.inspect_ui_state();
    assert_eq!(snap.panes[0].tabs.len(), 3);
    assert!(
        snap.panes[0]
            .tab_save_states
            .iter()
            .all(|(_, s)| *s == TabSaveState::Autosaved)
    );
    drop(recovered);

    // Missing CLI path opens as a clean path-backed draft bound to that path with no error toast.
    let tmp_missing = TempDir::new().expect("missing tmp");
    let nonexistent = tmp_missing.path().join("brand_new.md");
    let missing_app = boot_app(&tmp_missing, vec![nonexistent.clone()], BASE_CLOCK_MS);
    let missing_snap = missing_app.inspect_ui_state();
    assert_eq!(missing_snap.active_doc_path, Some(nonexistent));
    assert!(missing_snap.status_toast.is_empty());

    // Existing unreadable path (directory) falls back to Welcome.md with path = None and an error toast.
    let tmp_dir_arg = TempDir::new().expect("dir tmp");
    let dir_app = boot_app(&tmp_dir_arg, vec![tmp_dir_arg.path().to_path_buf()], BASE_CLOCK_MS);
    let dir_snap = dir_app.inspect_ui_state();
    assert_eq!(dir_snap.active_doc_path, None);
    assert!(!dir_snap.status_toast.is_empty());
}

#[test]
fn one_shot_autosave_deadline_tracks_earliest_dirty_doc_and_backs_off_on_write_failure() {
    let tmp = TempDir::new().expect("tempdir");
    let first = tmp.path().join("first.md");
    let second = tmp.path().join("second.md");
    write_stamped(&first, "# First\n\nBody.", BASE_CLOCK_MS);
    write_stamped(&second, "# Second\n\nBody.", BASE_CLOCK_MS);

    let mut app = boot_app(&tmp, vec![first.clone(), second], BASE_CLOCK_MS);
    let pane = app.workspace.focused_pane;
    assert_eq!(app.earliest_autosave_deadline_ms(), None);

    // First edit on `first.md` at t0 sets the one-shot deadline to t0 + 800 ms.
    let _ = app.update(Message::SelectTab(pane, 0));
    app.insert_text_in_active_pane(" A");
    let first_deadline = BASE_CLOCK_MS + AUTOSAVE_FLUSH_DELAY_MS;
    assert_eq!(app.earliest_autosave_deadline_ms(), Some(first_deadline));

    // Continuous typing on `first.md` keeps the exact same sticky deadline (zero timer resets).
    app.advance_autosave_clock_ms(250);
    app.insert_text_in_active_pane(" B");
    assert_eq!(app.earliest_autosave_deadline_ms(), Some(first_deadline));

    // Editing `second.md` at t0 + 300 ms creates a later deadline (t0 + 1_100 ms); earliest stays t0 + 800 ms.
    app.advance_autosave_clock_ms(50);
    let _ = app.update(Message::SelectTab(pane, 1));
    app.insert_text_in_active_pane(" C");
    let second_deadline = BASE_CLOCK_MS + 300 + AUTOSAVE_FLUSH_DELAY_MS;
    assert_eq!(app.earliest_autosave_deadline_ms(), Some(first_deadline));

    // Saving `first.md` shifts the one-shot deadline immediately to `second.md`'s deadline.
    let _ = app.update(Message::SelectTab(pane, 0));
    app.save_active_document_to_path(first).expect("save first");
    assert_eq!(app.earliest_autosave_deadline_ms(), Some(second_deadline));

    // Disabling autosave disarms the one-shot deadline immediately; re-enabling restores it.
    let _ = app.update(Message::SetAutosave(false));
    assert_eq!(app.earliest_autosave_deadline_ms(), None);
    let _ = app.update(Message::SetAutosave(true));
    assert_eq!(app.earliest_autosave_deadline_ms(), Some(second_deadline));

    // Crossing `second_deadline` transitions `second.md` to Autosaving -> deadline disarms to None.
    app.advance_autosave_clock_ms(800);
    assert_eq!(app.earliest_autosave_deadline_ms(), None);

    // Simulating a failed background write puts `second.md` back into DirtyPending with an
    // explicit `AUTOSAVE_IO_BUDGET_MS` retry backoff instead of a hot 0 ms spin loop.
    let second_doc_id = app.workspace.tabs_of(pane).expect("tabs")[1].doc_id;
    let current_ver = app.documents[&second_doc_id].doc.read(|d| d.version());
    let job_id = app.documents[&second_doc_id].autosave_job_id;
    let fail_now = BASE_CLOCK_MS + 1_100;
    let _ = app.update(Message::Worker(WorkerEvent::AutosaveCompleted {
        job_id,
        doc_id: second_doc_id.0,
        doc_version: current_ver,
        ok: false,
        completed_at_ms: fail_now,
    }));
    assert_eq!(
        app.earliest_autosave_deadline_ms(),
        Some(fail_now + AUTOSAVE_IO_BUDGET_MS)
    );

    // Advancing past backoff and completing the retry clears the deadline back to None.
    app.advance_autosave_clock_ms(AUTOSAVE_IO_BUDGET_MS);
    app.flush_autosave_worker_sync();
    assert_eq!(app.earliest_autosave_deadline_ms(), None);
}

#[tokio::test]
async fn one_shot_deadline_stream_sleeps_exact_remaining_ms_handles_early_wakeup_and_emits_once() {
    assert_eq!(remaining_autosave_wait_ms(1_000, 1_800), Some(800));
    assert_eq!(remaining_autosave_wait_ms(1_800, 1_800), None);
    assert_eq!(remaining_autosave_wait_ms(2_000, 1_800), None);

    // Case 1: Single exact sleep, emits exactly one `Message::AutosaveTick`, then terminates.
    let clock = Arc::new(Mutex::new(1_000u64));
    let sleeps = Arc::new(Mutex::new(Vec::<u64>::new()));
    let c_now = Arc::clone(&clock);
    let c_sleep = Arc::clone(&clock);
    let s_log = Arc::clone(&sleeps);
    let mut stream = Box::pin(autosave_deadline_stream_with(
        1_800,
        move || *c_now.lock().expect("clock"),
        move |ms| {
            s_log.lock().expect("sleeps").push(ms);
            *c_sleep.lock().expect("clock") += ms;
            std::future::ready(())
        },
    ));
    let first = stream.next().await;
    assert!(matches!(first, Some(Message::AutosaveTick)));
    assert!(stream.next().await.is_none(), "one-shot stream must terminate after 1 tick");
    assert_eq!(*sleeps.lock().expect("sleeps"), vec![800]);

    // Case 2: Simulated early OS wakeup (5 ms short of target) sleeps only the remaining 5 ms
    // before emitting the single `Message::AutosaveTick` (prevents early-tick deadlock).
    let clock2 = Arc::new(Mutex::new(1_000u64));
    let sleeps2 = Arc::new(Mutex::new(Vec::<u64>::new()));
    let c2_now = Arc::clone(&clock2);
    let c2_sleep = Arc::clone(&clock2);
    let s2_log = Arc::clone(&sleeps2);
    let mut stream2 = Box::pin(autosave_deadline_stream_with(
        1_800,
        move || *c2_now.lock().expect("clock2"),
        move |ms| {
            let mut log = s2_log.lock().expect("sleeps2");
            log.push(ms);
            let advance = if log.len() == 1 { ms.saturating_sub(5) } else { ms };
            *c2_sleep.lock().expect("clock2") += advance;
            std::future::ready(())
        },
    ));
    assert!(matches!(stream2.next().await, Some(Message::AutosaveTick)));
    assert!(stream2.next().await.is_none());
    assert_eq!(*sleeps2.lock().expect("sleeps2"), vec![800, 5]);
    assert_eq!(*clock2.lock().expect("clock2"), 1_800);

    // Case 3: Already-due target emits one tick immediately with zero sleeps and terminates.
    let sleeps3 = Arc::new(Mutex::new(Vec::<u64>::new()));
    let s3_log = Arc::clone(&sleeps3);
    let mut stream3 = Box::pin(autosave_deadline_stream_with(
        1_800,
        || 2_000,
        move |ms| {
            s3_log.lock().expect("sleeps3").push(ms);
            std::future::ready(())
        },
    ));
    assert!(matches!(stream3.next().await, Some(Message::AutosaveTick)));
    assert!(stream3.next().await.is_none());
    assert!(sleeps3.lock().expect("sleeps3").is_empty());
}
