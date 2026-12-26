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
    PaperTheme, PublishAvailability, RightDrawer, SystemAppearance, ThemePreference,
    command_unavailable_reason,
    rank_palette_commands, record_palette_usage,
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
        metadata_block_count: 0,
        has_selection: true,
        show_status_bar: true,
        spellcheck_enabled: true,
        atproto_publish: PublishAvailability::Unavailable,
        pane_split_policy: folio_ui::command_palette::PaneSplitPolicy::Allowed,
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

    // Fuzzy query for Workbench surfaces ToggleWorkbench with Ctrl+Shift+B.
    let wb = rank_palette_commands("workbench", &cua_ctx, &empty_usage, 1_000_000);
    let wb_entry = wb
        .iter()
        .find(|m| m.spec.id == PaletteCommandId::ToggleWorkbench)
        .expect("workbench query must surface ToggleWorkbench");
    assert_eq!(wb_entry.spec.shortcut_for(KeymapMode::Cua), Some("Ctrl+Shift+B"));
}

#[test]
fn command_palette_toggle_workbench_remembers_and_restores_panel_pair() {
    let tmp = TempDir::new().expect("tempdir");
    let mut app = boot_palette_app(tmp.path().join("settings.json"), vec![]);

    // Given fresh Focus mode (both sidebars closed)
    assert!(!app.settings.panels.outline_open);
    assert!(!app.settings.panels.right_panel_open);

    // When executing ToggleWorkbench from the Command Palette
    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::ToggleWorkbench,
    )));
    // Then both Document and Sources sidebars open
    assert!(app.settings.panels.outline_open);
    assert!(app.settings.panels.right_panel_open);

    // When closing the right sidebar manually so only Document is open, then toggling Workbench
    let _ = app.update(Message::ToggleRightPanel);
    assert!(app.settings.panels.outline_open && !app.settings.panels.right_panel_open);
    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::ToggleWorkbench,
    )));
    // Then Focus mode closes the remaining sidebar and remembers (true, false)
    assert!(!app.settings.panels.outline_open && !app.settings.panels.right_panel_open);
    assert_eq!(app.saved_workbench_panels(), (true, false));

    // When toggling Workbench again, only the remembered left sidebar reopens
    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::ToggleWorkbench,
    )));
    assert!(app.settings.panels.outline_open && !app.settings.panels.right_panel_open);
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
        metadata_block_count: 0,
        has_selection: true,
        atproto_publish: PublishAvailability::Available,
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
        PaletteCommandId::InsertDocumentMetadata,
        PaletteCommandId::PublishStandardSite,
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
        metadata_block_count: 1,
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
        (
            PaletteCommandId::InsertDocumentMetadata,
            "Document already has a metadata block",
        ),
    ];
    for (id, reason) in expected {
        assert_eq!(
            command_unavailable_reason(id, &none_ready),
            Some(reason),
            "{id:?} must explain why it is unavailable"
        );
    }
    assert!(
        command_unavailable_reason(PaletteCommandId::PublishStandardSite, &none_ready).is_some(),
        "PublishStandardSite must be unavailable when ATProto publishing is unavailable"
    );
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
    assert!(!app.settings.show_status_bar);

    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::ThemeDarkInk,
    )));
    assert_eq!(app.settings.theme, ThemePreference::DarkInk);
    assert_eq!(app.active_theme(), PaperTheme::DarkInk);

    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::ThemeSystemOled,
    )));
    assert_eq!(app.settings.theme, ThemePreference::SystemOled);
    assert_eq!(app.active_theme(), PaperTheme::PaperLight);
    let _ = app.update(Message::SystemAppearanceChanged(SystemAppearance::Dark));
    assert_eq!(app.active_theme(), PaperTheme::OledBlack);

    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::ThemeSystemDark,
    )));
    assert_eq!(app.settings.theme, ThemePreference::SystemDark);
    assert_eq!(app.active_theme(), PaperTheme::DarkInk);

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
    assert_eq!(app.settings.keymap_mode, KeymapMode::Cua);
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
    use folio_ui::app::{ShortcutContext, ShortcutDispatch, ShortcutOverlayState, map_global_shortcut};
    use iced::{Event, Size, keyboard};
    use iced_test::Simulator;

    let cua_overlay_ctx = ShortcutContext {
        keymap_mode: KeymapMode::Cua,
        overlay: ShortcutOverlayState::DismissablePopup,
    };
    let emacs_overlay_ctx = ShortcutContext {
        keymap_mode: KeymapMode::Emacs,
        overlay: ShortcutOverlayState::DismissablePopup,
    };

    // 1. A synthesized/remapped key whose logical key is 'p' or 'x' must never trigger
    //    DismissOverlay merely because its physical scancode is Code::Escape (as with wtype
    //    or XKB Escape remaps), and must intercept before child widgets see the event.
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
        map_global_shortcut(&ctrl_shift_p, cua_overlay_ctx),
        ShortcutDispatch::Intercept(Message::Palette(PaletteMessage::Hotkey(
            PaletteHotkey::CtrlShiftP
        )))
    ));
    assert!(matches!(
        map_global_shortcut(&ctrl_shift_p, emacs_overlay_ctx),
        ShortcutDispatch::PassThrough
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
        map_global_shortcut(&alt_x, emacs_overlay_ctx),
        ShortcutDispatch::Intercept(Message::Palette(PaletteMessage::Hotkey(
            PaletteHotkey::AltX
        )))
    ));
    assert!(matches!(
        map_global_shortcut(&alt_x, cua_overlay_ctx),
        ShortcutDispatch::PassThrough
    ));

    // Real Escape (Named::Escape or Unidentified + Code::Escape) fires DismissOverlay when an
    // overlay is open, and passes through when no overlay is open.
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
        map_global_shortcut(&named_esc, cua_overlay_ctx),
        ShortcutDispatch::Intercept(Message::DismissOverlay)
    ));
    let no_overlay_ctx = ShortcutContext {
        keymap_mode: KeymapMode::Cua,
        overlay: ShortcutOverlayState::None,
    };
    assert!(matches!(
        map_global_shortcut(&named_esc, no_overlay_ctx),
        ShortcutDispatch::PassThrough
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
        map_global_shortcut(&unid_esc, cua_overlay_ctx),
        ShortcutDispatch::Intercept(Message::DismissOverlay)
    ));

    // 2. End-to-end directly through Simulator (FolioApp::view()'s GlobalShortcutLayer, with ZERO
    //    manual subscription shim): pressing Ctrl+Shift+P in CUA opens the palette once and
    //    pressing it again toggles it closed; same for Alt+X in Emacs mode.
    let tmp = TempDir::new().expect("tempdir");
    let mut app = boot_palette_app(tmp.path().join("settings.json"), Vec::new());

    let dispatch_key = |app: &mut FolioApp, ev: Event| {
        let msgs: Vec<Message> = {
            let mut sim = Simulator::with_size(
                iced::Settings::default(),
                Size::new(1280.0, 800.0),
                app.view(),
            );
            let _ = sim.simulate([ev]);
            sim.into_messages().collect()
        };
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

fn simulate_key_through_view(
    app: &mut FolioApp,
    focus_id: Option<&str>,
    ev: iced::Event,
) -> Vec<Message> {
    use iced::{Event, Size, keyboard};
    use iced_test::Simulator;

    let mods = match &ev {
        Event::Keyboard(keyboard::Event::KeyPressed { modifiers, .. }) => *modifiers,
        _ => keyboard::Modifiers::empty(),
    };
    let mut sim = Simulator::with_size(
        iced::Settings::default(),
        Size::new(1280.0, 800.0),
        app.view(),
    );
    if let Some(id_str) = focus_id {
        sim.click(iced_test::selector::id(id_str.to_owned()))
            .unwrap_or_else(|e| panic!("click {id_str:?} failed: {e:?}"));
    }
    if !mods.is_empty() {
        let _ = sim.simulate([Event::Keyboard(keyboard::Event::ModifiersChanged(mods))]);
    }
    let _ = sim.simulate([ev]);
    sim.into_messages().collect()
}

fn dispatch_key_through_view(app: &mut FolioApp, focus_id: Option<&str>, ev: iced::Event) {
    for msg in simulate_key_through_view(app, focus_id, ev) {
        let _ = app.update(msg);
    }
}

fn cua_palette_key(repeat: bool) -> iced::Event {
    use iced::{Event, keyboard};
    Event::Keyboard(keyboard::Event::KeyPressed {
        key: keyboard::Key::Character("p".into()),
        modified_key: keyboard::Key::Character("P".into()),
        physical_key: keyboard::key::Physical::Code(keyboard::key::Code::KeyP),
        location: keyboard::Location::Standard,
        modifiers: keyboard::Modifiers::CTRL | keyboard::Modifiers::SHIFT,
        text: Some("\u{10}".into()),
        repeat,
    })
}

fn emacs_palette_key(repeat: bool) -> iced::Event {
    use iced::{Event, keyboard};
    Event::Keyboard(keyboard::Event::KeyPressed {
        key: keyboard::Key::Character("x".into()),
        modified_key: keyboard::Key::Character("x".into()),
        physical_key: keyboard::key::Physical::Code(keyboard::key::Code::KeyX),
        location: keyboard::Location::Standard,
        modifiers: keyboard::Modifiers::ALT,
        text: Some("x".into()),
        repeat,
    })
}

#[test]
fn view_root_intercepts_cua_palette_hotkey_from_search_bookmarks_and_settings_without_repeat_flicker()
{
    use iced::{Event, keyboard};

    let tmp = TempDir::new().expect("tempdir");
    let mut app = boot_palette_app(tmp.path().join("settings.json"), Vec::new());

    // 1. Focused search-query-input in CUA mode: opens palette and keeps search.query untouched.
    let _ = app.update(Message::OpenSearchPanel { replace: false });
    let _ = app.update(Message::SearchQueryChanged("folio".into()));
    dispatch_key_through_view(&mut app, Some("search-query-input"), cua_palette_key(false));
    assert!(
        app.is_command_palette_open(),
        "Ctrl+Shift+P from focused search-query-input must open Command Palette via FolioApp::view()"
    );
    assert_eq!(app.search.query, "folio");

    // 2. Held-key repeat on Ctrl+Shift+P while palette is open must be suppressed (no flicker).
    dispatch_key_through_view(
        &mut app,
        Some("command-palette-input"),
        cua_palette_key(true),
    );
    assert!(app.is_command_palette_open());

    // 3. Non-repeat Ctrl+Shift+P while command-palette-input is focused toggles palette closed.
    dispatch_key_through_view(
        &mut app,
        Some("command-palette-input"),
        cua_palette_key(false),
    );
    assert!(!app.is_command_palette_open());

    // 4. Focused bookmarks-search + non-Latin layout fallback (physical Code::KeyP) opens palette.
    let _ = app.update(Message::SelectRightDrawer(
        folio_ui::app::RightDrawer::AllBookmarks,
    ));
    let non_latin_csp = Event::Keyboard(keyboard::Event::KeyPressed {
        key: keyboard::Key::Character("з".into()),
        modified_key: keyboard::Key::Character("З".into()),
        physical_key: keyboard::key::Physical::Code(keyboard::key::Code::KeyP),
        location: keyboard::Location::Standard,
        modifiers: keyboard::Modifiers::CTRL | keyboard::Modifiers::SHIFT,
        text: None,
        repeat: false,
    });
    dispatch_key_through_view(&mut app, Some("bookmarks-search"), non_latin_csp);
    assert!(app.is_command_palette_open());
    let _ = app.update(Message::Palette(PaletteMessage::Close));

    // 5. Settings modal open (non-editor focus): Ctrl+Shift+P dismisses Settings and opens palette.
    let _ = app.update(Message::OpenSettingsTab(
        folio_ui::app::SettingsTab::Typography,
    ));
    dispatch_key_through_view(&mut app, None, cua_palette_key(false));
    assert!(app.is_command_palette_open());
    assert!(!app.inspect_ui_state().overlays.settings_open);
}

#[test]
fn view_root_intercepts_emacs_alt_x_before_text_input_without_leaking_x() {
    use iced::{Event, keyboard};

    let tmp = TempDir::new().expect("tempdir");
    let mut app = boot_palette_app(tmp.path().join("settings.json"), Vec::new());
    let _ = app.update(Message::SetKeymap(KeymapMode::Emacs));

    // 1. Focused search-query-input: Alt+X with text: Some("x") opens palette and does NOT append 'x'.
    let _ = app.update(Message::OpenSearchPanel { replace: false });
    let _ = app.update(Message::SearchQueryChanged("hi".into()));
    dispatch_key_through_view(
        &mut app,
        Some("search-query-input"),
        emacs_palette_key(false),
    );
    assert!(app.is_command_palette_open());
    assert_eq!(
        app.search.query, "hi",
        "Alt+X must be intercepted before text_input so 'x' never leaks into search-query-input"
    );

    // 2. Held Alt+X repeat while command-palette-input is focused neither closes nor leaks 'x'.
    dispatch_key_through_view(
        &mut app,
        Some("command-palette-input"),
        emacs_palette_key(true),
    );
    assert!(app.is_command_palette_open());
    assert_eq!(app.active_command_palette_snapshot().expect("open").0, "");

    // 3. Unidentified key with physical Code::KeyX + Alt toggles closed cleanly.
    let unid_alt_x = Event::Keyboard(keyboard::Event::KeyPressed {
        key: keyboard::Key::Unidentified,
        modified_key: keyboard::Key::Unidentified,
        physical_key: keyboard::key::Physical::Code(keyboard::key::Code::KeyX),
        location: keyboard::Location::Standard,
        modifiers: keyboard::Modifiers::ALT,
        text: None,
        repeat: false,
    });
    dispatch_key_through_view(&mut app, None, unid_alt_x);
    assert!(!app.is_command_palette_open());
}

#[test]
fn view_root_intercepts_shortcuts_with_open_pick_list_overlay_and_routes_escape_and_nav_cleanly() {
    use iced::{Event, Size, keyboard};
    use iced_test::Simulator;

    let tmp = TempDir::new().expect("tempdir");
    let mut app = boot_palette_app(tmp.path().join("settings.json"), Vec::new());

    // 1. Settings -> Typography with Font family pick_list overlay open inside Simulator.
    let _ = app.update(Message::OpenSettingsTab(
        folio_ui::app::SettingsTab::Typography,
    ));
    let overlay_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        let label_bounds = sim.find("Font family").expect("find Font family").bounds();
        sim.point_at(iced::Point::new(
            label_bounds.x + 40.0,
            label_bounds.y + label_bounds.height + 18.0,
        ));
        let _ = sim.simulate(iced_test::simulator::click());
        let _ = sim.simulate([
            Event::Keyboard(keyboard::Event::ModifiersChanged(
                keyboard::Modifiers::CTRL | keyboard::Modifiers::SHIFT,
            )),
            cua_palette_key(false),
        ]);
        sim.into_messages().collect()
    };
    for msg in overlay_msgs {
        let _ = app.update(msg);
    }
    assert!(app.is_command_palette_open());
    assert!(!app.inspect_ui_state().overlays.settings_open);

    // 2. ArrowDown advances Command Palette selection and Escape dismisses it synchronously.
    let arrow_down = Event::Keyboard(keyboard::Event::KeyPressed {
        key: keyboard::Key::Named(keyboard::key::Named::ArrowDown),
        modified_key: keyboard::Key::Named(keyboard::key::Named::ArrowDown),
        physical_key: keyboard::key::Physical::Code(keyboard::key::Code::ArrowDown),
        location: keyboard::Location::Standard,
        modifiers: keyboard::Modifiers::empty(),
        text: None,
        repeat: false,
    });
    dispatch_key_through_view(&mut app, None, arrow_down);
    assert_eq!(app.active_command_palette_snapshot().expect("open").1, 1);

    let esc = Event::Keyboard(keyboard::Event::KeyPressed {
        key: keyboard::Key::Named(keyboard::key::Named::Escape),
        modified_key: keyboard::Key::Named(keyboard::key::Named::Escape),
        physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Escape),
        location: keyboard::Location::Standard,
        modifiers: keyboard::Modifiers::empty(),
        text: None,
        repeat: false,
    });
    dispatch_key_through_view(&mut app, None, esc.clone());
    assert!(!app.is_command_palette_open());

    // 3. With no overlay open, Escape passes through to blur focused search-query-input.
    let _ = app.update(Message::OpenSearchPanel { replace: false });
    let _ = app.update(Message::SearchQueryChanged("keep".into()));
    let passthrough_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        sim.click(iced_test::selector::id("search-query-input"))
            .expect("click search-query-input");
        let _ = sim.simulate([esc]);
        sim.typewrite("zzz");
        sim.into_messages().collect()
    };
    for msg in passthrough_msgs {
        let _ = app.update(msg);
    }
    assert_eq!(app.search.query, "keep");

    // 4. Ctrl+H publishes OpenSearchPanel(replace=true) exactly once through FolioApp::view().
    let _ = app.update(Message::ToggleOutline);
    let ctrl_h = Event::Keyboard(keyboard::Event::KeyPressed {
        key: keyboard::Key::Character("h".into()),
        modified_key: keyboard::Key::Character("h".into()),
        physical_key: keyboard::key::Physical::Code(keyboard::key::Code::KeyH),
        location: keyboard::Location::Standard,
        modifiers: keyboard::Modifiers::CTRL,
        text: Some("\u{08}".into()),
        repeat: false,
    });
    let ctrl_h_msgs = simulate_key_through_view(&mut app, None, ctrl_h);
    let open_replace_count = ctrl_h_msgs
        .iter()
        .filter(|m| matches!(m, Message::OpenSearchPanel { replace: true }))
        .count();
    assert_eq!(open_replace_count, 1);
    for msg in ctrl_h_msgs {
        let _ = app.update(msg);
    }
    assert!(app.inspect_ui_state().panels.outline_open);
    assert_eq!(app.search.mode, SearchPanelMode::Replace);
}

