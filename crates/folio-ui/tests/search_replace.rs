use folio_core::{DocumentBuffer, EditorSession};
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::{FontLibrary, GlyphAtlas, ParagraphLayoutEngine, RasterMode, TypographyConfig};
use folio_ui::app::{
    FolioBootConfig, LeftDrawer, Message, SearchPanelMode, ShortcutContext, ShortcutDispatch,
    ShortcutOverlayState, map_global_shortcut,
};
use folio_ui::{
    DocumentFrameParams, FocusDimmingMode, FolioApp, FrameRenderResources, MatchAnchor,
    MatchMinimapHit, PaperTheme, SearchHighlightOverlay, SearchHighlightSpan, SpellFrameParams,
    UiBlockCache, build_document_frame, build_match_minimap_from_doc, compute_match_minimap_layout,
    hit_test_match_minimap,
};
use iced::Size;
use iced::keyboard::{self, key::Named};
use iced_test::Simulator;
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::sync::Arc;
use tempfile::tempdir;

fn boot_test_app_with_dict(
    markdown: &str,
    spell_dict: Arc<SpellDictionary>,
) -> (FolioApp, tempfile::TempDir) {
    let dir = tempdir().expect("tempdir");
    let doc_path = dir.path().join("essay.md");
    fs::write(&doc_path, markdown).expect("write markdown");
    let (app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: FontLibrary::load_default(),
        spell_dict,
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![doc_path],
        settings_path: Some(dir.path().join("settings.json")),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    (app, dir)
}

fn boot_test_app(markdown: &str) -> (FolioApp, tempfile::TempDir) {
    boot_test_app_with_dict(markdown, Arc::new(SpellDictionary::empty()))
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
    assert!(app.inspect_ui_state().panels.outline_open);
    assert_eq!(app.inspect_ui_state().left_drawer_tab, LeftDrawer::Search);
    assert_eq!(app.search.mode, SearchPanelMode::Find);
    assert_eq!(app.search.matches.len(), 3);
    assert_eq!(app.search.focused_idx, Some(0));

    {
        let mut sim_find = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim_find.find("1 / 3").is_ok());
        assert!(
            sim_find
                .find(iced_test::selector::id("match-step-prev"))
                .is_ok(),
            "Find-only mode must render the shared previous-match stepper button"
        );
        assert!(
            sim_find
                .find(iced_test::selector::id("match-step-next"))
                .is_ok(),
            "Find-only mode must render the shared next-match stepper button"
        );
        assert!(sim_find.find("Document map").is_ok());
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
    assert!(sim_replace.find("1 / 3").is_ok());
    assert!(
        sim_replace
            .find(iced_test::selector::id("search-preview-input"))
            .is_ok(),
        "Replace mode must render the editable replacement preview input"
    );
    assert!(sim_replace.find("Smart-case").is_ok());
    assert!(sim_replace.find("Document map").is_ok());
}

#[test]
fn spelling_drawer_shares_stepper_and_advances_on_first_next_click() {
    let dict = Arc::new(SpellDictionary::from_entries([
        ("philosophy", 1),
        ("ontology", 1),
        ("and", 1),
        ("the", 1),
        ("studies", 1),
    ]));
    let md = "The studies philosohy and ontolgy.";
    let (mut app, _dir) = boot_test_app_with_dict(md, dict);
    app.flush_background_workers_sync();
    assert_eq!(app.inspect_ui_state().spell_issue_count, 2);

    // 1. With Spelling drawer CLOSED, F7 (StepSpellingIssue forward) jumps to issue 0 ("philosohy", 1 / 2).
    let _ = app.update(Message::StepSpellingIssue { forward: true });
    let _ = app.update(Message::SelectLeftDrawer(LeftDrawer::Spelling));
    {
        let mut sim_f7 = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim_f7.find("1 / 2").is_ok());
        assert!(sim_f7.find("philosohy").is_ok());
    }

    // 2. Opening Spelling drawer directly shows 1 / 2 ("philosohy"); first Next click advances to 2 / 2 ("ontolgy").
    let (mut app2, _dir2) = boot_test_app_with_dict(
        md,
        Arc::new(SpellDictionary::from_entries([
            ("philosophy", 1),
            ("ontology", 1),
            ("and", 1),
            ("the", 1),
            ("studies", 1),
        ])),
    );
    app2.flush_background_workers_sync();
    let _ = app2.update(Message::SelectLeftDrawer(LeftDrawer::Spelling));

    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app2.view(),
        );
        assert!(sim.find("Live check active").is_ok());
        assert!(sim.find("1 / 2").is_ok());
        assert!(sim.find("philosohy").is_ok());
        assert!(sim.find("Document map").is_ok());
        assert!(
            sim.find(iced_test::selector::id("spelling-toggle-pause"))
                .is_ok()
        );
        assert!(
            sim.find(iced_test::selector::id("spelling-fix-all"))
                .is_ok()
        );
        assert!(
            sim.find(iced_test::selector::id("spelling-fix-focused"))
                .is_ok()
        );

        // Clicking the shared Next stepper button while 1 / 2 is already shown must advance to 2 / 2.
        let _ = sim.click(iced_test::selector::id("match-step-next"));
        for msg in sim.into_messages() {
            let _ = app2.update(msg);
        }
    }

    let mut sim_stepped = Simulator::with_size(
        iced::Settings::default(),
        Size::new(1280.0, 800.0),
        app2.view(),
    );
    assert!(
        sim_stepped.find("2 / 2").is_ok(),
        "Next click when Spelling drawer already displays 1 / 2 must step immediately to 2 / 2"
    );
    assert!(sim_stepped.find("ontolgy").is_ok());

    // 2. Pausing hides Fix / Fix All and shows Spellcheck paused + Enable.
    let _ = sim_stepped.click(iced_test::selector::id("spelling-toggle-pause"));
    for msg in sim_stepped.into_messages() {
        let _ = app2.update(msg);
    }
    let mut sim_paused = Simulator::with_size(
        iced::Settings::default(),
        Size::new(1280.0, 800.0),
        app2.view(),
    );
    assert!(sim_paused.find("Spellcheck paused").is_ok());
    assert!(sim_paused.find("Click Enable to resume checking").is_ok());
    assert!(sim_paused.find("Enable").is_ok());
    assert!(
        sim_paused
            .find(iced_test::selector::id("spelling-fix-all"))
            .is_err()
    );
    assert!(
        sim_paused
            .find(iced_test::selector::id("spelling-fix-focused"))
            .is_err()
    );
}

