use folio_core::{
    BlockData, BlockType, DocPos, DocumentBuffer, DocumentSnapshot, TransclusionExpansion,
    TransclusionStatus, expand_single_level_transclusion,
    expand_single_level_transclusion_with_limit, format_transclusion_markdown,
    parse_transclusion_markdown, relative_or_absolute_transclusion_target,
    resolve_transclusion_path,
};
use proptest::prelude::*;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[test]
fn transclusion_markdown_round_trips_configured_empty_and_escaped_literal_text() {
    let md = "# Main\n\n![[chapters/intro.md]]\n\n![[]]\n\n\\![[not-a-transclusion.md]]\n\nAfter.\n";
    let doc = DocumentBuffer::from_markdown(md);
    assert_eq!(doc.block_count(), 5);
    assert_eq!(doc.transclusion_count(), 2);
    assert_eq!(doc.block(1).data, BlockData::transclusion("chapters/intro.md"));
    assert_eq!(doc.block(2).data, BlockData::transclusion(""));
    assert_eq!(doc.block(3).data, BlockData::text("![[not-a-transclusion.md]]"));
    assert_eq!(doc.block(4).data, BlockData::text("After."));

    let serialized = doc.to_markdown();
    let reparsed = DocumentBuffer::from_markdown(&serialized);
    assert_eq!(reparsed.block_count(), doc.block_count());
    assert_eq!(reparsed.transclusion_count(), 2);
    for i in 0..doc.block_count() {
        assert_eq!(reparsed.block(i).data, doc.block(i).data, "block {i}");
    }
    assert!(BlockType::insertable_all().contains(&BlockType::Transclusion));
    assert_eq!(BlockType::Transclusion.display_name(), "Transclusion");
    assert_eq!(BlockType::Transclusion.default_data(), BlockData::transclusion(""));
}

#[test]
fn set_transclusion_block_updates_target_atomically_and_preserves_block_id_across_undo_redo() {
    let mut doc = DocumentBuffer::from_blocks(vec![
        BlockData::heading(1, "Manuscript"),
        BlockData::transclusion(""),
        BlockData::text("Closing paragraph."),
    ]);
    let original_id = doc.block(1).id;
    assert_eq!(doc.transclusion_count(), 1);

    let _ = doc.set_transclusion_block(1, "scenes/opening.md".into(), DocPos::new(1, 0));
    assert_eq!(doc.block(1).data, BlockData::transclusion("scenes/opening.md"));
    assert_eq!(doc.block(1).id, original_id);

    assert!(doc.undo().is_some());
    assert_eq!(doc.block(1).data, BlockData::transclusion(""));
    assert_eq!(doc.block(1).id, original_id);

    assert!(doc.redo().is_some());
    assert_eq!(doc.block(1).data, BlockData::transclusion("scenes/opening.md"));
    assert_eq!(doc.block(1).id, original_id);
}

#[test]
fn single_level_transclusion_expands_plain_docs_and_rejects_any_target_containing_transclusions() {
    let mut store: HashMap<PathBuf, DocumentSnapshot> = HashMap::new();
    let insert = |store: &mut HashMap<PathBuf, DocumentSnapshot>, path: &str, md: &str| {
        store.insert(PathBuf::from(path), DocumentBuffer::from_markdown(md).snapshot());
    };
    insert(
        &mut store,
        "/book/plain.md",
        "---\ntitle: Plain Doc\n---\n\n# Chapter One\n\nFirst paragraph.\n\n- Bullet item\n",
    );
    insert(&mut store, "/book/nested.md", "Intro.\n\n![[plain.md]]\n");
    insert(&mut store, "/book/self.md", "Self.\n\n![[self.md]]\n");

    let mut loader = |target: &str, parent_dir: Option<&Path>| -> Option<DocumentSnapshot> {
        let resolved = resolve_transclusion_path(target, parent_dir)?;
        store.get(&resolved).cloned()
    };

    // 1. Empty target -> Unconfigured
    assert_eq!(
        expand_single_level_transclusion("", Some(Path::new("/book")), &mut loader),
        TransclusionExpansion::Status(TransclusionStatus::Unconfigured)
    );

    // 2. Missing target -> Missing
    assert_eq!(
        expand_single_level_transclusion("ghost.md", Some(Path::new("/book")), &mut loader),
        TransclusionExpansion::Status(TransclusionStatus::Missing {
            target: "ghost.md".into()
        })
    );

    // 3. Plain target expands cleanly (stripping DocumentMetadata frontmatter)
    let TransclusionExpansion::Resolved {
        blocks,
        truncated_blocks,
    } = expand_single_level_transclusion("plain.md", Some(Path::new("/book")), &mut loader)
    else {
        panic!("expected plain.md to resolve");
    };
    assert_eq!(truncated_blocks, 0);
    let pairs: Vec<(BlockType, String)> = blocks
        .iter()
        .map(|b| (b.data.block_type(), b.data.editable_text().into_owned()))
        .collect();
    assert_eq!(
        pairs,
        vec![
            (BlockType::Heading1, "Chapter One".to_owned()),
            (BlockType::Text, "First paragraph.".to_owned()),
            (BlockType::BulletItem, "Bullet item".to_owned()),
        ]
    );

    // 4. Target containing a transclusion -> rejected with NestedTransclusion
    assert_eq!(
        expand_single_level_transclusion("nested.md", Some(Path::new("/book")), &mut loader),
        TransclusionExpansion::Status(TransclusionStatus::NestedTransclusion {
            target: "nested.md".into()
        })
    );

    // 5. Self-transcluding document contains a transclusion -> rejected with NestedTransclusion
    assert_eq!(
        expand_single_level_transclusion("self.md", Some(Path::new("/book")), &mut loader),
        TransclusionExpansion::Status(TransclusionStatus::NestedTransclusion {
            target: "self.md".into()
        })
    );

    // 6. Block cap truncates cleanly
    let TransclusionExpansion::Resolved {
        blocks: capped,
        truncated_blocks: rem,
    } = expand_single_level_transclusion_with_limit(
        "plain.md",
        Some(Path::new("/book")),
        2,
        &mut loader,
    )
    else {
        panic!("expected capped plain.md to resolve");
    };
    assert_eq!(capped.len(), 2);
    assert_eq!(rem, 1);
}

