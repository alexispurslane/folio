use folio_core::{
    DocIndexSubscriber, DocPos, DocumentBuffer, DocumentIndexHub, EditOrigin, SharedDocument,
};
use folio_spell::{SharedSpellCache, SpellDictionary, SpellWorker};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn wait_idle(worker: &SpellWorker) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while worker.has_pending_work() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!worker.has_pending_work(), "spell worker did not settle");
}

#[test]
fn spell_worker_subscribes_to_document_hub_and_reacts_to_cited_authors_and_enabled() {
    let dict = Arc::new(SpellDictionary::from_entries([
        ("hello", 100),
        ("world", 100),
        ("paper", 100),
    ]));
    let cache = Arc::new(SharedSpellCache::new());
    let worker = Arc::new(SpellWorker::spawn(dict, Arc::clone(&cache)));

    let hub = DocumentIndexHub::new();
    hub.register(Arc::clone(&worker) as Arc<dyn DocIndexSubscriber>);

    let shared = SharedDocument::new(
        1,
        DocumentBuffer::from_markdown("hello world"),
        Arc::clone(&hub),
    );
    hub.activate_document(1, shared.snapshot(), 0..1);
    wait_idle(&worker);
    assert!(cache.doc_issues().is_empty());

    // Edit adds an unknown capitalized surname without any manual submit() call.
    shared.edit(EditOrigin::User, |doc| {
        doc.insert_text(DocPos::new(0, 11), " Knuth");
    });
    wait_idle(&worker);
    assert_eq!(cache.doc_issues().len(), 1);
    assert_eq!(cache.doc_issues()[0].word, "Knuth");

    // Updating cited authors reruns against the held snapshot and clears the issue.
    let mut authors = HashSet::new();
    authors.insert("knuth".to_owned());
    worker.set_cited_authors(Arc::new(authors));
    wait_idle(&worker);
    assert!(cache.doc_issues().is_empty());

    // Disabling spellcheck clears outputs immediately on next edit.
    shared.edit(EditOrigin::User, |doc| {
        doc.insert_text(DocPos::new(0, 17), " zzzbad");
    });
    wait_idle(&worker);
    assert_eq!(cache.doc_issues().len(), 1);

    worker.set_enabled(false);
    wait_idle(&worker);
    assert!(cache.doc_issues().is_empty());
}

#[test]
fn spell_worker_set_on_published_fires_with_doc_id_and_revision_and_stays_silent_when_unset() {
    let dict = Arc::new(SpellDictionary::from_entries([
        ("hello", 100),
        ("world", 100),
    ]));
    let cache = Arc::new(SharedSpellCache::new());
    let worker = Arc::new(SpellWorker::spawn(dict, Arc::clone(&cache)));

    let hub = DocumentIndexHub::new();
    hub.register(Arc::clone(&worker) as Arc<dyn DocIndexSubscriber>);

    let shared = SharedDocument::new(
        7,
        DocumentBuffer::from_markdown("hello world"),
        Arc::clone(&hub),
    );
    // Unset callback: activation settles cleanly without panicking.
    hub.activate_document(7, shared.snapshot(), 0..1);
    wait_idle(&worker);
    let rev_before = cache.revision();
    assert!(rev_before > 0);

    // Register push callback and verify exact (doc_id, revision) on incremental edit and disable.
    let (tx, rx) = std::sync::mpsc::channel::<(u64, u64)>();
    worker.set_on_published(Arc::new(move |doc_id, rev| {
        let _ = tx.send((doc_id, rev));
    }));

    shared.edit(EditOrigin::User, |doc| {
        doc.insert_text(DocPos::new(0, 11), " zzztypo");
    });
    let (doc_id, rev_edit) = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("on_published must fire promptly after spell edit");
    assert_eq!(doc_id, 7);
    assert!(rev_edit > rev_before);
    wait_idle(&worker);
    assert_eq!(cache.doc_issues().len(), 1);

    worker.set_enabled(false);
    let (doc_id_disable, rev_disable) = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("on_published must fire promptly after disabling spellcheck");
    assert_eq!(doc_id_disable, 7);
    assert!(rev_disable > rev_edit);
    assert!(cache.doc_issues().is_empty());
}