#[test]
fn search_preserves_custom_preview_edit_when_switching_inspector_tabs() {
    let md = "Cat sat beside cat.";
    let (mut app, _dir) = boot_test_app(md);

    let _ = app.update(Message::OpenSearchPanel { replace: true });
    let _ = app.update(Message::SearchQueryChanged("cat".into()));
    let _ = app.update(Message::SearchReplacementChanged("hound".into()));
    let _ = app.update(Message::SearchPreviewOverrideChanged("Panther".into()));

    let _ = app.update(Message::SelectLeftDrawer(LeftDrawer::Spelling));
    let _ = app.update(Message::SelectLeftDrawer(LeftDrawer::Search));
    assert_eq!(
        app.search.preview_override, "Panther",
        "switching inspector tabs without mutating the document must preserve custom preview edits"
    );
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
    assert_eq!(
        app.search.focused_match().expect("focused").matched_text,
        "CAT"
    );
    assert_eq!(app.search.preview_override, "HOUND");

    let _ = app.update(Message::SearchQueryChanged(r"(?P<n>\d+)-([a-z]+)".into()));
    let _ = app.update(Message::SearchReplacementChanged("$2(#${n})".into()));
    assert_eq!(app.search.matches.len(), 2);
    assert_eq!(app.search.preview_override, "alpha(#12)");

    // Switch back to `\bcat\b`: the ignored lowercase "cat" is STILL ignored, only "CAT" matches.
    let _ = app.update(Message::SearchQueryChanged(r"\bcat\b".into()));
    let _ = app.update(Message::SearchReplacementChanged("hound".into()));
    assert_eq!(app.search.matches.len(), 1);
    assert_eq!(
        app.search.focused_match().expect("focused").matched_text,
        "CAT"
    );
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
    assert_eq!(
        app.search.focused_match().expect("focused").matched_text,
        "cat"
    );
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

    let overlay = Arc::new(SearchHighlightOverlay::from_spans(
        1,
        vec![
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
    ));

    let params = DocumentFrameParams {
        viewport_width: 960.0,
        viewport_height: 700.0,
        scroll_y: 0.0,
        scale_factor: 1.0,
        theme: PaperTheme::PaperLight,
        surface: folio_ui::PaneSurface::Paper,
        typo: TypographyConfig::default(),
        raster_mode: RasterMode::Grayscale,
        focus_dimming: FocusDimmingMode::Off,
        focus_filter: folio_ui::FocusFilter::None,
        typewriter_scroll: false,
        show_page_breaks: false,
        ime_preedit: None,
        show_caret: false,
        drop_indicator_y: None,
        dragging_block: None,
        selected_blocks: BTreeSet::new(),
        image_dimensions: HashMap::new(),
        labels_epoch: 0,
        spell: SpellFrameParams::default(),
        search_highlights: Some(overlay),
        metadata_card_height_px: 0.0,
        screenplay_page_breaks: None,
        motion: Default::default(),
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
fn global_keyboard_mapper_routes_f3_f7_and_ctrl_search_shortcuts_synchronously() {
    let ctx = ShortcutContext {
        keymap_mode: folio_core::KeymapMode::Cua,
        overlay: ShortcutOverlayState::None,
    };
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
        map_global_shortcut(&f3, ctx),
        ShortcutDispatch::Intercept(Message::StepSearchMatch { forward: true })
    ));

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
        map_global_shortcut(&shift_f3, ctx),
        ShortcutDispatch::Intercept(Message::StepSearchMatch { forward: false })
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
        map_global_shortcut(&ctrl_h, ctx),
        ShortcutDispatch::Intercept(Message::OpenSearchPanel { replace: true })
    ));
    let ctrl_h_repeat = iced::Event::Keyboard(keyboard::Event::KeyPressed {
        key: keyboard::Key::Character("h".into()),
        modified_key: keyboard::Key::Character("h".into()),
        physical_key: keyboard::key::Physical::Code(keyboard::key::Code::KeyH),
        location: keyboard::Location::Standard,
        modifiers: keyboard::Modifiers::CTRL,
        text: None,
        repeat: true,
    });
    assert!(matches!(
        map_global_shortcut(&ctrl_h_repeat, ctx),
        ShortcutDispatch::Suppress
    ));

    let f7 = iced::Event::Keyboard(keyboard::Event::KeyPressed {
        key: keyboard::Key::Named(Named::F7),
        modified_key: keyboard::Key::Named(Named::F7),
        physical_key: keyboard::key::Physical::Code(keyboard::key::Code::F7),
        location: keyboard::Location::Standard,
        modifiers: keyboard::Modifiers::empty(),
        text: None,
        repeat: false,
    });
    assert!(matches!(
        map_global_shortcut(&f7, ctx),
        ShortcutDispatch::Intercept(Message::StepSpellingIssue { forward: true })
    ));

    let shift_f7 = iced::Event::Keyboard(keyboard::Event::KeyPressed {
        key: keyboard::Key::Named(Named::F7),
        modified_key: keyboard::Key::Named(Named::F7),
        physical_key: keyboard::key::Physical::Code(keyboard::key::Code::F7),
        location: keyboard::Location::Standard,
        modifiers: keyboard::Modifiers::SHIFT,
        text: None,
        repeat: false,
    });
    assert!(matches!(
        map_global_shortcut(&shift_f7, ctx),
        ShortcutDispatch::Intercept(Message::StepSpellingIssue { forward: false })
    ));

    // Wayland virtual keyboards may report Key::Unidentified while setting Physical::Code(F7).
    let physical_only_f7 = iced::Event::Keyboard(keyboard::Event::KeyPressed {
        key: keyboard::Key::Unidentified,
        modified_key: keyboard::Key::Unidentified,
        physical_key: keyboard::key::Physical::Code(keyboard::key::Code::F7),
        location: keyboard::Location::Standard,
        modifiers: keyboard::Modifiers::empty(),
        text: None,
        repeat: false,
    });
    assert!(matches!(
        map_global_shortcut(&physical_only_f7, ctx),
        ShortcutDispatch::Intercept(Message::StepSpellingIssue { forward: true })
    ));

    assert_eq!(folio_ui::kit::format_compact_badge_count(9_999), "9999");
    assert_eq!(folio_ui::kit::format_compact_badge_count(72_170), "72k");
    assert_eq!(folio_ui::kit::format_compact_badge_count(6_206_123), "6.2M");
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
    assert!(app.services.search_highlights.load().is_empty());

    let _ = app.update(Message::ContextUndo);
    assert_eq!(
        app.search.matches.len(),
        3,
        "ContextUndo must recompute active search matches immediately"
    );
    assert_eq!(
        app.services.search_highlights.load().len(),
        3,
        "ContextUndo must restore wgpu search highlight overlay spans immediately"
    );
}

