//! Level 1 BDD scenarios and Level 2 stateless property-based tests for
//! [`DocumentBuffer::insert_blocks`].

use folio_core::{
    AnnotatedBlock, BlockAnnotations, BlockData, BlockFlags, BlockType, CalloutKind,
    CommandEffect, DocPos, DocumentBuffer, DocumentMetadata, EditorCommand, EditorSession,
};
use proptest::prelude::*;
use std::collections::HashSet;

fn block_snapshot(doc: &DocumentBuffer) -> Vec<(u64, BlockData)> {
    doc.iter_blocks(0..doc.block_count())
        .map(|b| (b.id, b.data.clone()))
        .collect()
}

fn arb_non_meta_block_data() -> impl Strategy<Value = BlockData> {
    prop_oneof![
        3 => prop_oneof![
            Just(String::new()),
            Just("alpha".to_owned()),
            Just("one two three".to_owned()),
        ]
        .prop_map(BlockData::text),
        2 => (1u8..=6u8, Just("Heading".to_owned()))
            .prop_map(|(lvl, t)| BlockData::heading(lvl, t)),
        2 => Just(BlockData::bullet_item("bullet")),
        2 => Just(BlockData::numbered_item("item")),
        2 => Just(BlockData::quote("quoted line")),
        1 => Just(BlockData::code("rust", "fn main() {}")),
        1 => Just(BlockData::Divider),
    ]
}

fn arb_incoming_block_data() -> impl Strategy<Value = BlockData> {
    prop_oneof![
        10 => arb_non_meta_block_data(),
        2 => Just(BlockData::DocumentMetadata(Box::default())),
    ]
}

#[test]
fn insert_blocks_inserts_heterogeneous_blocks_at_start_middle_and_end_atomically() {
    // Given a buffer with two paragraphs whose durable BlockIds are recorded
    let mut doc = DocumentBuffer::from_markdown("first\n\nlast");
    let orig_first_id = doc.block(0).id;
    let orig_last_id = doc.block(1).id;
    let cur0 = DocPos::new(1, 2);

    // When inserting five heterogeneous blocks at index 0
    let batch_start = vec![
        BlockData::heading(2, "Sub"),
        BlockData::quote("Q"),
        BlockData::code("rust", "let x = 1;"),
        BlockData::Divider,
        BlockData::text("Body"),
    ];
    let out_start = doc.insert_blocks(0, batch_start.clone(), cur0);
    doc.check_invariants();
    assert_eq!(out_start.dirty_blocks, 0..5);
    assert_eq!(doc.block_count(), 7);
    assert_eq!(doc.block(5).id, orig_first_id);
    assert_eq!(doc.block(6).id, orig_last_id);
    for (i, expected) in batch_start.iter().enumerate() {
        assert_eq!(doc.block(i).data.block_type(), expected.block_type());
    }

    // When inserting a second batch in the middle and a third at the end
    let mid_idx = 6;
    let batch_mid = vec![BlockData::heading(3, "Mid"), BlockData::bullet_item("Bullet")];
    let snap_before_mid = block_snapshot(&doc);
    let out_mid = doc.insert_blocks(mid_idx, batch_mid, DocPos::new(5, 1));
    doc.check_invariants();
    assert_eq!(out_mid.dirty_blocks, 6..8);
    assert_eq!(doc.block_count(), 9);
    assert_eq!(doc.block(5).id, orig_first_id);
    assert_eq!(doc.block(8).id, orig_last_id);

    let end_idx = doc.block_count();
    let batch_end = vec![BlockData::quote("Tail quote"), BlockData::Divider];
    let snap_before_end = block_snapshot(&doc);
    let out_end = doc.insert_blocks(end_idx, batch_end, DocPos::new(8, 3));
    doc.check_invariants();
    assert_eq!(out_end.dirty_blocks, 9..11);
    assert_eq!(doc.block_count(), 11);
    assert_eq!(doc.block(9).data.block_type(), BlockType::Quote);
    assert_eq!(doc.block(10).data.block_type(), BlockType::Divider);

    // Then ONE undo per batch reverts the entire batch atomically and redo restores it
    let snap_after_end = block_snapshot(&doc);
    let undone_end = doc.undo().expect("undo end batch");
    doc.check_invariants();
    assert_eq!(undone_end.new_cursor, DocPos::new(8, 3));
    assert_eq!(block_snapshot(&doc), snap_before_end);

    let redone_end = doc.redo().expect("redo end batch");
    doc.check_invariants();
    assert_eq!(redone_end.new_cursor, out_end.new_cursor);
    assert_eq!(block_snapshot(&doc), snap_after_end);

    let _ = doc.undo().expect("undo end batch again");
    let undone_mid = doc.undo().expect("undo mid batch");
    doc.check_invariants();
    assert_eq!(undone_mid.new_cursor, DocPos::new(5, 1));
    assert_eq!(block_snapshot(&doc), snap_before_mid);

    let undone_start = doc.undo().expect("undo start batch");
    doc.check_invariants();
    assert_eq!(undone_start.new_cursor, cur0);
    assert_eq!(doc.block_count(), 2);
    assert_eq!(doc.block(0).id, orig_first_id);
    assert_eq!(doc.block(1).id, orig_last_id);
}

