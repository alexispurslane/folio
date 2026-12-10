//! Behavioral Tier 1 tests for Folio's Spotlight-style Command Palette:
//! fuzzy + frecency ranking, max-5 display cap, keymap-aware shortcut pills,
//! UI destination paths, dimmed unavailable commands with reasons, smart panel
//! toggle + tab jump, full Iced `Message` dispatch, and `iced_test::Simulator` UX.

use folio_cite::LibraryFilter;
use folio_core::{BlockType, KeymapMode};
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::FontLibrary;
use folio_ui::app::{FolioBootConfig, Message, SearchPanelMode, SettingsTab};
use folio_ui::{
    AppSettings, FolioApp, LeftDrawer, PALETTE_MAX_RESULTS, PaletteCommandId, PaletteContext,
    PaletteHotkey, PaletteMessage, PaletteNavKey, PaletteUsageEntry, PaneId, PanelTarget,
    PaperTheme, RightDrawer, command_unavailable_reason, rank_palette_commands,
    record_palette_usage,
};
use std::collections::BTreeMap;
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

fn boot_palette_app(settings_path: PathBuf, cli_paths: Vec<PathBuf>) -> FolioApp {
    let (app, _task) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict: shared_spell_dict(),
        personal_dict: PersonalDictionary::default(),
        cli_paths,
        settings_path: Some(settings_path),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    app
}

fn default_ctx(mode: KeymapMode) -> PaletteContext {
    PaletteContext {
        focused_pane: PaneId(0),
        active_tab_idx: 0,
        active_block: 0,
        keymap_mode: mode,
        pane_count: 1,
        focused_pane_tab_count: 1,
        undo_depth: 2,
        redo_depth: 1,
        kill_ring_len: 1,
        recent_files_len: 1,
        has_selection: true,
        show_status_bar: true,
        spellcheck_enabled: true,
    }
}

#[test]
fn command_palette_fuzzy_search_caps_at_five_and_exposes_paths_and_keymap_shortcuts() {
    let cua_ctx = default_ctx(KeymapMode::Cua);
    let emacs_ctx = default_ctx(KeymapMode::Emacs);
    let empty_usage = BTreeMap::new();

    // Empty query returns exactly PALETTE_MAX_RESULTS (5) runnable suggestions.
    let initial = rank_palette_commands("", &cua_ctx, &empty_usage, 1_000_000);
    assert_eq!(initial.len(), PALETTE_MAX_RESULTS);
    assert!(initial.iter().all(|m| m.unavailable_reason.is_none()));

    // Fuzzy query for History finds Sources > Library > History.
    let hist = rank_palette_commands("hist", &cua_ctx, &empty_usage, 1_000_000);
    assert!(!hist.is_empty() && hist.len() <= PALETTE_MAX_RESULTS);
    let hist_top = hist[0];
    assert_eq!(hist_top.spec.id, PaletteCommandId::ToggleHistory);
    assert_eq!(hist_top.spec.ui_path, Some("Sources > Library > History"));

    // Replace shows Document > Search > Replace and adapts shortcut pill to active keymap.
    let repl_cua = rank_palette_commands("replace", &cua_ctx, &empty_usage, 1_000_000);
    let repl_entry = repl_cua
        .iter()
        .find(|m| m.spec.id == PaletteCommandId::ToggleReplace)
        .expect("replace query must surface ToggleReplace");
    assert_eq!(repl_entry.spec.ui_path, Some("Document > Search > Replace"));
    assert_eq!(
        repl_entry.spec.shortcut_for(KeymapMode::Cua),
        Some("Ctrl+H")
    );
    assert_eq!(repl_entry.spec.shortcut_for(KeymapMode::Emacs), Some("M-%"));

    // Editing and export fuzzy queries find key editing/block/file commands.
    let del_word = rank_palette_commands("bword", &emacs_ctx, &empty_usage, 1_000_000);
    assert!(
        del_word
            .iter()
            .any(|m| m.spec.id == PaletteCommandId::DeleteWordBackward),
        "fuzzy query 'bword' must match Delete Word Backward, got {del_word:?}"
    );
    let bib = rank_palette_commands("bibtex", &cua_ctx, &empty_usage, 1_000_000);
    let bib_entry = bib
        .iter()
        .find(|m| m.spec.id == PaletteCommandId::ExportBibtex)
        .expect("bibtex query must find ExportBibtex");
    assert_eq!(bib_entry.spec.ui_path, Some("File > Export As > BibTeX"));
}

