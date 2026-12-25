use arc_swap::ArcSwap;
use folio_cite::{
    BibliographyPlacement, BookmarkCitation, CitationDocConfig, CitationKind, CitationSearchIndex,
    CitationStyle, CitationWorker, CitationWorkerHooks, SharedCitationCache, SourceKind,
};
use folio_core::{
    DocIndexSubscriber, DocPos, DocumentBuffer, DocumentIndexHub, EditOrigin, SharedDocument,
};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn sample_citation(key: &str, author: &str, title: &str) -> BookmarkCitation {
    BookmarkCitation {
        id: 1,
        cite_key: key.to_owned(),
        title: title.to_owned(),
        url: format!("https://example.org/{key}"),
        folder: "Research".to_owned(),
        firefox_tags: Vec::new(),
        authors: vec![author.to_owned()],
        date: Some("2020".to_owned()),
        publisher: Some("Press".to_owned()),
        doi: None,
        entry_type: CitationKind::Book,
        container_title: None,
        volume: None,
        issue: None,
        pages: None,
        accessed_at: "2026-01-01".to_owned(),
        enriched: true,
        used_in_docs: Vec::new(),
        is_bookmark: true,
        visit_count: 1,
        last_visit_secs: 0,
        frecency: 100,
        source: SourceKind::Bookmark,
    }
}

fn wait_idle(worker: &CitationWorker) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while worker.has_pending_work() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!worker.has_pending_work(), "citation worker did not settle");
}

#[test]
fn citation_worker_formats_broadcast_edits_emits_writeback_and_stops_at_fixed_point() {
    let hub = DocumentIndexHub::new();
    let index = Arc::new(ArcSwap::from_pointee(CitationSearchIndex::build(vec![
        sample_citation("smith2020", "Alice Smith", "Book One"),
    ])));
    let cache = Arc::new(SharedCitationCache::new());
    let authors_seen: Arc<Mutex<Vec<HashSet<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let authors_cb = Arc::clone(&authors_seen);

    let worker = Arc::new(CitationWorker::spawn(
        Arc::clone(&cache),
        Arc::clone(&index),
        hub.writeback_sender(),
        CitationDocConfig {
            style: CitationStyle::Mla,
            placement: BibliographyPlacement::Bibliography,
        },
        CitationWorkerHooks {
            on_cited_authors: Some(Arc::new(move |_doc_id, set| {
                authors_cb.lock().unwrap().push((*set).clone());
            })),
            ..CitationWorkerHooks::default()
        },
    ));
    hub.register(Arc::clone(&worker) as Arc<dyn DocIndexSubscriber>);

    let shared = SharedDocument::new(
        1,
        DocumentBuffer::from_markdown("Intro paragraph."),
        Arc::clone(&hub),
    );
    hub.activate_document(1, shared.snapshot(), 0..1);
    wait_idle(&worker);
    assert!(cache.doc_output(1).occurrences.is_empty());
    assert!(hub.drain_writebacks(16).is_empty());

    let epoch_before_add = cache.labels_epoch();
    // Add a citation via SharedDocument::edit -> automatic broadcast!
    shared.edit(EditOrigin::User, |doc| {
        doc.insert_text(DocPos::new(0, 16), " See [@smith2020].");
    });
    wait_idle(&worker);
    assert!(
        cache.labels_epoch() > epoch_before_add,
        "adding a new citation via user edit must bump labels_epoch"
    );

    let out = cache.doc_output(1);
    assert_eq!(out.occurrences.len(), 1);
    assert!(!out.inline_labels.is_empty());
    assert!(out.cited_authors.contains("smith"));
    assert!(
        authors_seen
            .lock()
            .unwrap()
            .iter()
            .any(|s| s.contains("smith"))
    );

    let snap = shared.snapshot();
    assert!(cache.block_has_citations(snap.block(0).generation, 1, snap.version, || false,));

    // Apply emitted persistent bibliography writeback -> O(1) root swap!
    let writebacks = hub.drain_writebacks(16);
    assert_eq!(writebacks.len(), 1);
    let wb_out = shared.apply_writeback(writebacks.into_iter().next().unwrap());
    assert!(wb_out.changed);
    assert!(wb_out.swapped_root);
    assert_eq!(shared.read(|d| d.bibliography_entry_count()), 1);

    // Wait for the DerivedBibliography bounce-back to settle: MUST NOT emit another writeback!
    wait_idle(&worker);
    assert!(
        hub.drain_writebacks(16).is_empty(),
        "DerivedBibliography bounce must reach a zero-work fixed point"
    );
}

