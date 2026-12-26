//! Deterministic UI state-machine regression tests reduced from stateful property testing.
//!
//! Each test locks in a concrete production bug caught by the overnight UI model-checking
//! discovery suite (`pbt-ui-discovery`) without requiring Wayland, Sway, or a GPU.

use folio_core::{BlockType, EditorCommand};
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::FontLibrary;
use folio_ui::DocumentSignal;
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

fn boot_test_app(settings_path: PathBuf, cli_paths: Vec<PathBuf>) -> FolioApp {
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

#[test]
fn keyboard_pane_split_preserves_dirty_indicator_on_new_sibling_tab() {
    let tmp = TempDir::new().expect("tempdir");
    let alpha = tmp.path().join("alpha.md");
    fs::write(&alpha, "# Alpha\n\nClean initial prose.").expect("write alpha");

    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![alpha]);
    app.insert_text_in_active_pane(" edited");

    let focused = app.workspace.focused_pane;
    let _ = app.update(Message::Document(DocumentSignal::AppCommand {
        pane_id: focused.0,
        command: EditorCommand::SplitPaneRight,
    }));

    app.check_internal_invariants();
    let snap = app.inspect_ui_state();
    assert_eq!(snap.panes.len(), 2);
    for pane in &snap.panes {
        assert_eq!(
            pane.tabs.len(),
            1,
            "pane {:?} should hold one shared tab",
            pane.pane_id
        );
        assert!(
            pane.tabs[0].1,
            "pane {:?} sibling tab for a dirty document must also carry dirty = true",
            pane.pane_id
        );
    }
}

#[test]
fn pane_and_tab_switches_keep_outline_and_spellcheck_synchronized() {
    let tmp = TempDir::new().expect("tempdir");
    let alpha = tmp.path().join("alpha.md");
    let beta = tmp.path().join("beta.md");
    fs::write(
        &alpha,
        "# Alpha Essay\n\nHeidegger studies philosohy and epistmology.",
    )
    .expect("write alpha");
    fs::write(
        &beta,
        "# Beta Notes\n\nPhenomenology explores lived experience.",
    )
    .expect("write beta");

    let mut app = boot_test_app(
        tmp.path().join("settings.json"),
        vec![alpha.clone(), beta.clone()],
    );
    let _ = app.update(Message::ToggleOutline);
    app.flush_background_workers_sync();

    let dict_loaded = !shared_spell_dict().is_empty();

    // Initially focused on beta.md (second CLI arg).
    let snap = app.inspect_ui_state();
    assert_eq!(snap.active_doc_headings, vec![(1, "Beta Notes".into())]);
    if dict_loaded {
        assert_eq!(snap.spell_issue_count, 0);
    }

    // 1. Keyboard NextTab cycles to alpha.md -> Outline & Spellcheck must switch immediately.
    let p0 = app.workspace.focused_pane;
    let _ = app.update(Message::Document(DocumentSignal::AppCommand {
        pane_id: p0.0,
        command: EditorCommand::NextTab,
    }));
    app.flush_background_workers_sync();
    let snap = app.inspect_ui_state();
    assert_eq!(snap.active_doc_headings, vec![(1, "Alpha Essay".into())]);
    if dict_loaded {
        assert_eq!(snap.spell_issue_count, 2);
        assert_eq!(snap.spell_issues, app.recompute_active_spell_issues());
    }

    // 2. Drag beta.md into a right split pane, then click back into left pane (DocumentSignal::Focused).
    let _ = app.update(Message::TabDragStart(p0, 1, "beta.md".into()));
    let _ = app.update(Message::TabDropOn(p0, folio_ui::DropZone::Right));
    app.flush_background_workers_sync();
    let panes = app.workspace.pane_ids();
    assert_eq!(panes.len(), 2);
    let left_pane = panes[0];
    let right_pane = panes[1];

    // Right pane is focused (beta.md, 0 typos).
    let snap = app.inspect_ui_state();
    assert_eq!(snap.focused_pane, right_pane);
    assert_eq!(snap.active_doc_headings, vec![(1, "Beta Notes".into())]);
    if dict_loaded {
        assert_eq!(snap.spell_issue_count, 0);
    }

    // Clicking inside left pane emits DocumentSignal::Focused -> must switch Outline & Spellcheck to alpha.md!
    let _ = app.update(Message::Document(DocumentSignal::Focused {
        pane_id: left_pane.0,
    }));
    app.flush_background_workers_sync();
    let snap = app.inspect_ui_state();
    assert_eq!(snap.active_doc_headings, vec![(1, "Alpha Essay".into())]);
    if dict_loaded {
        assert_eq!(snap.spell_issue_count, 2);
    }

    // 3. Keyboard FocusNextPane (C-x o) -> switches to right pane (beta.md).
    let _ = app.update(Message::Document(DocumentSignal::AppCommand {
        pane_id: left_pane.0,
        command: EditorCommand::FocusNextPane,
    }));
    app.flush_background_workers_sync();
    let snap = app.inspect_ui_state();
    assert_eq!(snap.active_doc_headings, vec![(1, "Beta Notes".into())]);
    if dict_loaded {
        assert_eq!(snap.spell_issue_count, 0);
    }

    // 4. Keyboard ClosePane (C-x 0) on right pane -> returns to alpha.md and refreshes both sidebars!
    let _ = app.update(Message::Document(DocumentSignal::AppCommand {
        pane_id: right_pane.0,
        command: EditorCommand::ClosePane,
    }));
    app.flush_background_workers_sync();
    app.check_internal_invariants();
    let snap = app.inspect_ui_state();
    assert_eq!(snap.panes.len(), 1);
    assert_eq!(snap.active_doc_headings, vec![(1, "Alpha Essay".into())]);
    if dict_loaded {
        assert_eq!(snap.spell_issue_count, 2);
    }
}

#[test]
fn close_pane_and_keep_only_pane_prune_orphaned_tab_models() {
    let tmp = TempDir::new().expect("tempdir");
    let alpha = tmp.path().join("alpha.md");
    fs::write(&alpha, "# Alpha\n\nSome prose.").expect("write alpha");

    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![alpha]);
    let p0 = app.workspace.focused_pane;

    // Create 3 split panes with keyboard splits.
    let _ = app.update(Message::Document(DocumentSignal::AppCommand {
        pane_id: p0.0,
        command: EditorCommand::SplitPaneRight,
    }));
    let p1 = app.workspace.focused_pane;
    let _ = app.update(Message::Document(DocumentSignal::AppCommand {
        pane_id: p1.0,
        command: EditorCommand::SplitPaneBelow,
    }));
    let p2 = app.workspace.focused_pane;
    assert_eq!(app.workspace.pane_ids().len(), 3);
    app.check_internal_invariants();

    // ClosePane (C-x 0) must prune p2's LiveTabModel.
    let _ = app.update(Message::Document(DocumentSignal::AppCommand {
        pane_id: p2.0,
        command: EditorCommand::ClosePane,
    }));
    assert_eq!(app.workspace.pane_ids().len(), 2);
    app.check_internal_invariants();

    // KeepOnlyPane (C-x 1) must prune all remaining non-target panes' LiveTabModels.
    let focused = app.workspace.focused_pane;
    let _ = app.update(Message::Document(DocumentSignal::AppCommand {
        pane_id: focused.0,
        command: EditorCommand::KeepOnlyPane,
    }));
    assert_eq!(app.workspace.pane_ids().len(), 1);
    app.check_internal_invariants();
}

#[test]
fn block_menu_mutations_resubmit_spellcheck_without_stale_block_indices() {
    let tmp = TempDir::new().expect("tempdir");
    let alpha = tmp.path().join("alpha.md");
    fs::write(
        &alpha,
        "# Alpha Essay\n\nHeidegger studies philosohy and epistmology.\n\nClean closing sentence.",
    )
    .expect("write alpha");

    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![alpha]);
    app.flush_background_workers_sync();
    if shared_spell_dict().is_empty() {
        return;
    }

    let pane = app.workspace.focused_pane;
    assert_eq!(
        app.inspect_ui_state().spell_issues,
        app.recompute_active_spell_issues()
    );
    assert_eq!(app.inspect_ui_state().spell_issue_count, 2);

    // 1. Duplicating block 0 shifts the misspelled paragraph from block 1 -> block 2.
    let _ = app.update(Message::BlockMenuDuplicate(pane, 0));
    app.flush_background_workers_sync();
    assert_eq!(
        app.inspect_ui_state().spell_issues,
        app.recompute_active_spell_issues(),
        "BlockMenuDuplicate must resubmit spellcheck so shifted block indices stay exact"
    );
    assert!(
        app.inspect_ui_state()
            .spell_issues
            .iter()
            .all(|(b, _, _)| *b == 2)
    );

    // 2. Converting the misspelled paragraph (block 2) into a Code block clears its prose typos.
    let _ = app.update(Message::BlockMenuConvert(pane, 2, BlockType::Code));
    app.flush_background_workers_sync();
    assert_eq!(app.inspect_ui_state().spell_issue_count, 0);
    assert_eq!(
        app.inspect_ui_state().spell_issues,
        app.recompute_active_spell_issues()
    );

    // 3. Converting it back to Text restores the 2 issues, and deleting block 2 clears them cleanly.
    let _ = app.update(Message::BlockMenuConvert(pane, 2, BlockType::Text));
    app.flush_background_workers_sync();
    assert_eq!(app.inspect_ui_state().spell_issue_count, 2);

    let _ = app.update(Message::BlockMenuDelete(pane, 2));
    app.flush_background_workers_sync();
    assert_eq!(app.inspect_ui_state().spell_issue_count, 0);
    assert_eq!(
        app.inspect_ui_state().spell_issues,
        app.recompute_active_spell_issues()
    );
}

#[test]
fn rapid_document_switches_never_report_spell_worker_idle_with_stale_issues() {
    let tmp = TempDir::new().expect("tempdir");
    let dirty_doc = tmp.path().join("alpha.md");
    let clean_doc = tmp.path().join("beta.md");
    fs::write(
        &dirty_doc,
        "# Alpha\n\nHeidegger studies philosohy and epistmology.",
    )
    .expect("write alpha");
    fs::write(&clean_doc, "# Beta\n\nClean prose without typos.").expect("write beta");

    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![dirty_doc, clean_doc]);
    if shared_spell_dict().is_empty() {
        return;
    }

    let pane = app.workspace.focused_pane;
    // Rapidly alternate tabs 60 times; once has_pending_work() returns false, the published
    // SharedSpellCache outputs must always match the newest active document (zero TOCTOU race).
    for i in 0..60 {
        let tab_idx = i % 2;
        let _ = app.update(Message::SelectTab(pane, tab_idx));
        app.flush_background_workers_sync();
        let snap = app.inspect_ui_state();
        let expected_count = if tab_idx == 0 { 2 } else { 0 };
        assert_eq!(
            snap.spell_issue_count, expected_count,
            "iteration {i}: SpellWorker reported idle before publishing tab {tab_idx}"
        );
        assert_eq!(snap.spell_issues, app.recompute_active_spell_issues());
    }
}

#[test]
fn end_of_document_frame_clamps_scroll_and_never_renders_blank_after_height_shrink() {
    use folio_core::{DocumentBuffer, EditorSession};
    use folio_typo::{
        FontLibrary, GlyphAtlas, ParagraphLayoutEngine, RasterMode, TypographyConfig,
    };
    use folio_ui::{
        DocumentFrameParams, FocusDimmingMode, FrameRenderResources, PaperTheme, UiBlockCache,
        build_document_frame,
    };

    let mut md = String::new();
    for i in 0..400 {
        md.push_str(&format!(
            "Paragraph {i} fills out the manuscript so jumping to the end exercises high Y offsets.\n\n"
        ));
    }
    let mut doc = DocumentBuffer::from_markdown(&md);
    let last = doc.block_count() - 1;
    // Simulate scroll_y stranded 25,000 px past total_height() after background height shrinkage.
    let stranded_scroll = doc.total_height() + 25_000.0;

    let fonts = FontLibrary::load_default();
    let mut layout_engine = ParagraphLayoutEngine::new(fonts);
    let mut atlas = GlyphAtlas::new(1024, 1024);
    let block_cache = UiBlockCache::new();
    let mut session = EditorSession::default();
    session.cursor = folio_core::DocPos::new(last, 0);

    let params = DocumentFrameParams {
        viewport_width: 960.0,
        viewport_height: 700.0,
        scroll_y: stranded_scroll,
        scale_factor: 1.0,
        typo: TypographyConfig::default(),
        raster_mode: RasterMode::Grayscale,
        theme: PaperTheme::PaperLight,
        surface: folio_ui::PaneSurface::Paper,
        focus_dimming: FocusDimmingMode::Off,
        focus_filter: folio_ui::FocusFilter::None,
        typewriter_scroll: false,
        show_page_breaks: false,
        show_caret: false,
        drop_indicator: None,
        dragging_block: None,
        selected_blocks: std::collections::BTreeSet::new(),
        ime_preedit: None,
        image_dimensions: std::collections::HashMap::new(),
        labels_epoch: 0,
        spell: folio_ui::SpellFrameParams::default(),
        search_highlights: None,
        metadata_card_height_px: 0.0,
        screenplay_page_breaks: None,
        motion: Default::default(),
        transclusion: Default::default(),
    };

    let frame = build_document_frame(
        &mut doc,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout_engine,
            math_engine: None,
            atlas: &mut atlas,
            block_cache: &block_cache,
        },
        &params,
        |_| None,
    );
    assert!(
        frame.target_scroll_y <= doc.total_height(),
        "effective scroll must clamp inside document height"
    );
    assert!(
        frame.glyph_count > 20 && !frame.block_rects.is_empty(),
        "clamped end-of-document frame must render visible blocks rather than blank paper"
    );
}

#[test]
fn narrow_split_pane_keeps_new_tab_button_inside_pane_bounds_and_clickable() {
    use iced::Size;
    use iced_test::{Simulator, selector};

    let tmp = TempDir::new().expect("tempdir");
    let mut app = boot_test_app(tmp.path().join("settings.json"), Vec::new());

    // Open the Outline sidebar and split horizontally three times to create a narrow (~121 px)
    // pane whose single tab pill is wider than the pane's tab bar.
    let _ = app.update(Message::ToggleOutline);
    for _ in 0..3 {
        let focused = app.workspace.focused_pane;
        let _ = app.update(Message::Document(DocumentSignal::AppCommand {
            pane_id: focused.0,
            command: EditorCommand::SplitPaneRight,
        }));
    }
    let narrow_pane = app.workspace.focused_pane;
    // Focus the wide leftmost pane so the narrow (~121 px) rightmost pane renders its
    // recessed header and we verify its '+' button stays strictly inside the narrow bounds.
    let wide_pane = app.inspect_ui_state().panes[0].pane_id;
    assert_ne!(wide_pane, narrow_pane);
    let _ = app.update(Message::Document(DocumentSignal::Focused {
        pane_id: wide_pane.0,
    }));
    let tabs_before = app
        .workspace
        .tabs_of(narrow_pane)
        .map_or(0, <[folio_ui::TabEntry]>::len);
    let pane_id_str = format!("workspace-pane-{}", narrow_pane.0);
    let btn_id_str = format!("pane-new-tab-{}", narrow_pane.0);

    let mut sim = Simulator::with_size(
        iced::Settings::default(),
        Size::new(1280.0, 800.0),
        app.view(),
    );
    let pane_bounds = sim
        .find(selector::id(pane_id_str))
        .expect("narrow pane container must exist")
        .bounds();
    let btn_bounds = sim
        .find(selector::id(btn_id_str.clone()))
        .expect("narrow pane '+' button must exist")
        .bounds();
    assert!(
        btn_bounds.x >= pane_bounds.x
            && btn_bounds.x + btn_bounds.width <= pane_bounds.x + pane_bounds.width + 1.0,
        "'+' button {btn_bounds:?} overflowed narrow pane {pane_bounds:?}"
    );
    let _ = sim
        .click(selector::id(btn_id_str))
        .expect("click narrow pane '+'");
    let msgs: Vec<Message> = sim.into_messages().collect();
    assert!(
        msgs.iter()
            .any(|m| matches!(m, Message::NewTabInPane(pid) if *pid == narrow_pane)),
        "clicking '+' in narrow pane must emit Message::NewTabInPane({narrow_pane:?}), got {msgs:?}"
    );
    for msg in msgs {
        let _ = app.update(msg);
    }
    let tabs_after = app
        .workspace
        .tabs_of(narrow_pane)
        .map_or(0, <[folio_ui::TabEntry]>::len);
    assert_eq!(tabs_after, tabs_before + 1);
}

#[test]
fn step_search_match_persists_opened_search_drawer_to_settings_json() {
    let tmp = TempDir::new().expect("tempdir");
    let settings_path = tmp.path().join("settings.json");
    let alpha = tmp.path().join("alpha.md");
    fs::write(&alpha, "# Alpha\n\nPart one and part two.").expect("write alpha");

    let mut app = boot_test_app(settings_path.clone(), vec![alpha]);
    let _ = app.update(Message::SearchQueryChanged("part".into()));
    app.flush_background_workers_sync();
    // Left drawer is closed while a non-empty query is already set.
    assert!(!app.inspect_ui_state().panels.outline_open);

    let _ = app.update(Message::StepSearchMatch { forward: true });
    let snap = app.inspect_ui_state();
    assert!(snap.panels.outline_open);
    assert_eq!(snap.left_drawer_tab, folio_ui::app::LeftDrawer::Search);

    let persisted = folio_ui::settings::AppSettings::load_from_path(&settings_path);
    assert!(
        persisted.panels.outline_open,
        "StepSearchMatch opening the Search drawer must persist outline_open = true"
    );
    assert_eq!(
        persisted.left_drawer_tab,
        folio_ui::app::LeftDrawer::Search,
        "StepSearchMatch opening the Search drawer must persist left_drawer_tab = Search"
    );
}

#[test]
fn shared_doc_split_pane_clamps_sibling_cursor_and_mark_on_block_deletes_and_edits() {
    use folio_core::{DocPos, KeyStroke, KeymapMode};

    let tmp = TempDir::new().expect("tempdir");
    let alpha = tmp.path().join("alpha.md");
    fs::write(&alpha, "First paragraph.\n\nSecond paragraph to delete.").expect("write alpha");

    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![alpha]);
    let _ = app.update(Message::SetKeymap(KeymapMode::Cua));

    // Place Pane 0's cursor and mark on block 1 (index 1).
    app.set_active_cursor_and_mark(DocPos::new(1, 20), Some(DocPos::new(1, 5)));

    // Split pane so Pane 0 and Pane 1 share the same DocId.
    let p0 = app.workspace.focused_pane;
    let _ = app.update(Message::Document(DocumentSignal::AppCommand {
        pane_id: p0.0,
        command: EditorCommand::SplitPaneRight,
    }));
    let p1 = app.workspace.focused_pane;
    assert_ne!(p0, p1);

    // 1. Shorten block 1 by replacing a selection in Pane 1 with a shorter string (word count stays equal).
    app.set_active_cursor_and_mark(DocPos::new(1, 26), Some(DocPos::new(1, 7)));
    app.dispatch_editor_key_stroke(KeyStroke::plain('x'));
    app.check_all_tab_session_invariants();

    // 2. Delete block 1 from Pane 1 -> doc shrinks to 1 block; Pane 0 cursor/mark must clamp into block 0.
    let _ = app.update(Message::BlockMenuDelete(p1, 1));
    app.check_all_tab_session_invariants();
}

#[test]
fn search_ignores_track_non_search_edits_prune_deleted_blocks_and_clear_on_close_tab() {
    let tmp = TempDir::new().expect("tempdir");
    let alpha = tmp.path().join("alpha.md");
    let beta = tmp.path().join("beta.md");
    fs::write(&alpha, "Part one and part two.\n\nSecond paragraph.").expect("write alpha");
    fs::write(&beta, "Beta part line.").expect("write beta");

    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![alpha, beta]);
    // Switch back to alpha.md (tab 0).
    let p0 = app.workspace.focused_pane;
    let _ = app.update(Message::SelectTab(p0, 0));
    let alpha_doc_id = app.inspect_ui_state().active_doc_id.expect("alpha doc");

    let _ = app.update(Message::OpenSearchPanel { replace: false });
    let _ = app.update(Message::SearchQueryChanged("part".into()));
    app.flush_background_workers_sync();
    assert_eq!(app.search.matches.len(), 2);

    // Ignore match 0 ("Part" at 0..4).
    let _ = app.update(Message::IgnoreFocusedSearchMatch);
    app.flush_background_workers_sync();
    assert_eq!(app.search.matches.len(), 1);
    assert_eq!(app.search.ignored_count_for(Some(alpha_doc_id)), 1);

    // Non-search edit before the ignored match shifts "Part" from 0..4 to 7..11.
    app.type_in_block_at(0, 0, "Prefix ");
    app.flush_background_workers_sync();
    assert_eq!(
        app.search.matches.len(),
        1,
        "ignored match must stay ignored after a non-search edit shifts its byte range"
    );
    assert_eq!(app.search.ignored_count_for(Some(alpha_doc_id)), 1);

    // Undo shifts "Part" back to 0..4; it must remain ignored.
    let _ = app.update(Message::ContextUndo);
    app.flush_background_workers_sync();
    assert_eq!(app.search.matches.len(), 1);
    assert_eq!(app.search.ignored_count_for(Some(alpha_doc_id)), 1);

    // Deleting block 0 removes the block holding the ignored match -> no phantom ignored count.
    let _ = app.update(Message::BlockMenuDelete(p0, 0));
    app.flush_background_workers_sync();
    assert_eq!(
        app.search.ignored_count_for(Some(alpha_doc_id)),
        0,
        "deleting a block must prune ignored search matches belonging to that block"
    );

    // Switch to beta.md, ignore its match, then close beta.md -> stored ignores must be cleared.
    let _ = app.update(Message::SelectTab(p0, 1));
    let beta_doc_id = app.inspect_ui_state().active_doc_id.expect("beta doc");
    app.flush_background_workers_sync();
    let _ = app.update(Message::IgnoreFocusedSearchMatch);
    app.flush_background_workers_sync();
    assert_eq!(app.search.ignored_count_for(Some(beta_doc_id)), 1);

    let _ = app.update(Message::CloseTab(p0, 1));
    app.flush_background_workers_sync();
    assert_eq!(
        app.search.ignored_count_for(Some(beta_doc_id)),
        0,
        "closing the last tab for a document must clear its search ignores"
    );
}

#[test]
fn dismissed_citation_autocomplete_stays_closed_across_emacs_prefix_and_app_commands() {
    use folio_core::{DocPos, Key, KeyStroke, KeymapMode, Modifiers};

    let tmp = TempDir::new().expect("tempdir");
    let alpha = tmp.path().join("alpha.md");
    fs::write(&alpha, "Body paragraph.").expect("write alpha");

    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![alpha]);
    let _ = app.update(Message::SetKeymap(KeymapMode::Emacs));
    app.set_active_cursor_and_mark(DocPos::new(0, 15), None);

    for ch in " [@kant".chars() {
        let stroke = if ch == ' ' {
            KeyStroke::new(Key::Space, Modifiers::NONE)
        } else {
            KeyStroke::plain(ch)
        };
        app.dispatch_editor_key_stroke(stroke);
    }
    assert!(
        app.active_autocomplete_snapshot().is_some(),
        "typing ' [@kant' must open citation autocomplete"
    );

    // Dismiss autocomplete with Escape.
    app.dispatch_editor_key_stroke(KeyStroke::new(Key::Escape, Modifiers::NONE));
    assert!(
        app.active_autocomplete_snapshot().is_none(),
        "Escape must close citation autocomplete"
    );

    // Starting an Emacs prefix chord (`C-x`) and completing an AppCommand (`0`, ClosePane) must
    // NOT reopen the dismissed citation autocomplete popup.
    app.dispatch_editor_key_stroke(KeyStroke::ctrl('x'));
    assert!(
        app.active_autocomplete_snapshot().is_none(),
        "C-x prefix key must not reopen dismissed citation autocomplete"
    );
    app.dispatch_editor_key_stroke(KeyStroke::plain('0'));
    assert!(
        app.active_autocomplete_snapshot().is_none(),
        "C-x 0 app command must not reopen dismissed citation autocomplete"
    );
}

#[test]
fn citation_editor_save_is_not_clobbered_by_store_writer_or_forget_url() {
    use folio_cite::{BookmarkCitation, CitationKind, CitationStore, SourceKind};

    let tmp = TempDir::new().expect("tempdir");
    let db_path = tmp.path().join("citations.db");
    {
        let mut store = CitationStore::open(&db_path).expect("open temp citation store");
        for (id, key, title, url, author) in [
            (
                1,
                "aristotle-ethics",
                "Nicomachean Ethics",
                "https://stanford.edu/aristotle-ethics",
                "Aristotle",
            ),
            (
                2,
                "kant-critique",
                "Critique of Pure Reason",
                "https://plato.stanford.edu/kant-critique",
                "Immanuel Kant",
            ),
        ] {
            store
                .upsert_manual_citation(&BookmarkCitation {
                    id,
                    cite_key: key.into(),
                    title: title.into(),
                    url: url.into(),
                    folder: "Philosophy".into(),
                    firefox_tags: Vec::new(),
                    authors: vec![author.into()],
                    date: Some("1781".into()),
                    publisher: Some("Press".into()),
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
    }

    let alpha = tmp.path().join("alpha.md");
    fs::write(&alpha, "Discussing [@kant-critique].").expect("write alpha");
    let (mut app, _task) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict: shared_spell_dict(),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![alpha],
        settings_path: Some(tmp.path().join("settings.json")),
        citations_db_path: Some(db_path),
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    app.flush_background_workers_sync();

    // Repeatedly edit kant-critique metadata while CitationWorker pushes concurrent usage batches
    // onto folio-store-writer; the latest saved title must never be clobbered by a stale snapshot.
    for i in 0..32 {
        let title = format!("Revised Title {i}");
        let _ = app.update(Message::OpenCitationEditor("kant-critique".into()));
        let _ = app.update(Message::EditorTitleChanged(title.clone()));
        let _ = app.update(Message::SaveCitationEditor);
        // Trigger a fresh usage batch concurrently while the next save runs.
        app.type_in_block_at(0, 0, "a");
        if i == 31 {
            // Immediately forget an unrelated URL before store_writer flushes UpdateMetadata.
            app.forget_url_sync("https://stanford.edu/aristotle-ethics");
        }
    }
    app.flush_store_writer_sync();
    app.flush_background_workers_sync();

    let snap = app.citations_ui.search_index.load();
    let rec = snap
        .get_by_key("kant-critique")
        .expect("kant-critique must remain in library");
    assert_eq!(
        rec.title, "Revised Title 31",
        "concurrent store_writer usage batch or forget_url must not clobber saved citation title"
    );
}

#[test]
fn deleting_only_user_block_in_cited_document_keeps_empty_block_and_undoes_cleanly() {
    use folio_cite::{BookmarkCitation, CitationKind, CitationStore, SourceKind};

    let tmp = TempDir::new().expect("tempdir");
    let db_path = tmp.path().join("citations.db");
    {
        let mut store = CitationStore::open(&db_path).expect("open temp citation store");
        store
            .upsert_manual_citation(&BookmarkCitation {
                id: 1,
                cite_key: "aristotle-ethics".into(),
                title: "Nicomachean Ethics".into(),
                url: "https://stanford.edu/aristotle-ethics".into(),
                folder: "Philosophy".into(),
                firefox_tags: Vec::new(),
                authors: vec!["Aristotle".into()],
                date: Some("2020".into()),
                publisher: Some("Stanford Encyclopedia".into()),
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

    let alpha = tmp.path().join("alpha.md");
    fs::write(&alpha, "Only paragraph citing [@aristotle-ethics].").expect("write alpha");
    let (mut app, _task) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict: shared_spell_dict(),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![alpha],
        settings_path: Some(tmp.path().join("settings.json")),
        citations_db_path: Some(db_path),
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    app.flush_background_workers_sync();
    // Document now has 1 user block + Works Cited heading + 1 BibliographyEntry = 3 blocks.
    assert_eq!(app.inspect_ui_state().active_doc_blocks.len(), 3);

    // Delete the sole user block (block 0).
    let p0 = app.workspace.focused_pane;
    let _ = app.update(Message::BlockMenuDelete(p0, 0));

    // Even before background bibliography removal finishes, block 0 must be an empty Text block
    // rather than leaving the user with zero editable blocks above Works Cited.
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0],
        (BlockType::Text, String::new()),
        "deleting the sole user block above a managed bibliography must leave an empty Text block"
    );

    // Settle background workers (bibliography disappears -> only the single empty Text block remains).
    app.flush_background_workers_sync();
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![(BlockType::Text, String::new())]
    );

    // Undo must restore the cited paragraph cleanly with zero phantom empty Text block.
    let _ = app.update(Message::ContextUndo);
    app.flush_background_workers_sync();
    let restored = app.inspect_ui_state().active_doc_blocks;
    assert_eq!(
        restored.len(),
        3,
        "undoing deletion of the sole user block must not leave a phantom empty block: {restored:?}"
    );
    assert_eq!(
        restored[0],
        (
            BlockType::Text,
            "Only paragraph citing [@aristotle-ethics].".to_owned()
        )
    );
}

#[test]
fn opening_search_panel_dismisses_active_citation_autocomplete() {
    use folio_core::{DocPos, Key, KeyStroke, Modifiers};

    let tmp = TempDir::new().expect("tempdir");
    let alpha = tmp.path().join("alpha.md");
    fs::write(&alpha, "Body paragraph.").expect("write alpha");

    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![alpha]);
    app.set_active_cursor_and_mark(DocPos::new(0, 15), None);
    for ch in " [@kant".chars() {
        let stroke = if ch == ' ' {
            KeyStroke::new(Key::Space, Modifiers::NONE)
        } else {
            KeyStroke::plain(ch)
        };
        app.dispatch_editor_key_stroke(stroke);
    }
    assert!(
        app.active_autocomplete_snapshot().is_some(),
        "typing ' [@kant' must open citation autocomplete"
    );

    let _ = app.update(Message::OpenSearchPanel { replace: true });
    assert!(
        app.active_autocomplete_snapshot().is_none(),
        "OpenSearchPanel must dismiss active citation autocomplete via dismiss_pane_popups"
    );
}

#[test]
fn large_document_phase1_viewport_rescan_preserves_focused_search_match_index() {
    use std::fmt::Write;

    let tmp = TempDir::new().expect("tempdir");
    let big_path = tmp.path().join("large.md");
    let mut md = String::new();
    // Exceed `SYNC_SEARCH_BLOCK_THRESHOLD` (512 blocks) so `SearchWorker` runs Phase 1 viewport
    // inline scan (`meta.scanning == true`) followed by Phase 2 off-thread full scan.
    for i in 0..640 {
        if i < 12 {
            let _ = writeln!(md, "Early paragraph {i} contains TARGET once.\n");
        } else {
            let _ = writeln!(md, "Filler paragraph {i} with plain prose only.\n");
        }
    }
    fs::write(&big_path, &md).expect("write large doc");

    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![big_path]);
    let _ = app.update(Message::OpenSearchPanel { replace: false });
    let _ = app.update(Message::SearchQueryChanged("TARGET".into()));
    app.flush_background_workers_sync();
    assert_eq!(app.search.matches.len(), 12);

    // Focus match 5 (0-based index 5), then scrub the viewport far into the filler region
    // where Phase 1 viewport scan finds 0 matches.
    let _ = app.update(Message::FocusSearchMatchAt(5));
    assert_eq!(app.search.focused_idx, Some(5));
    let _ = app.update(Message::ScrubActivePaneFromMap(0.75));

    // Re-trigger search (e.g. clearing ignores): Phase 1 returns 0 viewport matches with
    // `scanning = true`, then Phase 2 finishes with all 12 matches. Focused index must remain 5.
    let _ = app.update(Message::ClearIgnoredSearchMatches);
    app.flush_background_workers_sync();
    assert_eq!(app.search.matches.len(), 12);
    assert_eq!(
        app.search.focused_idx,
        Some(5),
        "Phase 1 viewport preview must not destructively clamp focused_idx before Phase 2 completes"
    );
}

#[test]
fn non_session_document_edits_break_emacs_yank_pop_chain() {
    use folio_core::{DocPos, KeyStroke, KeymapMode};

    let tmp = TempDir::new().expect("tempdir");
    let alpha = tmp.path().join("alpha.md");
    fs::write(&alpha, "First line\n\nSecond line").expect("write alpha");

    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![alpha]);
    let _ = app.update(Message::SetKeymap(KeymapMode::Emacs));

    // Seed two distinct kill-ring entries: kill "Second line", break kill chain, then kill "First line".
    app.set_active_cursor_and_mark(DocPos::new(1, 0), None);
    app.dispatch_editor_key_stroke(KeyStroke::ctrl('k'));
    app.dispatch_editor_key_stroke(KeyStroke::ctrl('p'));
    app.dispatch_editor_key_stroke(KeyStroke::ctrl('a'));
    app.dispatch_editor_key_stroke(KeyStroke::ctrl('k'));
    // Yank "First line" into block 0 -> sets `last_yank_range = 0..10`.
    app.dispatch_editor_key_stroke(KeyStroke::ctrl('y'));
    assert_eq!(app.inspect_ui_state().active_doc_blocks[0].1, "First line");

    // Mutate block 0 through a non-session edit (Search Replace).
    let _ = app.update(Message::OpenSearchPanel { replace: true });
    let _ = app.update(Message::SearchQueryChanged("First line".into()));
    let _ = app.update(Message::SearchReplacementChanged("Replaced text".into()));
    app.flush_background_workers_sync();
    let _ = app.update(Message::ReplaceFocusedSearchMatch);
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].1,
        "Replaced text"
    );

    // Pressing Alt+Y after an intervening non-session edit must NOT corrupt "Replaced text"
    // by overwriting the stale byte range 0..10; it must open the kill-ring picker instead.
    app.dispatch_editor_key_stroke(KeyStroke::alt('y'));
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].1,
        "Replaced text",
        "Alt+Y after a non-session document edit must not overwrite stale last_yank_range"
    );
    assert!(
        app.is_kill_ring_picker_open(),
        "Alt+Y after breaking the yank chain should open the kill-ring picker"
    );
}

#[test]
fn emacs_kill_append_yank_and_yank_pop_cycle_cleanly() {
    use folio_core::{DocPos, KeyStroke, KeymapMode};

    let tmp = TempDir::new().expect("tempdir");
    let alpha = tmp.path().join("alpha.md");
    fs::write(&alpha, "Alpha\n\nBeta\n\nGamma\n\nTarget").expect("write alpha");

    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![alpha]);
    let _ = app.update(Message::SetKeymap(KeymapMode::Emacs));

    // Kill "Alpha", move down (breaks kill-append), kill "Beta", move down, kill "Gamma".
    app.set_active_cursor_and_mark(DocPos::new(0, 0), None);
    app.dispatch_editor_key_stroke(KeyStroke::ctrl('k'));
    app.dispatch_editor_key_stroke(KeyStroke::ctrl('n'));
    app.dispatch_editor_key_stroke(KeyStroke::ctrl('a'));
    app.dispatch_editor_key_stroke(KeyStroke::ctrl('k'));
    app.dispatch_editor_key_stroke(KeyStroke::ctrl('n'));
    app.dispatch_editor_key_stroke(KeyStroke::ctrl('a'));
    app.dispatch_editor_key_stroke(KeyStroke::ctrl('k'));

    let ring = app.active_tab_kill_ring();
    assert_eq!(ring.len(), 3);
    assert_eq!(ring[0], "Gamma");
    assert_eq!(ring[1], "Beta");
    assert_eq!(ring[2], "Alpha");

    // Move to block 3 ("Target"), yank ("Gamma"), then Alt+Y twice to cycle Beta -> Alpha.
    app.set_active_cursor_and_mark(DocPos::new(3, 6), None);
    app.dispatch_editor_key_stroke(KeyStroke::ctrl('y'));
    assert_eq!(app.inspect_ui_state().active_doc_blocks[3].1, "TargetGamma");

    app.dispatch_editor_key_stroke(KeyStroke::alt('y'));
    assert_eq!(app.inspect_ui_state().active_doc_blocks[3].1, "TargetBeta");

    app.dispatch_editor_key_stroke(KeyStroke::alt('y'));
    assert_eq!(app.inspect_ui_state().active_doc_blocks[3].1, "TargetAlpha");

    // A non-yank Emacs command (Ctrl+A) must end the yank-pop chain so Alt+Y opens the picker.
    app.dispatch_editor_key_stroke(KeyStroke::ctrl('a'));
    app.dispatch_editor_key_stroke(KeyStroke::alt('y'));
    assert_eq!(app.inspect_ui_state().active_doc_blocks[3].1, "TargetAlpha");
    assert!(app.is_kill_ring_picker_open());
}

#[test]
fn open_search_panel_seeds_query_from_valid_selection_and_clears_selection_on_jump() {
    use folio_core::DocPos;

    let tmp = TempDir::new().expect("tempdir");
    let alpha = tmp.path().join("alpha.md");
    let long_line = "x".repeat(95);
    fs::write(
        &alpha,
        format!("Match a.b+c once.\n\nSecond a.b+c match.\n\n{long_line}"),
    )
    .expect("write alpha");

    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![alpha]);

    // 1. Single-block <= 80-char selection seeds the regex-escaped query and jump clears selection.
    app.set_active_cursor_and_mark(DocPos::new(0, 11), Some(DocPos::new(0, 6)));
    let _ = app.update(Message::OpenSearchPanel { replace: false });
    app.flush_background_workers_sync();
    assert_eq!(app.search.query, r"a\.b\+c");
    assert_eq!(app.search.matches.len(), 2);
    assert_eq!(
        app.active_tab_cursor_and_mark().and_then(|(_, m)| m),
        None,
        "jumping to the focused search match must clear the editor selection"
    );

    // 2. Selection > 80 chars must NOT overwrite the existing query.
    app.set_active_cursor_and_mark(DocPos::new(2, 90), Some(DocPos::new(2, 0)));
    let _ = app.update(Message::OpenSearchPanel { replace: false });
    assert_eq!(app.search.query, r"a\.b\+c");

    // 3. Cross-block selection must NOT overwrite the existing query.
    app.set_active_cursor_and_mark(DocPos::new(1, 5), Some(DocPos::new(0, 0)));
    let _ = app.update(Message::OpenSearchPanel { replace: false });
    assert_eq!(app.search.query, r"a\.b\+c");
}

#[test]
fn search_preview_override_preserves_custom_edit_and_resets_on_step_or_reset() {
    use folio_ui::app::LeftDrawer;

    let tmp = TempDir::new().expect("tempdir");
    let alpha = tmp.path().join("alpha.md");
    fs::write(&alpha, "First alpha token.\n\nSecond alpha token.").expect("write alpha");

    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![alpha]);
    let _ = app.update(Message::OpenSearchPanel { replace: true });
    let _ = app.update(Message::SearchQueryChanged("alpha".into()));
    let _ = app.update(Message::SearchReplacementChanged("beta".into()));
    app.flush_background_workers_sync();
    assert_eq!(app.search.preview_override, "beta");

    // Edit preview override manually, switch away to Outline and back to Search: custom edit stays.
    let _ = app.update(Message::SearchPreviewOverrideChanged("custom_beta".into()));
    let _ = app.update(Message::SelectLeftDrawer(LeftDrawer::Outline));
    let _ = app.update(Message::SelectLeftDrawer(LeftDrawer::Search));
    assert_eq!(
        app.search.preview_override, "custom_beta",
        "returning to Search when the focused match is unchanged must preserve preview_override"
    );

    // Manual Reset restores the computed replacement.
    let _ = app.update(Message::ResetSearchPreviewOverride);
    assert_eq!(app.search.preview_override, "beta");

    // Stepping to the next match resets any custom override to the new match's replacement.
    let _ = app.update(Message::SearchPreviewOverrideChanged("temp_edit".into()));
    let _ = app.update(Message::StepSearchMatch { forward: true });
    assert_eq!(app.search.focused_idx, Some(1));
    assert_eq!(app.search.preview_override, "beta");
}