#[test]
fn command_palette_frecency_promotes_frequent_recent_commands_and_persists_in_settings() {
    let ctx = default_ctx(KeymapMode::Cua);
    let mut usage = BTreeMap::new();
    let now = 2_000_000_u64;

    // Older command used 3 times 10 days ago vs newer command used 3 times 5 minutes ago.
    usage.insert(
        PaletteCommandId::ExportHtml.stable_key().to_owned(),
        PaletteUsageEntry {
            count: 3,
            last_used_secs: now - 10 * 86_400,
        },
    );
    for _ in 0..3 {
        record_palette_usage(&mut usage, PaletteCommandId::ToggleHistory, now - 300);
    }

    let ranked = rank_palette_commands("", &ctx, &usage, now);
    assert_eq!(
        ranked[0].spec.id,
        PaletteCommandId::ToggleHistory,
        "frequent recent command must rise to slot 0 on empty query"
    );

    // Persisted settings round-trip command_palette_usage cleanly.
    let tmp = TempDir::new().expect("tempdir");
    let settings_path = tmp.path().join("settings.json");
    let settings = AppSettings {
        command_palette_usage: usage.clone(),
        ..AppSettings::default()
    };
    settings
        .save_to_path(&settings_path)
        .expect("save settings");
    let reloaded = AppSettings::load_from_path(&settings_path);
    assert_eq!(reloaded.command_palette_usage, usage);
}

#[test]
fn command_palette_availability_tracks_every_contextual_precondition_boundary() {
    let all_ready = PaletteContext {
        pane_count: 2,
        focused_pane_tab_count: 2,
        undo_depth: 1,
        redo_depth: 1,
        kill_ring_len: 1,
        recent_files_len: 1,
        has_selection: true,
        ..default_ctx(KeymapMode::Cua)
    };
    for id in [
        PaletteCommandId::Cut,
        PaletteCommandId::Copy,
        PaletteCommandId::BrowseKillRing,
        PaletteCommandId::Undo,
        PaletteCommandId::Redo,
        PaletteCommandId::ClearRecentFiles,
        PaletteCommandId::ClosePane,
        PaletteCommandId::KeepOnlyPane,
        PaletteCommandId::FocusNextPane,
        PaletteCommandId::NextTab,
    ] {
        assert_eq!(
            command_unavailable_reason(id, &all_ready),
            None,
            "{id:?} must be runnable when all contextual preconditions hold"
        );
    }

    let none_ready = PaletteContext {
        pane_count: 1,
        focused_pane_tab_count: 1,
        undo_depth: 0,
        redo_depth: 0,
        kill_ring_len: 0,
        recent_files_len: 0,
        has_selection: false,
        ..default_ctx(KeymapMode::Cua)
    };
    let expected = [
        (PaletteCommandId::Cut, "Requires text selection"),
        (PaletteCommandId::Copy, "Requires text selection"),
        (PaletteCommandId::BrowseKillRing, "Kill ring is empty"),
        (PaletteCommandId::Undo, "Nothing to undo"),
        (PaletteCommandId::Redo, "Nothing to redo"),
        (PaletteCommandId::ClearRecentFiles, "No recent files"),
        (PaletteCommandId::ClosePane, "Single pane open"),
        (PaletteCommandId::KeepOnlyPane, "Single pane open"),
        (PaletteCommandId::FocusNextPane, "Single pane open"),
        (PaletteCommandId::NextTab, "Single tab in pane"),
    ];
    for (id, reason) in expected {
        assert_eq!(
            command_unavailable_reason(id, &none_ready),
            Some(reason),
            "{id:?} must explain why it is unavailable"
        );
    }
}

