use folio_core::{BlockData, DocumentBuffer};
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::FontLibrary;
use folio_ui::BlockMatchRun;
use folio_ui::FolioApp;
use folio_ui::app::{FolioBootConfig, LeftDrawer, Message};
use folio_ui::doc_map::{
    DocumentMapCamera, DocumentMapHit, DocumentMapItemVisual, DocumentMapMatches,
    DocumentMapSource, DocumentMapViewport, WordPillLru, build_document_map,
    compute_document_map_drop_target, compute_document_map_layout, compute_viewport_camera_frame,
    ellipsize_heading_for_width, focused_document_map_y, hit_test_document_map,
    hit_test_document_map_drag_source, viewport_bracket_y_range, viewport_handle_drag_to_fraction,
    viewport_handle_hit_rect,
};
use folio_ui::match_review::MatchAnchor;
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::sync::Arc;
use tempfile::tempdir;

fn sample_rich_document() -> DocumentBuffer {
    DocumentBuffer::from_blocks(vec![
        BlockData::heading(1, "Embodied Perception"),
        BlockData::text("Classical epistemology treats sight as a detached mirror."),
        BlockData::quote("The body is our general medium for having a world."),
        BlockData::heading(2, "1. The Modal Turn"),
        BlockData::text("Once spatial depth is built from action, perception shifts."),
        BlockData::bullet_item("First phenomenological clue."),
        BlockData::numbered_item("Second formal consequence."),
        BlockData::code("rust", "fn see() {\n    let x = 1;\n    let y = 2;\n}"),
        BlockData::latex(r"\forall x (Perceives(x) \to Acts(x))"),
        BlockData::heading(3, "1.1 Experimental Matrix"),
        BlockData::Table {
            headers: vec!["Trial".into(), "Depth".into(), "Error".into()],
            rows: vec![
                vec!["A".into(), "1.2".into(), "0.1".into()],
                vec!["B".into(), "2.4".into(), "0.2".into()],
            ],
            raw_edit: None,
        },
        BlockData::Image {
            alt: "Diagram".into(),
            path: "diagram.png".into(),
            raw_edit: None,
        },
        BlockData::Divider,
        BlockData::heading(2, "2. Objections"),
        BlockData::text("A computationalist replies that internal models suffice."),
        BlockData::bibliography_entry(
            "merleau1945",
            "Merleau-Ponty, Maurice. *Phenomenology of Perception*.",
        ),
    ])
}

fn heading_text_x(item: &folio_ui::doc_map::DocumentMapItem, expected_level: u8) -> f32 {
    match &item.visual {
        DocumentMapItemVisual::Heading {
            level,
            text_x,
            has_children,
            ..
        } => {
            assert_eq!(*level, expected_level);
            assert!(*has_children);
            *text_x
        }
        other => panic!("expected H{expected_level} heading, got {other:?}"),
    }
}

fn assert_rich_non_prose_shapes(items: &[folio_ui::doc_map::DocumentMapItem]) {
    assert!(matches!(items[2].visual, DocumentMapItemVisual::Quote));
    assert!(matches!(
        items[5].visual,
        DocumentMapItemVisual::BulletItem { .. }
    ));
    assert!(matches!(
        items[6].visual,
        DocumentMapItemVisual::NumberedItem { .. }
    ));
    assert!(matches!(
        items[7].visual,
        DocumentMapItemVisual::Code { line_count: 4, .. }
    ));
    assert!(matches!(
        items[8].visual,
        DocumentMapItemVisual::Latex { .. }
    ));
    assert!(matches!(
        items[10].visual,
        DocumentMapItemVisual::Table {
            rows: 2,
            cols: 3,
            ..
        }
    ));
    assert!(
        matches!(items[11].visual, DocumentMapItemVisual::Image { width, height, .. } if width > height)
    );
    assert!(matches!(
        items[12].visual,
        DocumentMapItemVisual::Divider { .. }
    ));
    assert!(matches!(
        items[15].visual,
        DocumentMapItemVisual::BibliographyEntry
    ));
}

#[test]
fn document_map_lays_out_all_block_types_with_distinct_geometric_shapes_and_hierarchy() {
    let doc = sample_rich_document();
    let aspects = HashMap::from([("diagram.png".to_owned(), 200u16)]);
    let data = build_document_map(&doc, &[], &aspects);
    let layout = compute_document_map_layout(&data, &BTreeSet::new(), 296.0);

    assert_eq!(layout.items.len(), doc.block_count());
    assert!(layout.total_height > 150.0);
    for pair in layout.items.windows(2) {
        assert!(pair[0].y_bot > pair[0].y_top && pair[1].y_top >= pair[0].y_bot);
    }

    let h1_x = heading_text_x(&layout.items[0], 1);
    let h2_x = heading_text_x(&layout.items[3], 2);
    let h3_x = heading_text_x(&layout.items[9], 3);
    assert!(
        h1_x < h2_x && h2_x < h3_x,
        "headings must indent hierarchically: {h1_x}, {h2_x}, {h3_x}"
    );

    assert_rich_non_prose_shapes(&layout.items);
    assert!(layout.pills.iter().all(|p| p.match_idx.is_none()));
}

#[test]
fn document_map_collapses_heading_subtrees_tracks_hidden_matches_and_hit_tests_chevrons() {
    let doc = sample_rich_document();
    let h2_modal_id = doc.block(3).id;
    let h2_objections_idx = 13usize;

    // Place matches inside section 1 (block 4 prose and block 10 table) and section 2 (block 14).
    let anchors = vec![
        MatchAnchor {
            block_idx: 4,
            raw_range: 41..51,
        },
        MatchAnchor {
            block_idx: 10,
            raw_range: 0..5,
        },
        MatchAnchor {
            block_idx: 14,
            raw_range: 2..17,
        },
    ];
    let data = build_document_map(&doc, &anchors, &HashMap::new());

    let mut collapsed = BTreeSet::new();
    collapsed.insert(h2_modal_id);
    let layout = compute_document_map_layout(&data, &collapsed, 296.0);

    // Blocks 4..=12 (including child H3, table, image, divider) must be hidden under collapsed H2.
    let visible_indices: Vec<usize> = layout.items.iter().map(|i| i.block_idx).collect();
    assert_eq!(visible_indices, vec![0, 1, 2, 3, h2_objections_idx, 14, 15]);

    // Collapsed H2 must report both hidden matches and cover blocks 3..13.
    let h2_item = &layout.items[3];
    assert_eq!(h2_item.block_idx, 3);
    assert_eq!(h2_item.covered_block_end, h2_objections_idx);
    let (chevron_x, text_x) = match &h2_item.visual {
        DocumentMapItemVisual::Heading {
            collapsed,
            chevron_x,
            text_x,
            collapsed_match_count,
            collapsed_first_match,
            ..
        } => {
            assert!(*collapsed);
            assert_eq!(*collapsed_match_count, 2);
            assert_eq!(*collapsed_first_match, Some(0));
            (*chevron_x, *text_x)
        }
        other => panic!("expected collapsed heading, got {other:?}"),
    };

    // Clicking anywhere on a collapsible heading row (chevron OR title) toggles collapse.
    let mid_y = (h2_item.y_top + h2_item.y_bot) * 0.5;
    assert_eq!(
        hit_test_document_map(&layout, chevron_x + 4.0, mid_y, false),
        Some(DocumentMapHit::ToggleCollapse(h2_modal_id))
    );
    assert_eq!(
        hit_test_document_map(&layout, text_x + 20.0, mid_y, false),
        Some(DocumentMapHit::ToggleCollapse(h2_modal_id))
    );
    assert_eq!(
        hit_test_document_map(&layout, text_x + 20.0, mid_y, true),
        Some(DocumentMapHit::ToggleCollapse(h2_modal_id))
    );

    // Focusing hidden match 1 (inside collapsed table) resolves its scroll Y to the collapsed H2.
    let y = focused_document_map_y(&data, &collapsed, 1, 296.0);
    assert_eq!(y, Some(h2_item.y_top));
}

#[test]
fn document_map_hit_tests_non_prose_blocks_and_respects_monochrome_outline_mode() {
    let doc = sample_rich_document();
    let anchors = vec![
        MatchAnchor {
            block_idx: 8,
            raw_range: 0..7,
        }, // match in LaTeX block
        MatchAnchor {
            block_idx: 10,
            raw_range: 0..5,
        }, // match in Table block
    ];
    let data = build_document_map(&doc, &anchors, &HashMap::new());
    let layout = compute_document_map_layout(&data, &BTreeSet::new(), 296.0);

    let latex_item = &layout.items[8];
    let latex_y = (latex_item.y_top + latex_item.y_bot) * 0.5;
    let table_item = &layout.items[10];
    let table_y = (table_item.y_top + table_item.y_bot) * 0.5;
    let img_item = &layout.items[11];
    let img_y = (img_item.y_top + img_item.y_bot) * 0.5;

    // With highlights active (Search/Spelling), clicking a matched LaTeX/Table selects the match.
    assert_eq!(
        hit_test_document_map(&layout, 60.0, latex_y, true),
        Some(DocumentMapHit::Match(0))
    );
    assert_eq!(
        hit_test_document_map(&layout, 60.0, table_y, true),
        Some(DocumentMapHit::Match(1))
    );
    // Clicking an unmatched Image jumps to the image block.
    assert_eq!(
        hit_test_document_map(&layout, 60.0, img_y, true),
        Some(DocumentMapHit::Block(11))
    );

    // In monochrome Outline mode (`show_highlights = false`), clicks always navigate to blocks.
    assert_eq!(
        hit_test_document_map(&layout, 60.0, latex_y, false),
        Some(DocumentMapHit::Block(8))
    );
}

#[test]
fn document_map_supports_headingless_documents_at_base_indent() {
    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::text("First paragraph without any headings."),
        BlockData::text("Second paragraph continuing the thought."),
        BlockData::quote("An embedded quotation with no heading above it."),
    ]);
    let data = build_document_map(&doc, &[], &HashMap::new());
    let layout = compute_document_map_layout(&data, &BTreeSet::new(), 296.0);

    assert_eq!(layout.items.len(), 3);
    assert!(!layout.pills.is_empty());
    // First pill of block 0 sits right at base left padding (13 px for the draggable blue left
    // viewport border, with no wasted heading indentation).
    let first_pill_x = layout.pills[layout.items[0].pill_start].x;
    assert!(
        (first_pill_x - 13.0).abs() < 0.5,
        "headingless doc should start at base left margin (13 px), got {first_pill_x}"
    );
}

#[test]
fn document_map_drag_source_and_drop_target_support_blocks_and_heading_subtrees() {
    let doc = sample_rich_document();
    let data = build_document_map(&doc, &[], &HashMap::new());
    let layout = compute_document_map_layout(&data, &BTreeSet::new(), 296.0);

    // Dragging H2 "1. The Modal Turn" (block 3) drags its entire subtree 3..13 even when expanded.
    let h2_item = &layout.items[3];
    let h2_mid = (h2_item.y_top + h2_item.y_bot) * 0.5;
    let h2_range = hit_test_document_map_drag_source(&layout, h2_mid).expect("h2 drag range");
    assert_eq!(h2_range, 3..13);

    // Dropping inside its own subtree (e.g. onto H3 at block 9) is a no-op -> None.
    let h3_mid = (layout.items[9].y_top + layout.items[9].y_bot) * 0.5;
    assert!(
        compute_document_map_drop_target(&layout, &h2_range, h3_mid).is_none(),
        "dropping a heading inside its own subtree must be suppressed"
    );

    // Dropping below block 14 ("2. Objections" body) targets gap 15 (before BibliographyEntry).
    let obj_body = &layout.items[14];
    let drop_after_obj = compute_document_map_drop_target(&layout, &h2_range, obj_body.y_bot + 1.0)
        .expect("drop after objections");
    assert_eq!(drop_after_obj.target_gap, 15);

    // Auto-generated BibliographyEntry (block 15) is read-only and non-draggable.
    let bib_mid = (layout.items[15].y_top + layout.items[15].y_bot) * 0.5;
    assert!(hit_test_document_map_drag_source(&layout, bib_mid).is_none());

    // Dragging a single paragraph (block 4) targets gap 6 when dropped below block 5.
    let para_mid = (layout.items[4].y_top + layout.items[4].y_bot) * 0.5;
    let para_range = hit_test_document_map_drag_source(&layout, para_mid).expect("para range");
    assert_eq!(para_range, 4..5);
    let drop_below_5 =
        compute_document_map_drop_target(&layout, &para_range, layout.items[5].y_bot + 1.0)
            .expect("drop below bullet");
    assert_eq!(drop_below_5.target_gap, 6);

    // Viewport bracket bounds track visible block ranges accurately.
    let vp_bounds = viewport_bracket_y_range(&layout, &(3..6)).expect("vp bracket");
    assert_eq!(vp_bounds.0, layout.items[3].y_top);
    assert_eq!(vp_bounds.1, layout.items[5].y_bot);
}

