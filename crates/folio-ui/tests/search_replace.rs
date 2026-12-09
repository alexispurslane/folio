use folio_core::{DocumentBuffer, EditorSession};
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::{FontLibrary, GlyphAtlas, ParagraphLayoutEngine, RasterMode, TypographyConfig};
use folio_ui::app::{
    FolioBootConfig, Message, RightDrawer, SearchPanelMode, map_global_keyboard_event,
};
use folio_ui::{
    DocumentFrameParams, FocusDimmingMode, FolioApp, FrameRenderResources, MatchAnchor,
    MatchMinimapHit, PaperTheme, SearchHighlightOverlay, SearchHighlightSpan, SpellFrameParams,
    UiBlockCache, build_document_frame, build_match_minimap_from_doc, compute_match_minimap_layout,
    hit_test_match_minimap,
};
use iced::Size;
use iced::event;
use iced::keyboard::{self, key::Named};
use iced_test::Simulator;
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::sync::Arc;
use tempfile::tempdir;

fn boot_test_app(markdown: &str) -> (FolioApp, tempfile::TempDir) {
    let dir = tempdir().expect("tempdir");
    let doc_path = dir.path().join("essay.md");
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

#[test]
fn search_panel_find_only_omits_replace_card_and_replace_mode_adapts_preview() {
    let md = "# Being and Time\n\n\
              Cat sat beside the cat while CAT watched.\n\n\
              Ref 12-alpha and 34-BETA here.\n";
    let (mut app, _dir) = boot_test_app(md);

    // 1. Open Search in Find-only mode: shows matches + minimap, ZERO replace card or replace input.
    let _ = app.update(Message::OpenSearchPanel { replace: false });
    let _ = app.update(Message::SearchQueryChanged(r"\bcat\b".into()));
    assert_eq!(app.inspect_ui_state().right_drawer_tab, RightDrawer::Search);
    assert_eq!(app.search.mode, SearchPanelMode::Find);
    assert_eq!(app.search.matches.len(), 3);
    assert_eq!(app.search.focused_idx, Some(0));

    {
        let mut sim_find = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim_find.find("Match 1 of 3").is_ok());
        assert!(
            sim_find
                .find(iced_test::selector::id("search-preview-input"))
                .is_err(),
            "Find-only mode must omit the replacement preview card"
        );
        assert!(
            sim_find
                .find(iced_test::selector::id("search-replace-all"))
                .is_err(),
            "Find-only mode must omit Replace All"
        );
    }

    // 2. Switch to Replace mode: smart-case preview adapts "Cat" -> "Hound", "cat" -> "hound", "CAT" -> "HOUND".
    let _ = app.update(Message::SetSearchMode(SearchPanelMode::Replace));
    let _ = app.update(Message::SearchReplacementChanged("hound".into()));
    assert_eq!(app.search.preview_override, "Hound");

    let mut sim_replace = Simulator::with_size(
        iced::Settings::default(),
        Size::new(1280.0, 800.0),
        app.view(),
    );
    assert!(
        sim_replace
            .find(iced_test::selector::id("search-preview-input"))
            .is_ok(),
        "Replace mode must render the editable replacement preview input"
    );
    assert!(sim_replace.find("Replace this match with").is_ok());
}