#[test]
fn insert_blocks_enforces_document_metadata_singleton_at_index_zero_and_no_op_when_empty() {
    // Given a document that already has a DocumentMetadata block at index 0
    let mut doc_with_meta = DocumentBuffer::from_blocks(vec![
        BlockData::DocumentMetadata(Box::new(DocumentMetadata {
            title: "Doc".into(),
            ..DocumentMetadata::default()
        })),
        BlockData::text("Body"),
    ]);
    let meta_id = doc_with_meta.block(0).id;
    let body_id = doc_with_meta.block(1).id;
    let ver0 = doc_with_meta.version();
    let cur = DocPos::new(1, 2);

    // When inserting empty vec or only DocumentMetadata, it is a no-op
    let noop_empty = doc_with_meta.insert_blocks(1, Vec::new(), cur);
    assert_eq!(noop_empty.version, ver0);
    assert!(noop_empty.dirty_blocks.is_empty());
    assert!(doc_with_meta.undo().is_none());

    let noop_meta =
        doc_with_meta.insert_blocks(0, vec![BlockData::DocumentMetadata(Box::default())], cur);
    assert_eq!(noop_meta.version, ver0);
    assert!(noop_meta.dirty_blocks.is_empty());
    assert!(doc_with_meta.undo().is_none());

    // When inserting metadata + paragraph at index 0, insertion clamps to index 1 and strips meta
    let out = doc_with_meta.insert_blocks(
        0,
        vec![
            BlockData::DocumentMetadata(Box::default()),
            BlockData::text("After"),
        ],
        cur,
    );
    doc_with_meta.check_invariants();
    assert_eq!(out.dirty_blocks, 1..2);
    assert_eq!(doc_with_meta.block_count(), 3);
    assert_eq!(doc_with_meta.block(0).id, meta_id);
    assert_eq!(doc_with_meta.block(0).data.block_type(), BlockType::DocumentMetadata);
    assert_eq!(doc_with_meta.block(1).data.editable_text(), "After");
    assert_eq!(doc_with_meta.block(2).id, body_id);

    // Given a document without metadata
    let mut doc_no_meta = DocumentBuffer::from_markdown("First\n\nSecond");
    let orig_first = doc_no_meta.block(0).id;

    // When inserting metadata + paragraph at index 1, metadata is stripped because clamped_at > 0
    doc_no_meta.insert_blocks(
        1,
        vec![
            BlockData::DocumentMetadata(Box::default()),
            BlockData::text("Middle"),
        ],
        DocPos::ZERO,
    );
    doc_no_meta.check_invariants();
    assert!(!doc_no_meta.has_metadata_block());
    assert_eq!(doc_no_meta.block(0).id, orig_first);
    assert_eq!(doc_no_meta.block(1).data.editable_text(), "Middle");

    // When inserting two metadata blocks + paragraph at index 0, only the first metadata is kept
    doc_no_meta.insert_blocks(
        0,
        vec![
            BlockData::DocumentMetadata(Box::default()),
            BlockData::DocumentMetadata(Box::default()),
            BlockData::text("Kept"),
        ],
        DocPos::ZERO,
    );
    doc_no_meta.check_invariants();
    assert!(doc_no_meta.has_metadata_block());
    assert_eq!(doc_no_meta.block(0).data.block_type(), BlockType::DocumentMetadata);
    assert_eq!(doc_no_meta.block(1).data.editable_text(), "Kept");
    assert_eq!(doc_no_meta.block(2).id, orig_first);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn insert_blocks_pbt_preserves_order_existing_ids_invariants_and_undo_redo(
        with_meta in any::<bool>(),
        initial_non_meta in prop::collection::vec(arb_non_meta_block_data(), 1..=8),
        insert_at in 0usize..=14,
        incoming in prop::collection::vec(arb_incoming_block_data(), 0..=6),
        cursor_block in 0usize..=10,
        cursor_off in 0usize..=12,
    ) {
        let mut init_blocks = Vec::with_capacity(initial_non_meta.len() + usize::from(with_meta));
        if with_meta {
            init_blocks.push(BlockData::DocumentMetadata(Box::default()));
        }
        init_blocks.extend(initial_non_meta);
        let mut doc = DocumentBuffer::from_blocks(init_blocks);
        let before = block_snapshot(&doc);
        let before_ids: HashSet<u64> = before.iter().map(|(id, _)| *id).collect();
        let before_ver = doc.version();
        let cursor_before = doc.clamp_pos(DocPos::new(cursor_block, cursor_off));

        let min_idx = usize::from(with_meta);
        let clamped_at = insert_at.clamp(min_idx, before.len());
        let mut expected_filtered = Vec::new();
        for b in &incoming {
            let mut item = b.clone();
            if matches!(item, BlockData::DocumentMetadata(_)) {
                if !with_meta && clamped_at == 0 && expected_filtered.is_empty() {
                    item.canonicalize();
                    expected_filtered.push(item);
                }
                continue;
            }
            item.canonicalize();
            expected_filtered.push(item);
        }

        let out = doc.insert_blocks(insert_at, incoming, cursor_before);
        doc.check_invariants();

        if expected_filtered.is_empty() {
            prop_assert_eq!(doc.version(), before_ver);
            prop_assert!(out.dirty_blocks.is_empty());
            prop_assert_eq!(block_snapshot(&doc), before);
            prop_assert_eq!(doc.undo(), None);
        } else {
            let after = block_snapshot(&doc);
            let ins_len = expected_filtered.len();
            prop_assert_eq!(after.len(), before.len() + ins_len);
            prop_assert_eq!(&after[..clamped_at], &before[..clamped_at]);
            prop_assert_eq!(&after[clamped_at + ins_len..], &before[clamped_at..]);

            for (idx, exp_data) in expected_filtered.iter().enumerate() {
                let (new_id, new_data) = &after[clamped_at + idx];
                prop_assert!(!before_ids.contains(new_id));
                prop_assert_eq!(new_data, exp_data);
            }

            let undone = doc.undo().expect("undo must revert atomic insert_blocks");
            doc.check_invariants();
            prop_assert_eq!(undone.new_cursor, cursor_before);
            prop_assert_eq!(block_snapshot(&doc), before);

            let redone = doc.redo().expect("redo must restore atomic insert_blocks");
            doc.check_invariants();
            prop_assert_eq!(redone.new_cursor, out.new_cursor);
            prop_assert_eq!(block_snapshot(&doc), after);
        }
    }
}