#[test]
fn command_palette_frecency_decay_and_query_boost_obey_recency_and_exact_match_rules() {
    let ctx = default_ctx(KeymapMode::Cua);
    let now = 5_000_000_u64;
    let hour = 3_600_u64;

    // 1. Two fresh uses beat three 96-hour-old uses (half-life decay prevents stale dominance).
    let mut decay_usage = BTreeMap::new();
    decay_usage.insert(
        PaletteCommandId::ExportHtml.stable_key().to_owned(),
        PaletteUsageEntry {
            count: 3,
            last_used_secs: now - 96 * hour,
        },
    );
    decay_usage.insert(
        PaletteCommandId::ExportCslJson.stable_key().to_owned(),
        PaletteUsageEntry {
            count: 2,
            last_used_secs: now,
        },
    );
    let ranked = rank_palette_commands("", &ctx, &decay_usage, now);
    assert_eq!(ranked[0].spec.id, PaletteCommandId::ExportCslJson);
    assert_eq!(ranked[1].spec.id, PaletteCommandId::ExportHtml);

    // 2. One fresh use beats one 24-hour-old use, while three 24-hour-old uses beat one fresh use.
    let mut recency_usage = BTreeMap::new();
    recency_usage.insert(
        PaletteCommandId::ExportBibtex.stable_key().to_owned(),
        PaletteUsageEntry {
            count: 1,
            last_used_secs: now - 24 * hour,
        },
    );
    recency_usage.insert(
        PaletteCommandId::ExportCslJson.stable_key().to_owned(),
        PaletteUsageEntry {
            count: 1,
            last_used_secs: now,
        },
    );
    let ranked_equal_count = rank_palette_commands("", &ctx, &recency_usage, now);
    assert_eq!(
        ranked_equal_count[0].spec.id,
        PaletteCommandId::ExportCslJson
    );
    assert_eq!(
        ranked_equal_count[1].spec.id,
        PaletteCommandId::ExportBibtex
    );

    recency_usage.insert(
        PaletteCommandId::ExportHtml.stable_key().to_owned(),
        PaletteUsageEntry {
            count: 3,
            last_used_secs: now - 24 * hour,
        },
    );
    let ranked_frequent_recent = rank_palette_commands("", &ctx, &recency_usage, now);
    assert_eq!(
        ranked_frequent_recent[0].spec.id,
        PaletteCommandId::ExportHtml,
        "three uses from 24 hours ago must still beat a single fresh use"
    );

    // 3. On a non-empty query ("save"), one stale use of Save As does not hijack exact "Save",
    //    whereas five fresh uses of Save As promote it ahead of unused "Save".
    let mut stale_save_as = BTreeMap::new();
    stale_save_as.insert(
        PaletteCommandId::SaveFileAs.stable_key().to_owned(),
        PaletteUsageEntry {
            count: 1,
            last_used_secs: now - 96 * hour,
        },
    );
    let save_stale = rank_palette_commands("save", &ctx, &stale_save_as, now);
    assert_eq!(
        save_stale[0].spec.id,
        PaletteCommandId::SaveFile,
        "one 96-hour-old use of Save As must not hijack an exact 'save' query"
    );

    let mut heavy_save_as = BTreeMap::new();
    heavy_save_as.insert(
        PaletteCommandId::SaveFileAs.stable_key().to_owned(),
        PaletteUsageEntry {
            count: 5,
            last_used_secs: now,
        },
    );
    let save_heavy = rank_palette_commands("save", &ctx, &heavy_save_as, now);
    assert_eq!(
        save_heavy[0].spec.id,
        PaletteCommandId::SaveFileAs,
        "five fresh uses of Save As must promote it above unused Save on 'save'"
    );
}

#[test]
fn command_palette_shows_unavailable_commands_dimmed_with_reason_and_blocks_execution() {
    let mut ctx = default_ctx(KeymapMode::Cua);
    ctx.has_selection = false;
    ctx.undo_depth = 0;
    ctx.pane_count = 1;
    let empty_usage = BTreeMap::new();

    assert!(command_unavailable_reason(PaletteCommandId::Cut, &ctx).is_some());
    assert!(command_unavailable_reason(PaletteCommandId::Undo, &ctx).is_some());
    assert!(command_unavailable_reason(PaletteCommandId::ClosePane, &ctx).is_some());

    let cut_matches = rank_palette_commands("cut", &ctx, &empty_usage, 1_000_000);
    let cut_row = cut_matches
        .iter()
        .find(|m| m.spec.id == PaletteCommandId::Cut)
        .expect("searching 'cut' must still display Cut dimmed with its reason");
    assert_eq!(
        cut_row.unavailable_reason,
        Some("Requires text selection"),
        "Cut must carry a dimmed unavailability reason without a selection"
    );

    // Searching "pane" surfaces runnable split commands ahead of dimmed Close/Keep/Next pane.
    let pane_matches = rank_palette_commands("pane", &ctx, &empty_usage, 1_000_000);
    assert!(
        pane_matches[0].unavailable_reason.is_none(),
        "runnable pane commands must outrank dimmed unavailable pane commands"
    );

    // Executing an unavailable command via FolioApp is a safe no-op and does not record usage.
    let tmp = TempDir::new().expect("tempdir");
    let doc_path = tmp.path().join("draft.md");
    fs::write(&doc_path, "Untouched paragraph.").expect("write doc");
    let mut app = boot_palette_app(tmp.path().join("settings.json"), vec![doc_path]);
    let before_blocks = app.inspect_ui_state().active_doc_blocks;
    let _ = app.update(Message::Palette(PaletteMessage::Open));
    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::Cut,
    )));
    assert_eq!(app.inspect_ui_state().active_doc_blocks, before_blocks);
    assert!(
        app.inspect_ui_state()
            .persisted_settings
            .command_palette_usage
            .is_empty(),
        "blocked unavailable command must not record frecency usage"
    );
}