#[test]
fn chrome_overlays_enforce_mutual_exclusion_and_escape_lifo_priority() {
    use folio_core::{DocPos, Key, KeyStroke, KeymapMode, Modifiers};
    use folio_ui::app::FileMenuSubmenu;

    let tmp = TempDir::new().expect("tempdir");
    let alpha = tmp.path().join("alpha.md");
    fs::write(&alpha, "Prose body.").expect("write alpha");

    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![alpha]);
    let _ = app.update(Message::SetKeymap(KeymapMode::Emacs));

    // Open citation autocomplete, then open Settings: Settings must dismiss autocomplete.
    app.set_active_cursor_and_mark(DocPos::new(0, 11), None);
    for ch in " [@kant".chars() {
        let stroke = if ch == ' ' {
            KeyStroke::new(Key::Space, Modifiers::NONE)
        } else {
            KeyStroke::plain(ch)
        };
        app.dispatch_editor_key_stroke(stroke);
    }
    assert!(app.active_autocomplete_snapshot().is_some());

    let _ = app.update(Message::ToggleSettings);
    assert!(app.inspect_ui_state().overlays.settings_open);
    assert!(
        app.active_autocomplete_snapshot().is_none(),
        "opening Settings must dismiss active citation autocomplete"
    );

    // Opening Kill-Ring Picker (C-c y) while Settings is open must close Settings (never overlap).
    app.dispatch_editor_key_stroke(KeyStroke::ctrl('c'));
    app.dispatch_editor_key_stroke(KeyStroke::plain('y'));
    assert!(app.is_kill_ring_picker_open());
    assert!(
        !app.inspect_ui_state().overlays.settings_open,
        "opening Kill-Ring Picker must close Settings so two modals never stack"
    );

    // Opening Settings while Kill-Ring Picker is open must close Kill-Ring Picker.
    let _ = app.update(Message::ToggleSettings);
    assert!(app.inspect_ui_state().overlays.settings_open);
    assert!(
        !app.is_kill_ring_picker_open(),
        "opening Settings must close Kill-Ring Picker"
    );

    // Opening File menu while Settings is open closes Settings, and DismissOverlay closes File menu.
    let _ = app.update(Message::ToggleFileMenu);
    let _ = app.update(Message::SetFileMenuSubmenu(FileMenuSubmenu::Export));
    let snap = app.inspect_ui_state();
    assert!(snap.overlays.file_menu_open);
    assert!(!snap.overlays.settings_open);
    assert_eq!(snap.file_menu_sub, FileMenuSubmenu::Export);

    let _ = app.update(Message::DismissOverlay);
    let after = app.inspect_ui_state();
    assert!(!after.overlays.file_menu_open);
    assert_eq!(after.file_menu_sub, FileMenuSubmenu::None);
}

#[test]
fn opening_file_or_converting_block_dismisses_stale_citation_autocomplete() {
    use folio_core::{BlockType, DocPos, Key, KeyStroke, Modifiers};

    let tmp = TempDir::new().expect("tempdir");
    let alpha = tmp.path().join("alpha.md");
    let beta = tmp.path().join("beta.md");
    fs::write(&alpha, "Draft.").expect("write alpha");
    fs::write(&beta, "Other document.").expect("write beta");

    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![alpha]);
    app.set_active_cursor_and_mark(DocPos::new(0, 6), None);
    for ch in " [@kant".chars() {
        let stroke = if ch == ' ' {
            KeyStroke::new(Key::Space, Modifiers::NONE)
        } else {
            KeyStroke::plain(ch)
        };
        app.dispatch_editor_key_stroke(stroke);
    }
    assert!(app.active_autocomplete_snapshot().is_some());

    // 1. Converting the block to Code (which disables inline markdown triggers) must close autocomplete.
    let p0 = app.workspace.focused_pane;
    let _ = app.update(Message::BlockMenuConvert(p0, 0, BlockType::Code));
    assert!(
        app.active_autocomplete_snapshot().is_none(),
        "converting a block to Code must dismiss citation autocomplete when the trigger becomes invalid"
    );

    // Convert back to Text, re-trigger autocomplete, then open another file in a new tab.
    let _ = app.update(Message::BlockMenuConvert(p0, 0, BlockType::Text));
    let end_off = app.inspect_ui_state().active_doc_blocks[0].1.len();
    app.set_active_cursor_and_mark(DocPos::new(0, end_off), None);
    app.dispatch_editor_key_stroke(KeyStroke::plain('x'));
    assert!(app.active_autocomplete_snapshot().is_some());

    let _ = app.open_file_in_focused_pane(beta);
    assert!(
        app.active_autocomplete_snapshot().is_none(),
        "opening another file in a new tab must dismiss citation autocomplete from the previous tab"
    );
}

#[test]
fn stepping_search_match_or_spelling_issue_dismisses_citation_autocomplete() {
    use folio_core::{DocPos, Key, KeyStroke, Modifiers};

    let tmp = TempDir::new().expect("tempdir");
    let alpha = tmp.path().join("alpha.md");
    fs::write(
        &alpha,
        "First target word with hylomoprhism.\n\nSecond paragraph.",
    )
    .expect("write");

    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![alpha]);
    let _ = app.update(Message::SearchQueryChanged("target".into()));
    app.flush_background_workers_sync();
    assert_eq!(app.search.matches.len(), 1);

    // Trigger autocomplete in block 1, then step to the search match in block 0.
    app.set_active_cursor_and_mark(DocPos::new(1, 17), None);
    for ch in " [@kant".chars() {
        let stroke = if ch == ' ' {
            KeyStroke::new(Key::Space, Modifiers::NONE)
        } else {
            KeyStroke::plain(ch)
        };
        app.dispatch_editor_key_stroke(stroke);
    }
    assert!(app.active_autocomplete_snapshot().is_some());

    let _ = app.update(Message::StepSearchMatch { forward: true });
    assert!(
        app.active_autocomplete_snapshot().is_none(),
        "StepSearchMatch cursor jump must dismiss active citation autocomplete"
    );

    // Re-trigger autocomplete in block 1, then jump to the spelling issue in block 0 (when dict is available).
    let end_off = app.inspect_ui_state().active_doc_blocks[1].1.len();
    app.set_active_cursor_and_mark(DocPos::new(1, end_off), None);
    app.dispatch_editor_key_stroke(KeyStroke::plain('x'));
    assert!(app.active_autocomplete_snapshot().is_some());
    app.flush_background_workers_sync();
    if !app.recompute_active_spell_issues().is_empty() {
        let _ = app.update(Message::FocusSpellingIssueAt(0));
        assert!(
            app.active_autocomplete_snapshot().is_none(),
            "FocusSpellingIssueAt cursor jump must dismiss active citation autocomplete"
        );
    }
}

#[test]
fn splitting_pane_and_context_select_all_dismiss_citation_autocomplete() {
    use folio_core::{DocPos, Key, KeyStroke, KeymapMode, Modifiers};

    let tmp = TempDir::new().expect("tempdir");
    let alpha = tmp.path().join("alpha.md");
    fs::write(&alpha, "First paragraph.\n\nSecond paragraph.").expect("write alpha");

    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![alpha]);
    let _ = app.update(Message::SetKeymap(KeymapMode::Emacs));

    // 1. Trigger autocomplete in block 0, then ContextSelectAll (jumps cursor to end of block 1).
    app.set_active_cursor_and_mark(DocPos::new(0, 16), None);
    for ch in " [@kant".chars() {
        let stroke = if ch == ' ' {
            KeyStroke::new(Key::Space, Modifiers::NONE)
        } else {
            KeyStroke::plain(ch)
        };
        app.dispatch_editor_key_stroke(stroke);
    }
    assert!(app.active_autocomplete_snapshot().is_some());

    let _ = app.update(Message::ContextSelectAll);
    assert!(
        app.active_autocomplete_snapshot().is_none(),
        "ContextSelectAll jumping cursor to end of document must dismiss citation autocomplete"
    );

    // 2. Re-trigger autocomplete in block 0, then split pane below (C-x 2 moves focus to new pane at DocPos::ZERO).
    let end0 = app.inspect_ui_state().active_doc_blocks[0].1.len();
    app.set_active_cursor_and_mark(DocPos::new(0, end0), None);
    app.dispatch_editor_key_stroke(KeyStroke::plain('x'));
    assert!(app.active_autocomplete_snapshot().is_some());

    app.dispatch_editor_key_stroke(KeyStroke::ctrl('x'));
    app.dispatch_editor_key_stroke(KeyStroke::plain('2'));
    assert!(
        app.active_autocomplete_snapshot().is_none(),
        "splitting a pane must dismiss citation autocomplete from the previous pane"
    );
}

#[test]
fn dropping_folio_app_releases_index_hub_and_worker_snapshots() {
    let dir = TempDir::new().expect("tempdir");
    let doc_path = dir.path().join("doc.md");
    std::fs::write(&doc_path, "Hello world.\n").expect("write doc");
    let app = boot_test_app(dir.path().join("settings.json"), vec![doc_path]);
    let weak_hub = Arc::downgrade(&app.services.index_hub);
    let weak_cite = Arc::downgrade(&app.services.citation_worker);
    let weak_spell = Arc::downgrade(&app.services.spell_worker);
    let weak_height = Arc::downgrade(&app.services.height_worker);

    drop(app);

    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
    while (weak_hub.upgrade().is_some()
        || weak_cite.upgrade().is_some()
        || weak_spell.upgrade().is_some()
        || weak_height.upgrade().is_some())
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    assert!(
        weak_hub.upgrade().is_none(),
        "DocumentIndexHub must drop when FolioApp drops (no Arc cycle through CitationWorkerHooks)"
    );
    assert!(
        weak_cite.upgrade().is_none(),
        "CitationWorker must drop when FolioApp drops"
    );
    assert!(
        weak_spell.upgrade().is_none(),
        "SpellWorker must drop when FolioApp drops"
    );
    assert!(
        weak_height.upgrade().is_none(),
        "HeightConvergenceWorker must drop when FolioApp drops"
    );
}

#[test]
fn emacs_prefix_chord_from_open_citation_autocomplete_dismisses_popup_and_aborts_cleanly() {
    use folio_core::{DocPos, Key, KeyPrefix, KeyStroke, KeymapMode, Modifiers};

    let tmp = TempDir::new().expect("tempdir");
    let alpha = tmp.path().join("alpha.md");
    fs::write(&alpha, "Body paragraph.").expect("write alpha");

    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![alpha]);
    let _ = app.update(Message::SetKeymap(KeymapMode::Emacs));
    app.set_active_cursor_and_mark(DocPos::new(0, 15), None);

    for ch in " [@kant".chars() {
        let stroke = if ch == ' ' {
            KeyStroke::new(Key::Space, Modifiers::NONE)
        } else {
            KeyStroke::plain(ch)
        };
        app.dispatch_editor_key_stroke(stroke);
    }
    assert!(
        app.active_autocomplete_snapshot().is_some(),
        "typing ' [@kant' must open citation autocomplete"
    );

    // Entering an Emacs prefix chord (`C-c`) while autocomplete is open must dismiss autocomplete
    // so a subsequent `Escape` aborts the pending chord rather than being swallowed by the popup.
    app.dispatch_editor_key_stroke(KeyStroke::ctrl('c'));
    assert_eq!(
        app.active_tab_pending_prefix(),
        Some(KeyPrefix::CtrlC),
        "C-c must enter CtrlC pending prefix"
    );
    assert!(
        app.active_autocomplete_snapshot().is_none(),
        "entering an Emacs prefix chord must dismiss active citation autocomplete"
    );

    app.dispatch_editor_key_stroke(KeyStroke::new(Key::Escape, Modifiers::NONE));
    assert_eq!(
        app.active_tab_pending_prefix(),
        None,
        "Escape after C-c must clear pending prefix"
    );
}

#[test]
fn autocorrect_all_issues_is_a_single_atomic_undo_step() {
    let tmp = TempDir::new().expect("tempdir");
    let doc_path = tmp.path().join("typos.md");
    let original = "Heidegger studies philosohy and epistmology.";
    fs::write(&doc_path, original).expect("write doc");

    let dict = Arc::new(SpellDictionary::from_entries([
        ("heidegger", 100),
        ("studies", 100),
        ("philosophy", 100),
        ("and", 100),
        ("epistemology", 100),
    ]));
    let (mut app, _task) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict: dict,
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![doc_path],
        settings_path: Some(tmp.path().join("settings.json")),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    app.flush_background_workers_sync();
    assert_eq!(
        app.services.spell_cache.doc_issues().len(),
        2,
        "both typos must be flagged before AutoCorrectAllIssues"
    );

    let _ = app.update(Message::AutoCorrectAllIssues);
    app.flush_background_workers_sync();
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].1,
        "Heidegger studies philosophy and epistemology.",
        "AutoCorrectAllIssues must fix both typos"
    );

    // One Undo must revert the entire Fix All batch, not only the last typo.
    let _ = app.update(Message::ContextUndo);
    app.flush_background_workers_sync();
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].1,
        original,
        "one ContextUndo must revert all fixes made by AutoCorrectAllIssues"
    );
}

#[test]
fn background_spell_fix_all_shows_progress_bar_and_cancels_on_button_edit_or_tab_switch() {
    use iced::Size;
    use iced_test::{Simulator, selector};

    let tmp = TempDir::new().expect("tempdir");
    let doc_path = tmp.path().join("long-typos.md");
    let mut md = String::new();
    for _ in 0..80 {
        md.push_str("Heidegger studies philosohy and epistmology.\n\n");
    }
    fs::write(&doc_path, &md).expect("write doc");

    let dict = Arc::new(SpellDictionary::from_entries([
        ("heidegger", 100),
        ("studies", 100),
        ("philosophy", 100),
        ("and", 100),
        ("epistemology", 100),
    ]));
    let (mut app, _task) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict: dict,
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![doc_path],
        settings_path: Some(tmp.path().join("settings.json")),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    let _ = app.update(Message::ToggleLeftDrawer(folio_ui::app::LeftDrawer::Spelling));
    app.flush_background_workers_sync();
    assert_eq!(app.services.spell_cache.doc_issues().len(), 160);

    // 1. AutoCorrectAllIssues returns immediately with an in-flight background job.
    let _ = app.update(Message::AutoCorrectAllIssues);
    let in_flight = app
        .spell_fix_all_in_flight()
        .expect("AutoCorrectAllIssues must start an async Fix All job");
    assert_eq!(in_flight.total, 160);
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].1,
        "Heidegger studies philosohy and epistmology.",
        "document must not be mutated synchronously before the worker completes"
    );

    // Progress bar + Cancel button render in the Spelling drawer while in flight.
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(
            sim.find(selector::id("spelling-fix-all-progress")).is_ok(),
            "in-flight Fix All must render the shared progress bar"
        );
        assert!(
            sim.find(selector::id("spelling-cancel-fix-all")).is_ok(),
            "in-flight Fix All must render the Cancel button"
        );
        assert!(
            sim.find(selector::id("spelling-fix-all")).is_err(),
            "Fix All button must be replaced while Fix All is running"
        );
    }

    // Progress event updates completed/total count cleanly.
    let _ = app.update(Message::Worker(folio_ui::app::WorkerEvent::SpellFixAllProgress {
        job_id: in_flight.job_id,
        completed: 64,
        total: 160,
    }));
    assert_eq!(app.spell_fix_all_in_flight().map(|p| p.completed), Some(64));

    // 2. Pressing Cancel aborts the job with zero edits.
    let _ = app.update(Message::CancelSpellFixAll);
    assert!(app.spell_fix_all_in_flight().is_none());
    app.flush_background_workers_sync();
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].1,
        "Heidegger studies philosohy and epistmology.",
        "cancelling Fix All must leave the document unchanged"
    );

    // 3. Editing the document mid-run auto-cancels Fix All and discards stale ready batches.
    let _ = app.update(Message::AutoCorrectAllIssues);
    assert!(app.spell_fix_all_in_flight().is_some());
    app.type_in_block_at(0, 0, "Note: ");
    assert!(
        app.spell_fix_all_in_flight().is_none(),
        "editing the document must cancel active Fix All"
    );
    app.flush_background_workers_sync();
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].1,
        "Note: Heidegger studies philosohy and epistmology.",
        "stale Fix All batch must not overwrite user edits"
    );

    // 4. Switching tabs mid-run cancels Fix All cleanly.
    let _ = app.update(Message::AutoCorrectAllIssues);
    assert!(app.spell_fix_all_in_flight().is_some());
    let pane = app.workspace.focused_pane;
    let _ = app.update(Message::NewTabInPane(pane));
    assert!(
        app.spell_fix_all_in_flight().is_none(),
        "switching tabs must cancel active Fix All"
    );
    let _ = app.update(Message::SelectTab(pane, 0));
    app.flush_background_workers_sync();
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].1,
        "Note: Heidegger studies philosohy and epistmology.",
        "Fix All cancelled by tab switch must not apply partial edits"
    );

    // 4b. A SpellFixAllReady carrying a stale doc_version is rejected even when job_id matches.
    let _ = app.update(Message::AutoCorrectAllIssues);
    let active = app
        .spell_fix_all_in_flight()
        .expect("in-flight job for stale version check");
    let doc_id = app.inspect_ui_state().active_doc_id.expect("active doc");
    let _ = app.update(Message::Worker(folio_ui::app::WorkerEvent::SpellFixAllReady {
        job_id: active.job_id,
        doc_id: doc_id.0,
        doc_version: u64::MAX,
        replacements: vec![(0, 24..33, "STALE_WRITE".into())],
    }));
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].1,
        "Note: Heidegger studies philosohy and epistmology.",
        "SpellFixAllReady with stale doc_version must be discarded without mutating buffer"
    );

    // 5. Running Fix All to completion commits all 160 fixes in one atomic undoable step.
    let _ = app.update(Message::AutoCorrectAllIssues);
    assert!(app.spell_fix_all_in_flight().is_some());
    app.flush_background_workers_sync();
    assert!(app.spell_fix_all_in_flight().is_none());
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].1,
        "Note: Heidegger studies philosophy and epistemology."
    );
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[79].1,
        "Heidegger studies philosophy and epistemology."
    );
    let _ = app.update(Message::ContextUndo);
    app.flush_background_workers_sync();
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].1,
        "Note: Heidegger studies philosohy and epistmology."
    );
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[79].1,
        "Heidegger studies philosohy and epistmology."
    );
}

#[test]
fn status_bar_checkbox_hides_and_restores_bottom_metrics_hud_and_persists() {
    use iced::Size;
    use iced_test::{Simulator, selector};

    let tmp = TempDir::new().expect("tempdir");
    let settings_path = tmp.path().join("settings.json");
    let doc_path = tmp.path().join("draft.md");
    fs::write(&doc_path, "Alpha beta gamma delta.").expect("write doc");

    let mut app = boot_test_app(settings_path.clone(), vec![doc_path.clone()]);
    assert!(app.settings.show_status_bar, "status bar must be enabled by default");
    // Focus mode hides the HUD by default; stop hiding it so the checkbox itself is under test.
    let _ = app.update(Message::SetHideStatusBarInFocus(false));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(
            sim.find(selector::id("status-hud")).is_ok(),
            "status-hud must render when show_status_bar is true"
        );
    }

    // Open Settings -> Writing tab and click the status bar checkbox.
    let _ = app.update(Message::ToggleSettings);
    let _ = app.update(Message::SelectSettingsTab(
        folio_ui::app::SettingsTab::Writing,
    ));
    let msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        let _ = sim
            .click(selector::id("settings-show-status-bar"))
            .expect("settings-show-status-bar checkbox must exist in Writing settings");
        sim.into_messages().collect()
    };
    for m in msgs {
        let _ = app.update(m);
    }
    assert!(
        !app.settings.show_status_bar,
        "clicking checkbox must turn off show_status_bar"
    );
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(
            sim.find(selector::id("status-hud")).is_err(),
            "status-hud must disappear when show_status_bar is false"
        );
        assert!(
            sim.find("typed today").is_err(),
            "writing metrics must not render when show_status_bar is false"
        );
    }

    // Relaunching from settings.json preserves show_status_bar = false.
    let mut app2 = boot_test_app(settings_path, vec![doc_path]);
    assert!(
        !app2.settings.show_status_bar,
        "show_status_bar = false must persist across relaunch"
    );
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app2.view(),
        );
        assert!(sim.find(selector::id("status-hud")).is_err());
    }

    // Turning it back on restores the bottom metrics HUD.
    let _ = app2.update(Message::SetShowStatusBar(true));
    assert!(app2.settings.show_status_bar);
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app2.view(),
        );
        assert!(sim.find(selector::id("status-hud")).is_ok());
    }
}

#[test]
fn single_tab_titlebar_flattens_into_plain_title_without_new_tab_button_until_multi_tab() {
    use iced::Size;
    use iced_test::{Simulator, selector};

    let tmp = TempDir::new().expect("tempdir");
    let doc_path = tmp.path().join("essay.md");
    fs::write(&doc_path, "# Essay\n\nQuiet writing.").expect("write doc");

    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![doc_path]);
    let pane_id = app.workspace.focused_pane;
    let new_tab_id = format!("pane-new-tab-{}", pane_id.0);

    // Single pane with one tab: flattened window title, no '+' new-tab button.
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(
            sim.find(selector::id("single-tab-window-title")).is_ok(),
            "single-tab mode must render flattened single-tab-window-title"
        );
        assert!(
            sim.find("essay.md").is_ok(),
            "flattened titlebar must show active document title"
        );
        assert!(
            sim.find(selector::id(new_tab_id.clone())).is_err(),
            "single-tab mode must hide the distracting '+' new-tab button"
        );
    }

    // Opening a second tab switches back to interactive tab pills and '+' button.
    let _ = app.update(Message::NewTabInPane(pane_id));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(
            sim.find(selector::id("single-tab-window-title")).is_err(),
            "multi-tab mode must render full tab pills instead of flattened single title"
        );
        assert!(
            sim.find(selector::id(new_tab_id.clone())).is_ok(),
            "multi-tab mode must show the '+' new-tab button"
        );
    }

    // Closing back down to one tab flattens the titlebar again.
    let _ = app.update(Message::CloseTab(pane_id, 1));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim.find(selector::id("single-tab-window-title")).is_ok());
        assert!(sim.find(selector::id(new_tab_id)).is_err());
    }
}

#[test]
fn tab_drag_drop_zones_stay_hidden_on_click_and_tab_bar_until_dragging_over_pane_content() {
    use folio_ui::DropZone;
    use iced::Size;
    use iced_test::Simulator;

    let tmp = TempDir::new().expect("tempdir");
    let mut app = boot_test_app(tmp.path().join("settings.json"), Vec::new());
    let pane_id = app.workspace.focused_pane;
    let _ = app.update(Message::NewTabInPane(pane_id));

    // Clicking a tab starts potential drag state, but split drop labels must NOT appear yet.
    let _ = app.update(Message::TabDragStart(pane_id, 1, "Untitled 2".into()));
    assert!(app.inspect_ui_state().overlays.is_dragging_tab);
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        for label in [
            "Split Top",
            "Split Bottom",
            "Split Left",
            "Split Right",
            "Move Tab Here",
        ] {
            assert!(
                sim.find(label).is_err(),
                "drop zone label {label:?} must stay hidden immediately after clicking a tab"
            );
        }
    }

    // Hovering a tab-bar slot while reordering must still keep pane split zones hidden.
    let _ = app.update(Message::TabHoverDrop(Some((pane_id, DropZone::TabSlot(0)))));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(
            sim.find("Split Right").is_err(),
            "reordering over the tab bar must not show pane split drop zones"
        );
    }

    // Dragging over the pane's document content reveals that pane's split drop zones.
    let _ = app.update(Message::TabHoverDrop(Some((pane_id, DropZone::Right))));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        for label in [
            "Split Top",
            "Split Bottom",
            "Split Left",
            "Split Right",
            "Move Tab Here",
        ] {
            assert!(
                sim.find(label).is_ok(),
                "dragging over pane document content must show {label:?}"
            );
        }
    }

    // Crossing into an adjacent zone must not flicker if the old zone's exit arrives after enter.
    let _ = app.update(Message::TabHoverDrop(Some((pane_id, DropZone::Center))));
    let _ = app.update(Message::TabExitDrop(pane_id, DropZone::Right));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(
            sim.find("Move Tab Here").is_ok(),
            "stale exit from previous zone must not hide active drop zones"
        );
    }

    // Leaving the active zone hides the split drop zones cleanly.
    let _ = app.update(Message::TabExitDrop(pane_id, DropZone::Center));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(
            sim.find("Split Right").is_err(),
            "leaving pane content must hide split drop zones"
        );
    }
}

#[test]
fn tonal_focus_wash_moves_active_pane_tabs_to_top_bar_and_gives_unfocused_panes_recessed_headers() {
    use folio_ui::DropZone;
    use iced::{Event, Size, mouse};
    use iced_test::{Simulator, selector};

    let tmp = TempDir::new().expect("tempdir");
    let doc_a = tmp.path().join("essay.md");
    let doc_b = tmp.path().join("notes.md");
    let doc_c = tmp.path().join("outline.md");
    fs::write(&doc_a, "# Essay\n\nPrimary draft.").expect("write a");
    fs::write(&doc_b, "# Notes\n\nWorking notes.").expect("write b");
    fs::write(&doc_c, "# Outline\n\nReference outline.").expect("write c");

    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![doc_a, doc_b, doc_c]);
    let pane_a = app.workspace.focused_pane;
    // Split outline.md (tab index 2) right into a second pane, then focus back on pane_a.
    let _ = app.update(Message::TabDragStart(pane_a, 2, "outline.md".into()));
    let _ = app.update(Message::TabHoverDrop(Some((pane_a, DropZone::Right))));
    let _ = app.update(Message::TabDropOn(pane_a, DropZone::Right));
    let panes = app.inspect_ui_state().panes;
    assert_eq!(panes.len(), 2, "must have 2 split panes");
    let pane_b = panes
        .iter()
        .find(|p| p.pane_id != pane_a)
        .expect("second pane")
        .pane_id;
    let _ = app.update(Message::TabDragStart(pane_a, 0, "essay.md".into()));
    let _ = app.update(Message::TabDragCancel);
    assert_eq!(app.workspace.focused_pane, pane_a);

    // 1. Focused pane A has NO in-pane header; its tabs and '+' live in the top titlebar
    //    above workspace-root. Unfocused pane B has a quiet recessed header inside its pane.
    let pane_b_tab_center = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        let root_y = sim
            .find(selector::id("workspace-root"))
            .expect("workspace-root")
            .bounds()
            .y;
        assert!(
            sim.find(selector::id(format!("pane-recessed-header-{}", pane_a.0)))
                .is_err(),
            "focused split pane must not render a duplicate in-pane header bar"
        );
        let new_tab_a_y = sim
            .find(selector::id(format!("pane-new-tab-{}", pane_a.0)))
            .expect("focused pane '+' must live in the top bar")
            .bounds()
            .y;
        assert!(
            new_tab_a_y < root_y,
            "focused pane tabs must sit in the top titlebar (y={new_tab_a_y} < root_y={root_y})"
        );
        let header_b = sim
            .find(selector::id(format!("pane-recessed-header-{}", pane_b.0)))
            .expect("unfocused split pane must render its quiet recessed header")
            .bounds();
        assert!(
            header_b.y >= root_y - 0.5,
            "unfocused pane header must sit inside workspace-root"
        );
        sim.find("outline.md")
            .expect("unfocused pane tab label")
            .bounds()
            .center()
    };

    // 2. Clicking the unfocused pane's tab (press + release at same point, no drag) focuses pane B
    //    without accidentally splitting, promotes pane B to the top bar, and gives pane A the
    //    recessed header.
    let press_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        sim.point_at(pane_b_tab_center);
        let _ = sim.simulate([Event::Mouse(mouse::Event::ButtonPressed(
            mouse::Button::Left,
        ))]);
        sim.into_messages().collect()
    };
    for m in press_msgs {
        let _ = app.update(m);
    }
    let release_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        sim.point_at(pane_b_tab_center);
        let _ = sim.simulate([Event::Mouse(mouse::Event::ButtonReleased(
            mouse::Button::Left,
        ))]);
        sim.into_messages().collect()
    };
    for m in release_msgs {
        let _ = app.update(m);
    }

    assert_eq!(
        app.inspect_ui_state().panes.len(),
        2,
        "clicking an unfocused pane tab must not accidentally split the pane"
    );
    assert_eq!(app.workspace.focused_pane, pane_b);
    assert!(!app.inspect_ui_state().overlays.is_dragging_tab);
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(
            sim.find(selector::id(format!("pane-recessed-header-{}", pane_b.0)))
                .is_err(),
            "newly focused pane B must promote its tab to the top bar"
        );
        assert!(
            sim.find(selector::id(format!("pane-recessed-header-{}", pane_a.0)))
                .is_ok(),
            "newly unfocused pane A must now show a recessed header"
        );
    }
}

#[test]
fn opening_search_or_spelling_drawer_after_heading_edit_refreshes_outline_and_map() {
    use folio_ui::LeftDrawer;
    use iced::Size;
    use iced_test::Simulator;

    let tmp = TempDir::new().expect("tempdir");
    let doc_path = tmp.path().join("headings.md");
    fs::write(&doc_path, "# Original Heading\n\nBody paragraph.").expect("write doc");
    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![doc_path]);

    let type_in_editor = |app: &mut FolioApp, s: &str| {
        let msgs: Vec<Message> = {
            let mut sim = Simulator::with_size(
                iced::Settings::default(),
                Size::new(1280.0, 800.0),
                app.view(),
            );
            sim.typewrite(s);
            sim.into_messages().collect()
        };
        for m in msgs {
            let _ = app.update(m);
        }
    };

    // Ensure left sidebar is closed before editing the heading block.
    assert!(!app.inspect_ui_state().panels.outline_open);
    type_in_editor(&mut app, "Revised ");

    // Opening Spelling directly (e.g. from Command Palette) must refresh outline headings + map.
    let _ = app.update(Message::SelectLeftDrawer(LeftDrawer::Spelling));
    let snap = app.inspect_ui_state();
    assert!(snap.panels.outline_open);
    assert_eq!(snap.left_drawer_tab, LeftDrawer::Spelling);
    assert_eq!(
        snap.active_doc_headings.first().map(|(_, t)| t.as_str()),
        Some("Revised Original Heading"),
        "opening Spelling drawer after heading edit must refresh active_doc_headings"
    );
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim.find("Revised Original Heading").is_ok());
    }

    // Close sidebar, edit heading again, and open Search directly.
    let _ = app.update(Message::ToggleOutline);
    assert!(!app.inspect_ui_state().panels.outline_open);
    type_in_editor(&mut app, "Final ");
    let _ = app.update(Message::SelectLeftDrawer(LeftDrawer::Search));
    let snap2 = app.inspect_ui_state();
    assert_eq!(
        snap2.active_doc_headings.first().map(|(_, t)| t.as_str()),
        Some("Revised Final Original Heading"),
        "opening Search drawer after heading edit must refresh active_doc_headings"
    );
}

#[test]
fn split_pane_canvas_geometry_stays_pixel_identical_across_focus_changes_and_splits() {
    use folio_ui::DropZone;
    use iced::Size;
    use iced_test::{Simulator, selector};

    let tmp = TempDir::new().expect("tempdir");
    let doc_a = tmp.path().join("left.md");
    let doc_b = tmp.path().join("right.md");
    fs::write(&doc_a, "# Left\n\nBody A.").expect("write left");
    fs::write(&doc_b, "# Right\n\nBody B.").expect("write right");

    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![doc_a, doc_b]);
    let pane_a = app.workspace.focused_pane;

    let canvas_bounds = |app: &FolioApp, pid: folio_ui::PaneId| {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        sim.find(selector::id(format!("workspace-pane-canvas-{}", pid.0)))
            .expect("canvas bounds")
            .bounds()
    };

    let single_canvas = canvas_bounds(&app, pane_a);

    // Split right so pane_b becomes focused and pane_a becomes unfocused.
    let _ = app.update(Message::TabDragStart(pane_a, 1, "right.md".into()));
    let _ = app.update(Message::TabHoverDrop(Some((pane_a, DropZone::Right))));
    let _ = app.update(Message::TabDropOn(pane_a, DropZone::Right));
    let pane_b = app.workspace.focused_pane;
    assert_ne!(pane_a, pane_b);

    let a_unfocused = canvas_bounds(&app, pane_a);
    let b_focused = canvas_bounds(&app, pane_b);
    assert!(
        (a_unfocused.y - single_canvas.y).abs() < 0.5,
        "pane A top canvas Y must not shift vertically when entering split Workbench mode (before={single_canvas:?}, after={a_unfocused:?})"
    );
    assert!(
        (a_unfocused.y - b_focused.y).abs() < 0.5
            && (a_unfocused.height - b_focused.height).abs() < 0.5,
        "focused and unfocused side-by-side panes must share identical canvas Y and height (a={a_unfocused:?}, b={b_focused:?})"
    );

    // Unfocused mini tab bar sits strictly above pane A's document canvas (zero overlay).
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        let hdr = sim
            .find(selector::id(format!("pane-recessed-header-{}", pane_a.0)))
            .expect("unfocused recessed header")
            .bounds();
        assert!(
            hdr.y + hdr.height <= a_unfocused.y + 0.5,
            "mini tab bar must sit strictly above the document canvas without overlapping it (hdr={hdr:?}, canvas={a_unfocused:?})"
        );
    }

    // Transfer focus back to pane A: neither pane's canvas may move by even half a pixel.
    let _ = app.update(Message::SelectTab(pane_a, 0));
    assert_eq!(app.workspace.focused_pane, pane_a);
    let a_focused = canvas_bounds(&app, pane_a);
    let b_unfocused = canvas_bounds(&app, pane_b);
    assert!(
        (a_focused.y - a_unfocused.y).abs() < 0.5
            && (a_focused.height - a_unfocused.height).abs() < 0.5,
        "pane A canvas shifted on focus gain (unfocused={a_unfocused:?}, focused={a_focused:?})"
    );
    assert!(
        (b_unfocused.y - b_focused.y).abs() < 0.5
            && (b_unfocused.height - b_focused.height).abs() < 0.5,
        "pane B canvas shifted on focus loss (focused={b_focused:?}, unfocused={b_unfocused:?})"
    );
}

#[test]
fn citation_autocomplete_stays_closed_while_command_palette_is_open() {
    use folio_core::{DocPos, KeyStroke};
    use folio_ui::{PaletteHotkey, PaletteMessage};

    let tmp = TempDir::new().expect("tempdir");
    let doc_path = tmp.path().join("cite.md");
    fs::write(&doc_path, "# Essay\n\nBody text [@kant").expect("write doc");

    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![doc_path]);
    let pane_id = app.workspace.focused_pane;

    // Open Command Palette via CUA hotkey, then simulate focus returning via SelectTab while
    // Command Palette remains open, and send a cursor move inside the `[@kant` trigger.
    let _ = app.update(Message::Palette(PaletteMessage::Hotkey(
        PaletteHotkey::CtrlShiftP,
    )));
    assert!(app.is_command_palette_open());
    let _ = app.update(Message::SelectTab(pane_id, 0));
    assert!(app.is_command_palette_open());

    app.set_active_cursor_and_mark(DocPos::new(1, "Body text [@kan".len()), None);
    app.dispatch_editor_key_stroke(KeyStroke::plain('t'));

    assert!(
        app.active_autocomplete_snapshot().is_none(),
        "citation autocomplete must stay closed while Command Palette is open"
    );
}

#[test]
fn command_palette_smart_closing_search_clears_wgpu_search_highlights() {
    use folio_ui::{PaletteCommandId, PaletteMessage};

    let tmp = TempDir::new().expect("tempdir");
    let doc_path = tmp.path().join("search.md");
    fs::write(&doc_path, "# Study\n\nAlpha target and second target here.").expect("write doc");

    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![doc_path]);

    // Open Search and match "target" so wgpu search_highlights is actively populated.
    let _ = app.update(Message::OpenSearchPanel { replace: false });
    let _ = app.update(Message::SearchQueryChanged("target".into()));
    app.flush_background_workers_sync();
    assert!(
        !app.services.search_highlights.load_full().is_empty(),
        "precondition: active Search query must populate wgpu search_highlights"
    );

    // Smart-close Search via Command Palette ToggleSearch.
    let _ = app.update(Message::Palette(PaletteMessage::Open));
    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::ToggleSearch,
    )));
    assert!(!app.inspect_ui_state().panels.outline_open);
    assert!(
        app.services.search_highlights.load_full().is_empty(),
        "smart-closing Search via Command Palette must clear wgpu search_highlights immediately"
    );
}

#[test]
fn command_palette_smart_closing_replace_clears_highlights_without_reseeding_query() {
    use folio_core::DocPos;
    use folio_ui::{PaletteCommandId, PaletteMessage};

    let tmp = TempDir::new().expect("tempdir");
    let doc_path = tmp.path().join("replace.md");
    fs::write(&doc_path, "# Study\n\nAlpha target and Beta here.").expect("write doc");

    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![doc_path]);

    // Open Replace, match "target", then select "Beta" in the document.
    let _ = app.update(Message::OpenSearchPanel { replace: true });
    let _ = app.update(Message::SearchQueryChanged("target".into()));
    app.flush_background_workers_sync();
    assert!(!app.services.search_highlights.load_full().is_empty());

    let beta_start = "Alpha target and ".len();
    app.set_active_cursor_and_mark(
        DocPos::new(1, beta_start + "Beta".len()),
        Some(DocPos::new(1, beta_start)),
    );

    // Smart-closing Replace via Command Palette must close the panel, clear wgpu highlights,
    // and preserve the existing "target" query rather than reseeding from the "Beta" selection.
    let _ = app.update(Message::Palette(PaletteMessage::Open));
    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::ToggleReplace,
    )));
    assert!(!app.inspect_ui_state().panels.outline_open);
    assert_eq!(app.search.query, "target");
    assert!(
        app.services.search_highlights.load_full().is_empty(),
        "smart-closing Replace via Command Palette must clear wgpu search_highlights"
    );
}

#[test]
fn command_palette_library_filter_switches_between_filters_and_smart_closes_on_repeat() {
    use folio_cite::LibraryFilter;
    use folio_ui::{PaletteCommandId, PaletteMessage, RightDrawer};

    let tmp = TempDir::new().expect("tempdir");
    let mut app = boot_test_app(tmp.path().join("settings.json"), Vec::new());

    // Open Library directly on History.
    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::ToggleHistory,
    )));
    assert!(app.inspect_ui_state().panels.right_panel_open);
    assert_eq!(
        app.inspect_ui_state().right_drawer_tab,
        RightDrawer::AllBookmarks
    );
    assert_eq!(app.active_library_filter(), LibraryFilter::History);

    // Running Bookmarks while History is open must stay open and switch the filter.
    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::ToggleBookmarks,
    )));
    assert!(app.inspect_ui_state().panels.right_panel_open);
    assert_eq!(app.active_library_filter(), LibraryFilter::Bookmarks);

    // Running Bookmarks a second time when already active must smart-close the right panel.
    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::ToggleBookmarks,
    )));
    assert!(!app.inspect_ui_state().panels.right_panel_open);
}