#[test]
fn citation_worker_patches_incrementally_and_skips_reformat_on_prose_edit() {
    let hub = DocumentIndexHub::new();
    let index = Arc::new(ArcSwap::from_pointee(CitationSearchIndex::build(vec![
        sample_citation("smith2020", "Alice Smith", "Book One"),
    ])));
    let cache = Arc::new(SharedCitationCache::new());
    let usages_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let usages_cb = Arc::clone(&usages_calls);
    let worker = Arc::new(CitationWorker::spawn(
        Arc::clone(&cache),
        Arc::clone(&index),
        hub.writeback_sender(),
        CitationDocConfig {
            style: CitationStyle::Mla,
            placement: BibliographyPlacement::Bibliography,
        },
        CitationWorkerHooks {
            on_usages_changed: Some(Arc::new(move |_doc_id, _keys| {
                usages_cb.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            })),
            ..CitationWorkerHooks::default()
        },
    ));
    hub.register(Arc::clone(&worker) as Arc<dyn DocIndexSubscriber>);

    let shared = SharedDocument::new(
        2,
        DocumentBuffer::from_markdown("Cited [@smith2020].\n\nPlain second block."),
        Arc::clone(&hub),
    );
    hub.activate_document(2, shared.snapshot(), 0..2);
    wait_idle(&worker);
    for wb in hub.drain_writebacks(16) {
        let _ = shared.apply_writeback(wb);
    }
    wait_idle(&worker);

    let scans_before = cache.full_scan_count();
    let patches_before = cache.incremental_patch_count();
    let epoch_before = cache.labels_epoch();
    let usages_before = usages_calls.load(std::sync::atomic::Ordering::Relaxed);

    // Edit plain prose in block 1 (no citation change).
    shared.edit(EditOrigin::User, |doc| {
        doc.insert_text(DocPos::new(1, 5), " edited");
    });
    wait_idle(&worker);

    assert_eq!(cache.full_scan_count(), scans_before);
    assert!(cache.incremental_patch_count() > patches_before);
    assert_eq!(
        cache.labels_epoch(),
        epoch_before,
        "prose-only edit must not bump labels_epoch or rerun Hayagriva"
    );
    assert_eq!(
        usages_calls.load(std::sync::atomic::Ordering::Relaxed),
        usages_before,
        "prose-only edit must skip reformat_tracked completely"
    );
    assert!(hub.drain_writebacks(16).is_empty());

    // Changing style reformats using the already-held snapshot and emits a bibliography update.
    worker.set_doc_config(
        2,
        CitationDocConfig {
            style: CitationStyle::ChicagoNotes,
            placement: BibliographyPlacement::Footnote,
        },
    );
    wait_idle(&worker);
    assert!(cache.labels_epoch() > epoch_before);
    assert_eq!(hub.drain_writebacks(16).len(), 1);
}

#[test]
fn citation_worker_flush_sync_reconciles_immediately_before_save() {
    let hub = DocumentIndexHub::new();
    let index = Arc::new(ArcSwap::from_pointee(CitationSearchIndex::build(vec![
        sample_citation("knuth1984", "Donald Knuth", "The TeXbook"),
    ])));
    let cache = Arc::new(SharedCitationCache::new());
    let worker = Arc::new(CitationWorker::spawn(
        Arc::clone(&cache),
        Arc::clone(&index),
        hub.writeback_sender(),
        CitationDocConfig {
            style: CitationStyle::Mla,
            placement: BibliographyPlacement::Bibliography,
        },
        CitationWorkerHooks::default(),
    ));

    let shared = SharedDocument::new(
        3,
        DocumentBuffer::from_markdown("See [@knuth1984]."),
        Arc::clone(&hub),
    );
    let out = worker.flush_sync(
        3,
        &shared,
        CitationDocConfig {
            style: CitationStyle::Mla,
            placement: BibliographyPlacement::Bibliography,
        },
    );
    assert_eq!(out.occurrences.len(), 1);
    assert_eq!(out.formatted.entries.len(), 1);
    assert_eq!(shared.read(|d| d.bibliography_entry_count()), 1);

    // Calling flush_sync a second time with identical inline labels must NOT bump labels_epoch.
    let epoch_after_first = cache.labels_epoch();
    let _ = worker.flush_sync(
        3,
        &shared,
        CitationDocConfig {
            style: CitationStyle::Mla,
            placement: BibliographyPlacement::Bibliography,
        },
    );
    assert_eq!(
        cache.labels_epoch(),
        epoch_after_first,
        "idempotent flush_sync must not bump labels_epoch when inline labels did not change"
    );
}

