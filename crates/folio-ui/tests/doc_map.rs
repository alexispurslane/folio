use folio_core::{BlockData, DocumentBuffer};
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::FontLibrary;
use folio_ui::BlockMatchRun;
use folio_ui::FolioApp;
use folio_ui::app::{FolioBootConfig, Message};
use folio_ui::doc_map::{
    DocumentMapHit, DocumentMapItemVisual, DocumentMapMatches, DocumentMapSource, WordPillLru,
    build_document_map, compute_document_map_drop_target, compute_document_map_layout,
    compute_source_layout_window, ellipsize_heading_for_width, focused_document_map_y,
    focused_source_map_y, hit_test_document_map, hit_test_document_map_drag_source,
    viewport_bracket_y_range, viewport_bracket_y_range_for_source,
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
    assert!(matches!(
        items[2].visual,
        DocumentMapItemVisual::Quote { .. }
    ));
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
    // First pill of block 0 sits right at base left padding (no wasted heading indentation).
    let first_pill_x = layout.pills[layout.items[0].pill_start].x;
    assert!(
        first_pill_x <= 12.0,
        "headingless doc should start near left margin, got {first_pill_x}"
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
        let tab_arc = app.tab_models.values().next().expect("tab").clone();
        let mut tab = tab_arc.lock().expect("tab lock");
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
    let scroll_after_jump = app
        .tab_models
        .values()
        .next()
        .expect("tab")
        .lock()
        .expect("tab lock")
        .scroll_y;
    let expected_centered = block_10_y + 48.0 + block_10_h * 0.5 - 300.0;
    assert!(
        (scroll_after_jump - expected_centered).abs() < 1.0,
        "clicking a block must center it: got {scroll_after_jump}, expected {expected_centered}"
    );

    // 2. Scroll wheel on the document map moves the active pane's viewport scroll_y.
    let _ = app.update(Message::ScrollActivePaneFromMap {
        delta_y: 162.0,
        map_viewport_height: 400.0,
    });
    let scroll_after_wheel = app
        .tab_models
        .values()
        .next()
        .expect("tab")
        .lock()
        .expect("tab lock")
        .scroll_y;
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

    let t0 = std::time::Instant::now();
    let source = DocumentMapSource {
        snapshot: doc.snapshot(),
        matches: Arc::new(DocumentMapMatches::from_search(
            Arc::new(spans),
            Arc::new(runs),
            1,
        )),
        image_aspects: Arc::new(HashMap::new()),
        doc_id: 1,
        doc_version: doc.version(),
    };
    assert!(source.is_virtual_regime());

    let mut lru = WordPillLru::new();
    let collapsed = BTreeSet::new();
    let top_win = compute_source_layout_window(&source, &collapsed, 296.0, 0.0..600.0, &mut lru);
    let mid_y = top_win.total_height * 0.5;
    let mid_win =
        compute_source_layout_window(&source, &collapsed, 296.0, mid_y..(mid_y + 600.0), &mut lru);
    let bot_y = (top_win.total_height - 600.0).max(0.0);
    let bot_win = compute_source_layout_window(
        &source,
        &collapsed,
        296.0,
        bot_y..top_win.total_height,
        &mut lru,
    );
    let elapsed_ms = t0.elapsed().as_millis();

    assert!(
        elapsed_ms < 250,
        "O(log B) virtualized Document Map open + 3 windows took {elapsed_ms} ms"
    );
    assert!(top_win.items.len() <= 256 && !top_win.items.is_empty());
    assert!(mid_win.items.len() <= 256 && !mid_win.items.is_empty());
    assert!(bot_win.items.len() <= 256 && !bot_win.items.is_empty());
    assert!(
        lru.len() <= 256,
        "WordPillLru must stay bounded <= 256 entries, got {}",
        lru.len()
    );
    for win in [&top_win, &mid_win, &bot_win] {
        for pair in win.items.windows(2) {
            assert!(
                pair[1].y_top >= pair[0].y_bot,
                "virtual window items must never overlap"
            );
        }
    }
    assert!(top_win.items[0].block_idx == 0);
    assert!(mid_win.items[0].block_idx > 10_000 && mid_win.items[0].block_idx < 40_000);
    assert!(
        bot_win.items.last().expect("bot last").block_idx >= 49_950,
        "scrolling to bottom of virtual map must reach the final chapter, got block {}",
        bot_win.items.last().expect("bot last").block_idx
    );

    // Collapsing Chapter 1 (block 0..250) hides its 249 children and reports its 2 hidden matches.
    let mut col = BTreeSet::new();
    col.insert(doc.block(0).id);
    let col_win = compute_source_layout_window(&source, &col, 296.0, 0.0..600.0, &mut lru);
    assert_eq!(col_win.items[0].block_idx, 0);
    assert_eq!(col_win.items[0].covered_block_end, 250);
    assert_eq!(col_win.items[1].block_idx, 250);
    if let DocumentMapItemVisual::Heading {
        collapsed: true,
        collapsed_match_count,
        ..
    } = col_win.items[0].visual
    {
        // Matches inside 1..250 are at blocks 100 and 200 -> 2 hidden matches.
        assert_eq!(collapsed_match_count, 2);
    } else {
        panic!("expected collapsed Chapter 1 heading");
    }

    // O(log B) focused match Y and viewport bracket queries are strictly monotonic.
    let y_early = focused_source_map_y(&source, &collapsed, 5, 296.0).expect("early match y");
    let y_late = focused_source_map_y(&source, &collapsed, 450, 296.0).expect("late match y");
    assert!(y_late > y_early);
    let (vp_min, vp_max, total_h) =
        viewport_bracket_y_range_for_source(&source, &collapsed, &(25_000..25_020), 296.0)
            .expect("viewport bracket");
    assert!(vp_min > 0.0 && vp_max > vp_min && vp_max <= total_h);
}