#[test]
fn global_shortcut_overlay_forwards_pick_list_option_clicks() {
    use folio_typo::ArticleFont;
    use iced::Size;
    use iced_test::Simulator;

    let tmp = TempDir::new().expect("tempdir");
    let mut app = boot_palette_app(tmp.path().join("settings.json"), Vec::new());
    let _ = app.update(Message::OpenSettingsTab(SettingsTab::Typography));

    let msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        let label_bounds = sim.find("Font family").expect("find Font family").bounds();
        // Open the Font family pick_list overlay, then click the 4th option ("Iosevka Etoile")
        // inside the open dropdown menu rendered by GlobalShortcutOverlay.
        sim.point_at(iced::Point::new(
            label_bounds.x + 40.0,
            label_bounds.y + label_bounds.height + 18.0,
        ));
        let _ = sim.simulate(iced_test::simulator::click());
        let option_pos = iced::Point::new(
            label_bounds.x + 40.0,
            label_bounds.y + label_bounds.height + 34.0 + 3.5 * 26.0,
        );
        sim.point_at(option_pos);
        let _ = sim.simulate([iced::Event::Mouse(iced::mouse::Event::CursorMoved {
            position: option_pos,
        })]);
        let _ = sim.simulate(iced_test::simulator::click());
        sim.into_messages().collect()
    };
    for msg in msgs {
        let _ = app.update(msg);
    }
    assert_ne!(
        app.inspect_ui_state().persisted_settings.article_font,
        ArticleFont::IaWriterQuattro,
        "GlobalShortcutLayer::overlay and GlobalShortcutOverlay::update must forward pick_list clicks"
    );
}