#[test]
fn spelling_ignore_and_add_clear_curly_apostrophe_words_immediately() {
    let dict = Arc::new(SpellDictionary::from_entries([
        ("she", 1),
        ("was", 1),
        ("and", 1),
        ("so", 1),
    ]));
    let md = "She was hippie\u{2019}d and y\u{2019}all.";
    let (mut app, _dir) = boot_test_app_with_dict(md, dict);
    app.flush_background_workers_sync();
    assert_eq!(app.inspect_ui_state().spell_issue_count, 2);

    let _ = app.update(Message::IgnoreWordInSession("hippie\u{2019}d".into()));
    app.flush_background_workers_sync();
    assert_eq!(
        app.inspect_ui_state().spell_issue_count,
        1,
        "ignoring a curly-apostrophe word must clear it immediately"
    );

    let _ = app.update(Message::AddWordToDictionary("y\u{2019}all".into()));
    app.flush_background_workers_sync();
    assert_eq!(
        app.inspect_ui_state().spell_issue_count,
        0,
        "adding a curly-apostrophe word to personal dictionary must clear it immediately"
    );
}

#[test]
fn large_document_async_search_and_cancellable_replace_all_through_folio_app() {
    // 900 blocks crosses SYNC_SEARCH_BLOCK_THRESHOLD (512), exercising off-thread parallel waves
    // and async cancellable Replace All through the real FolioApp shell.
    let mut md = String::with_capacity(900 * 64);
    for i in 0..900 {
        if i % 100 == 0 {
            md.push_str(&format!("# Chapter {}\n\n", i / 100 + 1));
        } else if i % 3 == 0 {
            md.push_str(&format!("Cat watches block {i} and CAT listens.\n\n"));
        } else {
            md.push_str(&format!("Quiet prose paragraph {i} with no target.\n\n"));
        }
    }
    let (mut app, _dir) = boot_test_app(&md);

    let _ = app.update(Message::OpenSearchPanel { replace: true });
    let _ = app.update(Message::SearchQueryChanged(r"\bcat\b".into()));
    app.flush_background_workers_sync();
    assert!(!app.search.scanning);
    let expected_hits = app.search.matches.len();
    assert!(
        expected_hits > 500,
        "expected >500 matches, got {expected_hits}"
    );

    let _ = app.update(Message::SearchReplacementChanged("hound".into()));
    app.flush_background_workers_sync();
    assert_eq!(app.search.matches.len(), expected_hits);
    assert_eq!(app.search.preview_override, "Hound");

    // Start async Replace All, then cancel before draining WorkerEvents -> document unchanged!
    let _ = app.update(Message::ReplaceAllSearchMatches);
    assert!(app.search.replace_all_in_flight.is_some());
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(
            sim.find(iced_test::selector::id("search-replace-all-progress"))
                .is_ok(),
            "in-flight async Replace All must render the shared progress bar"
        );
        assert!(
            sim.find(iced_test::selector::id("search-cancel-replace-all"))
                .is_ok(),
            "in-flight async Replace All must show the Cancel button"
        );
    }
    let _ = app.update(Message::CancelReplaceAll);
    assert!(app.search.replace_all_in_flight.is_none());
    app.flush_background_workers_sync();
    assert_eq!(
        app.search.matches.len(),
        expected_hits,
        "cancelled Replace All must leave all matches intact"
    );

    // Start async Replace All and mutate the document mid-flight -> doc_version guard cancels it!
    let _ = app.update(Message::ReplaceAllSearchMatches);
    assert!(app.search.replace_all_in_flight.is_some());
    app.type_in_block_at(1, 0, "Edit ");
    app.flush_background_workers_sync();
    assert_eq!(
        app.search.matches.len(),
        expected_hits,
        "stale doc_version must prevent committing a Replace All batch"
    );

    // Run async Replace All cleanly -> all matches replaced in one atomic undoable edit!
    let _ = app.update(Message::ReplaceAllSearchMatches);
    app.flush_background_workers_sync();
    assert!(app.search.replace_all_in_flight.is_none());
    assert!(
        app.search.matches.is_empty(),
        "completed async Replace All must replace all matches"
    );

    // Single ContextUndo reverts every replacement atomically!
    let _ = app.update(Message::ContextUndo);
    app.flush_background_workers_sync();
    assert_eq!(
        app.search.matches.len(),
        expected_hits,
        "single undo must revert async Replace All atomically"
    );
}