#[test]
fn spell_worker_incremental_clean_edit_updates_cache_without_spurious_on_published_wakeup() {
    let dict = Arc::new(SpellDictionary::from_entries([
        ("hello", 100),
        ("world", 100),
    ]));
    let cache = Arc::new(SharedSpellCache::new());
    let worker = Arc::new(SpellWorker::spawn(dict, Arc::clone(&cache)));

    let hub = DocumentIndexHub::new();
    hub.register(Arc::clone(&worker) as Arc<dyn DocIndexSubscriber>);

    let shared = SharedDocument::new(
        11,
        DocumentBuffer::from_markdown("hello world"),
        Arc::clone(&hub),
    );
    hub.activate_document(11, shared.snapshot(), 0..1);
    wait_idle(&worker);

    let (tx, rx) = std::sync::mpsc::channel::<(u64, u64)>();
    worker.set_on_published(Arc::new(move |doc_id, rev| {
        let _ = tx.send((doc_id, rev));
    }));

    // Editing with a valid word leaves doc_issues unchanged -> updates minimap/ngrams without waking UI.
    shared.edit(EditOrigin::User, |doc| {
        doc.insert_text(DocPos::new(0, 11), " hello");
    });
    wait_idle(&worker);
    assert!(cache.incremental_patch_count() >= 1);
    assert_eq!(cache.minimap().blocks[0].words.len(), 3);
    assert_eq!(cache.ngrams().bigram_followers("world"), vec!["hello"]);
    assert!(
        rx.try_recv().is_err(),
        "zero-issue-change incremental spell edit must not emit spurious on_published wakeup"
    );

    // Introducing a real misspelling must still wake UI promptly.
    shared.edit(EditOrigin::User, |doc| {
        let end = doc.block_text_len(0);
        doc.insert_text(DocPos::new(0, end), " zzztypo");
    });
    let (doc_id, _rev) = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("real spelling issue must still fire on_published");
    assert_eq!(doc_id, 11);
    wait_idle(&worker);
    assert_eq!(cache.doc_issues().len(), 1);
}

#[test]
fn spell_worker_incremental_edit_on_block_with_existing_misspelling_fires_on_published() {
    let dict = Arc::new(SpellDictionary::from_entries([
        ("hello", 100),
        ("world", 100),
    ]));
    let cache = Arc::new(SharedSpellCache::new());
    let worker = Arc::new(SpellWorker::spawn(dict, Arc::clone(&cache)));

    let hub = DocumentIndexHub::new();
    hub.register(Arc::clone(&worker) as Arc<dyn DocIndexSubscriber>);

    let shared = SharedDocument::new(
        13,
        DocumentBuffer::from_markdown("teh hello"),
        Arc::clone(&hub),
    );
    hub.activate_document(13, shared.snapshot(), 0..1);
    wait_idle(&worker);
    assert_eq!(cache.doc_issues().len(), 1);
    assert_eq!(cache.doc_issues()[0].raw_range, 0..3);
    assert_eq!(cache.doc_issues()[0].word, "teh");

    let (tx, rx) = std::sync::mpsc::channel::<(u64, u64)>();
    worker.set_on_published(Arc::new(move |doc_id, rev| {
        let _ = tx.send((doc_id, rev));
    }));

    // Editing the tail of a block that already has an earlier misspelling bumps block.generation
    // without changing doc_issues; SpellWorker must still fire on_published so the UI redraws the
    // restored squiggle under "teh".
    shared.edit(EditOrigin::User, |doc| {
        doc.insert_text(DocPos::new(0, 9), " world");
    });
    let (doc_id, _rev) = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("editing a block with an existing misspelling must fire on_published");
    assert_eq!(doc_id, 13);
    wait_idle(&worker);

    let new_gen = shared.read(|d| d.block(0).generation);
    let spans = cache
        .block_spans(new_gen, worker.dict_epoch())
        .expect("new block generation must be populated in spell cache");
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0].raw_range, 0..3);
    assert_eq!(spans[0].word, "teh");
}

