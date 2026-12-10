use folio_core::{
    BibliographyEntrySpec, DocIndexSubscriber, DocPos, DocumentBuffer, DocumentEvent,
    DocumentIndexHub, EditOrigin, MeasuredHeightEntry, SharedDocument, TreePatch, TreeWriteback,
    build_bibliography_writeback, extract_document_citations, extract_snapshot_citations,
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

    let shared = SharedDocument::new(7, DocumentBuffer::from_markdown("Hello world."), Arc::clone(&hub));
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