#[test]
fn tonal_focus_side_panels_omit_titlebar_and_active_pane_seams_but_mark_recessed_neighbors() {
    use folio_ui::DropZone;
    use iced::Size;
    use iced_test::{Simulator, selector};

    let tmp = TempDir::new().expect("tempdir");
    let doc_a = tmp.path().join("a.md");
    let doc_b = tmp.path().join("b.md");
    fs::write(&doc_a, "# Alpha\n\nPrimary.").expect("write a");
    fs::write(&doc_b, "# Beta\n\nSecondary.").expect("write b");

    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![doc_a, doc_b]);
    if !app.inspect_ui_state().panels.outline_open {
        let _ = app.update(Message::ToggleOutline);
    }
    if !app.inspect_ui_state().panels.right_panel_open {
        let _ = app.update(Message::ToggleRightPanel);
    }
    let pane_a = app.workspace.focused_pane;

    // 1. Single active pane with both sidebars open: workspace-root sits flush at y = 41.0
    //    (1 px outer border + 40 px titlebar, zero seam line below titlebar) and renders no
    //    panel seams on the active pane.
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        let root_bounds = sim
            .find(selector::id("workspace-root"))
            .expect("workspace-root")
            .bounds();
        assert!(
            (root_bounds.y - 41.0).abs() < 0.5,
            "workspace-root must sit flush against the 40 px titlebar with no seam line (got y={})",
            root_bounds.y
        );
        assert!(
            sim.find(selector::id(format!("pane-seam-left-{}", pane_a.0)))
                .is_err()
        );
        assert!(
            sim.find(selector::id(format!("pane-seam-right-{}", pane_a.0)))
                .is_err()
        );
    }

    // 2. Vertical split: pane_a (left, focused) | pane_b (right, unfocused).
    //    Floating document sheet cards sit on the seamless paper_recessed desk separated by an
    //    8 px desk gap with zero 1 px `pane-seam-*` clutter on any edge.
    let _ = app.update(Message::TabDragStart(pane_a, 1, "b.md".into()));
    let _ = app.update(Message::TabHoverDrop(Some((pane_a, DropZone::Right))));
    let _ = app.update(Message::TabDropOn(pane_a, DropZone::Right));
    let pane_b = app
        .inspect_ui_state()
        .panes
        .iter()
        .find(|p| p.pane_id != pane_a)
        .expect("pane_b")
        .pane_id;
    let _ = app.update(Message::TabDragStart(pane_a, 0, "a.md".into()));
    let _ = app.update(Message::TabDragCancel);
    assert_eq!(app.workspace.focused_pane, pane_a);

    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        for pane_id in [pane_a, pane_b] {
            for side in ["left", "right", "top", "bottom"] {
                assert!(
                    sim.find(selector::id(format!("pane-seam-{side}-{}", pane_id.0)))
                        .is_err(),
                    "borderless floating sheet workspace must not render pane-seam-{side}-{}",
                    pane_id.0
                );
            }
        }
        let a_bounds = sim
            .find(selector::id(format!("workspace-pane-{}", pane_a.0)))
            .expect("workspace-pane-a")
            .bounds();
        let b_bounds = sim
            .find(selector::id(format!("workspace-pane-{}", pane_b.0)))
            .expect("workspace-pane-b")
            .bounds();
        let gap = b_bounds.x - (a_bounds.x + a_bounds.width);
        assert!(
            gap >= 6.0,
            "split floating document cards must be separated by a visible desk gap (got {gap} px)"
        );
    }
}

#[test]
fn hovering_same_link_after_modal_dismissal_restores_status_hud_preview() {
    use folio_ui::VisibleLinkRect;
    use iced::{Event, Point, Size, mouse};
    use iced_test::{Simulator, selector};

    let tmp = TempDir::new().expect("tempdir");
    let doc = tmp.path().join("links.md");
    fs::write(&doc, "# Links\n\nVisit [Folio](https://folio.dev/docs).\n").expect("write");

    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![doc]);
    let pane_id = app.workspace.focused_pane;
    app.set_visible_links_for_tests(vec![VisibleLinkRect {
        block_idx: 1,
        raw_range: 6..36,
        target: "https://folio.dev/docs".into(),
        kind: folio_ui::VisibleLinkKind::Link,
        x: 32.0,
        y: 32.0,
        width: 120.0,
        height: 22.0,
    }]);

    let canvas = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        sim.find(selector::id(format!("workspace-pane-canvas-{}", pane_id.0)))
            .expect("canvas")
            .bounds()
    };
    let hover_pt = Point::new(canvas.x + 80.0, canvas.y + 42.0);

    let hover_once = |app: &mut FolioApp| {
        let msgs: Vec<Message> = {
            let mut sim = Simulator::with_size(
                iced::Settings::default(),
                Size::new(1280.0, 800.0),
                app.view(),
            );
            sim.point_at(hover_pt);
            let _ = sim.simulate([Event::Mouse(mouse::Event::CursorMoved {
                position: hover_pt,
            })]);
            sim.into_messages().collect()
        };
        for m in msgs {
            let _ = app.update(m);
        }
    };

    hover_once(&mut app);
    assert_eq!(app.hovered_link(), Some((pane_id, "https://folio.dev/docs")));

    let _ = app.update(Message::Palette(folio_ui::PaletteMessage::Open));
    assert_eq!(app.hovered_link(), None);
    let _ = app.update(Message::DismissOverlay);

    hover_once(&mut app);
    assert_eq!(
        app.hovered_link(),
        Some((pane_id, "https://folio.dev/docs")),
        "hovering the same link after closing a modal must re-publish status HUD preview"
    );
}

#[test]
fn context_menu_open_link_stays_clickable_in_short_vertically_split_pane() {
    use folio_core::DocPos;
    use folio_ui::DropZone;
    use iced::Size;
    use iced_test::{Simulator, selector};
    use std::sync::Mutex;

    let tmp = TempDir::new().expect("tempdir");
    let a = tmp.path().join("a.md");
    let b = tmp.path().join("b.md");
    let c = tmp.path().join("c.md");
    fs::write(&a, "# A\n\nAlpha [LinkA](https://folio.dev/a).\n").expect("write a");
    fs::write(&b, "# B\n\nBeta [LinkB](https://folio.dev/b).\n").expect("write b");
    fs::write(&c, "# C\n\nGamma [CtxLink](https://folio.dev/ctx-split).\n").expect("write c");

    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![a, b, c]);
    let opened: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&opened);
    app.set_external_opener(Arc::new(move |url: &str| {
        sink.lock().expect("lock").push(url.to_owned());
    }));

    // Split vertically twice via Top so the top leaf pane is only ~155 px tall.
    let p1 = app.workspace.focused_pane;
    let _ = app.update(Message::TabDragStart(p1, 2, "c.md".into()));
    let _ = app.update(Message::TabDropOn(p1, DropZone::Top));
    let p2 = app.workspace.focused_pane;
    let _ = app.update(Message::TabDragStart(p1, 1, "b.md".into()));
    let _ = app.update(Message::TabDropOn(p2, DropZone::Top));
    let top_pane = app.workspace.focused_pane;
    let _ = app.update(Message::SelectTab(p2, 0));
    let _ = app.update(Message::SelectTab(top_pane, 0));

    app.insert_text_in_active_pane(" [CtxLink](https://folio.dev/ctx-split)");
    let (block_idx, offset) = app
        .inspect_ui_state()
        .active_doc_blocks
        .iter()
        .enumerate()
        .rev()
        .find_map(|(bi, (_, txt))| txt.find("[CtxLink]").map(|off| (bi, off + 2)))
        .expect("link in top pane");

    let _ = app.update(Message::Document(DocumentSignal::ContextMenuRequested {
        pane_id: top_pane.0,
        window_x: 121.0,
        window_y: 189.0,
        has_selection: false,
        click_pos: DocPos::new(block_idx, offset),
    }));

    let msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        let canvas = sim
            .find(selector::id(format!("workspace-pane-canvas-{}", top_pane.0)))
            .expect("top pane canvas")
            .bounds();
        let item = sim.find("Open link").expect("Open link row visible");
        let b = item.bounds();
        let vb = item.visible_bounds();
        sim.point_at(b.center());
        let _ = sim.simulate(iced_test::simulator::click());
        let collected: Vec<_> = sim.into_messages().collect();
        assert!(
            !collected.is_empty(),
            "Open link click emitted zero messages (canvas={canvas:?}, item_bounds={b:?}, item_visible={vb:?})"
        );
        collected
    };
    for m in msgs {
        let _ = app.update(m);
    }
    assert_eq!(
        opened.lock().expect("lock").as_slice(),
        &["https://folio.dev/ctx-split"]
    );
}

#[test]
fn narrow_triple_split_pane_keeps_selection_link_input_visible_and_clickable() {
    use folio_core::DocPos;
    use folio_ui::DropZone;
    use folio_ui::app::{SELECTION_LINK_BUTTON_ID, SELECTION_LINK_INPUT_ID};
    use iced::Size;
    use iced_test::{Simulator, selector};

    let tmp = TempDir::new().expect("tempdir");
    let mut app = boot_test_app(tmp.path().join("settings.json"), Vec::new());

    // Open two additional tabs and split left + right to mirror the shrunk Layer 2 counterexample
    // where the focused pane is narrow (~260..320 px).
    let root = app.workspace.focused_pane;
    let _ = app.update(Message::NewTabInPane(root));
    let _ = app.update(Message::NewTabInPane(root));
    let _ = app.update(Message::TabDragStart(root, 1, "b.md".into()));
    let _ = app.update(Message::TabDropOn(root, DropZone::Left));
    let p0 = app.inspect_ui_state().panes[0].pane_id;
    let _ = app.update(Message::NewTabInPane(p0));
    let _ = app.update(Message::TabDragStart(p0, 1, "c.md".into()));
    let _ = app.update(Message::TabDropOn(p0, DropZone::Right));

    app.insert_text_in_active_pane("alpha beta");
    app.set_active_cursor_and_mark(DocPos::new(0, 5), Some(DocPos::new(0, 0)));

    let open_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        sim.click(selector::id(SELECTION_LINK_BUTTON_ID))
            .expect("click link icon in narrow split pane");
        sim.into_messages().collect()
    };
    for m in open_msgs {
        let _ = app.update(m);
    }

    let mut sim = Simulator::with_size(
        iced::Settings::default(),
        Size::new(1280.0, 800.0),
        app.view(),
    );
    let input = sim
        .find(selector::id(SELECTION_LINK_INPUT_ID))
        .expect("selection link input must exist in narrow split pane");
    assert!(
        input.bounds().width >= 60.0,
        "selection link input must stay visible instead of collapsing to 0 px: {:?}",
        input.bounds()
    );
    sim.click(selector::id(SELECTION_LINK_INPUT_ID))
        .expect("selection link input must be clickable in narrow split pane");
}

fn boot_test_app_with_citation(
    tmp: &TempDir,
    cli_paths: Vec<PathBuf>,
    cite_key: &str,
) -> FolioApp {
    use folio_cite::{BookmarkCitation, CitationKind, CitationStore, SourceKind};

    let db_path = tmp.path().join("citations.sqlite");
    {
        let mut store = CitationStore::open(&db_path).expect("open citation store");
        store
            .upsert_manual_citation(&BookmarkCitation {
                id: 1,
                cite_key: cite_key.into(),
                title: "Critique of Pure Reason".into(),
                url: format!("https://example.org/{cite_key}"),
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
    let (mut app, _task) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict: shared_spell_dict(),
        personal_dict: PersonalDictionary::default(),
        cli_paths,
        settings_path: Some(tmp.path().join("settings.json")),
        citations_db_path: Some(db_path),
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    app.flush_background_workers_sync();
    app
}

fn trigger_citation_autocomplete(app: &mut FolioApp, offset: usize) {
    use folio_core::{DocPos, Key, KeyStroke, Modifiers};

    app.set_active_cursor_and_mark(DocPos::new(0, offset), None);
    for ch in " [@kant".chars() {
        let stroke = if ch == ' ' {
            KeyStroke::new(Key::Space, Modifiers::NONE)
        } else {
            KeyStroke::plain(ch)
        };
        app.dispatch_editor_key_stroke(stroke);
    }
}

fn assert_window_modal_mutual_exclusion(app: &mut FolioApp) {
    use folio_ui::app::FileMenuSubmenu;
    use folio_ui::command_palette::PaletteMessage;

    // 1. Settings -> clears hover target.
    let _ = app.update(Message::ToggleSettings);
    assert!(app.inspect_ui_state().overlays.settings_open);
    assert!(app.hovered_link().is_none());

    // 2. FileMenu replaces Settings.
    let _ = app.update(Message::ToggleFileMenu);
    let _ = app.update(Message::SetFileMenuSubmenu(FileMenuSubmenu::Recent));
    let snap = app.inspect_ui_state();
    assert!(snap.overlays.file_menu_open);
    assert!(!snap.overlays.settings_open);
    assert_eq!(snap.file_menu_sub, FileMenuSubmenu::Recent);

    // 3. CommandPalette replaces FileMenu (and resets FileMenu submenu).
    let _ = app.update(Message::Palette(PaletteMessage::Open));
    let snap = app.inspect_ui_state();
    assert!(app.is_command_palette_open());
    assert!(!snap.overlays.file_menu_open);
    assert_eq!(snap.file_menu_sub, FileMenuSubmenu::None);

    // 4. CitationEditor replaces CommandPalette.
    let _ = app.update(Message::OpenCitationEditor("kant1781".into()));
    assert!(app.is_citation_editor_open());
    assert!(!app.is_command_palette_open());
}

#[test]
fn active_overlay_enforces_mutual_exclusion_across_modals_popups_and_selection_link_editor() {
    use folio_core::{BlockFlags, DocPos, KeyStroke, KeymapMode};
    use folio_ui::app::{
        BlockExportAction, BlockExportKind, BlockFlagAction, SelectionFormatAction,
    };
    use folio_ui::doc_widget::DocumentSignal;

    let tmp = TempDir::new().expect("tempdir");
    let alpha = tmp.path().join("alpha.md");
    fs::write(&alpha, "Alpha beta gamma.\n\nSecond paragraph.").expect("write alpha");

    let mut app = boot_test_app_with_citation(&tmp, vec![alpha], "kant1781");
    let _ = app.update(Message::SetKeymap(KeymapMode::Emacs));
    let pane = app.workspace.focused_pane;

    // Seed a link hover so we also verify opening an overlay clears hover targets.
    let _ = app.update(Message::Document(DocumentSignal::LinkHoverChanged {
        pane_id: pane.0,
        target: Some("https://example.org/hover".into()),
    }));
    assert_eq!(app.hovered_link(), Some((pane, "https://example.org/hover")));

    assert_window_modal_mutual_exclusion(&mut app);

    // 5. ContextMenu replaces CitationEditor.
    let _ = app.update(Message::Document(DocumentSignal::ContextMenuRequested {
        pane_id: pane.0,
        window_x: 100.0,
        window_y: 100.0,
        has_selection: false,
        click_pos: DocPos::new(0, 0),
    }));
    assert!(app.is_context_menu_open());
    assert!(!app.is_citation_editor_open());

    // 6. InsertPicker replaces ContextMenu.
    let _ = app.update(Message::OpenInsertPicker(pane, 0, 120.0, 120.0));
    assert!(!app.is_context_menu_open());
    assert!(app.shortcut_context().is_palette_like());

    // 7. BlockMenu replaces InsertPicker.
    let _ = app.update(Message::Document(
        DocumentSignal::BlockSelectionMenuRequested {
            pane_id: pane.0,
            anchor_block: 0,
        },
    ));
    assert!(app.shortcut_context().is_empty_block_menu());

    // 8. BlockExportMenu replaces BlockMenu.
    let _ = app.update(Message::BlockExport(BlockExportAction::Open {
        pane_id: pane,
        block_idx: 0,
        kind: BlockExportKind::Table,
        right_x: 320.0,
        top_y: 120.0,
    }));
    assert!(!app.shortcut_context().is_empty_block_menu());
    assert!(app.shortcut_context().has_dismissable_overlay());

    // 9. CommentEditor replaces BlockExportMenu.
    let _ = app.update(Message::BlockFlag(BlockFlagAction::OpenCommentEditor {
        pane_id: pane,
        block_idx: 0,
        comment_idx: None,
        default_flags: BlockFlags::TODO,
    }));
    assert!(app.shortcut_context().has_dismissable_overlay());

    // 10. SelectionLinkEditor replaces CommentEditor when text is selected.
    app.set_active_cursor_and_mark(DocPos::new(0, 5), Some(DocPos::new(0, 0)));
    let _ = app.update(Message::SelectionFormat(
        SelectionFormatAction::OpenLinkEditor,
    ));
    assert!(app.shortcut_context().has_dismissable_overlay());

    // 11. KillRingPicker replaces SelectionLinkEditor.
    app.dispatch_editor_key_stroke(KeyStroke::ctrl('c'));
    app.dispatch_editor_key_stroke(KeyStroke::plain('y'));
    assert!(app.is_kill_ring_picker_open());

    // 12. Dismiss KillRingPicker, trigger Autocomplete, then verify SelectionLinkEditor replaces it.
    let _ = app.update(Message::DismissOverlay);
    assert!(!app.is_kill_ring_picker_open());
    trigger_citation_autocomplete(&mut app, 17);
    assert!(app.active_autocomplete_snapshot().is_some());
    let _ = app.update(Message::SelectionFormat(
        SelectionFormatAction::OpenLinkEditor,
    ));
    assert!(
        app.active_autocomplete_snapshot().is_none(),
        "opening SelectionLinkEditor must replace Autocomplete"
    );
    assert!(app.shortcut_context().has_dismissable_overlay());
}

#[test]
fn settings_reopen_remembers_last_selected_tab_after_other_overlays() {
    use folio_ui::app::SettingsTab;

    let tmp = TempDir::new().expect("tempdir");
    let mut app = boot_test_app(tmp.path().join("settings.json"), Vec::new());

    let _ = app.update(Message::ToggleSettings);
    assert!(app.inspect_ui_state().overlays.settings_open);
    let _ = app.update(Message::SelectSettingsTab(SettingsTab::Citations));
    assert_eq!(app.active_settings_tab(), SettingsTab::Citations);

    // Replace Settings with FileMenu, then reopen Settings: the last tab must be preserved.
    let _ = app.update(Message::ToggleFileMenu);
    assert!(!app.inspect_ui_state().overlays.settings_open);
    assert!(app.inspect_ui_state().overlays.file_menu_open);

    let _ = app.update(Message::ToggleSettings);
    let snap = app.inspect_ui_state();
    assert!(snap.overlays.settings_open);
    assert!(!snap.overlays.file_menu_open);
    assert_eq!(snap.settings_tab, SettingsTab::Citations);
}

#[test]
fn active_drag_enforces_tab_vs_block_drag_mutual_exclusion_and_cleanup() {
    let tmp = TempDir::new().expect("tempdir");
    let alpha = tmp.path().join("alpha.md");
    fs::write(&alpha, "First block.\n\nSecond block.").expect("write alpha");

    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![alpha]);
    let pane = app.workspace.focused_pane;
    let _ = app.update(Message::NewTabInPane(pane));
    let _ = app.update(Message::SelectTab(pane, 0));

    // Start a tab drag, then start a block drag: ActiveDrag replaces the tab drag.
    let _ = app.update(Message::TabDragStart(pane, 0, "alpha.md".into()));
    assert!(app.inspect_ui_state().overlays.is_dragging_tab);

    let _ = app.update(Message::BlockGripperPress(pane, 0, 48.0, 48.0));
    assert!(
        !app.inspect_ui_state().overlays.is_dragging_tab,
        "starting a block drag must replace any active tab drag"
    );
    let _ = app.update(Message::BlockDragMove(180.0));
    let _ = app.update(Message::BlockDragRelease);
    assert!(!app.inspect_ui_state().overlays.is_dragging_tab);

    // Start a block drag, then start a tab drag: tab drag replaces block drag so a stale
    // BlockDragRelease must NOT open BlockMenu.
    let _ = app.update(Message::BlockGripperPress(pane, 0, 48.0, 48.0));
    let _ = app.update(Message::TabDragStart(pane, 0, "alpha.md".into()));
    assert!(app.inspect_ui_state().overlays.is_dragging_tab);

    let _ = app.update(Message::BlockDragRelease);
    assert!(
        !app.shortcut_context().is_empty_block_menu(),
        "stale BlockDragRelease after tab drag replaced block drag must be a no-op"
    );
    assert!(app.inspect_ui_state().overlays.is_dragging_tab);

    let _ = app.update(Message::TabDragCancel);
    assert!(!app.inspect_ui_state().overlays.is_dragging_tab);
    assert!(app.is_editor_focused());
}

#[test]
fn dismiss_overlay_closes_each_overlay_restores_focus_and_clears_block_selection() {
    use folio_core::{BlockFlags, DocPos};
    use folio_ui::app::{
        BlockExportAction, BlockExportKind, BlockFlagAction, SelectionFormatAction,
    };
    use folio_ui::command_palette::PaletteMessage;
    use folio_ui::doc_widget::DocumentSignal;

    let tmp = TempDir::new().expect("tempdir");
    let alpha = tmp.path().join("alpha.md");
    fs::write(&alpha, "Alpha beta gamma.\n\nSecond block.").expect("write alpha");

    let mut app = boot_test_app_with_citation(&tmp, vec![alpha], "kant1781");
    let pane = app.workspace.focused_pane;

    // Clicking gripper without dragging opens BlockMenu and selects block 0; Escape must
    // close BlockMenu, clear selected_blocks, and restore editor focus.
    let _ = app.update(Message::BlockGripperPress(pane, 0, 48.0, 48.0));
    let _ = app.update(Message::BlockDragRelease);
    assert!(app.shortcut_context().is_empty_block_menu());
    assert_eq!(app.active_selected_block_count(), 1);
    let _ = app.update(Message::DismissOverlay);
    assert!(!app.shortcut_context().has_dismissable_overlay());
    assert_eq!(
        app.active_selected_block_count(),
        0,
        "DismissOverlay on BlockMenu must clear selected_blocks"
    );
    assert!(app.is_editor_focused());

    // Every focus-restoring overlay closes cleanly on DismissOverlay and restores editor focus.
    type OverlayOpener = (&'static str, Box<dyn FnOnce(&mut FolioApp)>);
    let openers: Vec<OverlayOpener> = vec![
        ("Settings", Box::new(|a| { let _ = a.update(Message::ToggleSettings); })),
        ("FileMenu", Box::new(|a| { let _ = a.update(Message::ToggleFileMenu); })),
        (
            "CommandPalette",
            Box::new(|a| { let _ = a.update(Message::Palette(PaletteMessage::Open)); }),
        ),
        (
            "CitationEditor",
            Box::new(|a| { let _ = a.update(Message::OpenCitationEditor("kant1781".into())); }),
        ),
        (
            "ContextMenu",
            Box::new(move |a| {
                let _ = a.update(Message::Document(DocumentSignal::ContextMenuRequested {
                    pane_id: pane.0,
                    window_x: 90.0,
                    window_y: 90.0,
                    has_selection: false,
                    click_pos: DocPos::new(0, 0),
                }));
            }),
        ),
        (
            "InsertPicker",
            Box::new(move |a| {
                let _ = a.update(Message::OpenInsertPicker(pane, 0, 120.0, 120.0));
            }),
        ),
        (
            "BlockExportMenu",
            Box::new(move |a| {
                let _ = a.update(Message::BlockExport(BlockExportAction::Open {
                    pane_id: pane,
                    block_idx: 0,
                    kind: BlockExportKind::Table,
                    right_x: 300.0,
                    top_y: 100.0,
                }));
            }),
        ),
        (
            "CommentEditor",
            Box::new(move |a| {
                let _ = a.update(Message::BlockFlag(BlockFlagAction::OpenCommentEditor {
                    pane_id: pane,
                    block_idx: 0,
                    comment_idx: None,
                    default_flags: BlockFlags::TODO,
                }));
            }),
        ),
        (
            "SelectionLinkEditor",
            Box::new(|a| {
                a.set_active_cursor_and_mark(DocPos::new(0, 5), Some(DocPos::new(0, 0)));
                let _ = a.update(Message::SelectionFormat(
                    SelectionFormatAction::OpenLinkEditor,
                ));
            }),
        ),
    ];

    for (name, open) in openers {
        open(&mut app);
        assert!(
            app.shortcut_context().has_dismissable_overlay(),
            "{name} must report has_dismissable_overlay = true"
        );
        let _ = app.update(Message::DismissOverlay);
        assert!(
            !app.shortcut_context().has_dismissable_overlay(),
            "DismissOverlay must close {name}"
        );
        assert!(
            app.is_editor_focused(),
            "DismissOverlay on {name} must restore editor focus"
        );
    }

    // Autocomplete also closes cleanly on DismissOverlay.
    trigger_citation_autocomplete(&mut app, 17);
    assert!(app.active_autocomplete_snapshot().is_some());
    assert!(app.shortcut_context().has_dismissable_overlay());
    let _ = app.update(Message::DismissOverlay);
    assert!(app.active_autocomplete_snapshot().is_none());
    assert!(!app.shortcut_context().has_dismissable_overlay());
}

fn assert_single_authority_settings_values(
    app: &FolioApp,
    expected_recent: &[std::path::PathBuf],
) {
    use folio_cite::{BibliographyPlacement, CitationStyle};
    use folio_core::KeymapMode;
    use folio_typo::{ArticleFont, RasterMode};
    use folio_ui::{FocusDimmingMode, LeftDrawer, RightDrawer, ThemePreference};

    assert_eq!(app.settings.article_font, ArticleFont::StixTwoText);
    assert_eq!(app.settings.theme, ThemePreference::WarmSepia);
    assert_eq!(app.settings.raster_mode, RasterMode::Grayscale);
    assert_eq!(app.settings.focus_dimming, FocusDimmingMode::Sentence);
    assert!(app.settings.typewriter_scroll);
    assert!(!app.settings.show_status_bar);
    assert_eq!(app.settings.keymap_mode, KeymapMode::Cua);
    assert_eq!(app.settings.citation_style, CitationStyle::ChicagoNotes);
    assert_eq!(app.settings.placement, BibliographyPlacement::Footnote);
    assert!(!app.settings.spellcheck_enabled);
    assert_eq!(app.settings.author.name, "Ada Lovelace");
    assert_eq!(app.settings.author.affiliation, "Analytical Engine Lab");
    assert!(app.settings.panels.outline_open);
    assert!(app.settings.panels.right_panel_open);
    assert_eq!(app.settings.left_drawer_tab, LeftDrawer::Spelling);
    assert_eq!(app.settings.right_drawer_tab, RightDrawer::AllBookmarks);
    assert_eq!(app.settings.recent_files, expected_recent);
}

#[test]
fn single_authority_settings_and_typo_sync_round_trip_without_drift() {
    use folio_cite::{BibliographyPlacement, CitationStyle};
    use folio_core::KeymapMode;
    use folio_typo::{AlignmentMode, ArticleFont, HeadingAlignment, RasterMode};
    use folio_ui::app::{
        FocusDimmingChoice, FontChoice, HeadingAlignmentChoice, RasterChoice, StyleChoice,
        ThemeChoice,
    };
    use folio_ui::settings::{AppSettings, AuthorField};
    use folio_ui::{FocusDimmingMode, LeftDrawer, RightDrawer, ThemePreference};

    let tmp = TempDir::new().expect("tempdir");
    let settings_path = tmp.path().join("settings.json");
    let doc_a = tmp.path().join("alpha.md");
    let doc_b = tmp.path().join("beta.md");
    fs::write(&doc_a, "# Alpha\n\nBody paragraph.").expect("write alpha");
    fs::write(&doc_b, "# Beta\n\nSecond document.").expect("write beta");

    let mut app = boot_test_app(settings_path.clone(), vec![doc_a.clone()]);
    app.check_state_invariants();
    assert_eq!(app.typo, app.settings.to_typography_config());

    let mutations = vec![
        Message::SelectArticleFont(FontChoice(ArticleFont::StixTwoText)),
        Message::StepFontSize(2.0),
        Message::StepLineHeight(0.15),
        Message::StepMeasure(40.0),
        Message::SetAlignment(AlignmentMode::RaggedRight),
        Message::SetHeadingAlignment(HeadingAlignmentChoice(HeadingAlignment::Centered)),
        Message::SetLigatures(false),
        Message::SetHyphenation(false),
        Message::SetHangingPunctuation(false),
        Message::SelectTheme(ThemeChoice(ThemePreference::WarmSepia)),
        Message::SetRasterMode(RasterChoice(RasterMode::Grayscale)),
        Message::SetFocusDimming(FocusDimmingChoice(FocusDimmingMode::Sentence)),
        Message::SetTypewriter(true),
        Message::SetShowStatusBar(false),
        Message::SetKeymap(KeymapMode::Cua),
        Message::SelectDefaultCitationStyle(StyleChoice(CitationStyle::ChicagoNotes)),
        Message::SelectDefaultPlacement(BibliographyPlacement::Footnote),
        Message::SetSpellcheck(false),
        Message::StepGhostMinChars(2),
        Message::SetAuthorField(AuthorField::Name, "Ada Lovelace".into()),
        Message::SetAuthorField(AuthorField::Affiliation, "Analytical Engine Lab".into()),
        Message::SelectLeftDrawer(LeftDrawer::Spelling),
        Message::SelectRightDrawer(RightDrawer::AllBookmarks),
        Message::OpenRecentFile(doc_b.clone()),
    ];

    for msg in mutations {
        let _ = app.update(msg);
        app.check_state_invariants();
        assert_eq!(app.typo, app.settings.to_typography_config());
    }

    assert_single_authority_settings_values(&app, &[doc_b, doc_a]);

    let snap = app.inspect_ui_state();
    assert_eq!(snap.persisted_settings, app.settings);
    assert_eq!(snap.panels, app.settings.panels);
    assert_eq!(snap.left_drawer_tab, app.settings.left_drawer_tab);
    assert_eq!(snap.right_drawer_tab, app.settings.right_drawer_tab);
    assert_eq!(snap.recent_files, app.settings.recent_files);

    let on_disk = AppSettings::load_from_path(&settings_path);
    assert_eq!(on_disk, app.settings.clone().sanitized());

    let rebooted = boot_test_app(settings_path, Vec::new());
    rebooted.check_state_invariants();
    assert_eq!(rebooted.settings, on_disk);
    assert_eq!(rebooted.typo, rebooted.settings.to_typography_config());
}

#[test]
fn hover_state_clear_transient_resets_transient_targets_cleanly() {
    use folio_core::BlockType;
    use folio_ui::app::HoverState;
    use folio_ui::{DropZone, PaneId, VisibleBlockRect, VisibleCitationRect};

    let pane = PaneId(1);
    let mut hover = HoverState {
        drop: Some((pane, DropZone::Center)),
        block: Some((
            pane,
            folio_ui::HoveredBlock::bottom(VisibleBlockRect {
                block_idx: 2,
                block_type: BlockType::Table,
                x: 60.0,
                y: 40.0,
                width: 460.0,
                height: 24.0,
                content_indent_x: 0.0,
                content_top_pad_y: 0.0,
                grip_y: 40.0,
            }),
        )),
        citation: Some((
            pane,
            VisibleCitationRect {
                block_idx: 2,
                keys: vec!["kant1781".into()],
                x: 80.0,
                y: 44.0,
                width: 90.0,
                height: 18.0,
            },
        )),
        link: Some((pane, "https://example.org".into())),
        margin_comment: Some((pane, 2)),
    };

    hover.clear_transient();
    assert!(hover.citation.is_none());
    assert!(hover.link.is_none());
    assert!(hover.margin_comment.is_none());
    assert!(hover.block.is_some());
    assert!(hover.drop.is_some());
}

fn type_chars_in_editor(app: &mut FolioApp, s: &str) {
    use folio_core::{Key, KeyStroke, Modifiers};
    for ch in s.chars() {
        let stroke = if ch == ' ' {
            KeyStroke::new(Key::Space, Modifiers::NONE)
        } else {
            KeyStroke::plain(ch)
        };
        app.dispatch_editor_key_stroke(stroke);
    }
}

#[test]
fn screenplay_live_typing_flow_auto_uppercase_tab_paren_and_backspace_to_prose() {
    use folio_core::{DocPos, Key, KeyStroke, Modifiers};

    let tmp = TempDir::new().expect("tempdir");
    let draft = tmp.path().join("script.md");
    fs::write(&draft, "").expect("write empty draft");
    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![draft]);
    app.set_active_cursor_and_mark(DocPos::ZERO, None);

    // 1. Live typing `int. coffee shop - day` promotes Text -> SceneHeading and auto-uppercases!
    type_chars_in_editor(&mut app, "int. coffee shop - day");
    let snap = app.inspect_ui_state();
    assert_eq!(snap.active_doc_blocks[0].0, BlockType::SceneHeading);
    assert_eq!(
        snap.active_doc_blocks[0].1, "INT. COFFEE SHOP - DAY",
        "typing lowercase inside SceneHeading must auto-uppercase"
    );

    // Inline `[@cite]` keys and `[label](url)` URLs inside an uppercase script block must NOT uppercase!
    type_chars_in_editor(&mut app, " [@knuth1984] [ref](https://folio.dev/CaseUrl)");
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].1,
        "INT. COFFEE SHOP - DAY [@knuth1984] [REF](https://folio.dev/CaseUrl)",
        "auto-uppercase must preserve lowercase inside [@citation] keys and [label](url) URLs"
    );

    // 2. Enter -> Action; Tab on empty Action -> Character; type lowercase name -> uppercases.
    app.dispatch_editor_key_stroke(KeyStroke::new(Key::Enter, Modifiers::NONE));
    assert_eq!(app.inspect_ui_state().active_doc_blocks[1].0, BlockType::Action);

    app.dispatch_editor_key_stroke(KeyStroke::new(Key::Tab, Modifiers::NONE));
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[1].0,
        BlockType::Character,
        "plain Tab on empty Action must convert to Character via smart_tab"
    );
    type_chars_in_editor(&mut app, "mara");
    assert_eq!(app.inspect_ui_state().active_doc_blocks[1].1, "MARA");

    // 3. Enter on Character -> Dialogue; `(` at col 0 -> Parenthetical("()") with caret at 1.
    app.dispatch_editor_key_stroke(KeyStroke::new(Key::Enter, Modifiers::NONE));
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[2].0,
        BlockType::Dialogue
    );
    app.dispatch_editor_key_stroke(KeyStroke::plain('('));
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[2],
        (BlockType::Parenthetical, "()".to_owned())
    );
    assert_eq!(
        app.active_tab_cursor_and_mark().map(|(c, _)| c),
        Some(DocPos::new(2, 1))
    );
    type_chars_in_editor(&mut app, "quietly");
    assert_eq!(app.inspect_ui_state().active_doc_blocks[2].1, "(quietly)");

    // Enter from Parenthetical -> Dialogue; Enter on empty Dialogue -> Action; Backspace -> Text.
    app.dispatch_editor_key_stroke(KeyStroke::new(Key::Enter, Modifiers::NONE));
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[3].0,
        BlockType::Dialogue
    );
    app.dispatch_editor_key_stroke(KeyStroke::new(Key::Enter, Modifiers::NONE));
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[4].0,
        BlockType::Action
    );
    app.dispatch_editor_key_stroke(KeyStroke::new(Key::Backspace, Modifiers::NONE));
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[4].0,
        BlockType::Text,
        "Backspace on empty Action must return cleanly to prose Text"
    );

    // 4. Plain Tab in prose Text must remain 4 spaces (unchanged).
    app.dispatch_editor_key_stroke(KeyStroke::new(Key::Tab, Modifiers::NONE));
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[4],
        (BlockType::Text, "    ".to_owned()),
        "prose Text Tab must keep inserting 4 spaces"
    );
}

#[test]
fn screenplay_alt_digits_and_ctrl_shift_d_shortcuts_stay_scoped_and_conflict_free() {
    use folio_core::{DocPos, DocumentBuffer, Key, KeyStroke, KeymapMode, Modifiers};

    let tmp = TempDir::new().expect("tempdir");
    let draft = tmp.path().join("shortcuts.md");
    fs::write(
        &draft,
        "Prose opening line.\n\n\
         <!-- folio:block character -->\nMARA\n\n\
         <!-- folio:block dialogue -->\nHello\n",
    )
    .expect("write draft");
    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![draft]);

    // 1. Alt+1..7 must NOT hijack or convert prose Text blocks.
    app.set_active_cursor_and_mark(DocPos::new(0, 0), None);
    app.dispatch_editor_key_stroke(KeyStroke::alt('1'));
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].0,
        BlockType::Text,
        "Alt+1 must NOT hijack or convert prose Text blocks"
    );

    // 2. Alt+1..7 inside a screenplay block converts directly to all 7 script kinds.
    app.set_active_cursor_and_mark(DocPos::new(2, 0), None);
    for (digit, expected) in [
        ('1', BlockType::SceneHeading),
        ('2', BlockType::Action),
        ('3', BlockType::Character),
        ('4', BlockType::Parenthetical),
        ('5', BlockType::Dialogue),
        ('6', BlockType::Transition),
        ('7', BlockType::Shot),
        ('5', BlockType::Dialogue),
    ] {
        app.dispatch_editor_key_stroke(KeyStroke::alt(digit));
        assert_eq!(
            app.inspect_ui_state().active_doc_blocks[2].0,
            expected,
            "Alt+{digit} inside a screenplay block must convert directly to {expected:?}"
        );
    }

    // 3. Ctrl+Shift+D toggles Dual Dialogue without colliding with Emacs C-d.
    let _ = app.update(Message::SetKeymap(KeymapMode::Emacs));
    app.set_active_cursor_and_mark(DocPos::new(2, 0), None);
    app.dispatch_editor_key_stroke(KeyStroke::ctrl('d'));
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[2].1,
        "ello",
        "Emacs C-d must keep DeleteForwardChar"
    );
    let doc_id = app.inspect_ui_state().active_doc_id.expect("doc");
    assert!(
        !app.documents[&doc_id]
            .doc
            .read(|d: &DocumentBuffer| d.block(1).data.is_dual_character()),
        "Emacs C-d must not toggle dual dialogue"
    );

    app.dispatch_editor_key_stroke(KeyStroke::new(
        Key::Char('D'),
        Modifiers::CTRL | Modifiers::SHIFT,
    ));
    assert!(
        app.documents[&doc_id]
            .doc
            .read(|d: &DocumentBuffer| d.block(1).data.is_dual_character()),
        "Ctrl+Shift+D in Emacs mode must toggle dual dialogue on owning Character"
    );
    let _ = app.update(Message::SetKeymap(KeymapMode::Cua));
    app.dispatch_editor_key_stroke(KeyStroke::new(
        Key::Char('d'),
        Modifiers::CTRL | Modifiers::SHIFT,
    ));
    assert!(
        !app.documents[&doc_id]
            .doc
            .read(|d: &DocumentBuffer| d.block(1).data.is_dual_character()),
        "Ctrl+Shift+D in CUA mode must toggle dual dialogue back off"
    );
}