#[test]
fn relative_or_absolute_target_prefers_clean_relative_path_within_workspace() {
    let rel = relative_or_absolute_transclusion_target(
        Path::new("/work/book/chapters/ch2.md"),
        Some(Path::new("/work/book/main.md")),
    );
    assert_eq!(rel, "chapters/ch2.md");

    let sibling = relative_or_absolute_transclusion_target(
        Path::new("/work/book/shared/glossary.md"),
        Some(Path::new("/work/book/chapters/ch1.md")),
    );
    assert_eq!(sibling, "../shared/glossary.md");

    let abs = relative_or_absolute_transclusion_target(Path::new("/work/book/ch2.md"), None);
    assert_eq!(abs, "/work/book/ch2.md");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn pbt_transclusion_markdown_and_escaped_text_round_trip(
        raw_target in "[A-Za-z0-9_./ \\-]{0,40}",
        literal_looks_like_transclusion in any::<bool>(),
    ) {
        let trimmed = raw_target.trim().to_owned();
        let formatted = format_transclusion_markdown(&trimmed);
        prop_assert_eq!(parse_transclusion_markdown(&formatted), Some(trimmed.clone()));

        let block = if literal_looks_like_transclusion {
            BlockData::text(format!("![[{trimmed}]]"))
        } else {
            BlockData::transclusion(trimmed.clone())
        };
        let doc = DocumentBuffer::from_blocks(vec![block.clone()]);
        prop_assert_eq!(doc.transclusion_count(), usize::from(!literal_looks_like_transclusion));
        let reparsed = DocumentBuffer::from_markdown(&doc.to_markdown());
        prop_assert_eq!(reparsed.block_count(), 1);
        prop_assert_eq!(&reparsed.block(0).data, &block);
    }

    #[test]
    fn pbt_single_level_rule_rejects_iff_target_has_any_transclusion(
        block_kinds in prop::collection::vec(0u8..4u8, 1..12),
    ) {
        let blocks: Vec<BlockData> = block_kinds
            .iter()
            .enumerate()
            .map(|(i, &k)| match k {
                0 => BlockData::text(format!("Para {i}")),
                1 => BlockData::heading(2, format!("Head {i}")),
                2 => BlockData::bullet_item(format!("Item {i}")),
                _ => BlockData::transclusion(format!("sub_{i}.md")),
            })
            .collect();
        let has_transclusion = blocks
            .iter()
            .any(|b| matches!(b, BlockData::Transclusion { .. }));
        let snap = DocumentBuffer::from_blocks(blocks).snapshot();
        let mut loader = |_: &str, _: Option<&Path>| Some(snap.clone());
        let res = expand_single_level_transclusion("target.md", None, &mut loader);
        if has_transclusion {
            prop_assert_eq!(
                res,
                TransclusionExpansion::Status(TransclusionStatus::NestedTransclusion {
                    target: "target.md".into()
                })
            );
        } else {
            match res {
                TransclusionExpansion::Resolved { blocks: out, .. } => {
                    prop_assert_eq!(out.len(), snap.block_count());
                }
                other => prop_assert!(false, "expected Resolved, got {other:?}"),
            }
        }
    }
}

#[test]
fn materialized_transclusion_writeback_swaps_root_in_o1_rebases_on_concurrent_edit_and_collapses_markdown()
{
    let mut parent = DocumentBuffer::from_markdown("Before.\n\n![[child.md]]\n\nAfter.\n");
    assert_eq!(parent.transclusions().len(), 1);
    let tid = *parent.transclusions().keys().next().expect("slot id");
    assert_eq!(parent.transclusion_span(tid), Some(1..2));

    let child_v1 = DocumentBuffer::from_markdown(
        "---\ntitle: Child\n---\n\n# Child Heading\n\nChild paragraph one.\n\nChild paragraph two.\n",
    );
    let child_v1_snap = child_v1.snapshot();
    let exp_v1 = folio_core::resolve_transclusion_snapshot("child.md", &child_v1_snap, 512);
    let wb1 = folio_core::build_transclusion_writeback(
        1,
        &parent.snapshot(),
        (tid, "child.md".into()),
        exp_v1,
        false,
    )
    .expect("writeback for pending -> resolved");

    let out1 = parent.apply_tree_writeback(wb1);
    assert!(out1.changed);
    assert!(out1.swapped_root, "unmodified parent must take O(1) root swap");
    assert_eq!(out1.origin, folio_core::EditOrigin::DerivedTransclusion);
    parent.check_invariants();

    assert_eq!(parent.block_count(), 5);
    assert_eq!(parent.transclusion_span(tid), Some(1..4));
    for idx in 1..4 {
        assert_eq!(parent.block(idx).transclusion_id, Some(tid));
    }
    assert_eq!(parent.block(0).transclusion_id, None);
    assert_eq!(parent.block(4).transclusion_id, None);
    assert!(!parent.has_dirty_transclusions());
    assert!(
        parent.undo().is_none(),
        "DerivedTransclusion writeback must not push onto parent undo stack"
    );
    assert_eq!(parent.to_markdown(), "Before.\n\n![[child.md]]\n\nAfter.");

    // Concurrent parent edit before second writeback forces rebase path.
    let stale_snap = parent.snapshot();
    let _ = parent.insert_block(0, BlockData::text("Prepended."), DocPos::new(0, 0));
    assert_eq!(parent.transclusion_span(tid), Some(2..5));

    let child_v2 = DocumentBuffer::from_markdown("Updated line one.\n\nUpdated line two.\n");
    let exp_v2 = folio_core::resolve_transclusion_snapshot("child.md", &child_v2.snapshot(), 512);
    let wb2 = folio_core::build_transclusion_writeback(
        1,
        &stale_snap,
        (tid, "child.md".into()),
        exp_v2,
        false,
    )
    .expect("writeback for updated target");

    let out2 = parent.apply_tree_writeback(wb2);
    assert!(out2.changed);
    assert!(!out2.swapped_root, "concurrent edit must rebase patch");
    assert_eq!(out2.origin, folio_core::EditOrigin::DerivedTransclusion);
    parent.check_invariants();
    assert_eq!(parent.transclusion_span(tid), Some(2..4));
    assert_eq!(parent.block_text(0), "Prepended.");
    assert_eq!(parent.block_text(2), "Updated line one.");
    assert_eq!(parent.block_text(3), "Updated line two.");
    assert_eq!(
        parent.to_markdown(),
        "Prepended.\n\nBefore.\n\n![[child.md]]\n\nAfter."
    );
}

