use folio_core::{
    BibliographyEntrySpec, BlockContentChange, BlockData, DocIndexSubscriber, DocPos,
    DocumentBuffer, DocumentEvent, DocumentIndexHub, EditOrigin, MeasuredHeightEntry,
    SharedDocument, TreePatch, TreeWriteback, build_bibliography_writeback,
    extract_document_citations, extract_snapshot_citations,
};
use std::sync::{Arc, Mutex};

struct RecordingSubscriber {
    events: Mutex<Vec<DocumentEvent>>,
}

impl RecordingSubscriber {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            events: Mutex::new(Vec::new()),
        })
    }

    fn take(&self) -> Vec<DocumentEvent> {
        std::mem::take(&mut *self.events.lock().expect("lock subscriber"))
    }
}

impl DocIndexSubscriber for RecordingSubscriber {
    fn on_document_event(&self, event: &DocumentEvent) {
        self.events
            .lock()
            .expect("lock subscriber")
            .push(event.clone());
    }
}

fn make_multi_leaf_doc(blocks: usize) -> DocumentBuffer {
    let md = (0..blocks)
        .map(|i| format!("Paragraph number {i} with plain prose."))
        .collect::<Vec<_>>()
        .join("\n\n");
    DocumentBuffer::from_markdown(&md)
}

#[test]
fn batch_heights_updates_multiple_leaves_and_shares_untouched_subtrees() {
    let doc = make_multi_leaf_doc(200);
    let snap = doc.snapshot();
    let tree = snap.tree();
    let before_total = tree.total_height();
    let before_unmeasured = tree.unmeasured_count();
    assert_eq!(before_unmeasured, 200);

    // Update blocks across two distant leaves (leaf 0 and a far leaf), leaving middle leaves untouched.
    let entries = vec![
        MeasuredHeightEntry {
            block_idx: 180,
            generation: doc.block(180).generation,
            height_px: 77.5,
        },
        MeasuredHeightEntry {
            block_idx: 3,
            generation: doc.block(3).generation,
            height_px: 42.0,
        },
        // Duplicate block_idx: later entry wins.
        MeasuredHeightEntry {
            block_idx: 3,
            generation: doc.block(3).generation,
            height_px: 55.0,
        },
        // Mismatched generation: ignored.
        MeasuredHeightEntry {
            block_idx: 10,
            generation: doc.block(10).generation + 999,
            height_px: 99.0,
        },
        // Invalid height: ignored.
        MeasuredHeightEntry {
            block_idx: 11,
            generation: doc.block(11).generation,
            height_px: f32::NAN,
        },
    ];

    let (updated, applied) = tree
        .with_batch_heights(&entries)
        .expect("two valid blocks should change");
    assert_eq!(applied, 2);
    updated.check_invariants();

    assert!((updated.get(3).unwrap().height() - 55.0).abs() < 0.001);
    assert!(updated.get(3).unwrap().height_state.is_measured());
    assert!((updated.get(180).unwrap().height() - 77.5).abs() < 0.001);
    assert!(updated.get(180).unwrap().height_state.is_measured());
    assert!(!updated.get(10).unwrap().height_state.is_measured());
    assert!(!updated.get(11).unwrap().height_state.is_measured());
    assert_eq!(updated.unmeasured_count(), before_unmeasured - 2);
    assert!((updated.total_height() - before_total).abs() > 1.0);

    // Untouched subtrees share Arc<Node> pointers with the original tree.
    let shared_nodes = tree.count_shared_nodes_with(&updated);
    assert!(
        shared_nodes > 0,
        "untouched subtrees must share Arc<Node> pointers across persistent versions"
    );

    // Re-applying the exact same heights allocates nothing and returns None.
    assert!(updated.with_batch_heights(&entries).is_none());
}

#[test]
fn apply_height_writeback_swaps_root_in_o1_when_untouched() {
    let mut doc = make_multi_leaf_doc(64);
    let snap = doc.snapshot();
    let v0 = doc.version();
    let entries: Vec<MeasuredHeightEntry> = (0..10)
        .map(|i| MeasuredHeightEntry {
            block_idx: i,
            generation: snap.block(i).generation,
            height_px: 60.0 + i as f32,
        })
        .collect();
    let (candidate, _) = snap
        .tree()
        .with_batch_heights(&entries)
        .expect("candidate tree");

    let wb = TreeWriteback::heights(1, &snap, Some(candidate), entries);
    let outcome = doc.apply_tree_writeback(wb);
    assert!(outcome.changed);
    assert!(outcome.swapped_root);
    assert_eq!(outcome.origin, EditOrigin::DerivedLayout);
    assert_eq!(doc.version(), v0, "layout writeback must not bump version");
    assert!((doc.block(4).height() - 64.0).abs() < 0.001);
    doc.check_invariants();
}