#[test]
fn has_dismissable_overlay_tracks_every_dismissable_modal_and_popup() {
    use folio_cite::{BookmarkCitation, CitationKind, CitationStore, SourceKind};
    use folio_core::{DocPos, EditorCommand, Key, KeyStroke, Modifiers};
    use folio_ui::DocumentSignal;

    let tmp = TempDir::new().expect("tempdir");
    let db_path = tmp.path().join("citations.db");
    {
        let mut store = CitationStore::open(&db_path).expect("open citation store");
        store
            .upsert_manual_citation(&BookmarkCitation {
                id: 1,
                cite_key: "kant1781".into(),
                title: "Critique of Pure Reason".into(),
                url: "https://example.org/kant".into(),
                folder: "Philosophy".into(),
                firefox_tags: Vec::new(),
                authors: vec!["Immanuel Kant".into()],
                date: Some("1781".into()),
                publisher: None,
                doi: None,
                entry_type: CitationKind::Book,
                container_title: None,
                volume: None,
                issue: None,
                pages: None,
                accessed_at: "2026-12-01".into(),
                enriched: true,
                is_bookmark: true,
                visit_count: 1,
                last_visit_secs: 1_700_000_000,
                frecency: 100,
                source: SourceKind::Bookmark,
                used_in_docs: Vec::new(),
            })
            .expect("seed citation");
    }
    let (mut app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict: shared_spell_dict(),
        personal_dict: PersonalDictionary::default(),
        cli_paths: Vec::new(),
        settings_path: Some(tmp.path().join("settings.json")),
        citations_db_path: Some(db_path),
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    let pane = app.inspect_ui_state().focused_pane;
    assert!(!app.shortcut_context().has_dismissable_overlay());

    let esc = iced::Event::Keyboard(iced::keyboard::Event::KeyPressed {
        key: iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape),
        modified_key: iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape),
        physical_key: iced::keyboard::key::Physical::Code(iced::keyboard::key::Code::Escape),
        location: iced::keyboard::Location::Standard,
        modifiers: iced::keyboard::Modifiers::empty(),
        text: None,
        repeat: false,
    });

    type OverlayOp = (&'static str, Box<dyn Fn(&mut FolioApp)>);
    let open_ops: Vec<OverlayOp> = vec![
        ("file_menu", Box::new(|a| { let _ = a.update(Message::ToggleFileMenu); })),
        ("editing_citation", Box::new(|a| { let _ = a.update(Message::OpenCitationEditor("kant1781".into())); })),
        ("block_menu", Box::new(move |a| {
            let _ = a.update(Message::BlockGripperPress(pane, 0, 20.0, 20.0));
            let _ = a.update(Message::BlockDragRelease);
        })),
        ("context_menu", Box::new(move |a| {
            let _ = a.update(Message::Document(DocumentSignal::ContextMenuRequested {
                pane_id: pane.0,
                window_x: 40.0,
                window_y: 80.0,
                has_selection: false,
                click_pos: DocPos::new(0, 0),
            }));
        })),
        ("insert_picker", Box::new(move |a| {
            let _ = a.update(Message::OpenInsertPicker(pane, 0, 20.0, 20.0));
        })),
        ("command_palette", Box::new(|a| { let _ = a.update(Message::Palette(PaletteMessage::Open)); })),
        ("kill_ring_picker", Box::new(move |a| {
            let _ = a.update(Message::Document(DocumentSignal::AppCommand {
                pane_id: pane.0,
                command: EditorCommand::BrowseKillRing,
            }));
        })),
        ("settings", Box::new(|a| { let _ = a.update(Message::ToggleSettings); })),
        ("autocomplete", Box::new(|a| {
            a.set_active_cursor_and_mark(DocPos::new(0, 0), None);
            for ch in "[@ka".chars() {
                a.dispatch_editor_key_stroke(KeyStroke::new(Key::Char(ch), Modifiers::NONE));
            }
        })),
    ];

    for (name, open) in open_ops {
        open(&mut app);
        assert!(
            app.shortcut_context().has_dismissable_overlay(),
            "overlay {name} must set has_dismissable_overlay=true"
        );
        dispatch_key_through_view(&mut app, None, esc.clone());
        assert!(
            !app.shortcut_context().has_dismissable_overlay(),
            "Escape via FolioApp::view() must dismiss overlay {name}"
        );
    }
}

