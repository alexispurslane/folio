//! Level 1 BDD scenarios and Level 2 stateless PBTs for the shared publishing IR
//! (`folio_integrations::publish::CommonPublishDoc`) covering tables, footnote definitions
//! and references, inline math facets, and ATProto driver backward compatibility.

use folio_core::{BlockData, DocumentBuffer};
use folio_integrations::atproto::{
    PublicationFormat, UploadedBlobMap, encode_content_for_format,
};
use folio_integrations::publish::{
    CommonBlock, CommonPublishDoc, FacetKind, FacetedText, extract_common_publish_doc,
};
use proptest::prelude::*;

fn assert_valid_faceted_text(ft: &FacetedText) {
    for f in &ft.facets {
        assert!(f.byte_start < f.byte_end, "empty or inverted facet: {f:?}");
        assert!(
            f.byte_end <= ft.plaintext.len(),
            "facet byte_end {} out of bounds for len {}",
            f.byte_end,
            ft.plaintext.len()
        );
        assert!(
            ft.plaintext.is_char_boundary(f.byte_start)
                && ft.plaintext.is_char_boundary(f.byte_end),
            "facet range {}..{} not on UTF-8 char boundaries in {:?}",
            f.byte_start,
            f.byte_end,
            ft.plaintext
        );
    }
}

fn assert_valid_publish_doc(doc: &CommonPublishDoc) {
    for block in &doc.blocks {
        match block {
            CommonBlock::Paragraph(ft)
            | CommonBlock::Heading { text: ft, .. }
            | CommonBlock::FootnoteDef { body: ft, .. } => assert_valid_faceted_text(ft),
            CommonBlock::Blockquote { paragraphs } => {
                for p in paragraphs {
                    assert_valid_faceted_text(p);
                }
            }
            CommonBlock::BulletList { items }
            | CommonBlock::OrderedList { items, .. }
            | CommonBlock::TaskList { items } => {
                for item in items {
                    assert_valid_faceted_text(&item.text);
                }
            }
            CommonBlock::Table { headers, rows } => {
                for h in headers {
                    assert_valid_faceted_text(h);
                }
                for row in rows {
                    for cell in row {
                        assert_valid_faceted_text(cell);
                    }
                }
            }
            CommonBlock::CodeBlock { .. }
            | CommonBlock::MathBlock { .. }
            | CommonBlock::HorizontalRule
            | CommonBlock::Image { .. } => {}
        }
    }
}

// =========================================================================
// Level 1 BDD scenarios
// =========================================================================

#[test]
fn given_markdown_table_when_extracted_then_preserves_structured_table_and_atproto_pipe_fallback() {
    // Given a document containing a structured GFM table with inline formatting in cells
    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::heading(1, "Benchmarks"),
        BlockData::Table {
            headers: vec!["Engine".into(), "Latency".into()],
            rows: vec![
                vec!["**Folio**".into(), "`0.4 ms`".into()],
                vec!["Legacy".into(), "12 ms".into()],
            ],
            raw_edit: None,
        },
    ]);

    // When extracted into the shared publishing IR
    let common = extract_common_publish_doc(&doc.snapshot(), None, "Benchmarks.md");
    assert_valid_publish_doc(&common);

    // Then the table is preserved as a structured CommonBlock::Table with faceted cells
    let Some(CommonBlock::Table { headers, rows }) = common
        .blocks
        .iter()
        .find(|b| matches!(b, CommonBlock::Table { .. }))
    else {
        panic!(
            "expected structured CommonBlock::Table, got: {:?}",
            common.blocks
        );
    };
    assert_eq!(headers.len(), 2);
    assert_eq!(headers[0].plaintext, "Engine");
    assert_eq!(headers[1].plaintext, "Latency");
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0][0].plaintext, "Folio");
    assert!(rows[0][0].facets.iter().any(|f| f.kind == FacetKind::Bold));
    assert_eq!(rows[0][1].plaintext, "0.4 ms");
    assert!(rows[0][1].facets.iter().any(|f| f.kind == FacetKind::Code));

    // And ATProto format drivers still encode the table into a pipe-table code block
    let blobs = UploadedBlobMap::new();
    for fmt in [
        PublicationFormat::Leaflet,
        PublicationFormat::Offprint,
        PublicationFormat::Pckt,
    ] {
        let encoded =
            encode_content_for_format(fmt, &common, &blobs, "https://pds.test", "did:plc:alice");
        let serialized = encoded.to_string();
        assert!(
            serialized.contains("| Engine | Latency |") && serialized.contains("| Folio | 0.4 ms |"),
            "{fmt:?} must preserve Markdown pipe-table fallback: {serialized}"
        );
    }
}

