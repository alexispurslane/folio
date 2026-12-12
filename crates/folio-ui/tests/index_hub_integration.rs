//! End-to-end 4-worker integration test proving that a single `SharedDocument::edit` broadcast
//! through `DocumentIndexHub` automatically drives `CitationWorker`, `SpellWorker`,
//! `SearchWorker`, and `HeightConvergenceWorker`, commits persistent `TreeWriteback` batches via
//! O(1) root pointer swaps (with concurrent rebase fallback), and reaches a zero-loop fixed point.

use folio_cite::{BookmarkCitation, CitationKind, CitationStore, SourceKind};
use folio_core::{DocPos, EditOrigin, TreeWriteback};
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::FontLibrary;
use folio_ui::app::{FolioApp, FolioBootConfig, Message};
use std::fs;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use tempfile::tempdir;

fn build_mini_spell_dict() -> Arc<SpellDictionary> {
    let words: Vec<(&str, u64)> = vec![
        ("about", 100),
        ("classic", 90),
        ("craft", 80),
        ("document", 95),
        ("draft", 90),
        ("first", 90),
        ("from", 95),
        ("notes", 85),
        ("opening", 90),
        ("paragraph", 80),
        ("prose", 90),
        ("second", 90),
        ("title", 90),
        ("typography", 95),
        ("writing", 95),
    ];
    Arc::new(SpellDictionary::from_entries(words))
}