#[test]
fn command_palette_panel_commands_smart_toggle_and_switch_tabs_and_filters() {
    let tmp = TempDir::new().expect("tempdir");
    let mut app = boot_palette_app(tmp.path().join("settings.json"), Vec::new());

    // 1. History opens right sidebar to Library filtered to History.
    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::ToggleHistory,
    )));
    let snap = app.inspect_ui_state();
    assert!(snap.panels.right_panel_open);
    assert_eq!(snap.right_drawer_tab, RightDrawer::AllBookmarks);
    assert_eq!(app.active_library_filter(), LibraryFilter::History);

    // 2. Bookmarks switches filter while keeping the right sidebar open.
    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::ToggleBookmarks,
    )));
    assert!(app.inspect_ui_state().panels.right_panel_open);
    assert_eq!(app.active_library_filter(), LibraryFilter::Bookmarks);

    // 3. Running Bookmarks a second time closes the right sidebar cleanly.
    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::ToggleBookmarks,
    )));
    assert!(!app.inspect_ui_state().panels.right_panel_open);

    // 4. Replace opens left sidebar to Search in Replace mode; Search switches to Find;
    //    Search a second time closes the left sidebar.
    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::ToggleReplace,
    )));
    assert!(app.inspect_ui_state().panels.outline_open);
    assert_eq!(app.inspect_ui_state().left_drawer_tab, LeftDrawer::Search);
    assert_eq!(app.search.mode, SearchPanelMode::Replace);

    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::ToggleSearch,
    )));
    assert!(app.inspect_ui_state().panels.outline_open);
    assert_eq!(app.search.mode, SearchPanelMode::Find);

    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::ToggleSearch,
    )));
    assert!(!app.inspect_ui_state().panels.outline_open);

    // 5. Spelling and Outline smart-toggle cleanly.
    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::ToggleSpelling,
    )));
    assert!(app.inspect_ui_state().panels.outline_open);
    assert_eq!(app.inspect_ui_state().left_drawer_tab, LeftDrawer::Spelling);
    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::ToggleOutline,
    )));
    assert!(app.inspect_ui_state().panels.outline_open);
    assert_eq!(app.inspect_ui_state().left_drawer_tab, LeftDrawer::Outline);
    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::ToggleOutline,
    )));
    assert!(!app.inspect_ui_state().panels.outline_open);
    let _ = PanelTarget::Citations;
}

#[test]
fn command_palette_drives_editing_block_workspace_and_settings_commands_via_iced_messages() {
    let tmp = TempDir::new().expect("tempdir");
    let doc_path = tmp.path().join("chapter.md");
    fs::write(&doc_path, "Alpha beta gamma\n\nSecond block").expect("write doc");
    let mut app = boot_palette_app(tmp.path().join("settings.json"), vec![doc_path]);

    // Turn active block into Heading 2.
    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::TurnIntoHeading2,
    )));
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].0,
        BlockType::Heading2
    );

    // Delete forward word ("Alpha ") from start of block 0.
    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::DeleteWordForward,
    )));
    assert!(
        !app.inspect_ui_state().active_doc_blocks[0]
            .1
            .starts_with("Alpha"),
        "DeleteWordForward must remove the first word"
    );

    // Undo restores the deleted word.
    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::Undo,
    )));
    assert!(
        app.inspect_ui_state().active_doc_blocks[0]
            .1
            .starts_with("Alpha")
    );

    // Duplicate block increases block count from 2 to 3; Delete block restores it to 2.
    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::DuplicateBlock,
    )));
    assert_eq!(app.inspect_ui_state().active_doc_blocks.len(), 3);
    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::DeleteBlock,
    )));
    assert_eq!(app.inspect_ui_state().active_doc_blocks.len(), 2);

    // Select current block selects the active block cleanly.
    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::SelectBlock,
    )));
    assert_eq!(app.active_selected_block_count(), 1);

    // Status bar toggle, theme switch, and settings tab jump all work through Message.
    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::ToggleStatusBar,
    )));
    assert!(!app.show_status_bar);

    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::ThemeDarkInk,
    )));
    assert_eq!(app.theme, PaperTheme::DarkInk);

    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::SettingsTypography,
    )));
    assert!(app.inspect_ui_state().overlays.settings_open);
    assert_eq!(app.active_settings_tab(), SettingsTab::Typography);

    // Split pane right creates a second pane cleanly (dismissing Settings via palette open).
    let _ = app.update(Message::Palette(PaletteMessage::Open));
    assert!(!app.inspect_ui_state().overlays.settings_open);
    assert!(app.is_command_palette_open());
    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::SplitPaneRight,
    )));
    assert_eq!(app.inspect_ui_state().panes.len(), 2);
}

