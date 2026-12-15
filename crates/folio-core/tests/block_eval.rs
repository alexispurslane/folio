use folio_core::{
    BlockEvalCache, BlockEvalJob, BlockEvalPool, ComposedBlockDelta, DocPos, DocumentBuffer,
    EvalCancelToken, extract_document_citations,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

fn make_doc(blocks: usize) -> DocumentBuffer {
    let mut md = String::with_capacity(blocks * 48);
    for i in 0..blocks {
        if i % 100 == 0 {
            md.push_str(&format!("# Section {}\n\n", i / 100 + 1));
        } else if i % 9 == 0 {
            md.push_str(&format!(
                "Paragraph {i} cites [@smith2020] and contains target token.\n\n"
            ));
        } else {
            md.push_str(&format!("Plain prose paragraph number {i}.\n\n"));
        }
    }
    DocumentBuffer::from_markdown(&md)
}

#[test]
fn partition_blocks_divides_n_blocks_across_m_threads_without_gaps_or_overlaps() {
    assert!(BlockEvalPool::partition_blocks(0, 4).is_empty());
    assert_eq!(BlockEvalPool::partition_blocks(1, 4), vec![0..1]);
    assert_eq!(
        BlockEvalPool::partition_blocks(3, 8),
        vec![0..1, 1..2, 2..3]
    );

    for total in [5usize, 17, 64, 1_003, 10_000] {
        for workers in [1usize, 2, 3, 4, 7, 16] {
            let parts = BlockEvalPool::partition_blocks(total, workers);
            assert!(parts.len() <= workers);
            let mut expected_start = 0usize;
            for r in &parts {
                assert!(!r.is_empty());
                assert_eq!(r.start, expected_start);
                expected_start = r.end;
            }
            assert_eq!(expected_start, total);
        }
    }
}

#[test]
fn pool_map_parallel_preserves_exact_order_and_handles_nested_calls_without_deadlock() {
    let pool = Arc::new(BlockEvalPool::new(2));
    let inputs: Vec<usize> = (0..64).collect();
    let pool_inner = Arc::clone(&pool);
    let results = pool.map_parallel(inputs, move |x| {
        if x % 8 == 0 {
            let sub = pool_inner.map_parallel(vec![x, x + 1, x + 2], |y| y * 3);
            sub.into_iter().sum::<usize>()
        } else {
            x * 10
        }
    });

    assert_eq!(results.len(), 64);
    for (x, &val) in results.iter().enumerate() {
        let expected = if x % 8 == 0 {
            x * 3 + (x + 1) * 3 + (x + 2) * 3
        } else {
            x * 10
        };
        assert_eq!(val, expected);
    }
}

#[test]
fn eval_all_sparse_matches_oracle_and_only_recomputes_edited_block_generation() {
    let mut doc = make_doc(5_000);
    let pool = BlockEvalPool::new(4);
    let cache: Arc<BlockEvalCache<u64, Option<usize>>> = Arc::new(BlockEvalCache::new(64));

    let eval_calls = Arc::new(AtomicUsize::new(0));
    let calls_ref = Arc::clone(&eval_calls);
    let first = pool
        .eval_sparse(
            &cache,
            BlockEvalJob {
                snapshot: doc.snapshot(),
                epoch: 1,
                cancel: EvalCancelToken::never(),
            },
            move |block| {
                calls_ref.fetch_add(1, Ordering::Relaxed);
                let text = block.data.editable_text();
                text.contains("target").then_some(text.len())
            },
        )
        .expect("uncancelled sweep");

    assert_eq!(eval_calls.load(Ordering::Relaxed), doc.block_count());
    assert_eq!(cache.len(), doc.block_count());
    cache.check_invariants();

    let expected: Vec<(usize, usize)> = doc
        .iter_blocks(0..doc.block_count())
        .enumerate()
        .filter_map(|(idx, b)| {
            let text = b.data.editable_text();
            text.contains("target").then_some((idx, text.len()))
        })
        .collect();
    assert_eq!(first, expected);

    // Edit ONE block: next sweep in the same epoch must evaluate ONLY that 1 block.
    eval_calls.store(0, Ordering::Relaxed);
    let edit_idx = 2usize;
    let end = doc.block_text_len(edit_idx);
    doc.replace_range(
        DocPos::new(edit_idx, end)..DocPos::new(edit_idx, end),
        " target added",
        DocPos::new(edit_idx, end),
    );

    let calls_ref2 = Arc::clone(&eval_calls);
    let second = pool
        .eval_sparse(
            &cache,
            BlockEvalJob {
                snapshot: doc.snapshot(),
                epoch: 1,
                cancel: EvalCancelToken::never(),
            },
            move |block| {
                calls_ref2.fetch_add(1, Ordering::Relaxed);
                let text = block.data.editable_text();
                text.contains("target").then_some(text.len())
            },
        )
        .expect("uncancelled second sweep");

    assert_eq!(
        eval_calls.load(Ordering::Relaxed),
        1,
        "editing 1 block must bust and recompute only that 1 block generation"
    );
    assert_eq!(second.len(), first.len() + 1);
    assert!(second.iter().any(|&(idx, _)| idx == edit_idx));
    assert_eq!(cache.len(), doc.block_count() + 1);
}

#[test]
fn global_eval_all_sparse_and_inline_range_share_lock_free_cache() {
    let doc = make_doc(1_500);
    let cache: Arc<BlockEvalCache<u64, Option<usize>>> = Arc::new(BlockEvalCache::new(64));
    cache.prepare_epoch(5, doc.block_count());

    // Phase 1 inline warm caches blocks 0..40 directly into the lock-free map.
    let calls = Arc::new(AtomicUsize::new(0));
    let vp_hits = cache.eval_range_sparse_inline(&doc.snapshot(), 0..40, &5, |b| {
        calls.fetch_add(1, Ordering::Relaxed);
        b.data
            .editable_text()
            .contains("target")
            .then_some(b.word_count)
    });
    assert_eq!(calls.load(Ordering::Relaxed), 40);
    assert!(!vp_hits.is_empty());

    // Phase 2 global pool sweep skips the 40 already-cached viewport blocks.
    let calls_ref = Arc::clone(&calls);
    let all = cache
        .eval_all_sparse(doc.snapshot(), 5, EvalCancelToken::never(), move |b| {
            calls_ref.fetch_add(1, Ordering::Relaxed);
            b.data
                .editable_text()
                .contains("target")
                .then_some(b.word_count)
        })
        .expect("full sweep");
    assert_eq!(calls.load(Ordering::Relaxed), doc.block_count());
    assert!(all.len() >= vp_hits.len());
}

#[test]
fn epoch_change_invalidates_all_cached_generations_in_one_swap() {
    let doc = make_doc(1_200);
    let pool = BlockEvalPool::new(4);
    let cache: Arc<BlockEvalCache<u64, Option<u32>>> = Arc::new(BlockEvalCache::new(64));

    let calls = Arc::new(AtomicUsize::new(0));
    let c1 = Arc::clone(&calls);
    let _ = pool
        .eval_sparse(
            &cache,
            BlockEvalJob {
                snapshot: doc.snapshot(),
                epoch: 10,
                cancel: EvalCancelToken::never(),
            },
            move |b| {
                c1.fetch_add(1, Ordering::Relaxed);
                Some(b.word_count as u32)
            },
        )
        .expect("epoch 10");
    assert_eq!(calls.load(Ordering::Relaxed), doc.block_count());

    // Wait-free read hits epoch 10 and misses epoch 11.
    let gen0 = doc.block(0).generation;
    assert!(cache.get(&10, gen0).is_some());
    assert!(cache.get(&11, gen0).is_none());

    // Sweeping under epoch 11 atomically swaps the table and re-evaluates all blocks.
    calls.store(0, Ordering::Relaxed);
    let c2 = Arc::clone(&calls);
    let _ = pool
        .eval_sparse(
            &cache,
            BlockEvalJob {
                snapshot: doc.snapshot(),
                epoch: 11,
                cancel: EvalCancelToken::never(),
            },
            move |b| {
                c2.fetch_add(1, Ordering::Relaxed);
                Some(b.word_count as u32)
            },
        )
        .expect("epoch 11");
    assert_eq!(calls.load(Ordering::Relaxed), doc.block_count());
    assert_eq!(cache.len(), doc.block_count());
    assert!(cache.get(&10, gen0).is_none());
    assert!(cache.get(&11, gen0).is_some());
}

#[test]
fn eval_all_sparse_cancels_when_sequence_advances() {
    let doc = make_doc(4_000);
    let pool = BlockEvalPool::new(4);
    let cache: Arc<BlockEvalCache<u64, Option<u8>>> = Arc::new(BlockEvalCache::new(64));
    let seq = Arc::new(AtomicU64::new(7));
    let cancel = EvalCancelToken::when_neq(Arc::clone(&seq), 7);
    assert!(!cancel.is_cancelled());
    assert!(!EvalCancelToken::never().is_cancelled());

    // Matching sequence must complete without cancelling.
    let ok = pool.eval_sparse(
        &cache,
        BlockEvalJob {
            snapshot: doc.snapshot(),
            epoch: 1,
            cancel: cancel.clone(),
        },
        |_| Some(1),
    );
    assert_eq!(
        ok.expect("matching sequence completes").len(),
        doc.block_count()
    );

    // Advancing sequence mid-sweep must cancel and return None.
    let seq_trigger = Arc::clone(&seq);
    let out = pool.eval_sparse(
        &cache,
        BlockEvalJob {
            snapshot: doc.snapshot(),
            epoch: 2,
            cancel,
        },
        move |_| {
            seq_trigger.store(8, Ordering::Release);
            Some(1)
        },
    );
    assert!(out.is_none(), "advancing sequence must cancel sweep");
}

#[test]
fn cache_scales_capacity_above_min_without_self_clearing_mid_sweep() {
    let doc = make_doc(2_500);
    let pool = BlockEvalPool::new(4);
    // Start with a tiny minimum capacity far below doc.block_count().
    let cache: Arc<BlockEvalCache<u64, Option<u8>>> = Arc::new(BlockEvalCache::new(32));

    let _ = pool
        .eval_sparse(
            &cache,
            BlockEvalJob {
                snapshot: doc.snapshot(),
                epoch: 1,
                cancel: EvalCancelToken::never(),
            },
            |_| None,
        )
        .expect("sweep");

    assert_eq!(
        cache.len(),
        doc.block_count(),
        "cache must grow to hold the entire document instead of clearing itself mid-sweep"
    );
    for idx in [0, 500, 1_500, doc.block_count() - 1] {
        let g = doc.block(idx).generation;
        assert_eq!(cache.get(&1, g), Some(None));
    }
}

#[test]
fn from_markdown_parallel_preserves_citations_words_and_blocks_on_large_doc() {
    let original = make_doc(5_000);
    let md = original.to_markdown();
    let reloaded = DocumentBuffer::from_markdown(&md);

    reloaded.check_invariants();
    assert_eq!(reloaded.block_count(), original.block_count());
    assert_eq!(reloaded.total_words(), original.total_words());
    assert_eq!(
        extract_document_citations(&reloaded),
        extract_document_citations(&original)
    );
    for idx in [0, 9, 100, 2_500, original.block_count() - 1] {
        assert_eq!(reloaded.block(idx).data, original.block(idx).data);
    }
}

#[test]
fn cache_get_or_eval_insert_clear_and_invariants_hold() {
    let cache: BlockEvalCache<u64, u32> = BlockEvalCache::new(32);
    assert!(cache.is_empty());
    cache.check_invariants();

    // Insert before prepare_epoch is safely ignored rather than polluting an empty epoch.
    cache.insert(&1, 99, 7);
    assert!(cache.is_empty());
    assert_eq!(cache.get(&1, 99), None);

    // get_or_eval initializes the epoch, computes once, and caches subsequent lookups.
    let eval_calls = AtomicUsize::new(0);
    let first = cache.get_or_eval(&1, 42, || {
        eval_calls.fetch_add(1, Ordering::Relaxed);
        123
    });
    let second = cache.get_or_eval(&1, 42, || {
        eval_calls.fetch_add(1, Ordering::Relaxed);
        999
    });
    assert_eq!(first, 123);
    assert_eq!(second, 123);
    assert_eq!(eval_calls.load(Ordering::Relaxed), 1);
    assert!(!cache.is_empty());

    // Direct insert under matching epoch stores value; stale epoch insert is ignored.
    cache.insert(&1, 43, 456);
    cache.insert(&2, 44, 789);
    assert_eq!(cache.get(&1, 43), Some(456));
    assert_eq!(cache.get(&2, 44), None);

    // clear() resets epoch atomically and leaves zero entries.
    cache.clear();
    assert!(cache.is_empty());
    assert_eq!(cache.get(&1, 42), None);
    cache.check_invariants();
}

#[test]
fn pool_handles_empty_single_item_and_single_worker_cleanly() {
    let pool1 = BlockEvalPool::new(1);
    assert_eq!(pool1.worker_count(), 1);
    assert!(
        pool1
            .map_parallel(Vec::<usize>::new(), |x| x + 1)
            .is_empty()
    );
    assert_eq!(pool1.map_parallel(vec![5], |x| x * 2), vec![10]);
    assert_eq!(
        pool1.map_parallel(vec![1, 2, 3], |x| x + 10),
        vec![11, 12, 13]
    );

    let pool4 = BlockEvalPool::new(4);
    assert_eq!(pool4.worker_count(), 4);
    assert!(
        pool4
            .map_parallel(Vec::<usize>::new(), |x| x + 1)
            .is_empty()
    );
    assert_eq!(pool4.map_parallel(vec![7], |x| x * 3), vec![21]);
}

#[test]
fn cache_evicts_stale_entries_once_dead_generations_exceed_capacity() {
    let cache: BlockEvalCache<u64, u32> = BlockEvalCache::new(64);
    cache.prepare_epoch(1, 32);
    // Floor max_entries is 64; insert 65 distinct generations then prepare_epoch triggers clean swap.
    for g in 1..=65u64 {
        cache.insert(&1, g, g as u32);
    }
    assert_eq!(cache.len(), 65);
    cache.prepare_epoch(1, 32);
    assert_eq!(cache.len(), 0);
    cache.check_invariants();
}

#[test]
fn pool_map_parallel_executes_concurrently_on_multiple_threads() {
    let pool = BlockEvalPool::new(4);
    let arrived = Arc::new(AtomicUsize::new(0));
    let arrived_ref = Arc::clone(&arrived);
    let thread_ids = pool.map_parallel(vec![0usize, 1, 2, 3], move |_| {
        arrived_ref.fetch_add(1, Ordering::AcqRel);
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(250);
        while arrived_ref.load(Ordering::Acquire) < 2 && std::time::Instant::now() < deadline {
            std::thread::yield_now();
        }
        std::thread::current().id()
    });
    let distinct: std::collections::HashSet<_> = thread_ids.into_iter().collect();
    assert!(
        distinct.len() >= 2,
        "4-thread pool must run tasks concurrently on at least 2 distinct threads"
    );
}

#[test]
fn snapshot_composed_delta_tracks_single_edits_splits_merges_and_coalesced_sequences() {
    let mut doc = DocumentBuffer::from_markdown("Alpha\n\nBeta\n\nGamma\n\nDelta");
    let other = DocumentBuffer::from_markdown("Other doc");
    assert_ne!(doc.buffer_id(), other.buffer_id());
    assert_eq!(doc.snapshot().buffer_id(), doc.buffer_id());

    let v0 = doc.version();
    assert_eq!(doc.snapshot().composed_delta_since(v0), Some(None));

    // In-block edit at block 1: (start=1, old_len=1, new_len=1).
    doc.insert_text(DocPos::new(1, 4), "!");
    let v1 = doc.version();
    assert_eq!(
        doc.snapshot().composed_delta_since(v0),
        Some(Some(ComposedBlockDelta {
            start_block: 1,
            old_len: 1,
            new_len: 1,
        }))
    );

    // Coalesced smart_enter split at block 1 followed by typing in the new block 2:
    // composed delta over v1 -> v3 is (start=1, old_len=1, new_len=2).
    doc.smart_enter(DocPos::new(1, 2), None);
    doc.insert_text(DocPos::new(2, 0), "prefix ");
    let v3 = doc.version();
    assert_eq!(
        doc.snapshot().composed_delta_since(v1),
        Some(Some(ComposedBlockDelta {
            start_block: 1,
            old_len: 1,
            new_len: 2,
        }))
    );

    // Backspace merge of blocks 1 and 2 back into 1: (start=1, old_len=2, new_len=1).
    doc.smart_backspace(DocPos::new(2, 0), None);
    assert_eq!(
        doc.snapshot().composed_delta_since(v3),
        Some(Some(ComposedBlockDelta {
            start_block: 1,
            old_len: 2,
            new_len: 1,
        }))
    );

    // Coalesced edits expanding LEFT (edit block 3 then split block 1) and RIGHT (edit block 0 then edit block 3).
    let v_lr = doc.version();
    doc.insert_text(DocPos::new(3, 0), "L");
    doc.smart_enter(DocPos::new(1, 1), None);
    assert_eq!(
        doc.snapshot().composed_delta_since(v_lr),
        Some(Some(ComposedBlockDelta {
            start_block: 1,
            old_len: 3,
            new_len: 4,
        }))
    );

    let v_right = doc.version();
    doc.insert_text(DocPos::new(0, 0), "R");
    doc.insert_text(DocPos::new(4, 0), "Z");
    assert_eq!(
        doc.snapshot().composed_delta_since(v_right),
        Some(Some(ComposedBlockDelta {
            start_block: 0,
            old_len: 5,
            new_len: 5,
        }))
    );

    // Future version ahead of snapshot returns None.
    assert_eq!(doc.snapshot().composed_delta_since(doc.version() + 5), None);

    // More than 64 versions elapsing exceeds retained history and returns None (full sweep fallback).
    let v_before_burst = doc.version();
    for _ in 0..70 {
        doc.insert_text(DocPos::new(0, 0), "a");
    }
    assert_eq!(doc.snapshot().composed_delta_since(v_before_burst), None);
}

#[test]
fn regression_prepare_epoch_reports_reset_on_epoch_change_and_overflow() {
    let cache: BlockEvalCache<u64, u32> = BlockEvalCache::new(64);
    assert!(
        cache.prepare_epoch(1, 32),
        "first prepare_epoch on empty cache must report reset"
    );
    assert!(
        !cache.prepare_epoch(1, 32),
        "subsequent prepare_epoch on same epoch under capacity must not reset"
    );
    for g in 1..=65u64 {
        cache.insert(&1, g, g as u32);
    }
    assert!(
        cache.prepare_epoch(1, 32),
        "prepare_epoch after exceeding max_entries must report reset"
    );
    assert_eq!(cache.len(), 0);
    assert!(
        !cache.prepare_epoch(1, 32),
        "prepare_epoch immediately after overflow reset must keep the fresh table"
    );
    assert!(
        cache.prepare_epoch(2, 32),
        "prepare_epoch on epoch change must report reset"
    );
    cache.check_invariants();
}

#[test]
fn regression_cancelled_prepare_epoch_and_eval_sparse_never_roll_back_newer_epoch() {
    let doc = make_doc(32);
    let cache: Arc<BlockEvalCache<u64, Option<usize>>> = Arc::new(BlockEvalCache::new(64));

    // Populate epoch 2 first.
    let active_seq = Arc::new(AtomicU64::new(2));
    let active_tok = EvalCancelToken::when_neq(Arc::clone(&active_seq), 2);
    assert_eq!(
        cache.prepare_epoch_if_active(2, doc.block_count(), &active_tok),
        Some(true)
    );
    let g0 = doc.block(0).generation;
    cache.insert(&2, g0, Some(77));
    assert_eq!(cache.get(&2, g0), Some(Some(77)));

    // A cancelled job from older epoch 1 must neither swap nor wipe epoch 2.
    let cancelled_tok = EvalCancelToken::when_neq(Arc::clone(&active_seq), 1);
    assert_eq!(
        cache.prepare_epoch_if_active(1, doc.block_count(), &cancelled_tok),
        None
    );
    assert_eq!(
        cache.get(&2, g0),
        Some(Some(77)),
        "cancelled prepare_epoch_if_active must leave newer epoch 2 intact"
    );

    let pool = BlockEvalPool::new(2);
    let res = pool.eval_sparse(
        &cache,
        BlockEvalJob {
            snapshot: doc.snapshot(),
            epoch: 1,
            cancel: cancelled_tok,
        },
        |_| Some(1),
    );
    assert!(res.is_none());
    assert_eq!(
        cache.get(&2, g0),
        Some(Some(77)),
        "cancelled eval_sparse must leave newer epoch 2 intact"
    );
    cache.check_invariants();
}

#[test]
fn regression_conc12_pool_survives_drop_panic_and_external_caller_never_steals_other_batch() {
    use std::collections::HashSet;
    use std::sync::Barrier;
    use std::time::Duration;

    // 1. A panic inside Drop of a captured value on a pool worker must not kill the worker thread.
    struct PanicOnWorkerDrop;
    impl Drop for PanicOnWorkerDrop {
        fn drop(&mut self) {
            if std::thread::current()
                .name()
                .is_some_and(|n| n.starts_with("folio-eval-"))
            {
                panic!("simulated drop panic on pool worker");
            }
        }
    }

    let pool = BlockEvalPool::new(2);
    for _ in 0..4 {
        let guard = Arc::new(PanicOnWorkerDrop);
        let _ = pool.map_parallel(vec![0usize, 1, 2, 3], move |x| {
            let _keep = Arc::clone(&guard);
            std::thread::sleep(Duration::from_millis(5));
            x + 1
        });
    }
    // Give any worker drop a moment, then confirm worker threads are still alive and serving tasks.
    let worker_hits = Arc::new(AtomicUsize::new(0));
    let hits_ref = Arc::clone(&worker_hits);
    let out = pool.map_parallel(vec![0usize, 1, 2, 3], move |x| {
        if std::thread::current()
            .name()
            .is_some_and(|n| n.starts_with("folio-eval-"))
        {
            hits_ref.fetch_add(1, Ordering::AcqRel);
        }
        std::thread::sleep(Duration::from_millis(15));
        x
    });
    assert_eq!(out, vec![0, 1, 2, 3]);
    assert!(
        worker_hits.load(Ordering::Acquire) > 0,
        "pool worker threads must stay alive after a task Drop panic"
    );

    // 2. An external caller waiting on its own batch must never steal an unrelated background batch's task.
    let pool2 = Arc::new(BlockEvalPool::new(2));
    let bg_started = Arc::new(Barrier::new(3));
    let bg_started_clone = Arc::clone(&bg_started);
    let bg_item_threads = Arc::new(std::sync::Mutex::new(HashSet::new()));
    let bg_threads_clone = Arc::clone(&bg_item_threads);
    let pool_bg = Arc::clone(&pool2);
    let bg_handle = std::thread::spawn(move || {
        // 4 items on 2-worker pool: bg thread takes item 0, 2 workers take items 1 & 2, item 3 stays queued.
        pool_bg.map_parallel(vec![0usize, 1, 2, 3], move |idx| {
            if idx < 3 {
                bg_started_clone.wait();
                std::thread::sleep(Duration::from_millis(120));
            } else {
                bg_threads_clone
                    .lock()
                    .unwrap()
                    .insert(std::thread::current().id());
                std::thread::sleep(Duration::from_millis(200));
            }
            idx
        })
    });

    // Wait until bg thread + both workers are inside items 0, 1, 2 (item 3 is queued).
    std::thread::sleep(Duration::from_millis(20));
    let ext_thread_id = std::thread::current().id();
    let res_fast = pool2.map_parallel(vec![10usize, 20], |x| x * 2);
    assert_eq!(res_fast, vec![20, 40]);

    let _ = bg_handle.join().expect("bg batch");
    assert!(
        !bg_item_threads.lock().unwrap().contains(&ext_thread_id),
        "external caller must never steal an unrelated batch's queued work"
    );
}