#[test]
fn citation_worker_incremental_patch_shifts_suffix_and_ignores_code_blocks() {
    let hub = DocumentIndexHub::new();
    let index = Arc::new(ArcSwap::from_pointee(CitationSearchIndex::build(vec![
        sample_citation("smith2020", "Alice Smith", "Book One"),
        sample_citation("jones2021", "Bob Jones", "Book Two"),
    ])));
    let cache = Arc::new(SharedCitationCache::new());
    let worker = Arc::new(CitationWorker::spawn(
        Arc::clone(&cache),
        Arc::clone(&index),
        hub.writeback_sender(),
        CitationDocConfig {
            style: CitationStyle::Mla,
            placement: BibliographyPlacement::Bibliography,
        },
        CitationWorkerHooks::default(),
    ));
    hub.register(Arc::clone(&worker) as Arc<dyn DocIndexSubscriber>);

    assert!(Arc::ptr_eq(worker.cache(), &cache));
    assert_eq!(cache.revision(), 0);
    assert_eq!(cache.full_scan_count(), 0);

    // Block 0 has two citations in one block, block 1 is a code block with fake [@fake],
    // block 2 is plain prose, and block 3 cites [@jones2021].
    let doc_md = "Lead [@smith2020] and again [@smith2020].\n\n```\n[@fake]\n```\n\nMiddle plain prose.\n\nTail cites [@jones2021].";
    let doc1 = SharedDocument::new(10, DocumentBuffer::from_markdown(doc_md), Arc::clone(&hub));
    hub.activate_document(10, doc1.snapshot(), 0..4);
    wait_idle(&worker);
    assert!(cache.revision() >= 1);
    assert_eq!(cache.full_scan_count(), 1);
    assert_eq!(
        cache
            .labels_epoch_atomic()
            .load(std::sync::atomic::Ordering::Acquire),
        cache.labels_epoch()
    );
    for wb in hub.drain_writebacks(16) {
        let _ = doc1.apply_writeback(wb);
    }
    wait_idle(&worker);

    let out1 = cache.doc_output(10);
    assert_eq!(out1.occurrences.len(), 3);
    assert_eq!(out1.occurrences[0].block_idx, 0);
    assert_eq!(out1.occurrences[1].block_idx, 0);
    assert_eq!(out1.occurrences[2].block_idx, 3);
    let (gen3, ver1) = doc1.read(|b| (b.block(3).generation, b.version()));
    assert!(
        cache.block_has_citations(gen3, 10, ver1, || false),
        "second cited block after a multi-citation block must be grouped and recorded under its own generation"
    );

    // Split prose block 2 via smart_enter so new_len == 2 (rel = 0 and rel = 1!) and insert a
    // citation into the second split block (rel = 1) -> verifies delta.start_block + rel!
    let scans_before = cache.full_scan_count();
    doc1.edit(EditOrigin::User, |buf| {
        let _ = buf.smart_enter(DocPos::new(2, 6), None);
        let p = DocPos::new(3, buf.block(3).data.editable_len());
        let _ = buf.replace_range(p..p, " citing [@smith2020]", p);
    });
    wait_idle(&worker);
    assert_eq!(cache.full_scan_count(), scans_before);
    let patched = cache.doc_output(10);
    assert_eq!(patched.occurrences.len(), 4);
    assert_eq!(patched.occurrences[0].block_idx, 0);
    assert_eq!(patched.occurrences[1].block_idx, 0);
    assert_eq!(patched.occurrences[2].block_idx, 3);
    assert_eq!(patched.occurrences[3].block_idx, 4);

    // Edit code block 1 with fake citation -> incremental patch still skips code blocks.
    doc1.edit(EditOrigin::User, |buf| {
        let p = DocPos::new(1, buf.block(1).data.editable_len());
        let _ = buf.replace_range(p..p, "\n[@smith2020]", p);
    });
    wait_idle(&worker);
    assert_eq!(cache.doc_output(10).occurrences.len(), 4);

    // Replace [@jones2021] with [@smith2020] (same occurrence count, different key!) -> reformats.
    let _ = hub.drain_writebacks(16);
    doc1.edit(EditOrigin::User, |buf| {
        let text = buf.block_text(4).into_owned();
        let start = text.find("[@jones2021]").expect("jones citation");
        let end = start + "[@jones2021]".len();
        let _ = buf.replace_range(
            DocPos::new(4, start)..DocPos::new(4, end),
            "[@smith2020]",
            DocPos::new(4, start),
        );
    });
    wait_idle(&worker);
    assert_eq!(cache.doc_output(10).formatted.entries.len(), 1);
    for wb in hub.drain_writebacks(16) {
        let _ = doc1.apply_writeback(wb);
    }
    wait_idle(&worker);

    // Deleting a managed bibliography entry via user delete_blocks is a no-op, while deleting the
    // managed bibliography heading triggers re-reconciliation even with unchanged citations.
    let before_count = doc1.read(DocumentBuffer::block_count);
    doc1.edit(EditOrigin::User, |buf| {
        let last = buf.block_count() - 1;
        let _ = buf.delete_blocks(&[last], DocPos::new(0, 0));
    });
    assert_eq!(doc1.read(DocumentBuffer::block_count), before_count);
    doc1.edit(EditOrigin::User, |buf| {
        let heading = buf.block_count() - 2;
        let _ = buf.delete_blocks(&[heading], DocPos::new(0, 0));
    });
    wait_idle(&worker);
    assert!(!hub.drain_writebacks(16).is_empty());
}