fn boot_app_with_seeded_library(initial_md: &str) -> (FolioApp, tempfile::TempDir) {
    let dir = tempdir().expect("tempdir");
    let doc_path = dir.path().join("manuscript.md");
    fs::write(&doc_path, initial_md).expect("write initial md");

    let db_path = dir.path().join("citations.sqlite");
    let mut store = CitationStore::open(&db_path).expect("open sqlite");
    store
        .upsert_manual_citation(&BookmarkCitation {
            id: 0,
            cite_key: "knuth1984".into(),
            url: "https://tug.org/texbook".into(),
            title: "The TeXbook".into(),
            folder: String::new(),
            firefox_tags: vec![],
            authors: vec!["Donald Knuth".into()],
            date: Some("1984".into()),
            accessed_at: "2026-12-10".into(),
            entry_type: CitationKind::Book,
            container_title: None,
            publisher: Some("Addison-Wesley".into()),
            volume: None,
            issue: None,
            pages: None,
            doi: None,
            enriched: true,
            used_in_docs: vec![],
            is_bookmark: true,
            source: SourceKind::Bookmark,
            visit_count: 1,
            last_visit_secs: 0,
            frecency: 0,
        })
        .expect("seed citation");
    drop(store);

    let (app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: FontLibrary::load_default(),
        spell_dict: build_mini_spell_dict(),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![doc_path],
        settings_path: Some(dir.path().join("settings.json")),
        citations_db_path: Some(db_path),
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    (app, dir)
}

fn pump_all_four_workers(app: &mut FolioApp) {
    let deadline = Instant::now() + Duration::from_secs(10);
    for _ in 0..8 {
        while (app.services.citation_worker.has_pending_work()
            || app.services.spell_worker.has_pending_work()
            || app.services.search_worker.has_pending_work()
            || app.services.height_worker.has_pending_work())
            && Instant::now() < deadline
        {
            thread::sleep(Duration::from_millis(2));
        }
        let _ = app.drain_worker_events_sync();
        if !app.services.citation_worker.has_pending_work()
            && !app.services.spell_worker.has_pending_work()
            && !app.services.search_worker.has_pending_work()
            && !app.services.height_worker.has_pending_work()
            && !app.services.index_hub.has_pending_writebacks()
        {
            break;
        }
    }
}

#[test]
fn single_shared_document_edit_drives_all_four_subscribed_workers_without_loops() {
    let (mut app, _dir) =
        boot_app_with_seeded_library("# Draft\n\nOpening paragraph about typography.\n");
    let _ = app.update(Message::OpenSearchPanel { replace: false });
    let _ = app.update(Message::SearchQueryChanged("typography".into()));
    pump_all_four_workers(&mut app);

    let doc_id = app.inspect_ui_state().active_doc_id.expect("active doc");
    let shared_doc = app.documents[&doc_id].doc.clone();

    // Perform ONE pure SharedDocument::edit(EditOrigin::User) — zero manual worker calls!
    shared_doc.edit(EditOrigin::User, |buf| {
        let p = DocPos::new(1, buf.block(1).data.editable_len());
        buf.replace_range(
            p..p,
            " Classic notes from Knuth [@knuth1984] about typography and tehxyz.",
            p,
        );
    });

    pump_all_four_workers(&mut app);

    // 1. CitationWorker formatted [@knuth1984], cached the cited block sparsely, and emitted a
    //    DerivedBibliography TreeWriteback that reconciled the managed bibliography cleanly.
    let cite_out = app.services.citation_cache.doc_output(doc_id.0);
    assert_eq!(cite_out.occurrences.len(), 1);
    assert_eq!(cite_out.occurrences[0].items[0].key, "knuth1984");
    assert!(
        cite_out.inline_labels.contains_key("knuth1984"),
        "inline label for @knuth1984 must populate in SharedCitationCache"
    );
    let (has_bib, block0_gen, block1_gen, settled_version, block1_measured) =
        shared_doc.read(|buf| {
            (
                buf.bibliography_entry_count() > 0,
                buf.block(0).generation,
                buf.block(1).generation,
                buf.version(),
                buf.block(1).height_state.is_measured(),
            )
        });
    assert!(
        has_bib,
        "CitationWorker TreeWriteback must install managed bibliography blocks"
    );
    assert!(
        app.services.citation_cache.block_has_citations(
            block1_gen,
            doc_id.0,
            settled_version,
            || false
        ),
        "sparse citation cache must report cited block 1 as cited without fallback"
    );
    assert!(
        !app.services.citation_cache.block_has_citations(
            block0_gen,
            doc_id.0,
            settled_version,
            || true
        ),
        "sparse citation cache must report uncited heading block 0 as uncited without fallback"
    );

    // 2. SpellWorker received the broadcast AND Knuth via on_cited_authors hook:
    //    capitalized "Knuth" is accepted while real typo "tehxyz" is flagged.
    let issues = app.services.spell_cache.doc_issues();
    let flagged_words: Vec<&str> = issues.iter().map(|i| i.word.as_str()).collect();
    assert!(
        flagged_words.contains(&"tehxyz"),
        "SpellWorker must flag typo 'tehxyz', got {flagged_words:?}"
    );
    assert!(
        !flagged_words.contains(&"Knuth"),
        "cited author 'Knuth' must be accepted by SpellWorker via on_cited_authors hook, got {flagged_words:?}"
    );

    // 3. SearchWorker automatically picked up the second 'typography' occurrence via hub broadcast.
    let search_matches = app.services.search_cache.matches();
    assert_eq!(
        search_matches.len(),
        2,
        "SearchWorker must automatically find both 'typography' hits after broadcast edit"
    );

    // 4. HeightConvergenceWorker measured block 1 and committed via DerivedLayout TreeWriteback.
    assert!(
        block1_measured,
        "HeightConvergenceWorker must measure and write back block 1 height"
    );

    // 5. Fixed-point stability: additional event drains must NOT bump version or trigger extra work.
    for _ in 0..5 {
        let _ = app.drain_worker_events_sync();
    }
    assert_eq!(
        shared_doc.read(|b| b.version()),
        settled_version,
        "hub writebacks must stop at fixed point with zero feedback loops"
    );
}

#[test]
fn concurrent_edit_while_height_writeback_is_in_flight_rebases_without_losing_keystrokes() {
    let (mut app, _dir) =
        boot_app_with_seeded_library("# Title\n\nFirst paragraph.\n\nSecond paragraph.\n");
    pump_all_four_workers(&mut app);

    let doc_id = app.inspect_ui_state().active_doc_id.expect("active doc");
    let shared_doc = app.documents[&doc_id].doc.clone();

    // Capture a stale snapshot before the user types, then build a persistent height writeback
    // off that base snapshot for both block 1 (which the user will edit) and block 2 (untouched).
    let base_snap = shared_doc.snapshot();
    let gen1 = base_snap.block(1).generation;
    let gen2 = base_snap.block(2).generation;
    let entries = vec![
        folio_core::MeasuredHeightEntry {
            block_idx: 1,
            generation: gen1,
            height_px: 111.0,
        },
        folio_core::MeasuredHeightEntry {
            block_idx: 2,
            generation: gen2,
            height_px: 222.0,
        },
    ];
    let (candidate_tree, _) = base_snap
        .tree()
        .with_batch_heights(&entries)
        .expect("batch heights must update candidate tree");
    let wb = TreeWriteback::heights(doc_id.0, &base_snap, Some(candidate_tree), entries);

    // User concurrently inserts a new paragraph at block 1 and edits old block 1 (now block 2).
    shared_doc.edit(EditOrigin::User, |buf| {
        let _ = buf.insert_block(
            1,
            folio_core::BlockData::Text {
                text: "Inserted by user mid-flight.".into(),
            },
            DocPos::new(1, 0),
        );
        let p = DocPos::new(2, buf.block(2).data.editable_len());
        let _ = buf.replace_range(p..p, " Edited!", p);
    });

    // Submit the stale writeback onto the hub and drain via pushed WorkerEvent::WritebackReady.
    let _ = app.services.index_hub.writeback_sender().send(wb);
    let _ = app.drain_worker_events_sync();

    shared_doc.read(|buf| {
        assert_eq!(buf.block_text(1), "Inserted by user mid-flight.");
        assert_eq!(buf.block_text(2), "First paragraph. Edited!");
        assert_eq!(buf.block_text(3), "Second paragraph.");
        // Block 2 (originally block 1) changed generation so stale 111.0 must NOT apply.
        assert_ne!(
            buf.block(2).height_state,
            folio_core::HeightState::Measured(111.0)
        );
        // Block 3 (originally block 2) shifted +1 and kept gen2, so 222.0 MUST rebase cleanly!
        assert_eq!(
            buf.block(3).height_state,
            folio_core::HeightState::Measured(222.0)
        );
    });
}