#[test]
fn document_map_centers_clicked_block_reorders_sections_and_scrolls_viewport_from_wheel() {
    let mut md = String::from("# Section One\n\n");
    for i in 0..18 {
        md.push_str(&format!(
            "Paragraph {i} explores long-form manuscript navigation and centering.\n\n"
        ));
    }
    md.push_str("## Section Two\n\nSecond section opening paragraph.\n\nSecond section closing paragraph.\n");

    let dir = tempdir().expect("tempdir");
    let doc_path = dir.path().join("long.md");
    fs::write(&doc_path, &md).expect("write long.md");
    let (mut app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: FontLibrary::load_default(),
        spell_dict: Arc::new(SpellDictionary::empty()),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![doc_path],
        settings_path: Some(dir.path().join("settings.json")),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    let _ = app.update(Message::ToggleOutline);

    // Give every block explicit measured heights and a realistic viewport height.
    let (block_10_y, block_10_h, section_two_id) = {
        let tab = app.tab_models.values_mut().next().expect("tab");
        tab.last_viewport_height = 600.0;
        let doc_handle = tab.doc.clone();
        doc_handle.edit(folio_core::EditOrigin::DerivedLayout, |doc| {
            for i in 0..doc.block_count() {
                let g = doc.block(i).generation;
                doc.apply_measured_height(i, g, 80.0);
            }
            (
                doc.block_y_offset(10),
                f64::from(doc.block(10).height()),
                doc.block(19).id,
            )
        })
    };

    // 1. Clicking block 10 centers it vertically in the 600 px viewport.
    let _ = app.update(Message::JumpToBlock(10));
    let scroll_after_jump = app.tab_models.values().next().expect("tab").scroll_y;
    let expected_centered =
        block_10_y + f64::from(folio_ui::DOCUMENT_TOP_PADDING_PX) + block_10_h * 0.5 - 300.0;
    assert!(
        (scroll_after_jump - expected_centered).abs() < 1.0,
        "clicking a block must center it: got {scroll_after_jump}, expected {expected_centered}"
    );

    // 2. Scroll wheel on the document map moves the active pane's viewport scroll_y.
    let _ = app.update(Message::ScrollActivePaneFromMap { delta_y: 162.0 });
    let scroll_after_wheel = app.tab_models.values().next().expect("tab").scroll_y;
    assert!(
        (scroll_after_wheel - (scroll_after_jump + 162.0)).abs() < 1.0,
        "wheel scroll on document map must move the viewport window"
    );

    // 3. Collapse Section Two, drag it to top (gap 0): stays collapsed and moves whole subtree!
    let _ = app.update(Message::ToggleDocumentMapSection(section_two_id));
    let _ = app.update(Message::MoveDocumentMapBlocks {
        range: 19..22,
        target_gap: 0,
    });
    let state = app.inspect_ui_state();
    assert_eq!(state.active_doc_blocks[0].1, "Section Two");
    assert_eq!(
        state.active_doc_blocks[1].1,
        "Second section opening paragraph."
    );
    assert_eq!(
        state.active_doc_blocks[2].1,
        "Second section closing paragraph."
    );
    assert_eq!(state.active_doc_blocks[3].1, "Section One");
    let still_collapsed = app
        .documents
        .values()
        .next()
        .expect("doc")
        .collapsed_headings
        .contains(&section_two_id);
    assert!(
        still_collapsed,
        "dragging a collapsed heading must preserve its collapsed state via stable block ID"
    );
}

#[test]
fn document_map_ellipsizes_long_headings_onto_one_clean_line() {
    assert_eq!(
        ellipsize_heading_for_width("Short Title", 240.0, 11.5),
        "Short Title"
    );
    let long_h1 = "Chapter 1: Foundations of Structure and Perception";
    let truncated = ellipsize_heading_for_width(long_h1, 210.0, 11.5);
    assert!(
        truncated.ends_with('…'),
        "long heading must truncate with trailing ellipsis, got {truncated:?}"
    );
    assert!(truncated.len() < long_h1.len());
    assert!(
        !truncated.ends_with(" …"),
        "ellipsized heading must trim trailing whitespace before ellipsis"
    );
}

#[test]
fn virtualized_document_map_handles_fifty_thousand_blocks_with_bounded_lru_and_log_queries() {
    let mut blocks = Vec::with_capacity(50_000);
    for i in 0..50_000 {
        if i % 250 == 0 {
            blocks.push(BlockData::heading(1, format!("Chapter {}", i / 250 + 1)));
        } else if i % 50 == 0 {
            blocks.push(BlockData::heading(2, format!("Section {i}")));
        } else {
            blocks.push(BlockData::text(format!(
                "Paragraph {i} examining embodied perception and phenomenology."
            )));
        }
    }
    let doc = DocumentBuffer::from_blocks(blocks);
    let spans: Vec<folio_core::SearchMatchSpan> = (0..50_000u32)
        .step_by(100)
        .map(|b| folio_core::SearchMatchSpan {
            block_idx: b,
            start: 0,
            end: 5,
        })
        .collect();
    let runs: Vec<BlockMatchRun> = spans
        .iter()
        .enumerate()
        .map(|(i, s)| BlockMatchRun {
            block_idx: s.block_idx,
            first_match: i as u32,
            count: 1,
        })
        .collect();

    let source = DocumentMapSource {
        snapshot: doc.snapshot(),
        matches: Arc::new(DocumentMapMatches::from_search(
            Arc::new(spans),
            Arc::new(runs),
            1,
        )),
        secondary_matches: Arc::new(DocumentMapMatches::default()),
        image_aspects: Arc::new(HashMap::new()),
        doc_id: 1,
        doc_version: doc.version(),
        ..DocumentMapSource::empty()
    };
    assert!(source.is_virtual_regime());

    let mut lru = WordPillLru::new();
    let collapsed = BTreeSet::new();
    let ed_vp_h = 700.0_f64;
    let max_scroll = (doc.total_height() - ed_vp_h + 200.0).max(0.0);
    let top_frame = compute_viewport_camera_frame(
        &source,
        &collapsed,
        DocumentMapViewport {
            width: 296.0,
            height: 600.0,
            camera: DocumentMapCamera {
                editor_scroll_y: 0.0,
                editor_viewport_h: ed_vp_h,
            },
        },
        &mut lru,
    );
    let mid_frame = compute_viewport_camera_frame(
        &source,
        &collapsed,
        DocumentMapViewport {
            width: 296.0,
            height: 600.0,
            camera: DocumentMapCamera {
                editor_scroll_y: max_scroll * 0.5,
                editor_viewport_h: ed_vp_h,
            },
        },
        &mut lru,
    );
    let bot_frame = compute_viewport_camera_frame(
        &source,
        &collapsed,
        DocumentMapViewport {
            width: 296.0,
            height: 600.0,
            camera: DocumentMapCamera {
                editor_scroll_y: max_scroll,
                editor_viewport_h: ed_vp_h,
            },
        },
        &mut lru,
    );

    // Deterministic algorithmic O(viewport) work bound across all 50,000 blocks
    // (replaces flaky wall-clock millisecond assertions under debug/CI load).
    let max_visible_window_items = ((600.0_f32 / 8.0).ceil() as usize) + 64;
    for frame in [&top_frame, &mid_frame, &bot_frame] {
        assert!(
            !frame.layout.items.is_empty() && frame.layout.items.len() <= max_visible_window_items,
            "virtual frame must stay O(viewport) (<= {max_visible_window_items} items), got {}",
            frame.layout.items.len()
        );
        assert!(frame.scrollable);
        let (b_top, b_bot) = frame.viewport_bracket.expect("viewport bracket");
        assert!(b_bot > b_top);
        assert!(b_top >= 0.0 && b_bot <= 600.0);
        for pair in frame.layout.items.windows(2) {
            assert!(
                pair[1].y_top >= pair[0].y_bot,
                "virtual frame items must never overlap"
            );
            assert!(pair[1].block_idx > pair[0].block_idx);
        }
    }
    assert!(
        lru.len() <= 256,
        "WordPillLru must stay bounded <= 256 entries, got {}",
        lru.len()
    );
    assert_eq!(top_frame.layout.items[0].block_idx, 0);
    assert!((top_frame.layout.items[0].y_top - 10.0).abs() < 0.5);
    assert!(
        mid_frame.layout.items[0].block_idx > 10_000
            && mid_frame.layout.items[0].block_idx < 40_000
    );
    assert_eq!(
        bot_frame.layout.items.last().expect("bot last").block_idx,
        49_999,
        "scrolling to bottom of virtual map must pin the final block"
    );
    assert!(
        (bot_frame.layout.items.last().expect("bot last").y_bot - 590.0).abs() < 0.5,
        "final block must pin cleanly to viewport_height - PAD_Y"
    );
}

#[test]
fn collapsed_headings_skip_subtrees_in_both_upward_and_downward_camera_walks() {
    let mut blocks = Vec::with_capacity(2_000);
    for i in 0..2_000 {
        if i % 250 == 0 {
            blocks.push(BlockData::heading(1, format!("Chapter {}", i / 250 + 1)));
        } else {
            blocks.push(BlockData::text(format!(
                "Paragraph {i} examining embodied perception and phenomenology."
            )));
        }
    }
    let doc = DocumentBuffer::from_blocks(blocks);
    let spans: Vec<folio_core::SearchMatchSpan> = (0..2_000u32)
        .step_by(100)
        .map(|b| folio_core::SearchMatchSpan {
            block_idx: b,
            start: 0,
            end: 5,
        })
        .collect();
    let runs: Vec<BlockMatchRun> = spans
        .iter()
        .enumerate()
        .map(|(i, s)| BlockMatchRun {
            block_idx: s.block_idx,
            first_match: i as u32,
            count: 1,
        })
        .collect();
    let source = DocumentMapSource {
        snapshot: doc.snapshot(),
        matches: Arc::new(DocumentMapMatches::from_search(
            Arc::new(spans),
            Arc::new(runs),
            1,
        )),
        secondary_matches: Arc::new(DocumentMapMatches::default()),
        image_aspects: Arc::new(HashMap::new()),
        doc_id: 2,
        doc_version: doc.version(),
        ..DocumentMapSource::empty()
    };
    let mut lru = WordPillLru::new();
    let ed_vp_h = 700.0_f64;

    // Collapsing Chapter 1 (block 0..250) hides its 249 children and reports its 2 hidden matches.
    let mut col = BTreeSet::new();
    col.insert(doc.block(0).id);
    let col_frame = compute_viewport_camera_frame(
        &source,
        &col,
        DocumentMapViewport {
            width: 296.0,
            height: 600.0,
            camera: DocumentMapCamera {
                editor_scroll_y: 0.0,
                editor_viewport_h: ed_vp_h,
            },
        },
        &mut lru,
    );
    assert_eq!(col_frame.layout.items[0].block_idx, 0);
    assert_eq!(col_frame.layout.items[0].covered_block_end, 250);
    assert_eq!(col_frame.layout.items[1].block_idx, 250);
    if let DocumentMapItemVisual::Heading {
        collapsed: true,
        collapsed_match_count,
        ..
    } = col_frame.layout.items[0].visual
    {
        // Matches inside 1..250 are at blocks 100 and 200 -> 2 hidden matches.
        assert_eq!(collapsed_match_count, 2);
    } else {
        panic!("expected collapsed Chapter 1 heading");
    }

    // Walking upward from immediately after a collapsed section skips all 249 hidden children
    // and lands cleanly on Chapter 1's collapsed heading row.
    let ch2_y = doc.block_y_offset(250) + f64::from(folio_ui::DOCUMENT_TOP_PADDING_PX);
    let after_col_frame = compute_viewport_camera_frame(
        &source,
        &col,
        DocumentMapViewport {
            width: 296.0,
            height: 600.0,
            camera: DocumentMapCamera {
                editor_scroll_y: ch2_y,
                editor_viewport_h: ed_vp_h,
            },
        },
        &mut lru,
    );
    assert!(
        after_col_frame
            .layout
            .items
            .iter()
            .all(|it| !(1..250).contains(&it.block_idx)),
        "upward camera walk must never materialize hidden children of a collapsed heading"
    );
    assert!(
        after_col_frame
            .layout
            .items
            .iter()
            .any(|it| it.block_idx == 0 && it.covered_block_end == 250),
        "upward walk from Chapter 2 must include collapsed Chapter 1 heading above it"
    );

    // Scrolling the editor viewport directly into hidden blocks 1..250 anchors smoothly on block 0.
    let inside_col_y = doc.block_y_offset(120) + f64::from(folio_ui::DOCUMENT_TOP_PADDING_PX);
    let inside_col_frame = compute_viewport_camera_frame(
        &source,
        &col,
        DocumentMapViewport {
            width: 296.0,
            height: 600.0,
            camera: DocumentMapCamera {
                editor_scroll_y: inside_col_y,
                editor_viewport_h: ed_vp_h,
            },
        },
        &mut lru,
    );
    assert_eq!(inside_col_frame.layout.items[0].block_idx, 0);
    assert!(inside_col_frame.viewport_bracket.is_some());
}

#[test]
fn large_manuscript_scrolling_down_never_wraps_viewport_bracket_backward_or_desyncs_rows() {
    // Reproduces the 14M-word (~50M editor px) regime where the old 2M px virtual canvas
    // compressed scale to ~0.04 while rows used ~0.27 and wrapped backward once then drifted forever.
    let mut blocks = Vec::with_capacity(200_000);
    for i in 0..200_000 {
        if i % 20 == 0 {
            blocks.push(BlockData::heading(1, format!("Chapter {}", i / 20 + 1)));
        } else {
            blocks.push(BlockData::text(format!(
                "Paragraph {i} examining perceptual continuity and embodied phenomenology across a long multi-sentence manuscript paragraph with enough words to wrap onto several miniature rows."
            )));
        }
    }
    let mut doc = DocumentBuffer::from_blocks(blocks);
    for i in 0..doc.block_count() {
        let g = doc.block(i).generation;
        doc.apply_measured_height(i, g, 250.0);
    }
    let source = DocumentMapSource {
        snapshot: doc.snapshot(),
        matches: Arc::new(DocumentMapMatches::default()),
        secondary_matches: Arc::new(DocumentMapMatches::default()),
        image_aspects: Arc::new(HashMap::new()),
        doc_id: 42,
        doc_version: doc.version(),
        ..DocumentMapSource::empty()
    };
    let collapsed = BTreeSet::new();
    let mut lru = WordPillLru::new();
    let map_h = 600.0_f32;
    let vp_h = 700.0_f64;
    let max_scroll = (doc.total_height() - vp_h + 200.0).max(0.0);

    // 1. Fine monotonic sweep across the first 60 steps (where the old bug triggered at step 22).
    let mut prev_bracket_top = 0.0_f32;
    for step in 0..60 {
        let scroll_y = f64::from(step) * 350.0;
        let doc_top = (scroll_y - f64::from(folio_ui::DOCUMENT_TOP_PADDING_PX)).max(0.0);
        let vis_blocks = doc.visible_blocks(doc_top, vp_h);
        let frame = compute_viewport_camera_frame(
            &source,
            &collapsed,
            DocumentMapViewport {
                width: 296.0,
                height: map_h,
                camera: DocumentMapCamera {
                    editor_scroll_y: scroll_y,
                    editor_viewport_h: vp_h,
                },
            },
            &mut lru,
        );
        let (b_top, b_bot) = frame.viewport_bracket.expect("bracket");
        let from_items = viewport_bracket_y_range(&frame.layout, &vis_blocks);
        assert!(
            from_items.is_some(),
            "step {step} (scroll_y={scroll_y}, vis_blocks={vis_blocks:?}): laid-out rows {:?}..={:?} lost visible blocks",
            frame.layout.items.first().map(|i| i.block_idx),
            frame.layout.items.last().map(|i| i.block_idx)
        );
        let (item_min, item_max) = from_items.unwrap();
        assert!(
            b_top >= 8.0 && b_bot <= map_h - 8.0,
            "step {step}: bracket [{b_top:.1}, {b_bot:.1}] left visible panel [10, 590]"
        );
        assert!(
            b_bot >= item_min - 2.0 && b_top <= item_max + 2.0,
            "step {step}: bracket [{b_top:.1}, {b_bot:.1}] diverged from visible rows [{item_min:.1}, {item_max:.1}]"
        );
        assert!(
            b_top + 2.0 >= prev_bracket_top,
            "step {step}: viewport highlight jumped backward from {prev_bracket_top:.1} to {b_top:.1}"
        );
        prev_bracket_top = b_top;
    }

    // 2. Even early in a 10,000-chapter manuscript (Chapter 10, block 180), the reading-zone
    // camera shows preceding context chapters above AND upcoming chapters below the highlight.
    let ch10_scroll = doc.block_y_offset(180) + f64::from(folio_ui::DOCUMENT_TOP_PADDING_PX);
    let ch10_frame = compute_viewport_camera_frame(
        &source,
        &collapsed,
        DocumentMapViewport {
            width: 296.0,
            height: map_h,
            camera: DocumentMapCamera {
                editor_scroll_y: ch10_scroll,
                editor_viewport_h: vp_h,
            },
        },
        &mut lru,
    );
    let (ch10_top, ch10_bot) = ch10_frame.viewport_bracket.expect("ch10 bracket");
    assert!(
        ch10_top > 120.0 && ch10_bot < 420.0,
        "Chapter 10 should sit inside the reading zone with room above and below, got [{ch10_top:.1}, {ch10_bot:.1}]"
    );
    assert!(
        ch10_frame.layout.items.first().expect("first").block_idx < 175,
        "Chapter 10 frame must show preceding blocks above the viewport highlight"
    );
    assert!(
        ch10_frame.layout.items.last().expect("last").block_idx > 185,
        "Chapter 10 frame must show upcoming blocks below the viewport highlight"
    );

    // 3. C0 continuity check: 4 px editor scroll increments across multiple block boundaries
    // never jump the bracket or any laid-out block coordinate discontinuously.
    let mut prev_top: Option<f32> = None;
    for px in (0..1200).step_by(4) {
        let frame = compute_viewport_camera_frame(
            &source,
            &collapsed,
            DocumentMapViewport {
                width: 296.0,
                height: map_h,
                camera: DocumentMapCamera {
                    editor_scroll_y: ch10_scroll + f64::from(px),
                    editor_viewport_h: vp_h,
                },
            },
            &mut lru,
        );
        let (b_top, _) = frame.viewport_bracket.expect("bracket");
        if let Some(pt) = prev_top {
            assert!(
                (b_top - pt).abs() < 3.0,
                "discontinuity at +{px} px: bracket jumped from {pt:.2} to {b_top:.2}"
            );
        }
        prev_top = Some(b_top);
    }

    // 4. Full-manuscript checkpoints (0%, 25%, 50%, 75%, 100%) stay synchronized and strictly pinned.
    for frac in [0.0_f64, 0.25, 0.5, 0.75, 1.0] {
        let scroll_y = frac * max_scroll;
        let doc_top = (scroll_y - f64::from(folio_ui::DOCUMENT_TOP_PADDING_PX)).max(0.0);
        let vis_blocks = doc.visible_blocks(doc_top, vp_h);
        let frame = compute_viewport_camera_frame(
            &source,
            &collapsed,
            DocumentMapViewport {
                width: 296.0,
                height: map_h,
                camera: DocumentMapCamera {
                    editor_scroll_y: scroll_y,
                    editor_viewport_h: vp_h,
                },
            },
            &mut lru,
        );
        assert!(
            viewport_bracket_y_range(&frame.layout, &vis_blocks).is_some(),
            "checkpoint {frac}: visible blocks {vis_blocks:?} missing from frame"
        );
        assert!((f64::from(frame.scroll_fraction) - frac).abs() < 1e-4);
    }
}

#[test]
fn short_document_pins_block_zero_while_highlight_glides_across_rows() {
    let mut doc = sample_rich_document();
    for i in 0..doc.block_count() {
        let g = doc.block(i).generation;
        doc.apply_measured_height(i, g, 140.0);
    }
    let source = DocumentMapSource {
        snapshot: doc.snapshot(),
        matches: Arc::new(DocumentMapMatches::default()),
        secondary_matches: Arc::new(DocumentMapMatches::default()),
        image_aspects: Arc::new(HashMap::new()),
        doc_id: 7,
        doc_version: doc.version(),
        ..DocumentMapSource::empty()
    };
    let collapsed = BTreeSet::new();
    let mut lru = WordPillLru::new();
    let vp_h = 500.0_f64;
    let max_scroll = (doc.total_height() - vp_h + 200.0).max(0.0);
    assert!(max_scroll > 500.0);

    // Tall panel (700 px) easily fits all 16 rich blocks (~320 px natural map height).
    let mut prev_top = 0.0_f32;
    for frac in [0.0_f64, 0.25, 0.5, 0.75, 1.0] {
        let frame = compute_viewport_camera_frame(
            &source,
            &collapsed,
            DocumentMapViewport {
                width: 296.0,
                height: 700.0,
                camera: DocumentMapCamera {
                    editor_scroll_y: frac * max_scroll,
                    editor_viewport_h: vp_h,
                },
            },
            &mut lru,
        );
        assert_eq!(frame.layout.items.len(), doc.block_count());
        assert!(
            (frame.layout.items[0].y_top - 10.0).abs() < 0.1,
            "short doc must stay pinned at PAD_Y=10.0 at frac={frac}, got {}",
            frame.layout.items[0].y_top
        );
        let (b_top, b_bot) = frame.viewport_bracket.expect("bracket");
        assert!(b_bot > b_top);
        assert!(
            b_top >= prev_top - 0.1,
            "highlight must glide monotonically down short doc: {prev_top} -> {b_top}"
        );
        prev_top = b_top;
    }
    assert!(
        prev_top > 50.0,
        "highlight must travel downward as a short doc scrolls, ended at {prev_top}"
    );
}

#[test]
fn empty_document_and_viewport_handle_geometry_handle_boundaries_cleanly() {
    let empty_doc = DocumentBuffer::from_blocks(Vec::new());
    let empty_src = DocumentMapSource {
        snapshot: empty_doc.snapshot(),
        matches: Arc::new(DocumentMapMatches::default()),
        secondary_matches: Arc::new(DocumentMapMatches::default()),
        image_aspects: Arc::new(HashMap::new()),
        doc_id: 99,
        doc_version: 0,
        ..DocumentMapSource::empty()
    };
    let mut lru = WordPillLru::new();
    let frame = compute_viewport_camera_frame(
        &empty_src,
        &BTreeSet::new(),
        DocumentMapViewport {
            width: 280.0,
            height: 500.0,
            camera: DocumentMapCamera::default(),
        },
        &mut lru,
    );
    // DocumentBuffer always preserves at least 1 empty paragraph block; it is unscrollable and pinned.
    assert_eq!(frame.layout.items.len(), 1);
    assert!(frame.viewport_bracket.is_some());
    assert!(!frame.scrollable);

    // Tiny viewport bracket expands symmetrically to a comfortable >= 16 px vertical grab zone.
    let (h_top, h_bot) = viewport_handle_hit_rect((100.0, 104.0));
    assert!(
        (h_bot - h_top) >= 15.9,
        "tiny viewport handle hit span must be >= 16 px: {h_top}..{h_bot}"
    );
    let (tall_top, tall_bot) = viewport_handle_hit_rect((40.0, 120.0));
    assert!((tall_top - 37.0).abs() < 0.01 && (tall_bot - 123.0).abs() < 0.01);

    // Anchor-relative drag mapping: zero jump on grab, exact 0.0 / 1.0 endpoints, monotonic.
    for start_f in [0.0_f32, 0.25, 0.5, 0.75, 1.0] {
        let start_y = 210.0;
        let on_grab = viewport_handle_drag_to_fraction(start_y, start_f, start_y, 600.0, 40.0);
        assert!(
            (on_grab - f64::from(start_f)).abs() < 1e-6,
            "grabbing viewport border must not jump: start_f={start_f}, got {on_grab}"
        );
        assert_eq!(
            viewport_handle_drag_to_fraction(start_y, start_f, 0.0, 600.0, 40.0),
            0.0
        );
        assert_eq!(
            viewport_handle_drag_to_fraction(start_y, start_f, 600.0, 600.0, 40.0),
            1.0
        );
        let mut prev = -1.0_f64;
        for step in 0..=20 {
            let y = (step as f32) * 30.0;
            let f = viewport_handle_drag_to_fraction(start_y, start_f, y, 600.0, 40.0);
            assert!(f >= prev - 1e-9, "drag fraction must be monotonic at y={y}");
            prev = f;
        }
    }
}

#[test]
fn collapsed_index_handles_nested_leaf_middle_and_final_sections_with_exact_interpolation() {
    // Layout:
    // 0: H1 "Part A" (collapsed -> hides 1..5, including nested H2 at 2)
    // 1: P
    // 2: H2 "Nested" (also in collapsed set, must be ignored because 2 < covered_until=5)
    // 3: P
    // 4: P
    // 5: H1 "Leaf Heading" (in collapsed set, but end_idx == 6 == h_idx + 1 -> no hidden span)
    // 6: H1 "Part B" (collapsed -> hides 7..10)
    // 7..10: 3 paragraphs
    // 10: H1 "Part C" (uncollapsed -> visible boundary right after Part B)
    // 11: P
    // 12: H1 "Part D Final" (collapsed -> hides 13..15 reaching block_count())
    // 13..15: 2 paragraphs
    let mut doc = DocumentBuffer::from_blocks(vec![
        BlockData::heading(1, "Part A"),
        BlockData::text("Alpha one."),
        BlockData::heading(2, "Nested"),
        BlockData::text("Alpha two."),
        BlockData::text("Alpha three."),
        BlockData::heading(1, "Leaf Heading"),
        BlockData::heading(1, "Part B"),
        BlockData::text("Beta one."),
        BlockData::text("Beta two."),
        BlockData::text("Beta three."),
        BlockData::heading(1, "Part C"),
        BlockData::text("Gamma one."),
        BlockData::heading(1, "Part D Final"),
        BlockData::text("Delta one."),
        BlockData::text("Delta two."),
    ]);
    for i in 0..doc.block_count() {
        let g = doc.block(i).generation;
        doc.apply_measured_height(i, g, 100.0);
    }
    let source = DocumentMapSource {
        snapshot: doc.snapshot(),
        matches: Arc::new(DocumentMapMatches::default()),
        secondary_matches: Arc::new(DocumentMapMatches::default()),
        image_aspects: Arc::new(HashMap::new()),
        doc_id: 11,
        doc_version: doc.version(),
        ..DocumentMapSource::empty()
    };
    let mut collapsed = BTreeSet::new();
    collapsed.insert(doc.block(0).id); // Part A (0..5, ed_y 0..500)
    collapsed.insert(doc.block(2).id); // Nested H2 inside Part A
    collapsed.insert(doc.block(5).id); // Leaf H1 (5..6, no children)
    collapsed.insert(doc.block(6).id); // Part B (6..10, ed_y 600..1000)
    collapsed.insert(doc.block(12).id); // Part D Final (12..15, ed_y 1200..1500)

    let mut lru = WordPillLru::new();
    let vp = |scroll_y: f64, ed_vh: f64| DocumentMapViewport {
        width: 296.0,
        height: 600.0,
        camera: DocumentMapCamera {
            editor_scroll_y: scroll_y,
            editor_viewport_h: ed_vh,
        },
    };

    let top_pad = f64::from(folio_ui::DOCUMENT_TOP_PADDING_PX);
    // 1. Midpoint inside Part A (doc_top = 250.0 out of 0..500 -> top_frac = 0.5).
    let f_a =
        compute_viewport_camera_frame(&source, &collapsed, vp(250.0 + top_pad, 200.0), &mut lru);
    let visible_ids: Vec<usize> = f_a.layout.items.iter().map(|i| i.block_idx).collect();
    assert_eq!(visible_ids, vec![0, 5, 6, 10, 11, 12]);
    let (a_top, _) = f_a.viewport_bracket.expect("bracket A");
    let expected_a =
        f_a.layout.items[0].y_top + 0.5 * (f_a.layout.items[1].y_top - f_a.layout.items[0].y_top);
    assert!(
        (a_top - expected_a).abs() < 0.05,
        "Part A midpoint bracket must interpolate across 0..500 (not total_height): got {a_top}, expected {expected_a}"
    );

    // 2. Midpoint inside Part B (doc_top = 800.0 out of 600..1000 -> top_frac = 0.5)
    // and doc_bot = 1050.0 (inside uncollapsed Part C at block 10, ed_y 1000..1100 -> bot_frac = 0.5).
    let f_b =
        compute_viewport_camera_frame(&source, &collapsed, vp(800.0 + top_pad, 250.0), &mut lru);
    let (b_top, b_bot) = f_b.viewport_bracket.expect("bracket B");
    let row_b = &f_b.layout.items[2]; // block 6 (Part B)
    let row_c = &f_b.layout.items[3]; // block 10 (Part C)
    let row_11 = &f_b.layout.items[4]; // block 11
    let exp_b_top = row_b.y_top + 0.5 * (row_c.y_top - row_b.y_top);
    let exp_b_bot = row_c.y_top + 0.5 * (row_11.y_top - row_c.y_top);
    assert!(
        (b_top - exp_b_top).abs() < 0.05 && (b_bot - exp_b_bot).abs() < 0.05,
        "Part B->C bracket must match exact collapsed + uncollapsed interpolation: got ({b_top}, {b_bot}), expected ({exp_b_top}, {exp_b_bot})"
    );

    // 3. Midpoint inside final collapsed Part D (doc_top = 1350.0 out of 1200..1500 -> top_frac = 0.5).
    let f_d =
        compute_viewport_camera_frame(&source, &collapsed, vp(1350.0 + top_pad, 150.0), &mut lru);
    let (d_top, d_bot) = f_d.viewport_bracket.expect("bracket D");
    let row_d = f_d.layout.items.last().expect("Part D row");
    assert_eq!(row_d.block_idx, 12);
    let exp_d_top = row_d.y_top + 0.5 * (row_d.y_bot - row_d.y_top);
    assert!(
        (d_top - exp_d_top).abs() < 0.05 && d_bot >= row_d.y_bot - 0.05,
        "final collapsed Part D must interpolate across 1200..1500: got ({d_top}, {d_bot}), expected top {exp_d_top}"
    );
}

#[test]
fn viewport_camera_locks_exact_sub_block_interpolation_margins_overscan_and_anchor() {
    // 200 blocks cycling H1, P, H2, P, H3, P (200 editor px each -> total 40,000 editor px).
    let mut blocks = Vec::with_capacity(200);
    for i in 0..200 {
        match i % 6 {
            0 => blocks.push(BlockData::heading(1, format!("Chapter {}", i / 6 + 1))),
            2 => blocks.push(BlockData::heading(2, format!("Section {i}"))),
            4 => blocks.push(BlockData::heading(3, format!("Sub {i}"))),
            _ => blocks.push(BlockData::text(format!(
                "Paragraph {i} with enough steady prose words to wrap onto two neat miniature lines inside the outline."
            ))),
        }
    }
    let mut doc = DocumentBuffer::from_blocks(blocks);
    for i in 0..doc.block_count() {
        let g = doc.block(i).generation;
        doc.apply_measured_height(i, g, 200.0);
    }
    let source = DocumentMapSource {
        snapshot: doc.snapshot(),
        matches: Arc::new(DocumentMapMatches::default()),
        secondary_matches: Arc::new(DocumentMapMatches::default()),
        image_aspects: Arc::new(HashMap::new()),
        doc_id: 12,
        doc_version: doc.version(),
        ..DocumentMapSource::empty()
    };
    let collapsed = BTreeSet::new();
    let mut lru = WordPillLru::new();
    let ed_vp_h = 500.0_f64;
    let map_h = 600.0_f32;
    let max_scroll = (doc.total_height() - ed_vp_h + 200.0).max(0.0);

    // 1. Mid-document frame: block 97 is P (ed_y 19400..19600), block 98 is H2 (19600..19800),
    // block 99 is P (19800..20000), block 100 is H3 (20000..20200).
    // doc_top = 19500 (50% of block 97 P before H2), doc_bot = 20000 (100% of block 99 P before H3).
    let scroll_mid = 19_500.0 + f64::from(folio_ui::DOCUMENT_TOP_PADDING_PX);
    let frame = compute_viewport_camera_frame(
        &source,
        &collapsed,
        DocumentMapViewport {
            width: 296.0,
            height: map_h,
            camera: DocumentMapCamera {
                editor_scroll_y: scroll_mid,
                editor_viewport_h: ed_vp_h,
            },
        },
        &mut lru,
    );
    // Exact thumb_fraction and scroll_fraction checks.
    let exp_thumb = (ed_vp_h / (doc.total_height() + 200.0)) as f32;
    assert!((frame.thumb_fraction - exp_thumb).abs() < 1e-5);
    assert!((frame.scroll_fraction - (scroll_mid / max_scroll) as f32).abs() < 1e-5);

    // Exact reading-zone anchor (PAD_Y + (600 - 20) * 0.35 = 213.0 px).
    let (b_top, b_bot) = frame.viewport_bracket.expect("mid bracket");
    assert!(
        (b_top - 213.0).abs() < 0.05,
        "mid-document bracket top must sit on exact 35% reading line (213.0), got {b_top}"
    );
    // Overscan checks in BOTH upward and downward directions, staying strictly bounded.
    assert!(
        frame.layout.items.len() < 80,
        "mid-document frame must stop near +/-CAMERA_OVERSCAN_PX instead of scanning all preceding/following blocks, got {}",
        frame.layout.items.len()
    );
    assert!(
        frame.layout.items.first().expect("first").y_top < -1.0,
        "upward camera walk must populate overscan rows above y=0"
    );
    assert!(
        frame.layout.items.last().expect("last").y_bot > map_h + 1.0,
        "downward camera walk must populate overscan rows below y=map_h"
    );

    // Exact row-to-row gaps (H2 adds +5.0 top margin, H3 adds +3.0, body adds 0.0)
    // verified identically for rows walked UPWARD, inside the viewport, and DOWNWARD.
    for pair in frame.layout.items.windows(2) {
        let prev_gap = if matches!(pair[0].visual, DocumentMapItemVisual::Heading { .. }) {
            3.5_f32
        } else {
            5.5_f32
        };
        let next_margin =
            match pair[1].visual {
                DocumentMapItemVisual::Heading { level, .. } if pair[1].block_idx > 0 => {
                    if level <= 2 { 5.0 } else { 3.0 }
                }
                _ => 0.0,
            };
        let expected_y = pair[0].y_bot + prev_gap + next_margin;
        assert!(
            (pair[1].y_top - expected_y).abs() < 0.02,
            "row {} -> {} spacing mismatch: got {}, expected {}",
            pair[0].block_idx,
            pair[1].block_idx,
            pair[1].y_top,
            expected_y
        );
    }

    // Exact sub-block interpolation across block 97 (50% -> H2 at 98) and block 99 (100% -> H3 at 100).
    let pos_97 = frame
        .layout
        .items
        .iter()
        .position(|i| i.block_idx == 97)
        .expect("block 97");
    let r97 = &frame.layout.items[pos_97];
    let r98 = &frame.layout.items[pos_97 + 1];
    let r100 = &frame.layout.items[pos_97 + 3];
    let exp_top = r97.y_top + 0.5 * (r98.y_top - r97.y_top);
    let exp_bot = r100.y_top;
    assert!((b_top - exp_top).abs() < 0.05);
    assert!((b_bot - exp_bot).abs() < 0.05);
}

#[test]
fn viewport_camera_pins_top_and_bottom_edges_without_premature_pull() {
    let mut blocks = Vec::with_capacity(200);
    for i in 0..200 {
        if i % 6 == 0 {
            blocks.push(BlockData::heading(1, format!("Chapter {}", i / 6 + 1)));
        } else {
            blocks.push(BlockData::text(format!(
                "Paragraph {i} with enough steady prose words to wrap onto two neat miniature lines inside the outline."
            )));
        }
    }
    let mut doc = DocumentBuffer::from_blocks(blocks);
    for i in 0..doc.block_count() {
        let g = doc.block(i).generation;
        doc.apply_measured_height(i, g, 200.0);
    }
    let source = DocumentMapSource {
        snapshot: doc.snapshot(),
        matches: Arc::new(DocumentMapMatches::default()),
        secondary_matches: Arc::new(DocumentMapMatches::default()),
        image_aspects: Arc::new(HashMap::new()),
        doc_id: 16,
        doc_version: doc.version(),
        ..DocumentMapSource::empty()
    };
    let collapsed = BTreeSet::new();
    let mut lru = WordPillLru::new();
    let ed_vp_h = 500.0_f64;
    let map_h = 600.0_f32;
    let max_scroll = (doc.total_height() - ed_vp_h + 200.0).max(0.0);

    // 1. Top-margin scroll (scroll_y = 10.0 < DOCUMENT_TOP_PADDING_PX = 20.0): doc_top stays 0.0, doc_bot = 490.0.
    let f_top = compute_viewport_camera_frame(
        &source,
        &collapsed,
        DocumentMapViewport {
            width: 296.0,
            height: map_h,
            camera: DocumentMapCamera {
                editor_scroll_y: 10.0,
                editor_viewport_h: ed_vp_h,
            },
        },
        &mut lru,
    );
    let (t_top, t_bot) = f_top.viewport_bracket.expect("top bracket");
    assert!((t_top - 10.0).abs() < 0.05);
    let exp_t_bot = f_top.layout.items[2].y_top
        + (90.0 / 200.0) * (f_top.layout.items[3].y_top - f_top.layout.items[2].y_top);
    assert!((t_bot - exp_t_bot).abs() < 0.05);
    assert!(
        f_top.layout.items.last().expect("last").y_bot > map_h + 1.0,
        "top-pinned frame must refill downward past map_h into overscan"
    );
    assert!(
        f_top.layout.items.len() < 80,
        "top-pinned refill must stop near map_h + CAMERA_OVERSCAN_PX, got {}",
        f_top.layout.items.len()
    );

    // 2. Near-bottom frame where final block sits in lower overscan (y_bot > 590.0):
    // pin_frame_edges must NOT prematurely pull it up to 590.0 while it still sits below the edge.
    let found_lower_overscan = (3_000..=7_000).step_by(200).any(|delta| {
        let f = compute_viewport_camera_frame(
            &source,
            &collapsed,
            DocumentMapViewport {
                width: 296.0,
                height: map_h,
                camera: DocumentMapCamera {
                    editor_scroll_y: (max_scroll - f64::from(delta)).max(0.0),
                    editor_viewport_h: ed_vp_h,
                },
            },
            &mut lru,
        );
        let last = f.layout.items.last().expect("near-bot last");
        last.block_idx == doc.block_count() - 1 && last.y_bot > 595.0
    });
    assert!(
        found_lower_overscan,
        "near-bottom scroll must allow the final block to remain in lower overscan (y_bot > 595.0) without premature bottom-pinning"
    );

    // 3. Bottom-pinned frame (scroll_y = max_scroll): last block pins at 590.0 and refills upward past y=0.
    let f_bot = compute_viewport_camera_frame(
        &source,
        &collapsed,
        DocumentMapViewport {
            width: 296.0,
            height: map_h,
            camera: DocumentMapCamera {
                editor_scroll_y: max_scroll,
                editor_viewport_h: ed_vp_h,
            },
        },
        &mut lru,
    );
    assert!((f_bot.layout.items.last().expect("last").y_bot - 590.0).abs() < 0.05);
    assert!(
        f_bot.layout.items.first().expect("first").y_top < -1.0,
        "bottom-pinned frame must refill upward past y=0 into overscan"
    );
}

#[test]
fn viewport_camera_clamps_tall_brackets_respects_rail_gutter_and_caps_window_items() {
    // 1. Removing the right scrub rail reclaims the full width up to RIGHT_PAD_X (10 px).
    let gutter_doc = DocumentBuffer::from_blocks(vec![BlockData::text(
        "Supercalifragilistic words flowing across multiple miniature lines inside a narrow map panel to verify reclaimed right-edge width.",
    )]);
    let gutter_src = DocumentMapSource {
        snapshot: gutter_doc.snapshot(),
        matches: Arc::new(DocumentMapMatches::default()),
        secondary_matches: Arc::new(DocumentMapMatches::default()),
        image_aspects: Arc::new(HashMap::new()),
        doc_id: 13,
        doc_version: 0,
        ..DocumentMapSource::empty()
    };
    let mut lru = WordPillLru::new();
    let f_narrow = compute_viewport_camera_frame(
        &gutter_src,
        &BTreeSet::new(),
        DocumentMapViewport {
            width: 200.0,
            height: 400.0,
            camera: DocumentMapCamera::default(),
        },
        &mut lru,
    );
    let max_pill_right = f_narrow
        .layout
        .pills
        .iter()
        .map(|p| p.x + p.width)
        .fold(0.0_f32, f32::max);
    assert!(
        max_pill_right <= 200.0 - 10.0 + 0.1 && max_pill_right > 160.0,
        "word pills must reclaim width up to the 10 px right margin: max_x={max_pill_right}"
    );

    // 2. Short panel with tall editor viewport clamps bracket inside [PAD_Y, height - PAD_Y]
    // and enforces exact 256-item virtualization cap on huge viewports.
    let mut many = Vec::with_capacity(400);
    for _ in 0..400 {
        many.push(BlockData::Divider);
    }
    let mut many_doc = DocumentBuffer::from_blocks(many);
    for i in 0..many_doc.block_count() {
        let g = many_doc.block(i).generation;
        many_doc.apply_measured_height(i, g, 40.0);
    }
    let many_src = DocumentMapSource {
        snapshot: many_doc.snapshot(),
        matches: Arc::new(DocumentMapMatches::default()),
        secondary_matches: Arc::new(DocumentMapMatches::default()),
        image_aspects: Arc::new(HashMap::new()),
        doc_id: 14,
        doc_version: many_doc.version(),
        ..DocumentMapSource::empty()
    };
    // Tall bracket inside 160 px map panel: hl_h ~ 85 px (> 0.65 * 140 = 91? use ed_vp_h = 320 -> 8 dividers = 116 px!).
    let f_tall_hl = compute_viewport_camera_frame(
        &many_src,
        &BTreeSet::new(),
        DocumentMapViewport {
            width: 260.0,
            height: 160.0,
            camera: DocumentMapCamera {
                editor_scroll_y: 4_000.0,
                editor_viewport_h: 320.0,
            },
        },
        &mut lru,
    );
    let (tb_top, tb_bot) = f_tall_hl.viewport_bracket.expect("tall bracket");
    assert!(
        tb_top >= 10.0 - 0.05 && tb_bot <= 150.0 + 0.05,
        "tall highlight must shift up from 35% so its bottom stays inside [PAD_Y, H - PAD_Y]: got [{tb_top}, {tb_bot}]"
    );

    // Huge viewport hits exact 256-item cap (testing viewport loop, downward walk, and upward walk).
    let f_cap_vp = compute_viewport_camera_frame(
        &many_src,
        &BTreeSet::new(),
        DocumentMapViewport {
            width: 260.0,
            height: 6000.0,
            camera: DocumentMapCamera {
                editor_scroll_y: 1000.0,
                editor_viewport_h: 14_000.0,
            },
        },
        &mut lru,
    );
    assert_eq!(f_cap_vp.layout.items.len(), 256);

    let f_cap_up = compute_viewport_camera_frame(
        &many_src,
        &BTreeSet::new(),
        DocumentMapViewport {
            width: 260.0,
            height: 6000.0,
            camera: DocumentMapCamera {
                editor_scroll_y: many_doc.total_height(),
                editor_viewport_h: 120.0,
            },
        },
        &mut lru,
    );
    assert_eq!(f_cap_up.layout.items.len(), 256);

    // 3. Short document scrolled to the bottom (where doc_top == doc_bot at min ed_vp_h=120)
    // still triggers bottom-pin -> upward walk -> re-pin block 0 at PAD_Y.
    let mut short_doc = DocumentBuffer::from_blocks(vec![
        BlockData::heading(1, "One"),
        BlockData::text("Two"),
        BlockData::text("Three"),
        BlockData::text("Four"),
        BlockData::text("Five"),
    ]);
    for i in 0..short_doc.block_count() {
        let g = short_doc.block(i).generation;
        short_doc.apply_measured_height(i, g, 100.0);
    }
    let short_src = DocumentMapSource {
        snapshot: short_doc.snapshot(),
        matches: Arc::new(DocumentMapMatches::default()),
        secondary_matches: Arc::new(DocumentMapMatches::default()),
        image_aspects: Arc::new(HashMap::new()),
        doc_id: 15,
        doc_version: short_doc.version(),
        ..DocumentMapSource::empty()
    };
    let f_short_end = compute_viewport_camera_frame(
        &short_src,
        &BTreeSet::new(),
        DocumentMapViewport {
            width: 260.0,
            height: 600.0,
            camera: DocumentMapCamera {
                editor_scroll_y: 1000.0,
                editor_viewport_h: 120.0,
            },
        },
        &mut lru,
    );
    assert_eq!(f_short_end.layout.items.len(), 5);
    assert!(
        (f_short_end.layout.items[0].y_top - 10.0).abs() < 0.05,
        "short document scrolled to bottom must re-pin block 0 at PAD_Y=10.0"
    );
}

fn first_tab_scroll_y(app: &folio_ui::FolioApp) -> f64 {
    app.tab_models.values().next().expect("tab").scroll_y
}

#[test]
fn left_sidebar_tabs_render_scrollbarless_map_and_support_scrub_rail_and_map_wheel() {
    let tmp = tempdir().expect("tempdir");
    let path = tmp.path().join("scrub_test.md");
    let mut md = String::new();
    for ch in 1..=30 {
        md.push_str(&format!(
            "# Chapter {ch}\n\nParagraph for chapter {ch} with enough prose text to scroll cleanly.\n\n"
        ));
    }
    fs::write(&path, &md).expect("write md");

    let (mut app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: FontLibrary::load_default(),
        spell_dict: Arc::new(SpellDictionary::empty()),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![path],
        settings_path: Some(tmp.path().join("settings.json")),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    let _ = app.update(Message::ToggleOutline);

    let max_scroll = {
        let tab = app.tab_models.values_mut().next().expect("tab");
        tab.last_viewport_height = 600.0;
        let doc_handle = tab.doc.clone();
        doc_handle.edit(folio_core::EditOrigin::DerivedLayout, |doc| {
            for i in 0..doc.block_count() {
                let g = doc.block(i).generation;
                doc.apply_measured_height(i, g, 120.0);
            }
            (doc.total_height() - 600.0 + 200.0).max(0.0)
        })
    };
    assert!(max_scroll > 5000.0);

    // 1. ScrubActivePaneFromMap maps 0.0 / 0.5 / 1.0 cleanly onto [0, max_scroll].
    let _ = app.update(Message::ScrubActivePaneFromMap(0.5));
    let scroll_half = first_tab_scroll_y(&app);
    assert!(
        (scroll_half - max_scroll * 0.5).abs() < 1.0,
        "scrubbing to 0.5 must land at half of max_scroll: got {scroll_half}, expected {}",
        max_scroll * 0.5
    );
    let _ = app.update(Message::ScrubActivePaneFromMap(0.0));

    // 2. All three left tabs (Outline, Search, Spelling) render with zero outer scrollbars.
    for (drawer, old_scroll_id) in [
        (LeftDrawer::Outline, "outline-map-scroll"),
        (LeftDrawer::Search, "search-minimap-scroll"),
        (LeftDrawer::Spelling, "spelling-minimap-scroll"),
    ] {
        let _ = app.update(Message::SelectLeftDrawer(drawer));
        let mut sim = iced_test::Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(
            sim.find(iced_test::selector::id(old_scroll_id)).is_err(),
            "{drawer:?} must no longer wrap UnifiedDocumentMap in outer scrollable {old_scroll_id:?}"
        );
        assert!(
            sim.find("Chapter 1").is_ok(),
            "{drawer:?} must render Chapter 1 inside the scrollbar-less UnifiedDocumentMap"
        );
    }

    // 3. Wheel scroll over the Outline moves the main document at map-scale speed (4x = 216 px/notch).
    let _ = app.update(Message::SelectLeftDrawer(LeftDrawer::Outline));
    let mut sim = iced_test::Simulator::with_size(
        iced::Settings::default(),
        iced::Size::new(1280.0, 800.0),
        app.view(),
    );
    let ch1_bounds = sim
        .find("Chapter 1")
        .expect("Chapter 1 visible in Outline")
        .bounds();
    sim.point_at(ch1_bounds.center());
    let _ = sim.simulate([iced::Event::Mouse(iced::mouse::Event::WheelScrolled {
        delta: iced::mouse::ScrollDelta::Lines { x: 0.0, y: -1.0 },
    })]);
    let msgs: Vec<Message> = sim.into_messages().collect();
    assert!(
        msgs.iter()
            .any(|m| matches!(m, Message::ScrollActivePaneFromMap { delta_y } if (*delta_y - 216.0).abs() < 0.5)),
        "1 downward wheel notch over Outline must emit 4x editor scroll (216 px), got {msgs:?}"
    );
    for m in msgs {
        let _ = app.update(m);
    }
    assert!((first_tab_scroll_y(&app) - 216.0).abs() < 1.0);

    // 4. Dragging the blue rounded left border of the viewport highlight scrubs through the document,
    // while clicking the far right edge no longer triggers a separate right-hand scrub rail.
    let _ = app.update(Message::ScrubActivePaneFromMap(0.0));
    let mut sim = iced_test::Simulator::with_size(
        iced::Settings::default(),
        iced::Size::new(1280.0, 800.0),
        app.view(),
    );
    let ch1_bounds = sim
        .find("Chapter 1")
        .expect("Chapter 1 still visible")
        .bounds();
    // H1 text starts at map_left + PAD_X (13) + CHEVRON_W (13) = map_left + 26.
    // The blue left viewport border sits at map local x = 4..8.5 (hit width 0..12.5).
    let map_left_x = ch1_bounds.x - 26.0;
    let handle_start = iced::Point::new(map_left_x + 6.0, ch1_bounds.center_y());
    let drag_target = iced::Point::new(map_left_x + 6.0, 480.0);
    sim.point_at(handle_start);
    let _ = sim.simulate([iced::Event::Mouse(iced::mouse::Event::ButtonPressed(
        iced::mouse::Button::Left,
    ))]);
    sim.point_at(drag_target);
    let _ = sim.simulate([
        iced::Event::Mouse(iced::mouse::Event::CursorMoved {
            position: drag_target,
        }),
        iced::Event::Mouse(iced::mouse::Event::ButtonReleased(
            iced::mouse::Button::Left,
        )),
    ]);
    let scrub_msgs: Vec<Message> = sim.into_messages().collect();
    assert!(
        scrub_msgs
            .iter()
            .any(|m| matches!(m, Message::ScrubActivePaneFromMap(f) if *f > 0.35 && *f < 0.90)),
        "dragging the blue left viewport border downward must emit ScrubActivePaneFromMap, got {scrub_msgs:?}"
    );
    for m in scrub_msgs {
        let _ = app.update(m);
    }
    let after_scrub = first_tab_scroll_y(&app);
    assert!(
        after_scrub > max_scroll * 0.35 && after_scrub < max_scroll * 0.90,
        "dragging blue left viewport border must move scroll_y into mid-document, got {after_scrub} / {max_scroll}"
    );

    // Clicking the far-right edge where the old scrub rail used to live must not scrub.
    let mut sim = iced_test::Simulator::with_size(
        iced::Settings::default(),
        iced::Size::new(1280.0, 800.0),
        app.view(),
    );
    let right_edge_pt = iced::Point::new(map_left_x + 250.0, 320.0);
    sim.point_at(right_edge_pt);
    let _ = sim.simulate(iced_test::simulator::click());
    let right_msgs: Vec<Message> = sim.into_messages().collect();
    assert!(
        !right_msgs
            .iter()
            .any(|m| matches!(m, Message::ScrubActivePaneFromMap(_))),
        "old right-hand rail edge must no longer emit ScrubActivePaneFromMap, got {right_msgs:?}"
    );
}

#[test]
fn main_outline_shows_search_highlights_and_spellcheck_word_rects_together() {
    use folio_core::{BlockData, DocumentBuffer};
    use folio_spell::{PersonalDictionary, SpellDictionary};
    use folio_typo::FontLibrary;
    use folio_ui::app::{FolioBootConfig, Message};
    use folio_ui::{
        DocumentMapCamera, DocumentMapViewport, FolioApp, LeftDrawer, MatchAnchor, WordPillLru,
        build_document_map_with_secondary, compute_document_map_layout,
        compute_viewport_camera_frame,
    };
    use std::sync::Arc;
    use tempfile::TempDir;

    // 1. Pure dual-channel outline layout marks primary (search) AND secondary (spellcheck) pills.
    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::heading(1, "Opening Chapter"),
        BlockData::text("Alpha quixoticx target beta"),
    ]);
    let search_anchors = vec![MatchAnchor {
        block_idx: 1,
        raw_range: 16..22, // "target"
    }];
    let spell_anchors = vec![MatchAnchor {
        block_idx: 1,
        raw_range: 6..15, // "quixoticx"
    }];
    let map = build_document_map_with_secondary(
        &doc,
        &search_anchors,
        &spell_anchors,
        &Default::default(),
    );
    let laid = compute_document_map_layout(&map, &Default::default(), 240.0);
    assert_eq!(laid.pills.len(), 4);
    assert_eq!(laid.pills[0].match_idx, None);
    assert!(!laid.pills[0].secondary_hit);
    assert_eq!(laid.pills[1].match_idx, None);
    assert!(laid.pills[1].secondary_hit, "misspelled word must carry secondary_hit");
    assert_eq!(laid.pills[2].match_idx, Some(0), "search match word must carry match_idx");
    assert!(!laid.pills[2].secondary_hit);
    assert_eq!(laid.pills[3].match_idx, None);
    assert!(!laid.pills[3].secondary_hit);

    // Collapsed heading reports BOTH collapsed search hits and collapsed secondary spell hits.
    let collapsed = std::collections::BTreeSet::from([doc.block(0).id]);
    let laid_collapsed = compute_document_map_layout(&map, &collapsed, 240.0);
    assert!(matches!(
        laid_collapsed.items[0].visual,
        folio_ui::DocumentMapItemVisual::Heading {
            collapsed: true,
            collapsed_match_count: 1,
            collapsed_secondary_hit: true,
            ..
        }
    ));

    // 2. Live FolioApp in LeftDrawer::Outline exposes BOTH search highlights AND spellcheck rects.
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("outline_hits.md");
    std::fs::write(&path, "# Chapter One\n\nThe lantern zzzbogusword glowed brightly.").unwrap();
    let dict = Arc::new(SpellDictionary::from_entries(
        ["chapter", "one", "the", "lantern", "glowed", "brightly"]
            .into_iter()
            .map(|w| (w, 100)),
    ));
    let (mut app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: FontLibrary::load_default(),
        spell_dict: dict,
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![path],
        settings_path: Some(dir.path().join("settings.json")),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    let _ = app.update(Message::ToggleOutline);
    let _ = app.update(Message::OpenSearchPanel { replace: false });
    let _ = app.update(Message::SearchQueryChanged("lantern".into()));
    app.flush_background_workers_sync();
    // Switch back to the main Outline tab while keeping the search query active!
    let _ = app.update(Message::SelectLeftDrawer(LeftDrawer::Outline));
    app.flush_background_workers_sync();

    let source = app.active_doc_map_source();
    assert_eq!(
        source.matches.spans.len(),
        1,
        "main Outline must carry active search match spans"
    );
    assert_eq!(
        source.secondary_matches.spans.len(),
        1,
        "main Outline must carry active spellcheck issue spans"
    );

    let mut lru = WordPillLru::new();
    let frame = compute_viewport_camera_frame(
        &source,
        &Default::default(),
        DocumentMapViewport {
            width: 248.0,
            height: 500.0,
            camera: DocumentMapCamera::default(),
        },
        &mut lru,
    );
    assert!(frame.layout.pills.iter().any(|p| p.match_idx.is_some()));
    assert!(frame.layout.pills.iter().any(|p| p.secondary_hit));

    // Disabling spellcheck clears secondary_matches in the main Outline immediately.
    let _ = app.update(Message::ToggleSpellcheck);
    assert!(app.active_doc_map_source().secondary_matches.spans.is_empty());
}

#[test]
fn dual_channel_doc_map_boundary_anchors_and_uncovered_match_indices() {
    use folio_core::{BlockData, DocumentBuffer};
    use folio_ui::{
        MatchAnchor, build_document_map_with_secondary, compute_document_map_layout,
    };
    use std::collections::{BTreeSet, HashMap};

    // 1. Boundary & empty-range anchor overlap, multi-match index arithmetic (`base + rel`),
    //    and uncovered whitespace-only match synthetic pills.
    // Block 0: "aa bb" (2 matches -> indices 0, 1)
    // Block 1: "alpha beta gamma" (0..5="alpha", 5..6=" ", 6..10="beta", 10..11=" ", 11..16="gamma")
    //   - match 2 (rel 0): empty anchor at 6..6 (start of "beta" -> hits "beta" only, NOT "alpha" or "gamma")
    //   - match 3 (rel 1): range 11..16 ("gamma" -> match_idx must be 2 + 1 = 3, NOT 2-1=1 or 2*1=2)
    //   - match 4 (rel 2): uncovered whitespace range 5..6 (touches end of "alpha" and start of "beta"
    //     without overlapping either! Must NOT hit "alpha" or "beta" and MUST emit synthetic pill index 4!)
    //   - match 5 (rel 3): second uncovered empty anchor in space gap? No, range 10..11 (second space -> index 5!)
    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::text("aa bb"),
        BlockData::text("alpha beta gamma"),
    ]);
    let primary = vec![
        MatchAnchor {
            block_idx: 0,
            raw_range: 0..2,
        },
        MatchAnchor {
            block_idx: 0,
            raw_range: 3..5,
        },
        MatchAnchor {
            block_idx: 1,
            raw_range: 6..6, // empty anchor at exact start of "beta"
        },
        MatchAnchor {
            block_idx: 1,
            raw_range: 11..16, // "gamma" -> global index 3 (base=2, rel=1)
        },
        MatchAnchor {
            block_idx: 1,
            raw_range: 5..6, // exact space gap between "alpha"(0..5) and "beta"(6..10) -> uncovered -> idx 4
        },
        MatchAnchor {
            block_idx: 1,
            raw_range: 10..11, // exact space gap between "beta"(6..10) and "gamma"(11..16) -> uncovered -> idx 5
        },
    ];
    // Secondary anchors: empty anchor at 5..5 (end of "alpha", must NOT bleed into "beta" or "gamma"),
    // and empty anchor strictly outside at 20..20 (hits nothing).
    let secondary = vec![
        MatchAnchor {
            block_idx: 1,
            raw_range: 5..5,
        },
        MatchAnchor {
            block_idx: 1,
            raw_range: 20..20,
        },
    ];
    let map = build_document_map_with_secondary(&doc, &primary, &secondary, &HashMap::new());
    let laid = compute_document_map_layout(&map, &BTreeSet::new(), 240.0);
    let b1 = &laid.items[1];
    let b1_pills = &laid.pills[b1.pill_start..b1.pill_end];
    assert_eq!(b1_pills.len(), 5, "3 words + 2 uncovered whitespace matches");
    // "alpha" (0..5): no primary hit (5..6 does not overlap 0..5), yes secondary hit (5..5 <= 5).
    assert_eq!(b1_pills[0].match_idx, None);
    assert!(b1_pills[0].secondary_hit);
    // "beta" (6..10): primary hit 2 (empty 6..6 >= 6 && <= 10), no secondary hit (5..5 < 6).
    assert_eq!(b1_pills[1].match_idx, Some(2));
    assert!(!b1_pills[1].secondary_hit);
    // "gamma" (11..16): primary hit 3 (2 + 1), no secondary hit (20..20 > 16).
    assert_eq!(b1_pills[2].match_idx, Some(3));
    assert!(!b1_pills[2].secondary_hit);
    // Uncovered matches at exact global indices 4 and 5 (kills base + rel -> base - rel / base * rel).
    assert_eq!(b1_pills[3].match_idx, Some(4));
    assert!(!b1_pills[3].secondary_hit);
    assert_eq!(b1_pills[4].match_idx, Some(5));
    assert!(!b1_pills[4].secondary_hit);
}