#[test]
fn document_wide_queries_and_modifications_skip_materialized_transcluded_blocks() {
    let mut parent =
        DocumentBuffer::from_markdown("# Parent Heading\n\nParent needle.\n\n![[child.md]]\n");
    let tid = *parent.transclusions().keys().next().expect("slot id");
    let child = DocumentBuffer::from_markdown(
        "# Child Heading\n\nChild needle cites [@smith2020].\n",
    );
    let exp = folio_core::resolve_transclusion_snapshot("child.md", &child.snapshot(), 512);
    let wb = folio_core::build_transclusion_writeback(
        1,
        &parent.snapshot(),
        (tid, "child.md".into()),
        exp,
        false,
    )
    .expect("wb");
    let _ = parent.apply_tree_writeback(wb);
    parent.check_invariants();

    let headings = folio_core::extract_headings(&parent);
    assert_eq!(headings.len(), 1);
    assert_eq!(headings[0].title, "Parent Heading");

    let citations = folio_core::extract_document_citations(&parent);
    assert!(
        citations.is_empty(),
        "parent citations must ignore transcluded blocks"
    );

    let query = folio_core::SearchQuery {
        pattern: "needle".into(),
        replacement: String::new(),
        regex_mode: false,
        exact_case: false,
        block_kind_mask: folio_core::BlockKindMask::ALL,
    };
    let ignores = folio_core::SearchIgnoreSet::default();
    let matches = folio_core::find_document_matches(&parent, &query, &ignores).expect("search");
    assert_eq!(matches.len(), 1, "parent search must skip transcluded blocks");
    assert_eq!(matches[0].block_idx, 1);

    // Word count counts only parent blocks, not materialized transclusion blocks.
    assert_eq!(parent.total_words(), 4);
}

#[test]
fn contiguity_guards_prevent_splitting_or_merging_across_transclusion_boundaries() {
    let mut parent = DocumentBuffer::from_markdown("Before.\n\n![[child.md]]\n\nAfter.\n");
    let tid = *parent.transclusions().keys().next().expect("slot id");
    let child = DocumentBuffer::from_markdown("One.\n\nTwo.\n\nThree.\n");
    let exp = folio_core::resolve_transclusion_snapshot("child.md", &child.snapshot(), 512);
    let wb = folio_core::build_transclusion_writeback(
        1,
        &parent.snapshot(),
        (tid, "child.md".into()),
        exp,
        false,
    )
    .expect("wb");
    let _ = parent.apply_tree_writeback(wb);
    assert_eq!(parent.transclusion_span(tid), Some(1..4));

    // Inserting at interior index 2 must snap outside so `tid` stays contiguous.
    let _ = parent.insert_block(2, BlockData::text("Inserted"), DocPos::new(0, 0));
    parent.check_invariants();
    let span = parent.transclusion_span(tid).expect("span exists");
    assert_eq!(span.len(), 3);

    // Moving a parent block into the interior of the transclusion must keep `tid` contiguous.
    let _ = parent.move_block(0, span.start + 1, DocPos::new(0, 0));
    parent.check_invariants();
    let span = parent.transclusion_span(tid).expect("span exists");
    assert_eq!(span.len(), 3);

    // Backspace at the start of the block immediately after the transclusion must not merge into it.
    let after_idx = span.end;
    let before_text = parent.block_text(after_idx).into_owned();
    let _ = parent.smart_backspace(DocPos::new(after_idx, 0), None);
    parent.check_invariants();
    assert_eq!(parent.transclusion_span(tid).expect("span").len(), 3);
    assert_eq!(parent.block_text(after_idx), before_text);
}