#[test]
fn spell_worker_fix_all_emits_progress_and_ready_in_reverse_order_and_respects_cancel() {
    use folio_spell::{DocSpellIssue, FixAllRequest, SpellFixAllEvent};

    let dict = Arc::new(SpellDictionary::from_entries([
        ("philosophy", 100),
        ("epistemology", 100),
        ("and", 100),
    ]));
    let cache = Arc::new(SharedSpellCache::new());
    let worker = Arc::new(SpellWorker::spawn(dict, Arc::clone(&cache)));
    let hub = DocumentIndexHub::new();
    hub.register(Arc::clone(&worker) as Arc<dyn DocIndexSubscriber>);

    let mut md = String::new();
    for _ in 0..80 {
        md.push_str("philosohy and epistmology.\n\n");
    }
    let shared = SharedDocument::new(9, DocumentBuffer::from_markdown(&md), Arc::clone(&hub));
    hub.activate_document(9, shared.snapshot(), 0..20);
    wait_idle(&worker);

    let issues = (*cache.doc_issues()).clone();
    assert_eq!(issues.len(), 160, "expected 160 spelling issues across 80 blocks");

    let (tx, rx) = std::sync::mpsc::channel::<SpellFixAllEvent>();
    worker.set_on_fix_all_event(Arc::new(move |ev| {
        let _ = tx.send(ev);
    }));

    let snap = shared.snapshot();
    let job_id = worker.next_fix_all_job_id();
    assert_eq!(job_id, 1, "first Fix All job_id must start at 1");
    // Append a stale/mismatched issue that must be skipped against snapshot verification.
    let mut with_stale = issues.clone();
    with_stale.push(DocSpellIssue::spelling(0, 0..9, "notthere!".to_owned()));

    worker.submit_fix_all(FixAllRequest {
        job_id,
        doc_id: 9,
        doc_version: snap.version,
        snapshot: snap.clone(),
        issues: with_stale,
    });
    wait_idle(&worker);

    let mut progress_counts = Vec::new();
    let mut ready_event = None;
    while let Ok(ev) = rx.try_recv() {
        match ev {
            SpellFixAllEvent::Progress {
                job_id: jid,
                completed,
                total,
            } => {
                assert_eq!(jid, job_id);
                assert_eq!(total, 161);
                assert!(completed > 0 && completed <= total);
                progress_counts.push(completed);
            }
            SpellFixAllEvent::Ready {
                job_id: jid,
                doc_id,
                doc_version,
                replacements,
            } => {
                assert_eq!(jid, job_id);
                assert_eq!(doc_id, 9);
                assert_eq!(doc_version, snap.version);
                ready_event = Some(replacements);
            }
        }
    }
    assert_eq!(
        progress_counts,
        vec![64],
        "expected exactly one initial throttled Progress event at 64 issues"
    );
    let replacements = ready_event.expect("expected Ready event");
    assert_eq!(
        replacements.len(),
        160,
        "stale issue must be skipped while all 160 real issues resolve"
    );
    // Reverse order check: within block 0, the later range comes before the earlier range.
    let block0: Vec<_> = replacements.iter().filter(|(b, _, _)| *b == 0).collect();
    assert_eq!(block0.len(), 2);
    assert!(
        block0[0].1.start > block0[1].1.start,
        "replacements in the same block must be in descending offset order for apply_text_replacements"
    );

    // Apply atomically and verify every block is fixed.
    shared.edit(EditOrigin::User, |doc| {
        doc.apply_text_replacements(&replacements, DocPos::new(0, 0));
    });
    assert_eq!(
        shared.read(|d| d.block_text(0).into_owned()),
        "philosophy and epistemology."
    );
}