#[test]
fn virtualized_doc_map_tracks_secondary_block_range_collapsed_hits_and_lru_retention() {
    use folio_core::{BlockData, DocumentBuffer};
    use folio_spell::DocSpellIssue;
    use folio_ui::{
        DocumentMapCamera, DocumentMapItemVisual, DocumentMapMatches, DocumentMapSource,
        DocumentMapViewport, WordPillLru, compute_viewport_camera_frame,
    };
    use std::collections::{BTreeSet, HashMap};
    use std::sync::Arc;

    let vdoc = DocumentBuffer::from_blocks(vec![
        BlockData::heading(1, "Clean Section"),
        BlockData::text("clean paragraph one"),
        BlockData::heading(1, "Misspelled Section"),
        BlockData::text("first badwrd"),
        BlockData::text("second badwrd"),
        BlockData::text("clean trailing paragraph"),
    ]);
    let spell_issues = vec![
        DocSpellIssue::spelling(3, 6..12, "badwrd".into()),
        DocSpellIssue::spelling(4, 7..13, "badwrd".into()),
    ];
    let sec_matches = DocumentMapMatches::from_spell_issues(&spell_issues, 1);
    assert!(!sec_matches.has_block_match(1));
    assert!(sec_matches.has_block_match(3));
    assert!(!sec_matches.has_range_match(1..2));
    assert!(sec_matches.has_range_match(3..4)); // count == 1
    assert!(sec_matches.has_range_match(3..5)); // count == 2

    let vsource = DocumentMapSource {
        snapshot: vdoc.snapshot(),
        matches: Arc::new(DocumentMapMatches::default()),
        secondary_matches: Arc::new(sec_matches),
        image_aspects: Arc::new(HashMap::new()),
        doc_id: 77,
        doc_version: vdoc.version(),
        ..DocumentMapSource::empty()
    };

    // Uncollapsed: check per-block `has_secondary_match` AND LRU retains all 4 prose blocks without evicting early.
    let mut lru = WordPillLru::new();
    let open_frame = compute_viewport_camera_frame(
        &vsource,
        &BTreeSet::new(),
        DocumentMapViewport {
            width: 248.0,
            height: 500.0,
            camera: DocumentMapCamera::default(),
        },
        &mut lru,
    );
    assert_eq!(lru.len(), 4, "WordPillLru must retain all 4 prose blocks below cap");
    assert!(!open_frame.layout.items[1].has_secondary_match);
    assert!(open_frame.layout.items[3].has_secondary_match);
    assert!(open_frame.layout.items[4].has_secondary_match);
    assert!(!open_frame.layout.items[5].has_secondary_match);

    // Collapsed both headings: Heading 0 reports `collapsed_secondary_hit: false`,
    // Heading 2 reports `collapsed_secondary_hit: true`.
    let collapsed = BTreeSet::from([vdoc.block(0).id, vdoc.block(2).id]);
    let col_frame = compute_viewport_camera_frame(
        &vsource,
        &collapsed,
        DocumentMapViewport {
            width: 248.0,
            height: 500.0,
            camera: DocumentMapCamera::default(),
        },
        &mut lru,
    );
    assert!(matches!(
        col_frame.layout.items[0].visual,
        DocumentMapItemVisual::Heading {
            collapsed: true,
            collapsed_secondary_hit: false,
            ..
        }
    ));
    assert!(matches!(
        col_frame.layout.items[1].visual,
        DocumentMapItemVisual::Heading {
            collapsed: true,
            collapsed_secondary_hit: true,
            ..
        }
    ));
}