fn kp(
    key: iced::keyboard::Key,
    modified_key: iced::keyboard::Key,
    physical_key: iced::keyboard::key::Physical,
    modifiers: iced::keyboard::Modifiers,
    text: Option<&str>,
) -> iced::Event {
    iced::Event::Keyboard(iced::keyboard::Event::KeyPressed {
        key,
        modified_key,
        physical_key,
        location: iced::keyboard::Location::Standard,
        modifiers,
        text: text.map(Into::into),
        repeat: false,
    })
}

#[test]
fn global_shortcut_classifier_locks_shift_block_menu_and_escape_boundaries() {
    use folio_ui::app::{ShortcutContext, ShortcutDispatch, ShortcutOverlayState, map_global_shortcut};
    use iced::{Event, keyboard, keyboard::key::{Code, Named, Physical}};

    let base_ctx = ShortcutContext {
        keymap_mode: KeymapMode::Cua,
        overlay: ShortcutOverlayState::None,
    };
    let overlay_ctx = ShortcutContext {
        overlay: ShortcutOverlayState::DismissablePopup,
        ..base_ctx
    };
    let block_menu_ctx = ShortcutContext {
        overlay: ShortcutOverlayState::PaletteLike {
            empty_block_menu: true,
        },
        ..base_ctx
    };

    assert!(matches!(
        map_global_shortcut(
            &Event::Keyboard(keyboard::Event::ModifiersChanged(keyboard::Modifiers::SHIFT)),
            base_ctx
        ),
        ShortcutDispatch::Observe(Message::ShiftHeldChanged(true))
    ));
    assert!(matches!(
        map_global_shortcut(
            &kp(keyboard::Key::Named(Named::Shift), keyboard::Key::Named(Named::Shift), Physical::Code(Code::ShiftLeft), keyboard::Modifiers::SHIFT, None),
            base_ctx
        ),
        ShortcutDispatch::Observe(Message::ShiftHeldChanged(true))
    ));
    assert!(matches!(
        map_global_shortcut(
            &Event::Keyboard(keyboard::Event::KeyReleased {
                key: keyboard::Key::Named(Named::Shift),
                modified_key: keyboard::Key::Named(Named::Shift),
                physical_key: Physical::Code(Code::ShiftLeft),
                location: keyboard::Location::Standard,
                modifiers: keyboard::Modifiers::empty(),
            }),
            base_ctx
        ),
        ShortcutDispatch::Observe(Message::ShiftHeldChanged(false))
    ));

    let bs = kp(keyboard::Key::Named(Named::Backspace), keyboard::Key::Named(Named::Backspace), Physical::Code(Code::Backspace), keyboard::Modifiers::empty(), None);
    let del = kp(keyboard::Key::Named(Named::Delete), keyboard::Key::Named(Named::Delete), Physical::Code(Code::Delete), keyboard::Modifiers::empty(), None);
    assert!(matches!(map_global_shortcut(&bs, block_menu_ctx), ShortcutDispatch::Intercept(Message::DeleteSelectedBlocks)));
    assert!(matches!(map_global_shortcut(&del, block_menu_ctx), ShortcutDispatch::Intercept(Message::DeleteSelectedBlocks)));
    assert!(matches!(map_global_shortcut(&bs, base_ctx), ShortcutDispatch::PassThrough));
    assert!(matches!(map_global_shortcut(&del, base_ctx), ShortcutDispatch::PassThrough));

    assert!(matches!(
        map_global_shortcut(&kp(keyboard::Key::Character("a".into()), keyboard::Key::Named(Named::Escape), Physical::Code(Code::KeyA), keyboard::Modifiers::empty(), None), overlay_ctx),
        ShortcutDispatch::Intercept(Message::DismissOverlay)
    ));
    assert!(matches!(
        map_global_shortcut(&kp(keyboard::Key::Character("a".into()), keyboard::Key::Character("a".into()), Physical::Code(Code::KeyA), keyboard::Modifiers::empty(), Some("\u{1b}")), overlay_ctx),
        ShortcutDispatch::Intercept(Message::DismissOverlay)
    ));
    assert!(matches!(
        map_global_shortcut(&kp(keyboard::Key::Unidentified, keyboard::Key::Character("a".into()), Physical::Code(Code::Escape), keyboard::Modifiers::empty(), None), overlay_ctx),
        ShortcutDispatch::PassThrough
    ));
    assert!(matches!(
        map_global_shortcut(&kp(keyboard::Key::Character("a".into()), keyboard::Key::Unidentified, Physical::Code(Code::Escape), keyboard::Modifiers::empty(), None), overlay_ctx),
        ShortcutDispatch::PassThrough
    ));
}