#[test]
fn tab_precedence_prefers_word_ghost_before_script_smart_tab() {
    use folio_core::{DocPos, Key, KeyStroke, Modifiers};

    let tmp = TempDir::new().expect("tempdir");
    let draft = tmp.path().join("ghost_script.md");
    fs::write(&draft, "<!-- folio:block action -->\n").expect("write draft");
    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![draft]);
    app.set_active_cursor_and_mark(DocPos::ZERO, None);

    // 1. On an empty screenplay block (no autocomplete, no word ghost), Tab runs smart_tab.
    assert!(app.active_tab_word_ghost().is_none());
    app.dispatch_editor_key_stroke(KeyStroke::new(Key::Tab, Modifiers::NONE));
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].0,
        BlockType::Character,
        "with no autocomplete and no word ghost, Tab on empty Action must run smart_tab"
    );

    // 2. When a word ghost is active inside a screenplay block, Tab accepts the word ghost
    //    rather than running smart_tab or inserting spaces.
    app.dispatch_editor_key_stroke(KeyStroke::new(Key::Tab, Modifiers::NONE));
    assert_eq!(app.inspect_ui_state().active_doc_blocks[0].0, BlockType::Action);
    if !shared_spell_dict().is_empty() {
        for ch in "philoso".chars() {
            app.dispatch_editor_key_stroke(KeyStroke::plain(ch));
        }
        if let Some(ghost) = app.active_tab_word_ghost() {
            let expected = ghost.replacement.clone();
            app.dispatch_editor_key_stroke(KeyStroke::new(Key::Tab, Modifiers::NONE));
            assert_eq!(
                app.inspect_ui_state().active_doc_blocks[0],
                (BlockType::Action, expected),
                "active word ghost in a screenplay block must accept on Tab before smart_tab"
            );
        }
    }

    // 3. When citation autocomplete is open inside a screenplay block, Tab accepts autocomplete first.
    let end = app.inspect_ui_state().active_doc_blocks[0].1.len();
    app.set_active_cursor_and_mark(DocPos::new(0, end), None);
    for ch in " [@https://example.org/script-ref".chars() {
        let stroke = if ch == ' ' {
            KeyStroke::new(Key::Space, Modifiers::NONE)
        } else {
            KeyStroke::plain(ch)
        };
        app.dispatch_editor_key_stroke(stroke);
    }
    assert!(
        app.active_autocomplete_snapshot().is_some(),
        "typing [@url in an Action block must open citation autocomplete"
    );
    app.dispatch_editor_key_stroke(KeyStroke::new(Key::Tab, Modifiers::NONE));
    assert!(
        app.active_autocomplete_snapshot().is_none(),
        "Tab must accept and close open autocomplete before word ghost or smart_tab"
    );
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].0,
        BlockType::Action,
        "accepting autocomplete on Tab must not convert the Action block"
    );
}

#[test]
fn script_index_worker_ignores_inactive_tab_events_on_pure_prose_doc() {
    use folio_core::{BlockData, DocPos, EditOrigin, ScriptElementKind};

    let tmp = TempDir::new().expect("tempdir");
    let script_path = tmp.path().join("scene.md");
    fs::write(&script_path, "# Draft\n\nOpening line.").expect("write doc");
    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![script_path]);
    let pane = app.workspace.focused_pane;
    let doc1_id = app.inspect_ui_state().active_doc_id.expect("doc 1");

    // Populate tab 1 with screenplay blocks (scene + speaker + dialogue).
    let _ = app.update(Message::InsertBlockType(pane, 2, BlockType::SceneHeading));
    app.type_in_block_at(2, 0, "INT. HARBOR - DAY");
    let _ = app.update(Message::InsertBlockType(pane, 3, BlockType::Character));
    app.type_in_block_at(3, 0, "MARA");
    let _ = app.update(Message::InsertBlockType(pane, 4, BlockType::Dialogue));
    app.type_in_block_at(4, 0, "Ready.");
    app.flush_background_workers_sync();
    assert_eq!(app.services.entity_cache.snapshot().characters.len(), 1);

    // Open a pure-prose second tab; ScriptIndexCache must clear to empty.
    let _ = app.update(Message::NewTabInPane(pane));
    app.flush_background_workers_sync();
    let doc2_id = app.inspect_ui_state().active_doc_id.expect("doc 2");
    assert_ne!(doc1_id, doc2_id);
    assert!(app.services.entity_cache.snapshot().is_empty());

    // A background edit / writeback on inactive tab 1 must NOT clobber active pure-prose cache.
    let inactive_doc = app.documents[&doc1_id].doc.clone();
    inactive_doc.edit(EditOrigin::DerivedBibliography, |buf| {
        let _ = buf.insert_block(
            buf.block_count(),
            BlockData::script(ScriptElementKind::Action, "Background update."),
            DocPos::ZERO,
        );
    });
    app.flush_background_workers_sync();
    let snap = app.services.entity_cache.snapshot();
    assert!(
        snap.characters.is_empty() && snap.locations.is_empty(),
        "inactive script tab writeback must not overwrite active pure-prose ScriptIndexCache"
    );
}

#[test]
fn script_index_worker_restores_doc_id_after_script_prose_script_tab_roundtrip() {
    let tmp = TempDir::new().expect("tempdir");
    let doc_path = tmp.path().join("transition.md");
    fs::write(&doc_path, "# Draft\n\nBody.").expect("write doc");
    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![doc_path]);
    let pane = app.workspace.focused_pane;
    let doc1_id = app.inspect_ui_state().active_doc_id.expect("doc 1");

    // Empty Transition block -> script_block_count == 1 with empty cast/locations.
    let _ = app.update(Message::InsertBlockType(pane, 2, BlockType::Transition));
    app.flush_background_workers_sync();
    assert_eq!(app.services.entity_cache.snapshot().doc_id, doc1_id.0);

    // Switch to pure prose tab (hits zero-wakeup fast path) then immediately back to tab 1.
    let _ = app.update(Message::NewTabInPane(pane));
    app.flush_background_workers_sync();
    let doc2_id = app.inspect_ui_state().active_doc_id.expect("doc 2");
    assert_eq!(app.services.entity_cache.snapshot().doc_id, doc2_id.0);

    let _ = app.update(Message::SelectTab(pane, 0));
    app.flush_background_workers_sync();
    assert_eq!(
        app.services.entity_cache.snapshot().doc_id,
        doc1_id.0,
        "returning to an unchanged screenplay tab after a pure-prose fast-path switch must restore doc_id"
    );
}

#[test]
fn right_drawer_entities_tab_persists_in_settings_json_and_migrates_legacy_script_drawer() {
    use folio_ui::RightDrawer;
    use folio_ui::settings::AppSettings;

    let tmp = TempDir::new().expect("tempdir");
    let settings_path = tmp.path().join("settings.json");
    let doc_path = tmp.path().join("prose.md");
    fs::write(&doc_path, "# Draft\n\nBody.").expect("write doc");
    let mut app = boot_test_app(settings_path.clone(), vec![doc_path]);
    let pane = app.workspace.focused_pane;

    // Unified Entities tab works on pure prose and persists cleanly to settings.json.
    let _ = app.update(Message::SelectRightDrawer(RightDrawer::Entities));
    assert_eq!(app.effective_right_drawer(), RightDrawer::Entities);
    let on_disk = AppSettings::load_from_path(&settings_path);
    assert_eq!(on_disk.right_drawer_tab, RightDrawer::Entities);

    // Legacy settings.json containing `"Script"` deserializes into `RightDrawer::Entities`.
    let legacy_json = r#"{"right_drawer_tab":"Script"}"#;
    let legacy: AppSettings = serde_json::from_str(legacy_json).expect("deserialize legacy Script");
    assert_eq!(legacy.right_drawer_tab, RightDrawer::Entities);

    // Switching tabs keeps RightDrawer::Entities active across pure prose tabs too.
    let _ = app.update(Message::NewTabInPane(pane));
    assert_eq!(app.effective_right_drawer(), RightDrawer::Entities);
}

#[test]
fn reset_script_only_search_scope_keeps_focused_idx_none_on_empty_query() {
    use folio_core::BlockKindMask;

    let tmp = TempDir::new().expect("tempdir");
    let doc_path = tmp.path().join("script_scope.md");
    fs::write(&doc_path, "# Draft\n\nBody.").expect("write doc");
    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![doc_path]);
    let pane = app.workspace.focused_pane;

    // Insert a screenplay block and pick a script-only search scope while the search query is empty
    // and the Search drawer is closed.
    let _ = app.update(Message::InsertBlockType(pane, 2, BlockType::SceneHeading));
    let _ = app.update(Message::SetSearchBlockScope(BlockKindMask::SCENE_HEADINGS));
    assert_eq!(app.search.block_kind_mask, BlockKindMask::SCENE_HEADINGS);
    assert!(app.search.query.is_empty());
    assert_eq!(app.search.focused_idx, None);

    // Switching to a pure-prose tab must reset the script-only mask back to ALL without leaving a
    // dangling focused_idx = Some(0) over zero search matches.
    let _ = app.update(Message::NewTabInPane(pane));
    app.flush_background_workers_sync();
    assert_eq!(app.search.block_kind_mask, BlockKindMask::ALL);
    assert!(app.search.matches.is_empty());
    assert_eq!(
        app.search.focused_idx, None,
        "resetting a script-only search scope on an empty query must keep focused_idx as None"
    );
}

fn simulate_named_key(app: &mut FolioApp, named: iced::keyboard::key::Named) {
    use iced::keyboard::{self, Key, Modifiers};
    use iced::{Event, Size};
    use iced_test::Simulator;

    let ev = Event::Keyboard(keyboard::Event::KeyPressed {
        key: Key::Named(named),
        modified_key: Key::Named(named),
        physical_key: keyboard::key::Physical::Unidentified(
            keyboard::key::NativeCode::Unidentified,
        ),
        location: keyboard::Location::Standard,
        modifiers: Modifiers::empty(),
        text: None,
        repeat: false,
    });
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
}

#[test]
fn convert_block_to_metadata_popup_confirms_cancels_toggles_keys_and_undoes() {
    use folio_core::BlockType;
    use folio_ui::app::{
        CONVERT_METADATA_CONFIRM_NO_ID, CONVERT_METADATA_CONFIRM_POPUP_ID,
        CONVERT_METADATA_CONFIRM_YES_ID, METADATA_FIELD_TITLE_ID,
    };
    use iced::keyboard;
    use iced::Size;
    use iced_test::{Simulator, selector};

    let tmp = TempDir::new().expect("tempdir");
    let doc_path = tmp.path().join("convert_meta.md");
    fs::write(&doc_path, "# Draft\n\nBody paragraph.\n\nTrailing note.").expect("write doc");
    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![doc_path]);
    let pane = app.workspace.focused_pane;
    let before = app.inspect_ui_state();
    let orig_id0 = before.active_doc_block_ids[0];
    let orig_id2 = before.active_doc_block_ids[2];

    // 1. Block Menu shows Metadata under Turn into when no DocumentMetadata exists.
    let _ = app.update(Message::BlockGripperPress(pane, 1, 160.0, 140.0));
    let _ = app.update(Message::BlockDragRelease);
    let pick_meta_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        sim.click("Metadata")
            .expect("Block Menu Turn into must list Metadata when document has none");
        sim.into_messages().collect()
    };
    for m in pick_meta_msgs {
        let _ = app.update(m);
    }

    // 2. Popup opens directly with Yes pre-selected and document NOT mutated yet.
    assert!(app.is_confirm_convert_to_metadata_open());
    assert_eq!(app.confirm_convert_to_metadata_selected_yes(), Some(true));
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        before.active_doc_blocks,
        "opening confirmation popup must not mutate the document yet"
    );
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim.find(selector::id(CONVERT_METADATA_CONFIRM_POPUP_ID)).is_ok());
        assert!(sim.find("Erase block and turn into Metadata?").is_ok());
        assert!(sim.find(selector::id(CONVERT_METADATA_CONFIRM_YES_ID)).is_ok());
        assert!(sim.find(selector::id(CONVERT_METADATA_CONFIRM_NO_ID)).is_ok());
    }

    // 3. Pressing Right toggles to No; pressing Enter on No cancels without mutating.
    simulate_named_key(&mut app, keyboard::key::Named::ArrowRight);
    simulate_named_key(&mut app, keyboard::key::Named::Enter);
    assert!(!app.is_confirm_convert_to_metadata_open());
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        before.active_doc_blocks,
        "pressing Right then Enter (No) must leave the document untouched"
    );

    // 4. Re-open on multi-block selection [0, 1], verify plural prompt, and confirm with Enter (Yes default).
    app.select_blocks_in_active_pane(&[0, 1]);
    let _ = app.update(Message::BlockMenuConvert(pane, 0, BlockType::DocumentMetadata));
    assert!(app.is_confirm_convert_to_metadata_open());
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim.find("Erase 2 blocks and turn into Metadata?").is_ok());
    }
    simulate_named_key(&mut app, keyboard::key::Named::Enter);
    assert!(!app.is_confirm_convert_to_metadata_open());
    let after = app.inspect_ui_state();
    assert_eq!(after.active_doc_blocks.len(), 2);
    assert_eq!(after.active_doc_blocks[0].0, BlockType::DocumentMetadata);
    assert_eq!(after.active_doc_block_ids[1], orig_id2);
    assert!(app.active_doc_metadata_snapshot().is_some());

    // 5. Block Menu now hides Metadata because a singleton DocumentMetadata exists.
    let _ = app.update(Message::BlockGripperPress(pane, 1, 160.0, 220.0));
    let _ = app.update(Message::BlockDragRelease);
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(
            sim.find("Metadata").is_err(),
            "Block Menu Turn into must hide Metadata once one exists"
        );
    }
    let _ = app.update(Message::DismissOverlay);

    // 6. Ctrl+Z restores both erased blocks and their durable BlockIds completely.
    let _ = app.update(Message::ContextUndo);
    let undone = app.inspect_ui_state();
    assert_eq!(undone.active_doc_blocks, before.active_doc_blocks);
    assert_eq!(undone.active_doc_block_ids[0], orig_id0);
    assert_eq!(undone.active_doc_block_ids[2], orig_id2);
    assert!(app.active_doc_metadata_snapshot().is_none());

    // Ensure METADATA_FIELD_TITLE_ID is imported and stable.
    assert!(!METADATA_FIELD_TITLE_ID.is_empty());
}

#[test]
fn ef1_entity_tag_block_count_stays_exact_across_edits_conversions_deletes_undo_and_redo() {
    use folio_core::{BlockData, DocPos, DocumentBuffer};

    let mut doc = DocumentBuffer::from_blocks(vec![
        BlockData::text("Plain paragraph."),
        BlockData::text("Meet [[Valen|The Captain]] at dawn."),
        BlockData::code("rust", "let x = [[not_an_entity]];"),
    ]);
    doc.check_invariants();
    assert_eq!(doc.entity_tag_block_count(), 1, "code blocks must not count toward entity_tag_block_count");

    // Convert block 1 into Code -> entity_tag_block_count drops to 0.
    doc.convert_block_type(1, BlockType::Code, DocPos::new(1, 0));
    doc.check_invariants();
    assert_eq!(doc.entity_tag_block_count(), 0);

    // Undo restores block 1 to Text -> count returns to 1.
    let _ = doc.undo();
    doc.check_invariants();
    assert_eq!(doc.entity_tag_block_count(), 1);

    // Insert `[[` in block 0 -> count becomes 2; delete block 1 -> count becomes 1; undo -> 2; redo -> 1.
    let _ = doc.insert_text(DocPos::new(0, 0), "[[Harbor]] ");
    doc.check_invariants();
    assert_eq!(doc.entity_tag_block_count(), 2);

    doc.delete_block(1, DocPos::new(1, 0));
    doc.check_invariants();
    assert_eq!(doc.entity_tag_block_count(), 1);

    let _ = doc.undo();
    doc.check_invariants();
    assert_eq!(doc.entity_tag_block_count(), 2);

    let _ = doc.redo();
    doc.check_invariants();
    assert_eq!(doc.entity_tag_block_count(), 1);
}

#[test]
fn ef2_entity_index_never_double_counts_entity_tags_or_screenplay_cues_as_prose_hits() {
    use folio_core::{BlockData, DocumentBuffer, ScriptElementKind, compute_entity_index_uncached};

    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::SceneHeading, "INT. HARBOR DINER - DAY"),
        BlockData::script(ScriptElementKind::Character, "MARA (V.O.)"),
        BlockData::script(ScriptElementKind::Dialogue, "Meet [[Mara]] at [[Harbor Diner|the diner]]."),
        BlockData::text("Mara waits outside Harbor Diner."),
    ]);
    let snap = doc.snapshot();
    let idx = compute_entity_index_uncached(1, &snap);

    let mara = idx.find_entity("MARA").expect("MARA indexed");
    assert_eq!(mara.declared_occurrences.len(), 2, "1 Character cue + 1 [[Mara]] tag");
    assert_eq!(mara.prose_hits.len(), 1, "only plain-prose 'Mara' in block 3");
    assert_eq!(mara.prose_hits[0].block_idx, 3);

    let harbor = idx.find_entity("HARBOR DINER").expect("HARBOR DINER indexed");
    assert_eq!(harbor.declared_occurrences.len(), 2, "1 SceneHeading + 1 [[Harbor Diner|the diner]] tag");
    assert_eq!(harbor.prose_hits.len(), 1, "only plain-prose 'Harbor Diner' in block 3");
    assert_eq!(harbor.prose_hits[0].block_idx, 3);
}

#[test]
fn ef3_typing_bare_entity_tag_and_default_character_autocomplete_never_mutate_metadata_or_undo() {
    use folio_core::DocPos;
    use folio_ui::app::AutocompleteTrigger;
    use folio_ui::doc_widget::{DocumentImeEvent, DocumentSignal};

    let tmp = TempDir::new().expect("tempdir");
    let doc_path = tmp.path().join("ef3.md");
    fs::write(&doc_path, "Start.").expect("write doc");
    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![doc_path]);
    let pane_id = app.workspace.focused_pane.0;
    let doc_id = app.inspect_ui_state().active_doc_id.expect("active doc");
    let doc_handle = app.documents[&doc_id].doc.clone();

    let _ = app.update(Message::Document(DocumentSignal::Focused { pane_id }));
    app.set_active_cursor_and_mark(DocPos::new(0, 6), None);
    let _ = app.update(Message::Document(DocumentSignal::Ime {
        pane_id,
        event: DocumentImeEvent::Commit(" [[Valen]]".into()),
    }));
    app.flush_background_workers_sync();
    doc_handle.read(|doc| {
        assert!(!doc.has_metadata_block(), "EF3: bare [[Valen]] must not create DocumentMetadata");
        assert_eq!(doc.block_text(0), "Start. [[Valen]]");
    });

    // Single Undo reverts the entire bare tag commit with zero surprise metadata entries.
    let _ = app.update(Message::ContextUndo);
    doc_handle.read(|doc| {
        assert!(!doc.has_metadata_block());
        assert_eq!(doc.block_text(0), "Start.");
    });

    // Typing `[[Rook` + accepting row 0 ("Create as Character") also leaves DocumentMetadata absent.
    app.set_active_cursor_and_mark(DocPos::new(0, 6), None);
    let _ = app.update(Message::Document(DocumentSignal::Ime {
        pane_id,
        event: DocumentImeEvent::Commit(" [[Rook".into()),
    }));
    let _ = app.update(Message::Document(DocumentSignal::CitationTriggerChanged {
        pane_id,
        trigger: Some(AutocompleteTrigger::Entity {
            block_idx: 0,
            raw_range: 7..13,
            query: "Rook".into(),
        }),
        caret_rect: folio_typo::Rect {
            x: 80.0,
            y: 40.0,
            width: 2.0,
            height: 18.0,
        },
    }));
    let _ = app.update(Message::AcceptAutocompleteIndex(0));
    app.flush_background_workers_sync();
    doc_handle.read(|doc| {
        assert!(!doc.has_metadata_block(), "EF3: default Character creation must not create DocumentMetadata");
        assert_eq!(doc.block_text(0), "Start. [[Rook]]");
    });
}

#[test]
fn ef4_semantic_rename_updates_target_while_preserving_custom_display_text_and_atomic_undo() {
    use folio_ui::app::EntitiesInspectorAction;

    let tmp = TempDir::new().expect("tempdir");
    let doc_path = tmp.path().join("ef4.md");
    fs::write(
        &doc_path,
        "Meet [[OldName|Custom]] and [[OldName]] here.\n\nOldName waits quietly.",
    )
    .expect("write doc");
    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![doc_path]);
    app.flush_background_workers_sync();
    let doc_id = app.inspect_ui_state().active_doc_id.expect("active doc");
    let doc_handle = app.documents[&doc_id].doc.clone();

    let _ = app.update(Message::EntitiesInspector(EntitiesInspectorAction::OpenEdit(
        "OldName".into(),
    )));
    let _ = app.update(Message::EntitiesInspector(
        EntitiesInspectorAction::NameChanged("NewName".into()),
    ));
    let _ = app.update(Message::EntitiesInspector(
        EntitiesInspectorAction::SaveEntity,
    ));
    app.flush_background_workers_sync();

    doc_handle.read(|doc| {
        assert!(!doc.has_metadata_block(), "pure default rename must not inject DocumentMetadata");
        assert_eq!(
            doc.block_text(0),
            "Meet [[NewName|Custom]] and [[NewName]] here.",
            "EF4: Semantic Rename must update target while preserving Custom display text"
        );
        assert_eq!(
            doc.block_text(1),
            "OldName waits quietly.",
            "unchecked plain-prose mention stays untouched"
        );
    });

    // Single Undo reverts both tag rewrites cleanly.
    let _ = app.update(Message::ContextUndo);
    doc_handle.read(|doc| {
        assert_eq!(doc.block_text(0), "Meet [[OldName|Custom]] and [[OldName]] here.");
    });
}

#[test]
fn cross_epic_convert_to_metadata_and_entity_save_preserve_singleton() {
    use folio_core::{BlockData, BlockType, EntityCategory};
    use folio_ui::app::EntitiesInspectorAction;

    let tmp = TempDir::new().expect("tempdir");
    let prose_path = tmp.path().join("singleton_cross.md");
    fs::write(&prose_path, "Replace me\n\nMeet [[Harbor]] at dawn.").expect("write prose");
    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![prose_path]);
    app.flush_background_workers_sync();
    let pane = app.workspace.focused_pane;

    // Convert block 0 to DocumentMetadata (fol-shwo), then edit entity category (fol-rsao):
    // must reuse the exact singleton metadata block without creating a second one.
    let _ = app.update(Message::BlockMenuConvert(
        pane,
        0,
        BlockType::DocumentMetadata,
    ));
    assert!(app.is_confirm_convert_to_metadata_open());
    let _ = app.update(Message::ConfirmConvertToMetadata);
    app.flush_background_workers_sync();

    let _ = app.update(Message::EntitiesInspector(EntitiesInspectorAction::OpenEdit(
        "Harbor".into(),
    )));
    let _ = app.update(Message::EntitiesInspector(
        EntitiesInspectorAction::CategoryChanged(EntityCategory::Location),
    ));
    let _ = app.update(Message::EntitiesInspector(
        EntitiesInspectorAction::SaveEntity,
    ));
    app.flush_background_workers_sync();

    let doc_id = app.inspect_ui_state().active_doc_id.expect("active doc");
    app.documents[&doc_id].doc.read(|doc| {
        let meta_count = (0..doc.block_count())
            .filter(|&i| matches!(doc.block(i).data, BlockData::DocumentMetadata(_)))
            .count();
        assert_eq!(
            meta_count, 1,
            "converting to DocumentMetadata + saving EntityEntry must keep singleton metadata"
        );
    });
    let (_, _, meta) = app
        .active_doc_metadata_snapshot()
        .expect("singleton metadata");
    assert!(
        meta.entities
            .iter()
            .any(|e| e.canonical_name == "Harbor" && e.category == EntityCategory::Location)
    );
    app.check_internal_invariants();
}

#[test]
fn cross_epic_imported_fountain_dual_dialogue_and_cut_to_sync_entity_and_pagination_workers() {
    use folio_core::{
        DocPos, Key, KeyStroke, Modifiers, ScriptElementKind, compute_entity_index_uncached,
    };
    use folio_typo::{ScreenplayPdfOptions, compute_screenplay_page_breaks};
    use folio_ui::DocumentSignal;

    let tmp = TempDir::new().expect("tempdir");
    let prose_path = tmp.path().join("seed.md");
    fs::write(&prose_path, "Seed.").expect("write seed");
    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![prose_path]);
    app.flush_background_workers_sync();
    let pane = app.workspace.focused_pane;

    // Import a Fountain screenplay via drop (fol-vgxs): opens as an unsaved tab and populates
    // both EntityIndexWorker (fol-fkro) and ScreenplayPageBreakMap (fol-3w1v).
    let fountain_path = tmp.path().join("harbor.fountain");
    let mut script = String::from("INT. HARBOR - NIGHT\n\n");
    for i in 0..36 {
        script.push_str(&format!(
            "Action beat {i} crosses the rain-slick pier toward the lighthouse.\n\n"
        ));
    }
    script.push_str("MARA\nHold the line.\n\nELIAS ^\nI have it.\n\ncut to:\n");
    fs::write(&fountain_path, script).expect("write fountain");
    let _ = app.update(Message::FileDropped(fountain_path));
    app.flush_background_workers_sync();

    let imported_id = app.inspect_ui_state().active_doc_id.expect("imported doc");
    assert!(
        app.documents[&imported_id].path.is_none(),
        "imported .fountain must open as an unsaved tab"
    );
    let imported_snap = app.documents[&imported_id].doc.snapshot();
    let entity_snap = app.services.entity_cache.snapshot();
    assert_eq!(entity_snap.doc_id, imported_id.0);
    assert!(entity_snap.entities.iter().any(|e| e.canonical_name == "MARA"));
    assert!(entity_snap.entities.iter().any(|e| e.canonical_name == "ELIAS"));
    let (_, break_map) = app.documents[&imported_id]
        .screenplay_page_breaks
        .as_ref()
        .expect("ScreenplayPaginationWorker must populate imported Fountain page breaks");
    assert!(break_map.total_body_pages >= 2 && !break_map.anchors.is_empty());
    assert_eq!(
        **break_map,
        compute_screenplay_page_breaks(&imported_snap, &ScreenplayPdfOptions::default())
    );

    // Exercise Dual Dialogue Enter continuation (fol-zsca) + lowercase `cut to:` promotion
    // (fol-eq33) on the imported tab and confirm both workers match uncached oracles.
    let (mara_dialogue_idx, cut_action_idx) = app.documents[&imported_id].doc.read(|doc| {
        let mara = (0..doc.block_count())
            .find(|&i| {
                doc.block(i).data.script_kind() == Some(ScriptElementKind::Dialogue)
                    && doc.block_text(i).contains("Hold the line.")
            })
            .expect("left dual dialogue block");
        let cut = (0..doc.block_count())
            .find(|&i| doc.block_text(i).trim().eq_ignore_ascii_case("cut to:"))
            .expect("cut to action block");
        (mara, cut)
    });
    let tab_id = app
        .workspace
        .focused_leaf()
        .map(|(_, tabs, idx)| tabs[idx].tab_id)
        .expect("active tab");
    let mara_len = app.documents[&imported_id]
        .doc
        .read(|doc| doc.block_text_len(mara_dialogue_idx));
    app.tab_models.get_mut(&tab_id).unwrap().session.cursor =
        DocPos::new(mara_dialogue_idx, mara_len);
    let _ = app.update(Message::Document(DocumentSignal::KeyStroke {
        pane_id: pane.0,
        stroke: KeyStroke::new(Key::Enter, Modifiers::NONE),
        external_clipboard: None,
    }));
    let shifted_cut = cut_action_idx + 1;
    let cut_len = app.documents[&imported_id]
        .doc
        .read(|doc| doc.block_text_len(shifted_cut));
    app.tab_models.get_mut(&tab_id).unwrap().session.cursor = DocPos::new(shifted_cut, cut_len);
    let _ = app.update(Message::Document(DocumentSignal::KeyStroke {
        pane_id: pane.0,
        stroke: KeyStroke::new(Key::Enter, Modifiers::NONE),
        external_clipboard: None,
    }));
    app.flush_background_workers_sync();

    let final_snap = app.documents[&imported_id].doc.snapshot();
    assert_eq!(
        final_snap.block(mara_dialogue_idx + 1).data.script_kind(),
        Some(ScriptElementKind::Dialogue)
    );
    assert_eq!(
        final_snap.block(shifted_cut).data.script_kind(),
        Some(ScriptElementKind::Transition)
    );
    assert_eq!(final_snap.block(shifted_cut).data.editable_text().as_ref(), "CUT TO:");
    assert_eq!(
        final_snap.block(shifted_cut + 1).data.script_kind(),
        Some(ScriptElementKind::SceneHeading)
    );
    let final_entities = app.services.entity_cache.snapshot();
    assert_eq!(
        final_entities.entities,
        compute_entity_index_uncached(imported_id.0, &final_snap).entities
    );
    let (_, final_breaks) = app.documents[&imported_id]
        .screenplay_page_breaks
        .as_ref()
        .expect("updated page breaks");
    assert_eq!(
        **final_breaks,
        compute_screenplay_page_breaks(&final_snap, &ScreenplayPdfOptions::default())
    );
    app.check_internal_invariants();
}

#[test]
fn block_menu_convert_to_metadata_when_singleton_exists_clears_block_selection() {
    use folio_core::{BlockData, BlockType};

    let tmp = TempDir::new().expect("tempdir");
    let doc_path = tmp.path().join("singleton_sel.md");
    fs::write(&doc_path, "---\ntitle: Existing\n---\n\nFirst\n\n---\n\nThird")
        .expect("write doc");
    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![doc_path]);
    app.flush_background_workers_sync();
    let pane = app.workspace.focused_pane;

    // Select blocks 2 (Divider) and 3 (Text), then attempt BlockMenuConvert -> DocumentMetadata
    // when a singleton DocumentMetadata block already exists at index 0.
    app.select_blocks_in_active_pane(&[2, 3]);
    let _ = app.update(Message::BlockMenuConvert(
        pane,
        2,
        BlockType::DocumentMetadata,
    ));
    assert!(!app.is_confirm_convert_to_metadata_open());

    let tab_id = app
        .workspace
        .focused_leaf()
        .map(|(_, tabs, idx)| tabs[idx].tab_id)
        .expect("active tab");
    assert!(
        app.tab_models[&tab_id].selected_blocks.is_empty(),
        "rejected ConvertToMetadata must clear stale multi-block selection so later palette actions do not convert unselected blocks"
    );
    let doc_id = app.inspect_ui_state().active_doc_id.expect("active doc");
    app.documents[&doc_id].doc.read(|doc| {
        assert!(matches!(doc.block(2).data, BlockData::Divider));
    });
}

#[test]
fn insert_at_zero_shifts_annotated_block_zero_and_ctrl_z_restores_cursor_and_ids() {
    use folio_core::{BlockFlags, DocPos, Key, KeyStroke, Modifiers};
    use folio_ui::app::BlockFlagAction;

    let tmp = TempDir::new().expect("tempdir");
    let doc_path = tmp.path().join("top_insert.md");
    fs::write(&doc_path, "# Opening\n\nSecond paragraph.").expect("write doc");
    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![doc_path]);
    let pane = app.workspace.focused_pane;

    // Annotate block 0 and place cursor inside block 0.
    let _ = app.update(Message::BlockFlag(BlockFlagAction::ToggleFlag {
        pane_id: pane,
        block_idx: 0,
        flag: BlockFlags::TODO,
    }));
    app.set_active_cursor_and_mark(DocPos::new(0, 4), None);
    let before = app.inspect_ui_state();
    let orig_ids = before.active_doc_block_ids.clone();

    // Insert a new SceneHeading at index 0.
    let _ = app.update(Message::InsertBlockType(pane, 0, BlockType::SceneHeading));
    let after = app.inspect_ui_state();
    assert_eq!(
        after.active_doc_blocks.len(),
        before.active_doc_blocks.len() + 1
    );
    assert_eq!(after.active_doc_blocks[0].0, BlockType::SceneHeading);
    assert_eq!(after.active_doc_blocks[1], before.active_doc_blocks[0]);
    assert_eq!(after.active_doc_block_ids[1..], orig_ids[..]);
    assert!(after.active_doc_block_annotations[1].has_flag(BlockFlags::TODO));
    assert_eq!(
        app.active_tab_cursor_and_mark().map(|(c, _)| c),
        Some(DocPos::new(0, 0))
    );

    // Ctrl+Z removes inserted block 0 and restores original block 0, its BlockId, flag, and cursor.
    app.dispatch_editor_key_stroke(KeyStroke::new(Key::Char('z'), Modifiers::CTRL));
    let undone = app.inspect_ui_state();
    assert_eq!(undone.active_doc_blocks, before.active_doc_blocks);
    assert_eq!(undone.active_doc_block_ids, orig_ids);
    assert!(undone.active_doc_block_annotations[0].has_flag(BlockFlags::TODO));
    assert_eq!(
        app.active_tab_cursor_and_mark().map(|(c, _)| c),
        Some(DocPos::new(0, 4))
    );
}

#[test]
fn dragging_pinned_metadata_block_does_not_mark_clean_doc_dirty() {
    let tmp = TempDir::new().expect("tempdir");
    let doc_path = tmp.path().join("with_meta.md");
    fs::write(&doc_path, "---\ntitle: Study\n---\n\n# Heading\n\nBody paragraph.").expect("write");
    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![doc_path]);
    assert_eq!(app.active_doc_save_state(), folio_core::TabSaveState::Clean);
    assert!(!app.inspect_ui_state().active_doc_dirty);

    // Dragging pinned DocumentMetadata block (index 0) onto gap 2 is a no-op and must not mark
    // the clean document dirty or arm the autosave timer.
    app.drag_blocks_to_gap_in_active_pane(&[0], 2);
    assert_eq!(app.active_doc_save_state(), folio_core::TabSaveState::Clean);
    assert!(!app.inspect_ui_state().active_doc_dirty);
    assert!(!app.has_autosave_timer_armed());
}

#[test]
fn reopening_already_open_path_switches_tab_without_clobbering_autosave() {
    let tmp = TempDir::new().expect("tempdir");
    let doc_a = tmp.path().join("alpha.md");
    let doc_b = tmp.path().join("beta.md");
    fs::write(&doc_a, "# Alpha\n\nOriginal alpha prose.").expect("write alpha");
    fs::write(&doc_b, "# Beta\n\nOriginal beta prose.").expect("write beta");
    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![doc_a.clone()]);
    let doc_a_id = app.inspect_ui_state().active_doc_id.expect("doc a id");

    app.type_in_block_at(0, 0, "Edited ");
    let _ = app.open_file_in_focused_pane(doc_b);
    assert_ne!(app.inspect_ui_state().active_doc_id, Some(doc_a_id));

    // Reopening `alpha.md` must switch back to the existing tab rather than spawning a second
    // unsynced `OpenDocument` that would overwrite `alpha.md`'s autosave file.
    let _ = app.open_file_in_focused_pane(doc_a);
    let snap = app.inspect_ui_state();
    assert_eq!(snap.active_doc_id, Some(doc_a_id));
    assert_eq!(snap.panes[0].tabs.len(), 2);
    assert_eq!(snap.active_doc_blocks[0].1, "Edited Alpha");
    app.check_internal_invariants();
}

#[test]
fn saving_second_tab_over_open_path_detaches_other_tab_and_preserves_its_autosave() {
    use folio_core::{AUTOSAVE_FLUSH_DELAY_MS, TabSaveState, untitled_autosave_filename};

    let tmp = TempDir::new().expect("tempdir");
    let doc_a = tmp.path().join("shared.md");
    fs::write(&doc_a, "# First\n\nOriginal body.").expect("write shared");
    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![doc_a.clone()]);
    app.set_autosave_clock_ms(Some(1_000));
    let doc_a_id = app.inspect_ui_state().active_doc_id.expect("doc a id");

    app.type_in_block_at(0, 0, "Preserved ");
    app.advance_autosave_clock_ms(AUTOSAVE_FLUSH_DELAY_MS);
    app.flush_autosave_worker_sync();
    assert_eq!(app.active_doc_save_state(), TabSaveState::Autosaved);

    // Open a second tab, edit it, and Save As onto `shared.md`.
    let pane = app.workspace.focused_pane;
    let _ = app.update(Message::NewTabInPane(pane));
    app.type_in_block_at(0, 0, "Second ");
    app.save_active_document_to_path(doc_a.clone())
        .expect("save second tab over shared.md");
    app.check_internal_invariants();

    // Switch back to the first tab: it must be detached into its own `untitled-*.md` autosave
    // preserving `"Preserved First"`, while `shared.md` on disk holds `"Second Untitled"`.
    let _ = app.update(Message::SelectTab(pane, 0));
    assert_eq!(app.inspect_ui_state().active_doc_id, Some(doc_a_id));
    assert_eq!(app.active_doc_save_state(), TabSaveState::Autosaved);
    let slot = app
        .active_doc_untitled_slot()
        .expect("detached dirty tab must receive an untitled autosave slot");
    let migrated_path = app.autosave_dir().join(untitled_autosave_filename(slot));
    let migrated_text = fs::read_to_string(&migrated_path).expect("read migrated untitled autosave");
    assert!(migrated_text.contains("Preserved First"));
    let disk_text = fs::read_to_string(&doc_a).expect("read saved shared.md");
    assert!(disk_text.contains("Second Untitled"));
}

#[test]
fn autosave_io_error_from_unwritable_dir_retries_and_recovers() {
    use folio_core::{
        AUTOSAVE_FLUSH_DELAY_MS, AUTOSAVE_IO_BUDGET_MS, TabSaveState, autosave_filename_for_path,
    };

    let tmp = TempDir::new().expect("tempdir");
    let doc_path = tmp.path().join("blocked.md");
    fs::write(&doc_path, "# Draft\n\nInitial line.").expect("write doc");
    // Place a regular file at `<settings_dir>/autosave` so real OS `create_dir_all` fails with
    // `ENOTDIR` even under root or inside a Nix sandbox.
    let blocker = tmp.path().join("autosave");
    fs::write(&blocker, "not-a-directory").expect("write dir blocker");

    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![doc_path.clone()]);
    app.set_autosave_clock_ms(Some(1_000));
    app.type_in_block_at(1, 0, "Important ");

    // First flush at 1,800 ms fails with real OS I/O error -> stays Dirty with +200 ms backoff.
    app.advance_autosave_clock_ms(AUTOSAVE_FLUSH_DELAY_MS);
    app.flush_autosave_worker_sync();
    assert_eq!(app.active_doc_save_state(), TabSaveState::Dirty);
    assert_eq!(
        app.earliest_autosave_deadline_ms(),
        Some(1_000 + AUTOSAVE_FLUSH_DELAY_MS + AUTOSAVE_IO_BUDGET_MS)
    );

    // Removing the blocker allows the retry flush at 2,000 ms to write disk and become Autosaved.
    fs::remove_file(&blocker).expect("remove dir blocker");
    app.advance_autosave_clock_ms(AUTOSAVE_IO_BUDGET_MS);
    app.flush_autosave_worker_sync();
    assert_eq!(app.active_doc_save_state(), TabSaveState::Autosaved);
    assert_eq!(app.earliest_autosave_deadline_ms(), None);
    let saved = fs::read_to_string(
        app.autosave_dir()
            .join(autosave_filename_for_path(&doc_path)),
    )
    .expect("read recovered autosave");
    assert!(saved.contains("Important "));
}

#[test]
fn cycling_multiline_alt_comment_into_text_block_canonicalizes_block_invariants() {
    use folio_core::BlockFlags;

    let tmp = TempDir::new().expect("tempdir");
    let doc_path = tmp.path().join("alt_multiline.md");
    fs::write(&doc_path, "# Study\n\nSingle line paragraph.").expect("write doc");
    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![doc_path]);

    app.add_block_comment_in_active_pane(1, BlockFlags::ALT, "Line one\nLine two --> keep");
    let _ = app.update(Message::CycleAltLine {
        block_idx: 1,
        forward: true,
    });
    app.check_internal_invariants();
    let snap = app.inspect_ui_state();
    assert_eq!(snap.active_doc_blocks[1].1, "Line one Line two --> keep");
}

