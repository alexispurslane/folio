use arc_swap::ArcSwap;
use folio_cite::{
    BibliographyPlacement, BookmarkCitation, CitationDocConfig, CitationKind, CitationSearchIndex,
    CitationStore, CitationStyle, CitationWorker, CitationWorkerHooks, LibraryFilter,
    MetadataUpdate, RawFirefoxBookmark, RawHistoryEntry, SharedCitationCache, SourceKind,
    build_inline_labels_map, domain_matches, format_document_citations, read_chromium_bookmarks,
    read_chromium_history_wal_safe, read_firefox_bookmarks_wal_safe,
    read_firefox_favicons_wal_safe, read_firefox_history_wal_safe,
};
use folio_core::{
    BlockData, DocIndexSubscriber, DocPos, DocumentBuffer, DocumentIndexHub, EditOrigin,
    SharedDocument, extract_document_citations, project_block_data_with_offsets,
    resolve_citation_label_at,
};
use proptest::prelude::*;
use rusqlite::Connection;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tempfile::tempdir;

fn sample_citation(id: i64, key: &str, author: &str, title: &str) -> BookmarkCitation {
    BookmarkCitation {
        id,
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
        last_visit_secs: 1_700_000_000,
        frecency: 100,
        source: SourceKind::Bookmark,
    }
}

fn wait_idle(worker: &CitationWorker) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while worker.has_pending_work() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(!worker.has_pending_work(), "citation worker did not settle");
}

fn create_wal_firefox_places(path: &Path) -> Connection {
    let conn = Connection::open(path).expect("open firefox places");
    conn.execute_batch(
        "
        PRAGMA journal_mode = WAL;
        PRAGMA wal_autocheckpoint = 0;
        CREATE TABLE moz_places (
            id INTEGER PRIMARY KEY,
            url TEXT NOT NULL,
            title TEXT,
            visit_count INTEGER DEFAULT 0,
            last_visit_date INTEGER DEFAULT 0,
            frecency INTEGER DEFAULT 0,
            hidden INTEGER DEFAULT 0
        );
        CREATE TABLE moz_bookmarks (
            id INTEGER PRIMARY KEY,
            type INTEGER NOT NULL,
            fk INTEGER,
            parent INTEGER NOT NULL,
            title TEXT,
            dateAdded INTEGER
        );
        INSERT INTO moz_bookmarks (id, type, fk, parent, title, dateAdded) VALUES
            (1, 2, NULL, 0, '', 0),
            (2, 2, NULL, 1, 'Bookmarks Menu', 0);
        INSERT INTO moz_places (id, url, title, visit_count, last_visit_date, frecency, hidden)
            VALUES (100, 'https://example.org/wal-paper', 'WAL Paper', 3, 1730000000000000, 300, 0);
        INSERT INTO moz_bookmarks (id, type, fk, parent, title, dateAdded)
            VALUES (1000, 1, 100, 2, 'WAL Paper', 1730000000000000);
        ",
    )
    .expect("seed firefox wal db");
    conn
}

// =========================================================================
// CITE-03: SQLite snapshot safety (no -shm, propagate -wal errors, reject
//          symlinks & oversized files, SQL history filtering & row limit)
// =========================================================================

#[cfg(unix)]
#[test]
fn regression_sqlite_snapshot_rejects_symlinks_oversized_files_and_propagates_wal_errors() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let tmp = tempdir().expect("tempdir");
    let real_places = tmp.path().join("real-places.sqlite");
    let conn = create_wal_firefox_places(&real_places);

    // 1. Corrupting or denying access to `-shm` MUST NOT break snapshot reads because `-shm`
    //    must never be copied from a live browser database.
    let shm_path = tmp.path().join("real-places.sqlite-shm");
    if shm_path.exists() {
        fs::set_permissions(&shm_path, fs::Permissions::from_mode(0o000)).expect("chmod shm 000");
    }
    let read_res = read_firefox_bookmarks_wal_safe(&real_places);
    if shm_path.exists() {
        let _ = fs::set_permissions(&shm_path, fs::Permissions::from_mode(0o644));
    }
    let bms = read_res.expect("snapshot must succeed without copying -shm");
    assert_eq!(bms.len(), 1);
    assert_eq!(bms[0].url, "https://example.org/wal-paper");

    // 2. A symlinked main database (even when fully checkpointed) or symlinked `-wal` companion
    //    MUST be rejected.
    let ckpt_places = tmp.path().join("ckpt-places.sqlite");
    {
        let c = create_wal_firefox_places(&ckpt_places);
        c.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);").expect("checkpoint");
    }
    let linked_places = tmp.path().join("linked-places.sqlite");
    symlink(&ckpt_places, &linked_places).expect("symlink places");
    assert!(
        read_firefox_bookmarks_wal_safe(&linked_places).is_err(),
        "symlinked places.sqlite must be rejected"
    );
    assert!(
        read_firefox_favicons_wal_safe(&linked_places).is_err(),
        "symlinked favicons.sqlite must be rejected"
    );

    let sym_wal_db = tmp.path().join("symwal.sqlite");
    fs::copy(&ckpt_places, &sym_wal_db).expect("copy checkpointed db");
    let decoy_wal = tmp.path().join("decoy.wal");
    fs::write(&decoy_wal, b"not-a-real-wal").expect("write decoy wal");
    symlink(&decoy_wal, tmp.path().join("symwal.sqlite-wal")).expect("symlink wal");
    assert!(
        read_firefox_bookmarks_wal_safe(&sym_wal_db).is_err(),
        "symlinked -wal companion must be rejected"
    );

    let real_bm_json = tmp.path().join("real-bookmarks.json");
    fs::write(&real_bm_json, r#"{"roots":{}}"#).expect("write bookmarks json");
    let linked_bm_json = tmp.path().join("linked-bookmarks.json");
    symlink(&real_bm_json, &linked_bm_json).expect("symlink bookmarks json");
    assert!(
        read_chromium_bookmarks(&linked_bm_json).is_err(),
        "symlinked Chromium Bookmarks JSON must be rejected"
    );

    // 3. An unreadable `-wal` companion MUST propagate an error instead of silently ignoring it.
    let wal_path = tmp.path().join("real-places.sqlite-wal");
    assert!(wal_path.is_file(), "WAL companion must exist");
    fs::set_permissions(&wal_path, fs::Permissions::from_mode(0o000)).expect("chmod wal 000");
    let wal_err = read_firefox_bookmarks_wal_safe(&real_places);
    let _ = fs::set_permissions(&wal_path, fs::Permissions::from_mode(0o644));
    drop(conn);
    assert!(
        wal_err.is_err(),
        "unreadable -wal companion must return Err instead of silently reading stale main DB"
    );

    // 4. Oversized sparse SQLite DB (> 512 MiB) and Bookmarks JSON (> 32 MiB) MUST be rejected.
    let huge_db = tmp.path().join("huge.sqlite");
    let f = File::create(&huge_db).expect("create huge db");
    f.set_len(513 * 1024 * 1024).expect("set sparse len 513 MiB");
    drop(f);
    assert!(
        read_firefox_bookmarks_wal_safe(&huge_db).is_err(),
        "SQLite DB over 512 MiB cap must be rejected"
    );

    let huge_json = tmp.path().join("huge-bookmarks.json");
    let jf = File::create(&huge_json).expect("create huge json");
    jf.set_len(33 * 1024 * 1024).expect("set sparse len 33 MiB");
    drop(jf);
    assert!(
        read_chromium_bookmarks(&huge_json).is_err(),
        "Chromium Bookmarks JSON over 32 MiB cap must be rejected"
    );
}