#[test]
fn global_shortcut_classifier_locks_function_key_boundaries() {
    use folio_ui::app::{ShortcutContext, ShortcutDispatch, ShortcutOverlayState, map_global_shortcut};
    use iced::{keyboard, keyboard::key::{Code, Named, Physical}};

    let base_ctx = ShortcutContext {
        keymap_mode: KeymapMode::Cua,
        overlay: ShortcutOverlayState::None,
    };

    for mods in [keyboard::Modifiers::CTRL, keyboard::Modifiers::ALT, keyboard::Modifiers::LOGO] {
        assert!(matches!(
            map_global_shortcut(&kp(keyboard::Key::Named(Named::F3), keyboard::Key::Named(Named::F3), Physical::Code(Code::F3), mods, None), base_ctx),
            ShortcutDispatch::PassThrough
        ));
    }
    assert!(matches!(
        map_global_shortcut(&kp(keyboard::Key::Character("a".into()), keyboard::Key::Named(Named::F3), Physical::Code(Code::KeyA), keyboard::Modifiers::empty(), None), base_ctx),
        ShortcutDispatch::Intercept(Message::StepSearchMatch { forward: true })
    ));
    assert!(matches!(
        map_global_shortcut(&kp(keyboard::Key::Unidentified, keyboard::Key::Unidentified, Physical::Code(Code::F3), keyboard::Modifiers::empty(), None), base_ctx),
        ShortcutDispatch::Intercept(Message::StepSearchMatch { forward: true })
    ));
    assert!(matches!(
        map_global_shortcut(&kp(keyboard::Key::Character("a".into()), keyboard::Key::Unidentified, Physical::Code(Code::F3), keyboard::Modifiers::empty(), None), base_ctx),
        ShortcutDispatch::PassThrough
    ));
    assert!(matches!(
        map_global_shortcut(&kp(keyboard::Key::Character("a".into()), keyboard::Key::Named(Named::F7), Physical::Code(Code::KeyA), keyboard::Modifiers::empty(), None), base_ctx),
        ShortcutDispatch::Intercept(Message::StepSpellingIssue { forward: true })
    ));
    assert!(matches!(
        map_global_shortcut(&kp(keyboard::Key::Character("a".into()), keyboard::Key::Character("a".into()), Physical::Code(Code::F7), keyboard::Modifiers::empty(), None), base_ctx),
        ShortcutDispatch::PassThrough
    ));
}

