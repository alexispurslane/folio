//! Level 1 BDD scenarios and Level 2 stateless property-based tests for
//! [`DocumentBuffer::insert_blocks`].

use folio_core::{BlockData, BlockType, DocPos, DocumentBuffer, DocumentMetadata};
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
