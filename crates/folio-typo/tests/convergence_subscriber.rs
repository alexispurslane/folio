use folio_core::{
    DocIndexSubscriber, DocPos, DocumentBuffer, DocumentIndexHub, EditOrigin, SharedDocument,
};
use folio_typo::{FontLibrary, HeightConvergenceWorker, SharedBlockCache, TypographyConfig};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn wait_idle(worker: &HeightConvergenceWorker) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while worker.has_pending_work() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        !worker.has_pending_work(),
        "height convergence worker did not settle"
    );
}

#[test]
fn height_worker_subscribes_to_hub_and_emits_chained_o1_persistent_tree_writebacks() {
    let hub = DocumentIndexHub::new();
    let cache: Arc<SharedBlockCache<u64, String>> = Arc::new(SharedBlockCache::new());
    let labels_provider = Arc::new(|_doc_id: u64| (Arc::new(HashMap::new()), 0u64));
    let worker = Arc::new(HeightConvergenceWorker::spawn_subscribed(
        Arc::clone(&cache),
        FontLibrary::load_default(),
        hub.writeback_sender(),
        TypographyConfig::default(),
        labels_provider,
    ));
    hub.register(Arc::clone(&worker) as Arc<dyn DocIndexSubscriber>);

    // 160 blocks guarantees at least 2 chained writeback batches (batch size 128).
    let md = (0..160)
        .map(|i| format!("Paragraph {i} with typographic prose to measure off-screen."))
        .collect::<Vec<_>>()
        .join("\n\n");
    let shared = SharedDocument::new(1, DocumentBuffer::from_markdown(&md), Arc::clone(&hub));
    let v0 = shared.read(DocumentBuffer::version);
    hub.activate_document(1, shared.snapshot(), 0..20);
    wait_idle(&worker);

    let writebacks = hub.drain_writebacks(32);
    assert!(
        writebacks.len() >= 2,
        "expected chained persistent tree batches, got {}",
        writebacks.len()
    );

    // Every chained batch must swap the persistent root in O(1)!
    for wb in writebacks {
        let out = shared.apply_writeback(wb);
        assert!(out.changed);
        assert!(
            out.swapped_root,
            "chained batch must match prior batch's root_pin for O(1) swap"
        );
    }
    assert_eq!(shared.read(DocumentBuffer::version), v0);
    assert_eq!(shared.read(|d| d.summary().unmeasured_count), 0);

    // Editing block 5 marks it unmeasured and triggers an automatic broadcast + writeback.
    shared.edit(EditOrigin::User, |doc| {
        doc.insert_text(DocPos::new(5, 0), "Edited ");
    });
    assert_eq!(shared.read(|d| d.summary().unmeasured_count), 1);
    wait_idle(&worker);
    for wb in hub.drain_writebacks(16) {
        let _ = shared.apply_writeback(wb);
    }
    assert_eq!(shared.read(|d| d.summary().unmeasured_count), 0);
}

#[test]
fn regression_height_convergence_concurrent_submits_never_stick_pending_work() {
    let hub = DocumentIndexHub::new();
    let cache: Arc<SharedBlockCache<u64, String>> = Arc::new(SharedBlockCache::new());
    let labels_provider = Arc::new(|_doc_id: u64| (Arc::new(HashMap::new()), 0u64));
    let worker = Arc::new(HeightConvergenceWorker::spawn_subscribed(
        Arc::clone(&cache),
        FontLibrary::load_default(),
        hub.writeback_sender(),
        TypographyConfig::default(),
        labels_provider,
    ));
    hub.register(Arc::clone(&worker) as Arc<dyn DocIndexSubscriber>);

    let doc1 = SharedDocument::new(
        1,
        DocumentBuffer::from_markdown("Doc one paragraph.\n\nSecond paragraph."),
        Arc::clone(&hub),
    );
    let doc2 = SharedDocument::new(
        2,
        DocumentBuffer::from_markdown("Doc two paragraph.\n\nAnother paragraph."),
        Arc::clone(&hub),
    );
    hub.activate_document(1, doc1.snapshot(), 0..2);

    let handles: Vec<_> = (0..4)
        .map(|tid| {
            let worker = Arc::clone(&worker);
            let hub = Arc::clone(&hub);
            let snaps = [doc1.snapshot(), doc2.snapshot()];
            std::thread::spawn(move || {
                for i in 0..40usize {
                    let slot = i % 2;
                    match (tid + i) % 3 {
                        0 => worker.notify_labels_changed((slot + 1) as u64),
                        1 => worker.set_typography(TypographyConfig {
                            font_size_px: 14.0 + (i % 4) as f32,
                            ..TypographyConfig::default()
                        }),
                        _ => hub.activate_document((slot + 1) as u64, snaps[slot].clone(), 0..2),
                    }
                }
            })
        })
        .collect();

    for h in handles {
        h.join().expect("producer thread");
    }
    wait_idle(&worker);
    let _ = hub.drain_writebacks(256);
}