#[test]
fn citation_worker_library_update_buffer_swap_and_close_doc_lifecycle() {
    let hub = DocumentIndexHub::new();
    let index = Arc::new(ArcSwap::from_pointee(CitationSearchIndex::build(vec![
        sample_citation("smith2020", "Alice Smith", "Book One"),
    ])));
    let cache = Arc::new(SharedCitationCache::new());
    let labels_events: Arc<Mutex<Vec<u64>>> = Arc::new(Mutex::new(Vec::new()));
    let labels_cb = Arc::clone(&labels_events);
    let worker = Arc::new(CitationWorker::spawn(
        Arc::clone(&cache),
        Arc::clone(&index),
        hub.writeback_sender(),
        CitationDocConfig {
            style: CitationStyle::Mla,
            placement: BibliographyPlacement::Bibliography,
        },
        CitationWorkerHooks {
            on_labels_changed: Some(Arc::new(move |_doc_id, epoch| {
                labels_cb.lock().unwrap().push(epoch);
            })),
            ..CitationWorkerHooks::default()
        },
    ));
    hub.register(Arc::clone(&worker) as Arc<dyn DocIndexSubscriber>);

    let doc1 = SharedDocument::new(
        10,
        DocumentBuffer::from_markdown("See [@smith2020]."),
        Arc::clone(&hub),
    );
    let doc2 = SharedDocument::new(
        20,
        DocumentBuffer::from_markdown("Second document with zero citations."),
        Arc::clone(&hub),
    );
    hub.activate_document(10, doc1.snapshot(), 0..1);
    wait_idle(&worker);
    let gen0 = doc1.read(|b| b.block(0).generation);
    assert!(cache.block_has_citations_any(gen0, || false));

    // Index uncited doc 2 while doc 1 holds citations -> doc 2 still reports false without fallback.
    hub.activate_document(20, doc2.snapshot(), 0..1);
    wait_idle(&worker);
    assert_eq!(cache.full_scan_count(), 2);
    let (d2_gen0, d2_ver) = doc2.read(|b| (b.block(0).generation, b.version()));
    assert!(!cache.block_has_citations(d2_gen0, 20, d2_ver, || true));

    // Update citation metadata where ONLY publisher changes (inline label stays identical) and
    // notify library updated -> formatted bibliography updates and publishes, while labels_epoch
    // stays unchanged so prose shaping caches are not needlessly invalidated.
    let epoch_before = cache.labels_epoch();
    let rev_before = cache.revision();
    let mut pub_only = sample_citation("smith2020", "Alice Smith", "Book One");
    pub_only.publisher = Some("University Press Revised".into());
    index.store(Arc::new(CitationSearchIndex::build(vec![pub_only])));
    worker.notify_library_updated();
    wait_idle(&worker);
    assert!(
        cache.revision() > rev_before
            && cache
                .doc_output(10)
                .formatted
                .managed_markdown
                .contains("University Press Revised"),
        "notify_library_updated must republish updated bibliography when publisher changes"
    );
    assert_eq!(
        cache.labels_epoch(),
        epoch_before,
        "publisher-only metadata change must not bump labels_epoch when inline labels did not change"
    );

    // Also update author name so cited_authors updates cleanly.
    let epoch_before2 = cache.labels_epoch();
    let mut updated = sample_citation("smith2020", "Zora Zambrano", "Renamed Book");
    updated.date = Some("2025".into());
    index.store(Arc::new(CitationSearchIndex::build(vec![updated])));
    worker.notify_library_updated();
    wait_idle(&worker);
    assert!(cache.labels_epoch() > epoch_before2);
    assert!(cache.doc_output(10).cited_authors.contains("zambrano"));
    assert!(!labels_events.lock().unwrap().is_empty());

    // Replacing doc 10 with a brand-new DocumentBuffer (different buffer_id) runs a full scan.
    let scans_before = cache.full_scan_count();
    let fresh_buf = DocumentBuffer::from_markdown("Fresh buffer with no citations.");
    hub.activate_document(10, fresh_buf.snapshot(), 0..1);
    wait_idle(&worker);
    assert_eq!(cache.full_scan_count(), scans_before + 1);
    assert!(cache.doc_output(10).occurrences.is_empty());

    // Re-activate cited doc 1 under doc_id 30, then close it while uncited doc 20 remains:
    // has_any_citations must drop to false so block_has_citations_any falls back cleanly.
    hub.activate_document(30, doc1.snapshot(), 0..1);
    wait_idle(&worker);
    assert!(cache.block_has_citations_any(gen0, || false));
    let rev_before_close = cache.revision();
    worker.close_doc(30);
    wait_idle(&worker);
    assert!(cache.revision() > rev_before_close);
    assert!(!cache.block_has_citations_any(gen0, || false));
}