#[test]
fn regression_browser_history_queries_filter_in_sql_and_cap_to_50000_rows() {
    let tmp = tempdir().expect("tempdir");

    // Firefox places.sqlite with noise rows + 50,005 valid rows.
    let ff_path = tmp.path().join("places.sqlite");
    {
        let mut conn = Connection::open(&ff_path).expect("open ff places");
        conn.execute_batch(
            "
            CREATE TABLE moz_places (
                id INTEGER PRIMARY KEY,
                url TEXT NOT NULL,
                title TEXT,
                visit_count INTEGER DEFAULT 0,
                last_visit_date INTEGER DEFAULT 0,
                frecency INTEGER DEFAULT 0,
                hidden INTEGER DEFAULT 0
            );
            ",
        )
        .expect("schema");
        let tx = conn.transaction().expect("tx");
        {
            let mut ins = tx
                .prepare(
                    "INSERT INTO moz_places(url, title, visit_count, last_visit_date, frecency, hidden)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                )
                .expect("prepare");
            // Noise rows that SQL must exclude directly:
            ins.execute(rusqlite::params!["https://hidden.example.org/a", "Hidden", 5, 2_000_000_000_000_000i64, 999_999, 1]).unwrap();
            ins.execute(rusqlite::params!["about:preferences", "Settings", 5, 2_000_000_000_000_000i64, 999_999, 0]).unwrap();
            ins.execute(rusqlite::params!["https://empty.example.org/b", "   ", 5, 2_000_000_000_000_000i64, 999_999, 0]).unwrap();
            ins.execute(rusqlite::params!["https://zero.example.org/c", "Zero Visits", 0, 2_000_000_000_000_000i64, 999_999, 0]).unwrap();
            // 50,005 valid rows with increasing frecency so rows 5..=50_004 are the top 50,000.
            for i in 0..50_005i64 {
                ins.execute(rusqlite::params![
                    format!("https://ff.example.org/p/{i}"),
                    format!("Article {i}"),
                    1i64,
                    1_700_000_000_000_000i64 + i,
                    i + 1,
                    0i64
                ])
                .unwrap();
            }
        }
        tx.commit().expect("commit");
    }

    let ff_hist = read_firefox_history_wal_safe(&ff_path).expect("read ff history");
    assert_eq!(ff_hist.len(), 50_000, "Firefox history must be capped at 50,000 rows");
    assert!(ff_hist.iter().all(|h| !h.hidden && !h.title.trim().is_empty()));
    assert!(ff_hist.iter().all(|h| h.url.starts_with("http://") || h.url.starts_with("https://")));
    assert_eq!(ff_hist[0].url, "https://ff.example.org/p/50004");

    // Chromium History with noise rows + 50,005 valid rows.
    let cr_path = tmp.path().join("History");
    {
        let mut conn = Connection::open(&cr_path).expect("open cr history");
        conn.execute_batch(
            "
            CREATE TABLE urls (
                id INTEGER PRIMARY KEY,
                url LONGVARCHAR NOT NULL,
                title LONGVARCHAR,
                visit_count INTEGER DEFAULT 0 NOT NULL,
                typed_count INTEGER DEFAULT 0 NOT NULL,
                last_visit_time INTEGER NOT NULL,
                hidden INTEGER DEFAULT 0 NOT NULL
            );
            ",
        )
        .expect("cr schema");
        let tx = conn.transaction().expect("cr tx");
        {
            let mut ins = tx
                .prepare(
                    "INSERT INTO urls(url, title, visit_count, typed_count, last_visit_time, hidden)
                     VALUES (?1, ?2, ?3, 0, ?4, ?5)",
                )
                .expect("prepare cr");
            ins.execute(rusqlite::params!["https://hidden.example.org/x", "Hidden", 3, 19_000_000_000_000_000i64, 1]).unwrap();
            ins.execute(rusqlite::params!["chrome://settings", "Settings", 3, 19_000_000_000_000_000i64, 0]).unwrap();
            ins.execute(rusqlite::params!["https://blank.example.org/y", "", 3, 19_000_000_000_000_000i64, 0]).unwrap();
            for i in 0..50_005i64 {
                ins.execute(rusqlite::params![
                    format!("https://cr.example.org/p/{i}"),
                    format!("Chrome {i}"),
                    1i64,
                    13_300_000_000_000_000i64 + i,
                    0i64
                ])
                .unwrap();
            }
        }
        tx.commit().expect("cr commit");
    }

    let cr_hist = read_chromium_history_wal_safe(&cr_path).expect("read cr history");
    assert_eq!(cr_hist.len(), 50_000, "Chromium history must be capped at 50,000 rows");
    assert!(cr_hist.iter().all(|h| !h.hidden && !h.title.trim().is_empty()));
    assert!(cr_hist.iter().all(|h| h.url.starts_with("http://") || h.url.starts_with("https://")));
    assert_eq!(cr_hist[0].url, "https://cr.example.org/p/50004");
}

// =========================================================================
// CITE-05: SharedCitationCache::publish_doc concurrent lost-update race
// =========================================================================

#[test]
fn regression_concurrent_flush_sync_and_worker_updates_never_lose_published_docs() {
    let hub = DocumentIndexHub::new();
    let index = Arc::new(ArcSwap::from_pointee(CitationSearchIndex::build(vec![
        sample_citation(1, "smith2020", "Alice Smith", "Book One"),
        sample_citation(2, "jones2021", "Bob Jones", "Book Two"),
    ])));
    let cache = Arc::new(SharedCitationCache::new());
    let worker = Arc::new(CitationWorker::spawn(
        Arc::clone(&cache),
        Arc::clone(&index),
        hub.writeback_sender(),
        CitationDocConfig::default(),
        CitationWorkerHooks::default(),
    ));
    hub.register(Arc::clone(&worker) as Arc<dyn DocIndexSubscriber>);

    // Create 8 worker-driven docs and 8 flush_sync-driven docs.
    let worker_docs: Vec<SharedDocument> = (1..=8u64)
        .map(|id| {
            SharedDocument::new(
                id,
                DocumentBuffer::from_markdown(&format!("Doc {id} citing [@smith2020].")),
                Arc::clone(&hub),
            )
        })
        .collect();
    let flush_docs: Vec<(u64, SharedDocument)> = (101..=108u64)
        .map(|id| {
            (
                id,
                SharedDocument::new(
                    id,
                    DocumentBuffer::from_markdown(&format!("Flush {id} citing [@jones2021].")),
                    DocumentIndexHub::new(),
                ),
            )
        })
        .collect();

    // Hammer CitationWorker and concurrent flush_sync threads simultaneously.
    std::thread::scope(|scope| {
        for (doc_id, shared) in &flush_docs {
            let w = Arc::clone(&worker);
            let id = *doc_id;
            scope.spawn(move || {
                for _ in 0..25 {
                    let _ = w.flush_sync(id, shared, CitationDocConfig::default());
                }
            });
        }
        for (i, doc) in worker_docs.iter().enumerate() {
            hub.activate_document((i + 1) as u64, doc.snapshot(), 0..1);
        }
        for _ in 0..24usize {
            for doc in &worker_docs {
                doc.edit(EditOrigin::User, |buf| {
                    buf.insert_text(DocPos::new(0, 0), "x");
                });
            }
        }
    });

    wait_idle(&worker);

    for id in 1..=8u64 {
        let out = cache.doc_output(id);
        assert_eq!(
            out.occurrences.len(),
            1,
            "worker doc {id} must never be wiped by concurrent flush_sync"
        );
    }
    for (id, shared) in &flush_docs {
        let out = cache.doc_output(*id);
        assert_eq!(
            out.occurrences.len(),
            1,
            "flushed doc {id} must never be wiped by concurrent worker publish_doc"
        );
        let gen0 = shared.read(|b| b.block(0).generation);
        assert!(cache.block_has_citations_any(gen0, || false));
    }
}

// =========================================================================
// CITE-06: LibraryUpdated zero-churn, >256-entry DerivedBibliography fixed
//          point, and cited_blocks epoch pruning / CloseDoc eviction
// =========================================================================

#[test]
fn regression_library_updated_skips_uncited_and_unchanged_docs_and_dedups_usages() {
    let hub = DocumentIndexHub::new();
    let index = Arc::new(ArcSwap::from_pointee(CitationSearchIndex::build(vec![
        sample_citation(1, "smith2020", "Alice Smith", "Book One"),
    ])));
    let cache = Arc::new(SharedCitationCache::new());
    let labels_calls = Arc::new(AtomicUsize::new(0));
    let usages_calls = Arc::new(AtomicUsize::new(0));
    let published_calls = Arc::new(AtomicUsize::new(0));

    let lc = Arc::clone(&labels_calls);
    let uc = Arc::clone(&usages_calls);
    let pc = Arc::clone(&published_calls);

    let worker = Arc::new(CitationWorker::spawn(
        Arc::clone(&cache),
        Arc::clone(&index),
        hub.writeback_sender(),
        CitationDocConfig {
            style: CitationStyle::Mla,
            placement: BibliographyPlacement::Bibliography,
        },
        CitationWorkerHooks {
            on_labels_changed: Some(Arc::new(move |_doc_id, _epoch| {
                lc.fetch_add(1, Ordering::Relaxed);
            })),
            on_usages_changed: Some(Arc::new(move |_doc_id, _keys| {
                uc.fetch_add(1, Ordering::Relaxed);
            })),
            ..CitationWorkerHooks::default()
        },
    ));
    worker.set_on_published(Arc::new(move |_doc_id, _labels_changed| {
        pc.fetch_add(1, Ordering::Relaxed);
    }));
    hub.register(Arc::clone(&worker) as Arc<dyn DocIndexSubscriber>);

    let uncited = SharedDocument::new(
        1,
        DocumentBuffer::from_markdown("Uncited document."),
        Arc::clone(&hub),
    );
    let cited = SharedDocument::new(
        2,
        DocumentBuffer::from_markdown("Cited [@smith2020]."),
        Arc::clone(&hub),
    );
    hub.activate_document(1, uncited.snapshot(), 0..1);
    hub.activate_document(2, cited.snapshot(), 0..1);
    wait_idle(&worker);
    for wb in hub.drain_writebacks(16) {
        let _ = cited.apply_writeback(wb);
    }
    wait_idle(&worker);

    let rev0 = cache.revision();
    let epoch0 = cache.labels_epoch();
    let labels0 = labels_calls.load(Ordering::Relaxed);
    let usages0 = usages_calls.load(Ordering::Relaxed);
    let pub0 = published_calls.load(Ordering::Relaxed);

    // 1. Periodic LibraryUpdated with unchanged metadata MUST be a complete no-op.
    worker.notify_library_updated();
    wait_idle(&worker);
    assert_eq!(cache.revision(), rev0, "no-op LibraryUpdated must not bump revision");
    assert_eq!(cache.labels_epoch(), epoch0, "no-op LibraryUpdated must not bump labels_epoch");
    assert_eq!(labels_calls.load(Ordering::Relaxed), labels0);
    assert_eq!(usages_calls.load(Ordering::Relaxed), usages0);
    assert_eq!(published_calls.load(Ordering::Relaxed), pub0);
    assert!(hub.drain_writebacks(16).is_empty());

    // 2. Publisher-only update changes formatted bibliography but NOT inline labels or cited keys.
    let mut pub_only = sample_citation(1, "smith2020", "Alice Smith", "Book One");
    pub_only.publisher = Some("Revised Press".into());
    index.store(Arc::new(CitationSearchIndex::build(vec![pub_only])));
    worker.notify_library_updated();
    wait_idle(&worker);
    assert!(cache.revision() > rev0, "formatted bibliography change must publish");
    assert_eq!(
        cache.labels_epoch(),
        epoch0,
        "publisher-only change must not bump labels_epoch"
    );
    assert_eq!(
        labels_calls.load(Ordering::Relaxed),
        labels0,
        "publisher-only change must not fire on_labels_changed"
    );
    assert_eq!(
        usages_calls.load(Ordering::Relaxed),
        usages0,
        "metadata-only change must not re-write SQLite document_usages"
    );
    assert_eq!(
        published_calls.load(Ordering::Relaxed),
        pub0 + 1,
        "only the cited doc should publish; uncited doc must be skipped"
    );
    assert!(!hub.drain_writebacks(16).is_empty());
}

#[test]
fn regression_derived_bibliography_over_256_entries_reaches_fixed_point_without_full_scan() {
    let hub = DocumentIndexHub::new();
    let entries: Vec<BookmarkCitation> = (0..270i64)
        .map(|i| {
            sample_citation(
                i + 1,
                &format!("ref{i:03}"),
                &format!("Author{i} Name"),
                &format!("Study {i}"),
            )
        })
        .collect();
    let index = Arc::new(ArcSwap::from_pointee(CitationSearchIndex::build(entries)));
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

    let body: String = (0..270)
        .map(|i| format!("Claim {i} [@ref{i:03}]."))
        .collect::<Vec<_>>()
        .join("\n\n");
    let shared = SharedDocument::new(7, DocumentBuffer::from_markdown(&body), Arc::clone(&hub));
    hub.activate_document(7, shared.snapshot(), 0..20);
    wait_idle(&worker);
    assert_eq!(cache.full_scan_count(), 1);

    let writebacks = hub.drain_writebacks(16);
    assert_eq!(writebacks.len(), 1);
    let outcome = shared.apply_writeback(writebacks.into_iter().next().unwrap());
    assert!(outcome.changed && outcome.swapped_root);
    assert_eq!(shared.read(DocumentBuffer::bibliography_entry_count), 270);

    // Wait for DerivedBibliography echo (> 256 new blocks): MUST NOT run a second full scan!
    wait_idle(&worker);
    assert_eq!(
        cache.full_scan_count(),
        1,
        "DerivedBibliography echo with 271 blocks must not fall back to full_scan_snapshot"
    );
    assert!(
        hub.drain_writebacks(16).is_empty(),
        "DerivedBibliography echo must reach a zero-work fixed point"
    );
}

#[test]
fn regression_cited_blocks_cache_stays_bounded_across_edits_and_prunes_on_close() {
    let hub = DocumentIndexHub::new();
    let index = Arc::new(ArcSwap::from_pointee(CitationSearchIndex::build(vec![
        sample_citation(1, "smith2020", "Alice Smith", "Book One"),
    ])));
    let cache = Arc::new(SharedCitationCache::new());
    let worker = Arc::new(CitationWorker::spawn(
        Arc::clone(&cache),
        Arc::clone(&index),
        hub.writeback_sender(),
        CitationDocConfig::default(),
        CitationWorkerHooks::default(),
    ));
    hub.register(Arc::clone(&worker) as Arc<dyn DocIndexSubscriber>);

    let shared = SharedDocument::new(
        11,
        DocumentBuffer::from_markdown("Draft [@smith2020]."),
        Arc::clone(&hub),
    );
    hub.activate_document(11, shared.snapshot(), 0..1);
    wait_idle(&worker);

    // Edit the cited paragraph 4,200 times synchronously enough that the worker records >4,096
    // distinct block generations without coalescing them all away.
    for step in 0..4_200usize {
        shared.edit(EditOrigin::User, |buf| {
            if step % 2 == 0 {
                buf.insert_text(DocPos::new(0, 0), "a");
            } else {
                let _ = buf.replace_range(DocPos::new(0, 0)..DocPos::new(0, 1), "", DocPos::ZERO);
            }
        });
        if step % 64 == 63 {
            wait_idle(&worker);
        }
    }
    wait_idle(&worker);

    // Even if some edits coalesced, trigger enough settled edits to cross the 4,096 prune limit
    // via flush_sync (which records every live generation deterministically).
    for step in 0..4_150usize {
        shared.edit(EditOrigin::User, |buf| {
            if step % 2 == 0 {
                buf.insert_text(DocPos::new(0, 0), "b");
            } else {
                let _ = buf.replace_range(DocPos::new(0, 0)..DocPos::new(0, 1), "", DocPos::ZERO);
            }
        });
        let _ = worker.flush_sync(11, &shared, CitationDocConfig::default());
    }
    wait_idle(&worker);

    assert!(
        cache.cited_blocks_len() < 4_150,
        "cited_blocks must prune stale generations instead of growing unboundedly (len={})",
        cache.cited_blocks_len()
    );
    let (live_gen, live_ver) = shared.read(|b| (b.block(0).generation, b.version()));
    assert!(
        cache.block_has_citations(live_gen, 11, live_ver, || false),
        "live cited block generation must survive pruning"
    );

    worker.close_doc(11);
    wait_idle(&worker);
    assert_eq!(
        cache.cited_blocks_len(),
        0,
        "closing the last cited document must evict its generations from cited_blocks"
    );
}

// =========================================================================
// CITE-07: Repeated citations in Footnote mode get distinct inline labels
// =========================================================================

#[test]
fn regression_footnote_mode_repeated_citations_keep_distinct_inline_labels_across_blocks_and_shifts()
{
    let mut lib = HashMap::new();
    lib.insert(
        "smith".to_owned(),
        sample_citation(1, "smith", "Alice Smith", "Book One"),
    );
    lib.insert(
        "jones".to_owned(),
        sample_citation(2, "jones", "Bob Jones", "Book Two"),
    );

    let md = "First [@smith].\n\nSecond [@jones].\n\nThird [@smith].\n\nFourth [@smith] and [@smith].";
    let doc = DocumentBuffer::from_markdown(md);
    let occs = extract_document_citations(&doc);
    assert_eq!(occs.len(), 5);

    let formatted = format_document_citations(
        &occs,
        &lib,
        CitationStyle::ChicagoNotes,
        BibliographyPlacement::Footnote,
    );
    assert_eq!(formatted.inline_labels, vec!["¹", "²", "³", "⁴", "⁵"]);

    let labels = build_inline_labels_map(&occs, &formatted.inline_labels);

    // Each occurrence resolves to its own superscript number, NOT overwritten by "⁵".
    for (i, expected) in ["¹", "²", "³", "⁴", "⁵"].iter().enumerate() {
        let occ = &occs[i];
        assert_eq!(
            resolve_citation_label_at(occ.block_idx, occ.byte_range.start, &occ.items, &labels)
                .as_deref(),
            Some(*expected),
            "occurrence {i} at block {} byte {} must resolve to {expected}",
            occ.block_idx,
            occ.byte_range.start
        );
    }

    // Projecting block 0, block 2, and block 3 (two repeated citations in one block!) renders
    // distinct superscript numbers in DisplayProjection.
    let proj0 = project_block_data_with_offsets(&doc.block(0).data, None, |byte_start, items| {
        resolve_citation_label_at(0, byte_start, items, &labels)
    });
    assert_eq!(proj0.display_text, "First ¹.");

    let proj2 = project_block_data_with_offsets(&doc.block(2).data, None, |byte_start, items| {
        resolve_citation_label_at(2, byte_start, items, &labels)
    });
    assert_eq!(proj2.display_text, "Third ³.");

    let proj3 = project_block_data_with_offsets(&doc.block(3).data, None, |byte_start, items| {
        resolve_citation_label_at(3, byte_start, items, &labels)
    });
    assert_eq!(proj3.display_text, "Fourth ⁴ and ⁵.");

    // Mid-edit fallback: shifted offset still resolves to first occurrence ("¹"), and replacing
    // [@smith] with [@jones] at smith's old offset must NEVER return smith's "¹".
    assert_eq!(
        resolve_citation_label_at(0, 999, &occs[0].items, &labels).as_deref(),
        Some("¹")
    );
    assert_eq!(
        resolve_citation_label_at(
            occs[0].block_idx,
            occs[0].byte_range.start,
            &occs[1].items,
            &labels
        )
        .as_deref(),
        Some("²")
    );

    // Through CitationWorker: inserting a lead block shifts block indices (0->1, 2->3, 3->4)
    // and keeps per-occurrence footnote labels accurate after the fast path.
    let hub = DocumentIndexHub::new();
    let index = Arc::new(ArcSwap::from_pointee(CitationSearchIndex::build(
        lib.into_values().collect(),
    )));
    let cache = Arc::new(SharedCitationCache::new());
    let worker = Arc::new(CitationWorker::spawn(
        Arc::clone(&cache),
        Arc::clone(&index),
        hub.writeback_sender(),
        CitationDocConfig {
            style: CitationStyle::ChicagoNotes,
            placement: BibliographyPlacement::Footnote,
        },
        CitationWorkerHooks::default(),
    ));
    hub.register(Arc::clone(&worker) as Arc<dyn DocIndexSubscriber>);

    let shared = SharedDocument::new(33, doc, Arc::clone(&hub));
    hub.activate_document(33, shared.snapshot(), 0..4);
    wait_idle(&worker);
    for wb in hub.drain_writebacks(16) {
        let _ = shared.apply_writeback(wb);
    }
    wait_idle(&worker);

    shared.edit(EditOrigin::User, |buf| {
        let _ = buf.insert_block(0, BlockData::text("Lead paragraph."), DocPos::ZERO);
    });
    wait_idle(&worker);

    let shifted_labels = cache.inline_labels_for_doc(33);
    let snap = shared.snapshot();
    let shifted_proj1 =
        project_block_data_with_offsets(&snap.block(1).data, None, |byte_start, items| {
            resolve_citation_label_at(1, byte_start, items, &shifted_labels)
        });
    let shifted_proj3 =
        project_block_data_with_offsets(&snap.block(3).data, None, |byte_start, items| {
            resolve_citation_label_at(3, byte_start, items, &shifted_labels)
        });
    let shifted_proj4 =
        project_block_data_with_offsets(&snap.block(4).data, None, |byte_start, items| {
            resolve_citation_label_at(4, byte_start, items, &shifted_labels)
        });
    assert_eq!(shifted_proj1.display_text, "First ¹.");
    assert_eq!(shifted_proj3.display_text, "Third ³.");
    assert_eq!(shifted_proj4.display_text, "Fourth ⁴ and ⁵.");
}

// =========================================================================
// CITE-08: CitationSearchIndex overlay + parallel search differential PBT &
//          CitationStore no-op UPDATE skip + O(labels) domain ignore
// =========================================================================

#[test]
fn regression_citation_store_resync_skips_noop_updates_and_matches_domain_suffixes() {
    let mut store = CitationStore::open_in_memory().expect("open store");
    let bms = vec![
        RawFirefoxBookmark {
            title: "Typography Guide".into(),
            url: "https://books.example.org/typography".into(),
            folder: "Design".into(),
            tags: vec!["type".into()],
            date_added_secs: 1_700_000_000,
        },
        RawFirefoxBookmark {
            title: "Systems Paper".into(),
            url: "https://notexample.org/paper".into(),
            folder: "CS".into(),
            tags: vec![],
            date_added_secs: 1_700_000_100,
        },
    ];
    let hist = vec![RawHistoryEntry {
        url: "https://history.example.net/article".into(),
        title: "History Article".into(),
        visit_count: 4,
        last_visit_secs: 1_710_000_000,
        frecency: 400,
        hidden: false,
        visit_types: Vec::new(),
    }];

    let s1 = store.upsert_firefox_bookmarks(&bms).expect("insert bms");
    assert_eq!(s1.inserted, 2);
    let h1 = store.upsert_history_entries(&hist).expect("insert hist");
    assert_eq!(h1.inserted, 1);

    // Re-syncing identical bookmarks and history MUST skip no-op UPDATEs (`updated == 0`).
    let s2 = store.upsert_firefox_bookmarks(&bms).expect("resync bms");
    assert_eq!(s2.inserted, 0);
    assert_eq!(s2.updated, 0, "unchanged bookmarks must skip SQL UPDATE");

    let h2 = store.upsert_history_entries(&hist).expect("resync hist");
    assert_eq!(h2.inserted, 0);
    assert_eq!(h2.updated, 0, "unchanged history rows must skip SQL UPDATE");

    // Changing one real field triggers exactly one UPDATE.
    let mut bms_changed = bms.clone();
    bms_changed[0].folder = "Craft".into();
    let s3 = store.upsert_firefox_bookmarks(&bms_changed).expect("update bm");
    assert_eq!(s3.updated, 1);

    let mut hist_changed = hist.clone();
    hist_changed[0].visit_count = 5;
    let h3 = store.upsert_history_entries(&hist_changed).expect("update hist");
    assert_eq!(h3.updated, 1);

    // Domain ignore must match exact domain and deep subdomains, NOT suffix-sharing domains.
    store.forget_domain("example.org").expect("forget example.org");
    let after_forget = store
        .upsert_firefox_bookmarks(&[
            RawFirefoxBookmark {
                title: "Exact".into(),
                url: "https://example.org/root".into(),
                folder: String::new(),
                tags: vec![],
                date_added_secs: 1_700_000_000,
            },
            RawFirefoxBookmark {
                title: "Deep Sub".into(),
                url: "https://a.b.example.org/sub".into(),
                folder: String::new(),
                tags: vec![],
                date_added_secs: 1_700_000_000,
            },
            RawFirefoxBookmark {
                title: "Different Domain".into(),
                url: "https://notexample.org/new".into(),
                folder: String::new(),
                tags: vec![],
                date_added_secs: 1_700_000_000,
            },
        ])
        .expect("resync with ignore");
    assert_eq!(after_forget.skipped_ignored, 2);
    assert_eq!(after_forget.inserted, 1);
}

#[test]
fn regression_parallel_search_and_overlay_mutations_match_fresh_build_at_12k_entries() {
    let mut base_entries = Vec::with_capacity(12_000);
    for i in 0..12_000i64 {
        let mut c = sample_citation(
            i + 1,
            &format!("item-{i:05}"),
            if i % 3 == 0 { "Alice Smith" } else { "Bob Jones" },
            &format!("Monograph {i} on Typography and Systems"),
        );
        c.url = format!("https://d{}.example.org/p/{i}", i % 50);
        c.is_bookmark = i % 2 == 0;
        c.source = if i % 2 == 0 {
            SourceKind::Bookmark
        } else {
            SourceKind::History
        };
        c.frecency = 100 + (i % 500);
        base_entries.push(c);
    }

    let mut idx = CitationSearchIndex::build(base_entries.clone());
    let mut ref_entries = base_entries;

    // Apply incremental mutations (must NOT deep-clone 12k base entries).
    let added = sample_citation(99_999, "manual-knuth", "Donald Knuth", "Art of Computer Programming");
    idx = idx.with_added_entry(added.clone());
    ref_entries.push(added);

    let patch = MetadataUpdate {
        title: Some("Special Monograph on Kerning".into()),
        ..Default::default()
    };
    idx = idx.with_patched_key("item-00042", &patch).expect("patch");
    for e in &mut ref_entries {
        if e.cite_key == "item-00042" {
            e.apply_patch(&patch);
        }
    }

    let cited: HashSet<String> = ["item-00042".to_owned(), "manual-knuth".to_owned()]
        .into_iter()
        .collect();
    idx = idx.with_updated_doc_usages("essay.md", &cited);
    for e in &mut ref_entries {
        if cited.contains(&e.cite_key) {
            e.used_in_docs.push("essay.md".to_owned());
            e.used_in_docs.sort();
        }
    }

    idx = idx.with_removed_url("https://d1.example.org/p/1");
    ref_entries.retain(|e| e.url != "https://d1.example.org/p/1");

    let fresh = CitationSearchIndex::build(ref_entries);

    assert_eq!(idx.len(), fresh.len());
    assert_eq!(idx.bookmarks_count(), fresh.bookmarks_count());
    assert_eq!(idx.history_count(), fresh.history_count());
    assert_eq!(
        idx.get_by_key("item-00042").map(|c| c.title.as_str()),
        Some("Special Monograph on Kerning")
    );
    assert_eq!(
        idx.get_by_key("manual-knuth").map(|c| c.used_in_docs.clone()),
        Some(vec!["essay.md".to_owned()])
    );
    assert!(idx.get_by_url("https://d1.example.org/p/1").is_none());

    for filter in [LibraryFilter::All, LibraryFilter::Bookmarks, LibraryFilter::History] {
        for q in ["kerning", "knuth", "monograph 11999", "d7.example.org"] {
            let got: Vec<(String, u32)> = idx
                .search_filtered(q, filter, 15)
                .into_iter()
                .map(|h| (h.cite_key, h.score))
                .collect();
            let expected: Vec<(String, u32)> = fresh
                .search_filtered(q, filter, 15)
                .into_iter()
                .map(|h| (h.cite_key, h.score))
                .collect();
            assert_eq!(
                got, expected,
                "overlay+parallel search diverged from fresh build for query={q:?} filter={filter:?}"
            );
        }
    }
}

#[derive(Debug, Clone)]
enum IndexOp {
    Add(u8, bool),
    Patch(u8, String),
    SetUsages(u8, Vec<u8>),
    RemoveUrl(u8),
    RemoveDomain(u8),
}

fn arb_index_op() -> impl Strategy<Value = IndexOp> {
    prop_oneof![
        (0u8..12, any::<bool>()).prop_map(|(k, bm)| IndexOp::Add(k, bm)),
        (0u8..12, "[a-z ]{3,16}").prop_map(|(k, t)| IndexOp::Patch(k, t)),
        (0u8..3, proptest::collection::vec(0u8..12, 0..5)).prop_map(|(d, ks)| IndexOp::SetUsages(d, ks)),
        (0u8..12).prop_map(IndexOp::RemoveUrl),
        (0u8..4).prop_map(IndexOp::RemoveDomain),
    ]
}

fn make_small_cite(k: u8, is_bm: bool) -> BookmarkCitation {
    let mut c = sample_citation(
        i64::from(k) + 1,
        &format!("k{k}"),
        &format!("Author {k}"),
        &format!("Title {k}"),
    );
    c.url = format!("https://sub{}.d{}.example.org/doc/{k}", k % 2, k % 4);
    c.is_bookmark = is_bm;
    c.source = if is_bm {
        SourceKind::Bookmark
    } else {
        SourceKind::History
    };
    c
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn pbt_search_index_overlay_mutations_match_fresh_build_oracle(
        initial_keys in proptest::collection::btree_set(0u8..10, 0..8),
        ops in proptest::collection::vec(arb_index_op(), 1..20),
    ) {
        let mut ref_entries: Vec<BookmarkCitation> = initial_keys
            .into_iter()
            .map(|k| make_small_cite(k, k % 2 == 0))
            .collect();
        let mut idx = CitationSearchIndex::build(ref_entries.clone());

        for op in ops {
            match op {
                IndexOp::Add(k, bm) => {
                    let c = make_small_cite(k, bm);
                    let url_norm = c.url.trim().trim_end_matches('/').to_owned();
                    let exists = ref_entries.iter().any(|e| {
                        e.cite_key == c.cite_key
                            || e.url.trim().trim_end_matches('/') == url_norm
                    });
                    idx = idx.with_added_entry(c.clone());
                    if !exists {
                        ref_entries.push(c);
                    }
                }
                IndexOp::Patch(k, title) => {
                    let key = format!("k{k}");
                    let patch = MetadataUpdate {
                        title: Some(title),
                        ..Default::default()
                    };
                    if let Some(next) = idx.with_patched_key(&key, &patch) {
                        idx = next;
                        if let Some(e) = ref_entries.iter_mut().find(|e| e.cite_key == key) {
                            e.apply_patch(&patch);
                        }
                    } else {
                        prop_assert!(!ref_entries.iter().any(|e| e.cite_key == key));
                    }
                }
                IndexOp::SetUsages(d, ks) => {
                    let doc_tag = format!("doc{d}.md");
                    let set: HashSet<String> = ks.into_iter().map(|k| format!("k{k}")).collect();
                    idx = idx.with_updated_doc_usages(&doc_tag, &set);
                    for e in &mut ref_entries {
                        let should = set.contains(&e.cite_key);
                        let had = e.used_in_docs.iter().any(|t| t == &doc_tag);
                        if should && !had {
                            e.used_in_docs.push(doc_tag.clone());
                            e.used_in_docs.sort();
                        } else if !should && had {
                            e.used_in_docs.retain(|t| t != &doc_tag);
                        }
                    }
                }
                IndexOp::RemoveUrl(k) => {
                    let url = format!("https://sub{}.d{}.example.org/doc/{k}", k % 2, k % 4);
                    idx = idx.with_removed_url(&url);
                    ref_entries.retain(|e| e.url != url);
                }
                IndexOp::RemoveDomain(d) => {
                    let dom = format!("d{d}.example.org");
                    idx = idx.with_removed_domain(&dom);
                    ref_entries.retain(|e| !domain_matches(&e.url, &dom));
                }
            }

            let oracle = CitationSearchIndex::build(ref_entries.clone());
            prop_assert_eq!(idx.len(), oracle.len());
            prop_assert_eq!(idx.bookmarks_count(), oracle.bookmarks_count());
            prop_assert_eq!(idx.history_count(), oracle.history_count());
            prop_assert_eq!(idx.existing_keys(), oracle.existing_keys());

            let actual_map: BTreeMap<String, (String, Vec<String>)> = idx
                .entries()
                .iter()
                .map(|e| (e.cite_key.clone(), (e.title.clone(), e.used_in_docs.clone())))
                .collect();
            let expected_map: BTreeMap<String, (String, Vec<String>)> = oracle
                .entries()
                .iter()
                .map(|e| (e.cite_key.clone(), (e.title.clone(), e.used_in_docs.clone())))
                .collect();
            prop_assert_eq!(actual_map, expected_map);

            for k in 0u8..12 {
                let key = format!("k{k}");
                prop_assert_eq!(
                    idx.get_by_key(&key).map(|e| (&e.title, &e.used_in_docs)),
                    oracle.get_by_key(&key).map(|e| (&e.title, &e.used_in_docs))
                );
                let url = format!("https://sub{}.d{}.example.org/doc/{k}", k % 2, k % 4);
                prop_assert_eq!(
                    idx.get_by_url(&url).map(|e| &e.cite_key),
                    oracle.get_by_url(&url).map(|e| &e.cite_key)
                );
            }
            for filter in [LibraryFilter::All, LibraryFilter::Bookmarks, LibraryFilter::History] {
                let actual_hits: HashSet<String> = idx
                    .search_filtered("Title", filter, 20)
                    .into_iter()
                    .map(|h| h.cite_key)
                    .collect();
                let expected_hits: HashSet<String> = oracle
                    .search_filtered("Title", filter, 20)
                    .into_iter()
                    .map(|h| h.cite_key)
                    .collect();
                prop_assert_eq!(actual_hits, expected_hits);
            }
        }
    }

    #[test]
    fn pbt_store_ignored_domain_suffix_matches_domain_matches(
        host_labels in proptest::collection::vec("[a-z]{2,6}", 2..5),
        ig_labels in proptest::collection::vec("[a-z]{2,6}", 2..4),
    ) {
        let host = host_labels.join(".");
        let ig = ig_labels.join(".");
        let url = format!("https://{host}/page");
        let expected_ignored = domain_matches(&url, &ig);

        let mut store = CitationStore::open_in_memory().expect("store");
        store.forget_domain(&ig).expect("forget domain");
        let stats = store
            .upsert_firefox_bookmarks(&[RawFirefoxBookmark {
                title: "Test".into(),
                url,
                folder: String::new(),
                tags: vec![],
                date_added_secs: 1_700_000_000,
            }])
            .expect("upsert");
        prop_assert_eq!(stats.skipped_ignored == 1, expected_ignored);
    }
}