#[test]
fn document_map_preserves_search_and_spell_highlights_on_screenplay_blocks_and_scenes() {
    use folio_core::ScriptElementKind;
    use folio_ui::{DocumentMapBlockKind, build_document_map_with_secondary};

    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::heading(1, "ACT I"),
        BlockData::script(ScriptElementKind::SceneHeading, "INT. ARCHIVE - DAY"),
        BlockData::script(ScriptElementKind::Action, "A dust mote drifts."),
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Parenthetical, "(whispering)"),
        BlockData::script(ScriptElementKind::Dialogue, "Check the ledger."),
        BlockData::script(ScriptElementKind::Transition, "CUT TO:"),
        BlockData::script(ScriptElementKind::Shot, "CLOSE ON LEDGER"),
    ]);

    let search_hits = vec![
        MatchAnchor {
            block_idx: 1,
            raw_range: 5..12,
        },
        MatchAnchor {
            block_idx: 5,
            raw_range: 10..16,
        },
    ];
    let spell_hits = vec![MatchAnchor {
        block_idx: 2,
        raw_range: 2..6,
    }];

    let data = build_document_map_with_secondary(&doc, &search_hits, &spell_hits, &HashMap::new());
    assert!(matches!(
        data.blocks[1].kind,
        DocumentMapBlockKind::SceneHeading { .. }
    ));
    assert_eq!(data.blocks[2].kind, DocumentMapBlockKind::ScriptAction);
    assert_eq!(data.blocks[3].kind, DocumentMapBlockKind::ScriptCharacter);
    assert_eq!(
        data.blocks[4].kind,
        DocumentMapBlockKind::ScriptParenthetical
    );
    assert_eq!(data.blocks[5].kind, DocumentMapBlockKind::ScriptDialogue);
    assert_eq!(data.blocks[6].kind, DocumentMapBlockKind::ScriptTransition);
    assert_eq!(data.blocks[7].kind, DocumentMapBlockKind::ScriptShot);

    assert_eq!(data.blocks[1].block_matches, vec![0]);
    assert_eq!(data.blocks[5].block_matches, vec![1]);
    assert!(data.blocks[2].has_secondary_match);

    // Collapsing Scene 1 absorbs Dialogue search match (1) and Action spell match!
    let collapsed = BTreeSet::from([doc.block(1).id]);
    let layout = compute_document_map_layout(&data, &collapsed, 260.0);
    assert_eq!(layout.items.len(), 2);
    assert!(matches!(
        layout.items[1].visual,
        DocumentMapItemVisual::SceneHeading {
            collapsed: true,
            collapsed_match_count: 1,
            collapsed_first_match: Some(1),
            collapsed_secondary_hit: true,
            ..
        }
    ));
}