#[test]
fn command_palette_spotlight_ui_renders_pills_paths_navigation_and_keymap_hotkeys() {
    use iced::Size;
    use iced_test::{Simulator, selector};

    let tmp = TempDir::new().expect("tempdir");
    let mut app = boot_palette_app(tmp.path().join("settings.json"), Vec::new());

    // CUA mode: Ctrl+Shift+P opens the palette; Alt+X does not.
    assert_eq!(app.keymap_mode, KeymapMode::Cua);
    let _ = app.update(Message::Palette(PaletteMessage::Hotkey(
        PaletteHotkey::AltX,
    )));
    assert!(!app.is_command_palette_open());
    let _ = app.update(Message::Palette(PaletteMessage::Hotkey(
        PaletteHotkey::CtrlShiftP,
    )));
    assert!(app.is_command_palette_open());

    // Typing "replace" renders the Spotlight card, keybinding pill, and small UI path.
    let _ = app.update(Message::Palette(PaletteMessage::QueryChanged(
        "replace".into(),
    )));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim.find(selector::id("command-palette-modal")).is_ok());
        assert!(sim.find(selector::id("command-palette-input")).is_ok());
        assert!(sim.find("Replace").is_ok());
        assert!(sim.find("Ctrl+H").is_ok(), "must show CUA shortcut pill");
        assert!(
            sim.find("Document > Search > Replace").is_ok(),
            "must show UI destination path beneath command name"
        );
        assert!(
            sim.find(selector::id("palette-row-5")).is_err(),
            "Spotlight list must cap rendered rows at 5"
        );
    }

    // ArrowDown + ArrowUp move selection cleanly; Submit runs the highlighted command and closes.
    let _ = app.update(Message::Palette(PaletteMessage::Nav(PaletteNavKey::Down)));
    let _ = app.update(Message::Palette(PaletteMessage::Nav(PaletteNavKey::Up)));
    let _ = app.update(Message::Palette(PaletteMessage::Submit));
    assert!(!app.is_command_palette_open());
    assert!(app.inspect_ui_state().panels.outline_open);
    assert_eq!(app.search.mode, SearchPanelMode::Replace);

    // Emacs mode: Alt+X opens the palette and Escape dismisses it cleanly.
    let _ = app.update(Message::SetKeymap(KeymapMode::Emacs));
    let _ = app.update(Message::Palette(PaletteMessage::Hotkey(
        PaletteHotkey::CtrlShiftP,
    )));
    assert!(!app.is_command_palette_open());
    let _ = app.update(Message::Palette(PaletteMessage::Hotkey(
        PaletteHotkey::AltX,
    )));
    assert!(app.is_command_palette_open());
    let _ = app.update(Message::DismissOverlay);
    assert!(!app.is_command_palette_open());
}