#[test]
fn parent_undo_preserves_materialized_transclusion_blocks_while_reverting_parent_edits() {
    let mut parent = DocumentBuffer::from_markdown("Parent original.\n\n![[child.md]]\n");
    let tid = *parent.transclusions().keys().next().expect("slot id");
    let child = DocumentBuffer::from_markdown("Child v1.\n");
    let exp = folio_core::resolve_transclusion_snapshot("child.md", &child.snapshot(), 512);
    let wb = folio_core::build_transclusion_writeback(
        1,
        &parent.snapshot(),
        (tid, "child.md".into()),
        exp,
        false,
    )
    .expect("wb");
    let _ = parent.apply_tree_writeback(wb);

    // Edit parent block 0 (pushed onto parent undo stack).
    let _ = parent.insert_text(DocPos::new(0, 16), " Edited.");
    assert_eq!(parent.block_text(0), "Parent original. Edited.");

    // Mirror an inline transclusion edit (must NOT push onto parent undo stack).
    let child_edited = DocumentBuffer::from_markdown("Child edited inline.\n");
    let edited_blocks: Vec<_> = (0..child_edited.block_count())
        .map(|i| child_edited.block(i).clone())
        .collect();
    assert!(parent.replace_transclusion_span_from_parent_edit(
        tid,
        edited_blocks,
        folio_core::TransclusionSlotState::Resolved {
            truncated_blocks: 0,
        },
        true
    ));
    assert!(parent.has_dirty_transclusions());

    // Parent undo reverts parent block 0 while preserving the edited transclusion blocks.
    assert!(parent.undo().is_some());
    parent.check_invariants();
    assert_eq!(parent.block_text(0), "Parent original.");
    assert_eq!(parent.block_text(1), "Child edited inline.");
    assert!(parent.has_dirty_transclusions());
}

#[test]
fn parallel_to_markdown_collapses_materialized_transclusion_straddling_chunk_boundary() {
    let mut blocks = Vec::with_capacity(5_001);
    for i in 0..2_500 {
        blocks.push(BlockData::text(format!("Before {i}")));
    }
    blocks.push(BlockData::transclusion("huge_child.md"));
    for i in 0..2_500 {
        blocks.push(BlockData::text(format!("After {i}")));
    }
    let mut parent = DocumentBuffer::from_blocks(blocks);
    let tid = *parent.transclusions().keys().next().expect("slot id");
    let child_blocks: Vec<BlockData> = (0..20)
        .map(|i| BlockData::text(format!("Included line {i}")))
        .collect();
    let child = DocumentBuffer::from_blocks(child_blocks);
    let exp = folio_core::resolve_transclusion_snapshot("huge_child.md", &child.snapshot(), 512);
    let wb = folio_core::build_transclusion_writeback(
        1,
        &parent.snapshot(),
        (tid, "huge_child.md".into()),
        exp,
        false,
    )
    .expect("wb");
    let _ = parent.apply_tree_writeback(wb);
    parent.check_invariants();

    let par = parent.to_markdown();
    let seq = parent.to_markdown_sequential();
    assert_eq!(par, seq);
    assert_eq!(par.matches("![[huge_child.md]]").count(), 1);
    assert!(!par.contains("Included line 0"));
}

#[test]
fn stale_background_writeback_preserves_dirty_from_parent_while_forced_save_updates() {
    let mut parent = DocumentBuffer::from_markdown("Top.\n\n![[child.md]]\n\nBottom.\n");
    let tid = *parent.transclusions().keys().next().expect("slot id");
    let child_v1 = DocumentBuffer::from_markdown("Original child.\n");
    let wb1 = folio_core::build_transclusion_writeback(
        1,
        &parent.snapshot(),
        (tid, "child.md".into()),
        folio_core::resolve_transclusion_snapshot("child.md", &child_v1.snapshot(), 512),
        false,
    )
    .expect("initial writeback");
    let _ = parent.apply_tree_writeback(wb1);
    parent.check_invariants();

    // Snapshot captured BEFORE an inline edit inside the transclusion.
    let stale_snap = parent.snapshot();

    // User edits the transclusion inline -> sets dirty_from_parent = true.
    let inline_child = DocumentBuffer::from_markdown("Inline unsaved edit.\n");
    let inline_blocks: Vec<_> = (0..inline_child.block_count())
        .map(|i| inline_child.block(i).clone())
        .collect();
    assert!(parent.replace_transclusion_span_from_parent_edit(
        tid,
        inline_blocks,
        folio_core::TransclusionSlotState::Resolved {
            truncated_blocks: 0,
        },
        true,
    ));
    assert!(parent.has_dirty_transclusions());

    // A stale background refresh (force_if_dirty = false) must NOT overwrite dirty_from_parent.
    let external_disk = DocumentBuffer::from_markdown("Stale disk content.\n");
    let stale_wb = folio_core::build_transclusion_writeback(
        1,
        &stale_snap,
        (tid, "child.md".into()),
        folio_core::resolve_transclusion_snapshot("child.md", &external_disk.snapshot(), 512),
        false,
    )
    .expect("stale refresh writeback");
    let stale_out = parent.apply_tree_writeback(stale_wb);
    assert!(!stale_out.changed, "non-forced writeback must skip dirty_from_parent slot");
    assert_eq!(parent.block_text(1), "Inline unsaved edit.");
    assert!(parent.has_dirty_transclusions());
    parent.check_invariants();

    // A forced target-save sync (force_if_dirty = true) overwrites and clears dirty_from_parent.
    let saved_disk = DocumentBuffer::from_markdown("Saved target version.\n");
    let forced_wb = folio_core::build_transclusion_writeback(
        1,
        &stale_snap,
        (tid, "child.md".into()),
        folio_core::resolve_transclusion_snapshot("child.md", &saved_disk.snapshot(), 512),
        true,
    )
    .expect("forced target-save writeback");
    let forced_out = parent.apply_tree_writeback(forced_wb);
    assert!(forced_out.changed);
    assert_eq!(parent.block_text(1), "Saved target version.");
    assert!(!parent.has_dirty_transclusions());
    parent.check_invariants();
}