#[test]
fn screenplay_body_blocks_emit_real_word_pills_with_mass_and_right_aligned_transitions() {
    use folio_core::ScriptElementKind;

    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::SceneHeading, "INT. ARCHIVE - DAY"),
        BlockData::script(ScriptElementKind::Action, "Rain falls."),
        BlockData::script(
            ScriptElementKind::Action,
            "Water streaks down the tall arched windows while distant thunder rolls across the courtyard and illuminates rows of dusty leather ledgers along every wooden shelf.",
        ),
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Parenthetical, "(softly breathing)"),
        BlockData::script(ScriptElementKind::Dialogue, "No way."),
        BlockData::script(
            ScriptElementKind::Dialogue,
            "Every single entry in this entire catalog was altered before midnight and nobody at the desk noticed the missing page numbers or the fresh ink smudged across the margin.",
        ),
        BlockData::script(ScriptElementKind::Transition, "CUT TO:"),
        BlockData::script(ScriptElementKind::Shot, "CLOSE ON THE KEY"),
        BlockData::script(ScriptElementKind::Action, ""),
    ]);

    let data = build_document_map(&doc, &[], &HashMap::new());
    let eager = compute_document_map_layout(&data, &BTreeSet::new(), 280.0);

    let source = DocumentMapSource {
        snapshot: doc.snapshot(),
        matches: Arc::new(DocumentMapMatches::default()),
        secondary_matches: Arc::new(DocumentMapMatches::default()),
        image_aspects: Arc::new(HashMap::new()),
        doc_id: 77,
        doc_version: doc.version(),
        ..DocumentMapSource::empty()
    };
    let mut lru = WordPillLru::new();
    let vframe = compute_viewport_camera_frame(
        &source,
        &BTreeSet::new(),
        DocumentMapViewport {
            width: 280.0,
            height: 800.0,
            camera: DocumentMapCamera::default(),
        },
        &mut lru,
    );

    let expected_counts = [
        (1usize, 2usize),  // short Action
        (2, 25),           // long Action
        (3, 1),            // Character
        (4, 2),            // Parenthetical
        (5, 2),            // short Dialogue
        (6, 29),           // long Dialogue
        (7, 2),            // Transition
        (8, 4),            // Shot
        (9, 0),            // empty Action
    ];

    for (mode, layout, expected_right_edge) in [
        ("eager", &eager, 280.0 - 13.0),
        ("virtual", &vframe.layout, 280.0 - 10.0),
    ] {
        for &(blk_idx, want_pills) in &expected_counts {
            let item = layout
                .items
                .iter()
                .find(|it| it.block_idx == blk_idx)
                .unwrap_or_else(|| panic!("{mode}: missing item for block {blk_idx}"));
            let got = item.pill_end - item.pill_start;
            assert_eq!(
                got, want_pills,
                "{mode}: block {blk_idx} must emit {want_pills} real word pills, got {got}"
            );
        }

        let item_of = |blk: usize| layout.items.iter().find(|it| it.block_idx == blk).unwrap();
        let pills_of = |blk: usize| {
            let it = item_of(blk);
            &layout.pills[it.pill_start..it.pill_end]
        };

        // Visual mass: longer Action and Dialogue wrap across multiple pill rows taller than short ones.
        let short_act_h = item_of(1).y_bot - item_of(1).y_top;
        let long_act_h = item_of(2).y_bot - item_of(2).y_top;
        assert!(
            long_act_h > short_act_h + 5.0,
            "{mode}: 25-word Action ({long_act_h}) must wrap taller than 2-word Action ({short_act_h})"
        );
        let long_act_rows: BTreeSet<i32> = pills_of(2).iter().map(|p| (p.y * 10.0) as i32).collect();
        assert!(
            long_act_rows.len() >= 2,
            "{mode}: 25-word Action must wrap onto >= 2 pill rows"
        );
        let short_dlg_h = item_of(5).y_bot - item_of(5).y_top;
        let long_dlg_h = item_of(6).y_bot - item_of(6).y_top;
        assert!(
            long_dlg_h > short_dlg_h + 10.0,
            "{mode}: 29-word Dialogue ({long_dlg_h}) must be taller than 2-word Dialogue ({short_dlg_h})"
        );
        let long_dlg_rows: BTreeSet<i32> = pills_of(6).iter().map(|p| (p.y * 10.0) as i32).collect();
        assert!(
            long_dlg_rows.len() >= 3,
            "{mode}: 29-word Dialogue must wrap onto >= 3 pill rows"
        );

        // Screenplay column indentation ordering: Action == Shot < Dialogue < Parenthetical < Character.
        let action_x = pills_of(1)[0].x;
        let shot_x = pills_of(8)[0].x;
        let dlg_x = pills_of(5)[0].x;
        let paren_x = pills_of(4)[0].x;
        let char_x = pills_of(3)[0].x;
        assert!((action_x - shot_x).abs() < 0.5, "{mode}: Shot must align with Action");
        assert!(
            action_x < dlg_x && dlg_x < paren_x && paren_x < char_x,
            "{mode}: expected action({action_x}) < dialogue({dlg_x}) < paren({paren_x}) < char({char_x})"
        );

        // Transition pills align flush right to the column right edge.
        let trans_right = pills_of(7)
            .iter()
            .map(|p| p.x + p.width)
            .fold(f32::NEG_INFINITY, f32::max);
        assert!(
            (trans_right - expected_right_edge).abs() < 0.75,
            "{mode}: Transition right edge {trans_right} must align flush to {expected_right_edge}"
        );

        // Empty Action reserves positive placeholder height with zero pills.
        let empty_item = item_of(9);
        assert!(empty_item.y_bot > empty_item.y_top);
    }
}