#[test]
fn block_hover_sync_clears_tab_state_suppresses_during_overlay_or_drag_and_tracks_pointer_y() {
    use folio_ui::{BlockInsertEdge, DocumentSignal, HoveredBlock, VisibleBlockRect};

    let tmp = TempDir::new().expect("tempdir");
    let doc_path = tmp.path().join("hover_sync.md");
    fs::write(&doc_path, "# First\n\nSecond paragraph.").expect("write doc");
    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![doc_path]);
    let pane = app.workspace.focused_pane;
    let tab_id = app
        .workspace
        .focused_leaf()
        .map(|(_, tabs, idx)| tabs[idx].tab_id)
        .expect("active tab");

    let rect0 = VisibleBlockRect {
        block_idx: 0,
        block_type: BlockType::Heading1,
        x: 60.0,
        y: 32.0,
        width: 400.0,
        height: 36.0,
        content_indent_x: 0.0,
        content_top_pad_y: 0.0,
        grip_y: 36.0,
    };

    // 1. Positive pointer_window_y updates tab.hovered_block, last_pointer_window_y, and live hover.block chrome.
    let _ = app.update(Message::Document(DocumentSignal::HoverChanged {
        pane_id: pane.0,
        hovered: Some(HoveredBlock::new(rect0, BlockInsertEdge::Bottom)),
        pointer_window_y: 120.0,
    }));
    assert_eq!(
        app.tab_models[&tab_id].hovered_block,
        Some((0, BlockInsertEdge::Bottom))
    );
    assert!((app.tab_models[&tab_id].last_pointer_window_y - 120.0).abs() < 1e-3);
    assert!(
        iced_test::Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(1280.0, 800.0),
            app.view()
        )
        .find(iced_test::selector::id(folio_ui::BLOCK_INSERT_BOTTOM_BUTTON_ID))
        .is_ok(),
        "unsuppressed HoverChanged must update self.hover.block and render the bottom + insert bar"
    );

    // 2. Zero pointer_window_y does not clobber a previously tracked positive pointer_window_y.
    let _ = app.update(Message::Document(DocumentSignal::HoverChanged {
        pane_id: pane.0,
        hovered: Some(HoveredBlock::new(rect0, BlockInsertEdge::Bottom)),
        pointer_window_y: 0.0,
    }));
    assert!((app.tab_models[&tab_id].last_pointer_window_y - 120.0).abs() < 1e-3);

    // 3. BlockMenuDelete invokes clear_block_hover and clears tab.hovered_block alongside hover.block.
    let _ = app.update(Message::BlockMenuDelete(pane, 0));
    assert_eq!(app.tab_models[&tab_id].hovered_block, None);

    // 4. While BlockMenu overlay is open (drag inactive), HoverChanged is suppressed on tab.hovered_block.
    let _ = app.update(Message::BlockGripperPress(pane, 0, 64.0, 48.0));
    // Active drag (overlay inactive) suppresses HoverChanged.
    let _ = app.update(Message::Document(DocumentSignal::HoverChanged {
        pane_id: pane.0,
        hovered: Some(HoveredBlock::new(rect0, BlockInsertEdge::Bottom)),
        pointer_window_y: 140.0,
    }));
    assert_eq!(app.tab_models[&tab_id].hovered_block, None);

    // Releasing drag and opening Settings (overlay blocks drag gripper, drag inactive) also suppresses HoverChanged.
    let _ = app.update(Message::BlockDragRelease);
    let _ = app.update(Message::ToggleSettings);
    let _ = app.update(Message::Document(DocumentSignal::HoverChanged {
        pane_id: pane.0,
        hovered: Some(HoveredBlock::new(rect0, BlockInsertEdge::Bottom)),
        pointer_window_y: 150.0,
    }));
    assert_eq!(app.tab_models[&tab_id].hovered_block, None);
}

#[test]
fn closing_tabs_panes_and_dragging_last_tab_prunes_documents_usage_tags_and_cpu_cache() {
    use folio_ui::workspace::DropZone;
    use iced::Size;
    use iced_test::Simulator;

    let tmp = TempDir::new().expect("tempdir");
    let alpha = tmp.path().join("alpha.md");
    let beta = tmp.path().join("beta.md");
    let gamma = tmp.path().join("gamma.md");
    fs::write(&alpha, "---\ntitle: Alpha\nabstract: A\n---\n\nAlpha prose.").expect("write alpha");
    fs::write(&beta, "---\ntitle: Beta\nabstract: B\n---\n\nBeta prose.").expect("write beta");
    fs::write(&gamma, "---\ntitle: Gamma\nabstract: C\n---\n\nGamma prose.").expect("write gamma");

    let mut app = boot_test_app(
        tmp.path().join("settings.json"),
        vec![alpha.clone(), beta.clone(), gamma.clone()],
    );
    app.flush_background_workers_sync();
    app.check_internal_invariants();
    let p0 = app.workspace.focused_pane;
    assert_eq!(app.documents.len(), 3);

    // 1. Select tab 2 (gamma), warm doc_map then close outline, and close tab 2 via CloseTab:
    // must prune gamma from app.documents, doc_usage_tags, and doc_map.key/source.
    let gamma_id = app.workspace.tabs_of(p0).unwrap()[2].doc_id;
    let _ = app.update(Message::SelectTab(p0, 2));
    if !app.settings.panels.outline_open {
        let _ = app.update(Message::ToggleOutline);
    }
    let _ = app.update(Message::ToggleOutline);
    let _ = app.update(Message::CloseTab(p0, 2));
    assert!(
        !app.documents.contains_key(&gamma_id),
        "CloseTab must remove closed document from app.documents"
    );
    app.check_internal_invariants();

    // 2. Split right with beta, render CPU strips for both panes, then drag sole tab out of p1
    // back onto p0 via TabDropOn (collapsing p1): must prune p1 from cpu_doc_cache.
    let _ = app.update(Message::SelectTab(p0, 1));
    let beta_id = app.workspace.active_tab_of(p0).unwrap().doc_id;
    let _ = app.update(Message::TabDragStart(p0, 1, "beta".into()));
    let _ = app.update(Message::TabDropOn(p0, DropZone::Right));
    let p1 = app.workspace.focused_pane;
    assert_ne!(p1, p0);
    // Render one CPU frame so cpu_doc_cache populates strip caches for both p0 and p1.
    let sim = Simulator::with_size(iced::Settings::default(), Size::new(1280.0, 800.0), app.view());
    let _ = sim.into_messages();

    // Drag p1's sole tab back onto p0's center so p1 collapses.
    let _ = app.update(Message::TabDragStart(p1, 0, "beta".into()));
    let _ = app.update(Message::TabDropOn(p0, DropZone::Center));
    assert_eq!(app.workspace.pane_ids().len(), 1);
    app.check_internal_invariants();

    // 3. Split beta into its own pane again, then ClosePane (C-x 0): must prune beta from documents.
    let _ = app.update(Message::TabDragStart(p0, 1, "beta".into()));
    let _ = app.update(Message::TabDropOn(p0, DropZone::Right));
    let p_beta = app.workspace.focused_pane;
    let _ = app.update(Message::Document(DocumentSignal::AppCommand {
        pane_id: p_beta.0,
        command: EditorCommand::ClosePane,
    }));
    assert!(
        !app.documents.contains_key(&beta_id),
        "ClosePane must remove closed document from app.documents"
    );
    app.check_internal_invariants();

    // 4. Open gamma in a second split pane, focus p0, then KeepOnlyPane (C-x 1): must prune gamma.
    let _ = app.update(Message::FileDropped(gamma));
    let _ = app.update(Message::TabDragStart(p0, 1, "gamma".into()));
    let _ = app.update(Message::TabDropOn(p0, DropZone::Bottom));
    let gamma_id2 = app.inspect_ui_state().active_doc_id.expect("gamma doc");
    let _ = app.update(Message::Document(DocumentSignal::AppCommand {
        pane_id: p0.0,
        command: EditorCommand::KeepOnlyPane,
    }));
    assert!(
        !app.documents.contains_key(&gamma_id2),
        "KeepOnlyPane must remove closed document from app.documents"
    );
    assert_eq!(app.documents.len(), 1);
    app.check_internal_invariants();
}

#[test]
fn session_favicon_caches_stay_bounded_under_churn() {
    let tmp = TempDir::new().expect("tempdir");
    let alpha = tmp.path().join("alpha.md");
    fs::write(&alpha, "# Alpha\n\nBody.").expect("write alpha");
    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![alpha]);

    let tiny_png = vec![0u8; 8];
    for i in 0..600 {
        let _ = app.update(Message::FaviconFetched(
            format!("ok-{i}.example"),
            Some(tiny_png.clone()),
        ));
    }
    assert!(app.has_favicon_handle("ok-599.example"));
    assert!(app.has_favicon_handle("ok-598.example"));
    assert!(app.has_favicon_handle("ok-88.example"));
    assert!(!app.has_favicon_handle("ok-0.example"));

    for i in 0..1200 {
        let _ = app.update(Message::FaviconFetched(format!("miss-{i}.example"), None));
    }
    assert!(app.is_favicon_missing("miss-1199.example"));
    assert!(app.is_favicon_missing("miss-1198.example"));
    assert!(app.is_favicon_missing("miss-176.example"));
    assert!(!app.is_favicon_missing("miss-0.example"));

    // A later successful fetch clears the domain from the missing set and stores its handle.
    let _ = app.update(Message::FaviconFetched(
        "miss-1199.example".into(),
        Some(tiny_png),
    ));
    assert!(app.has_favicon_handle("miss-1199.example"));
    assert!(!app.is_favicon_missing("miss-1199.example"));
    app.check_internal_invariants();
}

#[test]
fn close_pane_and_keep_only_pane_gate_unsaved_edits_and_respect_shared_tabs() {
    use folio_core::{AUTOSAVE_FLUSH_DELAY_MS, TabSaveState, autosave_filename_for_path};
    use folio_ui::app::UnsavedDialogAction;
    use folio_ui::workspace::DropZone;

    let tmp = TempDir::new().expect("tempdir");
    let shared_path = tmp.path().join("shared.md");
    let draft_path = tmp.path().join("draft.md");
    let extra_path = tmp.path().join("extra.md");
    fs::write(&shared_path, "# Shared\n\nOriginal.").expect("write shared");
    fs::write(&draft_path, "# Draft\n\nOriginal draft.").expect("write draft");
    fs::write(&extra_path, "# Extra\n\nOriginal extra.").expect("write extra");

    let mut app = boot_test_app(
        tmp.path().join("settings.json"),
        vec![shared_path.clone(), draft_path.clone()],
    );
    app.set_autosave_clock_ms(Some(1_000));
    let p0 = app.workspace.focused_pane;

    // Select shared.md (tab 0) in p0, edit it, then split right so p1 shares shared.md.
    let _ = app.update(Message::SelectTab(p0, 0));
    app.type_in_block_at(1, 0, "SharedEdit ");
    let _ = app.update(Message::Document(DocumentSignal::AppCommand {
        pane_id: p0.0,
        command: EditorCommand::SplitPaneRight,
    }));
    let p1 = app.workspace.focused_pane;
    assert_ne!(p1, p0);

    // Move draft.md from p0 into p1 and edit it + flush its autosave so draft.md has an on-disk
    // autosave backup, while shared.md lives in BOTH p0 and p1.
    let _ = app.update(Message::TabDragStart(p0, 1, "draft.md".into()));
    let _ = app.update(Message::TabDropOn(p1, DropZone::Center));
    app.type_in_block_at(1, 0, "DraftEdit ");
    app.advance_autosave_clock_ms(AUTOSAVE_FLUSH_DELAY_MS);
    app.flush_autosave_worker_sync();
    assert_eq!(app.active_doc_save_state(), TabSaveState::Autosaved);
    let draft_autosave = app
        .autosave_dir()
        .join(autosave_filename_for_path(&draft_path));
    assert!(draft_autosave.exists());

    // 1. ClosePane (C-x 0) on p1 must open UnsavedChangesConfirm listing ONLY draft.md (shared.md
    // survives in p0). Cancel must preserve p1 and draft.md.
    let _ = app.update(Message::Document(DocumentSignal::AppCommand {
        pane_id: p1.0,
        command: EditorCommand::ClosePane,
    }));
    assert!(
        app.is_unsaved_changes_dialog_open(),
        "ClosePane on pane owning dirty sole-tab doc must open UnsavedChangesConfirm"
    );
    let dialog_docs = app.unsaved_changes_dialog_docs();
    assert_eq!(dialog_docs.len(), 1);
    assert_eq!(dialog_docs[0].title, "draft.md");

    let _ = app.update(Message::UnsavedDialog(UnsavedDialogAction::Cancel));
    assert!(!app.is_unsaved_changes_dialog_open());
    assert_eq!(app.workspace.pane_ids().len(), 2);
    app.check_internal_invariants();

    // Re-trigger ClosePane and choose Don't Save: discards draft.md's autosave, closes p1, and
    // leaves shared.md intact and dirty in p0.
    let _ = app.update(Message::Document(DocumentSignal::AppCommand {
        pane_id: p1.0,
        command: EditorCommand::ClosePane,
    }));
    assert!(app.is_unsaved_changes_dialog_open());
    let _ = app.update(Message::UnsavedDialog(UnsavedDialogAction::Discard));
    assert!(!app.is_unsaved_changes_dialog_open());
    assert_eq!(app.workspace.pane_ids().len(), 1);
    assert!(
        !draft_autosave.exists(),
        "Don't Save on ClosePane must delete discarded doc's autosave backup"
    );
    assert_eq!(app.documents.len(), 1);
    assert_eq!(app.active_doc_save_state(), TabSaveState::Autosaved);
    app.check_internal_invariants();

    // 2. Open extra.md in a split pane p2, edit it, focus p0, and trigger KeepOnlyPane (C-x 1):
    // must prompt for extra.md, and choosing Save persists extra.md to disk and closes p2.
    let _ = app.update(Message::FileDropped(extra_path.clone()));
    let _ = app.update(Message::TabDragStart(p0, 1, "extra.md".into()));
    let _ = app.update(Message::TabDropOn(p0, DropZone::Right));
    app.type_in_block_at(1, 0, "SavedViaKeepOnly ");
    let _ = app.update(Message::Document(DocumentSignal::AppCommand {
        pane_id: p0.0,
        command: EditorCommand::KeepOnlyPane,
    }));
    assert!(
        app.is_unsaved_changes_dialog_open(),
        "KeepOnlyPane closing another pane with dirty sole-tab doc must open UnsavedChangesConfirm"
    );
    let keep_docs = app.unsaved_changes_dialog_docs();
    assert_eq!(keep_docs.len(), 1);
    assert_eq!(keep_docs[0].title, "extra.md");
    let _ = app.update(Message::UnsavedDialog(UnsavedDialogAction::Save));
    assert!(!app.is_unsaved_changes_dialog_open());
    assert_eq!(app.workspace.pane_ids().len(), 1);
    assert_eq!(app.documents.len(), 1);
    let saved_extra = fs::read_to_string(&extra_path).expect("read saved extra.md");
    assert!(saved_extra.contains("SavedViaKeepOnly "));
    app.check_internal_invariants();
}

fn install_mock_ready_appimage_update(app: &mut FolioApp, appimage_path: &std::path::Path) {
    use folio_integrations::updater::{
        ReleaseUpdateInfo, SemVer, SignaturePolicy, UpdaterConfig, UpdaterOriginPolicy,
    };
    use folio_ui::app::UpdateAction;

    let cfg = UpdaterConfig {
        releases_api_url: "http://127.0.0.1:9/releases/latest".into(),
        current_version: SemVer {
            major: 0,
            minor: 5,
            patch: 0,
            prerelease: None,
        },
        target_arch: "x86_64".into(),
        appimage_path: appimage_path.to_path_buf(),
        origin_policy: UpdaterOriginPolicy::LoopbackMock { port: 9 },
        signature_policy: SignaturePolicy::UnconfiguredFailClosed,
    };
    let release = ReleaseUpdateInfo {
        tag_name: "v0.6.0".into(),
        version: SemVer {
            major: 0,
            minor: 6,
            patch: 0,
            prerelease: None,
        },
        html_url: "https://github.com/alexispurslane/folio/releases/tag/v0.6.0".into(),
        body: "Release notes".into(),
        asset_name: "Folio-v0.6.0-x86_64.AppImage".into(),
        asset_url: "http://127.0.0.1:9/Folio-v0.6.0-x86_64.AppImage".into(),
        asset_size: Some(1024),
        checksums_url: Some("http://127.0.0.1:9/SHA256SUMS.txt".into()),
        signature_url: Some("http://127.0.0.1:9/SHA256SUMS.txt.sig".into()),
    };
    app.set_appimage_updater_for_tests(Some(cfg));
    app.inject_available_update_for_tests(release.clone());
    let _ = app.update(Message::Update(UpdateAction::InstallFinished {
        seq: 0,
        info: Box::new(release),
        result: Ok(()),
    }));
}

#[test]
fn appimage_restart_flushes_debounced_autosaves_and_gates_when_autosave_disabled() {
    use folio_core::{TabSaveState, autosave_filename_for_path};
    use folio_ui::app::{UnsavedDialogAction, UpdateAction};
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new().expect("tempdir");
    let open_doc = tmp.path().join("open.md");
    let clean_doc = tmp.path().join("clean.md");
    let closed_doc = tmp.path().join("closed.md");
    fs::write(&open_doc, "# Open\n\nBody.").expect("write open");
    fs::write(&clean_doc, "# Clean\n\nUntouched.").expect("write clean");
    fs::write(&closed_doc, "# Closed\n\nBody.").expect("write closed");

    let args_capture = tmp.path().join("relaunched_args.txt");
    let fake_appimage = tmp.path().join("Folio-v0.6.0-x86_64.AppImage");
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"{}\"\n",
        args_capture.display()
    );
    fs::write(&fake_appimage, script).expect("write mock appimage");
    fs::set_permissions(&fake_appimage, fs::Permissions::from_mode(0o755))
        .expect("chmod mock appimage");

    let mut app = boot_test_app(
        tmp.path().join("settings.json"),
        vec![open_doc.clone(), clean_doc.clone(), closed_doc],
    );
    let pane = app.workspace.focused_pane;
    // Close closed_doc so it must NEVER be passed to the relaunched AppImage, and select open_doc.
    let _ = app.update(Message::CloseTab(pane, 2));
    let _ = app.update(Message::SelectTab(pane, 0));
    assert_eq!(app.documents.len(), 2);

    install_mock_ready_appimage_update(&mut app, &fake_appimage);
    assert!(app.is_update_ready_to_restart());

    // Case A: autosave_enabled == false with a dirty doc -> RestartNow must open Save? dialog
    // instead of dropping edits and relaunching immediately; clicking Cancel aborts, and clicking
    // Save writes the file to disk before relaunching.
    app.set_autosave_clock_ms(Some(1_000));
    let _ = app.update(Message::SetAutosave(false));
    app.type_in_block_at(1, 0, "NoAutosaveEdit ");
    assert_eq!(app.active_doc_save_state(), TabSaveState::Dirty);
    let _ = app.update(Message::Update(UpdateAction::RestartNow));
    assert!(
        app.is_unsaved_changes_dialog_open(),
        "RestartNow with autosave disabled and dirty docs must open UnsavedChangesConfirm"
    );
    {
        let mut sim = iced_test::Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(
            sim.find(iced_test::selector::id(
                folio_ui::app::UNSAVED_CHANGES_DIALOG_ID
            ))
            .is_ok(),
            "RestartAppImage Save? modal must render in live view"
        );
    }
    assert!(
        !args_capture.exists(),
        "RestartNow must not launch the new AppImage before user confirms Save?"
    );
    let _ = app.update(Message::UnsavedDialog(UnsavedDialogAction::Cancel));
    assert!(!app.is_unsaved_changes_dialog_open());

    // Confirm Save via the RestartAppImage dialog persists edits to disk and relaunches.
    let _ = app.update(Message::Update(UpdateAction::RestartNow));
    assert!(app.is_unsaved_changes_dialog_open());
    let _ = app.update(Message::UnsavedDialog(UnsavedDialogAction::Save));
    assert!(!app.is_unsaved_changes_dialog_open());
    assert_eq!(app.active_doc_save_state(), TabSaveState::Clean);
    let saved_on_disk = fs::read_to_string(&open_doc).expect("read saved open.md");
    assert!(saved_on_disk.contains("NoAutosaveEdit "));
    for _ in 0..50 {
        if args_capture.exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let _ = fs::remove_file(&args_capture);

    // Case B: autosave_enabled == true with forced I/O failure -> forced flush fails, so
    // RestartNow must open UnsavedChangesConfirm rather than silently dropping the edit.
    let _ = app.update(Message::SetAutosave(true));
    app.type_in_block_at(1, 0, "FailingFlushEdit ");
    app.set_autosave_io_failure_for_tests(true);
    let _ = app.update(Message::Update(UpdateAction::RestartNow));
    assert!(
        app.is_unsaved_changes_dialog_open(),
        "RestartNow must gate with UnsavedChangesConfirm if forced autosave flush fails"
    );
    assert!(!args_capture.exists());
    let _ = app.update(Message::UnsavedDialog(UnsavedDialogAction::Cancel));
    app.set_autosave_io_failure_for_tests(false);

    // Case C: autosave_enabled == true, 0 ms elapsed since edit (debounce timer NOT expired) ->
    // RestartNow must force-flush the dirty autosave to disk BEFORE relaunching, and pass ONLY
    // the live open file path.
    app.type_in_block_at(1, 0, "ImmediateRestart ");
    assert_eq!(app.active_doc_save_state(), TabSaveState::Dirty);
    let _ = app.update(Message::Update(UpdateAction::RestartNow));
    assert!(!app.is_unsaved_changes_dialog_open());
    assert_eq!(
        app.active_doc_save_state(),
        TabSaveState::Autosaved,
        "RestartNow must force-flush debounced dirty documents before relaunching"
    );
    let autosave_file = app
        .autosave_dir()
        .join(autosave_filename_for_path(&open_doc));
    let backed_up = fs::read_to_string(&autosave_file)
        .expect("forced autosave file must exist on disk before relaunch");
    assert!(backed_up.contains("ImmediateRestart FailingFlushEdit NoAutosaveEdit "));

    let clean_autosave = app
        .autosave_dir()
        .join(autosave_filename_for_path(&clean_doc));
    assert!(
        !clean_autosave.exists(),
        "RestartNow must not fabricate autosave backups for clean documents"
    );

    // Wait briefly for the spawned mock shell script to write its captured arguments.
    let mut captured = String::new();
    for _ in 0..50 {
        if let Ok(s) = fs::read_to_string(&args_capture)
            && !s.is_empty()
        {
            captured = s;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let mut relaunched_paths: Vec<&str> = captured.lines().collect();
    relaunched_paths.sort_unstable();
    let mut expected_paths = vec![
        clean_doc.to_string_lossy().into_owned(),
        open_doc.to_string_lossy().into_owned(),
    ];
    expected_paths.sort_unstable();
    assert_eq!(
        relaunched_paths, expected_paths,
        "relaunch must pass only live open file paths, never closed documents"
    );
}

#[test]
fn blocking_modals_gate_global_shortcuts_and_emacs_ctrl_h_passes_through() {
    use folio_core::KeymapMode;
    use folio_ui::app::{
        ShortcutContext, ShortcutDispatch, ShortcutOverlayState, map_global_shortcut,
    };
    use iced::keyboard::key::{Code, Named, Physical};
    use iced::{Event, keyboard};

    let key = |k: keyboard::Key, code: Code, modifiers: keyboard::Modifiers| {
        Event::Keyboard(keyboard::Event::KeyPressed {
            key: k.clone(),
            modified_key: k,
            physical_key: Physical::Code(code),
            location: keyboard::Location::Standard,
            modifiers,
            text: None,
            repeat: false,
        })
    };

    let blocking_shortcuts = [
        key(keyboard::Key::Character("p".into()), Code::KeyP, keyboard::Modifiers::CTRL | keyboard::Modifiers::SHIFT),
        key(keyboard::Key::Character("x".into()), Code::KeyX, keyboard::Modifiers::ALT),
        key(keyboard::Key::Named(Named::F3), Code::F3, keyboard::Modifiers::empty()),
        key(keyboard::Key::Named(Named::F7), Code::F7, keyboard::Modifiers::empty()),
        key(keyboard::Key::Character("s".into()), Code::KeyS, keyboard::Modifiers::CTRL),
        key(keyboard::Key::Character("q".into()), Code::KeyQ, keyboard::Modifiers::CTRL),
        key(keyboard::Key::Character(".".into()), Code::Period, keyboard::Modifiers::CTRL),
        key(keyboard::Key::Character("b".into()), Code::KeyB, keyboard::Modifiers::CTRL | keyboard::Modifiers::SHIFT),
        key(keyboard::Key::Character("f".into()), Code::KeyF, keyboard::Modifiers::CTRL | keyboard::Modifiers::SHIFT),
        key(keyboard::Key::Character("h".into()), Code::KeyH, keyboard::Modifiers::CTRL),
    ];

    for mode in [KeymapMode::Cua, KeymapMode::Emacs] {
        let modal_ctx = ShortcutContext {
            keymap_mode: mode,
            overlay: ShortcutOverlayState::BlockingModal,
        };
        for ev in &blocking_shortcuts {
            assert!(
                matches!(map_global_shortcut(ev, modal_ctx), ShortcutDispatch::PassThrough),
                "blocking modal in {mode:?} mode must block non-Escape global shortcut {ev:?}"
            );
        }
        let esc = key(
            keyboard::Key::Named(Named::Escape),
            Code::Escape,
            keyboard::Modifiers::empty(),
        );
        assert!(matches!(
            map_global_shortcut(&esc, modal_ctx),
            ShortcutDispatch::Intercept(Message::DismissOverlay)
        ));
    }

    // Outside blocking modals: Ctrl+H opens Replace in CUA, but passes through in Emacs mode.
    let ctrl_h = key(
        keyboard::Key::Character("h".into()),
        Code::KeyH,
        keyboard::Modifiers::CTRL,
    );
    assert!(matches!(
        map_global_shortcut(
            &ctrl_h,
            ShortcutContext {
                keymap_mode: KeymapMode::Cua,
                overlay: ShortcutOverlayState::None,
            }
        ),
        ShortcutDispatch::Intercept(Message::OpenSearchPanel { replace: true })
    ));
    assert!(matches!(
        map_global_shortcut(
            &ctrl_h,
            ShortcutContext {
                keymap_mode: KeymapMode::Emacs,
                overlay: ShortcutOverlayState::None,
            }
        ),
        ShortcutDispatch::PassThrough
    ));

    // Live app check: Settings gates editor/search/file shortcuts while permitting Command Palette;
    // UnsavedChangesConfirm reports BlockingModal and blocks ALL non-Escape shortcuts.
    let tmp = TempDir::new().expect("tempdir");
    let doc = tmp.path().join("modal_gate.md");
    fs::write(&doc, "# Modal\n\nBody.").expect("write doc");
    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![doc]);
    let _ = app.update(Message::ToggleSettings);
    assert_eq!(
        app.shortcut_context().overlay,
        ShortcutOverlayState::SettingsModal,
        "Settings must report ShortcutOverlayState::SettingsModal"
    );
    for ev in &blocking_shortcuts[2..] {
        assert!(
            matches!(
                map_global_shortcut(ev, app.shortcut_context()),
                ShortcutDispatch::PassThrough
            ),
            "Settings must block editor/search/file shortcut {ev:?}"
        );
    }
    let _ = app.update(Message::DismissOverlay);
    app.type_in_block_at(1, 0, "Unsaved ");
    let _ = app.update(Message::RequestQuit);
    assert!(
        app.shortcut_context().is_blocking_modal(),
        "UnsavedChangesConfirm must report ShortcutOverlayState::BlockingModal"
    );
}

#[test]
fn unfocused_pane_metadata_flags_comments_and_entity_clicks_sync_active_document() {
    use folio_core::BlockFlags;
    use folio_ui::app::{BlockFlagAction, MetadataAction};
    use folio_ui::workspace::DropZone;

    let tmp = TempDir::new().expect("tempdir");
    let alpha = tmp.path().join("alpha.md");
    let beta = tmp.path().join("beta.md");
    fs::write(
        &alpha,
        "---\ntitle: Alpha\n---\n\n# Alpha Heading\n\n[[Alice]] meets someone.",
    )
    .expect("write alpha");
    fs::write(
        &beta,
        "---\ntitle: Beta\n---\n\n# Beta Heading\n\n[[Bob]] arrives later.",
    )
    .expect("write beta");

    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![alpha, beta]);
    app.flush_background_workers_sync();
    let p0 = app.workspace.focused_pane;
    // Open outline so active headings sync is directly observable.
    if !app.settings.panels.outline_open {
        let _ = app.update(Message::ToggleOutline);
    }

    // Move beta (tab 1) to right split pane p1, then focus back onto p0 (alpha).
    let _ = app.update(Message::TabDragStart(p0, 1, "beta.md".into()));
    let _ = app.update(Message::TabDropOn(p0, DropZone::Right));
    let p1 = app.workspace.focused_pane;
    assert_ne!(p1, p0);
    let beta_doc_id = app.workspace.active_tab_of(p1).unwrap().doc_id;
    let _ = app.update(Message::Document(DocumentSignal::Focused { pane_id: p0.0 }));
    app.flush_background_workers_sync();
    assert_eq!(
        app.inspect_ui_state().active_doc_headings,
        vec![(1, "Alpha Heading".into())]
    );

    // 1. MetadataAction::ToggleSecondarySection on unfocused p1 must focus p1 AND sync hub/outline to Beta!
    let _ = app.update(Message::Metadata(MetadataAction::ToggleSecondarySection {
        pane_id: p1,
        doc_id: beta_doc_id,
    }));
    assert_eq!(app.workspace.focused_pane, p1);
    assert_eq!(app.services.index_hub.active_doc_id(), beta_doc_id.0);
    assert_eq!(
        app.inspect_ui_state().active_doc_headings,
        vec![(1, "Beta Heading".into())]
    );

    // Focus back on p0 (Alpha).
    let _ = app.update(Message::Document(DocumentSignal::Focused { pane_id: p0.0 }));
    app.flush_background_workers_sync();
    assert_eq!(
        app.inspect_ui_state().active_doc_headings,
        vec![(1, "Alpha Heading".into())]
    );

    // 2. Margin flag toggle on unfocused p1 must focus p1 AND sync hub/outline to Beta!
    let _ = app.update(Message::BlockFlag(BlockFlagAction::ToggleFlag {
        pane_id: p1,
        block_idx: 1,
        flag: BlockFlags::TODO,
    }));
    assert_eq!(app.workspace.focused_pane, p1);
    assert_eq!(app.services.index_hub.active_doc_id(), beta_doc_id.0);
    assert_eq!(
        app.inspect_ui_state().active_doc_headings,
        vec![(1, "Beta Heading".into())]
    );

    // Focus back on p0 (Alpha).
    let _ = app.update(Message::Document(DocumentSignal::Focused { pane_id: p0.0 }));
    app.flush_background_workers_sync();

    // 3. Clicking [[Bob]] entity link on unfocused p1 must focus p1 AND sync hub/outline/entities to Beta!
    let _ = app.update(Message::Document(DocumentSignal::EntityActivated {
        pane_id: p1.0,
        entity_name: "Bob".into(),
    }));
    assert_eq!(app.workspace.focused_pane, p1);
    assert_eq!(app.services.index_hub.active_doc_id(), beta_doc_id.0);
    assert_eq!(
        app.inspect_ui_state().active_doc_headings,
        vec![(1, "Beta Heading".into())]
    );
    assert_eq!(app.selected_inspector_entity(), Some("Bob"));
    app.flush_background_workers_sync();
    app.check_internal_invariants();
}

#[test]
fn overlay_exit_cleanup_and_open_path_editor_focus() {
    use folio_core::BlockType;
    use folio_ui::command_palette::{PaletteMessage, PaletteNavKey};

    let tmp = TempDir::new().expect("tempdir");
    let first = tmp.path().join("first.md");
    let second = tmp.path().join("second.md");
    fs::write(&first, "# First\n\nParagraph.").expect("write first");
    fs::write(&second, "# Second\n\nOpened fresh.").expect("write second");

    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![first]);
    let pane = app.workspace.focused_pane;

    // 1. Opening a blocking overlay clears editor focus immediately; FileDropped (open_path_in_pane)
    // dismisses the overlay and restores editor focus on the newly opened file.
    let _ = app.update(Message::ToggleSettings);
    assert!(
        !app.is_editor_focused(),
        "opening Settings must clear focused_editor_pane so caret does not blink behind modal"
    );
    app.check_internal_invariants();

    let _ = app.update(Message::FileDropped(second));
    assert!(
        app.is_editor_focused(),
        "open_path_in_pane must focus the editor on the newly opened document"
    );
    app.check_internal_invariants();

    // 2. Escape (DismissOverlay) on ConfirmConvertToMetadata clears selected_blocks.
    app.select_blocks_in_active_pane(&[1]);
    let _ = app.update(Message::BlockMenuConvert(
        pane,
        1,
        BlockType::DocumentMetadata,
    ));
    assert!(app.is_confirm_convert_to_metadata_open());
    let _ = app.update(Message::DismissOverlay);
    assert!(!app.is_confirm_convert_to_metadata_open());
    assert_eq!(
        app.active_selected_block_count(),
        0,
        "DismissOverlay on ConfirmConvertToMetadata must clear selected_blocks"
    );

    // 3. Shift-clicking a second block gripper keeps both blocks selected (`BlockMenu -> BlockMenu`),
    // and Ctrl+G (PaletteNavKey::Cancel) on BlockMenu clears selected_blocks.
    let _ = app.update(Message::BlockGripperPress(pane, 0, 50.0, 40.0));
    let _ = app.update(Message::BlockDragRelease);
    assert_eq!(app.active_selected_block_count(), 1);
    let _ = app.update(Message::ShiftHeldChanged(true));
    let _ = app.update(Message::BlockGripperPress(pane, 1, 50.0, 80.0));
    let _ = app.update(Message::ShiftHeldChanged(false));
    assert_eq!(
        app.active_selected_block_count(),
        2,
        "Shift-clicking second block while BlockMenu is open must preserve multi-block selection"
    );
    let _ = app.update(Message::Palette(PaletteMessage::Nav(PaletteNavKey::Cancel)));
    assert_eq!(
        app.active_selected_block_count(),
        0,
        "Ctrl+G cancel on BlockMenu must clear selected_blocks"
    );

    // 4. Reopening SubstackWizard while open keeps typed inputs; DismissOverlay clears them.
    use folio_ui::app::{IntegrationsAction, SUBSTACK_URL_INPUT_ID, SubstackWizardStep};
    use iced::Size;
    use iced_test::{Simulator, selector};
    let _ = app.update(Message::Integrations(
        IntegrationsAction::OpenSubstackWizardAt(SubstackWizardStep::Connect),
    ));
    let _ = app.update(Message::Integrations(IntegrationsAction::SubstackUrlChanged(
        "https://keep.substack.com".into(),
    )));
    let _ = app.update(Message::Integrations(
        IntegrationsAction::OpenSubstackWizardAt(SubstackWizardStep::Connect),
    ));
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), Size::new(1280.0, 800.0), app.view());
        assert!(sim.find(selector::id(SUBSTACK_URL_INPUT_ID)).is_ok());
        assert!(
            sim.find("https://keep.substack.com").is_ok(),
            "re-targeting open SubstackWizard must keep typed connect URL"
        );
    }
    let _ = app.update(Message::DismissOverlay);
    let _ = app.update(Message::Integrations(
        IntegrationsAction::OpenSubstackWizardAt(SubstackWizardStep::Connect),
    ));
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), Size::new(1280.0, 800.0), app.view());
        assert!(
            sim.find("https://keep.substack.com").is_err(),
            "DismissOverlay on SubstackWizard must reset connect inputs"
        );
    }
    let _ = app.update(Message::DismissOverlay);

    // 5. DismissOverlay (Escape) on an in-flight Publish dialog cancels publish_runtime so a late
    // PublishFinished cannot mutate the document sidecar.
    use folio_core::SubstackDraftLink;
    use folio_integrations::substack::{
        SubstackAccountConfig, SubstackPublishOutcome, SubstackPublication,
    };
    let pub_sub = SubstackPublication::from_url("esc.substack.com", Some("Esc")).expect("pub");
    app.set_substack_config_for_tests(SubstackAccountConfig {
        publications: vec![pub_sub.clone()],
    });
    let _ = app.update(Message::Integrations(IntegrationsAction::OpenPublishDialog));
    let doc_id = app.publish_dialog_snapshot().expect("publish open").doc_id;
    let _ = app.update(Message::Integrations(IntegrationsAction::SubmitPublish));
    // Re-targeting OpenPublishDialog twice while Publish is in flight must keep publish_runtime
    // active (the second reopen re-reads publish_runtime.is_in_flight()).
    let _ = app.update(Message::Integrations(IntegrationsAction::OpenPublishDialog));
    let _ = app.update(Message::Integrations(IntegrationsAction::OpenPublishDialog));
    assert!(
        app.publish_dialog_snapshot()
            .expect("publish still open")
            .in_flight,
        "reopening Publish while already open must preserve active in-flight publish"
    );
    let _ = app.update(Message::DismissOverlay);
    assert!(!app.is_publish_dialog_open());
    let _ = app.update(Message::Integrations(IntegrationsAction::PublishFinished {
        seq: 1,
        doc_id,
        updated_credentials: None,
        results: Vec::new(),
        substack_results: vec![SubstackPublishOutcome {
            target_id: pub_sub.id.clone(),
            publication_url: pub_sub.url.clone(),
            publication_name: pub_sub.name.clone(),
            outcome: Ok(SubstackDraftLink {
                publication_url: pub_sub.url.clone(),
                draft_id: "esc-cancelled".into(),
                draft_url: "https://esc.substack.com/publish/post/esc-cancelled".into(),
                post_url: None,
                created_at: "2026-12-14T00:00:00Z".into(),
                updated_at: "2026-12-14T00:00:00Z".into(),
            }),
        }],
    }));
    assert!(
        app.active_doc_substack_drafts().is_empty(),
        "DismissOverlay on in-flight Publish must cancel publish_runtime and reject late results"
    );
    app.check_internal_invariants();
}