fn sim_step(app: &mut FolioApp, drive: impl FnOnce(&mut Simulator<'_, Message>)) {
    let msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        drive(&mut sim);
        sim.into_messages().collect()
    };
    for msg in msgs {
        let _ = app.update(msg);
    }
}

#[test]
fn typing_in_search_inputs_after_editor_click_never_types_into_document() {
    if std::env::var_os("ICED_TEST_BACKEND").is_none() {
        // SAFETY: test-local initialization before constructing `Simulator`.
        unsafe {
            std::env::set_var("ICED_TEST_BACKEND", "tiny-skia");
        }
    }
    let md = "# Essay\n\nOriginal untouched body text.\n";
    let (mut app, _dir) = boot_test_app(md);
    let _ = app.update(Message::OpenSearchPanel { replace: true });

    // 1. Focus editor, then click Search query box and type real keyboard events.
    sim_step(&mut app, |sim| {
        let _ = sim.click(iced::Point::new(720.0, 140.0));
    });
    sim_step(&mut app, |sim| {
        let _ = sim.click(iced_test::selector::id("search-query-input"));
    });
    sim_step(&mut app, |sim| {
        let _ = sim.click(iced_test::selector::id("search-query-input"));
        sim.typewrite("untouched");
    });
    assert_eq!(app.search.query, "untouched");
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[1].1,
        "Original untouched body text.",
        "typing in the Search query box must NEVER insert characters into the document"
    );

    // 2. Re-focus editor, then click Replace input and type real keyboard events.
    sim_step(&mut app, |sim| {
        let _ = sim.click(iced::Point::new(720.0, 140.0));
    });
    sim_step(&mut app, |sim| {
        let _ = sim.click(iced_test::selector::id("search-replace-input"));
        sim.typewrite("altered");
    });
    assert_eq!(app.search.replacement, "altered");
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[1].1,
        "Original untouched body text.",
        "typing in the Replace box must NEVER insert characters into the document"
    );

    // 3. Open right-sidebar Bookmarks, focus editor, then click bookmarks-search and type.
    let _ = app.update(Message::SelectRightDrawer(
        folio_ui::RightDrawer::AllBookmarks,
    ));
    sim_step(&mut app, |sim| {
        let _ = sim.click(iced::Point::new(640.0, 140.0));
    });
    sim_step(&mut app, |sim| {
        let _ = sim.click(iced_test::selector::id("bookmarks-search"));
    });
    sim_step(&mut app, |sim| {
        let _ = sim.click(iced_test::selector::id("bookmarks-search"));
        sim.typewrite("heidegger");
    });
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[1].1,
        "Original untouched body text.",
        "typing in right-sidebar bookmarks-search must NEVER insert characters into the document"
    );

    // 4. Click back into the editor and type: characters land ONLY in the document.
    sim_step(&mut app, |sim| {
        let _ = sim.click(iced::Point::new(640.0, 140.0));
    });
    sim_step(&mut app, |sim| {
        let _ = sim.click(iced::Point::new(640.0, 140.0));
        sim.typewrite("Z");
    });
    assert_eq!(app.search.query, "untouched");
    assert_eq!(app.search.replacement, "altered");
    assert!(
        app.inspect_ui_state().active_doc_blocks[0].1.contains('Z')
            || app.inspect_ui_state().active_doc_blocks[1].1.contains('Z'),
        "clicking back into the editor must allow typing into the document again"
    );
}