#[test]
fn screenplay_outline_single_misspelled_word_marks_only_that_one_pill() {
    use folio_core::ScriptElementKind;
    use folio_spell::DocSpellIssue;
    use folio_ui::build_document_map_with_secondary;

    let action_text = "The old ferey waits by the dark stone pier.";
    let dialogue_text = "I never trusted that ferey captain at all.";
    let spaces_text = "Rain  falls.";
    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::SceneHeading, "EXT. HARBOR - NIGHT"),
        BlockData::script(ScriptElementKind::Action, action_text),
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Dialogue, dialogue_text),
        BlockData::script(ScriptElementKind::Action, spaces_text),
    ]);

    let ferey_act_start = action_text.find("ferey").unwrap();
    let pier_start = action_text.find("pier").unwrap();
    let ferey_dlg_start = dialogue_text.find("ferey").unwrap();

    let primary_anchors = vec![MatchAnchor {
        block_idx: 1,
        raw_range: pier_start..(pier_start + 4),
    }];
    let secondary_anchors = vec![
        MatchAnchor {
            block_idx: 1,
            raw_range: ferey_act_start..(ferey_act_start + 5),
        },
        MatchAnchor {
            block_idx: 3,
            raw_range: ferey_dlg_start..(ferey_dlg_start + 5),
        },
        // Strictly between-words lint (consecutive spaces): must mark ZERO word pills!
        MatchAnchor {
            block_idx: 4,
            raw_range: 4..6,
        },
    ];

    let data = build_document_map_with_secondary(
        &doc,
        &primary_anchors,
        &secondary_anchors,
        &HashMap::new(),
    );
    let eager = compute_document_map_layout(&data, &BTreeSet::new(), 280.0);

    let primary_spans = vec![folio_core::SearchMatchSpan {
        block_idx: 1,
        start: pier_start as u32,
        end: (pier_start + 4) as u32,
    }];
    let primary_runs = vec![BlockMatchRun {
        block_idx: 1,
        first_match: 0,
        count: 1,
    }];
    let spell_issues = vec![
        DocSpellIssue::spelling(1, ferey_act_start..(ferey_act_start + 5), "ferey".into()),
        DocSpellIssue::spelling(3, ferey_dlg_start..(ferey_dlg_start + 5), "ferey".into()),
        DocSpellIssue::spelling(4, 4..6, "  ".into()),
    ];
    let source = DocumentMapSource {
        snapshot: doc.snapshot(),
        matches: Arc::new(DocumentMapMatches::from_search(
            Arc::new(primary_spans),
            Arc::new(primary_runs),
            1,
        )),
        secondary_matches: Arc::new(DocumentMapMatches::from_spell_issues(&spell_issues, 1)),
        image_aspects: Arc::new(HashMap::new()),
        doc_id: 78,
        doc_version: doc.version(),
        ..DocumentMapSource::empty()
    };
    let mut lru = WordPillLru::new();
    let vframe = compute_viewport_camera_frame(
        &source,
        &BTreeSet::new(),
        DocumentMapViewport {
            width: 280.0,
            height: 600.0,
            camera: DocumentMapCamera::default(),
        },
        &mut lru,
    );

    for (mode, layout) in [("eager", &eager), ("virtual", &vframe.layout)] {
        let pills_of = |blk: usize| {
            let it = layout.items.iter().find(|it| it.block_idx == blk).unwrap();
            &layout.pills[it.pill_start..it.pill_end]
        };

        let act_pills = pills_of(1);
        assert_eq!(act_pills.len(), 9, "{mode}: Action has 9 words");
        assert_eq!(
            act_pills.iter().filter(|p| p.secondary_hit).count(),
            1,
            "{mode}: only the single misspelled word 'ferey' may set secondary_hit"
        );
        assert!(act_pills[2].secondary_hit, "{mode}: word index 2 ('ferey') must be secondary_hit");
        assert_eq!(
            act_pills.iter().filter(|p| p.match_idx.is_some()).count(),
            1,
            "{mode}: only the single matched word 'pier.' may set match_idx"
        );
        assert_eq!(act_pills[8].match_idx, Some(0));

        let dlg_pills = pills_of(3);
        assert_eq!(dlg_pills.len(), 8, "{mode}: Dialogue has 8 words");
        assert_eq!(
            dlg_pills.iter().filter(|p| p.secondary_hit).count(),
            1,
            "{mode}: only 'ferey' in Dialogue may set secondary_hit"
        );
        assert!(dlg_pills[4].secondary_hit);

        let spaces_pills = pills_of(4);
        assert_eq!(spaces_pills.len(), 2);
        assert_eq!(
            spaces_pills.iter().filter(|p| p.secondary_hit).count(),
            0,
            "{mode}: between-word lint must not paint word pills red"
        );
    }
}

fn assert_dual_dialogue_layout(mode: &str, layout: &folio_ui::doc_map::DocumentMapLayout) {
    let item_of = |blk: usize| {
        layout
            .items
            .iter()
            .find(|it| it.block_idx == blk)
            .unwrap_or_else(|| panic!("{mode}: missing item for block {blk}"))
    };
    let pills_of = |blk: usize| {
        let it = item_of(blk);
        &layout.pills[it.pill_start..it.pill_end]
    };

    // Every block in the pair gets its own real item with its own real word count.
    assert_eq!(pills_of(2).len(), 1, "{mode}: ELIAS has 1 pill");
    assert_eq!(pills_of(3).len(), 2, "{mode}: (leaning in) has 2 pills");
    assert_eq!(pills_of(4).len(), 11, "{mode}: left dialogue has 11 pills");
    assert_eq!(pills_of(5).len(), 1, "{mode}: MARA has 1 pill");
    assert_eq!(pills_of(6).len(), 5, "{mode}: right dialogue has 5 pills");

    // Left and right Character cues start at the exact same vertical Y.
    let left_char = item_of(2);
    let right_char = item_of(5);
    assert!(
        (left_char.y_top - right_char.y_top).abs() < 0.5,
        "{mode}: dual columns must share top Y (left={}, right={})",
        left_char.y_top,
        right_char.y_top
    );

    // Strictly side-by-side: every left pill ends strictly left of every right pill!
    let left_max_x = [2, 3, 4]
        .into_iter()
        .flat_map(|b| pills_of(b).iter())
        .map(|p| p.x + p.width)
        .fold(f32::NEG_INFINITY, f32::max);
    let right_min_x = [5, 6]
        .into_iter()
        .flat_map(|b| pills_of(b).iter())
        .map(|p| p.x)
        .fold(f32::INFINITY, f32::min);
    assert!(
        left_max_x + 4.0 <= right_min_x,
        "{mode}: left pills max_x ({left_max_x}) must be strictly left of right pills min_x ({right_min_x})"
    );

    // Following Action block sits below the taller of the two columns.
    let pair_bot = item_of(4).y_bot.max(item_of(6).y_bot);
    assert!(
        item_of(7).y_top >= pair_bot,
        "{mode}: next block y_top ({}) must sit below dual pair bottom ({pair_bot})",
        item_of(7).y_top
    );

    // Clicking a right-column pill hits the RIGHT speaker's block (not the left column!).
    let mara_pill = pills_of(5)[0];
    assert_eq!(
        hit_test_document_map(
            layout,
            mara_pill.x + mara_pill.width * 0.5,
            mara_pill.y + mara_pill.height * 0.5,
            false,
        ),
        Some(DocumentMapHit::Block(5)),
        "{mode}: clicking right-column MARA pill must hit block 5"
    );

    let elias_pill = pills_of(2)[0];
    assert_eq!(
        hit_test_document_map(
            layout,
            elias_pill.x + elias_pill.width * 0.5,
            elias_pill.y + elias_pill.height * 0.5,
            false,
        ),
        Some(DocumentMapHit::Block(2)),
        "{mode}: clicking left-column ELIAS pill must hit block 2"
    );

    // Clicking the matched pill in right-column Dialogue selects Match(0).
    let matched_pill = pills_of(6)
        .iter()
        .find(|p| p.match_idx == Some(0))
        .expect("matched pill in right dialogue");
    assert_eq!(
        hit_test_document_map(
            layout,
            matched_pill.x + matched_pill.width * 0.5,
            matched_pill.y + matched_pill.height * 0.5,
            true,
        ),
        Some(DocumentMapHit::Match(0)),
        "{mode}: clicking matched right-column pill must return Match(0)"
    );
}

#[test]
fn dual_dialogue_outline_renders_side_by_side_columns_and_hit_tests_right_column_in_eager_and_virtual_modes() {
    use folio_core::ScriptElementKind;

    let right_dlg_text = "No, we wait until morning.";
    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::SceneHeading, "INT. COFFEE SHOP - DAY"),
        BlockData::script(ScriptElementKind::Action, "They argue across the table."),
        BlockData::script(ScriptElementKind::Character, "ELIAS"),
        BlockData::script(ScriptElementKind::Parenthetical, "(leaning in)"),
        BlockData::script(
            ScriptElementKind::Dialogue,
            "We need to catch the midnight train before the storm hits.",
        ),
        BlockData::Script {
            kind: ScriptElementKind::Character,
            text: "MARA".into(),
            dual: true,
        },
        BlockData::script(ScriptElementKind::Dialogue, right_dlg_text),
        BlockData::script(ScriptElementKind::Action, "Silence settles."),
    ]);

    let morning_start = right_dlg_text.find("morning").unwrap();
    let anchors = vec![MatchAnchor {
        block_idx: 6,
        raw_range: morning_start..(morning_start + 7),
    }];
    let data = build_document_map(&doc, &anchors, &HashMap::new());
    let eager = compute_document_map_layout(&data, &BTreeSet::new(), 280.0);

    let spans = vec![folio_core::SearchMatchSpan {
        block_idx: 6,
        start: morning_start as u32,
        end: (morning_start + 7) as u32,
    }];
    let runs = vec![BlockMatchRun {
        block_idx: 6,
        first_match: 0,
        count: 1,
    }];
    let source = DocumentMapSource {
        snapshot: doc.snapshot(),
        matches: Arc::new(DocumentMapMatches::from_search(
            Arc::new(spans),
            Arc::new(runs),
            1,
        )),
        secondary_matches: Arc::new(DocumentMapMatches::default()),
        image_aspects: Arc::new(HashMap::new()),
        doc_id: 79,
        doc_version: doc.version(),
        ..DocumentMapSource::empty()
    };
    let mut lru = WordPillLru::new();
    let vframe_top = compute_viewport_camera_frame(
        &source,
        &BTreeSet::new(),
        DocumentMapViewport {
            width: 280.0,
            height: 600.0,
            camera: DocumentMapCamera::default(),
        },
        &mut lru,
    );
    // Camera anchored right inside the right-hand Dual Dialogue block (block 6) must back up
    // cleanly to include the full paired left + right columns!
    let block6_y = doc.block_y_offset(6) + f64::from(folio_ui::DOCUMENT_TOP_PADDING_PX);
    let vframe_mid = compute_viewport_camera_frame(
        &source,
        &BTreeSet::new(),
        DocumentMapViewport {
            width: 280.0,
            height: 600.0,
            camera: DocumentMapCamera {
                editor_scroll_y: block6_y,
                editor_viewport_h: 200.0,
            },
        },
        &mut lru,
    );

    assert_dual_dialogue_layout("eager", &eager);
    assert_dual_dialogue_layout("virtual-top", &vframe_top.layout);
    assert_dual_dialogue_layout("virtual-mid", &vframe_mid.layout);
}

#[test]
fn scene_heading_indent_spacing_and_body_child_x_match_exact_geometry_in_eager_and_virtual_modes() {
    use folio_core::ScriptElementKind;

    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::SceneHeading, "INT. EMPTY - DAY"),
        BlockData::script(ScriptElementKind::SceneHeading, "INT. ROOM - DAY"),
        BlockData::script(ScriptElementKind::Action, "Top scene action."),
        BlockData::heading(1, "Act One"),
        BlockData::script(ScriptElementKind::SceneHeading, "INT. LAB - DAY"),
        BlockData::script(ScriptElementKind::Action, "Act one action."),
        BlockData::heading(2, "Sequence Two"),
        BlockData::script(ScriptElementKind::SceneHeading, "INT. VAULT - NIGHT"),
        BlockData::script(ScriptElementKind::Action, "Vault action."),
        BlockData::heading(2, "Interlude"),
        BlockData::text("Prose after interlude."),
        BlockData::heading(4, "Deep Subact"),
        BlockData::script(ScriptElementKind::SceneHeading, "EXT. ROOF - DAWN"),
    ]);

    let data = build_document_map(&doc, &[], &HashMap::new());
    let eager = compute_document_map_layout(&data, &BTreeSet::new(), 280.0);

    let source = DocumentMapSource {
        snapshot: doc.snapshot(),
        matches: Arc::new(DocumentMapMatches::default()),
        secondary_matches: Arc::new(DocumentMapMatches::default()),
        image_aspects: Arc::new(HashMap::new()),
        doc_id: 80,
        doc_version: doc.version(),
        ..DocumentMapSource::empty()
    };
    let mut lru = WordPillLru::new();
    let vframe = compute_viewport_camera_frame(
        &source,
        &BTreeSet::new(),
        DocumentMapViewport {
            width: 280.0,
            height: 800.0,
            camera: DocumentMapCamera::default(),
        },
        &mut lru,
    );

    for (mode, layout) in [("eager", &eager), ("virtual", &vframe.layout)] {
        let item_of = |blk: usize| {
            layout
                .items
                .iter()
                .find(|it| it.block_idx == blk)
                .unwrap_or_else(|| panic!("{mode}: missing block {blk}"))
        };
        let first_pill_x = |blk: usize| {
            let it = item_of(blk);
            layout.pills[it.pill_start].x
        };

        let assert_scene = |blk: usize, want_chev: f32, want_text: f32, want_children: bool| {
            match item_of(blk).visual {
                DocumentMapItemVisual::SceneHeading {
                    chevron_x,
                    text_x,
                    has_children,
                    ..
                } => {
                    assert!((chevron_x - want_chev).abs() < 0.05, "{mode} blk {blk}: chevron_x {chevron_x} != {want_chev}");
                    assert!((text_x - want_text).abs() < 0.05, "{mode} blk {blk}: text_x {text_x} != {want_text}");
                    assert_eq!(has_children, want_children, "{mode} blk {blk}: has_children");
                }
                ref other => panic!("{mode} blk {blk}: expected SceneHeading, got {other:?}"),
            }
        };

        assert_scene(0, 13.0, 26.0, false);
        assert_scene(1, 13.0, 26.0, true);
        assert_scene(4, 21.0, 34.0, true);
        assert_scene(7, 29.0, 42.0, true);
        assert_scene(12, 37.0, 50.0, false);

        // Exact vertical spacing: PAD_Y=10.0, row_h=17.5, HEADING_GAP=3.5, top_margin=4.0.
        let s0 = item_of(0);
        let s1 = item_of(1);
        let a2 = item_of(2);
        assert!((s0.y_top - 10.0).abs() < 0.05, "{mode}: s0.y_top={}", s0.y_top);
        assert!((s0.y_bot - 27.5).abs() < 0.05, "{mode}: s0.y_bot={}", s0.y_bot);
        assert!((s1.y_top - 35.0).abs() < 0.05, "{mode}: s1.y_top={}", s1.y_top);
        assert!((s1.y_bot - 52.5).abs() < 0.05, "{mode}: s1.y_bot={}", s1.y_bot);
        assert!((a2.y_top - 56.0).abs() < 0.05, "{mode}: a2.y_top={}", a2.y_top);

        // Exact child X under top-level scene, H1+scene, H2+scene (sc > md), and H2-after-scene (md > sc).
        assert!((first_pill_x(2) - 26.0).abs() < 0.05, "{mode}: blk 2 x={}", first_pill_x(2));
        assert!((first_pill_x(5) - 34.0).abs() < 0.05, "{mode}: blk 5 x={}", first_pill_x(5));
        assert!((first_pill_x(8) - 42.0).abs() < 0.05, "{mode}: blk 8 x={}", first_pill_x(8));
        assert!((first_pill_x(10) - 34.0).abs() < 0.05, "{mode}: blk 10 x={}", first_pill_x(10));
    }

    // Headingless, sceneless screenplay body block starts at PAD_X = 13.0 in virtual mode too.
    let headless = DocumentBuffer::from_blocks(vec![BlockData::script(
        ScriptElementKind::Action,
        "Lone action line.",
    )]);
    let hsource = DocumentMapSource {
        snapshot: headless.snapshot(),
        matches: Arc::new(DocumentMapMatches::default()),
        secondary_matches: Arc::new(DocumentMapMatches::default()),
        image_aspects: Arc::new(HashMap::new()),
        doc_id: 81,
        doc_version: headless.version(),
        ..DocumentMapSource::empty()
    };
    let hframe = compute_viewport_camera_frame(
        &hsource,
        &BTreeSet::new(),
        DocumentMapViewport {
            width: 280.0,
            height: 200.0,
            camera: DocumentMapCamera::default(),
        },
        &mut lru,
    );
    assert!((hframe.layout.pills[0].x - 13.0).abs() < 0.05);
}

fn block_pill_row_count(layout: &folio_ui::doc_map::DocumentMapLayout, blk: usize) -> usize {
    let it = layout.items.iter().find(|it| it.block_idx == blk).unwrap();
    layout.pills[it.pill_start..it.pill_end]
        .iter()
        .map(|p| (p.y * 10.0) as i32)
        .collect::<BTreeSet<_>>()
        .len()
}

fn block_pill_max_right(layout: &folio_ui::doc_map::DocumentMapLayout, blk: usize) -> f32 {
    let it = layout.items.iter().find(|it| it.block_idx == blk).unwrap();
    layout.pills[it.pill_start..it.pill_end]
        .iter()
        .map(|p| p.x + p.width)
        .fold(f32::NEG_INFINITY, f32::max)
}