#[test]
fn drag_edge_autoscroll_shifts_visible_blocks_before_hit_test() {
    use folio_core::DocPos;
    use folio_ui::VisibleBlockRect;
    use folio_ui::doc_widget::DocumentSignal;
    use iced::Point;

    let tmp = TempDir::new().expect("tempdir");
    let doc_path = tmp.path().join("drag_autoscroll.md");
    let mut md = String::new();
    for i in 0..40 {
        md.push_str(&format!(
            "Paragraph {i:02} has enough words to occupy a distinct vertical row on screen.\n\n"
        ));
    }
    fs::write(&doc_path, md).expect("write long doc");

    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![doc_path]);
    let pane = app.workspace.focused_pane;
    let doc_id = app.inspect_ui_state().active_doc_id.expect("active doc");
    let tab_id = app
        .workspace
        .focused_leaf()
        .map(|(_, tabs, idx)| tabs[idx].tab_id)
        .expect("active tab");

    // Seed initial visible_blocks matching blocks 0..10 in the 520 px viewport.
    let seeded: Vec<VisibleBlockRect> = app.documents[&doc_id].doc.read(|doc| {
        let top_pad = folio_ui::render_list::DOCUMENT_TOP_PADDING_PX;
        (0..10)
            .map(|i| {
                let y = doc.block_y_offset(i) as f32 + top_pad;
                let h = ((doc.block_y_offset(i + 1) - doc.block_y_offset(i)) as f32).max(36.0);
                VisibleBlockRect {
                    block_idx: i,
                    block_type: BlockType::Text,
                    x: 110.0,
                    y,
                    width: 680.0,
                    height: h,
                    content_indent_x: 0.0,
                    content_top_pad_y: 0.0,
                    grip_y: y + 4.0,
                }
            })
            .collect()
    });
    app.set_visible_blocks_for_tests(seeded, 900.0, 520.0);

    let before_blocks = app.tab_models[&tab_id].visible_blocks.clone();
    let initial_first_y = before_blocks[0].y;
    let last_initial_block = before_blocks.last().expect("last visible block").block_idx;
    let start_rect = before_blocks[1];

    // Press inside block 1 to start drag selection.
    let _ = app.update(Message::Document(DocumentSignal::LeftPressed {
        pane_id: pane.0,
        local_x: start_rect.x + 20.0,
        local_y: start_rect.y + 8.0,
        viewport_width: 900.0,
    }));

    // Drag past bottom edge 12 times without re-rendering frames: each drag auto-scrolls by 24 px,
    // so `visible_blocks` must shift upward by the applied scroll delta and hit-testing must advance
    // selection past `last_initial_block` instead of staying stuck on stale pre-scroll rects!
    for _ in 0..12 {
        let _ = app.update(Message::Document(DocumentSignal::PointerDragged {
            pane_id: pane.0,
            local_x: start_rect.x + 20.0,
            local_y: 515.0,
            viewport_width: 900.0,
            viewport_height: 520.0,
            window_pos: Point::new(start_rect.x + 20.0, 515.0),
        }));
    }

    let tab = &app.tab_models[&tab_id];
    assert!(
        tab.scroll_y > 200.0,
        "edge drag must auto-scroll scroll_y (got {})",
        tab.scroll_y
    );
    let expected_first_y = initial_first_y - tab.scroll_y as f32;
    assert!(
        (tab.visible_blocks[0].y - expected_first_y).abs() < 0.5,
        "apply_drag_move must shift visible_blocks by applied scroll delta: expected y={expected_first_y}, got {}",
        tab.visible_blocks[0].y
    );
    let cursor = app
        .active_tab_cursor_and_mark()
        .map(|(c, _)| c)
        .unwrap_or(DocPos::ZERO);
    assert!(
        cursor.block > last_initial_block,
        "drag selection cursor (block {}) must advance past initial bottom visible block ({last_initial_block})",
        cursor.block
    );
}

mod mock_pds_e2e {
    use super::*;
    use folio_integrations::atproto::{
        AtprotoAccountSession, AtprotoClientConfig, AtprotoCredentials, PublicationFormat,
    };
    use folio_integrations::substack::SubstackAccountConfig;
    use folio_ui::app::{
        ATPROTO_2FA_INPUT_ID, IntegrationsAction, PUBLISH_DIALOG_ID, PUBLISH_SUBSTACK_NOTICE_ID,
        TITLEBAR_PUBLISH_ID,
    };
    use iced::Size;
    use iced_test::{Simulator, selector};
    use serde_json::{Value, json};
    use std::path::Path;
    use std::sync::Mutex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    struct MockPdsState {
        did: String,
        handle: String,
        base_url: String,
        expired_once_pending: bool,
        fail_custom_pub: bool,
        created_records: Vec<Value>,
        put_records: Vec<Value>,
        refresh_count: usize,
    }

    async fn read_http_request(stream: &mut TcpStream) -> Option<(String, Vec<u8>)> {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        let mut header_end = None;
        let mut content_len = 0usize;
        loop {
            let n = stream.read(&mut chunk).await.ok()?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
            if header_end.is_none()
                && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
            {
                header_end = Some(pos + 4);
                content_len = parse_content_length(&String::from_utf8_lossy(&buf[..pos]));
            }
            if let Some(end) = header_end
                && buf.len() >= end + content_len
            {
                break;
            }
        }
        let end = header_end?;
        let head = String::from_utf8_lossy(&buf[..end]).into_owned();
        let body = buf[end..(end + content_len).min(buf.len())].to_vec();
        Some((head, body))
    }

    fn parse_content_length(headers: &str) -> usize {
        headers
            .lines()
            .find_map(|line| {
                let (k, v) = line.split_once(':')?;
                k.eq_ignore_ascii_case("content-length")
                    .then(|| v.trim().parse().ok())
                    .flatten()
            })
            .unwrap_or(0)
    }

    fn extract_auth_header(head: &str) -> String {
        head.lines()
            .find_map(|line| {
                let (k, v) = line.split_once(':')?;
                k.eq_ignore_ascii_case("authorization")
                    .then(|| v.trim().to_owned())
            })
            .unwrap_or_default()
    }

    struct HttpReq<'a> {
        method: &'a str,
        path: &'a str,
        query: &'a str,
        auth_hdr: &'a str,
        body: &'a [u8],
    }

    fn route_mock_pds(guard: &mut MockPdsState, req: &HttpReq<'_>) -> (u16, String) {
        match (req.method, req.path) {
            ("GET", "/xrpc/com.atproto.identity.resolveHandle") => {
                (200, json!({ "did": guard.did }).to_string())
            }
            ("GET", p) if p == format!("/{}", guard.did) => (
                200,
                json!({
                    "id": guard.did,
                    "alsoKnownAs": [format!("at://{}", guard.handle)],
                    "service": [{
                        "id": "#atproto_pds",
                        "type": "AtprotoPersonalDataServer",
                        "serviceEndpoint": guard.base_url
                    }]
                })
                .to_string(),
            ),
            ("POST", "/xrpc/com.atproto.server.createSession") => {
                handle_create_session(guard, req.body)
            }
            ("POST", "/xrpc/com.atproto.server.refreshSession") => {
                guard.refresh_count += 1;
                (
                    200,
                    json!({
                        "did": guard.did,
                        "handle": guard.handle,
                        "accessJwt": "access-rotated-2",
                        "refreshJwt": "refresh-rotated-2"
                    })
                    .to_string(),
                )
            }
            ("GET", "/xrpc/com.atproto.repo.listRecords") => handle_list_records(guard, req.query),
            ("POST", "/xrpc/com.atproto.repo.createRecord") => {
                handle_create_record(guard, req.auth_hdr, req.body)
            }
            ("POST", "/xrpc/com.atproto.repo.putRecord") => handle_put_record(guard, req.body),
            _ => (404, json!({ "error": "NotFound" }).to_string()),
        }
    }

    fn handle_create_session(guard: &MockPdsState, body: &[u8]) -> (u16, String) {
        let req_json: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
        let token = req_json
            .get("authFactorToken")
            .and_then(Value::as_str)
            .unwrap_or("");
        if token.is_empty() {
            (
                401,
                json!({
                    "error": "AuthFactorTokenRequired",
                    "message": "A sign in code has been sent to your email address"
                })
                .to_string(),
            )
        } else if token == "654321" {
            (
                200,
                json!({
                    "did": guard.did,
                    "handle": guard.handle,
                    "accessJwt": "access-initial-1",
                    "refreshJwt": "refresh-initial-1"
                })
                .to_string(),
            )
        } else {
            (
                401,
                json!({ "error": "AuthenticationRequired", "message": "Invalid code" }).to_string(),
            )
        }
    }

    fn handle_list_records(guard: &MockPdsState, query: &str) -> (u16, String) {
        if !query.contains("collection=site.standard.publication") {
            return (200, json!({ "records": [] }).to_string());
        }
        (
            200,
            json!({
                "records": [
                    {
                        "uri": format!("at://{}/site.standard.publication/leaflet1", guard.did),
                        "cid": "cid-pub-1",
                        "value": {
                            "$type": "site.standard.publication",
                            "name": "Alice Leaflet",
                            "url": "https://alice.leaflet.pub",
                            "description": "Primary blog"
                        }
                    },
                    {
                        "uri": format!("at://{}/site.standard.publication/custom2", guard.did),
                        "cid": "cid-pub-2",
                        "value": {
                            "$type": "site.standard.publication",
                            "name": "Custom Domain",
                            "url": "https://notes.example.org"
                        }
                    }
                ]
            })
            .to_string(),
        )
    }

    fn handle_create_record(
        guard: &mut MockPdsState,
        auth_hdr: &str,
        body: &[u8],
    ) -> (u16, String) {
        if guard.expired_once_pending && auth_hdr == "Bearer access-initial-1" {
            guard.expired_once_pending = false;
            return (
                400,
                json!({ "error": "ExpiredToken", "message": "Token has expired" }).to_string(),
            );
        }
        let req_json: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
        let site_uri = req_json
            .pointer("/record/site")
            .and_then(Value::as_str)
            .unwrap_or("");
        if guard.fail_custom_pub && site_uri.ends_with("/custom2") {
            return (
                500,
                json!({
                    "error": "InternalServerError",
                    "message": "simulated custom publication failure"
                })
                .to_string(),
            );
        }
        let rkey = req_json
            .get("rkey")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("3e2e{:09x}", guard.created_records.len() + 1));
        guard.created_records.push(req_json.clone());
        let col = req_json
            .get("collection")
            .and_then(Value::as_str)
            .unwrap_or("site.standard.document");
        (
            200,
            json!({ "uri": format!("at://{}/{col}/{rkey}", guard.did), "cid": "cid-created-1" })
                .to_string(),
        )
    }

    fn handle_put_record(guard: &mut MockPdsState, body: &[u8]) -> (u16, String) {
        let req_json: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
        let rkey = req_json
            .get("rkey")
            .and_then(Value::as_str)
            .unwrap_or("missing");
        let col = req_json
            .get("collection")
            .and_then(Value::as_str)
            .unwrap_or("site.standard.document");
        guard.put_records.push(req_json.clone());
        (
            200,
            json!({ "uri": format!("at://{}/{col}/{rkey}", guard.did), "cid": "cid-updated-2" })
                .to_string(),
        )
    }

    async fn handle_mock_pds_connection(mut stream: TcpStream, st: Arc<Mutex<MockPdsState>>) {
        let Some((head, body)) = read_http_request(&mut stream).await else {
            return;
        };
        let req_line = head.lines().next().unwrap_or("");
        let mut parts = req_line.split_whitespace();
        let method = parts.next().unwrap_or("GET");
        let target = parts.next().unwrap_or("/");
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let auth_hdr = extract_auth_header(&head);
        let req = HttpReq {
            method,
            path,
            query,
            auth_hdr: &auth_hdr,
            body: &body,
        };
        let (status, resp_body) = {
            let mut guard = st.lock().expect("mock pds lock");
            route_mock_pds(&mut guard, &req)
        };
        let reason = match status {
            200 => "OK",
            400 => "Bad Request",
            401 => "Unauthorized",
            404 => "Not Found",
            _ => "Internal Server Error",
        };
        let resp = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
            resp_body.len()
        );
        let _ = stream.write_all(resp.as_bytes()).await;
    }

    async fn spawn_mock_pds() -> (String, Arc<Mutex<MockPdsState>>, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock PDS");
        let base_url = format!("http://{}", listener.local_addr().expect("local addr"));
        let state = Arc::new(Mutex::new(MockPdsState {
            did: "did:plc:e2etest23456".to_owned(),
            handle: "alice.test".to_owned(),
            base_url: base_url.clone(),
            expired_once_pending: true,
            fail_custom_pub: true,
            created_records: Vec::new(),
            put_records: Vec::new(),
            refresh_count: 0,
        }));
        let server_state = Arc::clone(&state);
        let handle = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(handle_mock_pds_connection(stream, Arc::clone(&server_state)));
            }
        });
        (base_url, state, handle)
    }

    async fn run_signin_and_scan(app: &mut FolioApp) -> (PathBuf, String, String) {
        let _ = app.update(Message::OpenSettingsTab(
            folio_ui::app::SettingsTab::Integrations,
        ));
        let _ = app.update(Message::Integrations(IntegrationsAction::OpenAtprotoSignIn));
        let _ = app.update(Message::Integrations(
            IntegrationsAction::ToggleAtprotoLegacyMode,
        ));
        let _ = app.update(Message::Integrations(
            IntegrationsAction::AtprotoHandleChanged("alice.test".into()),
        ));
        let _ = app.update(Message::Integrations(
            IntegrationsAction::AtprotoPasswordChanged("app-pass-1234".into()),
        ));
        app.drive_atproto_legacy_signin_async().await;
        assert!(app.atproto_session().is_none());
        {
            let mut sim = Simulator::with_size(
                iced::Settings::default(),
                Size::new(1280.0, 800.0),
                app.view(),
            );
            assert!(sim.find(selector::id(ATPROTO_2FA_INPUT_ID)).is_ok());
        }

        let _ = app.update(Message::Integrations(
            IntegrationsAction::AtprotoTwoFactorChanged("654321".into()),
        ));
        app.drive_atproto_legacy_signin_async().await;
        assert!(app.is_atproto_publish_available());
        let account_path = app
            .atproto_account_path()
            .expect("isolated atproto_account.json path")
            .to_path_buf();
        assert!(account_path.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&account_path)
                .expect("stat atproto_account.json")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }

        app.drive_atproto_scan_publications_async().await;
        let session = app.atproto_session().expect("signed in");
        assert_eq!(session.publications.len(), 2);
        assert_eq!(
            session.publications[0].detected_format,
            PublicationFormat::Leaflet
        );
        assert!(!session.publications[0].format_inferred_by_fallback);
        assert!(session.publications[1].format_inferred_by_fallback);
        (
            account_path,
            session.publications[0].at_uri.clone(),
            session.publications[1].at_uri.clone(),
        )
    }

    fn assert_publish_row_status_label(
        app: &FolioApp,
        expected: &str,
        forbidden: Option<&str>,
    ) {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(
            sim.find(expected).is_ok(),
            "publish modal must display `{expected}` status"
        );
        if let Some(bad) = forbidden {
            assert!(
                sim.find(bad).is_err(),
                "publish modal must not display `{bad}` status"
            );
        }
    }

    fn assert_format_override_targets_single_publication(
        app: &mut FolioApp,
        account_path: &Path,
        pub_leaflet: &str,
        pub_custom: &str,
    ) {
        let _ = app.update(Message::Integrations(
            IntegrationsAction::SetPublicationFormatOverride {
                uri: pub_custom.to_owned(),
                format: folio_integrations::atproto::PublicationFormat::Offprint,
            },
        ));
        let sess_after_fmt = app.atproto_session().expect("session after override");
        let leaflet_pub = sess_after_fmt
            .publications
            .iter()
            .find(|p| p.at_uri == pub_leaflet)
            .expect("leaflet pub");
        let custom_pub = sess_after_fmt
            .publications
            .iter()
            .find(|p| p.at_uri == pub_custom)
            .expect("custom pub");
        assert_eq!(leaflet_pub.format_override, None);
        assert_eq!(
            custom_pub.format_override,
            Some(folio_integrations::atproto::PublicationFormat::Offprint)
        );
        let persisted_override = AtprotoAccountSession::load(account_path)
            .expect("load session")
            .expect("present")
            .publications
            .into_iter()
            .find(|p| p.at_uri == pub_custom)
            .and_then(|p| p.format_override);
        assert_eq!(
            persisted_override,
            Some(folio_integrations::atproto::PublicationFormat::Offprint)
        );
    }

    async fn run_publish_update_relaunch_and_disconnect(
        app: &mut FolioApp,
        state: &Arc<Mutex<MockPdsState>>,
        paths: (&Path, &Path, &Path),
        pubs: (&str, &str),
        client_cfg: AtprotoClientConfig,
    ) {
        let (settings_path, essay_path, account_path) = paths;
        let (pub_leaflet, pub_custom) = pubs;
        let _ = app.update(Message::CloseSettings);
        let _ = app.update(Message::Integrations(IntegrationsAction::OpenPublishDialog));
        let dlg = app.publish_dialog_snapshot().expect("publish dialog open");
        assert_eq!(dlg.title, "First Essay");
        assert_eq!(dlg.checked_uris.len(), 2);

        // Overriding format on pub_custom must update only pub_custom and persist to atproto_account.json.
        assert_format_override_targets_single_publication(app, account_path, pub_leaflet, pub_custom);
        // Editing the title updates both the published title and its generated slug.
        let _ = app.update(Message::Integrations(
            IntegrationsAction::PublishTitleChanged("  Custom  Essay Title!  ".into()),
        ));

        // First publish triggers ExpiredToken -> refreshSession -> pub 0 succeeds, pub 1 fails 500.
        app.drive_publish_submit_async().await;
        assert_eq!(state.lock().expect("lock").refresh_count, 1);
        let saved_on_disk = AtprotoAccountSession::load(account_path)
            .expect("load persisted atproto_account.json")
            .expect("session present on disk");
        match saved_on_disk.credentials {
            AtprotoCredentials::Legacy(ref leg) => {
                assert_eq!(leg.refresh_jwt, "refresh-rotated-2");
            }
            _ => panic!("expected legacy credentials"),
        }
        let first_link = app
            .active_doc_published_posts()
            .get(pub_leaflet)
            .expect("pub 0 link recorded in DocumentSidecar")
            .clone();
        assert_eq!(
            app.settings.integrations.default_publish_publications,
            vec![pub_leaflet.to_owned(), pub_custom.to_owned()]
        );
        // First publish must show "Published" (not "Updated") on the newly published row.
        assert_publish_row_status_label(app, "Published", Some("Updated"));

        // Second publish unchecks pub 1 and updates existing record via putRecord with same rkey/path.
        state.lock().expect("lock").fail_custom_pub = false;
        let _ = app.update(Message::Integrations(
            IntegrationsAction::TogglePublishPublication {
                uri: pub_custom.to_owned(),
                checked: false,
            },
        ));
        app.drive_publish_submit_async().await;
        assert_publish_row_status_label(app, "Updated", None);
        {
            let guard = state.lock().expect("lock");
            assert_eq!(guard.created_records.len(), 1);
            assert_eq!(guard.put_records.len(), 1);
            assert_eq!(
                guard.put_records[0].get("rkey").and_then(Value::as_str),
                Some(first_link.rkey.as_str())
            );
            assert_eq!(
                guard.put_records[0]
                    .pointer("/record/path")
                    .and_then(Value::as_str),
                Some(first_link.path.as_str())
            );
        }

        // New tab remembers only pub_leaflet.
        let _ = app.update(Message::Integrations(IntegrationsAction::ClosePublishDialog));
        let pane = app.workspace.focused_pane;
        let _ = app.update(Message::NewTabInPane(pane));
        let _ = app.update(Message::Integrations(IntegrationsAction::OpenPublishDialog));
        let new_tab_checked: Vec<String> = app
            .publish_dialog_snapshot()
            .expect("publish dialog on new tab")
            .checked_uris
            .into_iter()
            .collect();
        assert_eq!(new_tab_checked, vec![pub_leaflet.to_owned()]);

        // Relaunch restores session, cached pubs, defaults, and DocumentSidecar; Disconnect cleans up.
        let mut relaunched = boot_test_app(settings_path.to_path_buf(), vec![essay_path.to_path_buf()]);
        relaunched.set_atproto_client_config_for_tests(Some(client_cfg));
        assert!(relaunched.is_atproto_publish_available());
        assert_eq!(
            relaunched.atproto_session().expect("reloaded").publications.len(),
            2
        );
        assert_eq!(
            relaunched.settings.integrations.default_publish_publications,
            vec![pub_leaflet.to_owned()]
        );
        assert!(relaunched.active_doc_published_posts().contains_key(pub_leaflet));

        let _ = relaunched.update(Message::Integrations(IntegrationsAction::OpenPublishDialog));
        assert!(relaunched.is_publish_dialog_open());
        let _ = relaunched.update(Message::Integrations(IntegrationsAction::DisconnectAtproto));
        assert!(!relaunched.is_publish_dialog_open());
        assert!(!relaunched.is_atproto_publish_available());
        assert!(!account_path.exists());
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            relaunched.view(),
        );
        assert!(sim.find(selector::id(TITLEBAR_PUBLISH_ID)).is_err());
        assert!(sim.find(selector::id(PUBLISH_DIALOG_ID)).is_err());
    }

    fn mock_loopback_atproto_cfg(base_url: String) -> AtprotoClientConfig {
        AtprotoClientConfig {
            plc_directory_url: base_url.clone(),
            public_api_url: base_url,
            endpoint_policy: folio_integrations::EndpointPolicy::LoopbackHttpForTests,
            ..AtprotoClientConfig::default()
        }
    }

    #[test]
    fn atproto_mock_pds_end_to_end_signin_2fa_scan_publish_update_and_disconnect() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        rt.block_on(async {
            let (base_url, state, server_task) = spawn_mock_pds().await;
            let tmp = TempDir::new().expect("tempdir");
            let settings_path = tmp.path().join("settings.json");
            let essay_path = tmp.path().join("essay.md");
            fs::write(&essay_path, "# First Essay\n\nBody paragraph for ATProto.\n")
                .expect("write essay");
            let client_cfg = mock_loopback_atproto_cfg(base_url);
            let mut app = boot_test_app(settings_path.clone(), vec![essay_path.clone()]);
            app.set_atproto_client_config_for_tests(Some(client_cfg.clone()));

            let (account_path, pub_leaflet, pub_custom) = run_signin_and_scan(&mut app).await;
            run_publish_update_relaunch_and_disconnect(
                &mut app,
                &state,
                (&settings_path, &essay_path, &account_path),
                (&pub_leaflet, &pub_custom),
                client_cfg,
            )
            .await;
            server_task.abort();
        });
    }

    struct MockSubstackCapture {
        handoff_urls: Vec<String>,
        jobs: Vec<Value>,
        fetched_image_headers: Vec<[u8; 8]>,
    }

    fn sync_bridge_http_exchange(port: u16, request: &str) -> (u16, Vec<u8>) {
        use std::io::{Read, Write};
        let mut stream =
            std::net::TcpStream::connect(("127.0.0.1", port)).expect("connect bridge");
        stream
            .write_all(request.as_bytes())
            .expect("write bridge request");
        let _ = stream.shutdown(std::net::Shutdown::Write);
        let mut resp = Vec::new();
        stream.read_to_end(&mut resp).expect("read bridge response");
        let header_end = resp
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("HTTP header separator");
        let head = std::str::from_utf8(&resp[..header_end]).expect("utf8 headers");
        let status = head
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(0);
        (status, resp[header_end + 4..].to_vec())
    }

    fn spawn_mock_substack_extension(handoff_url: String, capture: Arc<Mutex<MockSubstackCapture>>) {
        std::thread::spawn(move || {
            let frag = handoff_url
                .split_once("#folio_job=")
                .expect("handoff URL must carry #folio_job=")
                .1;
            let (port_str, token) = frag.split_once(':').expect("port:token fragment");
            let port: u16 = port_str.parse().expect("valid bridge port");

            let get_job = format!(
                "GET /v1/job HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: moz-extension://folio-e2e-test\r\nX-Folio-Bridge-Token: {token}\r\nConnection: close\r\n\r\n"
            );
            let (status, body) = sync_bridge_http_exchange(port, &get_job);
            assert_eq!(status, 200, "GET /v1/job must succeed");
            let job: Value = serde_json::from_slice(&body).expect("valid job JSON");

            let mut headers = Vec::new();
            if let Some(images) = job.get("images").and_then(Value::as_array) {
                for img in images {
                    let id = img
                        .get("placeholder_id")
                        .and_then(Value::as_str)
                        .expect("placeholder_id");
                    let get_img = format!(
                        "GET /v1/image/{id} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: moz-extension://folio-e2e-test\r\nX-Folio-Bridge-Token: {token}\r\nConnection: close\r\n\r\n"
                    );
                    let (img_status, img_bytes) = sync_bridge_http_exchange(port, &get_img);
                    assert_eq!(img_status, 200, "GET /v1/image/{id} must succeed");
                    assert!(img_bytes.len() >= 8);
                    let mut magic = [0u8; 8];
                    magic.copy_from_slice(&img_bytes[..8]);
                    headers.push(magic);
                }
            }

            let draft_id = job
                .get("existing_draft_id")
                .and_then(Value::as_str)
                .unwrap_or("123456")
                .to_owned();
            let pub_url = job
                .get("publication_url")
                .and_then(Value::as_str)
                .expect("publication_url");
            let result_body = serde_json::to_string(&json!({
                "ok": true,
                "draft_id": draft_id,
                "draft_url": format!("{pub_url}/publish/post/{draft_id}"),
            }))
            .expect("serialize result");
            let post_res = format!(
                "POST /v1/result HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: moz-extension://folio-e2e-test\r\nX-Folio-Bridge-Token: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                result_body.len(),
                result_body
            );
            let (res_status, _) = sync_bridge_http_exchange(port, &post_res);
            assert_eq!(res_status, 200, "POST /v1/result must succeed");

            let mut guard = capture.lock().expect("capture lock");
            guard.handoff_urls.push(handoff_url);
            guard.jobs.push(job);
            guard.fetched_image_headers.extend(headers);
        });
    }

    fn connect_substack_via_actions(app: &mut FolioApp) -> PathBuf {
        let _ = app.update(Message::Integrations(
            IntegrationsAction::OpenSubstackConnectForm,
        ));
        let _ = app.update(Message::Integrations(
            IntegrationsAction::SubstackUrlChanged("alexis.substack.com".into()),
        ));
        let _ = app.update(Message::Integrations(
            IntegrationsAction::SubstackNameChanged("Alexis Notes".into()),
        ));
        let _ = app.update(Message::Integrations(
            IntegrationsAction::AddSubstackPublication,
        ));
        assert!(app.is_substack_publish_available());
        let cfg_path = app
            .substack_config_path()
            .expect("isolated substack_config.json path")
            .to_path_buf();
        assert!(cfg_path.exists(), "substack_config.json must be written");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&cfg_path)
                .expect("stat substack_config.json")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
        cfg_path
    }

    #[test]
    fn e2e_unified_publish_sends_to_mock_atproto_pds_and_mock_substack_bridge_in_one_click() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        rt.block_on(async {
            let (base_url, state, server_task) = spawn_mock_pds().await;
            state.lock().expect("lock").fail_custom_pub = false;
            let tmp = TempDir::new().expect("tempdir");
            let settings_path = tmp.path().join("settings.json");
            let essay_path = tmp.path().join("unified-essay.md");
            let long_tex = (0..55)
                .map(|i| format!("x_{i} = a_{i} + b_{i}"))
                .collect::<Vec<_>>()
                .join(" + ");
            fs::write(
                &essay_path,
                format!(
                    "# Unified Essay\n\nEnergy $E = mc^2$ with note[^1].\n\n| Col A | Col B |\n| --- | --- |\n| **Bold** and \\*lit\\* | `code` |\n\n$$\n\\int_0^1 x^2\\,dx = \\frac{{1}}{{3}}\n$$\n\n$$\n{long_tex}\n$$\n\n[^1]: Footnote body.\n"
                ),
            )
            .expect("write unified essay");
            let client_cfg = mock_loopback_atproto_cfg(base_url);
            let mut app = boot_test_app(settings_path.clone(), vec![essay_path.clone()]);
            app.set_atproto_client_config_for_tests(Some(client_cfg.clone()));

            let (_, pub_leaflet, pub_custom) = run_signin_and_scan(&mut app).await;
            let sub_cfg_path = connect_substack_via_actions(&mut app);
            let sub_target_id = "substack:https://alexis.substack.com".to_owned();

            let _ = app.update(Message::CloseSettings);
            let _ = app.update(Message::Integrations(IntegrationsAction::OpenPublishDialog));
            let dlg = app.publish_dialog_snapshot().expect("unified dialog open");
            assert_eq!(dlg.title, "Unified Essay");
            assert!(dlg.checked_uris.contains(&pub_leaflet));
            assert!(dlg.checked_uris.contains(&sub_target_id));
            assert!(
                dlg.substack_notice
                    .as_deref()
                    .is_some_and(|n| n.contains("table") && n.contains("inline")),
                "pre-publish notice must report table image + inline math: {:?}",
                dlg.substack_notice
            );
            {
                let mut sim = Simulator::with_size(
                    iced::Settings::default(),
                    Size::new(1280.0, 800.0),
                    app.view(),
                );
                assert!(sim.find(selector::id(PUBLISH_SUBSTACK_NOTICE_ID)).is_ok());
            }

            // Uncheck pub_custom so we publish simultaneously to Leaflet + Substack.
            let _ = app.update(Message::Integrations(
                IntegrationsAction::TogglePublishPublication {
                    uri: pub_custom,
                    checked: false,
                },
            ));

            let capture = Arc::new(Mutex::new(MockSubstackCapture {
                handoff_urls: Vec::new(),
                jobs: Vec::new(),
                fetched_image_headers: Vec::new(),
            }));
            let cap1 = Arc::clone(&capture);
            app.drive_publish_submit_with_browser_hook_async(move |url| {
                spawn_mock_substack_extension(url, Arc::clone(&cap1));
            })
            .await;

            assert_publish_row_status_label(&app, "Published", None);
            assert_publish_row_status_label(&app, "Draft ready", Some("Draft updated"));
            assert!(app.active_doc_published_posts().contains_key(&pub_leaflet));
            let draft_link = app
                .active_doc_substack_drafts()
                .get("https://alexis.substack.com")
                .expect("Substack draft recorded in DocumentSidecar")
                .clone();
            assert_eq!(draft_link.draft_id, "123456");
            assert_eq!(
                draft_link.draft_url,
                "https://alexis.substack.com/publish/post/123456"
            );
            {
                let cap = capture.lock().expect("capture");
                assert_eq!(cap.jobs.len(), 1);
                assert!(
                    cap.jobs[0]
                        .get("existing_draft_id")
                        .is_none_or(Value::is_null),
                    "first Substack push must have null existing_draft_id"
                );
                let draft_body_str = cap.jobs[0]
                    .get("draft_body")
                    .and_then(Value::as_str)
                    .expect("draft_body JSON string");
                assert!(draft_body_str.contains("latex_block"));
                assert!(draft_body_str.contains("persistentExpression"));
                assert!(draft_body_str.contains("captionedImage"));
                assert!(draft_body_str.contains("footnoteAnchor"));
                assert!(draft_body_str.contains("footnote"));
                assert_eq!(
                    cap.fetched_image_headers.len(),
                    2,
                    "both Markdown table PNG and >950-char display math PNG must upload via bridge"
                );
                assert_eq!(cap.fetched_image_headers[0], *b"\x89PNG\r\n\x1a\n");
                assert_eq!(cap.fetched_image_headers[1], *b"\x89PNG\r\n\x1a\n");
            }

            // Relaunch restores substack_config.json, defaults, and sidecar; second submit updates in place.
            let mut relaunched =
                boot_test_app(settings_path.clone(), vec![essay_path.clone()]);
            relaunched.set_atproto_client_config_for_tests(Some(client_cfg));
            assert!(relaunched.is_substack_publish_available());
            assert_eq!(
                SubstackAccountConfig::load(&sub_cfg_path)
                    .expect("load substack config")
                    .expect("substack config present")
                    .publications
                    .len(),
                1
            );
            assert!(
                relaunched
                    .active_doc_substack_drafts()
                    .contains_key("https://alexis.substack.com")
            );
            assert_eq!(
                relaunched.settings.integrations.default_publish_publications,
                vec![pub_leaflet.clone(), sub_target_id.clone()]
            );

            let _ = relaunched.update(Message::Integrations(
                IntegrationsAction::OpenPublishDialog,
            ));
            let cap2 = Arc::clone(&capture);
            relaunched
                .drive_publish_submit_with_browser_hook_async(move |url| {
                    spawn_mock_substack_extension(url, Arc::clone(&cap2));
                })
                .await;
            assert_publish_row_status_label(&relaunched, "Updated", None);
            assert_publish_row_status_label(&relaunched, "Draft updated", None);
            {
                let cap = capture.lock().expect("capture");
                assert_eq!(cap.jobs.len(), 2);
                assert_eq!(
                    cap.jobs[1].get("existing_draft_id").and_then(Value::as_str),
                    Some("123456"),
                    "second Substack push must send existing_draft_id for in-place PUT update"
                );
            }
            server_task.abort();
        });
    }

    #[test]
    fn substack_lifecycle_cancel_remove_and_stale_publish_guards() {
        use folio_core::SubstackDraftLink;
        use folio_integrations::substack::{SubstackPublishOutcome, SubstackPublication};

        let tmp = TempDir::new().expect("tempdir");
        let settings_path = tmp.path().join("settings.json");
        let essay_path = tmp.path().join("lifecycle.md");
        fs::write(&essay_path, "# Lifecycle\n\nBody text.\n").expect("write essay");
        let mut app = boot_test_app(settings_path, vec![essay_path]);

        // 1. Open Substack onboarding wizard, advance to Connect, verify validation error + cancel reset
        let _ = app.update(Message::OpenSettingsTab(
            folio_ui::app::SettingsTab::Integrations,
        ));
        let _ = app.update(Message::Integrations(IntegrationsAction::OpenSubstackConnectForm));
        assert_eq!(
            app.substack_wizard_step(),
            Some(folio_ui::app::SubstackWizardStep::Overview)
        );
        let _ = app.update(Message::Integrations(
            IntegrationsAction::SetSubstackWizardStep(folio_ui::app::SubstackWizardStep::Connect),
        ));
        let _ = app.update(Message::Integrations(IntegrationsAction::SubstackUrlChanged(
            "bad url with spaces".into(),
        )));
        let _ = app.update(Message::Integrations(IntegrationsAction::SubstackNameChanged(
            "Scratch".into(),
        )));
        let _ = app.update(Message::Integrations(IntegrationsAction::AddSubstackPublication));
        {
            let mut sim = Simulator::with_size(
                iced::Settings::default(),
                Size::new(1280.0, 800.0),
                app.view(),
            );
            assert!(
                sim.find("Enter a Substack subdomain or https:// publication URL.")
                    .is_ok(),
                "invalid Substack URL must display exact clean validation message without protocol prefix"
            );
        }
        // Error stays visible until CancelSubstackConnectForm resets inputs and returns to Settings
        let _ = app.update(Message::Integrations(IntegrationsAction::CancelSubstackConnectForm));
        assert!(!app.is_substack_wizard_open());
        let _ = app.update(Message::Integrations(
            IntegrationsAction::OpenSubstackWizardAt(folio_ui::app::SubstackWizardStep::Connect),
        ));
        {
            let mut sim = Simulator::with_size(
                iced::Settings::default(),
                Size::new(1280.0, 800.0),
                app.view(),
            );
            assert!(
                sim.find("Scratch").is_err(),
                "CancelSubstackConnectForm must clear previously typed name input"
            );
            assert!(
                sim.find("bad url with spaces").is_err(),
                "CancelSubstackConnectForm must clear previously typed URL input"
            );
            assert!(
                sim.find("Enter a Substack subdomain or https:// publication URL.")
                    .is_err(),
                "CancelSubstackConnectForm must clear previous error banner"
            );
        }
        // Global Escape closes the Substack wizard cleanly.
        let _ = app.update(Message::DismissOverlay);
        assert!(!app.is_substack_wizard_open());
        let _ = app.update(Message::OpenSettingsTab(
            folio_ui::app::SettingsTab::Integrations,
        ));

        let p1 = SubstackPublication::from_url("first.substack.com", Some("First")).expect("p1");
        let p2 = SubstackPublication::from_url("second.substack.com", Some("Second")).expect("p2");
        app.set_substack_config_for_tests(SubstackAccountConfig {
            publications: vec![p1.clone(), p2.clone()],
        });

        // Verify stable settings-substack-remove-0 and settings-substack-remove-1 widget IDs exist
        {
            let mut sim = Simulator::with_size(
                iced::Settings::default(),
                Size::new(1280.0, 800.0),
                app.view(),
            );
            assert!(
                sim.find(selector::id("settings-substack-remove-0")).is_ok(),
                "expected stable widget ID settings-substack-remove-0"
            );
            assert!(
                sim.find(selector::id("settings-substack-remove-1")).is_ok(),
                "expected stable widget ID settings-substack-remove-1"
            );
        }

        // 2. Removing one publication while Publish is open reconciles checked_uris cleanly
        let _ = app.update(Message::CloseSettings);
        let _ = app.update(Message::Integrations(IntegrationsAction::OpenPublishDialog));
        let dlg_before = app.publish_dialog_snapshot().expect("publish open");
        assert!(dlg_before.checked_uris.contains(&p1.id));
        assert!(dlg_before.checked_uris.contains(&p2.id));
        let doc_id = dlg_before.doc_id;

        let _ = app.update(Message::Integrations(
            IntegrationsAction::RemoveSubstackPublication(p1.id.clone()),
        ));
        let dlg_after = app
            .publish_dialog_snapshot()
            .expect("publish stays open when second publication remains");
        assert!(
            !dlg_after.checked_uris.contains(&p1.id),
            "removed Substack publication ID must be pruned from open Publish dialog checked_uris"
        );
        assert!(dlg_after.checked_uris.contains(&p2.id));

        // 3. Disconnecting Substack bumps publish_seq so a stale PublishFinished cannot write to sidecar
        let _ = app.update(Message::Integrations(IntegrationsAction::DisconnectSubstack));
        assert!(!app.is_publish_dialog_open());
        let _ = app.update(Message::Integrations(IntegrationsAction::PublishFinished {
            seq: 0,
            doc_id,
            updated_credentials: None,
            results: Vec::new(),
            substack_results: vec![SubstackPublishOutcome {
                target_id: p2.id.clone(),
                publication_url: p2.url.clone(),
                publication_name: p2.name.clone(),
                outcome: Ok(SubstackDraftLink {
                    publication_url: p2.url.clone(),
                    draft_id: "stale-99".to_owned(),
                    draft_url: "https://second.substack.com/publish/post/stale-99".to_owned(),
                    post_url: None,
                    created_at: "2026-12-13T00:00:00Z".to_owned(),
                    updated_at: "2026-12-13T00:00:00Z".to_owned(),
                }),
            }],
        }));
        assert!(
            app.active_doc_substack_drafts().is_empty(),
            "DisconnectSubstack must invalidate stale publish_seq so late completions never mutate sidecar"
        );

        // 4. Stale SubstackDetectFinished after CancelSubstackConnectForm is ignored cleanly
        let _ = app.update(Message::Integrations(IntegrationsAction::SubstackDetectFinished {
            seq: 0,
            result: Ok(vec![folio_integrations::substack::DiscoveredSubstackPublication {
                name: "Stale".to_owned(),
                url: "https://stale.substack.com".to_owned(),
                substack_url: None,
            }]),
        }));
        assert!(
            app.substack_config().publications.is_empty(),
            "stale SubstackDetectFinished must not mutate publications"
        );
    }
}