#[test]
fn global_shortcut_classifier_locks_palette_hotkey_and_letter_boundaries() {
    use folio_ui::app::{ShortcutContext, ShortcutDispatch, ShortcutOverlayState, map_global_shortcut};
    use iced::{keyboard, keyboard::key::{Code, Physical}};

    let cua = ShortcutContext {
        keymap_mode: KeymapMode::Cua,
        overlay: ShortcutOverlayState::None,
    };
    let emacs = ShortcutContext {
        keymap_mode: KeymapMode::Emacs,
        ..cua
    };

    let csp_mods = keyboard::Modifiers::CTRL | keyboard::Modifiers::SHIFT;
    assert!(matches!(
        map_global_shortcut(&kp(keyboard::Key::Character("pp".into()), keyboard::Key::Character("PP".into()), Physical::Code(Code::KeyA), csp_mods, None), cua),
        ShortcutDispatch::PassThrough
    ));
    assert!(matches!(
        map_global_shortcut(&kp(keyboard::Key::Unidentified, keyboard::Key::Character("P".into()), Physical::Code(Code::KeyA), csp_mods, None), cua),
        ShortcutDispatch::Intercept(Message::Palette(PaletteMessage::Hotkey(PaletteHotkey::CtrlShiftP)))
    ));
    assert!(matches!(
        map_global_shortcut(&kp(keyboard::Key::Unidentified, keyboard::Key::Character("a".into()), Physical::Code(Code::KeyP), csp_mods, None), cua),
        ShortcutDispatch::PassThrough
    ));
    assert!(matches!(
        map_global_shortcut(&kp(keyboard::Key::Character("a".into()), keyboard::Key::Unidentified, Physical::Code(Code::KeyP), csp_mods, None), cua),
        ShortcutDispatch::PassThrough
    ));

    let key_p = |m| kp(keyboard::Key::Character("p".into()), keyboard::Key::Character("P".into()), Physical::Code(Code::KeyP), m, None);
    assert!(matches!(
        map_global_shortcut(&key_p(keyboard::Modifiers::LOGO | keyboard::Modifiers::SHIFT), cua),
        ShortcutDispatch::Intercept(Message::Palette(PaletteMessage::Hotkey(PaletteHotkey::CtrlShiftP)))
    ));
    for bad in [
        keyboard::Modifiers::CTRL,
        keyboard::Modifiers::SHIFT,
        keyboard::Modifiers::CTRL | keyboard::Modifiers::SHIFT | keyboard::Modifiers::ALT,
    ] {
        assert!(matches!(map_global_shortcut(&key_p(bad), cua), ShortcutDispatch::PassThrough));
    }

    let key_x = |m| kp(keyboard::Key::Character("x".into()), keyboard::Key::Character("x".into()), Physical::Code(Code::KeyX), m, None);
    for bad in [
        keyboard::Modifiers::empty(),
        keyboard::Modifiers::ALT | keyboard::Modifiers::CTRL,
        keyboard::Modifiers::ALT | keyboard::Modifiers::LOGO,
        keyboard::Modifiers::ALT | keyboard::Modifiers::SHIFT,
    ] {
        assert!(matches!(map_global_shortcut(&key_x(bad), emacs), ShortcutDispatch::PassThrough));
    }
}