#[test]
fn screenplay_body_columns_enforce_exact_wrapping_proportions() {
    use folio_core::ScriptElementKind;

    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::SceneHeading, "INT. ARCHIVE - DAY"),
        BlockData::script(
            ScriptElementKind::Character,
            "LIEUTENANT COMMANDER ALEXANDER HENDERSON JUNIOR FOURTH OF THE ARCHIVE GUARD",
        ),
        BlockData::script(
            ScriptElementKind::Parenthetical,
            "(quietly adjusting his heavy brass spectacles while scanning the darkened ledger shelves slowly)",
        ),
        BlockData::script(
            ScriptElementKind::Dialogue,
            "Every single entry in this entire catalog was altered before midnight and nobody at the desk noticed the missing page numbers.",
        ),
        BlockData::script(
            ScriptElementKind::Transition,
            "SMASH CUT BACK TO THE FLOODED BASEMENT ARCHIVE CORRIDOR OUTSIDE THE VAULT DOOR IMMEDIATELY:",
        ),
    ]);

    let data = build_document_map(&doc, &[], &HashMap::new());
    let layout = compute_document_map_layout(&data, &BTreeSet::new(), 280.0);
    let pills_of = |blk: usize| {
        let it = layout.items.iter().find(|it| it.block_idx == blk).unwrap();
        &layout.pills[it.pill_start..it.pill_end]
    };

    // Scene child rect: x = 26.0, max_x = 267.0, width = 241.0.
    let bx = 26.0_f32;
    let w = 241.0_f32;
    let row_right = bx + w;

    assert!((pills_of(1)[0].x - (bx + w * 0.367)).abs() < 0.1);
    assert!(block_pill_row_count(&layout, 1) >= 2 && block_pill_max_right(&layout, 1) <= row_right + 0.1);

    let paren_max = bx + w * (1.0 - 0.317);
    assert!((pills_of(2)[0].x - (bx + w * 0.267)).abs() < 0.1);
    assert!(block_pill_row_count(&layout, 2) >= 2);
    assert!(
        block_pill_max_right(&layout, 2) <= paren_max + 0.1
            && block_pill_max_right(&layout, 2) > paren_max - 30.0
    );

    let dlg_max = bx + w * 0.75;
    assert!((pills_of(3)[0].x - (bx + w * 0.167)).abs() < 0.1);
    assert!(block_pill_row_count(&layout, 3) >= 2);
    assert!(
        block_pill_max_right(&layout, 3) <= dlg_max + 0.1
            && block_pill_max_right(&layout, 3) > dlg_max - 30.0
    );

    let trans_start = bx + w * 0.45;
    assert!(block_pill_row_count(&layout, 4) >= 2);
    assert!(pills_of(4).iter().all(|p| p.x >= trans_start - 0.1));
    assert!((block_pill_max_right(&layout, 4) - row_right).abs() < 0.75);
}

#[test]
fn screenplay_dual_columns_enforce_exact_geometry() {
    use folio_core::ScriptElementKind;
    use folio_ui::doc_map::DualDialogueSide;

    // Dual dialogue pair terminating at the very end of the document (`right_end == blocks.len()`).
    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::SceneHeading, "INT. ARCHIVE - DAY"),
        BlockData::script(ScriptElementKind::Character, "ELIAS"),
        BlockData::script(
            ScriptElementKind::Parenthetical,
            "(leaning forward slowly while tapping the wooden desk firmly)",
        ),
        BlockData::script(
            ScriptElementKind::Dialogue,
            "We must leave before midnight arrives.",
        ),
        BlockData::Script {
            kind: ScriptElementKind::Character,
            text: "MARA".into(),
            dual: true,
        },
        BlockData::script(
            ScriptElementKind::Dialogue,
            "Stay calm and wait right here until morning comes.",
        ),
    ]);

    let data = build_document_map(&doc, &[], &HashMap::new());
    let layout = compute_document_map_layout(&data, &BTreeSet::new(), 280.0);
    let item_of = |blk: usize| layout.items.iter().find(|it| it.block_idx == blk).unwrap();
    let pills_of = |blk: usize| {
        let it = item_of(blk);
        &layout.pills[it.pill_start..it.pill_end]
    };

    let bx = 26.0_f32;
    let col_w = (241.0_f32 - 6.0) * 0.5;
    let right_x = bx + col_w + 6.0;

    assert!(matches!(
        item_of(1).visual,
        DocumentMapItemVisual::ScriptCharacter { x, width, dual: Some(DualDialogueSide::Left) }
            if (x - bx).abs() < 0.05 && (width - col_w).abs() < 0.05
    ));
    assert!((pills_of(1)[0].x - (bx + col_w * 0.22)).abs() < 0.1);

    assert!(matches!(
        item_of(2).visual,
        DocumentMapItemVisual::ScriptParenthetical { x, width, dual: Some(DualDialogueSide::Left) }
            if (x - bx).abs() < 0.05 && (width - col_w).abs() < 0.05
    ));
    assert!((pills_of(2)[0].x - (bx + col_w * 0.12)).abs() < 0.1);
    let dual_paren_max = bx + col_w * 0.88;
    assert!(block_pill_row_count(&layout, 2) >= 2);
    assert!(
        block_pill_max_right(&layout, 2) <= dual_paren_max + 0.1
            && block_pill_max_right(&layout, 2) > dual_paren_max - 25.0
    );

    assert!(matches!(
        item_of(5).visual,
        DocumentMapItemVisual::ScriptDialogue { x, width, dual: Some(DualDialogueSide::Right) }
            if (x - right_x).abs() < 0.05 && (width - col_w).abs() < 0.05
    ));
    assert!(block_pill_row_count(&layout, 5) < pills_of(5).len());
    assert!(block_pill_max_right(&layout, 5) <= right_x + col_w + 0.1);

    for blk in 1..=5 {
        let it = item_of(blk);
        assert_eq!(it.covered_block_end, blk + 1);
        assert_eq!(it.subtree_block_end, blk + 1);
    }
    assert!((item_of(2).y_top - (item_of(1).y_bot + 5.5)).abs() < 0.05);
    assert!((item_of(3).y_top - (item_of(2).y_bot + 5.5)).abs() < 0.05);
    assert!((item_of(5).y_top - (item_of(4).y_bot + 5.5)).abs() < 0.05);
}

#[test]
fn screenplay_orphan_left_dual_block_falls_back_to_single_column() {
    use folio_ui::doc_map::{DocumentMapBlock, DocumentMapBlockKind, DocumentMapData, DualDialogueSide};

    // Orphan Left dual block without a following Right block falls back to single-column layout.
    let make_blk = |block_idx: usize, block_id: u64, kind: DocumentMapBlockKind, dual_side| {
        DocumentMapBlock {
            block_idx,
            block_id,
            kind,
            dual_side,
            words: vec![folio_ui::match_review::MatchMinimapWord {
                len: 4,
                match_idx: None,
                secondary_hit: false,
            }],
            block_matches: Vec::new(),
            has_secondary_match: false,
            flags: folio_core::BlockFlags::default(),
        }
    };
    let orphan_data = DocumentMapData {
        blocks: vec![
            make_blk(0, 101, DocumentMapBlockKind::ScriptCharacter, Some(DualDialogueSide::Left)),
            make_blk(1, 102, DocumentMapBlockKind::ScriptAction, None),
            make_blk(2, 103, DocumentMapBlockKind::ScriptCharacter, Some(DualDialogueSide::Left)),
        ],
    };
    let orphan_layout = compute_document_map_layout(&orphan_data, &BTreeSet::new(), 280.0);
    assert_eq!(orphan_layout.items.len(), 3);
    assert!(matches!(
        orphan_layout.items[0].visual,
        DocumentMapItemVisual::ScriptCharacter { dual: None, .. }
    ));
    assert!(matches!(
        orphan_layout.items[2].visual,
        DocumentMapItemVisual::ScriptCharacter { dual: None, .. }
    ));
}

fn count_matching_pixels(
    rgba: &[u8],
    img_w: u32,
    rect: (u32, u32, u32, u32),
    pred: impl Fn(u8, u8, u8) -> bool,
) -> (usize, Option<(u32, u32, u32, u32)>) {
    let (x0, y0, x1, y1) = rect;
    let mut count = 0usize;
    let mut min_x = u32::MAX;
    let mut max_x = 0u32;
    let mut min_y = u32::MAX;
    let mut max_y = 0u32;
    for y in y0..y1 {
        for x in x0..x1 {
            let idx = ((y * img_w + x) * 4) as usize;
            let r = rgba[idx];
            let g = rgba[idx + 1];
            let b = rgba[idx + 2];
            if pred(r, g, b) {
                count += 1;
                min_x = min_x.min(x);
                max_x = max_x.max(x);
                min_y = min_y.min(y);
                max_y = max_y.max(y);
            }
        }
    }
    let bbox = (count > 0).then_some((min_x, min_y, max_x, max_y));
    (count, bbox)
}

fn build_scene_card_render_fixture() -> iced::Element<'static, ()> {
    use folio_ui::doc_map::{
        DocumentMapBacking, DocumentMapBlock, DocumentMapBlockKind, DocumentMapData,
        UnifiedDocumentMap, UnifiedDocumentMapHandlers, UnifiedDocumentMapView,
    };
    use folio_ui::{MatchReviewColors, PaperTheme};

    let data = DocumentMapData {
        blocks: vec![
            DocumentMapBlock {
                block_idx: 0,
                block_id: 10,
                kind: DocumentMapBlockKind::SceneHeading {
                    title: "INT. ARCHIVE CORRIDOR VAULT BASEMENT CHAMBER - NIGHT".into(),
                    timing_label: "1/8 pg".into(),
                    synopsis: Some(
                        "Mara unlocks the hidden archive ledger cabinet in the pouring midnight rain."
                            .into(),
                    ),
                },
                dual_side: None,
                words: Vec::new(),
                block_matches: Vec::new(),
                has_secondary_match: false,
                flags: folio_core::BlockFlags::default(),
            },
            DocumentMapBlock {
                block_idx: 1,
                block_id: 11,
                kind: DocumentMapBlockKind::ScriptAction,
                dual_side: None,
                words: vec![folio_ui::match_review::MatchMinimapWord {
                    len: 5,
                    match_idx: Some(0),
                    secondary_hit: false,
                }],
                block_matches: vec![0],
                has_secondary_match: false,
                flags: folio_core::BlockFlags::default(),
            },
            DocumentMapBlock {
                block_idx: 2,
                block_id: 12,
                kind: DocumentMapBlockKind::SceneHeading {
                    title: "EXT. ROOFTOP OBSERVATORY TOWER OVERLOOKING HARBOR - DAWN".into(),
                    timing_label: String::new(),
                    synopsis: None,
                },
                dual_side: None,
                words: Vec::new(),
                block_matches: Vec::new(),
                has_secondary_match: false,
                flags: folio_core::BlockFlags::default(),
            },
        ],
    };

    let collapsed = Arc::new(BTreeSet::from([10u64]));
    let map: iced::Element<'static, ()> = UnifiedDocumentMap::new(
        UnifiedDocumentMapView {
            backing: DocumentMapBacking::Materialized(Arc::new(data)),
            collapsed_headings: collapsed,
            camera: DocumentMapCamera::default(),
            show_highlights: true,
            focused_match_idx: Some(0),
            colors: MatchReviewColors {
                highlight: [0.88, 0.56, 0.14, 1.0],
                focus_bg: [0.95, 0.85, 0.55, 0.4],
            },
            secondary_highlight: None,
            palette: PaperTheme::PaperLight.palette(),
        },
        UnifiedDocumentMapHandlers {
            on_toggle_collapse: Some(Box::new(|_| ())),
            on_select_match: Box::new(|_| ()),
            on_select_block: Box::new(|_| ()),
            on_move_blocks: None,
            on_scroll_viewport: None,
            on_scrub_fraction: None,
        },
    )
    .into();

    iced::widget::container(map)
        .padding(iced::Padding {
            top: 20.0,
            left: 16.0,
            right: 0.0,
            bottom: 0.0,
        })
        .width(iced::Length::Fill)
        .height(iced::Length::Fill)
        .into()
}

#[test]
fn unified_document_map_draws_scene_heading_cards_timing_synopsis_and_collapsed_dots() {
    let fonts = folio_typo::FontLibrary::load_default();
    let mut settings = iced::Settings::default();
    let ui_faces = fonts.ui_font_faces();
    if !ui_faces.is_empty() {
        let family: &'static str = Box::leak(fonts.ui_family.clone().into_boxed_str());
        settings.fonts = ui_faces
            .into_iter()
            .map(|bytes| std::borrow::Cow::Owned((*bytes).clone()))
            .collect();
        settings.default_font = iced::Font::with_name(family);
    }
    let mut sim = iced_test::Simulator::with_size(
        settings,
        iced::Size::new(260.0, 120.0),
        build_scene_card_render_fixture(),
    );
    let snap = sim.snapshot(&iced::Theme::Light).expect("snapshot");
    let dir = tempdir().expect("tempdir");
    assert!(snap.matches_image(dir.path().join("scene")).expect("write png"));
    let png_path = fs::read_dir(dir.path())
        .expect("read_dir")
        .filter_map(Result::ok)
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e == "png"))
        .expect("snapshot png written");
    let img = image::open(png_path).expect("decode snapshot png").to_rgba8();
    let rgba = img.as_raw();
    let w = img.width();
    let scale = w / 260;
    assert!(scale >= 1 && w == 260 * scale, "unexpected width {w}");
    let is_ink = |r: u8, g: u8, b: u8| r < 200 && g < 200 && b < 200;
    let is_dot = |r: u8, _g: u8, b: u8| r > 170 && b < 110;
    let band = |lx0: u32, ly0: u32, lx1: u32, ly1: u32| {
        let (cnt, bbox) = count_matching_pixels(
            rgba,
            w,
            (lx0 * scale, ly0 * scale, lx1 * scale, ly1 * scale),
            is_ink,
        );
        let lbbox = bbox.map(|(x0, y0, x1, y1)| (x0 / scale, y0 / scale, x1 / scale, y1 / scale));
        (cnt, lbbox)
    };

    // bounds = (16, 20, 244, 100).
    // Scene 0: y_top=10, y_bot=39 -> row_y=30, row_h=29, title_h=16, chevron=(34, 38), text_x=42.
    // dots.reserve_px=14, timing_w=6*5.6+8=41.6 -> text_w=152.4 (x=42..194.4), timing_x=194.4..236, dot=(250, 38).
    let (chev0, chev0_box) = band(29, 32, 40, 44);
    assert!(chev0 >= 4, "Scene 0 chevron must render ink, got {chev0}");
    let chev0_box = chev0_box.unwrap();
    assert!(chev0_box.1 >= 33 && chev0_box.3 <= 43, "chevron Y out of band: {chev0_box:?}");

    // Measure full title+timing+dot+synopsis+Scene1 bands in physical pixels (scale = 2x in tiny-skia).
    // Bounds cover glyph metric differences between host system sans-serif, Nix sandbox bundledFontconfig,
    // and CI bundled-fonts-only fontconfig while still killing layout/clip/weight mutations.
    let (title0_px, title0_pbox) =
        count_matching_pixels(rgba, w, (41 * scale, 30 * scale, 195 * scale, 46 * scale), is_ink);
    let title0_pbox = title0_pbox.expect("Scene 0 title ink");
    assert!(
        title0_px >= 1500,
        "Scene 0 Semibold title ink count must stay heavy, got {title0_px}"
    );
    assert!(
        title0_pbox.0 <= 45 * scale
            && title0_pbox.2 >= 180 * scale
            && title0_pbox.2 <= 192 * scale,
        "Scene 0 ellipsized title X must match text_w=152.4: {title0_pbox:?}"
    );
    assert!(
        title0_pbox.1 >= 32 * scale && title0_pbox.3 <= 43 * scale,
        "Scene 0 title Y must vertically center inside title_h=16: {title0_pbox:?}"
    );

    let (timing0_px, timing0_pbox) =
        count_matching_pixels(rgba, w, (195 * scale, 30 * scale, 260 * scale, 46 * scale), is_ink);
    let timing0_pbox = timing0_pbox.expect("Scene 0 timing badge ink");
    assert!(timing0_px >= 150, "Scene 0 timing badge ink too sparse: {timing0_px}");
    assert!(
        timing0_pbox.0 >= 200 * scale
            && timing0_pbox.0 <= 214 * scale
            && timing0_pbox.2 >= 232 * scale
            && timing0_pbox.2 <= 238 * scale,
        "Scene 0 timing badge must right-align flush to x=236 before dot slot: {timing0_pbox:?}"
    );

    let (dot0_px, dot0_pbox) =
        count_matching_pixels(rgba, w, (238 * scale, 30 * scale, 255 * scale, 60 * scale), is_dot);
    let dot0_pbox = dot0_pbox.expect("Scene 0 collapsed match dot");
    assert!(dot0_px >= 60, "Scene 0 collapsed match dot too small: {dot0_px}");
    assert!(
        dot0_pbox.0 >= 240 * scale
            && dot0_pbox.2 <= 252 * scale
            && dot0_pbox.1 >= 33 * scale
            && dot0_pbox.3 <= 43 * scale,
        "Scene 0 collapsed dot must center on title midline (row_y + title_h * 0.5): {dot0_pbox:?}"
    );

    let (syn0_px, syn0_pbox) =
        count_matching_pixels(rgba, w, (41 * scale, 46 * scale, 260 * scale, 60 * scale), is_ink);
    let syn0_pbox = syn0_pbox.expect("Scene 0 synopsis ink");
    assert!(syn0_px >= 1000, "Scene 0 synopsis ink too sparse: {syn0_px}");
    assert!(
        syn0_pbox.0 <= 45 * scale
            && syn0_pbox.2 >= 230 * scale
            && syn0_pbox.2 <= 254 * scale,
        "Scene 0 ellipsized synopsis X must match syn_w=208 without overflowing right margin: {syn0_pbox:?}"
    );
    assert!(
        syn0_pbox.1 >= 96 && syn0_pbox.3 >= 113,
        "Scene 0 synopsis Y must center inside syn_h=13 (not clamped 10): {syn0_pbox:?}"
    );

    // Scene 1: y_top=46.5, y_bot=64.0 -> row_y=66.5, row_h=17.5, has_children=false, timing="", synopsis=None.
    let (chev1, _) = band(29, 67, 40, 84);
    assert_eq!(chev1, 0, "Scene 1 without children must render no chevron");

    let (title1_px, title1_pbox) =
        count_matching_pixels(rgba, w, (41 * scale, 66 * scale, 260 * scale, 85 * scale), is_ink);
    let title1_pbox = title1_pbox.expect("Scene 1 title ink");
    assert!(
        title1_px >= 2000 && (title1_pbox.3 - title1_pbox.1) >= 5 * scale,
        "Scene 1 Semibold title must render full unclipped height across empty-timing width: px={title1_px} box={title1_pbox:?}"
    );
    assert!(
        title1_pbox.2 >= 230 * scale,
        "Scene 1 with empty timing_label must use full width past x=230: {title1_pbox:?}"
    );
}

