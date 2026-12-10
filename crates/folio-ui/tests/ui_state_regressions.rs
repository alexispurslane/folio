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
        focus_dimming: FocusDimmingMode::Off,
        typewriter_scroll: false,
        show_caret: false,
        drop_indicator_y: None,
        dragging_block: None,
        selected_blocks: std::collections::BTreeSet::new(),
        ime_preedit: None,
        image_dimensions: std::collections::HashMap::new(),
        labels_epoch: 0,
        spell: folio_ui::SpellFrameParams::default(),
        search_highlights: None,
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
    let focused = app.workspace.focused_pane;
    let tabs_before = app.workspace.tabs_of(focused).map_or(0, <[folio_ui::TabEntry]>::len);
    let pane_id_str = format!("workspace-pane-{}", focused.0);
    let btn_id_str = format!("pane-new-tab-{}", focused.0);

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
            .any(|m| matches!(m, Message::NewTabInPane(pid) if *pid == focused)),
        "clicking '+' in narrow pane must emit Message::NewTabInPane({focused:?}), got {msgs:?}"
    );
    for msg in msgs {
        let _ = app.update(msg);
    }
    let tabs_after = app.workspace.tabs_of(focused).map_or(0, <[folio_ui::TabEntry]>::len);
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