#[test]
fn regression_height_convergence_preserves_all_blocks_scope_across_midflight_preemption() {
    let hub = DocumentIndexHub::new();
    let cache: Arc<SharedBlockCache<u64, String>> = Arc::new(SharedBlockCache::new());
    let labels_provider = Arc::new(|_doc_id: u64| (Arc::new(HashMap::new()), 0u64));
    let small_typo = TypographyConfig {
        font_size_px: 14.0,
        ..TypographyConfig::default()
    };
    let large_typo = TypographyConfig {
        font_size_px: 28.0,
        ..TypographyConfig::default()
    };
    let worker = Arc::new(HeightConvergenceWorker::spawn_subscribed(
        Arc::clone(&cache),
        FontLibrary::load_default(),
        hub.writeback_sender(),
        small_typo,
        labels_provider,
    ));
    hub.register(Arc::clone(&worker) as Arc<dyn DocIndexSubscriber>);

    // 450 multi-line blocks span 4 batches so AllBlocks runs long enough for mid-flight preemption.
    let md = (0..450)
        .map(|i| {
            format!(
                "Paragraph {i} contains enough prose to wrap across multiple lines when font size doubles from fourteen to twenty eight pixels."
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    let shared = SharedDocument::new(1, DocumentBuffer::from_markdown(&md), Arc::clone(&hub));
    hub.activate_document(1, shared.snapshot(), 0..10);
    wait_idle(&worker);
    for wb in hub.drain_writebacks(64) {
        let _ = shared.apply_writeback(wb);
    }
    assert_eq!(shared.read(|d| d.summary().unmeasured_count), 0);
    let tail_h_14 = shared.read(|d| d.block(449).height());

    // Trigger AllBlocks via typography change, then preempt mid-flight with OnlyUnmeasured edits.
    worker.set_typography(large_typo);
    for step in 0..8 {
        std::thread::sleep(Duration::from_millis(2));
        shared.edit(EditOrigin::User, |doc| {
            doc.insert_text(DocPos::new(0, 0), if step % 2 == 0 { "A" } else { "B" });
        });
    }
    wait_idle(&worker);
    for wb in hub.drain_writebacks(256) {
        let _ = shared.apply_writeback(wb);
    }

    let tail_h_28 = shared.read(|d| d.block(449).height());
    assert!(
        tail_h_28 > tail_h_14 * 1.4,
        "preempted AllBlocks sweep must finish re-measuring tail block 449 at 28px (14px={tail_h_14}, got {tail_h_28})"
    );
}

#[test]
fn regression_height_convergence_stale_typography_never_overwrites_newer_heights() {
    use folio_core::{MeasuredHeightEntry, TreeWriteback};

    let hub = DocumentIndexHub::new();
    let cache: Arc<SharedBlockCache<u64, String>> = Arc::new(SharedBlockCache::new());
    let labels_provider = Arc::new(|_doc_id: u64| (Arc::new(HashMap::new()), 0u64));
    let small_typo = TypographyConfig {
        font_size_px: 14.0,
        ..TypographyConfig::default()
    };
    let large_typo = TypographyConfig {
        font_size_px: 28.0,
        ..TypographyConfig::default()
    };
    let worker = Arc::new(HeightConvergenceWorker::spawn_subscribed(
        Arc::clone(&cache),
        FontLibrary::load_default(),
        hub.writeback_sender(),
        small_typo,
        labels_provider,
    ));
    hub.register(Arc::clone(&worker) as Arc<dyn DocIndexSubscriber>);

    let md = (0..450)
        .map(|i| {
            format!(
                "Paragraph {i} contains multi-line text to measure under small and large typography settings."
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    let shared = SharedDocument::new(2, DocumentBuffer::from_markdown(&md), Arc::clone(&hub));
    hub.activate_document(2, shared.snapshot(), 0..10);

    // Let the 14px worker run briefly, then switch to 28px and immediately enqueue a 28px UI draw
    // writeback for block 0 (higher height marker) after set_typography returns.
    std::thread::sleep(Duration::from_millis(2));
    worker.set_typography(large_typo);
    let snap = shared.snapshot();
    let ui_wb = TreeWriteback::heights(
        2,
        &snap,
        None,
        vec![MeasuredHeightEntry {
            block_idx: 0,
            generation: snap.block(0).generation,
            height_px: 500.0,
        }],
    );
    hub.writeback_sender()
        .send(ui_wb)
        .expect("send UI draw writeback");
    wait_idle(&worker);

    // Drain every writeback in FIFO order: any pre-switch 14px batch must precede `ui_wb`,
    // and no post-switch 14px batch may ever be emitted after `ui_wb`.
    let mut saw_ui_wb = false;
    for wb in hub.drain_writebacks(256) {
        let is_marker = matches!(
            &wb.patch,
            folio_core::TreePatch::SetHeights { entries }
                if entries.len() == 1 && (entries[0].height_px - 500.0).abs() < 0.01
        );
        let _ = shared.apply_writeback(wb);
        if is_marker {
            saw_ui_wb = true;
        } else if saw_ui_wb {
            let h0 = shared.read(|d| d.block(0).height());
            assert!(
                h0 > 70.0,
                "post-switch writeback must not overwrite block 0 back to 14px height (got {h0})"
            );
        }
    }
    assert!(saw_ui_wb);
}