#[test]
fn document_map_exact_pill_hit_beats_neighbor_apron() {
    let doc = DocumentBuffer::from_blocks(vec![BlockData::text("alpha beta")]);
    let anchors = vec![
        MatchAnchor {
            block_idx: 0,
            raw_range: 0..5,
        },
        MatchAnchor {
            block_idx: 0,
            raw_range: 6..10,
        },
    ];
    let data = build_document_map(&doc, &anchors, &HashMap::new());
    let layout = compute_document_map_layout(&data, &BTreeSet::new(), 280.0);
    let p0 = layout.pills[0];
    let p1 = layout.pills[1];
    assert_eq!(p0.match_idx, Some(0));
    assert_eq!(p1.match_idx, Some(1));
    assert!(p0.x + p0.width + 3.0 > p1.x);

    assert_eq!(
        hit_test_document_map(&layout, p1.x + 0.2, p1.y + p1.height * 0.5, true),
        Some(DocumentMapHit::Match(1)),
        "clicking inside Pill 1's left edge in UnifiedDocumentMap must return Match(1), not Match(0)"
    );
}

proptest::proptest! {
    #[test]
    fn pbt_classify_document_map_touch_pan_matches_grab_what_moves_contract(
        map_overflows_viewport in proptest::prelude::any::<bool>(),
        scrollable in proptest::prelude::any::<bool>(),
        has_bracket in proptest::prelude::any::<bool>(),
        bracket_top in 0.0_f32..500.0_f32,
        bracket_h in 4.0_f32..240.0_f32,
        local_y in 0.0_f32..800.0_f32,
        has_scrub_handler in proptest::prelude::any::<bool>(),
    ) {
        use folio_ui::doc_map::{
            DocumentMapFrame, DocumentMapLayout, DocumentMapTouchPanMode,
            classify_document_map_touch_pan,
        };

        let viewport_bracket = has_bracket.then_some((bracket_top, bracket_top + bracket_h));
        let frame = DocumentMapFrame {
            layout: DocumentMapLayout {
                total_height: 600.0,
                items: Vec::new(),
                pills: Vec::new(),
            },
            viewport_bracket,
            scroll_fraction: 0.25,
            thumb_fraction: 0.25,
            scrollable,
            map_overflows_viewport,
        };

        let actual = classify_document_map_touch_pan(&frame, local_y, has_scrub_handler);
        let expected = if !map_overflows_viewport {
            DocumentMapTouchPanMode::PanViewportBand
        } else if let Some(bracket) = viewport_bracket {
            let (top_y, bot_y) = viewport_handle_hit_rect(bracket);
            if local_y >= top_y && local_y <= bot_y {
                if has_scrub_handler && scrollable {
                    DocumentMapTouchPanMode::ScrubViewportRail
                } else {
                    DocumentMapTouchPanMode::PanViewportBand
                }
            } else {
                DocumentMapTouchPanMode::ScrollMapRows
            }
        } else {
            DocumentMapTouchPanMode::ScrollMapRows
        };
        proptest::prop_assert_eq!(actual, expected);
    }
}

fn boot_doc_map_touch_app(section_count: usize, block_height: f32) -> (tempfile::TempDir, FolioApp) {
    let tmp = tempdir().expect("tempdir");
    let path = tmp.path().join("touch_map.md");
    let mut md = String::new();
    for ch in 1..=section_count {
        md.push_str(&format!(
            "# Section {ch}\n\nParagraph {ch} with enough prose text to scroll cleanly across the viewport.\n\n"
        ));
    }
    fs::write(&path, &md).expect("write md");

    let (mut app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: FontLibrary::load_default(),
        spell_dict: Arc::new(SpellDictionary::empty()),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![path],
        settings_path: Some(tmp.path().join("settings.json")),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    let _ = app.update(Message::WindowResized(iced::Size::new(390.0, 844.0)));
    {
        let tab = app.tab_models.values_mut().next().expect("tab");
        tab.last_viewport_height = 600.0;
        let doc_handle = tab.doc.clone();
        doc_handle.edit(folio_core::EditOrigin::DerivedLayout, |doc| {
            for i in 0..doc.block_count() {
                let g = doc.block(i).generation;
                doc.apply_measured_height(i, g, block_height);
            }
        });
    }
    let _ = app.update(Message::ToggleOutline);
    let _ = app.update(Message::SelectLeftDrawer(LeftDrawer::Outline));
    (tmp, app)
}

fn simulate_doc_map_touch_gesture(
    app: &mut FolioApp,
    viewport: iced::Size,
    finger: u64,
    points: &[iced::Point],
) -> Vec<Message> {
    use iced::{Event, touch};

    let mut events = Vec::with_capacity(points.len() + 1);
    let id = touch::Finger(finger);
    events.push(Event::Touch(touch::Event::FingerPressed {
        id,
        position: points[0],
    }));
    for &pos in &points[1..] {
        events.push(Event::Touch(touch::Event::FingerMoved { id, position: pos }));
    }
    events.push(Event::Touch(touch::Event::FingerLifted {
        id,
        position: *points.last().expect("non-empty points"),
    }));

    let mut sim = iced_test::Simulator::with_size(iced::Settings::default(), viewport, app.view());
    let _ = sim.simulate(events);
    let msgs: Vec<Message> = sim.into_messages().collect();
    for msg in &msgs {
        let _ = app.update(msg.clone());
    }
    msgs
}

#[test]
fn touch_swipe_on_short_document_map_moves_blue_viewport_band_with_finger_and_preserves_taps() {
    let vp = iced::Size::new(390.0, 844.0);
    let (_tmp, mut app) = boot_doc_map_touch_app(3, 240.0);

    // Given a short scrollable document whose entire miniature map fits inside the Outline drawer
    let source = app.active_doc_map_source();
    let collapsed = app.active_collapsed_headings_copy();
    let mut lru = WordPillLru::new();
    let frame_top = compute_viewport_camera_frame(
        &source,
        &collapsed,
        DocumentMapViewport {
            width: 280.0,
            height: 700.0,
            camera: app.active_doc_map_camera_snapshot(),
        },
        &mut lru,
    );
    assert!(frame_top.scrollable);
    assert!(
        !frame_top.map_overflows_viewport,
        "3-section document map must fit inside the 700 px drawer without overflowing"
    );
    let bracket_top = frame_top.viewport_bracket.expect("viewport bracket");

    let map_bounds = {
        let mut sim = iced_test::Simulator::with_size(iced::Settings::default(), vp, app.view());
        sim.find(iced_test::selector::id("outline-doc-map"))
            .expect("outline-doc-map container")
            .bounds()
    };
    let swipe_x = map_bounds.x + 120.0;
    let start_y = map_bounds.y + 80.0;

    // When the user swipes DOWN on the short map (finger moves +100 px downward)
    let down_msgs = simulate_doc_map_touch_gesture(
        &mut app,
        vp,
        1,
        &[
            iced::Point::new(swipe_x, start_y),
            iced::Point::new(swipe_x, start_y + 40.0),
            iced::Point::new(swipe_x, start_y + 100.0),
        ],
    );
    let down_delta: f64 = down_msgs
        .iter()
        .filter_map(|m| match m {
            Message::ScrollActivePaneFromMap { delta_y } => Some(*delta_y),
            _ => None,
        })
        .sum();
    assert!(
        down_delta > 0.0,
        "swiping DOWN on a non-overflowing document map must emit positive ScrollActivePaneFromMap delta_y, got {down_msgs:?}"
    );
    let scroll_after_down = first_tab_scroll_y(&app);
    assert!(
        scroll_after_down > 0.0,
        "swiping DOWN on a short map must increase scroll_y so the blue viewport band moves DOWN"
    );
    let frame_after_down = compute_viewport_camera_frame(
        &source,
        &collapsed,
        DocumentMapViewport {
            width: 280.0,
            height: 700.0,
            camera: app.active_doc_map_camera_snapshot(),
        },
        &mut lru,
    );
    assert!(
        frame_after_down.viewport_bracket.expect("bracket").0 > bracket_top.0,
        "blue viewport band must move DOWN with downward finger swipe"
    );

    // When the user then swipes UP on the short map (finger moves -60 px upward)
    let up_msgs = simulate_doc_map_touch_gesture(
        &mut app,
        vp,
        2,
        &[
            iced::Point::new(swipe_x, start_y + 100.0),
            iced::Point::new(swipe_x, start_y + 70.0),
            iced::Point::new(swipe_x, start_y + 40.0),
        ],
    );
    let up_delta: f64 = up_msgs
        .iter()
        .filter_map(|m| match m {
            Message::ScrollActivePaneFromMap { delta_y } => Some(*delta_y),
            _ => None,
        })
        .sum();
    assert!(
        up_delta < 0.0,
        "swiping UP on a non-overflowing document map must emit negative ScrollActivePaneFromMap delta_y, got {up_msgs:?}"
    );
    assert!(
        first_tab_scroll_y(&app) < scroll_after_down,
        "swiping UP on a short map must decrease scroll_y so the blue viewport band moves UP"
    );

    // And a short tap on a collapsible heading inside the map still dispatches ToggleDocumentMapSection
    let s3_center = {
        let mut sim = iced_test::Simulator::with_size(iced::Settings::default(), vp, app.view());
        sim.find("Section 3").expect("Section 3 heading").bounds().center()
    };
    let tap_msgs = simulate_doc_map_touch_gesture(&mut app, vp, 3, &[s3_center]);
    assert!(
        tap_msgs
            .iter()
            .any(|m| matches!(m, Message::ToggleDocumentMapSection(_))),
        "short touch tap on a collapsible heading inside the short map must toggle collapse, got {tap_msgs:?}"
    );
}

#[test]
fn touch_swipe_on_long_overflowing_document_map_scrubs_blue_band_and_scrolls_rows_naturally() {
    let vp = iced::Size::new(390.0, 844.0);
    let (_tmp, mut app) = boot_doc_map_touch_app(60, 120.0);

    // Given a 60-section document whose miniature map overflows the Outline drawer
    let source = app.active_doc_map_source();
    let collapsed = app.active_collapsed_headings_copy();
    let mut lru = WordPillLru::new();
    let map_bounds = {
        let mut sim = iced_test::Simulator::with_size(iced::Settings::default(), vp, app.view());
        sim.find(iced_test::selector::id("outline-doc-map"))
            .expect("outline-doc-map container")
            .bounds()
    };
    // Inner widget bounds account for container padding([10, 14]).
    let widget_x = map_bounds.x + 14.0;
    let widget_y = map_bounds.y + 10.0;
    let widget_w = (map_bounds.width - 28.0).max(120.0);
    let widget_h = (map_bounds.height - 20.0).max(96.0);

    let frame = compute_viewport_camera_frame(
        &source,
        &collapsed,
        DocumentMapViewport {
            width: widget_w,
            height: widget_h,
            camera: app.active_doc_map_camera_snapshot(),
        },
        &mut lru,
    );
    assert!(frame.scrollable);
    assert!(
        frame.map_overflows_viewport,
        "60-section document map must overflow the Outline drawer"
    );
    let bracket = frame.viewport_bracket.expect("viewport bracket");
    let band_mid_y = widget_y + (bracket.0 + bracket.1) * 0.5;
    let mid_x = widget_x + 120.0;

    // 1. Short tap inside the blue viewport band still dispatches ToggleDocumentMapSection without scrubbing
    let s1_center = {
        let mut sim = iced_test::Simulator::with_size(iced::Settings::default(), vp, app.view());
        sim.find("Section 1").expect("Section 1 heading").bounds().center()
    };
    let tap_msgs = simulate_doc_map_touch_gesture(&mut app, vp, 10, &[s1_center]);
    assert!(
        tap_msgs
            .iter()
            .any(|m| matches!(m, Message::ToggleDocumentMapSection(_))),
        "short tap on a collapsible heading inside blue viewport band must emit ToggleDocumentMapSection, got {tap_msgs:?}"
    );
    assert!(
        !tap_msgs
            .iter()
            .any(|m| matches!(m, Message::ScrubActivePaneFromMap(_))),
        "short tap inside blue viewport band must not emit ScrubActivePaneFromMap"
    );
    // Re-expand Section 1 before dragging the blue viewport band.
    let _ = simulate_doc_map_touch_gesture(&mut app, vp, 14, &[s1_center]);

    // 2. Dragging DOWN starting in the middle X of the blue viewport band scrubs forward
    let scrub_msgs = simulate_doc_map_touch_gesture(
        &mut app,
        vp,
        11,
        &[
            iced::Point::new(mid_x, band_mid_y),
            iced::Point::new(mid_x, band_mid_y + 20.0),
            iced::Point::new(mid_x, band_mid_y + 240.0),
        ],
    );
    assert!(
        scrub_msgs
            .iter()
            .any(|m| matches!(m, Message::ScrubActivePaneFromMap(f) if *f > 0.2)),
        "dragging DOWN on the full-width blue viewport band must scrub forward, got {scrub_msgs:?}"
    );
    let scroll_after_scrub = first_tab_scroll_y(&app);
    assert!(
        scroll_after_scrub > 1_000.0,
        "scrubbing the blue viewport band downward must advance scroll_y deep into the document, got {scroll_after_scrub}"
    );

    // 3. Swiping UP on overflowing map rows OUTSIDE the blue viewport band scrolls rows UP (scroll_y increases)
    let frame_mid = compute_viewport_camera_frame(
        &source,
        &collapsed,
        DocumentMapViewport {
            width: widget_w,
            height: widget_h,
            camera: app.active_doc_map_camera_snapshot(),
        },
        &mut lru,
    );
    let mid_bracket = frame_mid.viewport_bracket.expect("mid viewport bracket");
    let outside_y = (widget_y + mid_bracket.1 + 120.0).min(widget_y + widget_h - 40.0);

    let list_up_msgs = simulate_doc_map_touch_gesture(
        &mut app,
        vp,
        12,
        &[
            iced::Point::new(mid_x, outside_y),
            iced::Point::new(mid_x, outside_y - 30.0),
            iced::Point::new(mid_x, outside_y - 90.0),
        ],
    );
    let list_up_delta: f64 = list_up_msgs
        .iter()
        .filter_map(|m| match m {
            Message::ScrollActivePaneFromMap { delta_y } => Some(*delta_y),
            _ => None,
        })
        .sum();
    assert!(
        list_up_delta > 0.0,
        "swiping UP on overflowing map rows outside the blue band must emit positive ScrollActivePaneFromMap delta_y, got {list_up_msgs:?}"
    );
    let scroll_after_list_up = first_tab_scroll_y(&app);
    assert!(
        scroll_after_list_up > scroll_after_scrub,
        "swiping UP on overflowing outline rows must increase scroll_y to pull later chapters up"
    );

    // 4. Swiping DOWN on overflowing map rows OUTSIDE the blue viewport band scrolls rows DOWN (scroll_y decreases)
    let list_down_msgs = simulate_doc_map_touch_gesture(
        &mut app,
        vp,
        13,
        &[
            iced::Point::new(mid_x, outside_y - 90.0),
            iced::Point::new(mid_x, outside_y - 50.0),
            iced::Point::new(mid_x, outside_y),
        ],
    );
    let list_down_delta: f64 = list_down_msgs
        .iter()
        .filter_map(|m| match m {
            Message::ScrollActivePaneFromMap { delta_y } => Some(*delta_y),
            _ => None,
        })
        .sum();
    assert!(
        list_down_delta < 0.0,
        "swiping DOWN on overflowing map rows outside the blue band must emit negative ScrollActivePaneFromMap delta_y, got {list_down_msgs:?}"
    );
    assert!(
        first_tab_scroll_y(&app) < scroll_after_list_up,
        "swiping DOWN on overflowing outline rows must decrease scroll_y to pull earlier chapters down"
    );
}
