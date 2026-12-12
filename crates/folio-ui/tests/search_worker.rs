use folio_core::{
    BlockKindMask, DocPos, DocumentBuffer, SearchIgnoreSet, SearchQuery,
    apply_precomputed_replacements, find_document_matches, replace_all_search_matches,
};
use folio_ui::{BlockMatchRun, ReplaceAllRequest, SearchRequest, SearchWorker, SharedSearchCache};
use std::sync::Arc;

fn build_large_doc(blocks: usize) -> DocumentBuffer {
    let mut md = String::with_capacity(blocks * 64);
    for i in 0..blocks {
        if i % 200 == 0 {
            md.push_str(&format!("# Chapter {}\n\n", i / 200 + 1));
        } else if i % 7 == 0 {
            md.push_str(&format!(
                "Cat watches block {i} while cat and CAT track ref {i}-alpha.\n\n"
            ));
        } else {
            md.push_str(&format!(
                "Ordinary prose paragraph {i} about phenomenology and structure.\n\n"
            ));
        }
    }
    DocumentBuffer::from_markdown(&md)
}

#[test]
fn parallel_search_worker_matches_reference_oracle_across_twenty_thousand_blocks() {
    let doc = build_large_doc(20_000);
    let query = SearchQuery {
        pattern: r"\bcat\b".into(),
        replacement: "hound".into(),
        regex_mode: true,
        exact_case: false,
        block_kind_mask: BlockKindMask::ALL,
    };
    let ignores = Arc::new(SearchIgnoreSet::default());
    let expected = find_document_matches(&doc, &query, &ignores).expect("oracle");

    let cache = Arc::new(SharedSearchCache::new());
    let worker = SearchWorker::spawn(Arc::clone(&cache));
    worker.submit_search(SearchRequest {
        doc_id: 1,
        doc_version: doc.version(),
        query_epoch: 1,
        replacement_epoch: 1,
        snapshot: doc.snapshot(),
        viewport_blocks: 0..40,
        query: query.clone(),
        ignores: Arc::clone(&ignores),
        replace_mode: false,
    });
    // Phase 1 viewport spans must be published immediately while Phase 2 scans off-thread.
    let immediate = cache.matches();
    assert!(
        !immediate.is_empty(),
        "viewport-first Phase 1 must publish immediate matches"
    );
    assert_eq!(
        cache.cached_replacement_block_count(),
        0,
        "Find-only mode must allocate zero replacement cache entries"
    );

    worker.wait_idle();
    let meta = cache.meta();
    assert!(!meta.scanning);
    assert!(!meta.replacements_ready);

    let spans = cache.matches();
    let runs = cache.block_runs();
    assert_eq!(spans.len(), expected.len());
    for (sp, exp) in spans.iter().zip(expected.iter()) {
        assert_eq!(sp.block_idx as usize, exp.block_idx);
        assert_eq!(sp.raw_range(), exp.raw_range);
    }

    // Verify sparse BlockMatchRun index binary search and range_summary match exact counts.
    let first_match_block = expected[0].block_idx;
    let run = BlockMatchRun::find(&runs, first_match_block).expect("run for first matched block");
    assert_eq!(run.count, 3);
    let (total_in_doc, first_idx) = BlockMatchRun::range_summary(&runs, 0..doc.block_count());
    assert_eq!(total_in_doc, expected.len());
    assert_eq!(first_idx, Some(0));
}