#[test]
fn materialized_transclusion_syncs_omitted_flag_and_bumps_placeholder_generation() {
    let mut parent = DocumentBuffer::from_markdown("![[missing_then_present.md]]\n");
    let tid = *parent.transclusions().keys().next().expect("slot id");
    let pending_gen = parent.block(0).generation;

    // Pending -> Missing must bump placeholder generation so render caches repaint status text.
    let missing_wb = folio_core::build_transclusion_writeback(
        1,
        &parent.snapshot(),
        (tid, "missing_then_present.md".into()),
        TransclusionExpansion::Status(TransclusionStatus::Missing {
            target: "missing_then_present.md".into(),
        }),
        false,
    )
    .expect("pending -> missing writeback");
    let out_missing = parent.apply_tree_writeback(missing_wb);
    assert!(out_missing.changed);
    assert_ne!(
        parent.block(0).generation,
        pending_gen,
        "placeholder status transition must bump generation"
    );
    parent.check_invariants();

    // Resolve with one normal block, then toggle `omitted` on the target block -> must sync and stabilize.
    let mut child = DocumentBuffer::from_markdown("Draft paragraph.\n");
    let wb_res = folio_core::build_transclusion_writeback(
        1,
        &parent.snapshot(),
        (tid, "missing_then_present.md".into()),
        folio_core::resolve_transclusion_snapshot(
            "missing_then_present.md",
            &child.snapshot(),
            512,
        ),
        false,
    )
    .expect("resolve writeback");
    let _ = parent.apply_tree_writeback(wb_res);
    assert!(!parent.block(0).omitted);
    assert_eq!(parent.transclusion_count(), 1);

    let _ = child.set_block_flag(0, folio_core::BlockFlags::OMITTED, DocPos::ZERO);
    assert!(child.block(0).omitted);

    let wb_omit = folio_core::build_transclusion_writeback(
        1,
        &parent.snapshot(),
        (tid, "missing_then_present.md".into()),
        folio_core::resolve_transclusion_snapshot(
            "missing_then_present.md",
            &child.snapshot(),
            512,
        ),
        false,
    )
    .expect("omitted change must emit writeback");
    let out_omit = parent.apply_tree_writeback(wb_omit);
    assert!(out_omit.changed);
    assert!(parent.block(0).omitted, "materialized block must mirror omitted flag");
    parent.check_invariants();

    // Re-running with the same omitted state reaches a zero-work fixed point (`None`).
    let wb_repeat = folio_core::build_transclusion_writeback(
        1,
        &parent.snapshot(),
        (tid, "missing_then_present.md".into()),
        folio_core::resolve_transclusion_snapshot(
            "missing_then_present.md",
            &child.snapshot(),
            512,
        ),
        false,
    );
    assert!(wb_repeat.is_none(), "unchanged omitted state must reach fixed point");
}

#[test]
fn delete_forward_replace_range_and_annotations_preserve_transclusion_invariants() {
    let mut parent = DocumentBuffer::from_markdown("Before.\n\n![[child.md]]\n\nAfter.\n");
    let tid = *parent.transclusions().keys().next().expect("slot id");
    let child = DocumentBuffer::from_markdown("Child 1.\n\nChild 2.\n\nChild 3.\n");
    let wb = folio_core::build_transclusion_writeback(
        1,
        &parent.snapshot(),
        (tid, "child.md".into()),
        folio_core::resolve_transclusion_snapshot("child.md", &child.snapshot(), 512),
        false,
    )
    .expect("wb");
    let _ = parent.apply_tree_writeback(wb);
    parent.check_invariants();
    // Slot count stays 1 even though 3 child blocks are materialized.
    assert_eq!(parent.transclusion_count(), 1);
    assert_eq!(parent.transclusions().len(), 1);
    assert_eq!(parent.transclusion_span(tid), Some(1..4));

    // 1. Delete forward at the end of block 0 must NOT merge or delete child block 1.
    let _ = parent.smart_delete_forward(DocPos::new(0, "Before.".len()), None);
    parent.check_invariants();
    assert_eq!(parent.block_text(0), "Before.");
    assert_eq!(parent.block_text(1), "Child 1.");
    assert_eq!(parent.transclusion_span(tid), Some(1..4));

    // 2. Partial cross-boundary replace_range (parent 0 -> interior child 2) must be rejected.
    let ver_before = parent.version();
    let _ = parent.replace_range(
        DocPos::new(0, 2)..DocPos::new(2, 3),
        "X",
        DocPos::new(0, 2),
    );
    assert_eq!(parent.version(), ver_before, "partial cross-boundary splice must be no-op");
    parent.check_invariants();

    // 3. Mutating annotations on an interior child block (index 2, id != tid) redirects to `tid`,
    // so shrinking the transclusion to 1 block leaves no orphaned annotation panic.
    assert!(parent.set_block_flag(2, folio_core::BlockFlags::TODO, DocPos::ZERO));
    assert!(
        parent
            .block_annotations(tid)
            .is_some_and(|a| a.flags().contains(folio_core::BlockFlags::TODO)),
        "interior child annotation must attach to slot anchor tid"
    );
    let smaller_child = DocumentBuffer::from_markdown("Only one.\n");
    let wb_shrink = folio_core::build_transclusion_writeback(
        1,
        &parent.snapshot(),
        (tid, "child.md".into()),
        folio_core::resolve_transclusion_snapshot("child.md", &smaller_child.snapshot(), 512),
        false,
    )
    .expect("shrink wb");
    let _ = parent.apply_tree_writeback(wb_shrink);
    parent.check_invariants();
    assert_eq!(parent.transclusion_span(tid), Some(1..2));

    // 4. Full-span replace_range covering entire document (Ctrl+A + type) removes transclusion cleanly
    // without tagging the fresh replacement text with `tid`.
    let last_block = parent.block_count() - 1;
    let last_len = parent.block_text(last_block).len();
    let _ = parent.replace_range(
        DocPos::ZERO..DocPos::new(last_block, last_len),
        "Brand new parent.",
        DocPos::ZERO,
    );
    parent.check_invariants();
    assert_eq!(parent.block_count(), 1);
    assert_eq!(parent.block_text(0), "Brand new parent.");
    assert_eq!(parent.block(0).transclusion_id, None);
    assert!(parent.transclusions().is_empty());
    assert_eq!(parent.transclusion_count(), 0);
}