#[test]
fn search_panel_manual_preview_edit_ignore_persistence_and_atomic_replace_all() {
    let md = "# Being and Time\n\n\
              Cat sat beside the cat while CAT watched.\n\n\
              Ref 12-alpha and 34-BETA here.\n";
    let (mut app, _dir) = boot_test_app(md);

    let _ = app.update(Message::OpenSearchPanel { replace: true });
    let _ = app.update(Message::SearchQueryChanged(r"\bcat\b".into()));
    let _ = app.update(Message::SearchReplacementChanged("hound".into()));

    // 1. Manually edit preview for match #1 ("Cat" -> "Panther") and accept Replace.
    let _ = app.update(Message::SearchPreviewOverrideChanged("Panther".into()));
    let _ = app.update(Message::ReplaceFocusedSearchMatch);
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[1].1,
        "Panther sat beside the cat while CAT watched."
    );
    assert_eq!(app.search.matches.len(), 2);
    assert_eq!(app.search.focused_idx, Some(0));
    assert_eq!(app.search.preview_override, "hound");

    // 2. Ignore the focused "cat" match: excluded now AND across switching queries and back!
    let _ = app.update(Message::IgnoreFocusedSearchMatch);
    assert_eq!(app.search.matches.len(), 1);
    assert_eq!(app.search.matches[0].matched_text, "CAT");
    assert_eq!(app.search.preview_override, "HOUND");

    let _ = app.update(Message::SearchQueryChanged(r"(?P<n>\d+)-([a-z]+)".into()));
    let _ = app.update(Message::SearchReplacementChanged("$2(#${n})".into()));
    assert_eq!(app.search.matches.len(), 2);
    assert_eq!(app.search.preview_override, "alpha(#12)");

    // Switch back to `\bcat\b`: the ignored lowercase "cat" is STILL ignored, only "CAT" matches.
    let _ = app.update(Message::SearchQueryChanged(r"\bcat\b".into()));
    let _ = app.update(Message::SearchReplacementChanged("hound".into()));
    assert_eq!(app.search.matches.len(), 1);
    assert_eq!(app.search.matches[0].matched_text, "CAT");
    assert_eq!(
        app.search
            .ignored_count_for(app.inspect_ui_state().active_doc_id),
        1
    );

    {
        let mut sim_ignored = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(
            sim_ignored
                .find(iced_test::selector::id("search-clear-ignored"))
                .is_ok(),
            "Ignored count reset pill must appear when matches are ignored for the active query"
        );
    }

    // 3. Replace All replaces ONLY the non-ignored "CAT" -> "HOUND", leaving ignored "cat" untouched.
    let _ = app.update(Message::ReplaceAllSearchMatches);
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[1].1,
        "Panther sat beside the cat while HOUND watched."
    );
    assert!(app.search.matches.is_empty());

    // 4. Clear ignored restores the ignored "cat" as a match again!
    let _ = app.update(Message::ClearIgnoredSearchMatches);
    assert_eq!(app.search.matches.len(), 1);
    assert_eq!(app.search.matches[0].matched_text, "cat");
    app.check_internal_invariants();
}

#[test]
fn document_frame_renders_search_match_and_focused_match_highlight_quads() {
    let mut doc =
        DocumentBuffer::from_markdown("Cat beside cat and CAT.\n\n```rust\nlet cat = 1;\n```");
    let session = EditorSession::new();
    let mut layout = ParagraphLayoutEngine::new(FontLibrary::load_default());
    let mut atlas = GlyphAtlas::new(1024, 1024);
    let block_cache = UiBlockCache::new();

    let overlay = Arc::new(SearchHighlightOverlay {
        doc_id: 1,
        spans: vec![
            SearchHighlightSpan {
                block_idx: 0,
                raw_range: 0..3,
                is_focused: true,
            },
            SearchHighlightSpan {
                block_idx: 0,
                raw_range: 11..14,
                is_focused: false,
            },
            SearchHighlightSpan {
                block_idx: 1,
                raw_range: 4..7,
                is_focused: false,
            },
        ],
    });

    let params = DocumentFrameParams {
        viewport_width: 960.0,
        viewport_height: 700.0,
        scroll_y: 0.0,
        scale_factor: 1.0,
        theme: PaperTheme::PaperLight,
        typo: TypographyConfig::default(),
        raster_mode: RasterMode::Grayscale,
        focus_dimming: FocusDimmingMode::Off,
        typewriter_scroll: false,
        ime_preedit: None,
        show_caret: false,
        drop_indicator_y: None,
        dragging_block: None,
        selected_blocks: BTreeSet::new(),
        image_dimensions: HashMap::new(),
        labels_epoch: 0,
        spell: SpellFrameParams::default(),
        search_highlights: Some(overlay),
    };

    let frame = build_document_frame(
        &mut doc,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: None,
            atlas: &mut atlas,
            block_cache: &block_cache,
        },
        &params,
        |_| None,
    );

    let p = PaperTheme::PaperLight.palette();
    let focused_quads = frame
        .quads
        .iter()
        .filter(|q| q.kind == 0 && q.fg_color == p.search_focus_match)
        .count();
    let normal_quads = frame
        .quads
        .iter()
        .filter(|q| q.kind == 0 && q.fg_color == p.search_match)
        .count();
    assert_eq!(
        focused_quads, 1,
        "focused match must emit search_focus_match quad"
    );
    assert_eq!(
        normal_quads, 2,
        "two non-focused matches (prose + code block) must emit search_match quads"
    );
}