#[test]
fn given_inline_math_and_footnotes_when_extracted_then_preserves_facets_and_footnote_defs() {
    // Given an essay with inline math, a footnote reference, and a matching footnote definition
    let md = "# Essay\n\nEnergy satisfies $E = mc^2$ as noted[^rel].\n\n[^rel]: Einstein **1905** paper.";
    let doc = DocumentBuffer::from_markdown(md);

    // When extracted into CommonPublishDoc
    let common = extract_common_publish_doc(&doc.snapshot(), None, "Essay.md");
    assert_valid_publish_doc(&common);

    // Then the paragraph carries both InlineMath and FootnoteRef facets on exact UTF-8 spans
    let Some(CommonBlock::Paragraph(para)) = common
        .blocks
        .iter()
        .find(|b| matches!(b, CommonBlock::Paragraph(_)))
    else {
        panic!("expected paragraph block, got {:?}", common.blocks);
    };
    let math_facet = para
        .facets
        .iter()
        .find(|f| matches!(&f.kind, FacetKind::InlineMath { tex } if tex == "E = mc^2"))
        .expect("expected InlineMath facet for E = mc^2");
    assert_eq!(
        &para.plaintext[math_facet.byte_start..math_facet.byte_end],
        "E = mc^2"
    );

    let fn_ref = para
        .facets
        .iter()
        .find(|f| matches!(&f.kind, FacetKind::FootnoteRef(label) if label == "rel"))
        .expect("expected FootnoteRef facet for rel");
    assert_eq!(&para.plaintext[fn_ref.byte_start..fn_ref.byte_end], "[rel]");

    // And the footnote definition is extracted as a structured CommonBlock::FootnoteDef
    let Some(CommonBlock::FootnoteDef { label, body }) = common
        .blocks
        .iter()
        .find(|b| matches!(b, CommonBlock::FootnoteDef { .. }))
    else {
        panic!("expected FootnoteDef block, got {:?}", common.blocks);
    };
    assert_eq!(label, "rel");
    assert_eq!(body.plaintext, "Einstein 1905 paper.");
    assert!(
        body.facets
            .iter()
            .any(|f| f.kind == FacetKind::Bold && &body.plaintext[f.byte_start..f.byte_end] == "1905")
    );

    // And ATProto drivers strip non-ATProto facets cleanly (no unknown facet types) while keeping text
    let blobs = UploadedBlobMap::new();
    for fmt in [
        PublicationFormat::Leaflet,
        PublicationFormat::Offprint,
        PublicationFormat::Pckt,
    ] {
        let encoded =
            encode_content_for_format(fmt, &common, &blobs, "https://pds.test", "did:plc:alice");
        let serialized = encoded.to_string();
        assert!(serialized.contains("E = mc^2"));
        assert!(serialized.contains("[rel]: Einstein 1905 paper."));
        assert!(
            !serialized.contains("\"features\":[]"),
            "{fmt:?} must never emit empty facet features arrays: {serialized}"
        );
    }
}

#[test]
fn given_bracketed_text_before_colon_or_empty_footnote_def_when_extracted_then_stays_paragraph() {
    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::text("[^1],[2]: regular paragraph with brackets"),
        BlockData::text("[^empty]:"),
    ]);

    let common = extract_common_publish_doc(&doc.snapshot(), None, "FootnoteEdge.md");
    assert_valid_publish_doc(&common);
    assert!(
        common
            .blocks
            .iter()
            .all(|b| !matches!(b, CommonBlock::FootnoteDef { .. })),
        "neither block is a valid footnote definition: {:?}",
        common.blocks
    );
    assert_eq!(common.blocks.len(), 2, "bare [^empty]: must not be dropped");
    match &common.blocks[0] {
        CommonBlock::Paragraph(p) => assert!(p.plaintext.contains("[1],[2]: regular paragraph")),
        other => panic!("expected paragraph for bracketed text, got {other:?}"),
    }
    match &common.blocks[1] {
        CommonBlock::Paragraph(p) => assert_eq!(p.plaintext, "[^empty]:"),
        other => panic!("expected paragraph fallback for empty footnote def, got {other:?}"),
    }
}