#[test]
fn spell_worker_fix_all_cancels_on_edit_or_doc_switch_but_not_viewport_scroll() {
    use folio_spell::{DocSpellIssue, FixAllRequest, SpellFixAllEvent};

    let dict = Arc::new(SpellDictionary::from_entries([
        ("philosophy", 100),
        ("epistemology", 100),
        ("and", 100),
    ]));
    let cache = Arc::new(SharedSpellCache::new());
    let worker = Arc::new(SpellWorker::spawn(dict, Arc::clone(&cache)));
    let hub = DocumentIndexHub::new();
    hub.register(Arc::clone(&worker) as Arc<dyn DocIndexSubscriber>);

    let (tx, rx) = std::sync::mpsc::channel::<SpellFixAllEvent>();
    worker.set_on_fix_all_event(Arc::new(move |ev| {
        let _ = tx.send(ev);
    }));

    // Small batch (<= 64 issues) completes cleanly with zero Progress events,
    // and viewport-only updates on the same (doc_id, version) must not cancel it.
    let small_doc = SharedDocument::new(
        11,
        DocumentBuffer::from_markdown("philosohy and epistmology."),
        Arc::clone(&hub),
    );
    hub.activate_document(11, small_doc.snapshot(), 0..1);
    wait_idle(&worker);
    let small_snap = small_doc.snapshot();
    let small_job = worker.next_fix_all_job_id();
    assert_eq!(small_job, 1);
    worker.submit_fix_all(FixAllRequest {
        job_id: small_job,
        doc_id: 11,
        doc_version: small_snap.version,
        snapshot: small_snap.clone(),
        issues: (*cache.doc_issues()).clone(),
    });
    hub.set_active_viewport(0..1);
    wait_idle(&worker);
    let mut small_progress = 0usize;
    let mut small_ready = false;
    while let Ok(ev) = rx.try_recv() {
        match ev {
            SpellFixAllEvent::Progress { job_id: jid, .. } if jid == small_job => {
                small_progress += 1;
            }
            SpellFixAllEvent::Ready { job_id: jid, .. } if jid == small_job => {
                small_ready = true;
            }
            _ => {}
        }
    }
    assert_eq!(small_progress, 0, "small batch must not emit Progress");
    assert!(
        small_ready,
        "viewport-only event on same doc_id and version must not cancel Fix All"
    );

    // Build a large batch so explicit cancel, same-doc edit, and active-doc switch
    // all abort before Ready is emitted.
    let mut big_md = String::new();
    for i in 0..400 {
        big_md.push_str(&format!("philosohy{i} epistmology{i}.\n\n"));
    }
    let big_doc = SharedDocument::new(10, DocumentBuffer::from_markdown(&big_md), Arc::clone(&hub));
    hub.activate_document(10, big_doc.snapshot(), 0..20);
    wait_idle(&worker);
    let big_issues: Vec<DocSpellIssue> = (0..400)
        .map(|b| {
            let word = format!("philosohy{b}");
            let len = word.len();
            DocSpellIssue::spelling(b, 0..len, word)
        })
        .collect();

    let cancel_job = worker.next_fix_all_job_id();
    assert_eq!(cancel_job, 2);
    let big_snap = big_doc.snapshot();
    worker.submit_fix_all(FixAllRequest {
        job_id: cancel_job,
        doc_id: 10,
        doc_version: big_snap.version,
        snapshot: big_snap.clone(),
        issues: big_issues.clone(),
    });
    worker.cancel_fix_all();
    wait_idle(&worker);

    let edit_cancel_job = worker.next_fix_all_job_id();
    assert_eq!(edit_cancel_job, 3);
    worker.submit_fix_all(FixAllRequest {
        job_id: edit_cancel_job,
        doc_id: 10,
        doc_version: big_snap.version,
        snapshot: big_snap.clone(),
        issues: big_issues.clone(),
    });
    big_doc.edit(EditOrigin::User, |doc| {
        doc.insert_text(DocPos::new(0, 0), "x");
    });
    wait_idle(&worker);

    let other_doc = SharedDocument::new(
        12,
        DocumentBuffer::from_markdown("other doc"),
        Arc::clone(&hub),
    );
    other_doc.edit(EditOrigin::User, |doc| {
        doc.insert_text(DocPos::new(0, 0), "y");
    });
    let big_snap_v1 = big_doc.snapshot();
    assert_eq!(big_snap_v1.version, other_doc.snapshot().version);
    let switch_cancel_job = worker.next_fix_all_job_id();
    assert_eq!(switch_cancel_job, 4);
    worker.submit_fix_all(FixAllRequest {
        job_id: switch_cancel_job,
        doc_id: 10,
        doc_version: big_snap_v1.version,
        snapshot: big_snap_v1,
        issues: big_issues,
    });
    hub.activate_document(12, other_doc.snapshot(), 0..1);
    wait_idle(&worker);

    let mut ready_after_cancel = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        if let SpellFixAllEvent::Ready { job_id: jid, .. } = ev
            && [cancel_job, edit_cancel_job, switch_cancel_job].contains(&jid)
        {
            ready_after_cancel.push(jid);
        }
    }
    assert!(
        ready_after_cancel.is_empty(),
        "cancelled Fix All jobs must not emit Ready, got {ready_after_cancel:?}"
    );
}