#[test]
fn apply_height_writeback_rebases_across_concurrent_user_edit_and_peer_writeback() {
    let mut doc = make_multi_leaf_doc(40);
    let snap = doc.snapshot();

    // Two concurrent height batches forked from the exact same snapshot.
    let batch_a = vec![MeasuredHeightEntry {
        block_idx: 2,
        generation: snap.block(2).generation,
        height_px: 48.0,
    }];
    let batch_b = vec![
        MeasuredHeightEntry {
            block_idx: 5,
            generation: snap.block(5).generation,
            height_px: 62.0,
        },
        MeasuredHeightEntry {
            block_idx: 12,
            generation: snap.block(12).generation,
            height_px: 84.0,
        },
    ];
    let (cand_a, _) = snap.tree().with_batch_heights(&batch_a).unwrap();
    let (cand_b, _) = snap.tree().with_batch_heights(&batch_b).unwrap();

    // Batch A commits first via O(1) root swap.
    let out_a = doc.apply_tree_writeback(TreeWriteback::heights(1, &snap, Some(cand_a), batch_a));
    assert!(out_a.changed && out_a.swapped_root);

    // User splits block 5 concurrently (shifts blocks 6..40 by +1 and changes block 5 generation).
    doc.smart_enter(DocPos::new(5, 5), None);

    // Batch B arrives with stale root pin -> must rebase cleanly without losing Batch A or user edit!
    let out_b = doc.apply_tree_writeback(TreeWriteback::heights(1, &snap, Some(cand_b), batch_b));
    assert!(out_b.changed);
    assert!(!out_b.swapped_root);
    // Batch A's measured height at block 2 is preserved!
    assert!((doc.block(2).height() - 48.0).abs() < 0.001);
    // Block 5 was edited by the user, so its stale height must NOT overwrite it.
    assert!(!doc.block(5).height_state.is_measured());
    // Old block 12 shifted to index 13 and MUST receive its 84.0 px measured height!
    assert!((doc.block(13).height() - 84.0).abs() < 0.001);
    assert!(doc.block(13).height_state.is_measured());
    doc.check_invariants();
}

#[test]
fn bibliography_writeback_swaps_in_o1_and_rebases_when_user_edits_concurrently() {
    let mut doc = DocumentBuffer::from_markdown("Body citing [@smith2020].");
    let snap = doc.snapshot();
    let specs = vec![BibliographyEntrySpec {
        cite_key: "smith2020".into(),
        formatted_markdown: "Smith, Alice. 2020.".into(),
    }];

    let wb = build_bibliography_writeback(1, &snap, "Works Cited", &specs)
        .expect("should build initial bibliography writeback");
    let v_before = doc.version();
    let out = doc.apply_tree_writeback(wb);
    assert!(out.changed);
    assert!(out.swapped_root);
    assert_eq!(out.origin, EditOrigin::DerivedBibliography);
    assert_eq!(doc.version(), v_before + 1);
    assert_eq!(doc.bibliography_entry_count(), 1);
    doc.check_invariants();

    // Idempotent second call returns None.
    let snap2 = doc.snapshot();
    assert!(build_bibliography_writeback(1, &snap2, "Works Cited", &specs).is_none());

    // Now test rebase when user edits concurrently while bibliography updates.
    let updated_specs = vec![
        BibliographyEntrySpec {
            cite_key: "smith2020".into(),
            formatted_markdown: "Smith, Alice. 2020.".into(),
        },
        BibliographyEntrySpec {
            cite_key: "jones2021".into(),
            formatted_markdown: "Jones, Bob. 2021.".into(),
        },
    ];
    let wb2 = build_bibliography_writeback(1, &snap2, "References", &updated_specs)
        .expect("should build updated bibliography writeback");

    // User types in block 0 before wb2 lands!
    doc.insert_text(DocPos::new(0, 0), "Updated ");
    let out2 = doc.apply_tree_writeback(wb2);
    assert!(out2.changed);
    assert!(!out2.swapped_root);
    assert!(doc.block_text(0).starts_with("Updated Body"));
    assert_eq!(doc.bibliography_entry_count(), 2);
    doc.check_invariants();
}