#[test]
fn single_block_edit_reuses_cached_generations_and_replacement_edit_preserves_spans() {
    let mut doc = build_large_doc(1_200);
    let query = SearchQuery {
        pattern: r"(\d+)-([a-z]+)".into(),
        replacement: "$2(#$1)".into(),
        regex_mode: true,
        exact_case: false,
        block_kind_mask: BlockKindMask::ALL,
    };
    let ignores = Arc::new(SearchIgnoreSet::default());

    let cache = Arc::new(SharedSearchCache::new());
    let worker = SearchWorker::spawn(Arc::clone(&cache));

    // 1. Initial scan in Find mode populates generation-keyed span cache, 0 replacement entries.
    worker.submit_search(SearchRequest {
        doc_id: 7,
        doc_version: doc.version(),
        query_epoch: 10,
        replacement_epoch: 1,
        snapshot: doc.snapshot(),
        viewport_blocks: 0..20,
        query: query.clone(),
        ignores: Arc::clone(&ignores),
        replace_mode: false,
    });
    worker.wait_idle();
    let initial_spans = cache.matches();
    let cached_before = cache.cached_span_block_count();
    assert_eq!(cached_before, doc.block_count());
    assert_eq!(cache.cached_replacement_block_count(), 0);

    // 2. Switching to Replace mode and changing replacement template bumps replacement_epoch ONLY:
    //    match spans pointer stays intact (no re-scan), and replacements warm for matched blocks only.
    let mut repl_query = query.clone();
    repl_query.replacement = "ITEM_$1_$2".into();
    worker.submit_search(SearchRequest {
        doc_id: 7,
        doc_version: doc.version(),
        query_epoch: 10,
        replacement_epoch: 2,
        snapshot: doc.snapshot(),
        viewport_blocks: 0..20,
        query: repl_query.clone(),
        ignores: Arc::clone(&ignores),
        replace_mode: true,
    });
    worker.wait_idle();
    assert!(
        Arc::ptr_eq(&initial_spans, &cache.matches()),
        "editing replacement template must NOT recompute or replace match spans"
    );
    assert!(cache.meta().replacements_ready);
    let runs = cache.block_runs();
    assert_eq!(cache.cached_replacement_block_count(), runs.len());
    let first_block = doc.block(runs[0].block_idx as usize);
    let cached_first_repl = cache
        .cached_replacement(first_block.generation, 10, 2, 0)
        .expect("warmed replacement for matched block");
    assert!(cached_first_repl.starts_with("ITEM_"));

    // 3. Edit ONE block while keeping query_epoch = 10: only that 1 new generation enters span cache.
    let edit_block = 5usize;
    let end_col = doc.block_text_len(edit_block);
    doc.replace_range(
        DocPos::new(edit_block, end_col)..DocPos::new(edit_block, end_col),
        " 99999-zeta",
        DocPos::new(edit_block, end_col),
    );
    worker.submit_search(SearchRequest {
        doc_id: 7,
        doc_version: doc.version(),
        query_epoch: 10,
        replacement_epoch: 2,
        snapshot: doc.snapshot(),
        viewport_blocks: 0..20,
        query: repl_query.clone(),
        ignores: Arc::clone(&ignores),
        replace_mode: true,
    });
    worker.wait_idle();
    assert_eq!(cache.matches().len(), initial_spans.len() + 1);
    assert_eq!(
        cache.cached_span_block_count(),
        cached_before + 1,
        "editing 1 block must add only 1 new generation to the span cache"
    );
}

#[test]
fn async_replace_all_produces_exact_oracle_document_and_supports_cancellation() {
    let mut doc_worker = build_large_doc(2_500);
    let mut doc_oracle = doc_worker.clone();
    let query = SearchQuery {
        pattern: r"\bcat\b".into(),
        replacement: "hound".into(),
        regex_mode: true,
        exact_case: false,
        block_kind_mask: BlockKindMask::ALL,
    };
    let ignores = Arc::new(SearchIgnoreSet::default());

    let oracle_matches = find_document_matches(&doc_oracle, &query, &ignores).expect("oracle");
    let mut oracle_ignores = SearchIgnoreSet::default();
    let (oracle_count, _) = replace_all_search_matches(
        &mut doc_oracle,
        &oracle_matches,
        &mut oracle_ignores,
        DocPos::new(0, 0),
    );

    let cache = Arc::new(SharedSearchCache::new());
    let worker = SearchWorker::spawn(Arc::clone(&cache));

    // Cancel check: submit a Replace All and immediately cancel it -> ready batch stays None.
    let cancelled_id = worker
        .submit_replace_all(ReplaceAllRequest {
            doc_id: 3,
            doc_version: doc_worker.version(),
            query_epoch: 1,
            replacement_epoch: 1,
            snapshot: doc_worker.snapshot(),
            query: query.clone(),
            ignores: Arc::clone(&ignores),
        })
        .expect("job id");
    worker.cancel_replace_all();
    worker.wait_idle();
    assert!(
        cache
            .take_ready_replace_all()
            .is_none_or(|b| b.job_id != cancelled_id),
        "cancelled Replace All job must not deliver a ready batch"
    );

    // Real async Replace All -> commit one atomic undoable edit and verify exact match vs oracle.
    let job_id = worker
        .submit_replace_all(ReplaceAllRequest {
            doc_id: 3,
            doc_version: doc_worker.version(),
            query_epoch: 1,
            replacement_epoch: 1,
            snapshot: doc_worker.snapshot(),
            query: query.clone(),
            ignores: Arc::clone(&ignores),
        })
        .expect("job id");
    worker.wait_idle();

    let batch = cache
        .take_ready_replace_all()
        .expect("ready Replace All batch");
    assert_eq!(batch.job_id, job_id);
    assert_eq!(batch.doc_version, doc_worker.version());
    assert_eq!(batch.items.len(), oracle_count);

    let mut worker_ignores = SearchIgnoreSet::default();
    let (applied, _) = apply_precomputed_replacements(
        &mut doc_worker,
        &batch.items,
        &mut worker_ignores,
        DocPos::new(0, 0),
    );
    assert_eq!(applied, oracle_count);
    assert_eq!(doc_worker.to_markdown(), doc_oracle.to_markdown());

    // Single undo reverts all replacements atomically!
    let _ = doc_worker.undo();
    assert_ne!(doc_worker.to_markdown(), doc_oracle.to_markdown());
}