#[test]
fn regression_set_cited_authors_for_doc_ignores_inactive_doc_and_preserves_dict_epoch_under_contention()
{
    let dict = Arc::new(SpellDictionary::from_entries([
        ("hello", 100),
        ("world", 100),
        ("paper", 100),
    ]));
    let cache = Arc::new(SharedSpellCache::new());
    let worker = Arc::new(SpellWorker::spawn(dict, Arc::clone(&cache)));
    let hub = DocumentIndexHub::new();
    hub.register(Arc::clone(&worker) as Arc<dyn DocIndexSubscriber>);

    let doc1 = SharedDocument::new(
        1,
        DocumentBuffer::from_markdown("hello Knuth alphaerr"),
        Arc::clone(&hub),
    );
    let doc2 = SharedDocument::new(
        2,
        DocumentBuffer::from_markdown("world Turing betaerr"),
        Arc::clone(&hub),
    );

    hub.activate_document(2, doc2.snapshot(), 0..1);
    wait_idle(&worker);
    let epoch_before = worker.dict_epoch();
    let rev_before = cache.revision();

    // Stale cited-author update for inactive doc 1 must be ignored atomically.
    let knuth: Arc<HashSet<String>> = Arc::new(["knuth".to_owned()].into_iter().collect());
    worker.set_cited_authors_for_doc(1, Arc::clone(&knuth));
    wait_idle(&worker);
    assert_eq!(
        worker.dict_epoch(),
        epoch_before,
        "stale doc_id cited-author update must not bump dict_epoch"
    );
    assert_eq!(cache.revision(), rev_before);

    // Hammer concurrent active switches, cited-author updates, personal dict updates, and toggles.
    let worker_a = Arc::clone(&worker);
    let worker_b = Arc::clone(&worker);
    let t_authors = std::thread::spawn(move || {
        for i in 0..80 {
            let mut set = HashSet::new();
            if i % 2 == 0 {
                set.insert("knuth".to_owned());
            } else {
                set.insert("turing".to_owned());
            }
            worker_a.set_cited_authors_for_doc(if i % 2 == 0 { 1 } else { 2 }, Arc::new(set));
        }
    });
    let t_toggles = std::thread::spawn(move || {
        for i in 0..80 {
            worker_b.set_enabled(i % 2 == 0);
            let mut p = HashSet::new();
            if i % 3 == 0 {
                p.insert(format!("custom{i}"));
            }
            worker_b.set_personal(Arc::new(p));
        }
    });
    for i in 0..80 {
        if i % 2 == 0 {
            hub.activate_document(1, doc1.snapshot(), 0..1);
        } else {
            hub.activate_document(2, doc2.snapshot(), 0..1);
        }
    }
    t_authors.join().expect("authors thread");
    t_toggles.join().expect("toggles thread");

    // Settle onto a known final state: doc 2 active, enabled = true, Turing cited.
    worker.set_enabled(true);
    hub.activate_document(2, doc2.snapshot(), 0..1);
    let turing: Arc<HashSet<String>> = Arc::new(["turing".to_owned()].into_iter().collect());
    worker.set_cited_authors_for_doc(2, turing);
    wait_idle(&worker);

    let block0_gen = doc2.read(|b| b.block(0).generation);
    let spans = cache
        .block_spans(block0_gen, worker.dict_epoch())
        .expect("current dict_epoch must remain cached in SharedSpellCache after contention");
    let words: Vec<&str> = spans.iter().map(|s| s.word.as_str()).collect();
    assert_eq!(words, vec!["betaerr"]);
    let doc_words: Vec<String> = cache.doc_issues().iter().map(|i| i.word.clone()).collect();
    assert_eq!(doc_words, vec!["betaerr".to_owned()]);

    // Disabling spellcheck must always clear outputs cleanly without zombie issues.
    worker.set_enabled(false);
    wait_idle(&worker);
    assert!(cache.doc_issues().is_empty());
}

#[test]
fn regression_spell_worker_repopulates_all_blocks_after_span_cache_overflow_reset() {
    let dict = Arc::new(SpellDictionary::from_entries([
        ("hello", 100),
        ("world", 100),
    ]));
    // Small floor capacity (64) lets 65 edits trigger the exact same overflow reset as 65,537
    // keystrokes in production.
    let cache = Arc::new(SharedSpellCache::with_capacity(64));
    let worker = Arc::new(SpellWorker::spawn(dict, Arc::clone(&cache)));
    let hub = DocumentIndexHub::new();
    hub.register(Arc::clone(&worker) as Arc<dyn DocIndexSubscriber>);

    let md = (0..10)
        .map(|i| {
            let suffix = (b'a' + i as u8) as char;
            format!("hello zzzerr{suffix} world")
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    let shared = SharedDocument::new(21, DocumentBuffer::from_markdown(&md), Arc::clone(&hub));
    hub.activate_document(21, shared.snapshot(), 0..2);
    wait_idle(&worker);

    let epoch = worker.dict_epoch();
    let unedited_gens: Vec<u64> = shared.read(|d| (1..10).map(|i| d.block(i).generation).collect());
    for (idx, &block_gen) in unedited_gens.iter().enumerate() {
        let spans = cache.block_spans(block_gen, epoch).unwrap_or_else(|| {
            panic!("block {} must be cached after initial sweep", idx + 1)
        });
        assert_eq!(spans.len(), 1);
    }
    let sweeps_before = cache.full_sweep_count();

    // Edit block 0 repeatedly so dead generations exceed the 64-entry cap on the same dict_epoch.
    for step in 0..65 {
        shared.edit(EditOrigin::User, |doc| {
            let end = doc.block_text_len(0);
            if step % 2 == 0 {
                doc.insert_text(DocPos::new(0, end), " hello");
            } else {
                doc.replace_range(
                    DocPos::new(0, end - 6)..DocPos::new(0, end),
                    "",
                    DocPos::new(0, end - 6),
                );
            }
        });
        wait_idle(&worker);
    }

    assert!(
        cache.full_sweep_count() > sweeps_before,
        "span cache overflow reset must fall back to a full sweep instead of incremental patch"
    );
    for (idx, &block_gen) in unedited_gens.iter().enumerate() {
        let suffix = (b'a' + (idx + 1) as u8) as char;
        let spans = cache.block_spans(block_gen, epoch).unwrap_or_else(|| {
            panic!(
                "unedited block {} lost its cached spell spans after overflow reset",
                idx + 1
            )
        });
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].word, format!("zzzerr{suffix}"));
    }
}

