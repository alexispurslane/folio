use folio_core::{BlockData, DocumentBuffer};
use folio_ui::doc_map::{
    DocumentMapHit, DocumentMapItemVisual, build_document_map, compute_document_map_layout,
    focused_document_map_y, hit_test_document_map,
};
use folio_ui::match_review::MatchAnchor;
use std::collections::{BTreeSet, HashMap};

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

    // Clicking the chevron toggles collapse; clicking the title jumps to block 3.
    let mid_y = (h2_item.y_top + h2_item.y_bot) * 0.5;
    assert_eq!(
        hit_test_document_map(&layout, chevron_x + 4.0, mid_y, false),
        Some(DocumentMapHit::ToggleCollapse(h2_modal_id))
    );
    assert_eq!(
        hit_test_document_map(&layout, text_x + 20.0, mid_y, false),
        Some(DocumentMapHit::Block(3))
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