#[test]
fn shared_document_broadcasts_on_content_edit_and_suppresses_layout_loops() {
    let hub = DocumentIndexHub::new();
    let sub_a = RecordingSubscriber::new();
    let sub_b = RecordingSubscriber::new();
    hub.register(Arc::clone(&sub_a) as Arc<dyn DocIndexSubscriber>);
    hub.register(Arc::clone(&sub_b) as Arc<dyn DocIndexSubscriber>);

    let shared = SharedDocument::new(
        7,
        DocumentBuffer::from_markdown("Hello world."),
        Arc::clone(&hub),
    );
    hub.activate_document(7, shared.snapshot(), 0..1);
    assert_eq!(sub_a.take().len(), 1);
    assert_eq!(sub_b.take().len(), 1);

    // No-op closure must not broadcast.
    shared.edit(EditOrigin::User, |_doc| {});
    assert!(sub_a.take().is_empty());

    // Real user edit broadcasts once to every subscriber with EditOrigin::User.
    hub.set_active_viewport(0..1);
    shared.edit(EditOrigin::User, |doc| {
        doc.insert_text(DocPos::new(0, 5), " there");
    });
    let ev_a = sub_a.take();
    let ev_b = sub_b.take();
    assert_eq!(ev_a.len(), 1);
    assert_eq!(ev_b.len(), 1);
    assert_eq!(ev_a[0].doc_id, 7);
    assert_eq!(ev_a[0].origin, EditOrigin::User);
    assert!(ev_a[0].is_active);
    assert_eq!(ev_a[0].viewport_blocks, 0..1);

    // Applying a DerivedLayout writeback must NOT broadcast (no layout feedback loop).
    let snap = shared.snapshot();
    let entries = vec![MeasuredHeightEntry {
        block_idx: 0,
        generation: snap.block(0).generation,
        height_px: 33.5,
    }];
    let (cand, _) = snap.tree().with_batch_heights(&entries).unwrap();
    let out = shared.apply_writeback(TreeWriteback::heights(7, &snap, Some(cand), entries));
    assert!(out.changed && out.swapped_root);
    assert!(
        sub_a.take().is_empty(),
        "DerivedLayout writeback must not trigger subscriber broadcasts"
    );

    // Applying a DerivedBibliography writeback MUST broadcast with EditOrigin::DerivedBibliography.
    let snap2 = shared.snapshot();
    let specs = vec![BibliographyEntrySpec {
        cite_key: "k1".into(),
        formatted_markdown: "Author 2025.".into(),
    }];
    let wb_bib = build_bibliography_writeback(7, &snap2, "Works Cited", &specs).unwrap();
    let out_bib = shared.apply_writeback(wb_bib);
    assert!(out_bib.changed);
    let bib_events = sub_a.take();
    assert_eq!(bib_events.len(), 1);
    assert_eq!(bib_events[0].origin, EditOrigin::DerivedBibliography);
    assert_eq!(bib_events[0].snapshot.bibliography_entry_count(), 1);

    // Unused TreePatch import sanity check.
    let _patch_check = TreePatch::SetHeights {
        entries: Vec::new(),
    };
}

#[test]
fn hub_writeback_queue_bounds_active_tracking_and_doc_id_accessors() {
    let hub = DocumentIndexHub::new();
    assert_eq!(hub.active_doc_id(), 0);
    assert!(hub.latest_active_snapshot().is_none());
    assert!(!hub.has_pending_writebacks());

    let shared = SharedDocument::new(
        42,
        DocumentBuffer::from_markdown("Alpha.\n\nBeta."),
        Arc::clone(&hub),
    );
    assert_eq!(shared.doc_id(), 42);
    assert_eq!(shared.try_read(DocumentBuffer::block_count), Some(2));

    hub.activate_document(42, shared.snapshot(), 0..2);
    assert_eq!(hub.active_doc_id(), 42);
    let (active_id, active_snap) = hub
        .latest_active_snapshot()
        .expect("latest active snapshot must populate on activate_document");
    assert_eq!(active_id, 42);
    assert_eq!(active_snap.block_count(), 2);

    // Enqueue 3 writebacks and verify has_pending_writebacks + exact max_count drain boundary.
    let snap = shared.snapshot();
    let tx = hub.writeback_sender();
    for _ in 0..3 {
        tx.send(TreeWriteback::heights(42, &snap, None, Vec::new()))
            .expect("send writeback");
    }
    assert!(hub.has_pending_writebacks());

    let drained_two = hub.drain_writebacks(2);
    assert_eq!(
        drained_two.len(),
        2,
        "drain_writebacks must respect max_count cap"
    );
    assert!(hub.has_pending_writebacks());

    let drained_rest = hub.drain_writebacks(2);
    assert_eq!(drained_rest.len(), 1);
    assert!(!hub.has_pending_writebacks());
    assert!(hub.drain_writebacks(0).is_empty());
}