#[test]
fn regression_conc14_minimap_boundary_across_1024_blocks() {
    let dict = Arc::new(SpellDictionary::from_entries([
        ("hello", 100),
        ("world", 100),
    ]));
    let cache = Arc::new(SharedSpellCache::new());
    let worker = Arc::new(SpellWorker::spawn(dict, Arc::clone(&cache)));
    let hub = DocumentIndexHub::new();
    hub.register(Arc::clone(&worker) as Arc<dyn DocIndexSubscriber>);

    let md = (0..1_025)
        .map(|i| format!("hello world {i}"))
        .collect::<Vec<_>>()
        .join("\n\n");
    let shared = SharedDocument::new(31, DocumentBuffer::from_markdown(&md), Arc::clone(&hub));
    hub.activate_document(31, shared.snapshot(), 0..20);
    wait_idle(&worker);
    assert!(
        cache.minimap().blocks.is_empty(),
        "1,025-block document exceeds MAX_LEGACY_MINIMAP_BLOCKS so minimap starts empty"
    );

    // Cross downward from 1,025 -> 1,024 blocks via incremental delete at index 100.
    shared.edit(EditOrigin::User, |doc| {
        doc.delete_block(100, DocPos::new(100, 0));
    });
    assert_eq!(shared.read(DocumentBuffer::block_count), 1_024);
    wait_idle(&worker);
    assert_eq!(
        cache.minimap().blocks.len(),
        1_024,
        "crossing downward into <= 1,024 blocks must rebuild the full 1,024-block minimap"
    );

    // Cross upward from 1,024 -> 1,025 blocks via incremental insert at index 100.
    shared.edit(EditOrigin::User, |doc| {
        doc.insert_block(
            100,
            folio_core::BlockData::Text {
                text: "hello world".into(),
            },
            DocPos::new(100, 0),
        );
    });
    assert_eq!(shared.read(DocumentBuffer::block_count), 1_025);
    wait_idle(&worker);
    assert!(
        cache.minimap().blocks.is_empty(),
        "crossing upward past 1,024 blocks must clear stale minimap"
    );
}

#[test]
fn regression_conc11_spell_worker_drop_cancels_and_joins_promptly() {
    let dict = Arc::new(SpellDictionary::from_entries([("hello", 100)]));
    let cache = Arc::new(SharedSpellCache::new());
    let worker = SpellWorker::spawn(dict, Arc::clone(&cache));
    let md = (0..2_000)
        .map(|i| format!("hello zzzmisspelled{i} world"))
        .collect::<Vec<_>>()
        .join("\n\n");
    let doc = DocumentBuffer::from_markdown(&md);
    worker.submit(folio_spell::SpellJob {
        snapshot: doc.snapshot(),
        viewport_blocks: 0..20,
        dict_epoch: 1,
        personal: Arc::new(std::collections::HashSet::new()),
        session_ignore: Arc::new(std::collections::HashSet::new()),
        cited_authors: Arc::new(std::collections::HashSet::new()),
        enabled: true,
    });
    assert!(Arc::strong_count(&cache) >= 2);
    drop(worker);
    assert_eq!(
        Arc::strong_count(&cache),
        1,
        "dropping SpellWorker must cancel and join its background thread before returning"
    );
}