#[test]
fn stale_bibliography_writeback_after_citation_deletion_converges_to_empty() {
    let hub = DocumentIndexHub::new();
    let index = Arc::new(ArcSwap::from_pointee(CitationSearchIndex::build(vec![
        sample_citation("smith2020", "Alice Smith", "Book One"),
    ])));
    let cache = Arc::new(SharedCitationCache::new());
    let worker = Arc::new(CitationWorker::spawn(
        Arc::clone(&cache),
        Arc::clone(&index),
        hub.writeback_sender(),
        CitationDocConfig {
            style: CitationStyle::Mla,
            placement: BibliographyPlacement::Bibliography,
        },
        CitationWorkerHooks::default(),
    ));
    hub.register(Arc::clone(&worker) as Arc<dyn DocIndexSubscriber>);

    // 1. Activate a document citing [@smith2020]. CitationWorker emits WB1 adding Works Cited + Smith,
    //    but the UI thread has not drained writebacks yet.
    let shared = SharedDocument::new(
        99,
        DocumentBuffer::from_markdown("Cited [@smith2020].\n\nSecond paragraph."),
        Arc::clone(&hub),
    );
    hub.activate_document(99, shared.snapshot(), 0..2);
    wait_idle(&worker);

    // 2. Before WB1 drains, the user deletes block 0 (removing the only citation).
    shared.edit(EditOrigin::User, |doc| {
        let _ = doc.delete_blocks(&[0], DocPos::ZERO);
    });
    wait_idle(&worker);

    // 3. Now the UI thread drains the stale WB1 and runs convergence to fixed point.
    for _ in 0..4 {
        let writebacks = hub.drain_writebacks(16);
        if writebacks.is_empty() {
            break;
        }
        for wb in writebacks {
            let _ = shared.apply_writeback(wb);
        }
        wait_idle(&worker);
    }

    assert_eq!(
        shared.read(DocumentBuffer::bibliography_entry_count),
        0,
        "stale bibliography writeback from before citation deletion must not leave zombie entries"
    );
    assert_eq!(
        shared.read(DocumentBuffer::block_count),
        1,
        "stale Works Cited heading must also be removed once all citations are deleted"
    );
}