// ---------------------------------------------------------------------------
// Level 1 BDD scenarios and Level 2 stateless PBTs for `paste_inline_text`,
// Emacs yank routing, and `BibliographyEntry` guards
// ---------------------------------------------------------------------------

fn annotated_snapshot(doc: &DocumentBuffer) -> Vec<(u64, BlockData, BlockAnnotations)> {
    doc.iter_blocks(0..doc.block_count())
        .map(|b| {
            (
                b.id,
                b.data.clone(),
                doc.block_annotations_or_empty(b.id).clone(),
            )
        })
        .collect()
}

fn normalize_lf_independent(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                let _ = chars.next();
            }
            out.push('\n');
        } else {
            out.push(ch);
        }
    }
    out
}

fn canonicalize_latex_independent(s: &str) -> String {
    let lf = normalize_lf_independent(s);
    lf.split('\n')
        .map(|line| {
            if line.trim() == "$$" {
                line.replacen("$$", r"\$\$", 1)
            } else {
                line.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn char_boundary_offsets(s: &str) -> Vec<usize> {
    s.char_indices()
        .map(|(i, _)| i)
        .chain(std::iter::once(s.len()))
        .collect()
}

fn kept_multiline_segments(trimmed: &str) -> Vec<&str> {
    let raw: Vec<&str> = trimmed.split('\n').collect();
    if raw.len() < 2 {
        return raw;
    }
    let mut kept = Vec::with_capacity(raw.len());
    kept.push(raw[0]);
    for &mid in &raw[1..raw.len() - 1] {
        if !mid.trim().is_empty() {
            kept.push(mid);
        }
    }
    kept.push(raw[raw.len() - 1]);
    kept
}

fn arb_inline_doc_block() -> impl Strategy<Value = AnnotatedBlock> {
    let text_strat = prop_oneof![
        Just(String::new()),
        Just("alpha beta".to_owned()),
        Just("café 🚀 alpha".to_owned()),
        Just("before $ after".to_owned()),
    ];
    let flag_strat = prop_oneof![
        3 => Just(BlockFlags::EMPTY),
        1 => Just(BlockFlags::TODO),
    ];
    let data_strat = prop_oneof![
        3 => text_strat.clone().prop_map(BlockData::text),
        2 => (1u8..=6u8, text_strat.clone())
            .prop_map(|(lvl, t)| BlockData::heading(lvl, t)),
        2 => text_strat.clone().prop_map(BlockData::bullet_item),
        2 => text_strat.clone().prop_map(BlockData::numbered_item),
        2 => text_strat.clone().prop_map(BlockData::quote),
        1 => text_strat.clone().prop_map(|t| BlockData::callout(CalloutKind::Note, t)),
        2 => prop_oneof![
            Just(BlockData::code("rust", "let x = 1;")),
            Just(BlockData::code("", "café 🚀")),
        ],
        2 => prop_oneof![
            Just(BlockData::latex("x + y")),
            Just(BlockData::latex("a\n$")),
        ],
        1 => Just(BlockData::Divider),
    ];
    (data_strat, flag_strat).prop_map(|(data, flags)| {
        let mut ann = BlockAnnotations::default();
        if !flags.is_empty() {
            ann.set_flag(flags);
        }
        AnnotatedBlock::annotated(data, ann)
    })
}

fn arb_inline_paste_payload() -> impl Strategy<Value = String> {
    prop_oneof![
        Just(String::new()),
        Just("\n".to_owned()),
        Just("\r\n\n\r".to_owned()),
        Just("hello".to_owned()),
        Just("hello\n".to_owned()),
        Just("\nhello\n".to_owned()),
        Just("\r\ncafé 🚀\r\n".to_owned()),
        Just("# Heading\n- bullet\n---\n<!-- folio:flags red -->".to_owned()),
        Just("\n\nfirst\n\n   \nmiddle café\n\nlast 🚀\n\n".to_owned()),
        Just("$$\nline2\n  $$  \n🚀".to_owned()),
        Just("# single-line heading\r\n".to_owned()),
        Just("<!-- folio:flags red -->\n".to_owned()),
        Just("$\n".to_owned()),
    ]
}

#[test]
fn paste_inline_text_trims_outer_newlines_without_adding_blocks_or_newlines() {
    // Given a paragraph with a TODO annotation and caret at offset 5
    let mut ann = BlockAnnotations::default();
    ann.set_flag(BlockFlags::TODO);
    let mut doc = DocumentBuffer::from_annotated_blocks(vec![AnnotatedBlock::annotated(
        BlockData::text("Hello world"),
        ann.clone(),
    )]);
    let orig_id = doc.block(0).id;
    let mut cur = DocPos::new(0, 5);

    // When pasting single-line payloads wrapped in LF / CRLF
    for payload in [" there\n", "\nfriend\n", "\r\n!\r\n"] {
        let out = doc.paste_inline_text(cur..cur, payload, cur);
        doc.check_invariants();
        assert_eq!(doc.block_count(), 1);
        assert_eq!(doc.block(0).id, orig_id);
        assert_eq!(doc.block(0).data.block_type(), BlockType::Text);
        assert_eq!(doc.block_annotations_or_empty(orig_id), &ann);
        assert!(!doc.block_text(0).contains('\n'));
        cur = out.new_cursor;
    }
    // Then text contains all three trimmed pieces inline in order
    assert_eq!(doc.block_text(0), "Hello therefriend! world");
    assert_eq!(cur, DocPos::new(0, "Hello therefriend!".len()));

    // When pasting only newlines with an empty selection
    let ver_before = doc.version();
    let undo_len_before = doc.undo_log_len();
    let noop = doc.paste_inline_text(cur..cur, "\n\r\n", cur);

    // Then it is a strict no-op (no version bump, no undo entry)
    assert_eq!(noop.version, ver_before);
    assert!(noop.dirty_blocks.is_empty());
    assert_eq!(noop.new_cursor, cur);
    assert_eq!(doc.version(), ver_before);
    assert_eq!(doc.undo_log_len(), undo_len_before);
}

#[test]
fn paste_inline_text_splits_partial_cross_block_extract_into_sibling_text_blocks_in_one_undo() {
    // Given a source document with Heading, BulletItem, and Text blocks
    let src = DocumentBuffer::from_blocks(vec![
        BlockData::heading(2, "Alpha beta"),
        BlockData::bullet_item("Middle item"),
        BlockData::text("Gamma delta"),
    ]);
    let extracted = src.extract_range_text(DocPos::new(0, 6)..DocPos::new(2, 5));
    assert_eq!(extracted, "beta\n\n- Middle item\n\nGamma");

    // And a target Heading(3) document
    let mut doc = DocumentBuffer::from_blocks(vec![BlockData::heading(3, "Start end")]);
    let orig_snap = annotated_snapshot(&doc);
    let orig_id = doc.block(0).id;

    // When pasting the partial cross-block extract mid-heading at offset 6
    let cur_before = DocPos::new(0, 6);
    let out = doc.paste_inline_text(cur_before..cur_before, &extracted, cur_before);
    doc.check_invariants();

    // Then block 0 keeps its id and Heading3 type, and added blocks are plain Text
    assert_eq!(doc.block_count(), 3);
    assert_eq!(doc.block(0).id, orig_id);
    assert_eq!(doc.block(0).data.block_type(), BlockType::Heading3);
    assert_eq!(doc.block_text(0), "Start beta");

    assert_ne!(doc.block(1).id, orig_id);
    assert_eq!(doc.block(1).data.block_type(), BlockType::Text);
    assert_eq!(doc.block_text(1), "- Middle item");

    assert_ne!(doc.block(2).id, orig_id);
    assert_eq!(doc.block(2).data.block_type(), BlockType::Text);
    assert_eq!(doc.block_text(2), "Gammaend");

    assert_eq!(out.new_cursor, DocPos::new(2, "Gamma".len()));

    // And one undo restores the exact pre-paste document and BlockIds
    let undone = doc.undo().expect("one undo reverts multiline inline paste");
    doc.check_invariants();
    assert_eq!(undone.new_cursor, cur_before);
    assert_eq!(annotated_snapshot(&doc), orig_snap);
}

#[test]
fn paste_inline_text_keeps_markdown_prefixes_and_folio_comments_as_literal_text() {
    let payload = "# Heading\n- bullet\n---\n<!-- folio:flags red -->";
    let expected_lines = ["# Heading", "- bullet", "---", "<!-- folio:flags red -->"];

    // Given an empty paragraph
    let mut empty_doc = DocumentBuffer::from_blocks(vec![BlockData::text("")]);
    let out = empty_doc.paste_inline_text(DocPos::ZERO..DocPos::ZERO, payload, DocPos::ZERO);
    empty_doc.check_invariants();

    // Then every resulting block stays literal plain Text with zero annotations
    assert_eq!(empty_doc.block_count(), expected_lines.len());
    for (i, line) in expected_lines.iter().enumerate() {
        let b = empty_doc.block(i);
        assert_eq!(b.data.block_type(), BlockType::Text);
        assert_eq!(empty_doc.block_text(i), *line);
        assert!(empty_doc.block_annotations(b.id).is_none());
    }
    assert_eq!(
        out.new_cursor,
        DocPos::new(3, "<!-- folio:flags red -->".len())
    );

    // Given a non-empty paragraph pasted mid-line
    let mut doc = DocumentBuffer::from_blocks(vec![BlockData::text("prefix suffix")]);
    let out2 = doc.paste_inline_text(
        DocPos::new(0, 7)..DocPos::new(0, 7),
        payload,
        DocPos::new(0, 7),
    );
    doc.check_invariants();
    assert_eq!(doc.block_count(), 4);
    assert_eq!(doc.block_text(0), "prefix # Heading");
    assert_eq!(doc.block_text(1), "- bullet");
    assert_eq!(doc.block_text(2), "---");
    assert_eq!(doc.block_text(3), "<!-- folio:flags red -->suffix");
    for i in 0..4 {
        let b = doc.block(i);
        assert_eq!(b.data.block_type(), BlockType::Text);
        assert!(doc.block_annotations(b.id).is_none());
    }
    assert_eq!(
        out2.new_cursor,
        DocPos::new(3, "<!-- folio:flags red -->".len())
    );
}

#[test]
fn paste_inline_text_protects_metadata_divider_bibliography_and_latex_utf8_caret() {
    // Given a document containing Metadata, Divider, Text, managed References heading, and Bib
    let mut doc = DocumentBuffer::from_blocks(vec![
        BlockData::DocumentMetadata(Box::new(DocumentMetadata {
            title: "Spec".into(),
            ..DocumentMetadata::default()
        })),
        BlockData::Divider,
        BlockData::text("body"),
        BlockData::heading(2, "References"),
        BlockData::bibliography_entry("a", "Author A."),
    ]);
    let ver0 = doc.version();
    let undo0 = doc.undo_log_len();

    // When pasting inline on Metadata, Divider, or BibliographyEntry directly
    let meta_noop =
        doc.paste_inline_text(DocPos::new(0, 0)..DocPos::new(0, 0), "X", DocPos::new(2, 1));
    let div_noop =
        doc.paste_inline_text(DocPos::new(1, 0)..DocPos::new(1, 0), "X", DocPos::new(2, 1));
    let bib_noop =
        doc.paste_inline_text(DocPos::new(4, 0)..DocPos::new(4, 2), "X", DocPos::new(2, 1));

    // Then all three are strict no-ops
    for noop in [&meta_noop, &div_noop, &bib_noop] {
        assert_eq!(noop.version, ver0);
        assert!(noop.dirty_blocks.is_empty());
    }
    assert_eq!(meta_noop.new_cursor, DocPos::new(0, 0));
    assert_eq!(div_noop.new_cursor, DocPos::new(2, 1));
    assert_eq!(bib_noop.new_cursor, DocPos::new(2, 1));
    assert_eq!(doc.version(), ver0);
    assert_eq!(doc.undo_log_len(), undo0);

    // Given a document without Divider between Metadata and body
    let mut cross_doc = DocumentBuffer::from_blocks(vec![
        BlockData::DocumentMetadata(Box::new(DocumentMetadata {
            title: "Spec".into(),
            ..DocumentMetadata::default()
        })),
        BlockData::text("body"),
        BlockData::heading(2, "References"),
        BlockData::bibliography_entry("a", "Author A."),
    ]);
    let meta_id = cross_doc.block(0).id;
    let body_id = cross_doc.block(1).id;
    let ref_id = cross_doc.block(2).id;
    let bib_id = cross_doc.block(3).id;

    // When pasting cross-block across Metadata, body, and BibliographyEntry
    let out_cross = cross_doc.paste_inline_text(
        DocPos::new(0, 0)..DocPos::new(3, 4),
        "NEW\nLINE",
        DocPos::new(1, 0),
    );
    cross_doc.check_invariants();

    // Then Metadata and the managed bibliography tail remain untouched; only body is replaced
    assert_eq!(cross_doc.block_count(), 5);
    assert_eq!(cross_doc.block(0).id, meta_id);
    assert_eq!(
        cross_doc.block(0).data.block_type(),
        BlockType::DocumentMetadata
    );
    assert_eq!(cross_doc.block(1).id, body_id);
    assert_eq!(cross_doc.block_text(1), "NEW");
    assert_eq!(cross_doc.block(2).data.block_type(), BlockType::Text);
    assert_eq!(cross_doc.block_text(2), "LINE");
    assert_eq!(cross_doc.block(3).id, ref_id);
    assert_eq!(cross_doc.block(4).id, bib_id);
    assert_eq!(out_cross.new_cursor, DocPos::new(2, "LINE".len()));

    // Given a Latex block containing "x"
    let mut latex_doc = DocumentBuffer::from_blocks(vec![BlockData::latex("x")]);
    let latex_before = annotated_snapshot(&latex_doc);
    let latex_id = latex_doc.block(0).id;

    // When pasting newlines + bare $$ + emoji at offset 1
    let latex_out = latex_doc.paste_inline_text(
        DocPos::new(0, 1)..DocPos::new(0, 1),
        "\n$$\n🚀\n",
        DocPos::new(0, 1),
    );
    latex_doc.check_invariants();

    // Then newlines are preserved verbatim, bare $$ is escaped, and caret tracks UTF-8 accurately
    assert_eq!(latex_doc.block_count(), 1);
    assert_eq!(latex_doc.block(0).id, latex_id);
    assert_eq!(latex_doc.block_text(0), "x\n\\$\\$\n🚀\n");
    assert_eq!(
        latex_out.new_cursor,
        DocPos::new(0, 1 + "\n\\$\\$\n🚀\n".len())
    );
    let _ = latex_doc.undo().expect("undo latex inline paste");
    latex_doc.check_invariants();
    assert_eq!(annotated_snapshot(&latex_doc), latex_before);
}

#[test]
fn delete_blocks_and_duplicate_blocks_leave_managed_bibliography_entries_untouched() {
    // Given a document with a user paragraph, managed References heading, and two bib entries
    let mut doc = DocumentBuffer::from_blocks(vec![
        BlockData::text("See [@a]."),
        BlockData::heading(2, "References"),
        BlockData::bibliography_entry("a", "Author A."),
        BlockData::bibliography_entry("b", "Author B."),
    ]);
    let orig_snap = annotated_snapshot(&doc);
    let bib_a_id = doc.block(2).id;
    let bib_b_id = doc.block(3).id;
    let ver0 = doc.version();
    let cur = DocPos::new(0, 0);

    // When deleting only BibliographyEntry blocks
    let del_bib = doc.delete_blocks(&[2, 3], cur);
    assert_eq!(del_bib.version, ver0);
    assert!(del_bib.dirty_blocks.is_empty());
    assert_eq!(annotated_snapshot(&doc), orig_snap);

    // When duplicating only BibliographyEntry blocks
    let dup_bib = doc.duplicate_blocks(&[2, 3], cur);
    assert_eq!(dup_bib.version, ver0);
    assert!(dup_bib.dirty_blocks.is_empty());
    assert_eq!(annotated_snapshot(&doc), orig_snap);

    // When deleting all blocks including user blocks and bibliography entries
    let _ = doc.delete_blocks(&[0, 1, 2, 3], cur);
    doc.check_invariants();
    assert_eq!(doc.block_count(), 3);
    assert_eq!(doc.block_text(0), "");
    assert_eq!(doc.block(1).id, bib_a_id);
    assert_eq!(doc.block(2).id, bib_b_id);

    let _ = doc.undo().expect("undo delete_blocks preserving bib");
    doc.check_invariants();
    assert_eq!(annotated_snapshot(&doc), orig_snap);

    // When duplicating a user block together with a BibliographyEntry block
    let _ = doc.duplicate_blocks(&[0, 2], cur);
    doc.check_invariants();
    assert_eq!(doc.block_count(), 5);
    assert_eq!(doc.block_text(0), "See [@a].");
    assert_eq!(doc.block_text(3), "See [@a].");
    assert_eq!(doc.bibliography_entry_count(), 2);

    let _ = doc.undo().expect("undo duplicate_blocks skipping bib");
    doc.check_invariants();
    assert_eq!(annotated_snapshot(&doc), orig_snap);
}

#[test]
fn emacs_yank_yank_pop_and_kill_ring_use_inline_paste_without_splitting_or_parsing() {
    // Given an EditorSession with two newline-terminated entries in the kill ring
    let mut doc = DocumentBuffer::from_blocks(vec![BlockData::text("hello ")]);
    let orig_id = doc.block(0).id;
    let mut sess = EditorSession::new();
    sess.kill_ring.push("# Heading\n".to_owned(), false, false);
    sess.kill_ring.push("Second\n".to_owned(), false, false);
    sess.cursor = DocPos::new(0, 6);

    // When yanking the top entry ("Second\n")
    assert_eq!(
        sess.execute(&mut doc, EditorCommand::Yank),
        CommandEffect::Handled
    );
    // Then it inserts inline without trailing newline or extra block
    assert_eq!(doc.block_count(), 1);
    assert_eq!(doc.block(0).id, orig_id);
    assert_eq!(doc.block_text(0), "hello Second");
    assert_eq!(sess.cursor, DocPos::new(0, "hello Second".len()));

    // When immediately rotating with YankPop to "# Heading\n"
    assert_eq!(
        sess.execute(&mut doc, EditorCommand::YankPop),
        CommandEffect::Handled
    );
    // Then range_intact matched and "# Heading" stays literal Text in the same block
    assert_eq!(doc.block_count(), 1);
    assert_eq!(doc.block(0).id, orig_id);
    assert_eq!(doc.block(0).data.block_type(), BlockType::Text);
    assert_eq!(doc.block_text(0), "hello # Heading");
    assert_eq!(sess.cursor, DocPos::new(0, "hello # Heading".len()));

    // When yanking index 1 ("# Heading\n") directly via yank_from_kill_ring
    sess.yank_from_kill_ring(&mut doc, 1);
    assert_eq!(doc.block_count(), 1);
    assert_eq!(doc.block(0).id, orig_id);
    assert_eq!(doc.block(0).data.block_type(), BlockType::Text);
    assert_eq!(doc.block_text(0), "hello # Heading# Heading");
    sess.check_invariants(&doc);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn pbt_paste_inline_text_trims_outer_newlines_splits_only_internal_and_roundtrips_undo(
        with_meta in any::<bool>(),
        blocks in prop::collection::vec(arb_inline_doc_block(), 1..=6),
        with_bib in any::<bool>(),
        target_raw in 0usize..=16,
        lo_raw in 0usize..=64,
        hi_raw in 0usize..=64,
        payload in arb_inline_paste_payload(),
    ) {
        let mut init = Vec::with_capacity(blocks.len() + 3);
        if with_meta {
            init.push(AnnotatedBlock::plain(BlockData::DocumentMetadata(Box::default())));
        }
        init.extend(blocks);
        if with_bib {
            init.push(AnnotatedBlock::plain(BlockData::heading(2, "References")));
            init.push(AnnotatedBlock::plain(BlockData::bibliography_entry(
                "doe2024",
                "Doe (2024) Title.",
            )));
        }

        let mut doc = DocumentBuffer::from_annotated_blocks(init);
        let b = target_raw % doc.block_count();
        let text = doc.block_text(b).into_owned();
        let bounds = char_boundary_offsets(&text);
        let off_a = bounds[lo_raw % bounds.len()];
        let off_b = bounds[hi_raw % bounds.len()];
        let lo = off_a.min(off_b);
        let hi = off_a.max(off_b);
        let start = DocPos::new(b, lo);
        let end = DocPos::new(b, hi);
        let cursor_before = end;

        let before = annotated_snapshot(&doc);
        let before_ver = doc.version();
        let before_undo = doc.undo_log_len();
        let before_id = doc.block(b).id;
        let before_data = doc.block(b).data.clone();
        let before_type = before_data.block_type();
        let before_ann = doc.block_annotations_or_empty(before_id).clone();

        let normalized = normalize_lf_independent(&payload);
        let out = doc.paste_inline_text(start..end, &payload, cursor_before);
        doc.check_invariants();

        if matches!(
            before_data,
            BlockData::DocumentMetadata(_)
                | BlockData::Divider
                | BlockData::BibliographyEntry { .. }
        ) {
            prop_assert_eq!(doc.version(), before_ver);
            prop_assert!(out.dirty_blocks.is_empty());
            prop_assert_eq!(doc.undo_log_len(), before_undo);
            prop_assert_eq!(annotated_snapshot(&doc), before);
            let expected_cur = if matches!(before_data, BlockData::DocumentMetadata(_)) {
                start
            } else {
                cursor_before
            };
            prop_assert_eq!(out.new_cursor, expected_cur);
        } else if before_data.allows_internal_newlines() {
            if normalized.is_empty() && start == end {
                prop_assert_eq!(doc.version(), before_ver);
                prop_assert!(out.dirty_blocks.is_empty());
                prop_assert_eq!(doc.undo_log_len(), before_undo);
                prop_assert_eq!(annotated_snapshot(&doc), before);
            } else {
                prop_assert_eq!(doc.block_count(), before.len());
                prop_assert_eq!(doc.block(b).id, before_id);
                prop_assert_eq!(doc.block(b).data.block_type(), before_type);
                let mut candidate = format!("{}{}{}", &text[..lo], normalized, &text[hi..]);
                if matches!(before_data, BlockData::Latex { .. }) {
                    candidate = canonicalize_latex_independent(&candidate);
                }
                let after_text = doc.block_text(b).into_owned();
                prop_assert_eq!(&after_text, &candidate);
                prop_assert_eq!(out.new_cursor.block, b);
                prop_assert!(out.new_cursor.offset <= after_text.len());
                prop_assert!(after_text.is_char_boundary(out.new_cursor.offset));
                let after = annotated_snapshot(&doc);
                let undone = doc.undo().expect("undo single-block multiline paste");
                doc.check_invariants();
                prop_assert_eq!(undone.new_cursor, cursor_before);
                prop_assert_eq!(annotated_snapshot(&doc), before);
                let redone = doc.redo().expect("redo single-block multiline paste");
                doc.check_invariants();
                prop_assert_eq!(redone.new_cursor, out.new_cursor);
                prop_assert_eq!(annotated_snapshot(&doc), after);
            }
        } else {
            let trimmed = normalized.trim_matches('\n');
            if trimmed.is_empty() && start == end {
                prop_assert_eq!(doc.version(), before_ver);
                prop_assert!(out.dirty_blocks.is_empty());
                prop_assert_eq!(doc.undo_log_len(), before_undo);
                prop_assert_eq!(annotated_snapshot(&doc), before);
            } else if !trimmed.contains('\n') {
                prop_assert_eq!(doc.block_count(), before.len());
                prop_assert_eq!(doc.block(b).id, before_id);
                prop_assert_eq!(doc.block(b).data.block_type(), before_type);
                prop_assert_eq!(doc.block_annotations_or_empty(before_id), &before_ann);
                let expected = format!("{}{}{}", &text[..lo], trimmed, &text[hi..]);
                let got_text = doc.block_text(b).into_owned();
                prop_assert_eq!(got_text, expected);
                prop_assert_eq!(out.new_cursor, DocPos::new(b, lo + trimmed.len()));
                let after = annotated_snapshot(&doc);
                let undone = doc.undo().expect("undo single-line inline paste");
                doc.check_invariants();
                prop_assert_eq!(undone.new_cursor, cursor_before);
                prop_assert_eq!(annotated_snapshot(&doc), before);
                let redone = doc.redo().expect("redo single-line inline paste");
                doc.check_invariants();
                prop_assert_eq!(redone.new_cursor, out.new_cursor);
                prop_assert_eq!(annotated_snapshot(&doc), after);
            } else {
                let segs = kept_multiline_segments(trimmed);
                let k = segs.len();
                prop_assert!(k >= 2);
                prop_assert_eq!(doc.block_count(), before.len() + k - 1);
                prop_assert_eq!(doc.block(b).id, before_id);
                prop_assert_eq!(doc.block(b).data.block_type(), before_type);
                prop_assert_eq!(doc.block_annotations_or_empty(before_id), &before_ann);
                let first_expected = format!("{}{}", &text[..lo], segs[0]);
                let got_first = doc.block_text(b).into_owned();
                prop_assert_eq!(got_first, first_expected);
                for (m, seg) in segs[1..k - 1].iter().enumerate() {
                    let blk = doc.block(b + 1 + m);
                    prop_assert_eq!(blk.data.block_type(), BlockType::Text);
                    let got_mid = doc.block_text(b + 1 + m).into_owned();
                    prop_assert_eq!(got_mid.as_str(), *seg);
                    prop_assert!(doc.block_annotations(blk.id).is_none());
                }
                let last_blk = doc.block(b + k - 1);
                prop_assert_eq!(last_blk.data.block_type(), BlockType::Text);
                prop_assert!(doc.block_annotations(last_blk.id).is_none());
                let last_expected = format!("{}{}", segs[k - 1], &text[hi..]);
                let got_last = doc.block_text(b + k - 1).into_owned();
                prop_assert_eq!(got_last, last_expected);
                prop_assert_eq!(out.new_cursor, DocPos::new(b + k - 1, segs[k - 1].len()));

                let after = annotated_snapshot(&doc);
                let undone = doc.undo().expect("undo multi-line inline paste");
                doc.check_invariants();
                prop_assert_eq!(undone.new_cursor, cursor_before);
                prop_assert_eq!(annotated_snapshot(&doc), before);
                let redone = doc.redo().expect("redo multi-line inline paste");
                doc.check_invariants();
                prop_assert_eq!(redone.new_cursor, out.new_cursor);
                prop_assert_eq!(annotated_snapshot(&doc), after);
            }
        }
    }

    #[test]
    fn pbt_paste_inline_text_cross_block_protects_boundaries_and_roundtrips_undo(
        with_meta in any::<bool>(),
        blocks in prop::collection::vec(arb_inline_doc_block(), 2..=6),
        with_bib in any::<bool>(),
        a_raw in 0usize..=16,
        b_raw in 0usize..=16,
        off_a_raw in 0usize..=64,
        off_b_raw in 0usize..=64,
        payload in arb_inline_paste_payload(),
    ) {
        let mut init = Vec::with_capacity(blocks.len() + 3);
        if with_meta {
            init.push(AnnotatedBlock::plain(BlockData::DocumentMetadata(Box::default())));
        }
        init.extend(blocks);
        if with_bib {
            init.push(AnnotatedBlock::plain(BlockData::heading(2, "References")));
            init.push(AnnotatedBlock::plain(BlockData::bibliography_entry(
                "doe2024",
                "Doe (2024) Title.",
            )));
        }

        let mut doc = DocumentBuffer::from_annotated_blocks(init);
        let count = doc.block_count();
        let ba = a_raw % count;
        let mut bb = b_raw % count;
        if ba == bb {
            bb = (ba + 1) % count;
        }
        let (s_blk, e_blk) = if ba < bb { (ba, bb) } else { (bb, ba) };
        let s_bounds = char_boundary_offsets(&doc.block_text(s_blk));
        let e_bounds = char_boundary_offsets(&doc.block_text(e_blk));
        let start = DocPos::new(s_blk, s_bounds[off_a_raw % s_bounds.len()]);
        let end = DocPos::new(e_blk, e_bounds[off_b_raw % e_bounds.len()]);
        let cursor_before = end;

        let before = annotated_snapshot(&doc);
        let before_ver = doc.version();
        let before_meta = with_meta.then(|| before[0].clone());
        let before_bibs: Vec<_> = before
            .iter()
            .filter(|(_, d, _)| matches!(d, BlockData::BibliographyEntry { .. }))
            .cloned()
            .collect();

        let out = doc.paste_inline_text(start..end, &payload, cursor_before);
        doc.check_invariants();

        let cur_text = doc.block_text(out.new_cursor.block).into_owned();
        prop_assert!(out.new_cursor.offset <= cur_text.len());
        prop_assert!(cur_text.is_char_boundary(out.new_cursor.offset));

        let after = annotated_snapshot(&doc);
        if let Some(meta) = before_meta {
            prop_assert_eq!(&after[0], &meta);
        }
        let after_bibs: Vec<_> = after
            .iter()
            .filter(|(_, d, _)| matches!(d, BlockData::BibliographyEntry { .. }))
            .cloned()
            .collect();
        prop_assert_eq!(after_bibs, before_bibs);

        if doc.version() == before_ver {
            prop_assert!(out.dirty_blocks.is_empty());
            prop_assert_eq!(after, before);
        } else {
            let undone = doc.undo().expect("undo cross-block inline paste");
            doc.check_invariants();
            prop_assert_eq!(undone.new_cursor, cursor_before);
            prop_assert_eq!(annotated_snapshot(&doc), before);
            let redone = doc.redo().expect("redo cross-block inline paste");
            doc.check_invariants();
            prop_assert_eq!(redone.new_cursor, out.new_cursor);
            prop_assert_eq!(annotated_snapshot(&doc), after);
        }
    }
}