#[test]
fn batch_heights_handles_exact_leaf_boundaries_estimated_equality_and_invalid_inputs() {
    let doc = make_multi_leaf_doc(200);
    let snap = doc.snapshot();
    let tree = snap.tree();

    // Update EVERY block 0..200 in one batch (guaranteed to hit every internal child_base /
    // child_end boundary!) plus boundary-invalid entries: block_idx == total_len and negative px.
    let mut entries: Vec<MeasuredHeightEntry> = (0..200)
        .map(|i| MeasuredHeightEntry {
            block_idx: i,
            generation: doc.block(i).generation,
            // Give block 0 its EXACT existing estimated height so height_entry_changes_block must
            // still transition Estimated -> Measured even when |old - new| < 0.01!
            height_px: if i == 0 {
                doc.block(0).height()
            } else {
                32.0 + (i % 17) as f32
            },
        })
        .collect();
    // Out-of-bounds at exact total_len with positive height, and negative height on valid block.
    entries.push(MeasuredHeightEntry {
        block_idx: 200,
        generation: 0,
        height_px: 50.0,
    });
    entries.push(MeasuredHeightEntry {
        block_idx: 1,
        generation: doc.block(1).generation,
        height_px: -5.0,
    });

    let (updated, applied) = tree
        .with_batch_heights(&entries)
        .expect("all 200 blocks should apply");
    assert_eq!(applied, 200);
    updated.check_invariants();
    assert_eq!(updated.unmeasured_count(), 0);
    assert!(
        updated.get(0).unwrap().height_state.is_measured(),
        "unmeasured block with exact estimated height must still become Measured"
    );
    assert!(
        updated.get(1).unwrap().height() > 0.0,
        "negative height entry must be rejected by normalize_height_entries"
    );

    // Also verify single-leaf out-of-bounds entry at exact total_len is filtered cleanly.
    let small_doc = make_multi_leaf_doc(3);
    let small_tree = small_doc.snapshot().tree().clone();
    let oob_only = vec![MeasuredHeightEntry {
        block_idx: 3,
        generation: 0,
        height_px: 40.0,
    }];
    assert!(small_tree.with_batch_heights(&oob_only).is_none());

    // Sweep prefix lengths 1..=40 so last_target lands on the exact child_base of leaf 1.
    for last in 1..=40 {
        let single_last = vec![MeasuredHeightEntry {
            block_idx: last,
            generation: doc.block(last).generation,
            height_px: 88.0,
        }];
        let (updated_k, applied_k) = tree
            .with_batch_heights(&single_last)
            .expect("single target at every boundary must apply");
        assert_eq!(applied_k, 1);
        assert!((updated_k.get(last).unwrap().height() - 88.0).abs() < 0.001);
    }
}

#[test]
fn rebase_heights_preserves_prefix_blocks_and_shifts_pure_insertion_at_exact_start() {
    let mut doc = make_multi_leaf_doc(20);
    let snap = doc.snapshot();

    let batch = vec![
        MeasuredHeightEntry {
            block_idx: 2,
            generation: snap.block(2).generation,
            height_px: 44.0,
        },
        MeasuredHeightEntry {
            block_idx: 5,
            generation: snap.block(5).generation,
            height_px: 71.0,
        },
        MeasuredHeightEntry {
            block_idx: 10,
            generation: snap.block(10).generation,
            height_px: 93.0,
        },
    ];
    let (cand, _) = snap.tree().with_batch_heights(&batch).unwrap();

    // Pure insertion at block 5 (old_len == 0, start_block == 5):
    // - block 2 (< 5) must keep index 2
    // - old block 5 (== start_block, == old_end) must shift to index 6!
    // - old block 10 (> 5) must shift to index 11!
    doc.insert_block(
        5,
        folio_core::BlockData::Text {
            text: "Inserted before block 5.".into(),
        },
        DocPos::new(5, 0),
    );

    let out = doc.apply_tree_writeback(TreeWriteback::heights(1, &snap, Some(cand), batch));
    assert!(out.changed && !out.swapped_root);
    assert!((doc.block(2).height() - 44.0).abs() < 0.001);
    assert!(!doc.block(5).height_state.is_measured());
    assert!((doc.block(6).height() - 71.0).abs() < 0.001);
    assert!((doc.block(11).height() - 93.0).abs() < 0.001);
}