#[test]
fn global_shortcut_classifier_locks_palette_navigation_boundaries() {
    use folio_ui::app::{ShortcutContext, ShortcutDispatch, ShortcutOverlayState, map_global_shortcut};
    use iced::{keyboard, keyboard::key::{Code, Named, Physical}};

    let cua = ShortcutContext {
        keymap_mode: KeymapMode::Cua,
        overlay: ShortcutOverlayState::None,
    };
    let palette_cua = ShortcutContext {
        overlay: ShortcutOverlayState::PaletteLike {
            empty_block_menu: false,
        },
        ..cua
    };
    let palette_emacs = ShortcutContext {
        keymap_mode: KeymapMode::Emacs,
        ..palette_cua
    };

    let arrow_up = |m| kp(keyboard::Key::Named(Named::ArrowUp), keyboard::Key::Named(Named::ArrowUp), Physical::Code(Code::ArrowUp), m, None);
    assert!(matches!(map_global_shortcut(&arrow_up(keyboard::Modifiers::empty()), palette_cua), ShortcutDispatch::Intercept(Message::Palette(PaletteMessage::Nav(PaletteNavKey::Up)))));
    assert!(matches!(map_global_shortcut(&arrow_up(keyboard::Modifiers::empty()), cua), ShortcutDispatch::PassThrough));
    for bad in [keyboard::Modifiers::CTRL, keyboard::Modifiers::ALT, keyboard::Modifiers::LOGO] {
        assert!(matches!(map_global_shortcut(&arrow_up(bad), palette_cua), ShortcutDispatch::PassThrough));
    }

    let key_p = |m| kp(keyboard::Key::Character("p".into()), keyboard::Key::Character("P".into()), Physical::Code(Code::KeyP), m, None);
    assert!(matches!(map_global_shortcut(&key_p(keyboard::Modifiers::CTRL), palette_cua), ShortcutDispatch::Intercept(Message::Palette(PaletteMessage::Nav(PaletteNavKey::Up)))));
    let key_n = kp(keyboard::Key::Character("n".into()), keyboard::Key::Character("n".into()), Physical::Code(Code::KeyN), keyboard::Modifiers::CTRL, None);
    let key_g = kp(keyboard::Key::Character("g".into()), keyboard::Key::Character("g".into()), Physical::Code(Code::KeyG), keyboard::Modifiers::CTRL, None);
    assert!(matches!(map_global_shortcut(&key_n, palette_cua), ShortcutDispatch::Intercept(Message::Palette(PaletteMessage::Nav(PaletteNavKey::Down)))));
    assert!(matches!(map_global_shortcut(&key_g, palette_cua), ShortcutDispatch::Intercept(Message::Palette(PaletteMessage::Nav(PaletteNavKey::Cancel)))));

    for bad in [
        keyboard::Modifiers::empty(),
        keyboard::Modifiers::CTRL | keyboard::Modifiers::ALT,
        keyboard::Modifiers::CTRL | keyboard::Modifiers::LOGO,
        keyboard::Modifiers::CTRL | keyboard::Modifiers::SHIFT,
    ] {
        assert!(matches!(map_global_shortcut(&key_p(bad), palette_emacs), ShortcutDispatch::PassThrough));
    }
}

#[test]
fn command_palette_surfaces_and_executes_screenplay_turn_into_dual_and_alt_commands() {
    let ctx = default_ctx(KeymapMode::Cua);
    let empty_usage = BTreeMap::new();

    for (id, expected_label) in [
        (PaletteCommandId::TurnIntoSceneHeading, "Turn Block Into Scene Heading"),
        (PaletteCommandId::TurnIntoAction, "Turn Block Into Action"),
        (PaletteCommandId::TurnIntoCharacter, "Turn Block Into Character"),
        (PaletteCommandId::TurnIntoParenthetical, "Turn Block Into Parenthetical"),
        (PaletteCommandId::TurnIntoDialogue, "Turn Block Into Dialogue"),
        (PaletteCommandId::TurnIntoTransition, "Turn Block Into Transition"),
        (PaletteCommandId::TurnIntoShot, "Turn Block Into Shot"),
        (PaletteCommandId::ToggleDualDialogue, "Toggle Dual Dialogue"),
        (PaletteCommandId::AddAltLine, "Save Current Line as Alt"),
        (PaletteCommandId::CycleNextAltLine, "Cycle Next Alt Line"),
        (PaletteCommandId::CyclePrevAltLine, "Cycle Previous Alt Line"),
    ] {
        assert_eq!(id.spec().label, expected_label);
        let hits = rank_palette_commands(expected_label, &ctx, &empty_usage, 1_000_000);
        assert!(
            hits.iter().any(|h| h.spec.id == id),
            "palette query {expected_label:?} must surface {id:?}, got {:?}",
            hits.iter().map(|h| h.spec.id).collect::<Vec<_>>()
        );
    }

    // Execute TurnIntoSceneHeading from a plain prose block via the Command Palette.
    let tmp = TempDir::new().expect("tempdir");
    let draft = tmp.path().join("prose.md");
    fs::write(&draft, "Opening prose paragraph.").expect("write draft");
    let mut app = boot_palette_app(tmp.path().join("settings.json"), vec![draft]);

    let _ = app.update(Message::Palette(PaletteMessage::Open));
    let _ = app.update(Message::Palette(PaletteMessage::QueryChanged(
        "Turn Block Into Scene Heading".into(),
    )));
    let _ = app.update(Message::Palette(PaletteMessage::Submit));
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].0,
        BlockType::SceneHeading,
        "TurnIntoSceneHeading must convert a prose block into SceneHeading via Command Palette"
    );

    // Save Current Line as Alt via Command Palette, edit block, and cycle back with Cycle Next Alt Line.
    let _ = app.update(Message::Palette(PaletteMessage::Open));
    let _ = app.update(Message::Palette(PaletteMessage::QueryChanged(
        "Save Current Line as Alt".into(),
    )));
    let _ = app.update(Message::Palette(PaletteMessage::Submit));
    assert_eq!(
        app.inspect_ui_state().active_doc_block_annotations[0]
            .comments()
            .len(),
        1,
        "Save Current Line as Alt must store an Alt comment"
    );
    app.type_in_block_at(0, 0, "REVISED ");
    let _ = app.update(Message::Palette(PaletteMessage::Open));
    let _ = app.update(Message::Palette(PaletteMessage::QueryChanged(
        "Cycle Next Alt Line".into(),
    )));
    let _ = app.update(Message::Palette(PaletteMessage::Submit));
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].1,
        "Opening prose paragraph.",
        "Cycle Next Alt Line must swap back to the saved Alt phrasing"
    );
}