#[test]
fn switching_back_to_document_whose_authors_updated_while_inactive_pushes_cited_authors() {
    let hub = DocumentIndexHub::new();
    let index = Arc::new(ArcSwap::from_pointee(CitationSearchIndex::build(vec![
        sample_citation("smith2020", "Alice Smith", "Book One"),
        sample_citation("jones2021", "Bob Jones", "Book Two"),
    ])));
    let cache = Arc::new(SharedCitationCache::new());
    let active_authors = Arc::new(std::sync::Mutex::new(HashSet::<String>::new()));
    let authors_sink = Arc::clone(&active_authors);
    let hub_for_cb = Arc::clone(&hub);

    let worker = Arc::new(CitationWorker::spawn(
        Arc::clone(&cache),
        Arc::clone(&index),
        hub.writeback_sender(),
        CitationDocConfig {
            style: CitationStyle::Mla,
            placement: BibliographyPlacement::Bibliography,
        },
        CitationWorkerHooks {
            on_cited_authors: Some(Arc::new(move |doc_id, set| {
                if hub_for_cb.active_doc_id() == doc_id {
                    *authors_sink.lock().unwrap() = (*set).clone();
                }
            })),
            ..CitationWorkerHooks::default()
        },
    ));
    hub.register(Arc::clone(&worker) as Arc<dyn DocIndexSubscriber>);

    let doc1 = SharedDocument::new(
        1,
        DocumentBuffer::from_markdown("Citing [@smith2020]."),
        Arc::clone(&hub),
    );
    let doc2 = SharedDocument::new(
        2,
        DocumentBuffer::from_markdown("Uncited document."),
        Arc::clone(&hub),
    );

    // 1. Activate doc1 -> active authors become {"alice", "smith"}.
    hub.activate_document(1, doc1.snapshot(), 0..1);
    wait_idle(&worker);
    assert!(active_authors.lock().unwrap().contains("smith"));

    // 2. Switch to uncited doc2 -> active authors must clear to empty.
    hub.activate_document(2, doc2.snapshot(), 0..1);
    wait_idle(&worker);
    assert!(
        active_authors.lock().unwrap().is_empty(),
        "switching to an uncited document must push empty cited_authors to SpellWorker"
    );

    // 3. Edit doc1 while doc2 is active to also cite jones2021.
    doc1.edit(EditOrigin::User, |d| {
        d.insert_text(DocPos::new(0, 0), "[@jones2021] ");
    });
    wait_idle(&worker);
    assert!(
        active_authors.lock().unwrap().is_empty(),
        "background edit on inactive doc1 must not overwrite active doc2 authors"
    );

    // 4. Switch back to doc1 (same version CitationWorker already processed while inactive!).
    hub.activate_document(1, doc1.snapshot(), 0..1);
    wait_idle(&worker);
    let current = active_authors.lock().unwrap().clone();
    assert!(
        current.contains("smith") && current.contains("jones"),
        "switching back to doc1 must push its updated cited_authors (got {current:?})"
    );
}