#[test]
fn tiny_skia_fallback_renders_visible_document_ink_and_updates_on_typing() {
    use iced::Size;
    use iced_test::Simulator;

    let tmp = TempDir::new().expect("tempdir");
    let doc_path = tmp.path().join("t420_tiny_skia.md");
    fs::write(
        &doc_path,
        "# ThinkPad T420 Fallback\n\nRendered via Naga-compiled document.wgsl on tiny-skia.",
    )
    .expect("write doc");
    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![doc_path]);

    let count_canvas_ink = |png_path: &std::path::Path| -> (usize, Vec<u8>) {
        let img = image::open(png_path).expect("decode snapshot png").to_rgba8();
        let (w, h) = img.dimensions();
        let x0 = w / 6;
        let x1 = (w * 5) / 6;
        let y0 = h / 5;
        let y1 = (h * 4) / 5;
        let mut ink = 0usize;
        let mut region = Vec::with_capacity(((x1 - x0) * (y1 - y0) * 4) as usize);
        for y in y0..y1 {
            for x in x0..x1 {
                let px = img.get_pixel(x, y).0;
                region.extend_from_slice(&px);
                if px[0] < 130 && px[1] < 130 && px[2] < 130 {
                    ink += 1;
                }
            }
        }
        (ink, region)
    };

    let before_base = tmp.path().join("canvas_before.png");
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(960.0, 640.0),
            app.view(),
        );
        let snap = sim.snapshot(&iced::Theme::Light).expect("before snapshot");
        assert!(snap.matches_image(&before_base).expect("write before png"));
    }
    let before_png = tmp.path().join("canvas_before-tiny-skia.png");
    let (ink_before, region_before) = count_canvas_ink(&before_png);
    assert!(
        ink_before > 500,
        "tiny-skia fallback must render document text ink, got only {ink_before} dark pixels"
    );

    app.type_in_block_at(
        1,
        0,
        "Extra heading and prose words that must appear immediately on CPU strips. ",
    );

    let after_base = tmp.path().join("canvas_after.png");
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(960.0, 640.0),
            app.view(),
        );
        let snap = sim.snapshot(&iced::Theme::Light).expect("after snapshot");
        assert!(snap.matches_image(&after_base).expect("write after png"));
    }
    let after_png = tmp.path().join("canvas_after-tiny-skia.png");
    let (ink_after, region_after) = count_canvas_ink(&after_png);
    assert!(
        ink_after > ink_before,
        "typing more text must increase rendered ink pixels ({ink_after} <= {ink_before})"
    );
    assert_ne!(
        region_before, region_after,
        "tiny-skia strip cache must repaint after typing"
    );

    // Switching to Dark Ink must repaint full-pane margins (verifies `fill_quad` bounds).
    let _ = app.update(Message::SelectTheme(folio_ui::app::ThemeChoice(
        folio_ui::ThemePreference::DarkInk,
    )));
    let dark_base = tmp.path().join("canvas_dark.png");
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(960.0, 640.0),
            app.view(),
        );
        let snap = sim.snapshot(&iced::Theme::Light).expect("dark snapshot");
        assert!(snap.matches_image(&dark_base).expect("write dark png"));
    }
    let dark_img = image::open(tmp.path().join("canvas_dark-tiny-skia.png"))
        .expect("decode dark png")
        .to_rgba8();
    let margin_px = dark_img.get_pixel(30, dark_img.height() / 2).0;
    assert!(
        margin_px[0] < 60 && margin_px[1] < 60 && margin_px[2] < 65,
        "Dark Ink full-pane margin fill_quad must cover pane bounds, got {margin_px:?}"
    );
}

#[test]
fn workbench_titlebar_keeps_workbench_settings_and_new_tab_visible_with_many_tabs() {
    use iced::Size;
    use iced_test::{Simulator, selector};

    let tmp = TempDir::new().expect("tempdir");
    let mut paths = Vec::new();
    for name in [
        "essay.md",
        "chapter-two.md",
        "chapter-three.md",
        "notes.md",
        "appendix.md",
    ] {
        let p = tmp.path().join(name);
        fs::write(&p, format!("# {name}\n\nBody paragraph.\n")).expect("write doc");
        paths.push(p);
    }

    let mut app = boot_test_app(tmp.path().join("settings.json"), paths);
    let _ = app.update(Message::ToggleWorkbench);
    app.step_motion_ms(500.0);
    assert!(app.inspect_ui_state().panels.outline_open);
    assert!(app.inspect_ui_state().panels.right_panel_open);

    let pane_id = app.workspace.focused_pane;
    let new_tab_id = format!("pane-new-tab-{}", pane_id.0);
    let center_right_edge = 1280.0 - 340.0;

    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        let wb_bounds = sim
            .find(selector::id(folio_ui::app::TITLEBAR_WORKBENCH_ID))
            .expect("Workbench button must exist in titlebar")
            .bounds();
        let settings_bounds = sim
            .find(selector::id("titlebar-toggle-settings"))
            .expect("Settings button must exist in titlebar")
            .bounds();
        let plus_bounds = sim
            .find(selector::id(new_tab_id.clone()))
            .expect("'+' new-tab button must exist in titlebar")
            .bounds();

        assert!(
            wb_bounds.width >= 60.0
                && wb_bounds.x >= 324.0
                && wb_bounds.x + wb_bounds.width <= center_right_edge + 1.0,
            "Workbench button {wb_bounds:?} overflowed or collapsed past center titlebar right edge {center_right_edge}"
        );
        assert!(
            settings_bounds.width >= 20.0
                && settings_bounds.x + settings_bounds.width <= center_right_edge + 1.0,
            "Settings button {settings_bounds:?} overflowed or collapsed past center titlebar right edge {center_right_edge}"
        );
        assert!(
            plus_bounds.width >= 20.0 && plus_bounds.x + plus_bounds.width <= wb_bounds.x + 1.0,
            "'+' button {plus_bounds:?} must stay strictly visible left of Workbench {wb_bounds:?}"
        );

        let _ = sim
            .click(selector::id(folio_ui::app::TITLEBAR_WORKBENCH_ID))
            .expect("click Workbench button");
        let msgs: Vec<Message> = sim.into_messages().collect();
        assert!(
            msgs.iter().any(|m| matches!(m, Message::ToggleWorkbench)),
            "clicking visible Workbench button must emit ToggleWorkbench, got {msgs:?}"
        );
        for msg in msgs {
            let _ = app.update(msg);
        }
    }

    app.step_motion_ms(500.0);
    assert!(
        !app.inspect_ui_state().panels.outline_open
            && !app.inspect_ui_state().panels.right_panel_open,
        "clicking Workbench must close both sidebars into Focus mode"
    );

    // Close down to 2 tabs in wide Focus mode and confirm '+' sits beside the 2nd tab
    // (leaving open titlebar drag space left of Workbench rather than pinning to the far right).
    for _ in 0..3 {
        let _ = app.update(Message::CloseTab(pane_id, 2));
    }
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        let wb_bounds = sim
            .find(selector::id(folio_ui::app::TITLEBAR_WORKBENCH_ID))
            .expect("Workbench button in Focus mode")
            .bounds();
        let plus_bounds = sim
            .find(selector::id(new_tab_id))
            .expect("'+' button in Focus mode")
            .bounds();
        assert!(
            plus_bounds.x + plus_bounds.width + 120.0 < wb_bounds.x,
            "with 2 tabs in 1280 px Focus mode, '+' ({plus_bounds:?}) must sit beside the tabs, leaving open drag space before Workbench ({wb_bounds:?})"
        );
    }
}

#[test]
fn lucide_icon_rasterizer_renders_tinted_alpha_pixels_without_svg_fontdb() {
    let (w, h, rgba) = folio_ui::icons::rasterize_icon_rgba(
        folio_ui::icons::WORKBENCH_SVG,
        16.0,
        iced::Color::from_rgb8(0x2B, 0x5B, 0xA8),
    );
    assert_eq!((w, h), (32, 32), "16 px icon must rasterize at 2x HiDPI (32x32)");
    assert_eq!(rgba.len(), (w * h * 4) as usize);
    let mut tinted_pixels = 0usize;
    let mut transparent_pixels = 0usize;
    for px in rgba.as_chunks::<4>().0 {
        if px[3] == 0 {
            transparent_pixels += 1;
        } else {
            assert_eq!(
                (px[0], px[1], px[2]),
                (0x2B, 0x5B, 0xA8),
                "every visible stroke pixel must carry the exact un-premultiplied tint RGB"
            );
            tinted_pixels += 1;
        }
    }
    assert!(tinted_pixels > 40, "expected visible Lucide strokes, got {tinted_pixels}");
    assert!(transparent_pixels > 200, "expected transparent background pixels");
}

fn boot_md_app_for_audit_01(content: &str) -> (FolioApp, TempDir) {
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("draft.md");
    fs::write(&path, content).expect("write draft");
    let app = boot_test_app(dir.path().join("settings.json"), vec![path]);
    (app, dir)
}

#[test]
fn f04_focus_filter_flags_covers_entire_large_doc_and_steps_without_truncation() {
    use folio_core::{BlockData, BlockFlags, DocPos, DocumentBuffer, ScriptElementKind};
    use folio_ui::render_list::FocusFilter;
    use iced::Size;
    use iced_test::Simulator;

    let mut blocks = Vec::with_capacity(10_000);
    for _ in 0..10_000 {
        blocks.push(BlockData::script(ScriptElementKind::Action, "x"));
    }
    let dir = TempDir::new().expect("tempdir");
    let mut app = boot_test_app(dir.path().join("settings.json"), Vec::new());
    let pane_id = app.workspace.focused_pane;
    let tab_id = app.workspace.active_tab_of(pane_id).unwrap().tab_id;
    let doc_id = app.workspace.active_tab_of(pane_id).unwrap().doc_id;
    app.documents[&doc_id]
        .doc
        .edit(folio_core::EditOrigin::User, |d| {
            *d = DocumentBuffer::from_blocks(blocks);
            d.set_block_flag(100, BlockFlags::TODO, DocPos::ZERO);
            d.set_block_flag(1_000, BlockFlags::TODO, DocPos::ZERO);
            d.set_block_flag(9_500, BlockFlags::TODO, DocPos::ZERO);
            d.set_block_flag(9_600, BlockFlags::TODO, DocPos::ZERO);
        });
    app.tab_models.get_mut(&tab_id).unwrap().session.cursor = DocPos::new(5_000, 0);
    let _ = app.update(Message::SetFocusFilter(FocusFilter::Flags(BlockFlags::TODO)));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(
            sim.find("Todo (4 blocks)").is_ok(),
            "F04: FocusFilter::Flags must count all 4 flagged blocks across the entire 10,000-block doc without 8,192-block truncation"
        );
    }
    let _ = app.update(Message::StepFocusFilter(1));
    assert_eq!(app.tab_models[&tab_id].session.cursor.block, 9_500);
    let _ = app.update(Message::StepFocusFilter(1));
    assert_eq!(app.tab_models[&tab_id].session.cursor.block, 9_600);
    let _ = app.update(Message::StepFocusFilter(1));
    assert_eq!(app.tab_models[&tab_id].session.cursor.block, 100);
}

#[test]
fn f07_metadata_editors_cache_does_not_rebuild_on_motion_frame_or_body_edit() {
    use folio_core::{DocPos, DocumentMetadataField};
    use folio_ui::app::MetadataAction;

    let (mut app, _dir) = boot_md_app_for_audit_01("# Draft\n\nBody text.\n");
    let _ = app.update(Message::OpenOrInsertDocumentMetadata);
    let pane_id = app.workspace.focused_pane;
    let doc_id = app.inspect_ui_state().active_doc_id.expect("active doc");
    let block_id = app.documents[&doc_id].doc.read(|d| d.block(0).id);
    let _ = app.update(Message::Metadata(MetadataAction::FieldChanged {
        pane_id,
        block_id,
        block_idx: 0,
        field: DocumentMetadataField::Title,
        value: "My Essay".into(),
    }));
    let rebuilds_after_meta = app.metadata_editor_rebuild_count();

    // MotionFrame ticks must NOT rebuild metadata_editors.
    app.step_motion_ms(16.0);
    app.step_motion_ms(32.0);
    assert_eq!(
        app.metadata_editor_rebuild_count(),
        rebuilds_after_meta,
        "F07: MotionFrame must not rebuild MetadataEditorsCache"
    );

    // Editing a body paragraph bumps doc.version() without changing the metadata block generation;
    // MetadataEditorsCache must NOT be rebuilt or re-cloned!
    app.set_active_cursor_and_mark(DocPos::new(2, 0), None);
    app.insert_text_in_active_pane("More prose ");
    assert_eq!(
        app.metadata_editor_rebuild_count(),
        rebuilds_after_meta,
        "F07: body text edits must not rebuild MetadataEditorsCache"
    );

    // Editing the metadata block itself (or undoing it) MUST rebuild MetadataEditorsCache.
    let _ = app.update(Message::Metadata(MetadataAction::FieldChanged {
        pane_id,
        block_id,
        block_idx: 0,
        field: DocumentMetadataField::Title,
        value: "Updated Essay".into(),
    }));
    assert!(
        app.metadata_editor_rebuild_count() > rebuilds_after_meta,
        "F07: metadata mutation must still refresh MetadataEditorsCache"
    );
}

#[test]
fn f08_doc_map_skips_rebuild_when_outline_closed_ignores_inactive_spell_updated_and_shares_arcs() {
    use folio_ui::app::WorkerEvent;

    let (mut app, _dir) = boot_md_app_for_audit_01("# Title\n\nThis has a teh typo.\n");
    assert!(!app.settings.panels.outline_open);
    app.flush_background_workers_sync();
    let closed_src = app.active_doc_map_source();
    assert!(
        closed_src.secondary_matches.spans.is_empty(),
        "F08: SpellUpdated while outline_open == false must not populate doc_map secondary_matches"
    );

    // Open Outline -> doc_map now builds with spelling secondary_matches.
    let _ = app.update(Message::ToggleOutline);
    assert!(app.settings.panels.outline_open);
    let src_open = app.active_doc_map_source();
    assert!(
        !src_open.secondary_matches.spans.is_empty(),
        "opening Outline must populate spelling secondary_matches"
    );

    // SpellUpdated for an inactive doc_id must be ignored completely.
    let before_inactive = app.active_doc_map_source();
    let _ = app.update(Message::Worker(WorkerEvent::SpellUpdated {
        doc_id: 999_999,
        revision: 42,
    }));
    assert!(
        Arc::ptr_eq(&before_inactive, &app.active_doc_map_source()),
        "F08: SpellUpdated for a non-active doc_id must not rebuild doc_map"
    );

    // Refreshing doc_map with an unchanged spell_cache.revision() (DocumentMutated without
    // waking SpellWorker) must deterministically reuse the cached spelling Arc and image_aspects Arc.
    let active_doc = app.inspect_ui_state().active_doc_id.expect("active doc");
    let _ = app.update(Message::Document(
        folio_ui::doc_widget::DocumentSignal::DocumentMutated {
            pane_id: app.workspace.focused_pane.0,
            doc_id: active_doc.0,
            version: src_open.doc_version,
            word_count: 6,
            block_count: 2,
        },
    ));
    let after_refresh = app.active_doc_map_source();
    assert!(
        Arc::ptr_eq(&src_open.secondary_matches, &after_refresh.secondary_matches),
        "F08: DocumentMutated with unchanged spell_cache.revision() must reuse cached spelling DocumentMapMatches Arc"
    );
    assert!(
        Arc::ptr_eq(&src_open.image_aspects, &after_refresh.image_aspects),
        "F08: DocumentMutated must share persistent image_aspects Arc without cloning HashMap"
    );

    // Typing a character always shares image_aspects Arc, and reuses the cached spelling Arc
    // whenever SpellWorker has not concurrently published a newer revision before refresh.
    let spell_rev_before = app.services.spell_cache.revision().max(1);
    app.insert_text_in_active_pane("x");
    let after_edit = app.active_doc_map_source();
    if after_edit.secondary_matches.revision == spell_rev_before {
        assert!(
            Arc::ptr_eq(&src_open.secondary_matches, &after_edit.secondary_matches),
            "F08: keystroke with unchanged spell_cache.revision() must reuse cached spelling DocumentMapMatches Arc"
        );
    }
    assert!(
        Arc::ptr_eq(&src_open.image_aspects, &after_edit.image_aspects),
        "F08: keystroke must share persistent image_aspects Arc without cloning HashMap"
    );
}

#[test]
fn f11_doc_citations_drawer_caps_rendered_rows_for_large_bibliographies() {
    use folio_ui::app::RightDrawer;
    use iced::Size;
    use iced_test::Simulator;

    let mut md = String::from("# Thesis\n\n");
    for i in 0..250 {
        md.push_str(&format!("Point {i} [@cite{i:03}].\n\n"));
    }
    let (mut app, _dir) = boot_md_app_for_audit_01(&md);
    app.flush_background_workers_sync();
    let _ = app.update(Message::SelectRightDrawer(RightDrawer::DocumentCitations));

    let mut sim = Simulator::with_size(
        iced::Settings::default(),
        Size::new(1280.0, 800.0),
        app.view(),
    );
    assert!(
        sim.find("Showing 200 of 250 citations").is_ok(),
        "F11: Document Citations drawer must cap unbounded citation lists at 200 rendered rows"
    );
}

#[test]
fn r12_drawn_scroll_y_clamps_to_target_scroll_when_scroll_y_exceeds_max_scroll() {
    use iced::Size;
    use iced_test::Simulator;

    let (mut app, _dir) = boot_md_app_for_audit_01("Short single paragraph.\n");
    let pane_id = app.workspace.focused_pane;
    let tab_id = app.workspace.active_tab_of(pane_id).unwrap().tab_id;
    assert!(!app.settings.typewriter_scroll);

    // Simulate scroll_y temporarily exceeding max_scroll after blocks shrink/delete.
    app.tab_models.get_mut(&tab_id).unwrap().scroll_y = 9_999.0;

    // Render one frame so DocumentWidget::draw runs sync_frame_geometry_and_heights and emits FrameGeometryReady.
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1000.0, 700.0),
            app.view(),
        );
        let _ = sim.snapshot(&iced::Theme::Light);
    }
    app.flush_background_workers_sync();

    let drawn = app.tab_models[&tab_id].last_drawn_scroll_y;
    assert!(
        drawn < 1.0,
        "R-12: drawn_scroll_y must use clamped prepared.target_scroll_y (~0.0), got {drawn}"
    );
}

#[test]
fn r13_vertical_caret_preserves_viewport_x_across_indented_blocks() {
    use folio_core::{BlockData, DocPos, DocumentBuffer, Key, KeyStroke, Modifiers};

    let (mut app, _dir) = boot_md_app_for_audit_01("Placeholder\n");
    let pane_id = app.workspace.focused_pane;
    let tab_id = app.workspace.active_tab_of(pane_id).unwrap().tab_id;
    let doc_id = app.inspect_ui_state().active_doc_id.unwrap();
    let sample = "The quick brown fox jumps over the lazy dog today.";
    app.documents[&doc_id]
        .doc
        .edit(folio_core::EditOrigin::User, |d| {
            *d = DocumentBuffer::from_blocks(vec![
                BlockData::text(sample),
                BlockData::BulletItem { text: sample.into() },
                BlockData::Quote { text: sample.into() },
                BlockData::text(sample),
            ]);
        });
    app.tab_models.get_mut(&tab_id).unwrap().last_viewport_width = 1000.0;
    app.set_active_cursor_and_mark(DocPos::new(0, 20), None);

    let send_down = |app: &mut FolioApp| {
        let _ = app.update(Message::Document(folio_ui::DocumentSignal::KeyStroke {
            pane_id: pane_id.0,
            stroke: KeyStroke::new(Key::ArrowDown, Modifiers::NONE),
            external_clipboard: None,
        }));
    };

    // Move down: Text (indent 0) -> BulletItem (indent +22 px). Keeping viewport X must land at an earlier byte offset.
    send_down(&mut app);
    let bullet_pos = app.tab_models[&tab_id].session.cursor;
    assert_eq!(bullet_pos.block, 1);
    assert!(
        bullet_pos.offset < 20,
        "R-13: crossing from Text (offset 20) into +22px indented BulletItem must land left of offset 20 to preserve viewport X, got {}",
        bullet_pos.offset
    );

    // Move down: BulletItem (+22 px) -> Quote (+36 px symmetric indent, italic). Offset stays <= BulletItem offset.
    send_down(&mut app);
    let quote_pos = app.tab_models[&tab_id].session.cursor;
    assert_eq!(quote_pos.block, 2);
    assert!(
        quote_pos.offset <= bullet_pos.offset,
        "R-13: Quote (+36px indent) offset ({}) must be <= BulletItem (+22px) offset ({})",
        quote_pos.offset,
        bullet_pos.offset
    );

    // Move down: Quote -> Text (indent 0). Sticky viewport X returns caret to original column ~20.
    send_down(&mut app);
    let back_text_pos = app.tab_models[&tab_id].session.cursor;
    assert_eq!(back_text_pos.block, 3);
    assert!(
        back_text_pos.offset.abs_diff(20) <= 1,
        "R-13: returning to unindented Text must restore original column ~20, got {}",
        back_text_pos.offset
    );
}

#[test]
fn r13_dual_dialogue_drop_target_groups_pair_and_uses_taller_column_bottom() {
    use folio_core::{
        BlockData, BlockType, DocumentBuffer, DocumentIndexHub, KeymapMode, ScriptElementKind,
        SharedDocument,
    };
    use folio_ui::{LiveTabModel, VisibleBlockRect};

    let buf = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::Action, "Opening beat."),
        BlockData::script(ScriptElementKind::Character, "ALICE"),
        BlockData::script(ScriptElementKind::Dialogue, "Long left column speech."),
        BlockData::script_dual_character("BOB"),
        BlockData::script(ScriptElementKind::Dialogue, "Short."),
        BlockData::script(ScriptElementKind::Action, "Closing beat."),
    ]);
    let shared = SharedDocument::new(1, buf, DocumentIndexHub::new());
    let mut tab = LiveTabModel::new(1, shared, KeymapMode::default());
    let mk = |idx: usize, bt: BlockType, x: f32, y: f32, w: f32, h: f32| VisibleBlockRect {
        block_idx: idx,
        block_type: bt,
        x,
        y,
        width: w,
        height: h,
        content_indent_x: 0.0,
        content_top_pad_y: 0.0,
        grip_y: y,
    };
    // Left column (1, 2): y = 60..220 (taller). Right column (3, 4): y = 60..140 (shorter).
    tab.visible_blocks = Arc::from(vec![
        mk(0, BlockType::Action, 100.0, 20.0, 600.0, 40.0),
        mk(1, BlockType::Character, 100.0, 60.0, 280.0, 30.0),
        mk(2, BlockType::Dialogue, 100.0, 90.0, 280.0, 130.0),
        mk(3, BlockType::Character, 420.0, 60.0, 280.0, 30.0),
        mk(4, BlockType::Dialogue, 420.0, 90.0, 280.0, 50.0),
        mk(5, BlockType::Action, 100.0, 220.0, 600.0, 40.0),
    ]);

    // Upper half of Dual Dialogue pair (mid = (60 + 220)/2 = 140): snaps above pair (idx 1, y 58).
    let (idx_top, y_top) = tab.compute_block_drop_target(100.0, 6);
    assert_eq!(idx_top, 1, "R-13: upper half of Dual Dialogue pair must snap above pair, not inside");
    assert!((y_top - 58.0).abs() < 0.01);

    // Lower half of pair (local_y = 180, past shorter right col bottom 140 but inside left col 220):
    // must snap below the whole pair (idx 5, y 218), never into block 2/3/4.
    let (idx_bot, y_bot) = tab.compute_block_drop_target(180.0, 6);
    assert_eq!(idx_bot, 5, "R-13: lower half of Dual Dialogue pair must snap after pair (idx 5)");
    assert!((y_bot - 218.0).abs() < 0.01);

    // When the Dual Dialogue pair is last in visible_blocks, bottom indicator must use the taller left column (220 - 6 = 214), not right column (140 - 6 = 134).
    tab.visible_blocks = Arc::from(tab.visible_blocks[..5].to_vec());
    let (idx_end, y_end) = tab.compute_block_drop_target(180.0, 5);
    assert_eq!(idx_end, 5);
    assert!(
        (y_end - 214.0).abs() < 0.01,
        "R-13: drop below trailing Dual Dialogue pair must use taller column bottom 214.0, got {y_end}"
    );
}

#[test]
fn r13_repeated_shift_clicks_preserve_original_block_selection_anchor() {
    use folio_core::{BlockType, DocPos};
    use folio_ui::{DocumentSignal, VisibleBlockRect};
    use iced::keyboard;

    let (mut app, _dir) = boot_md_app_for_audit_01(
        "Block zero.\n\nBlock one.\n\nBlock two.\n\nBlock three.\n\nBlock four.\n\nBlock five.\n",
    );
    let pane_id = app.workspace.focused_pane;
    let tab_id = app.workspace.active_tab_of(pane_id).unwrap().tab_id;
    let rects: Vec<VisibleBlockRect> = (0..6)
        .map(|i| VisibleBlockRect {
            block_idx: i,
            block_type: BlockType::Text,
            x: 100.0,
            y: 20.0 + i as f32 * 50.0,
            width: 600.0,
            height: 40.0,
            content_indent_x: 0.0,
            content_top_pad_y: 0.0,
            grip_y: 20.0 + i as f32 * 50.0,
        })
        .collect();
    app.tab_models.get_mut(&tab_id).unwrap().visible_blocks = Arc::from(rects);
    app.set_active_cursor_and_mark(DocPos::new(1, 0), None);

    // Hold Shift.
    let _ = app.update(Message::Document(DocumentSignal::ModifiersChanged {
        pane_id: pane_id.0,
        modifiers: keyboard::Modifiers::SHIFT,
    }));

    // Shift+clicking mid-way through block 3 leaves block 3 partially selected -> stays inline.
    let _ = app.update(Message::Document(DocumentSignal::LeftPressed {
        pane_id: pane_id.0,
        local_x: 130.0,
        local_y: 20.0 + 3.0 * 50.0 + 10.0,
        viewport_width: 1000.0,
    }));
    let _ = app.update(Message::Document(DocumentSignal::LeftReleased { pane_id: pane_id.0 }));
    assert!(
        app.tab_models[&tab_id].selected_blocks.is_empty(),
        "Shift+click ending mid-block must stay inline text selection"
    );

    // 1st full-coverage Shift+click at end of block 3 -> selects {1, 2, 3}.
    let _ = app.update(Message::Document(DocumentSignal::LeftPressed {
        pane_id: pane_id.0,
        local_x: 500.0,
        local_y: 20.0 + 3.0 * 50.0 + 10.0,
        viewport_width: 1000.0,
    }));
    let _ = app.update(Message::Document(DocumentSignal::LeftReleased { pane_id: pane_id.0 }));
    assert_eq!(
        app.tab_models[&tab_id].selected_blocks.iter().copied().collect::<Vec<_>>(),
        vec![1, 2, 3]
    );

    // 2nd Shift+click at end of block 5 -> must keep original anchor (block 1) and select {1, 2, 3, 4, 5}.
    let _ = app.update(Message::Document(DocumentSignal::LeftPressed {
        pane_id: pane_id.0,
        local_x: 500.0,
        local_y: 20.0 + 5.0 * 50.0 + 10.0,
        viewport_width: 1000.0,
    }));
    let _ = app.update(Message::Document(DocumentSignal::LeftReleased { pane_id: pane_id.0 }));
    assert_eq!(
        app.tab_models[&tab_id].selected_blocks.iter().copied().collect::<Vec<_>>(),
        vec![1, 2, 3, 4, 5],
        "R-13: second Shift+click must preserve original anchor block 1 instead of re-anchoring on block 3"
    );

    // 3rd Shift+click above anchor at start of block 0 -> must select {0, 1}.
    let _ = app.update(Message::Document(DocumentSignal::LeftPressed {
        pane_id: pane_id.0,
        local_x: 100.0,
        local_y: 20.0 + 10.0,
        viewport_width: 1000.0,
    }));
    let _ = app.update(Message::Document(DocumentSignal::LeftReleased { pane_id: pane_id.0 }));
    assert_eq!(
        app.tab_models[&tab_id].selected_blocks.iter().copied().collect::<Vec<_>>(),
        vec![0, 1],
        "R-13: third Shift+click above anchor must select 0..=1 around original anchor block 1"
    );

    // Release Shift and plain-click start of block 4 -> clears block selection anchor.
    let _ = app.update(Message::Document(DocumentSignal::ModifiersChanged {
        pane_id: pane_id.0,
        modifiers: keyboard::Modifiers::empty(),
    }));
    let _ = app.update(Message::Document(DocumentSignal::LeftPressed {
        pane_id: pane_id.0,
        local_x: 100.0,
        local_y: 20.0 + 4.0 * 50.0 + 10.0,
        viewport_width: 1000.0,
    }));
    let _ = app.update(Message::Document(DocumentSignal::LeftReleased { pane_id: pane_id.0 }));
    assert!(app.tab_models[&tab_id].selected_blocks.is_empty());

    // Shift+click end of block 5 now anchors on block 4 -> {4, 5}.
    let _ = app.update(Message::Document(DocumentSignal::ModifiersChanged {
        pane_id: pane_id.0,
        modifiers: keyboard::Modifiers::SHIFT,
    }));
    let _ = app.update(Message::Document(DocumentSignal::LeftPressed {
        pane_id: pane_id.0,
        local_x: 500.0,
        local_y: 20.0 + 5.0 * 50.0 + 10.0,
        viewport_width: 1000.0,
    }));
    let _ = app.update(Message::Document(DocumentSignal::LeftReleased { pane_id: pane_id.0 }));
    assert_eq!(
        app.tab_models[&tab_id].selected_blocks.iter().copied().collect::<Vec<_>>(),
        vec![4, 5]
    );
}

#[test]
fn r15_unclamped_pin_clips_pointer_clicks_outside_pane_bounds() {
    use folio_ui::UnclampedPin;
    use iced::widget::{button, column, container, space, text};
    use iced::{Element, Length, Point, Size};
    use iced_test::Simulator;

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum PinMsg {
        Clicked,
    }

    // Pane starts at y = 100..200; pinned child sits at y = -30..+30 relative to pane (window y = 70..130).
    let make_view = || -> Element<'static, PinMsg> {
        let pinned_btn = UnclampedPin::new(
            button(text("Overlay"))
                .width(Length::Fill)
                .height(Length::Fill)
                .on_press(PinMsg::Clicked),
            10.0,
            -30.0,
            180.0,
            60.0,
        );
        column![
            container(space::vertical())
                .width(Length::Fill)
                .height(Length::Fixed(100.0)),
            container(pinned_btn)
                .width(Length::Fixed(200.0))
                .height(Length::Fixed(100.0)),
        ]
        .into()
    };

    // Click at (50, 85) is inside child button layout [70..130] but ABOVE the pane clip [100..200].
    let mut sim_out = Simulator::with_size(
        iced::Settings::default(),
        Size::new(300.0, 300.0),
        make_view(),
    );
    sim_out.point_at(Point::new(50.0, 85.0));
    let _ = sim_out.simulate([
        iced::Event::Mouse(iced::mouse::Event::ButtonPressed(iced::mouse::Button::Left)),
        iced::Event::Mouse(iced::mouse::Event::ButtonReleased(iced::mouse::Button::Left)),
    ]);
    assert!(
        sim_out.into_messages().collect::<Vec<_>>().is_empty(),
        "R-15: UnclampedPin must clip pointer events outside pane bounds"
    );

    // Click at (50, 115) is inside BOTH child button [70..130] and pane clip [100..200].
    let mut sim_in = Simulator::with_size(
        iced::Settings::default(),
        Size::new(300.0, 300.0),
        make_view(),
    );
    sim_in.point_at(Point::new(50.0, 115.0));
    let _ = sim_in.simulate([
        iced::Event::Mouse(iced::mouse::Event::ButtonPressed(iced::mouse::Button::Left)),
        iced::Event::Mouse(iced::mouse::Event::ButtonReleased(iced::mouse::Button::Left)),
    ]);
    assert_eq!(
        sim_in.into_messages().collect::<Vec<_>>(),
        vec![PinMsg::Clicked],
        "R-15: UnclampedPin must deliver clicks inside the clipped visible portion"
    );
}

#[test]
fn f14_tab_switch_cancels_transient_document_motion_on_live_clock() {
    let tmp = TempDir::new().expect("tempdir");
    let mut long_md = String::from("# Doc A\n\n");
    for i in 0..40 {
        long_md.push_str(&format!("Paragraph {i} with enough text to scroll.\n\n"));
    }
    let a = tmp.path().join("a.md");
    let b = tmp.path().join("b.md");
    fs::write(&a, &long_md).expect("write a");
    fs::write(&b, "# Doc B\n\nShort second document.\n").expect("write b");

    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![a, b]);
    let p0 = app.workspace.focused_pane;
    let _ = app.update(Message::SelectTab(p0, 0));
    app.set_motion_instant_mode(false);

    // Jump to block 30 in Doc A -> starts LandingPulse and ScrollGlide on the live clock.
    let _ = app.update(Message::JumpToBlock(30));
    assert!(
        app.motion_clock().active_landing_pulse().is_some(),
        "JumpToBlock must trigger LandingPulse on live clock"
    );
    assert!(
        app.motion_clock().active_scroll_glide().is_some(),
        "JumpToBlock must trigger ScrollGlide on live clock"
    );

    // Switching tabs must cancel all transient document animations immediately.
    let _ = app.update(Message::SelectTab(p0, 1));
    assert!(
        app.motion_clock().active_landing_pulse().is_none(),
        "F14: switching tabs must cancel LandingPulse"
    );
    assert!(
        app.motion_clock().active_scroll_glide().is_none(),
        "F14: switching tabs must cancel ScrollGlide"
    );
    assert!(app.motion_clock().active_caret_glide().is_none());
    assert!(app.motion_clock().active_focus_lamp().is_none());
    app.motion_clock().check_invariants();
}

#[test]
fn f16_step_measure_refreshes_doc_map_when_outline_is_open() {
    let (mut app, _dir) = boot_md_app_for_audit_01("# Chapter 1\n\nSome prose text.\n");
    let _ = app.update(Message::ToggleOutline);
    assert!(app.settings.panels.outline_open);
    let before = app.active_doc_map_source();

    let _ = app.update(Message::StepMeasure(40.0));
    let after = app.active_doc_map_source();
    assert!(
        !Arc::ptr_eq(&before, &after),
        "F16: StepMeasure must route through apply_typography_change and refresh active doc_map"
    );
}

#[test]
fn f16_disabling_one_publish_provider_keeps_publish_modal_open_when_other_enabled() {
    use folio_integrations::atproto::{
        AtprotoAccountSession, AtprotoCredentials, LegacySessionCredentials, PathPattern,
        PublicationFormat, ScannedPublication,
    };
    use folio_integrations::substack::{SubstackAccountConfig, SubstackPublication};
    use folio_ui::app::IntegrationsAction;

    let (mut app, _dir) = boot_md_app_for_audit_01("# Essay\n\nReady to publish.\n");
    app.set_atproto_session_for_tests(Some(AtprotoAccountSession {
        did: "did:plc:dual".into(),
        handle: "dual.bsky.social".into(),
        pds_url: "https://pds.example".into(),
        credentials: AtprotoCredentials::Legacy(LegacySessionCredentials {
            access_jwt: "acc".into(),
            refresh_jwt: "ref".into(),
        }),
        publications: vec![ScannedPublication {
            at_uri: "at://did:plc:dual/site.standard.publication/main".into(),
            rkey: "main".into(),
            name: "Main Journal".into(),
            url: "https://dual.leaflet.pub".into(),
            description: None,
            detected_format: PublicationFormat::Leaflet,
            format_inferred_by_fallback: false,
            path_pattern: PathPattern::RkeyOnly,
            icon_bytes: None,
            format_override: None,
        }],
    }));
    let sub_pub = SubstackPublication::from_url("dual.substack.com", Some("Dual")).expect("pub");
    app.set_substack_config_for_tests(SubstackAccountConfig {
        publications: vec![sub_pub],
    });
    assert!(app.is_atproto_publish_available());
    assert!(app.is_substack_publish_available());

    let _ = app.update(Message::Integrations(IntegrationsAction::OpenPublishDialog));
    assert!(app.is_publish_dialog_open());

    // Disabling ATProto while Substack is still enabled must keep the Publish modal open.
    let _ = app.update(Message::Integrations(
        IntegrationsAction::SetAtprotoPublishingEnabled(false),
    ));
    assert!(
        app.is_publish_dialog_open(),
        "F16: disabling ATProto while Substack is still available must NOT close Publish modal"
    );

    // Re-enable ATProto, then disable Substack -> Publish modal must still stay open.
    let _ = app.update(Message::Integrations(
        IntegrationsAction::SetAtprotoPublishingEnabled(true),
    ));
    let _ = app.update(Message::Integrations(
        IntegrationsAction::SetSubstackPublishingEnabled(false),
    ));
    assert!(
        app.is_publish_dialog_open(),
        "F16: disabling Substack while ATProto is still available must NOT close Publish modal"
    );

    // Disabling the last remaining provider must close the Publish modal.
    let _ = app.update(Message::Integrations(
        IntegrationsAction::SetAtprotoPublishingEnabled(false),
    ));
    assert!(
        !app.is_publish_dialog_open(),
        "F16: disabling the final enabled publish provider must close Publish modal"
    );
    app.check_internal_invariants();
}

#[test]
fn f17_startup_skips_eager_favicon_load_and_loads_lazily_when_library_surfaces_domains() {
    use folio_cite::{CitationStore, RawFirefoxBookmark};
    use folio_ui::app::RightDrawer;

    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("citations.db");
    {
        let mut store = CitationStore::open(&db_path).expect("open sqlite");
        store
            .upsert_firefox_bookmarks(&[
                RawFirefoxBookmark {
                    title: "Alpha Essay".into(),
                    url: "https://alpha.example/post".into(),
                    folder: "Reading".into(),
                    tags: vec![],
                    date_added_secs: 1_700_000_000,
                },
                RawFirefoxBookmark {
                    title: "Beta Essay".into(),
                    url: "https://beta.example/post".into(),
                    folder: "Reading".into(),
                    tags: vec![],
                    date_added_secs: 1_700_000_010,
                },
            ])
            .expect("upsert bookmarks");
        store
            .upsert_domain_favicons(&[
                ("alpha.example".into(), vec![1u8, 2, 3, 4]),
                ("beta.example".into(), vec![5u8, 6, 7, 8]),
                ("unused.example".into(), vec![9u8, 10, 11, 12]),
            ])
            .expect("upsert favicons");
    }

    let doc_path = dir.path().join("draft.md");
    fs::write(&doc_path, "# Draft\n\nProse.").expect("write draft");
    let (mut app, _boot_task) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict: shared_spell_dict(),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![doc_path],
        settings_path: Some(dir.path().join("settings.json")),
        citations_db_path: Some(db_path),
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });

    // At startup with Library drawer closed, zero favicons should be eagerly loaded from SQLite.
    assert!(
        !app.has_favicon_handle("alpha.example")
            && !app.has_favicon_handle("beta.example")
            && !app.has_favicon_handle("unused.example"),
        "F17: startup must not eagerly call load_all_favicons() while Library drawer is closed"
    );

    // Drain startup CitationWorker + store_writer so SQLite mutex is uncontended before opening Library.
    app.flush_background_workers_sync();
    app.flush_store_writer_sync();

    // Opening Library drawer surfaces alpha.example & beta.example -> lazy SQLite load populates ONLY those.
    let _ = app.update(Message::SelectRightDrawer(RightDrawer::AllBookmarks));
    assert!(
        app.has_favicon_handle("alpha.example"),
        "F17: opening Library drawer must lazily load cached favicon for surfaced alpha.example"
    );
    assert!(
        app.has_favicon_handle("beta.example"),
        "F17: opening Library drawer must lazily load cached favicon for surfaced beta.example"
    );
    assert!(
        !app.has_favicon_handle("unused.example"),
        "F17: non-surfaced domain unused.example must stay unloaded"
    );
}