#[test]
fn bibliography_writeback_tracks_exact_delta_on_replace_and_empty_document_fallback() {
    // 1. Replace an existing 1-entry bibliography (heading + 1 entry = 2 blocks) with 2 entries (3 blocks)
    //    and verify exact candidate_delta and composed_delta_since after O(1) swap.
    let mut doc = DocumentBuffer::from_markdown("Body citing [@a] and [@b].");
    let spec_a = BibliographyEntrySpec {
        cite_key: "a".into(),
        formatted_markdown: "Author A. 2020.".into(),
    };
    let spec_b = BibliographyEntrySpec {
        cite_key: "b".into(),
        formatted_markdown: "Author B. 2021.".into(),
    };
    let wb1 = build_bibliography_writeback(
        1,
        &doc.snapshot(),
        "Works Cited",
        std::slice::from_ref(&spec_a),
    )
    .expect("initial bibliography writeback");
    assert_eq!(wb1.candidate_delta.unwrap().old_len, 0);
    assert_eq!(wb1.candidate_delta.unwrap().new_len, 2);
    let _ = doc.apply_tree_writeback(wb1);
    assert_eq!(doc.block_count(), 3);

    let heading_id_before = doc.block(1).id;
    let snap_mid = doc.snapshot();
    let wb2 = build_bibliography_writeback(1, &snap_mid, "Works Cited", &[spec_a, spec_b])
        .expect("replace bibliography writeback");
    let delta2 = wb2.candidate_delta.expect("contiguous splice delta");
    assert_eq!(delta2.start_block, 2);
    assert_eq!(delta2.old_len, 1);
    assert_eq!(delta2.new_len, 2);
    let out2 = doc.apply_tree_writeback(wb2);
    assert!(out2.changed && out2.swapped_root);
    assert_eq!(doc.block_count(), 4);
    assert_eq!(
        doc.block(1).id,
        heading_id_before,
        "updating bibliography entries with unchanged heading title must preserve heading BlockId"
    );

    // 2. Removing the bibliography when the document contains ONLY bibliography blocks must
    //    insert one fresh empty Text block with a distinct non-colliding Block::id and advance next_id!
    let mut bib_only = DocumentBuffer::from_blocks(vec![
        BlockData::Heading {
            level: 2,
            text: "Works Cited".into(),
        },
        BlockData::BibliographyEntry {
            cite_key: "solo".into(),
            text: "Solo 2022.".into(),
        },
    ]);
    assert_eq!(bib_only.block_count(), 2);

    let snap_only = bib_only.snapshot();
    let prev_next_id = snap_only.next_id();
    let wb_clear = build_bibliography_writeback(2, &snap_only, "Works Cited", &[])
        .expect("clearing bibliography from bib-only doc must produce writeback");
    assert_eq!(wb_clear.candidate_next_id, prev_next_id + 1);
    let delta_clear = wb_clear.candidate_delta.expect("clear delta");
    assert_eq!(delta_clear.start_block, 0);
    assert_eq!(delta_clear.old_len, 2);
    assert_eq!(delta_clear.new_len, 1);
    let out_clear = bib_only.apply_tree_writeback(wb_clear);
    assert!(out_clear.changed && out_clear.swapped_root);
    assert_eq!(bib_only.block_count(), 1);
    assert_eq!(bib_only.block(0).id, prev_next_id);
    bib_only.check_invariants();
}