#[test]
fn document_widget_native_focusable_handles_same_frame_right_sidebar_split_panes_and_sidebar_toggles()
 {
    if std::env::var_os("ICED_TEST_BACKEND").is_none() {
        // SAFETY: test-local initialization before constructing `Simulator`.
        unsafe {
            std::env::set_var("ICED_TEST_BACKEND", "tiny-skia");
        }
    }
    let md = "# Essay\n\nUntouched prose body.\n";
    let (mut app, _dir) = boot_test_app(md);
    let _ = app.update(Message::SelectRightDrawer(
        folio_ui::RightDrawer::AllBookmarks,
    ));

    // 1. Focus editor, then in ONE single Simulator batch click right-sidebar bookmarks-search
    //    AND type immediately (zero intermediate app.update round-trip!).
    let pane1 = app.inspect_ui_state().focused_pane.0;
    sim_step(&mut app, |sim| {
        assert!(
            sim.find(iced_test::selector::id(format!("doc-pane-{pane1}")))
                .is_ok(),
            "DocumentWidget must register its Focusable widget id via Widget::operate"
        );
        let _ = sim.click(iced_test::selector::id(format!(
            "workspace-pane-canvas-{pane1}"
        )));
    });
    sim_step(&mut app, |sim| {
        let _ = sim.click(iced_test::selector::id("bookmarks-search"));
        sim.typewrite("heidegger");
    });
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[1].1,
        "Untouched prose body.",
        "same-frame click + type in right-sidebar input must never leak into DocumentBuffer"
    );

    // 2. Click back into the editor, toggle Outline sidebar open and closed, and verify focus
    //    survives structural widget Tree recreation without losing keyboard input.
    sim_step(&mut app, |sim| {
        let _ = sim.click(iced_test::selector::id(format!(
            "workspace-pane-canvas-{pane1}"
        )));
    });
    sim_step(&mut app, |sim| {
        let _ = sim.click(iced_test::selector::id("titlebar-toggle-outline"));
    });
    let before = app.inspect_ui_state().active_doc_blocks;
    sim_step(&mut app, |sim| {
        sim.typewrite("Q");
    });
    assert_ne!(
        app.inspect_ui_state().active_doc_blocks,
        before,
        "editor focus must survive toggling the left sidebar without dropping keyboard input"
    );

    // 3. Split into two panes and click back and forth between them; each pane's outside-click
    //    compare_exchange must never clobber the sibling pane's newly acquired focus.
    let _ = app.update(Message::NewTabInPane(folio_ui::PaneId(pane1)));
    let _ = app.update(Message::TabDragStart(
        folio_ui::PaneId(pane1),
        1,
        "Untitled 2".into(),
    ));
    let _ = app.update(Message::TabDropOn(
        folio_ui::PaneId(pane1),
        folio_ui::DropZone::Right,
    ));
    let pane_ids: Vec<u64> = app
        .inspect_ui_state()
        .panes
        .iter()
        .map(|p| p.pane_id.0)
        .collect();
    assert_eq!(pane_ids.len(), 2);
    let (left_pane, right_pane) = (pane_ids[0], pane_ids[1]);

    // Click right pane and immediately type in the same batch; then click left pane and type.
    let right_before = app.inspect_ui_state().active_doc_blocks;
    sim_step(&mut app, |sim| {
        let _ = sim.click(iced_test::selector::id(format!(
            "workspace-pane-canvas-{right_pane}"
        )));
        sim.typewrite("R");
    });
    assert_eq!(app.inspect_ui_state().focused_pane.0, right_pane);
    assert_ne!(
        app.inspect_ui_state().active_doc_blocks,
        right_before,
        "clicking right split pane must focus it without left pane's blur clobbering it"
    );

    sim_step(&mut app, |sim| {
        let _ = sim.click(iced_test::selector::id(format!(
            "workspace-pane-canvas-{left_pane}"
        )));
    });
    let left_before = app.inspect_ui_state().active_doc_blocks;
    sim_step(&mut app, |sim| {
        sim.typewrite("L");
    });
    assert_eq!(app.inspect_ui_state().focused_pane.0, left_pane);
    assert_ne!(
        app.inspect_ui_state().active_doc_blocks,
        left_before,
        "clicking left split pane must focus it without right pane's blur clobbering it"
    );
}