#[test]
fn rapid_query_superseding_cancels_stale_scans_and_publishes_latest_only() {
    let doc = build_large_doc(12_000);
    let cache = Arc::new(SharedSearchCache::new());
    let worker = SearchWorker::spawn(Arc::clone(&cache));
    let ignores = Arc::new(SearchIgnoreSet::default());

    for (epoch, pat) in [(1, "a"), (2, "e"), (3, "o"), (4, r"\bcat\b")] {
        worker.submit_search(SearchRequest {
            doc_id: 1,
            doc_version: doc.version(),
            query_epoch: epoch,
            replacement_epoch: 1,
            snapshot: doc.snapshot(),
            viewport_blocks: 0..30,
            query: SearchQuery {
                pattern: pat.into(),
                replacement: String::new(),
                regex_mode: true,
                exact_case: false,
                block_kind_mask: BlockKindMask::ALL,
            },
            ignores: Arc::clone(&ignores),
            replace_mode: false,
        });
    }
    worker.wait_idle();

    let final_query = SearchQuery {
        pattern: r"\bcat\b".into(),
        replacement: String::new(),
        regex_mode: true,
        exact_case: false,
        block_kind_mask: BlockKindMask::ALL,
    };
    let expected = find_document_matches(&doc, &final_query, &ignores).expect("oracle");
    assert_eq!(cache.meta().query_epoch, 4);
    assert!(!cache.meta().scanning);
    assert_eq!(cache.matches().len(), expected.len());
}

#[test]
fn incremental_single_block_edit_split_and_merge_patch_search_without_full_rescan() {
    let mut doc = build_large_doc(2_500);
    let query = SearchQuery {
        pattern: r"\bcat\b".into(),
        replacement: "hound".into(),
        regex_mode: true,
        exact_case: false,
        block_kind_mask: BlockKindMask::ALL,
    };
    let ignores = Arc::new(SearchIgnoreSet::default());
    let cache = Arc::new(SharedSearchCache::new());
    let worker = SearchWorker::spawn(Arc::clone(&cache));

    let submit_and_verify = |doc: &DocumentBuffer, query_epoch: u64| {
        worker.submit_search(SearchRequest {
            doc_id: 9,
            doc_version: doc.version(),
            query_epoch,
            replacement_epoch: 1,
            snapshot: doc.snapshot(),
            viewport_blocks: 90..120,
            query: query.clone(),
            ignores: Arc::clone(&ignores),
            replace_mode: false,
        });
        worker.wait_idle();
        let expected = find_document_matches(doc, &query, &ignores).expect("oracle");
        let spans = cache.matches();
        let runs = cache.block_runs();
        assert!(!cache.meta().scanning);
        assert_eq!(spans.len(), expected.len());
        for (sp, exp) in spans.iter().zip(expected.iter()) {
            assert_eq!(sp.block_idx as usize, exp.block_idx);
            assert_eq!(sp.raw_range(), exp.raw_range);
        }
        let (sum_count, _) = BlockMatchRun::range_summary(&runs, 0..doc.block_count());
        assert_eq!(sum_count, expected.len());
    };

    // 1. Cold full scan: 1 full scan, 0 incremental patches.
    submit_and_verify(&doc, 1);
    assert_eq!(cache.full_scan_count(), 1);
    assert_eq!(cache.incremental_patch_count(), 0);
    let matches_before = cache.matches();

    // 2. Edit an unmatched block (block 101 has no 'cat'): zero-copy fast path preserves Arc!
    let end101 = doc.block_text_len(101);
    doc.insert_text(DocPos::new(101, end101), " plain text");
    submit_and_verify(&doc, 1);
    assert_eq!(cache.full_scan_count(), 1);
    assert_eq!(cache.incremental_patch_count(), 1);
    assert!(
        Arc::ptr_eq(&matches_before, &cache.matches()),
        "editing an unmatched block must reuse existing matches Arc with zero allocation"
    );

    // 3. Edit block 101 to introduce 'cat': patches only block 101 without a full scan.
    let end101 = doc.block_text_len(101);
    doc.insert_text(DocPos::new(101, end101), " cat");
    submit_and_verify(&doc, 1);
    assert_eq!(cache.full_scan_count(), 1);
    assert_eq!(cache.incremental_patch_count(), 2);

    // 4. Split block 101 with smart_enter: shifts all downstream BlockMatchRuns by +1.
    let split_off = doc.block_text_len(101) - 4;
    doc.smart_enter(DocPos::new(101, split_off), None);
    submit_and_verify(&doc, 1);
    assert_eq!(cache.full_scan_count(), 1);
    assert_eq!(cache.incremental_patch_count(), 3);

    // 5. Merge block 102 back with smart_backspace: shifts downstream runs back by -1.
    doc.smart_backspace(DocPos::new(102, 0), None);
    submit_and_verify(&doc, 1);
    assert_eq!(cache.full_scan_count(), 1);
    assert_eq!(cache.incremental_patch_count(), 4);

    // 6. Bumping query_epoch triggers a full parallel scan on BlockEvalPool.
    submit_and_verify(&doc, 2);
    assert_eq!(cache.full_scan_count(), 2);
    assert_eq!(cache.incremental_patch_count(), 4);
}