#[test]
fn command_palette_settings_integrations_and_publish_availability() {
    use folio_integrations::atproto::{
        AtprotoAccountSession, AtprotoCredentials, LegacySessionCredentials, PathPattern,
        PublicationFormat, ScannedPublication,
    };
    use folio_ui::app::IntegrationsAction;

    assert_eq!(
        PaletteCommandId::SettingsIntegrations.spec().key,
        "settings.integrations"
    );
    assert_eq!(
        PaletteCommandId::SettingsIntegrations.spec().label,
        "Settings: Integrations"
    );
    assert_eq!(
        PaletteCommandId::SettingsUpdates.spec().key,
        "settings.updates"
    );
    assert_eq!(
        PaletteCommandId::SettingsUpdates.spec().label,
        "Settings: Updates"
    );
    assert_eq!(
        PaletteCommandId::PublishStandardSite.spec().key,
        "publish.standard_site"
    );
    assert_eq!(PaletteCommandId::PublishStandardSite.spec().label, "Publish");

    let tmp = TempDir::new().expect("tempdir");
    let mut app = boot_palette_app(tmp.path().join("settings.json"), Vec::new());

    // Signed out: Publish is unavailable and Settings: Integrations/Updates open their tabs.
    assert!(!app.is_atproto_publish_available());
    assert_eq!(
        app.command_palette_context_snapshot().atproto_publish,
        PublishAvailability::Unavailable
    );
    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::SettingsIntegrations,
    )));
    assert!(app.inspect_ui_state().overlays.settings_open);
    assert_eq!(app.active_settings_tab(), SettingsTab::Integrations);

    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::SettingsUpdates,
    )));
    assert!(app.inspect_ui_state().overlays.settings_open);
    assert_eq!(app.active_settings_tab(), SettingsTab::Updates);

    let _ = app.update(Message::Palette(PaletteMessage::Open));
    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::PublishStandardSite,
    )));
    assert!(
        !app.is_publish_dialog_open(),
        "Publish command must stay blocked when signed out"
    );
    assert!(app.is_command_palette_open());

    // Signed in + enabled: Publish becomes available and opens ActiveOverlay::Publish.
    app.set_atproto_session_for_tests(Some(AtprotoAccountSession {
        did: "did:plc:pal".into(),
        handle: "pal.bsky.social".into(),
        pds_url: "https://pds.example".into(),
        credentials: AtprotoCredentials::Legacy(LegacySessionCredentials {
            access_jwt: "acc".into(),
            refresh_jwt: "ref".into(),
        }),
        publications: vec![ScannedPublication {
            at_uri: "at://did:plc:pal/site.standard.publication/main".into(),
            rkey: "main".into(),
            name: "Main Journal".into(),
            url: "https://pal.leaflet.pub".into(),
            description: None,
            detected_format: PublicationFormat::Leaflet,
            format_inferred_by_fallback: false,
            path_pattern: PathPattern::RkeyOnly,
            icon_bytes: None,
            format_override: None,
        }],
    }));
    assert!(app.is_atproto_publish_available());
    assert_eq!(
        app.command_palette_context_snapshot().atproto_publish,
        PublishAvailability::Available
    );
    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::PublishStandardSite,
    )));
    assert!(
        app.is_publish_dialog_open(),
        "Publish command must open ActiveOverlay::Publish when signed in and enabled"
    );

    // Disabling ATProto publishing closes the open modal and marks Publish unavailable.
    let _ = app.update(Message::Integrations(
        IntegrationsAction::SetAtprotoPublishingEnabled(false),
    ));
    assert!(!app.is_atproto_publish_available());
    assert!(!app.is_publish_dialog_open());
    assert_eq!(
        app.command_palette_context_snapshot().atproto_publish,
        PublishAvailability::Unavailable
    );
}

#[test]
fn command_palette_disables_pane_splits_on_phone_and_allows_on_desktop() {
    use folio_ui::command_palette::PaneSplitPolicy;
    use iced::Size;

    let desktop_ctx = default_ctx(KeymapMode::Cua);
    assert_eq!(
        command_unavailable_reason(PaletteCommandId::SplitPaneRight, &desktop_ctx),
        None
    );
    assert_eq!(
        command_unavailable_reason(PaletteCommandId::SplitPaneBelow, &desktop_ctx),
        None
    );

    let phone_ctx = PaletteContext {
        pane_split_policy: PaneSplitPolicy::DisabledOnPhone,
        ..desktop_ctx
    };
    assert_eq!(
        command_unavailable_reason(PaletteCommandId::SplitPaneRight, &phone_ctx),
        Some("Pane splitting is disabled on phone-sized screens")
    );
    assert_eq!(
        command_unavailable_reason(PaletteCommandId::SplitPaneBelow, &phone_ctx),
        Some("Pane splitting is disabled on phone-sized screens")
    );

    let tmp = TempDir::new().expect("tempdir");
    let mut app = boot_palette_app(tmp.path().join("settings.json"), Vec::new());

    let _ = app.update(Message::WindowResized(Size::new(375.0, 812.0)));
    assert_eq!(
        app.command_palette_context_snapshot().pane_split_policy,
        PaneSplitPolicy::DisabledOnPhone
    );
    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::SplitPaneRight,
    )));
    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::SplitPaneBelow,
    )));
    assert_eq!(app.inspect_ui_state().panes.len(), 1);

    let _ = app.update(Message::WindowResized(Size::new(1280.0, 800.0)));
    assert_eq!(
        app.command_palette_context_snapshot().pane_split_policy,
        PaneSplitPolicy::Allowed
    );
    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::SplitPaneRight,
    )));
    assert_eq!(app.inspect_ui_state().panes.len(), 2);
}