#[test]
fn undo_and_redo_of_inserted_and_moved_transclusion_after_expansion_preserves_invariants() {
    let mut parent = DocumentBuffer::from_markdown("First.\n\nSecond.\n");
    // 1. Insert a 1-block transclusion at index 0, then expand it to 3 blocks via writeback.
    let _ = parent.insert_block(0, BlockData::transclusion("child.md"), DocPos::ZERO);
    let tid = *parent.transclusions().keys().next().expect("slot id");
    let child = DocumentBuffer::from_markdown("Child A.\n\nChild B.\n\nChild C.\n");
    let wb = folio_core::build_transclusion_writeback(
        1,
        &parent.snapshot(),
        (tid, "child.md".into()),
        folio_core::resolve_transclusion_snapshot("child.md", &child.snapshot(), 512),
        false,
    )
    .expect("expand wb");
    let _ = parent.apply_tree_writeback(wb);
    parent.check_invariants();
    assert_eq!(parent.block_count(), 5);
    assert_eq!(parent.transclusion_span(tid), Some(0..3));

    // 2. Undo the insert AFTER expansion -> must remove ALL 3 blocks and unregister slot cleanly.
    assert!(parent.undo().is_some());
    parent.check_invariants();
    assert_eq!(parent.block_count(), 2);
    assert_eq!(parent.block_text(0), "First.");
    assert_eq!(parent.block_text(1), "Second.");
    assert!(parent.transclusions().is_empty());

    // 3. Redo restores all 3 blocks cleanly, and a second Undo removes all 3 again.
    assert!(parent.redo().is_some());
    parent.check_invariants();
    assert_eq!(parent.block_count(), 5);
    assert_eq!(parent.transclusion_span(tid), Some(0..3));
    assert!(parent.undo().is_some());
    parent.check_invariants();
    assert_eq!(parent.block_count(), 2);

    // 4. Insert 1-block transclusion at 0, move it to index 2 BEFORE expansion, then expand to 3 blocks,
    // then Undo the move -> must move the entire 3-block span back to 0 contiguously.
    let _ = parent.insert_block(0, BlockData::transclusion("child.md"), DocPos::ZERO);
    let tid2 = *parent.transclusions().keys().next().expect("slot2 id");
    let _ = parent.move_block(0, 2, DocPos::ZERO);
    let wb2 = folio_core::build_transclusion_writeback(
        1,
        &parent.snapshot(),
        (tid2, "child.md".into()),
        folio_core::resolve_transclusion_snapshot("child.md", &child.snapshot(), 512),
        false,
    )
    .expect("expand wb2");
    let _ = parent.apply_tree_writeback(wb2);
    parent.check_invariants();
    assert_eq!(parent.transclusion_span(tid2), Some(2..5));

    assert!(parent.undo().is_some());
    parent.check_invariants();
    assert_eq!(parent.transclusion_span(tid2), Some(0..3));
}

#[test]
fn resolve_transclusion_snapshot_excludes_managed_bibliography_tail() {
    let mut target = DocumentBuffer::from_markdown("# Child\n\nBody citing [@aristotle].\n");
    let _ = folio_core::reconcile_bibliography(
        &mut target,
        "Works Cited",
        &[folio_core::BibliographyEntrySpec {
            cite_key: "aristotle".into(),
            formatted_markdown: "Aristotle. *Ethics*.".into(),
        }],
    );
    assert_eq!(target.block_count(), 4);

    let expansion =
        folio_core::resolve_transclusion_snapshot("child.md", &target.snapshot(), 512);
    match expansion {
        folio_core::TransclusionExpansion::Resolved {
            blocks,
            truncated_blocks,
        } => {
            assert_eq!(truncated_blocks, 0);
            let texts: Vec<_> = blocks
                .iter()
                .map(|b| (b.data.block_type(), b.data.editable_text().into_owned()))
                .collect();
            assert_eq!(
                texts,
                vec![
                    (BlockType::Heading1, "Child".into()),
                    (BlockType::Text, "Body citing [@aristotle].".into()),
                ],
                "resolved transclusion must exclude the target's derived Works Cited heading and BibliographyEntry blocks"
            );
        }
        other => panic!("expected Resolved expansion, got {other:?}"),
    }
}