#[test]
fn match_minimap_exact_pill_beats_neighbor_apron_widens_block_window_and_handles_sparse_spell_blocks()
{
    use folio_core::BlockData;
    use folio_spell::{DocSpellIssue, DocumentMinimap, MiniBlock, MiniWord};
    use folio_ui::{
        MatchMinimapHit, build_match_minimap_from_spell, hit_test_match_minimap,
    };

    // 1. Two adjacent highlighted words ("alpha" and "beta") sit 2.5 px apart, so Pill 0's +3.0 px
    // apron extends 0.5 px into Pill 1. Clicking 0.2 px inside Pill 1 MUST select Match(1), not Match(0).
    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::text("alpha beta"),
        BlockData::text("gamma delta"),
    ]);
    let anchors = vec![
        MatchAnchor {
            block_idx: 0,
            raw_range: 0..5,
        },
        MatchAnchor {
            block_idx: 0,
            raw_range: 6..10,
        },
        MatchAnchor {
            block_idx: 1,
            raw_range: 0..5,
        },
    ];
    let data = build_match_minimap_from_doc(&doc, &anchors);
    let layout = compute_match_minimap_layout(&data, 320.0);
    let p0 = layout.pills[0];
    let p1 = layout.pills[1];
    assert_eq!(p0.match_idx, Some(0));
    assert_eq!(p1.match_idx, Some(1));
    assert!(
        p0.x + p0.width + 3.0 > p1.x,
        "test requires Pill 0's +3px apron to overlap Pill 1's left edge"
    );
    assert_eq!(
        hit_test_match_minimap(&layout, p1.x + 0.2, p1.y + p1.height * 0.5),
        Some(MatchMinimapHit::Match(1)),
        "clicking inside Pill 1's left edge must select Match(1), not be stolen by Pill 0's apron"
    );

    // 2. Clicking at `b0.y_bot + 3.5` lies inside b1's 3.0 px top apron while `b0.y_bot + 4.0 >= local_y`:
    // the block search window must include block k+1 rather than returning None.
    let b0 = &layout.blocks[0];
    let b1 = &layout.blocks[1];
    let click_y = b0.y_bot + 3.5;
    assert!(
        click_y >= b1.y_top - 3.0 && click_y <= b0.y_bot + 4.0,
        "expected b0.y_bot+3.5 ({click_y}) inside b1 top apron (b1.y_top={})",
        b1.y_top
    );
    assert_eq!(
        hit_test_match_minimap(&layout, 200.0, click_y),
        Some(MatchMinimapHit::Block(1)),
        "click inside block 1's top apron must hit Block(1), not return None"
    );

    // 3. Sparse DocumentMinimap where block_idx >= minimap.blocks.len() must keep its spell issue clickable.
    let sparse_minimap = DocumentMinimap {
        blocks: vec![MiniBlock {
            block_idx: 4,
            is_heading: false,
            words: vec![MiniWord {
                len: 6,
                is_error: true,
                error_idx: 0,
            }]
            .into(),
        }],
    };
    let issues = vec![DocSpellIssue::spelling(4, 0..6, "tehxxx".into())];
    let mapped = build_match_minimap_from_spell(&sparse_minimap, &issues);
    assert_eq!(
        mapped.blocks[0].words[0].match_idx,
        Some(0),
        "sparse minimap block_idx >= blocks.len() must not lose its issue match_idx"
    );
}

