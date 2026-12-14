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