#[test]
fn omitted_flag_on_resolved_transclusion_survives_collapse_to_placeholder_on_both_paths() {
    let mut parent = DocumentBuffer::from_markdown("![[plain.md]]\n");
    let tid = *parent.transclusions().keys().next().expect("slot id");
    let single_child = DocumentBuffer::from_markdown("One child block.\n");

    // 1. Expand to a 1-block resolved transclusion, then flag it OMITTED.
    let wb_expand = folio_core::build_transclusion_writeback(
        1,
        &parent.snapshot(),
        (tid, "plain.md".into()),
        folio_core::resolve_transclusion_snapshot("plain.md", &single_child.snapshot(), 512),
        false,
    )
    .expect("expand wb");
    let _ = parent.apply_tree_writeback(wb_expand);
    assert!(parent.set_block_flag(0, folio_core::BlockFlags::OMITTED, DocPos::ZERO));
    parent.check_invariants();

    // 2. Capture a pre-flag snapshot to exercise concurrent rebase when collapsing to status,
    // AND collapse directly via set_transclusion_block (span.len() == 1 -> apply_replace_block_data).
    let _ = parent.set_transclusion_block(0, "nested.md".into(), DocPos::ZERO);
    parent.check_invariants();
    assert!(
        parent.block(0).omitted,
        "1-block resolved transclusion flagged OMITTED must keep omitted=true on placeholder"
    );

    // 3. Apply Status(NestedTransclusion) writeback -> placeholder must keep omitted=true.
    let wb_status = folio_core::build_transclusion_writeback(
        1,
        &parent.snapshot(),
        (tid, "nested.md".into()),
        folio_core::TransclusionExpansion::Status(folio_core::TransclusionStatus::NestedTransclusion {
            target: "nested.md".into(),
        }),
        false,
    )
    .expect("status wb");
    let _ = parent.apply_tree_writeback(wb_status);
    parent.check_invariants();
    assert!(
        parent.block(0).omitted,
        "status placeholder writeback must mirror slot's OMITTED flag"
    );
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 64,
        ..ProptestConfig::default()
    })]

    #[test]
    fn pbt_reload_from_disk_writeback_swaps_clean_and_blocks_concurrent_edit(
        initial_lines in prop::collection::vec("[a-zA-Z0-9 ]{1,24}", 1..6),
        reloaded_lines in prop::collection::vec("[a-zA-Z0-9 ]{1,24}", 1..6),
        concurrent_edit in any::<bool>(),
        force_overwrite in any::<bool>(),
    ) {
        use folio_core::{
            DocIndexSubscriber, DocumentEvent, DocumentIndexHub, EditOrigin, SharedDocument,
            TreeWriteback,
        };
        use std::sync::{Arc, Mutex};

        struct RecordingSub(Arc<Mutex<Vec<EditOrigin>>>);
        impl DocIndexSubscriber for RecordingSub {
            fn on_document_event(&self, event: &DocumentEvent) {
                self.0.lock().expect("sub lock").push(event.origin);
            }
        }

        let initial_md = initial_lines.join("\n\n");
        let reloaded_md = reloaded_lines.join("\n\n");
        let hub = DocumentIndexHub::new();
        let origins = Arc::new(Mutex::new(Vec::new()));
        hub.register(Arc::new(RecordingSub(Arc::clone(&origins))));

        let shared = SharedDocument::new(7, DocumentBuffer::from_markdown(&initial_md), Arc::clone(&hub));
        // Push one undoable edit so we can verify ReloadFromDisk clears undo history.
        shared.edit(EditOrigin::User, |buf| {
            let _ = buf.insert_text(DocPos::ZERO, "draft ");
        });
        origins.lock().expect("clear origins").clear();

        let base_snap = shared.snapshot();
        let old_buf_id = base_snap.buffer_id();
        let reloaded_buf = DocumentBuffer::from_markdown(&reloaded_md);
        let reloaded_snap = reloaded_buf.snapshot();
        let disk_sha = folio_core::sha256_hex(reloaded_md.as_bytes());

        if concurrent_edit {
            shared.edit(EditOrigin::User, |buf| {
                let _ = buf.insert_text(DocPos::ZERO, "race ");
            });
            origins.lock().expect("clear race origins").clear();
        }
        let before_md = shared.read(DocumentBuffer::to_markdown);

        let wb = TreeWriteback::reload_from_disk(
            7,
            &base_snap,
            reloaded_snap,
            disk_sha,
            force_overwrite,
        );
        let outcome = shared.apply_writeback(wb);
        assert_eq!(outcome.origin, EditOrigin::ExternalDiskReload);
        shared.read(DocumentBuffer::check_invariants);

        let expected_apply = !concurrent_edit || force_overwrite;
        assert_eq!(
            outcome.changed, expected_apply,
            "ReloadFromDisk apply outcome must match (!concurrent_edit || force_overwrite)"
        );
        if expected_apply {
            assert!(outcome.swapped_root, "ReloadFromDisk must install via O(1) root swap");
            assert_eq!(shared.read(DocumentBuffer::to_markdown), reloaded_buf.to_markdown());
            assert_ne!(
                shared.snapshot().buffer_id(),
                old_buf_id,
                "ReloadFromDisk must allocate a fresh buffer_id so stale incremental deltas invalidate"
            );
            assert!(
                shared.edit(EditOrigin::User, DocumentBuffer::undo).is_none(),
                "ReloadFromDisk must clear prior undo history"
            );
            assert_eq!(
                *origins.lock().expect("origins"),
                vec![EditOrigin::ExternalDiskReload],
                "ReloadFromDisk must broadcast ExternalDiskReload on DocumentIndexHub"
            );
        } else {
            assert_eq!(
                shared.read(DocumentBuffer::to_markdown),
                before_md,
                "concurrent edit must prevent non-forced ReloadFromDisk from dropping user edits"
            );
            assert!(
                origins.lock().expect("origins").is_empty(),
                "rejected ReloadFromDisk must not broadcast"
            );
        }
    }
}