#[test]
fn extract_citations_scans_in_parallel_without_per_block_citation_storage() {
    let md = (0..120)
        .map(|i| {
            if i % 15 == 0 {
                format!("Block {i} cites [@ref{i}].")
            } else {
                format!("Block {i} has ordinary prose.")
            }
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    let doc = DocumentBuffer::from_markdown(&md);
    let snap = doc.snapshot();
    let from_doc = extract_document_citations(&doc);
    let from_snap = extract_snapshot_citations(&snap);
    assert_eq!(from_doc.len(), 8);
    assert_eq!(from_doc, from_snap);
    assert_eq!(from_doc[0].block_idx, 0);
    assert_eq!(from_doc[1].block_idx, 15);
    assert_eq!(from_doc[7].block_idx, 105);
}

#[test]
fn writeback_sender_invokes_on_writeback_after_enqueue_and_stays_silent_when_unset() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    let hub = DocumentIndexHub::new();
    let doc = DocumentBuffer::from_markdown("Alpha.");
    let snap = doc.snapshot();
    let tx_before = hub.writeback_sender();
    let tx_clone = tx_before.clone();

    // No callback registered yet: send must succeed silently and queue the writeback.
    tx_before
        .send(TreeWriteback::heights(1, &snap, None, Vec::new()))
        .expect("send without callback");
    assert_eq!(hub.drain_writebacks(4).len(), 1);
    assert!(!hub.has_pending_writebacks());

    // Register callback after writeback_sender() was already cloned; both handles must notify.
    let call_count = Arc::new(AtomicUsize::new(0));
    let seen_queued = Arc::new(AtomicBool::new(false));
    let count_cb = Arc::clone(&call_count);
    let queued_cb = Arc::clone(&seen_queued);
    let hub_cb = Arc::clone(&hub);
    hub.set_on_writeback(Arc::new(move || {
        if hub_cb.has_pending_writebacks() {
            queued_cb.store(true, Ordering::Release);
        }
        count_cb.fetch_add(1, Ordering::AcqRel);
    }));

    tx_before
        .send(TreeWriteback::heights(1, &snap, None, Vec::new()))
        .expect("send via original sender");
    tx_clone
        .send(TreeWriteback::heights(1, &snap, None, Vec::new()))
        .expect("send via cloned sender");

    assert_eq!(call_count.load(Ordering::Acquire), 2);
    assert!(
        seen_queued.load(Ordering::Acquire),
        "on_writeback must fire after the writeback is enqueued"
    );
    assert_eq!(hub.drain_writebacks(4).len(), 2);
}

#[test]
fn bibliography_fast_path_writeback_emits_block_removed_for_replaced_or_cleared_heading() {
    let hub = DocumentIndexHub::new();
    let sub = RecordingSubscriber::new();
    hub.register(Arc::clone(&sub) as Arc<dyn DocIndexSubscriber>);

    let shared = SharedDocument::new(
        1,
        DocumentBuffer::from_markdown("Body citing [@a]."),
        Arc::clone(&hub),
    );
    let spec_a = BibliographyEntrySpec {
        cite_key: "a".into(),
        formatted_markdown: "Author A. 2020.".into(),
    };
    let wb_init = build_bibliography_writeback(
        1,
        &shared.snapshot(),
        "Works Cited",
        std::slice::from_ref(&spec_a),
    )
    .expect("initial bibliography writeback");
    let out_init = shared.apply_writeback(wb_init);
    assert!(out_init.changed && out_init.swapped_root);
    let heading_id = shared.read(|d| d.block(1).id);
    let _ = sub.take();

    // Changing the heading title replaces the heading via fast-path root swap and must emit
    // BlockContentChange::BlockRemoved for the old heading so SearchIgnoreStore prunes ignores.
    let wb_retitle = build_bibliography_writeback(
        1,
        &shared.snapshot(),
        "Bibliography",
        std::slice::from_ref(&spec_a),
    )
    .expect("retitle bibliography writeback");
    let out_retitle = shared.apply_writeback(wb_retitle);
    assert!(out_retitle.changed && out_retitle.swapped_root);
    let events = sub.take();
    assert_eq!(events.len(), 1);
    assert!(
        events[0]
            .content_changes
            .contains(&BlockContentChange::BlockRemoved {
                block_id: heading_id,
            }),
        "fast-path bibliography retitle must emit BlockRemoved for old heading id {heading_id}, got {:?}",
        events[0].content_changes
    );

    // Clearing the bibliography must also emit BlockRemoved for the current heading.
    let new_heading_id = shared.read(|d| d.block(1).id);
    assert_ne!(new_heading_id, heading_id);
    let wb_clear =
        build_bibliography_writeback(1, &shared.snapshot(), "Bibliography", &[])
            .expect("clear bibliography writeback");
    let out_clear = shared.apply_writeback(wb_clear);
    assert!(out_clear.changed && out_clear.swapped_root);
    let clear_events = sub.take();
    assert_eq!(clear_events.len(), 1);
    assert!(
        clear_events[0]
            .content_changes
            .contains(&BlockContentChange::BlockRemoved {
                block_id: new_heading_id,
            }),
        "fast-path bibliography clear must emit BlockRemoved for removed heading id {new_heading_id}, got {:?}",
        clear_events[0].content_changes
    );
}

#[test]
fn regression_build_bibliography_writeback_fast_path_canonicalizes_and_rebases_undo() {
    // 1. Fast-path TreeWriteback must canonicalize multiline heading/entry text and directive keys.
    let mut doc = DocumentBuffer::from_markdown("Body citing [@k1].");
    let snap = doc.snapshot();
    let wb = build_bibliography_writeback(
        1,
        &snap,
        "Works\nCited",
        &[BibliographyEntrySpec {
            cite_key: " k1 --> ".into(),
            formatted_markdown: "Line 1\nLine 2".into(),
        }],
    )
    .expect("bibliography writeback");
    let out = doc.apply_tree_writeback(wb);
    assert!(out.changed && out.swapped_root);
    doc.check_invariants();
    assert_eq!(doc.block(1).data.editable_text(), "Works Cited");
    assert_eq!(doc.block(2).data.editable_text(), "Line 1 Line 2");

    // 2. Fast-path TreeWriteback removing a mid-document bibliography must rebase undo_log indices.
    let mut doc2 = DocumentBuffer::from_blocks(vec![
        folio_core::BlockData::text("See [@a]."),
        folio_core::BlockData::heading(2, "References"),
        folio_core::BlockData::BibliographyEntry {
            cite_key: "a".into(),
            text: "Author A. 2020.".into(),
        },
        folio_core::BlockData::text("Trailing note."),
    ]);
    doc2.replace_range(
        DocPos::new(3, 0)..DocPos::new(3, 8),
        "Updated",
        DocPos::new(3, 0),
    );
    let snap2 = doc2.snapshot();
    let wb2 = build_bibliography_writeback(2, &snap2, "References", &[])
        .expect("clear mid-doc bibliography");
    let out2 = doc2.apply_tree_writeback(wb2);
    assert!(out2.changed && out2.swapped_root);
    assert_eq!(doc2.block_count(), 2);
    assert_eq!(doc2.block(1).data, folio_core::BlockData::text("Updated note."));
    assert!(doc2.undo().is_some());
    doc2.check_invariants();
    assert_eq!(doc2.block(1).data, folio_core::BlockData::text("Trailing note."));
}

#[test]
fn regression_stale_bibliography_writeback_rebase_cannot_overwrite_newer_bibliography() {
    let mut doc = DocumentBuffer::from_markdown("Body citing [@a].");
    let snap_v1 = doc.snapshot();
    let spec_a = BibliographyEntrySpec {
        cite_key: "a".into(),
        formatted_markdown: "Author A. 2020.".into(),
    };
    let spec_b = BibliographyEntrySpec {
        cite_key: "b".into(),
        formatted_markdown: "Author B. 2021.".into(),
    };

    // Queued stale writeback built from v1 (only [A]).
    let wb_stale_v1 = build_bibliography_writeback(
        1,
        &snap_v1,
        "Works Cited",
        std::slice::from_ref(&spec_a),
    )
    .expect("stale v1 bibliography writeback");

    // User inserts [@b] (v2), and a newer writeback (e.g. flush_sync) commits [A, B] -> v3.
    doc.insert_text(DocPos::new(0, doc.block_text_len(0)), " Also [@b].");
    let snap_v2 = doc.snapshot();
    let wb_newer_v2 = build_bibliography_writeback(
        1,
        &snap_v2,
        "Works Cited",
        &[spec_a.clone(), spec_b.clone()],
    )
    .expect("newer v2 bibliography writeback");
    let out_new = doc.apply_tree_writeback(wb_newer_v2);
    assert!(out_new.changed && out_new.swapped_root);
    let version_after_new = doc.version();
    assert_eq!(doc.bibliography_entry_count(), 2);

    // Late arrival of wb_stale_v1 (base_version = 1 < 2) must be rejected without clobbering [A, B].
    let out_stale = doc.apply_tree_writeback(wb_stale_v1);
    assert!(
        !out_stale.changed,
        "stale bibliography writeback must not overwrite newer committed bibliography"
    );
    assert_eq!(doc.version(), version_after_new);
    assert_eq!(doc.bibliography_entry_count(), 2);
    doc.check_invariants();

    // Same-version stale overwrite (e.g. style change + flush_sync at same base_version):
    // a second writeback anchored to an already-reconciled base_version must also be rejected.
    let mut doc_same_ver = DocumentBuffer::from_markdown("Body citing [@a].");
    let snap_same = doc_same_ver.snapshot();
    let wb_apa = build_bibliography_writeback(
        2,
        &snap_same,
        "Works Cited",
        std::slice::from_ref(&spec_a),
    )
    .expect("apa writeback");
    let wb_chicago = build_bibliography_writeback(
        2,
        &snap_same,
        "Bibliography",
        &[BibliographyEntrySpec {
            cite_key: "a".into(),
            formatted_markdown: "Author A (Chicago).".into(),
        }],
    )
    .expect("chicago writeback");
    assert!(doc_same_ver.apply_tree_writeback(wb_chicago).changed);
    let ver_after_chicago = doc_same_ver.version();
    let out_old_apa = doc_same_ver.apply_tree_writeback(wb_apa);
    assert!(
        !out_old_apa.changed,
        "queued stale writeback at same base_version must not clobber already-committed bibliography"
    );
    assert_eq!(doc_same_ver.version(), ver_after_chicago);
    assert_eq!(doc_same_ver.block(1).data.editable_text(), "Bibliography");
    doc_same_ver.check_invariants();
}

#[test]
fn regression_conc11_bibliography_writebacks_drain_ahead_of_heights() {
    let hub = DocumentIndexHub::new();
    let doc = DocumentBuffer::from_markdown("Body citing [@a].");
    let snap = doc.snapshot();
    let tx = hub.writeback_sender();

    // Enqueue 20 height writebacks ahead of a bibliography writeback.
    for _ in 0..20 {
        tx.send(TreeWriteback::heights(1, &snap, None, Vec::new()))
            .expect("send height writeback");
    }
    let spec_a = BibliographyEntrySpec {
        cite_key: "a".into(),
        formatted_markdown: "Author A. 2020.".into(),
    };
    let wb_bib = build_bibliography_writeback(1, &snap, "Works Cited", &[spec_a])
        .expect("bibliography writeback");
    tx.send(wb_bib).expect("send bibliography writeback");

    let first_batch = hub.drain_writebacks(4);
    assert_eq!(first_batch.len(), 4);
    assert_eq!(
        first_batch[0].origin(),
        EditOrigin::DerivedBibliography,
        "DerivedBibliography writebacks must drain ahead of queued height batches"
    );
}

#[test]
fn regression_conc13_out_of_order_publish_never_regresses_latest_active_snapshot() {
    let hub = DocumentIndexHub::new();
    let mut doc = DocumentBuffer::from_markdown("Initial.");
    let snap_v1 = doc.snapshot();
    hub.activate_document(1, snap_v1, 0..1);

    doc.insert_text(DocPos::new(0, 0), "A ");
    let snap_v2 = doc.snapshot();
    doc.insert_text(DocPos::new(0, 0), "B ");
    let snap_v3 = doc.snapshot();
    assert!(snap_v3.version > snap_v2.version);

    hub.publish(1, snap_v3.clone(), EditOrigin::User);
    hub.publish(1, snap_v2, EditOrigin::User);

    let (_, latest) = hub
        .latest_active_snapshot()
        .expect("latest active snapshot");
    assert_eq!(
        latest.version, snap_v3.version,
        "out-of-order publish must not regress latest_active_snapshot to an older version"
    );
}

#[test]
fn regression_conc15_register_in_subscriber_callback_does_not_deadlock() {
    use std::sync::mpsc;
    use std::time::Duration;

    struct ReentrantSubscriber {
        hub: Arc<DocumentIndexHub>,
        registered: std::sync::atomic::AtomicBool,
    }
    impl DocIndexSubscriber for ReentrantSubscriber {
        fn on_document_event(&self, _event: &DocumentEvent) {
            if !self
                .registered
                .swap(true, std::sync::atomic::Ordering::AcqRel)
            {
                self.hub.register(RecordingSubscriber::new());
            }
        }
    }

    let hub = DocumentIndexHub::new();
    hub.register(Arc::new(ReentrantSubscriber {
        hub: Arc::clone(&hub),
        registered: std::sync::atomic::AtomicBool::new(false),
    }));
    let doc = DocumentBuffer::from_markdown("Hello.");
    let snap = doc.snapshot();
    let (done_tx, done_rx) = mpsc::channel();
    let hub_bg = Arc::clone(&hub);
    std::thread::spawn(move || {
        hub_bg.activate_document(1, snap, 0..1);
        let _ = done_tx.send(());
    });
    assert!(
        done_rx.recv_timeout(Duration::from_secs(1)).is_ok(),
        "registering a subscriber inside on_document_event must not deadlock"
    );
}