#[test]
fn citation_worker_set_on_published_fires_on_reformat_and_unchanged_items_and_stays_silent_when_unset()
 {
    let hub = DocumentIndexHub::new();
    let index = Arc::new(ArcSwap::from_pointee(CitationSearchIndex::build(vec![
        sample_citation("smith2020", "Alice Smith", "Book One"),
    ])));
    let cache = Arc::new(SharedCitationCache::new());
    let worker = Arc::new(CitationWorker::spawn(
        Arc::clone(&cache),
        Arc::clone(&index),
        hub.writeback_sender(),
        CitationDocConfig {
            style: CitationStyle::Mla,
            placement: BibliographyPlacement::Bibliography,
        },
        CitationWorkerHooks::default(),
    ));
    hub.register(Arc::clone(&worker) as Arc<dyn DocIndexSubscriber>);

    // 1. Unset callback: initial document settles cleanly without panicking.
    let doc1 = SharedDocument::new(
        10,
        DocumentBuffer::from_markdown("Uncited intro."),
        Arc::clone(&hub),
    );
    hub.activate_document(10, doc1.snapshot(), 0..1);
    wait_idle(&worker);
    assert!(cache.revision() > 0);

    // 2. Register push callbacks for both CitationWorker publish and DocumentIndexHub writeback.
    let (pub_tx, pub_rx) = std::sync::mpsc::channel::<(u64, bool)>();
    worker.set_on_published(Arc::new(move |doc_id, labels_changed| {
        let _ = pub_tx.send((doc_id, labels_changed));
    }));
    let (wb_tx, wb_rx) = std::sync::mpsc::channel::<()>();
    hub.set_on_writeback(Arc::new(move || {
        let _ = wb_tx.send(());
    }));

    // 3. Activate cited doc -> reformat_tracked publishes with labels_changed = true and enqueues writeback.
    let doc2 = SharedDocument::new(
        42,
        DocumentBuffer::from_markdown("Body citing [@smith2020]."),
        Arc::clone(&hub),
    );
    hub.activate_document(42, doc2.snapshot(), 0..1);
    let (doc_id, labels_changed) = pub_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("on_published must fire promptly after reformat_tracked");
    assert_eq!(doc_id, 42);
    assert!(labels_changed);
    wb_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("hub on_writeback must fire when CitationWorker emits bibliography writeback");
    for wb in hub.drain_writebacks(8) {
        let _ = doc2.apply_writeback(wb);
    }
    wait_idle(&worker);
    while pub_rx.try_recv().is_ok() {}

    // 4. Plain prose edit with unchanged citations & matching bibliography -> process_doc_event fast path publishes with labels_changed = false.
    doc2.edit(EditOrigin::User, |d| {
        d.insert_text(DocPos::new(0, 0), "More ");
    });
    let (doc_id_fast, labels_changed_fast) = pub_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("on_published must fire promptly on process_doc_event fast path");
    assert_eq!(doc_id_fast, 42);
    assert!(!labels_changed_fast);
}

#[test]
fn citation_worker_suppresses_noop_prose_edit_and_notifies_on_duplicate_citation_and_block_shift() {
    let hub = DocumentIndexHub::new();
    let index = Arc::new(ArcSwap::from_pointee(CitationSearchIndex::build(vec![
        sample_citation("smith2020", "Alice Smith", "Book One"),
    ])));
    let cache = Arc::new(SharedCitationCache::new());
    let worker = Arc::new(CitationWorker::spawn(
        Arc::clone(&cache),
        Arc::clone(&index),
        hub.writeback_sender(),
        CitationDocConfig {
            style: CitationStyle::Mla,
            placement: BibliographyPlacement::Bibliography,
        },
        CitationWorkerHooks::default(),
    ));
    hub.register(Arc::clone(&worker) as Arc<dyn DocIndexSubscriber>);

    let shared = SharedDocument::new(
        55,
        DocumentBuffer::from_markdown("Cited [@smith2020].\n\nPlain second block."),
        Arc::clone(&hub),
    );
    hub.activate_document(55, shared.snapshot(), 0..2);
    wait_idle(&worker);
    for wb in hub.drain_writebacks(16) {
        let _ = shared.apply_writeback(wb);
    }
    wait_idle(&worker);

    let (pub_tx, pub_rx) = std::sync::mpsc::channel::<(u64, bool)>();
    worker.set_on_published(Arc::new(move |doc_id, labels_changed| {
        let _ = pub_tx.send((doc_id, labels_changed));
    }));

    // 1. Clean prose edit in block 1 leaves occurrences, formatted entries, and labels unchanged:
    //    on_published must NOT fire.
    shared.edit(EditOrigin::User, |doc| {
        doc.insert_text(DocPos::new(1, 5), " calm");
    });
    wait_idle(&worker);
    assert!(
        pub_rx.try_recv().is_err(),
        "clean prose edit with zero citation occurrence changes must not fire on_published"
    );

    // 2. Adding a second occurrence of [@smith2020] keeps inline_labels unchanged (labels_changed == false),
    //    but changes occurrences count (1 -> 2), so on_published MUST fire.
    shared.edit(EditOrigin::User, |doc| {
        let len = doc.block_text_len(1);
        doc.insert_text(DocPos::new(1, len), " Again [@smith2020].");
    });
    let (doc_id, labels_changed) = pub_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("adding a duplicate citation must fire on_published");
    assert_eq!(doc_id, 55);
    assert!(!labels_changed);
    wait_idle(&worker);
    assert_eq!(cache.doc_output(55).occurrences.len(), 2);

    // 3. Inserting a new block above block 0 shifts the cited blocks' indices (0 -> 1, 1 -> 2),
    //    so on_published MUST fire to refresh Jump targets even though inline_labels are unchanged.
    for wb in hub.drain_writebacks(16) {
        let _ = shared.apply_writeback(wb);
    }
    wait_idle(&worker);
    while pub_rx.try_recv().is_ok() {}

    shared.edit(EditOrigin::User, |doc| {
        let _ = doc.insert_block(
            0,
            folio_core::BlockData::text("New lead block."),
            DocPos::ZERO,
        );
    });
    let (doc_id_shift, labels_changed_shift) = pub_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("shifting a cited block index must fire on_published");
    assert_eq!(doc_id_shift, 55);
    assert!(!labels_changed_shift);
    wait_idle(&worker);
    assert_eq!(cache.doc_output(55).occurrences[0].block_idx, 1);
}