#[test]
fn match_minimap_builds_and_hit_tests_multi_word_and_zero_length_matches_without_spellcheck() {
    let doc = DocumentBuffer::from_markdown("# Title Heading\n\nBeing and Time explores ontology.");
    let anchors = vec![
        // Multi-word phrase "Being and Time" across 3 words in block 1.
        MatchAnchor {
            block_idx: 1,
            raw_range: 0..14,
        },
        // Zero-length anchor at start of block 0.
        MatchAnchor {
            block_idx: 0,
            raw_range: 0..0,
        },
    ];
    let mut sorted_anchors = anchors;
    sorted_anchors.sort_by_key(|a| (a.block_idx, a.raw_range.start));

    let data = build_match_minimap_from_doc(&doc, &sorted_anchors);
    let layout = compute_match_minimap_layout(&data, 320.0);
    let match1_pills: Vec<_> = layout
        .pills
        .iter()
        .filter(|p| p.match_idx == Some(1))
        .collect();
    assert_eq!(
        match1_pills.len(),
        3,
        "multi-word phrase 'Being and Time' must highlight all 3 word pills"
    );

    let p = match1_pills[1];
    assert_eq!(
        hit_test_match_minimap(&layout, p.x + p.width * 0.5, p.y + p.height * 0.5),
        Some(MatchMinimapHit::Match(1))
    );
}

#[test]
fn global_keyboard_mapper_routes_f3_always_and_ctrl_search_shortcuts_when_unhandled() {
    let id = iced::window::Id::unique();
    let f3 = iced::Event::Keyboard(keyboard::Event::KeyPressed {
        key: keyboard::Key::Named(Named::F3),
        modified_key: keyboard::Key::Named(Named::F3),
        physical_key: keyboard::key::Physical::Code(keyboard::key::Code::F3),
        location: keyboard::Location::Standard,
        modifiers: keyboard::Modifiers::empty(),
        text: None,
        repeat: false,
    });
    assert!(matches!(
        map_global_keyboard_event(f3.clone(), event::Status::Ignored, id),
        Some(Message::StepSearchMatch { forward: true })
    ));
    assert!(
        matches!(
            map_global_keyboard_event(f3, event::Status::Captured, id),
            Some(Message::StepSearchMatch { forward: true })
        ),
        "F3 must step search matches even while a Find/Replace text_input holds focus"
    );

    let shift_f3 = iced::Event::Keyboard(keyboard::Event::KeyPressed {
        key: keyboard::Key::Named(Named::F3),
        modified_key: keyboard::Key::Named(Named::F3),
        physical_key: keyboard::key::Physical::Code(keyboard::key::Code::F3),
        location: keyboard::Location::Standard,
        modifiers: keyboard::Modifiers::SHIFT,
        text: None,
        repeat: false,
    });
    assert!(matches!(
        map_global_keyboard_event(shift_f3, event::Status::Ignored, id),
        Some(Message::StepSearchMatch { forward: false })
    ));

    let ctrl_h = iced::Event::Keyboard(keyboard::Event::KeyPressed {
        key: keyboard::Key::Character("h".into()),
        modified_key: keyboard::Key::Character("h".into()),
        physical_key: keyboard::key::Physical::Code(keyboard::key::Code::KeyH),
        location: keyboard::Location::Standard,
        modifiers: keyboard::Modifiers::CTRL,
        text: None,
        repeat: false,
    });
    assert!(matches!(
        map_global_keyboard_event(ctrl_h.clone(), event::Status::Ignored, id),
        Some(Message::OpenSearchPanel { replace: true })
    ));
    assert!(
        map_global_keyboard_event(ctrl_h, event::Status::Captured, id).is_none(),
        "already-captured Ctrl+H from DocumentWidget must not double-fire"
    );
}

#[test]
fn context_undo_recomputes_active_search_matches_and_overlay() {
    let md = "# Part One\n\nPart links each part.\n";
    let (mut app, _dir) = boot_test_app(md);

    let _ = app.update(Message::OpenSearchPanel { replace: true });
    let _ = app.update(Message::SearchQueryChanged(r"\bpart\b".into()));
    let _ = app.update(Message::SearchReplacementChanged("piece".into()));
    assert_eq!(app.search.matches.len(), 3);

    // Replace all 3 matches atomically, then trigger ContextUndo once.
    let _ = app.update(Message::ReplaceAllSearchMatches);
    assert!(app.search.matches.is_empty());
    assert!(app.services.search_highlights.load().spans.is_empty());

    let _ = app.update(Message::ContextUndo);
    assert_eq!(
        app.search.matches.len(),
        3,
        "ContextUndo must recompute active search matches immediately"
    );
    assert_eq!(
        app.services.search_highlights.load().spans.len(),
        3,
        "ContextUndo must restore wgpu search highlight overlay spans immediately"
    );
}