#[test]
fn command_palette_global_hotkeys_ignore_remapped_physical_escape_and_work_from_captured_inputs() {
    use folio_ui::app::map_global_keyboard_event;
    use iced::{Event, Size, event, keyboard, window};
    use iced_test::Simulator;

    // 1. A synthesized/remapped key whose logical key is 'p' or 'x' must never trigger
    //    DismissOverlay merely because its physical scancode is Code::Escape (as with wtype
    //    or XKB Escape remaps), and must open the palette even when a widget captured the event.
    let ctrl_shift_p = Event::Keyboard(keyboard::Event::KeyPressed {
        key: keyboard::Key::Character("p".into()),
        modified_key: keyboard::Key::Character("p".into()),
        physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Escape),
        location: keyboard::Location::Standard,
        modifiers: keyboard::Modifiers::CTRL | keyboard::Modifiers::SHIFT,
        text: Some("\u{10}".into()),
        repeat: false,
    });
    assert!(matches!(
        map_global_keyboard_event(
            ctrl_shift_p.clone(),
            event::Status::Captured,
            window::Id::unique()
        ),
        Some(Message::Palette(PaletteMessage::Hotkey(
            PaletteHotkey::CtrlShiftP
        )))
    ));

    let alt_x = Event::Keyboard(keyboard::Event::KeyPressed {
        key: keyboard::Key::Character("x".into()),
        modified_key: keyboard::Key::Character("x".into()),
        physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Escape),
        location: keyboard::Location::Standard,
        modifiers: keyboard::Modifiers::ALT,
        text: Some("x".into()),
        repeat: false,
    });
    assert!(matches!(
        map_global_keyboard_event(alt_x.clone(), event::Status::Captured, window::Id::unique()),
        Some(Message::Palette(PaletteMessage::Hotkey(
            PaletteHotkey::AltX
        )))
    ));

    // Real Escape (Named::Escape or Unidentified + Code::Escape) still fires DismissOverlay.
    let named_esc = Event::Keyboard(keyboard::Event::KeyPressed {
        key: keyboard::Key::Named(keyboard::key::Named::Escape),
        modified_key: keyboard::Key::Named(keyboard::key::Named::Escape),
        physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Escape),
        location: keyboard::Location::Standard,
        modifiers: keyboard::Modifiers::empty(),
        text: None,
        repeat: false,
    });
    assert!(matches!(
        map_global_keyboard_event(named_esc, event::Status::Ignored, window::Id::unique()),
        Some(Message::DismissOverlay)
    ));
    let unid_esc = Event::Keyboard(keyboard::Event::KeyPressed {
        key: keyboard::Key::Unidentified,
        modified_key: keyboard::Key::Unidentified,
        physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Escape),
        location: keyboard::Location::Standard,
        modifiers: keyboard::Modifiers::empty(),
        text: None,
        repeat: false,
    });
    assert!(matches!(
        map_global_keyboard_event(unid_esc, event::Status::Ignored, window::Id::unique()),
        Some(Message::DismissOverlay)
    ));

    // 2. End-to-end through Simulator + map_global_keyboard_event: pressing Ctrl+Shift+P in CUA
    //    (with editor focused) opens the palette once (no open+close double-fire) and pressing it
    //    again toggles it closed; same for Alt+X in Emacs mode.
    let tmp = TempDir::new().expect("tempdir");
    let mut app = boot_palette_app(tmp.path().join("settings.json"), Vec::new());

    let dispatch_key = |app: &mut FolioApp, ev: Event| {
        let (status, mut msgs) = {
            let mut sim = Simulator::with_size(
                iced::Settings::default(),
                Size::new(1280.0, 800.0),
                app.view(),
            );
            let statuses = sim.simulate([ev.clone()]);
            let status = statuses
                .into_iter()
                .fold(event::Status::Ignored, event::Status::merge);
            (status, sim.into_messages().collect::<Vec<_>>())
        };
        if let Some(g) = map_global_keyboard_event(ev, status, window::Id::unique()) {
            msgs.push(g);
        }
        for m in msgs {
            let _ = app.update(m);
        }
    };

    dispatch_key(&mut app, ctrl_shift_p.clone());
    assert!(
        app.is_command_palette_open(),
        "Ctrl+Shift+P must open the Command Palette in CUA mode without double-firing"
    );
    dispatch_key(&mut app, ctrl_shift_p);
    assert!(
        !app.is_command_palette_open(),
        "second Ctrl+Shift+P must toggle the Command Palette closed"
    );

    let _ = app.update(Message::SetKeymap(KeymapMode::Emacs));
    dispatch_key(&mut app, alt_x.clone());
    assert!(
        app.is_command_palette_open(),
        "Alt+X must open the Command Palette in Emacs mode without double-firing"
    );
    dispatch_key(&mut app, alt_x);
    assert!(
        !app.is_command_palette_open(),
        "second Alt+X must toggle the Command Palette closed"
    );
}