#[test]
fn r16_cached_entity_focus_matcher_reuses_arc_and_invalidates_on_metadata_edit() {
    use folio_core::{EntityCategory, EntityEntry};

    let (mut app, _dir) = boot_md_app_for_audit_01("Mara enters.\n\nCaptain walks in.\n");
    let _ = app.update(Message::OpenOrInsertDocumentMetadata);
    let doc_id = app.inspect_ui_state().active_doc_id.unwrap();
    let snap1 = app.documents[&doc_id].doc.snapshot();

    let m1 = app
        .services
        .cached_entity_focus_matcher(doc_id.0, &snap1, "Mara");
    let m2 = app
        .services
        .cached_entity_focus_matcher(doc_id.0, &snap1, "Mara");
    assert!(
        Arc::ptr_eq(&m1, &m2),
        "R-16: repeated frames with unchanged metadata must reuse cached EntityFocusMatcher Arc"
    );

    // Edit metadata to add alias "Captain" for "Mara" -> metadata block generation bumps -> matcher rebuilds.
    app.documents[&doc_id]
        .doc
        .edit(folio_core::EditOrigin::User, |d| {
            let mut meta = match &d.block(0).data {
                folio_core::BlockData::DocumentMetadata(m) => (**m).clone(),
                _ => panic!("expected metadata at block 0"),
            };
            meta.entities.push(EntityEntry {
                canonical_name: "Mara".into(),
                category: EntityCategory::Character,
                aliases: vec!["Captain".into()],
                case_sensitive: false,
            });
            let _ = d.update_document_metadata(0, meta, folio_core::DocPos::ZERO);
        });
    let snap2 = app.documents[&doc_id].doc.snapshot();
    let m3 = app
        .services
        .cached_entity_focus_matcher(doc_id.0, &snap2, "Mara");
    assert!(
        !Arc::ptr_eq(&m1, &m3),
        "R-16: metadata edit must invalidate cached EntityFocusMatcher"
    );
    assert!(
        m3.matches_block(&snap2, 2),
        "rebuilt EntityFocusMatcher must match new alias 'Captain'"
    );
}

#[test]
fn f18_view_base_shell_keeps_fixed_three_slot_main_row_across_sidebar_toggles() {
    use iced::advanced::widget::Tree;

    let (mut app, _dir) = boot_md_app_for_audit_01("# Doc\n\nHello world.\n");

    // GlobalShortcutLayer (delegates to Stack) -> Container(root_col, delegates to Column) -> main_row
    let main_row_shape = |app: &FolioApp| -> (usize, usize) {
        let elem = app.view();
        let tree = Tree::new(&elem);
        let root_col = &tree.children[0];
        let main_row = &root_col.children[0];
        // `center_col` is always at index 1 and owns 2 children: [titlebar, workspace-root].
        let center_col_kids = main_row
            .children
            .get(1)
            .map_or(0, |center| center.children.len());
        (main_row.children.len(), center_col_kids)
    };

    assert!(!app.settings.panels.outline_open);
    assert!(!app.settings.panels.right_panel_open);
    assert_eq!(
        main_row_shape(&app),
        (3, 2),
        "F18: main_row must keep 3 fixed slots with center_col at index 1 when both sidebars closed"
    );

    let _ = app.update(Message::ToggleOutline);
    assert_eq!(
        main_row_shape(&app),
        (3, 2),
        "F18: main_row must keep 3 fixed slots with center_col at index 1 when left sidebar opens"
    );

    let _ = app.update(Message::ToggleRightPanel);
    assert_eq!(
        main_row_shape(&app),
        (3, 2),
        "F18: main_row must keep 3 fixed slots with center_col at index 1 when both sidebars open"
    );

    let _ = app.update(Message::ToggleOutline);
    assert_eq!(
        main_row_shape(&app),
        (3, 2),
        "F18: main_row must keep 3 fixed slots with center_col at index 1 when only right sidebar open"
    );
}

#[test]
fn save_as_clears_self_transclusion_and_resolves_previous_file_from_disk() {
    let dir = TempDir::new().expect("tempdir");
    let beta_path = dir.path().join("beta.md");
    let saved_path = dir.path().join("saved-0.md");
    std::fs::write(&beta_path, "# Second Study\n\nOriginal beta body.").expect("write beta");

    let (mut app, _task) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict: Arc::new(folio_spell::SpellDictionary::empty()),
        personal_dict: folio_spell::PersonalDictionary::load_from_path(
            &dir.path().join("personal_dict.txt"),
        ),
        cli_paths: vec![beta_path.clone()],
        settings_path: Some(dir.path().join("settings.json")),
        citations_db_path: Some(dir.path().join("citations.sqlite")),
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    app.flush_background_workers_sync();
    let pane_id = app.workspace.focused_pane;

    // 1. Insert self-transclusion `![[beta.md]]` while beta.md is open -> NestedTransclusion!
    let target = beta_path.clone();
    app.set_transclusion_picker_override_for_tests(Some(Arc::new(move || Some(target.clone()))));
    let _ = app.update(Message::InsertBlockType(pane_id, 0, BlockType::Transclusion));
    app.set_transclusion_picker_override_for_tests(None);
    app.flush_background_workers_sync();
    assert_eq!(
        app.inspect_ui_state().active_doc_transclusions,
        vec![(
            0,
            Some(Err(folio_core::TransclusionStatus::NestedTransclusion {
                target: "beta.md".to_owned(),
            }))
        )]
    );

    // 2. Save As `saved-0.md`: beta.md is now closed on disk with zero transclusions, so
    //    `FileSyncWorker` must immediately resolve `![[beta.md]]` from disk!
    app.save_active_document_to_path(saved_path)
        .expect("save as saved-0.md");
    app.flush_background_workers_sync();
    assert_eq!(
        app.inspect_ui_state().active_doc_transclusions,
        vec![(
            0,
            Some(Ok(vec![
                (BlockType::Heading1, "Second Study".to_owned()),
                (BlockType::Text, "Original beta body.".to_owned()),
            ]))
        )],
        "renaming a self-transcluding doc via Save As must resolve the old closed file from disk"
    );
}

#[test]
fn pending_transclusion_slot_after_multi_block_convert_always_re_resolves() {
    let dir = TempDir::new().expect("tempdir");
    let plain_path = dir.path().join("plain.md");
    let main_path = dir.path().join("main.md");
    std::fs::write(&plain_path, "# Included\n\nBody text.").expect("write plain");
    std::fs::write(&main_path, "Intro paragraph.\n\n![[plain.md]]\n\nOutro paragraph.")
        .expect("write main");

    let (mut app, _task) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict: Arc::new(folio_spell::SpellDictionary::empty()),
        personal_dict: folio_spell::PersonalDictionary::load_from_path(
            &dir.path().join("personal_dict.txt"),
        ),
        cli_paths: vec![main_path],
        settings_path: Some(dir.path().join("settings.json")),
        citations_db_path: Some(dir.path().join("citations.sqlite")),
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    app.flush_background_workers_sync();
    let pane_id = app.workspace.focused_pane;

    // Make doc dirty first so `dirty` stays `true` across subsequent multi-block ops.
    app.type_in_block_at(0, 0, "Draft ");
    app.flush_background_workers_sync();

    // Select block 0 and block 3 (around the resolved transclusion span 1..3) and convert to Divider.
    app.select_blocks_in_active_pane(&[0, 3]);
    let _ = app.update(Message::BlockMenuConvert(pane_id, 0, BlockType::Divider));
    app.flush_background_workers_sync();

    let snap = app.inspect_ui_state();
    assert_eq!(
        snap.active_doc_transclusions,
        vec![(
            1,
            Some(Ok(vec![
                (BlockType::Heading1, "Included".to_owned()),
                (BlockType::Text, "Body text.".to_owned()),
            ]))
        )],
        "transclusion slot must never stay stuck Pending after multi-block conversion"
    );
}

#[test]
fn save_as_after_self_transclusion_resolves_just_saved_previous_file_despite_self_write_cache() {
    let dir = TempDir::new().expect("tempdir");
    let start_path = dir.path().join("start.md");
    let slot0_path = dir.path().join("saved-0.md");
    let slot1_path = dir.path().join("saved-1.md");
    std::fs::write(&start_path, "# Study\n\nOriginal body.").expect("write start");

    let (mut app, _task) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict: Arc::new(folio_spell::SpellDictionary::empty()),
        personal_dict: folio_spell::PersonalDictionary::load_from_path(
            &dir.path().join("personal_dict.txt"),
        ),
        cli_paths: vec![start_path],
        settings_path: Some(dir.path().join("settings.json")),
        citations_db_path: Some(dir.path().join("citations.sqlite")),
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    app.flush_background_workers_sync();
    let pane_id = app.workspace.focused_pane;

    // 1. Save active doc to saved-0.md (records `self_writes[saved-0.md]`).
    app.save_active_document_to_path(slot0_path.clone())
        .expect("save slot 0");
    app.flush_background_workers_sync();

    // 2. Insert self-transclusion `![[saved-0.md]]` -> NestedTransclusion while still open at saved-0.md.
    let target = slot0_path.clone();
    app.set_transclusion_picker_override_for_tests(Some(Arc::new(move || Some(target.clone()))));
    let _ = app.update(Message::InsertBlockType(pane_id, 0, BlockType::Transclusion));
    app.set_transclusion_picker_override_for_tests(None);
    app.flush_background_workers_sync();
    assert_eq!(
        app.inspect_ui_state().active_doc_transclusions,
        vec![(
            0,
            Some(Err(folio_core::TransclusionStatus::NestedTransclusion {
                target: "saved-0.md".to_owned(),
            }))
        )]
    );

    // 3. Save As saved-1.md: saved-0.md is now closed on disk with clean content; explicit sync
    //    must NOT be suppressed by step 1's `self_writes` entry.
    app.save_active_document_to_path(slot1_path)
        .expect("save slot 1");
    app.flush_background_workers_sync();
    assert_eq!(
        app.inspect_ui_state().active_doc_transclusions,
        vec![(
            0,
            Some(Ok(vec![
                (BlockType::Heading1, "Study".to_owned()),
                (BlockType::Text, "Original body.".to_owned()),
            ]))
        )],
        "Save As leaving a just-saved file closed must resolve its transclusion from disk"
    );
}

#[test]
fn emacs_undo_restoring_replaced_transclusion_resolves_pending_slot_via_writeback() {
    use folio_core::{Key, KeyStroke, Modifiers};

    let dir = TempDir::new().expect("tempdir");
    let main_path = dir.path().join("main.md");
    let plain_path = dir.path().join("plain.md");
    let missing_path = dir.path().join("missing.md");
    std::fs::write(&main_path, "Opening paragraph.").expect("write main");
    std::fs::write(&plain_path, "# Plain\n\nTwo blocks.").expect("write plain");

    let (mut app, _task) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict: Arc::new(folio_spell::SpellDictionary::empty()),
        personal_dict: folio_spell::PersonalDictionary::load_from_path(
            &dir.path().join("personal_dict.txt"),
        ),
        cli_paths: vec![main_path],
        settings_path: Some(dir.path().join("settings.json")),
        citations_db_path: Some(dir.path().join("citations.sqlite")),
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    app.flush_background_workers_sync();
    let pane_id = app.workspace.focused_pane;

    // 1. Insert missing transclusion at block 0 -> Status(Missing).
    let target1 = missing_path.clone();
    app.set_transclusion_picker_override_for_tests(Some(Arc::new(move || Some(target1.clone()))));
    let _ = app.update(Message::InsertBlockType(pane_id, 0, BlockType::Transclusion));
    app.set_transclusion_picker_override_for_tests(None);
    app.flush_background_workers_sync();

    // 2. Replace with plain.md -> expands to 2 materialized blocks.
    let target2 = plain_path.clone();
    app.set_transclusion_picker_override_for_tests(Some(Arc::new(move || Some(target2.clone()))));
    let _ = app.update(Message::ReplaceTransclusionBlock(pane_id, 0));
    app.set_transclusion_picker_override_for_tests(None);
    app.flush_background_workers_sync();
    assert_eq!(app.inspect_ui_state().active_doc_blocks.len(), 3);

    // 3. Emacs Undo (C-x u) via keyboard DocumentMutated path must re-sync subscriptions so
    //    the restored Pending slot settles to Status(Missing) instead of staying Pending.
    let _ = app.update(Message::SetKeymap(folio_core::KeymapMode::Emacs));
    app.dispatch_editor_key_stroke(KeyStroke {
        key: Key::Char('x'),
        mods: Modifiers::CTRL,
    });
    app.dispatch_editor_key_stroke(KeyStroke {
        key: Key::Char('u'),
        mods: Modifiers::NONE,
    });
    app.flush_background_workers_sync();
    assert_eq!(
        app.inspect_ui_state().active_doc_transclusions,
        vec![(
            0,
            Some(Err(folio_core::TransclusionStatus::Missing {
                target: "missing.md".to_owned(),
            }))
        )],
        "Emacs Undo restoring a transclusion slot must trigger FileSyncWorker resolution"
    );
}






#[test]
fn emacs_mode_lets_ctrl_shift_f_and_b_reach_the_editor_as_shift_select_motions() {
    use folio_core::KeymapMode;
    use folio_ui::app::{
        ShortcutContext, ShortcutDispatch, ShortcutOverlayState, map_global_shortcut,
    };
    use iced::keyboard::key::{Code, Physical};
    use iced::{Event, keyboard};

    let press = |c: &str, code: Code, modifiers: keyboard::Modifiers| {
        Event::Keyboard(keyboard::Event::KeyPressed {
            key: keyboard::Key::Character(c.into()),
            modified_key: keyboard::Key::Character(c.into()),
            physical_key: Physical::Code(code),
            location: keyboard::Location::Standard,
            modifiers,
            text: None,
            repeat: false,
        })
    };
    let ctx = |keymap_mode| ShortcutContext {
        keymap_mode,
        overlay: ShortcutOverlayState::None,
    };
    let ctrl_shift = keyboard::Modifiers::CTRL | keyboard::Modifiers::SHIFT;
    let ctrl_f = press("f", Code::KeyF, keyboard::Modifiers::CTRL);
    let ctrl_shift_f = press("f", Code::KeyF, ctrl_shift);
    let ctrl_shift_b = press("b", Code::KeyB, ctrl_shift);
    let ctrl_shift_a = press("a", Code::KeyA, ctrl_shift);

    // Emacs: all shifted motion chords and Ctrl+F pass through to the keymap.
    for ev in [&ctrl_f, &ctrl_shift_f, &ctrl_shift_b, &ctrl_shift_a] {
        assert!(
            matches!(map_global_shortcut(ev, ctx(KeymapMode::Emacs)), ShortcutDispatch::PassThrough),
            "Emacs mode must not intercept {ev:?}"
        );
    }
    // Pure CUA: Ctrl+F and Ctrl+Shift+F open Find, and Ctrl+Shift+B toggles the workbench.
    assert!(matches!(
        map_global_shortcut(&ctrl_f, ctx(KeymapMode::Cua)),
        ShortcutDispatch::Intercept(Message::OpenSearchPanel { replace: false })
    ));
    assert!(matches!(
        map_global_shortcut(&ctrl_shift_f, ctx(KeymapMode::Cua)),
        ShortcutDispatch::Intercept(Message::OpenSearchPanel { replace: false })
    ));
    assert!(matches!(
        map_global_shortcut(&ctrl_shift_b, ctx(KeymapMode::Cua)),
        ShortcutDispatch::Intercept(Message::ToggleWorkbench)
    ));
    // Super/Cmd+Shift+B still toggles the workbench in Emacs mode.
    let super_shift_b = press(
        "b",
        Code::KeyB,
        keyboard::Modifiers::LOGO | keyboard::Modifiers::SHIFT,
    );
    assert!(matches!(
        map_global_shortcut(&super_shift_b, ctx(KeymapMode::Emacs)),
        ShortcutDispatch::Intercept(Message::ToggleWorkbench)
    ));
}

fn status_hud_rendered(app: &FolioApp) -> bool {
    use iced::Size;
    use iced_test::{Simulator, selector};

    let mut sim = Simulator::with_size(
        iced::Settings::default(),
        Size::new(1280.0, 800.0),
        app.view(),
    );
    sim.find(selector::id("status-hud")).is_ok()
}

#[test]
fn status_hud_is_hidden_by_default_in_focus_mode_and_returns_outside_it() {
    use iced::Size;
    use iced_test::{Simulator, selector};

    let tmp = TempDir::new().expect("tempdir");
    let settings_path = tmp.path().join("settings.json");
    let doc_path = tmp.path().join("draft.md");
    fs::write(&doc_path, "# Title\n\nAlpha beta gamma delta.").expect("write doc");

    let mut app = boot_test_app(settings_path.clone(), vec![doc_path.clone()]);
    assert!(app.settings.show_status_bar);
    assert!(app.settings.focus_chrome.hide_status_bar_in_focus);
    assert!(!app.settings.panels.outline_open);
    assert!(!app.settings.panels.right_panel_open);
    assert!(
        !status_hud_rendered(&app),
        "pure Focus mode must hide the status HUD by default"
    );

    // Leaving Focus mode (outline open) brings the HUD back; closing it hides it again.
    let _ = app.update(Message::ToggleOutline);
    assert!(status_hud_rendered(&app), "outline open must show the HUD");
    let _ = app.update(Message::ToggleOutline);
    assert!(!status_hud_rendered(&app));

    // Unchecking "Hide status bar in Focus mode" shows the HUD in Focus mode.
    let _ = app.update(Message::ToggleSettings);
    let _ = app.update(Message::SelectSettingsTab(
        folio_ui::app::SettingsTab::Writing,
    ));
    let msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        let _ = sim
            .click(selector::id("settings-hide-status-bar-in-focus"))
            .expect("hide-in-focus checkbox must exist in Writing settings");
        sim.into_messages().collect()
    };
    for m in msgs {
        let _ = app.update(m);
    }
    assert!(!app.settings.focus_chrome.hide_status_bar_in_focus);
    let _ = app.update(Message::ToggleSettings);
    assert!(
        status_hud_rendered(&app),
        "HUD must render in Focus mode once unhidden"
    );

    // The choice persists across relaunch.
    let app2 = boot_test_app(settings_path, vec![doc_path]);
    assert!(!app2.settings.focus_chrome.hide_status_bar_in_focus);
    assert!(status_hud_rendered(&app2));
}

// --- Typewriter mode suspends when the user scrolls (issue #6) ---------------------------------

const TW_VIEWPORT_W: f32 = 900.0;
const TW_VIEWPORT_H: f32 = 600.0;

/// Boots an app on a long document with the caret in the middle block, then draws two frames so
/// layout heights settle.
fn boot_long_doc_app(typewriter: bool) -> (FolioApp, TempDir) {
    let tmp = TempDir::new().expect("tempdir");
    let path = tmp.path().join("long.md");
    let body: String = (0..240)
        .map(|i| format!("Paragraph number {i} has some prose to fill a line or two of text.\n\n"))
        .collect();
    fs::write(&path, body).expect("write long doc");
    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![path]);
    let _ = app.update(Message::SetTypewriter(typewriter));
    app.set_active_cursor_and_mark(folio_core::DocPos::new(120, 0), None);
    app.pump_focused_pane_frame(TW_VIEWPORT_W, TW_VIEWPORT_H);
    app.pump_focused_pane_frame(TW_VIEWPORT_W, TW_VIEWPORT_H);
    (app, tmp)
}

fn tw_scroll_y(app: &FolioApp) -> f64 {
    app.active_tab_scroll_and_viewport().expect("active tab").0
}

fn tw_suspended(app: &FolioApp) -> bool {
    app.tab_models.values().any(|t| t.typewriter_suspended)
}

fn tw_wheel(app: &mut FolioApp, pixels_y: f32) {
    let pane_id = app.workspace.focused_pane.0;
    let _ = app.update(Message::Document(DocumentSignal::WheelScrolled {
        pane_id,
        delta: iced::mouse::ScrollDelta::Pixels { x: 0.0, y: pixels_y },
        viewport_height: TW_VIEWPORT_H,
    }));
}

#[test]
fn typewriter_wheel_scroll_moves_view_and_it_stays_after_frames() {
    let (mut app, _tmp) = boot_long_doc_app(true);
    let centered = tw_scroll_y(&app);
    assert!(centered > 1000.0, "typewriter must center the caret deep in the document");

    tw_wheel(&mut app, -300.0);
    assert!((tw_scroll_y(&app) - (centered + 300.0)).abs() < 0.5);
    assert!(tw_suspended(&app));
    assert!(app.active_tab_typewriter_suspended());

    app.pump_focused_pane_frame(TW_VIEWPORT_W, TW_VIEWPORT_H);
    app.pump_focused_pane_frame(TW_VIEWPORT_W, TW_VIEWPORT_H);
    assert!(
        (tw_scroll_y(&app) - (centered + 300.0)).abs() < 0.5,
        "frames must not snap the view back to the caret after a user wheel scroll"
    );
    app.check_internal_invariants();
}

#[test]
fn typewriter_map_scroll_and_scrub_suspend_centering() {
    let (mut app, _tmp) = boot_long_doc_app(true);
    let centered = tw_scroll_y(&app);
    let _ = app.update(Message::ScrollActivePaneFromMap { delta_y: 240.0 });
    assert!(tw_suspended(&app));
    app.pump_focused_pane_frame(TW_VIEWPORT_W, TW_VIEWPORT_H);
    assert!((tw_scroll_y(&app) - (centered + 240.0)).abs() < 0.5);

    let (mut app, _tmp) = boot_long_doc_app(true);
    let _ = app.update(Message::ScrubActivePaneFromMap(0.1));
    assert!(tw_suspended(&app));
    let scrubbed = tw_scroll_y(&app);
    app.pump_focused_pane_frame(TW_VIEWPORT_W, TW_VIEWPORT_H);
    assert!((tw_scroll_y(&app) - scrubbed).abs() < 0.5);
}

#[test]
fn typewriter_scroll_that_does_not_move_does_not_suspend() {
    let (mut app, _tmp) = boot_long_doc_app(true);
    app.set_active_cursor_and_mark(folio_core::DocPos::new(0, 0), None);
    app.pump_focused_pane_frame(TW_VIEWPORT_W, TW_VIEWPORT_H);
    assert!(tw_scroll_y(&app).abs() < 0.5, "caret in the first block centers at the top");
    let _ = app.update(Message::ScrollActivePaneFromMap { delta_y: -50.0 });
    tw_wheel(&mut app, 50.0);
    assert!(!tw_suspended(&app), "a scroll that does not move the view must not suspend");
}

#[test]
fn typewriter_typed_key_resumes_and_recenters_caret() {
    use folio_core::KeyStroke;
    let (mut app, _tmp) = boot_long_doc_app(true);
    let centered = tw_scroll_y(&app);
    tw_wheel(&mut app, -400.0);
    assert!(tw_suspended(&app));

    app.dispatch_editor_key_stroke(KeyStroke::plain('x'));
    assert!(!tw_suspended(&app), "a keyboard stroke resumes typewriter");
    app.pump_focused_pane_frame(TW_VIEWPORT_W, TW_VIEWPORT_H);
    assert!(
        (tw_scroll_y(&app) - centered).abs() < 40.0,
        "the view must return to the typewriter target around the caret"
    );
}

#[test]
fn typewriter_click_does_not_resume() {
    let (mut app, _tmp) = boot_long_doc_app(true);
    tw_wheel(&mut app, -300.0);
    let scrolled = tw_scroll_y(&app);
    let pane_id = app.workspace.focused_pane.0;
    let _ = app.update(Message::Document(DocumentSignal::LeftPressed {
        pane_id,
        local_x: 200.0,
        local_y: 200.0,
        viewport_width: TW_VIEWPORT_W,
    }));
    assert!(tw_suspended(&app), "a mouse click that places the caret must not resume");
    app.pump_focused_pane_frame(TW_VIEWPORT_W, TW_VIEWPORT_H);
    assert!((tw_scroll_y(&app) - scrolled).abs() < 0.5, "the view must not jump under the pointer");
}

#[test]
fn typewriter_off_scroll_is_plain_and_suspends_nothing() {
    let (mut app, _tmp) = boot_long_doc_app(false);
    let before = tw_scroll_y(&app);
    tw_wheel(&mut app, -300.0);
    let _ = app.update(Message::ScrollActivePaneFromMap { delta_y: 100.0 });
    let _ = app.update(Message::ScrubActivePaneFromMap(0.5));
    assert!(!tw_suspended(&app));
    assert!(tw_scroll_y(&app) != before);
    app.pump_focused_pane_frame(TW_VIEWPORT_W, TW_VIEWPORT_H);
    app.check_internal_invariants();
}

#[test]
fn typewriter_preference_change_clears_suspension_on_every_tab() {
    let (mut app, _tmp) = boot_long_doc_app(true);
    tw_wheel(&mut app, -300.0);
    assert!(tw_suspended(&app));
    let _ = app.update(Message::ToggleTypewriter);
    assert!(!tw_suspended(&app), "turning typewriter off clears suspension");
    let _ = app.update(Message::ToggleTypewriter);
    assert!(!tw_suspended(&app));

    tw_wheel(&mut app, -300.0);
    assert!(tw_suspended(&app));
    let _ = app.update(Message::SetTypewriter(true));
    assert!(!tw_suspended(&app), "setting the preference again also resumes");
}

#[test]
fn scrub_rail_maps_fraction_to_proportional_scroll_position() {
    let (mut app, _tmp) = boot_long_doc_app(false);
    let _ = app.update(Message::ScrubActivePaneFromMap(1.0));
    let max_scroll = tw_scroll_y(&app);
    assert!(max_scroll > 1000.0);
    tw_wheel(&mut app, -5000.0);
    assert!(
        (tw_scroll_y(&app) - max_scroll).abs() < 0.5,
        "a full scrub must land on the scroll clamp"
    );
    let _ = app.update(Message::ScrubActivePaneFromMap(0.5));
    assert!((tw_scroll_y(&app) - max_scroll * 0.5).abs() < 0.5);
    let _ = app.update(Message::ScrubActivePaneFromMap(0.25));
    assert!((tw_scroll_y(&app) - max_scroll * 0.25).abs() < 0.5);
    let _ = app.update(Message::ScrubActivePaneFromMap(0.0));
    assert!(tw_scroll_y(&app).abs() < 0.5);
}

#[test]
fn reordering_duplicate_footnote_citations_invalidates_block_cache() {
    use folio_cite::BibliographyPlacement;

    let tmp = TempDir::new().expect("tempdir");
    let doc_path = tmp.path().join("footnotes.md");
    fs::write(
        &doc_path,
        "First claim [@kant-critique].\n\nSecond claim [@kant-critique].\n\nTail prose.",
    )
    .expect("write doc");

    let mut app = boot_test_app_with_citation(&tmp, vec![doc_path], "kant-critique");
    let _ = app.update(Message::SelectDefaultPlacement(
        BibliographyPlacement::Footnote,
    ));
    app.flush_background_workers_sync();

    let pane_id = app.workspace.focused_pane;
    // Warm UiBlockCache with the initial block order (block 0 -> "1", block 1 -> "2").
    let (cached_before, uncached_before) = app
        .render_pane_cached_vs_uncached(pane_id, 1280.0, 760.0)
        .expect("render initial footnote pane");
    assert_eq!(cached_before.quads.len(), uncached_before.quads.len());

    // Reorder block 1 above block 0 (block.generation stays unchanged while footnote labels swap).
    let _ = app.update(Message::MoveDocumentMapBlocks {
        range: 1..2,
        target_gap: 0,
    });
    app.flush_background_workers_sync();

    let (cached, uncached) = app
        .render_pane_cached_vs_uncached(pane_id, 1280.0, 760.0)
        .expect("render reordered footnote pane");
    assert_eq!(cached.quads.len(), uncached.quads.len());
    for (q_idx, (cq, uq)) in cached.quads.iter().zip(uncached.quads.iter()).enumerate() {
        assert_eq!(cq.kind, uq.kind, "quad {q_idx} kind diverged");
        for axis in 0..4 {
            assert!(
                (cq.pos_size[axis] - uq.pos_size[axis]).abs() <= 0.01,
                "quad {q_idx} pos_size[{axis}] diverged ({:?} != {:?})",
                cq.pos_size,
                uq.pos_size
            );
        }
    }
}

#[test]
fn renaming_implicit_location_also_referenced_by_inline_entity_tag_updates_scene_heading() {
    use folio_ui::app::EntitiesInspectorAction;

    // Given a screenplay document with a SceneHeading location "ARCHIVE" AND an inline tag
    // `[[Archive]]` (in either block order), with no explicit DocumentMetadata entry yet
    for (label, content) in [
        (
            "scene_before_tag",
            "<!-- folio:block scene_heading -->\nINT./EXT. ARCHIVE - LATER with recieve\n\nMeet inside [[Archive]] tonight.\n",
        ),
        (
            "tag_before_scene",
            "Meet inside [[Archive]] tonight.\n\n<!-- folio:block scene_heading -->\nINT./EXT. ARCHIVE - LATER with recieve\n",
        ),
    ] {
        let tmp = TempDir::new().expect("tempdir");
        let doc_path = tmp.path().join(format!("{label}.md"));
        fs::write(&doc_path, content).expect("write doc");

        let mut app = boot_test_app(tmp.path().join("settings.json"), vec![doc_path]);
        app.flush_background_workers_sync();

        // Then EntityIndexWorker infers `Location` while keeping mixed-case `"Archive"`
        let entity_snap = app.services.entity_cache.snapshot();
        let archive = entity_snap
            .find_entity("Archive")
            .unwrap_or_else(|| panic!("{label}: expected Archive in entity index"));
        assert_eq!(archive.canonical_name, "Archive", "{label}");
        assert_eq!(
            archive.category,
            folio_core::EntityCategory::Location,
            "{label}: implicit entity appearing in SceneHeading (and no Character cue) must infer Location even when [[Archive]] tag exists"
        );

        // When the author renames "Archive" to "Glass Vault" via EditEntity
        let _ = app.update(Message::EntitiesInspector(
            EntitiesInspectorAction::OpenEdit("Archive".to_owned()),
        ));
        let _ = app.update(Message::EntitiesInspector(
            EntitiesInspectorAction::NameChanged("Glass Vault".to_owned()),
        ));
        let _ = app.update(Message::EntitiesInspector(
            EntitiesInspectorAction::SaveEntity,
        ));

        // Then both the SceneHeading location and the [[...]] tag update atomically
        let blocks = app.inspect_ui_state().active_doc_blocks;
        assert!(
            blocks.iter().any(|(bt, txt)| {
                *bt == folio_core::BlockType::SceneHeading
                    && txt == "INT./EXT. GLASS VAULT - LATER with recieve"
            }),
            "{label}: SceneHeading location was not renamed: {blocks:?}"
        );
        assert!(
            blocks
                .iter()
                .any(|(_, txt)| txt == "Meet inside [[Glass Vault]] tonight."),
            "{label}: inline [[...]] tag was not renamed: {blocks:?}"
        );
    }
}

#[test]
fn save_as_prunes_external_disk_conflict_on_previous_path() {
    let tmp = TempDir::new().expect("tempdir");
    let orig_path = tmp.path().join("delta.md");
    let new_path = tmp.path().join("alpha.md");
    fs::write(&orig_path, "Original body.").expect("write orig");

    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![orig_path.clone()]);
    app.flush_background_workers_sync();

    // Make the document dirty, then modify its backing file on disk to raise a conflict banner.
    app.dispatch_editor_key_stroke(folio_core::KeyStroke::plain('!'));
    fs::write(&orig_path, "External revision.").expect("external modify");
    app.notify_external_disk_path_changed(&orig_path);
    app.flush_background_workers_sync();
    assert_eq!(
        app.external_disk_conflicts().len(),
        1,
        "external modification while dirty must raise a conflict banner on delta.md"
    );

    // Save As to a different path: delta.md is no longer referenced by any live open document,
    // so its orphaned external disk conflict banner must be pruned immediately.
    app.save_active_document_to_path(new_path)
        .expect("save as alpha.md");
    assert!(
        app.external_disk_conflicts().is_empty(),
        "Save As to alpha.md must prune orphaned conflict on delta.md: {:?}",
        app.external_disk_conflicts()
    );
}

#[test]
fn saving_unchanged_entity_in_edit_modal_does_not_mark_clean_or_autosaved_document_dirty() {
    use folio_core::TabSaveState;
    use folio_ui::app::EntitiesInspectorAction;

    let tmp = TempDir::new().expect("tempdir");
    let entities_path = tmp.path().join("entities.md");
    fs::write(
        &entities_path,
        "<!-- folio:block character -->\nVALEN\n\nMeet [[Captain Mara]] at dusk.\n",
    )
    .expect("write doc");

    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![entities_path.clone()]);
    app.flush_background_workers_sync();
    assert_eq!(app.active_doc_save_state(), TabSaveState::Clean);

    // 1. Opening Edit Entity on an implicit Character and clicking Save without changes keeps Clean.
    let _ = app.update(Message::EntitiesInspector(
        EntitiesInspectorAction::OpenEdit("VALEN".to_owned()),
    ));
    let _ = app.update(Message::EntitiesInspector(
        EntitiesInspectorAction::SaveEntity,
    ));
    assert_eq!(
        app.active_doc_save_state(),
        TabSaveState::Clean,
        "saving an unchanged implicit Character in EditEntity must keep a Clean document Clean"
    );

    // 2. Adding an explicit metadata entity with an alias marks Dirty, saving cleans it, and
    //    re-saving the identical metadata entity without changes keeps Clean.
    let _ = app.update(Message::EntitiesInspector(EntitiesInspectorAction::OpenAdd));
    let _ = app.update(Message::EntitiesInspector(
        EntitiesInspectorAction::NameChanged("Captain Mara".to_owned()),
    ));
    let _ = app.update(Message::EntitiesInspector(
        EntitiesInspectorAction::AliasesChanged("Cap".to_owned()),
    ));
    let _ = app.update(Message::EntitiesInspector(
        EntitiesInspectorAction::SaveEntity,
    ));
    assert_eq!(app.active_doc_save_state(), TabSaveState::Dirty);
    app.save_active_document_to_path(entities_path)
        .expect("save entities.md");
    assert_eq!(app.active_doc_save_state(), TabSaveState::Clean);

    let _ = app.update(Message::EntitiesInspector(
        EntitiesInspectorAction::OpenEdit("Captain Mara".to_owned()),
    ));
    let _ = app.update(Message::EntitiesInspector(
        EntitiesInspectorAction::SaveEntity,
    ));
    assert_eq!(
        app.active_doc_save_state(),
        TabSaveState::Clean,
        "saving an unchanged DocumentMetadata entity in EditEntity must not mark the document Dirty"
    );
}

#[test]
fn closing_dirty_transcluded_tab_with_dont_save_or_undoing_before_writeback_drain_reverts_parent() {
    use folio_core::{BlockType, EditorCommand};
    use folio_ui::DocumentSignal;
    use folio_ui::app::UnsavedDialogAction;
    use std::time::{Duration, Instant};

    let tmp = TempDir::new().expect("tempdir");
    let child_path = tmp.path().join("child.md");
    let parent_a_path = tmp.path().join("parent_a.md");
    let parent_b_path = tmp.path().join("parent_b.md");
    fs::write(&child_path, "# Second Study\n\nSaved disk body.\n").expect("write child");
    fs::write(&parent_a_path, "# Gamma Draft\n\n![[child.md]]\n").expect("write parent_a");
    fs::write(&parent_b_path, "# Delta Draft\n\n![[child.md]]\n").expect("write parent_b");

    let wait_for_queued_writeback = |app: &FolioApp| {
        let deadline = Instant::now() + Duration::from_millis(250);
        while Instant::now() < deadline {
            if app.has_pending_writebacks() {
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    };

    let mut app = boot_test_app(
        tmp.path().join("settings.json"),
        vec![
            parent_a_path.clone(),
            parent_b_path.clone(),
            child_path.clone(),
        ],
    );
    app.flush_background_workers_sync();
    let pane_id = app.workspace.focused_pane;

    // 1. ABA writeback elision (`A -> B -> A` before UI drains `WritebackReady`):
    //    Edit `child.md` in Tab 2, wait for `TransclusionSyncWorker` to enqueue `wb([B])`
    //    while `parent_a.md` still holds `[A]`, then Undo in Tab 2 (`[B] -> [A]`) BEFORE
    //    draining `WritebackReady`, and verify `parent_a.md` converges to `[A]`.
    let _ = app.update(Message::SelectTab(pane_id, 2));
    app.type_in_block_at(0, "Second Study".len(), " DRAFT");
    wait_for_queued_writeback(&app);
    let _ = app.update(Message::ContextUndo);
    app.flush_background_workers_sync();

    let _ = app.update(Message::SelectTab(pane_id, 0));
    app.flush_background_workers_sync();
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![
            (BlockType::Heading1, "Gamma Draft".to_owned()),
            (BlockType::Heading1, "Second Study".to_owned()),
            (BlockType::Text, "Saved disk body.".to_owned()),
        ],
        "A -> B -> A target Undo before WritebackReady drain must not leave parent stuck on [B]"
    );

    // 2. Closing a dirty transcluded child tab with "Don't Save" BEFORE `WritebackReady` drains:
    //    Insert a block in Tab 2 (`child.md`), let `wb([B])` enqueue, immediately close Tab 2
    //    with `UnsavedDialogAction::Discard`, then settle and verify `parent_a.md` reverts to disk.
    let _ = app.update(Message::SelectTab(pane_id, 2));
    app.type_in_block_at(0, 0, "UNSAVED ");
    wait_for_queued_writeback(&app);
    let _ = app.update(Message::Document(DocumentSignal::AppCommand {
        pane_id: pane_id.0,
        command: EditorCommand::CloseTab,
    }));
    assert!(app.is_unsaved_changes_dialog_open());
    let _ = app.update(Message::UnsavedDialog(UnsavedDialogAction::Discard));
    app.flush_background_workers_sync();

    let _ = app.update(Message::SelectTab(pane_id, 0));
    app.flush_background_workers_sync();
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![
            (BlockType::Heading1, "Gamma Draft".to_owned()),
            (BlockType::Heading1, "Second Study".to_owned()),
            (BlockType::Text, "Saved disk body.".to_owned()),
        ],
        "closing dirty transcluded child tab with Don't Save must revert parent to saved disk file"
    );

    // 3. Inline-editing closed `child.md` inside `parent_a.md` and then closing `parent_a.md`
    //    with "Don't Save" must revert surviving clean `parent_b.md` back to saved disk contents.
    app.type_in_block_at(1, "Second Study".len(), " INLINE");
    app.flush_background_workers_sync();
    let _ = app.update(Message::SelectTab(pane_id, 1));
    app.flush_background_workers_sync();
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[1].1,
        "Second Study INLINE",
        "live background transclusion target streams inline edit to sibling parent_b"
    );
    let _ = app.update(Message::SelectTab(pane_id, 0));
    let _ = app.update(Message::Document(DocumentSignal::AppCommand {
        pane_id: pane_id.0,
        command: EditorCommand::CloseTab,
    }));
    assert!(app.is_unsaved_changes_dialog_open());
    let _ = app.update(Message::UnsavedDialog(UnsavedDialogAction::Discard));
    app.flush_background_workers_sync();

    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![
            (BlockType::Heading1, "Delta Draft".to_owned()),
            (BlockType::Heading1, "Second Study".to_owned()),
            (BlockType::Text, "Saved disk body.".to_owned()),
        ],
        "discarding the only dirty parent holding inline transclusion edits must revert surviving clean parent to disk"
    );
}

#[test]
fn regression_closing_settings_via_pane_focus_clears_compact_detail_state() {
    use folio_ui::app::SettingsTab;
    use folio_ui::doc_widget::DocumentSignal;

    let tmp = TempDir::new().expect("tempdir");
    let mut app = boot_test_app(tmp.path().join("settings.json"), vec![]);
    let pane = app.workspace.focused_pane;

    // Shrunk from `pbt_l1_tiling_heavy`: opening Settings directly to a tab (e.g. from the
    // Command Palette) and then clicking the document pane closes Settings via `close_settings()`.
    // Storing `compact_detail_open` inside `ActiveOverlay::Settings` makes stale detail state
    // unrepresentable after any close path.
    let _ = app.update(Message::OpenSettingsTab(SettingsTab::Typography));
    assert!(app.inspect_ui_state().overlays.settings_open);

    let _ = app.update(Message::Document(DocumentSignal::LeftPressed {
        pane_id: pane.0,
        local_x: 40.0,
        local_y: 40.0,
        viewport_width: 375.0,
    }));
    assert!(!app.inspect_ui_state().overlays.settings_open);
    app.check_internal_invariants();
}