fn test_frame_params(
    typo: TypographyConfig,
    overlay: Option<Arc<SearchHighlightOverlay>>,
) -> DocumentFrameParams {
    DocumentFrameParams {
        viewport_width: 960.0,
        viewport_height: 700.0,
        scroll_y: 0.0,
        scale_factor: 1.0,
        theme: PaperTheme::PaperLight,
        surface: folio_ui::PaneSurface::Paper,
        typo,
        raster_mode: RasterMode::Grayscale,
        focus_dimming: FocusDimmingMode::Off,
        focus_filter: folio_ui::FocusFilter::None,
        typewriter_scroll: false,
        show_page_breaks: false,
        ime_preedit: None,
        show_caret: false,
        drop_indicator_y: None,
        dragging_block: None,
        selected_blocks: BTreeSet::new(),
        image_dimensions: HashMap::new(),
        labels_epoch: 0,
        spell: SpellFrameParams::default(),
        search_highlights: overlay,
        metadata_card_height_px: 0.0,
        screenplay_page_breaks: None,
        motion: Default::default(),
    }
}

fn glyph_quads_inside<'a>(
    quads: &'a [folio_ui::GpuQuad],
    rect: &folio_ui::GpuQuad,
) -> Vec<&'a folio_ui::GpuQuad> {
    quads
        .iter()
        .filter(|q| {
            let cx = q.pos_size[0] + q.pos_size[2] * 0.5;
            let cy = q.pos_size[1] + q.pos_size[3] * 0.5;
            q.kind != 0
                && cx >= rect.pos_size[0]
                && cx <= rect.pos_size[0] + rect.pos_size[2]
                && cy >= rect.pos_size[1]
                && cy <= rect.pos_size[1] + rect.pos_size[3]
        })
        .collect()
}