#[test]
fn search_worker_set_on_published_fires_for_async_scan_and_replace_all_and_stays_silent_when_unset()
{
    let doc = build_large_doc(100);
    let query = SearchQuery {
        pattern: r"\bcat\b".into(),
        replacement: "hound".into(),
        regex_mode: true,
        exact_case: false,
        block_kind_mask: BlockKindMask::ALL,
    };
    let ignores = Arc::new(SearchIgnoreSet::default());
    let cache = Arc::new(SharedSearchCache::new());
    let worker = SearchWorker::spawn(Arc::clone(&cache));

    // 1. Unset callback: async scan completes silently without panicking.
    worker.submit_search_with_threshold(
        SearchRequest {
            doc_id: 1,
            doc_version: doc.version(),
            query_epoch: 1,
            replacement_epoch: 1,
            snapshot: doc.snapshot(),
            viewport_blocks: 0..10,
            query: query.clone(),
            ignores: Arc::clone(&ignores),
            replace_mode: false,
        },
        0,
    );
    worker.wait_idle();
    let rev_before = cache.revision();
    assert!(rev_before > 0);
    assert!(!cache.matches().is_empty());

    // 2. Register push callback and verify async scan publishes with advancing revision.
    let (tx, rx) = std::sync::mpsc::channel::<u64>();
    worker.set_on_published(Arc::new(move |rev| {
        let _ = tx.send(rev);
    }));

    worker.submit_search_with_threshold(
        SearchRequest {
            doc_id: 1,
            doc_version: doc.version(),
            query_epoch: 2,
            replacement_epoch: 1,
            snapshot: doc.snapshot(),
            viewport_blocks: 0..10,
            query: query.clone(),
            ignores: Arc::clone(&ignores),
            replace_mode: false,
        },
        0,
    );
    let mut last_scan_rev = rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("on_published must fire promptly for search scan");
    worker.wait_idle();
    while let Ok(rev) = rx.try_recv() {
        last_scan_rev = rev;
    }
    assert!(last_scan_rev > rev_before);
    assert_eq!(last_scan_rev, cache.revision());
    assert!(!cache.meta().scanning);

    // 3. Submit async Replace All and verify on_published fires with a newer revision and ready batch.
    let job_id = worker
        .submit_replace_all(ReplaceAllRequest {
            doc_id: 1,
            doc_version: doc.version(),
            query_epoch: 2,
            replacement_epoch: 1,
            snapshot: doc.snapshot(),
            query,
            ignores,
        })
        .expect("replace all job should submit");
    let rev_replace = rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("on_published must fire promptly after Replace All batch is ready");
    assert!(rev_replace > last_scan_rev);
    let batch = cache
        .take_ready_replace_all()
        .expect("ready Replace All batch must be published before callback fires");
    assert_eq!(batch.job_id, job_id);
    assert!(!batch.items.is_empty());
}