#[test]
fn undo_redo_replace_transclusion_collapses_expanded_span_and_preserves_slot_invariants() {
    let mut parent = DocumentBuffer::from_markdown("Intro.\n\n![[nested.md]]\n\nOutro.\n");
    let tid = *parent.transclusions().keys().next().expect("slot id");
    let multi_child =
        DocumentBuffer::from_markdown("# Gamma\n\nFirst line.\n\nSecond line.\n\nThird line.\n");

    // 1. Replace placeholder (span.len() == 1) with gamma.md, then materialize 4 child blocks.
    let _ = parent.set_transclusion_block(1, "gamma.md".into(), DocPos::new(1, 0));
    let wb_expand = folio_core::build_transclusion_writeback(
        1,
        &parent.snapshot(),
        (tid, "gamma.md".into()),
        folio_core::resolve_transclusion_snapshot("gamma.md", &multi_child.snapshot(), 512),
        false,
    )
    .expect("expand gamma");
    let _ = parent.apply_tree_writeback(wb_expand);
    parent.check_invariants();
    assert_eq!(parent.block_count(), 6);
    assert_eq!(parent.transclusion_span(tid), Some(1..5));

    // 2. Undo must collapse the 4-block resolved span back to a 1-block placeholder for nested.md
    //    while preserving `tid` and all buffer invariants.
    assert!(parent.undo().is_some());
    parent.check_invariants();
    assert_eq!(parent.block_count(), 3);
    assert_eq!(parent.block(1).id, tid);
    assert_eq!(parent.block(1).data, BlockData::transclusion("nested.md"));
    assert_eq!(parent.block(2).data, BlockData::text("Outro."));

    // 3. Redo must restore gamma.md placeholder (Pending) with `tid` intact.
    assert!(parent.redo().is_some());
    parent.check_invariants();
    assert_eq!(parent.block_count(), 3);
    assert_eq!(parent.block(1).id, tid);
    assert_eq!(parent.block(1).data, BlockData::transclusion("gamma.md"));

    // 4. Convert a plain text block to Transclusion, expand to 4 blocks, then Undo back to Text.
    let orig_text_id = parent.block(0).id;
    let _ = parent.convert_block_type(0, BlockType::Transclusion, DocPos::ZERO);
    let _ = parent.set_transclusion_block(0, "gamma.md".into(), DocPos::ZERO);
    let wb_expand0 = folio_core::build_transclusion_writeback(
        1,
        &parent.snapshot(),
        (orig_text_id, "gamma.md".into()),
        folio_core::resolve_transclusion_snapshot("gamma.md", &multi_child.snapshot(), 512),
        false,
    )
    .expect("expand block 0");
    let _ = parent.apply_tree_writeback(wb_expand0);
    parent.check_invariants();
    assert_eq!(parent.transclusion_span(orig_text_id), Some(0..4));

    assert!(parent.undo().is_some());
    parent.check_invariants();
    assert!(parent.undo().is_some());
    parent.check_invariants();
    assert_eq!(parent.block(0).id, orig_text_id);
    assert_eq!(parent.block(0).data, BlockData::text("Intro."));
    assert!(parent.block(0).transclusion_id.is_none());
}

#[test]
fn writeback_tracker_preserves_a_b_a_reversion_before_drain_and_stabilizes_after_drain() {
    use folio_core::{TransclusionSyncPolicy, TransclusionWritebackTracker};

    let mut parent = DocumentBuffer::from_markdown("Header.\n\n![[child.md]]\n");
    let tid = *parent.transclusions().keys().next().expect("slot id");
    let child_a = DocumentBuffer::from_markdown("Saved version A.\n");
    let child_b = DocumentBuffer::from_markdown("Unsaved version B.\n");
    let exp_a = folio_core::resolve_transclusion_snapshot("child.md", &child_a.snapshot(), 512);
    let exp_b = folio_core::resolve_transclusion_snapshot("child.md", &child_b.snapshot(), 512);

    let mut tracker = TransclusionWritebackTracker::default();
    let wb_init = tracker
        .build_writeback(
            (1, &parent.snapshot()),
            (tid, "child.md".into()),
            exp_a.clone(),
            TransclusionSyncPolicy::LiveInMemoryPreserveDirty,
        )
        .expect("initial resolve to A");
    assert!(parent.apply_tree_writeback(wb_init).changed);

    // Worker captures `base_snap` while parent holds `[A]`, emits `wb_b`, and BEFORE parent
    // drains `wb_b`, target reverts back to `[A]`.
    let base_snap = parent.snapshot();
    let wb_b = tracker
        .build_writeback(
            (1, &base_snap),
            (tid, "child.md".into()),
            exp_b,
            TransclusionSyncPolicy::LiveInMemoryPreserveDirty,
        )
        .expect("A -> B writeback");
    let wb_revert_a = tracker
        .build_writeback(
            (1, &base_snap),
            (tid, "child.md".into()),
            exp_a.clone(),
            TransclusionSyncPolicy::ForceClearDirty,
        )
        .expect("B -> A reversion against unapplied base_snap must not be dropped");

    assert!(parent.apply_tree_writeback(wb_b).changed);
    assert_eq!(parent.block_text(1), "Unsaved version B.");
    assert!(parent.apply_tree_writeback(wb_revert_a).changed);
    assert_eq!(parent.block_text(1), "Saved version A.");
    parent.check_invariants();

    // Once parent's root has advanced past `base_snap`, repeating `[A]` hits a zero-work fixed point.
    assert!(
        tracker
            .build_writeback(
                (1, &parent.snapshot()),
                (tid, "child.md".into()),
                exp_a,
                TransclusionSyncPolicy::ForceClearDirty,
            )
            .is_none()
    );
}