#[test]
fn regression_focused_search_highlight_aligns_to_glyphs_and_sets_glyph_bg() {
    use folio_core::project_block_data;

    let para = "\u{201C}Start\u{201D} \u{2014} *note* `code` [@smith2020] phenomenology plus [@phenomenology].";
    let md = format!(
        "{para}\n\n```rust\nlet phenomenology = 1;\n```\n\n| Term | Note |\n| --- | --- |\n| phenomenology | cell |\n"
    );
    let mut doc = DocumentBuffer::from_markdown(&md);
    let session = EditorSession::new();
    let mut layout = ParagraphLayoutEngine::new(FontLibrary::load_default());
    let mut atlas = GlyphAtlas::new(1024, 1024);
    let block_cache = UiBlockCache::new();
    let typo = TypographyConfig::default();

    let target_start = para.find(" phenomenology").unwrap() + 1;
    let target_end = target_start + "phenomenology".len();
    let cite_start = para.find("[@phenomenology]").unwrap();
    let code_text = doc.block(1).data.editable_text().into_owned();
    let code_start = code_text.find("phenomenology").unwrap();
    let table_text = doc.block(2).data.editable_text().into_owned();
    let table_start = table_text.find("phenomenology").unwrap();

    let overlay = Arc::new(SearchHighlightOverlay::from_spans_at_version(
        1,
        doc.version(),
        vec![
            SearchHighlightSpan {
                block_idx: 0,
                raw_range: target_start..target_end,
                is_focused: true,
            },
            SearchHighlightSpan {
                block_idx: 0,
                raw_range: (cite_start + 2)..(cite_start + "[@phenomenology]".len() - 1),
                is_focused: false,
            },
            SearchHighlightSpan {
                block_idx: 1,
                raw_range: code_start..(code_start + "phenomenology".len()),
                is_focused: false,
            },
            SearchHighlightSpan {
                block_idx: 2,
                raw_range: table_start..(table_start + "phenomenology".len()),
                is_focused: false,
            },
        ],
    ));
    let params = test_frame_params(typo.clone(), Some(overlay));
    let resolve_cite = |items: &[folio_core::CitationToken]| {
        if items.first().is_some_and(|i| i.key == "phenomenology") {
            Some("(Phenomenology!)".to_owned())
        } else {
            Some("(Smith 2020)".to_owned())
        }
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
        resolve_cite,
    );

    let p = PaperTheme::PaperLight.palette();
    let block0_rect = frame.block_rects[0];
    let proj0 = project_block_data(&doc.block(0).data, None, resolve_cite);
    let laid0 = layout.layout_projection(&proj0, &typo);
    let disp_target = proj0.raw_range_to_display_range(target_start..target_end);
    assert_eq!(&proj0.display_text[disp_target.clone()], "phenomenology");

    let target_glyphs: Vec<_> = laid0
        .lines
        .iter()
        .flat_map(|l| l.glyphs.iter())
        .filter(|g| {
            g.display_byte_range.start < disp_target.end
                && g.display_byte_range.end > disp_target.start
        })
        .collect();
    assert_eq!(target_glyphs.len(), "phenomenology".len());
    let expected_x0 = block0_rect.x + target_glyphs.first().unwrap().x;
    let expected_x1 =
        block0_rect.x + target_glyphs.last().unwrap().x + target_glyphs.last().unwrap().advance;

    let focus_quads: Vec<_> = frame
        .quads
        .iter()
        .filter(|q| q.kind == 0 && q.fg_color == p.search_focus_match)
        .collect();
    assert_eq!(focus_quads.len(), 1);
    let fq = focus_quads[0];
    assert!((fq.pos_size[0] - expected_x0).abs() <= 0.5);
    assert!(((fq.pos_size[0] + fq.pos_size[2]) - expected_x1).abs() <= 0.5);

    let focused_glyphs = glyph_quads_inside(&frame.quads, fq);
    assert!(focused_glyphs.len() >= 10);
    for gq in focused_glyphs {
        assert_eq!(gq.bg_color, p.search_focus_match);
    }

    // Fenced code block and inactive GFM table matches both emit search_match rects + glyph bg.
    for block_idx in [1usize, 2usize] {
        let br = frame.block_rects[block_idx];
        let match_quad = frame
            .quads
            .iter()
            .find(|q| {
                q.kind == 0
                    && q.fg_color == p.search_match
                    && q.pos_size[1] >= br.y
                    && q.pos_size[1] < br.y + br.height
            })
            .expect("expected search_match quad in block");
        let glyphs = glyph_quads_inside(&frame.quads, match_quad);
        assert!(!glyphs.is_empty());
        for gq in glyphs {
            assert_eq!(gq.bg_color, p.search_match);
        }
    }
}

#[test]
fn regression_search_highlight_overlay_guards_stale_doc_version() {
    let mut doc = DocumentBuffer::from_markdown("The phenomenology of perception.");
    let session = EditorSession::new();
    let mut layout = ParagraphLayoutEngine::new(FontLibrary::load_default());
    let mut atlas = GlyphAtlas::new(1024, 1024);
    let block_cache = UiBlockCache::new();
    let v1 = doc.version();
    let overlay = Arc::new(SearchHighlightOverlay::from_spans_at_version(
        1,
        v1,
        vec![SearchHighlightSpan {
            block_idx: 0,
            raw_range: 4..17,
            is_focused: true,
        }],
    ));
    assert!(overlay.matches_snapshot(1, v1));

    doc.replace_range(
        folio_core::DocPos::new(0, 0)..folio_core::DocPos::new(0, 4),
        "",
        folio_core::DocPos::new(0, 0),
    );
    let v2 = doc.version();
    assert_ne!(v1, v2);
    assert!(!overlay.matches_snapshot(1, v2));

    let params = test_frame_params(TypographyConfig::default(), Some(overlay));
    let stale_frame = build_document_frame(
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
    assert_eq!(
        stale_frame
            .quads
            .iter()
            .filter(|q| q.kind == 0
                && (q.fg_color == p.search_focus_match || q.fg_color == p.search_match))
            .count(),
        0,
        "stale search highlight overlay from an older doc_version must emit zero highlight quads"
    );

    let (mut app, _dir) = boot_test_app("The phenomenology of perception.");
    let _ = app.update(Message::OpenSearchPanel { replace: false });
    let _ = app.update(Message::SearchQueryChanged("phenomenology".into()));
    let active_id = app.inspect_ui_state().active_doc_id.unwrap();
    let expected_ver = app.services.search_cache.snapshot().meta.doc_version;
    assert!(expected_ver > 0);
    let published = app.services.search_highlights.load_full();
    assert_eq!(published.doc_id, active_id.0);
    assert_eq!(published.doc_version, expected_ver);
    assert!(published.matches_snapshot(active_id.0, expected_ver));
}