#[test]
fn external_disk_reload_clears_cited_authors_and_notifies_spell_hook() {
    use folio_core::TreeWriteback;
    use std::sync::Mutex;

    let hub = DocumentIndexHub::new();
    let index = Arc::new(ArcSwap::from_pointee(CitationSearchIndex::build(vec![
        sample_citation("zylberberg2020", "Ariel Zylberberg", "Perceptual Study"),
    ])));
    let cache = Arc::new(SharedCitationCache::new());
    type AuthorLog = Arc<Mutex<Vec<(u64, HashSet<String>)>>>;
    let received_authors: AuthorLog = Arc::new(Mutex::new(Vec::new()));
    let authors_sink = Arc::clone(&received_authors);
    let worker = Arc::new(CitationWorker::spawn(
        Arc::clone(&cache),
        Arc::clone(&index),
        hub.writeback_sender(),
        CitationDocConfig {
            style: CitationStyle::Mla,
            placement: BibliographyPlacement::Bibliography,
        },
        CitationWorkerHooks {
            on_cited_authors: Some(Arc::new(move |doc_id, authors| {
                authors_sink.lock().unwrap().push((doc_id, (*authors).clone()));
            })),
            ..CitationWorkerHooks::default()
        },
    ));
    hub.register(Arc::clone(&worker) as Arc<dyn DocIndexSubscriber>);

    let shared = SharedDocument::new(
        77,
        DocumentBuffer::from_markdown("See [@zylberberg2020]."),
        Arc::clone(&hub),
    );
    hub.activate_document(77, shared.snapshot(), 0..1);
    wait_idle(&worker);
    assert!(
        received_authors
            .lock()
            .unwrap()
            .last()
            .is_some_and(|(id, a)| *id == 77 && a.contains("zylberberg")),
        "initial active cited doc must notify cited_authors"
    );

    // ReloadFromDisk replaces buffer_id with uncited disk content: CitationWorker must still compare
    // against previous cited_authors and fire `on_cited_authors` with the empty set.
    let base_snap = shared.snapshot();
    let fresh_disk = DocumentBuffer::from_markdown("Plain reloaded prose with no citations.");
    let wb = TreeWriteback::reload_from_disk(
        77,
        &base_snap,
        fresh_disk.snapshot(),
        "sha-reloaded".to_owned(),
        true,
    );
    let outcome = shared.apply_writeback(wb);
    assert!(outcome.changed);
    wait_idle(&worker);

    let last = received_authors
        .lock()
        .unwrap()
        .last()
        .cloned()
        .expect("reloaded cited_authors notification");
    assert_eq!(
        last,
        (77, HashSet::new()),
        "ExternalDiskReload dropping all citations must push empty cited_authors to SpellWorker"
    );
}