// =========================================================================
// Level 2 stateless PBTs
// =========================================================================

fn arb_cell_text() -> impl Strategy<Value = String> {
    prop_oneof![
        "[A-Za-z0-9 αβγ]{1,12}",
        "[A-Za-z0-9]{1,8}".prop_map(|s| format!("**{s}**")),
        "[A-Za-z0-9]{1,8}".prop_map(|s| format!("`{s}`")),
        "[A-Za-z]{1,6}".prop_map(|s| format!("${s}^2$")),
    ]
}

fn arb_latex_expr() -> impl Strategy<Value = String> {
    prop_oneof![
        Just("x^2 + y^2".to_owned()),
        Just("\\alpha + \\beta".to_owned()),
        Just("a_i \\le b_i".to_owned()),
        "[a-zA-Z]{1,4}".prop_map(|v| format!("{v}_0 + 1")),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 64,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn pbt_publish_ir_preserves_tables_footnotes_inline_math_and_valid_utf8_facets(
        col_count in 1usize..5,
        headers in prop::collection::vec(arb_cell_text(), 1..5),
        row_count in 0usize..5,
        cell_pool in prop::collection::vec(arb_cell_text(), 1..20),
        math_expr in arb_latex_expr(),
        fn_label in "[a-z][a-z0-9]{0,5}",
        fn_body in "[A-Za-z0-9][A-Za-z0-9 ,.]{0,23}",
    ) {
        let norm_headers: Vec<String> = (0..col_count)
            .map(|c| headers[c % headers.len()].clone())
            .collect();
        let rows: Vec<Vec<String>> = (0..row_count)
            .map(|r| {
                (0..col_count)
                    .map(|c| cell_pool[(r * col_count + c) % cell_pool.len()].clone())
                    .collect()
            })
            .collect();

        let para_md = format!("Value ${math_expr}$ see[^{fn_label}].");
        let def_md = format!("[^{fn_label}]: {fn_body}");

        let doc = DocumentBuffer::from_blocks(vec![
            BlockData::text(para_md),
            BlockData::Table {
                headers: norm_headers,
                rows,
                raw_edit: None,
            },
            BlockData::text(def_md),
        ]);

        let common = extract_common_publish_doc(&doc.snapshot(), None, "Prop.md");
        assert_valid_publish_doc(&common);

        // Paragraph has exact InlineMath and FootnoteRef facets
        let Some(CommonBlock::Paragraph(p)) = common.blocks.first() else {
            prop_assert!(false, "expected first block to be Paragraph");
            unreachable!();
        };
        let has_math = p.facets.iter().any(|f| {
            matches!(&f.kind, FacetKind::InlineMath { tex } if tex == &math_expr)
                && &p.plaintext[f.byte_start..f.byte_end] == math_expr.as_str()
        });
        prop_assert!(has_math, "missing InlineMath facet for {math_expr:?}");
        let expected_fn_text = format!("[{fn_label}]");
        let has_fn = p.facets.iter().any(|f| {
            matches!(&f.kind, FacetKind::FootnoteRef(l) if l == &fn_label)
                && &p.plaintext[f.byte_start..f.byte_end] == expected_fn_text.as_str()
        });
        prop_assert!(has_fn, "missing FootnoteRef facet for {fn_label:?}");

        // Table block preserved with exact column and row counts
        let Some(CommonBlock::Table { headers: out_h, rows: out_r }) = common.blocks.get(1) else {
            prop_assert!(false, "expected second block to be CommonBlock::Table");
            unreachable!();
        };
        prop_assert_eq!(out_h.len(), col_count);
        prop_assert_eq!(out_r.len(), row_count);

        // FootnoteDef block preserved with exact label
        let Some(CommonBlock::FootnoteDef { label, body }) = common.blocks.get(2) else {
            prop_assert!(false, "expected third block to be CommonBlock::FootnoteDef");
            unreachable!();
        };
        prop_assert_eq!(label, &fn_label);
        prop_assert_eq!(body.plaintext.trim(), fn_body.trim());

        // ATProto drivers never emit empty feature arrays
        let blobs = UploadedBlobMap::new();
        for fmt in PublicationFormat::all() {
            let encoded = encode_content_for_format(
                fmt,
                &common,
                &blobs,
                "https://pds.test",
                "did:plc:pbt",
            );
            prop_assert!(!encoded.to_string().contains("\"features\":[]"));
        }
    }
}
