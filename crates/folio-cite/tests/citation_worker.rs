use arc_swap::ArcSwap;
use folio_cite::{
    BibliographyPlacement, BookmarkCitation, CitationDocConfig, CitationKind, CitationSearchIndex,
    CitationStyle, CitationWorker, CitationWorkerHooks, SharedCitationCache, SourceKind,
};
use folio_core::{DocIndexSubscriber, DocPos, DocumentBuffer, DocumentIndexHub, EditOrigin, SharedDocument};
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
    let index = Arc::new(ArcSwap::from_pointee(CitationSearchIndex::build(
        vec![sample_citation("smith2020", "Alice Smith", "Book One")],
    )));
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

    let shared = SharedDocument::new(1, DocumentBuffer::from_markdown("Intro paragraph."), Arc::clone(&hub));
    hub.activate_document(1, shared.snapshot(), 0..1);
    wait_idle(&worker);
    assert!(cache.doc_output(1).occurrences.is_empty());
    assert!(hub.drain_writebacks(16).is_empty());

    // Add a citation via SharedDocument::edit -> automatic broadcast!
    shared.edit(EditOrigin::User, |doc| {
        doc.insert_text(DocPos::new(0, 16), " See [@smith2020].");
    });
    wait_idle(&worker);

    let out = cache.doc_output(1);
    assert_eq!(out.occurrences.len(), 1);
    assert!(!out.inline_labels.is_empty());
    assert!(out.cited_authors.contains("smith"));
    assert!(authors_seen.lock().unwrap().iter().any(|s| s.contains("smith")));

    let snap = shared.snapshot();
    assert!(cache.block_has_citations(
        snap.block(0).generation,
        1,
        snap.version,
        || false,
    ));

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
    let index = Arc::new(ArcSwap::from_pointee(CitationSearchIndex::build(
        vec![sample_citation("smith2020", "Alice Smith", "Book One")],
    )));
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
    let index = Arc::new(ArcSwap::from_pointee(CitationSearchIndex::build(
        vec![sample_citation("knuth1984", "Donald Knuth", "The TeXbook")],
    )));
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
}
