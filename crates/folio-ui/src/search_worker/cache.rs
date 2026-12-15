//! Lock-free `SharedSearchCache` and atomic `SearchSnapshot` storage.

use arc_swap::ArcSwap;
use folio_core::{
    BlockEvalCache, DocumentSnapshot, EvalCancelToken, SearchIgnoreSet, SearchMatchSpan,
    SearchQuery,
};
use std::ops::Range;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// Minimum floor capacity for the lock-free span cache (grows automatically on larger manuscripts).
const MIN_SPAN_CACHE_CAPACITY: usize = 65_536;

/// Minimum floor capacity for the lock-free replacement cache.
const MIN_REPL_CACHE_CAPACITY: usize = 32_768;

/// Compact 12-byte run describing all search matches inside one block.
/// Runs are strictly sorted by `block_idx`, non-empty (`count > 0`), and contiguous in `matches`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockMatchRun {
    pub block_idx: u32,
    pub first_match: u32,
    pub count: u32,
}

impl BlockMatchRun {
    /// Looks up the match run for `block_idx` in O(log M_blocks).
    pub fn find(runs: &[Self], block_idx: usize) -> Option<Self> {
        let key = u32::try_from(block_idx).ok()?;
        let idx = runs.binary_search_by_key(&key, |r| r.block_idx).ok()?;
        Some(runs[idx])
    }

    /// Returns `(total_matches, first_match_index)` across blocks in `range` in O(log M_blocks).
    pub fn range_summary(runs: &[Self], range: Range<usize>) -> (usize, Option<usize>) {
        if runs.is_empty() || range.is_empty() {
            return (0, None);
        }
        let start_idx = runs.partition_point(|r| (r.block_idx as usize) < range.start);
        let end_idx = runs.partition_point(|r| (r.block_idx as usize) < range.end);
        if start_idx >= end_idx {
            return (0, None);
        }
        let first_match = runs[start_idx].first_match as usize;
        let last = runs[end_idx - 1];
        let end_match = last.first_match as usize + last.count as usize;
        (end_match.saturating_sub(first_match), Some(first_match))
    }
}

/// Metadata describing the latest published snapshot in `SharedSearchCache`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SearchSnapshotMeta {
    pub doc_id: u64,
    pub buffer_id: u64,
    pub doc_version: u64,
    pub query_epoch: u64,
    pub replacement_epoch: u64,
    pub scanning: bool,
    pub replacements_ready: bool,
}

/// Precomputed single replacement tuple `(block_idx, block_id, raw_range, replacement)`.
pub type ReplaceAllItem = (usize, u64, Range<usize>, String);

pub(super) type BlockSpanList = Arc<[(u32, u32)]>;
pub(super) type ReplEpoch = (u64, u64);
pub(super) type ResolvedMatchSpans = (Arc<Vec<SearchMatchSpan>>, Arc<Vec<BlockMatchRun>>);

/// Precomputed replacement tuples ready for a single atomic undoable commit on the UI thread.
#[derive(Debug, Clone)]
pub struct ReadyReplaceAllBatch {
    pub job_id: u64,
    pub doc_id: u64,
    pub doc_version: u64,
    pub query_epoch: u64,
    pub replacement_epoch: u64,
    pub items: Vec<ReplaceAllItem>,
}

/// Request submitted whenever search query, document version, ignores, or mode change.
#[derive(Clone)]
pub struct SearchRequest {
    pub doc_id: u64,
    pub doc_version: u64,
    pub query_epoch: u64,
    pub replacement_epoch: u64,
    pub snapshot: DocumentSnapshot,
    pub viewport_blocks: Range<usize>,
    pub query: SearchQuery,
    pub ignores: Arc<SearchIgnoreSet>,
    pub replace_mode: bool,
}

/// Request submitted to prepare a full-document `Replace All` batch off the UI thread.
#[derive(Clone)]
pub struct ReplaceAllRequest {
    pub doc_id: u64,
    pub doc_version: u64,
    pub query_epoch: u64,
    pub replacement_epoch: u64,
    pub snapshot: DocumentSnapshot,
    pub query: SearchQuery,
    pub ignores: Arc<SearchIgnoreSet>,
}

/// Atomic, self-consistent snapshot of published search matches, block run indices, compile error
/// state, and metadata stored behind a single `ArcSwap` in `SharedSearchCache`.
#[derive(Debug, Clone, Default)]
pub struct SearchSnapshot {
    pub matches: Arc<Vec<SearchMatchSpan>>,
    pub block_runs: Arc<Vec<BlockMatchRun>>,
    pub error: Option<String>,
    pub meta: SearchSnapshotMeta,
}

impl SearchSnapshot {
    /// Verifies that `matches`, `block_runs`, and `error` form a self-consistent snapshot.
    pub fn check_invariants(&self) {
        if self.error.is_some() {
            assert!(
                self.matches.is_empty() && self.block_runs.is_empty(),
                "error SearchSnapshot must have empty matches and block_runs"
            );
            return;
        }
        let mut prev_block: Option<u32> = None;
        let mut cursor = 0usize;
        for run in self.block_runs.iter() {
            assert!(run.count > 0, "BlockMatchRun must have non-zero count");
            if let Some(prev) = prev_block {
                assert!(
                    run.block_idx > prev,
                    "BlockMatchRun block_idx must be strictly increasing ({} <= {prev})",
                    run.block_idx
                );
            }
            prev_block = Some(run.block_idx);
            let first = run.first_match as usize;
            let count = run.count as usize;
            assert_eq!(
                first, cursor,
                "BlockMatchRun first_match ({first}) must be contiguous with previous end ({cursor})"
            );
            let end = first
                .checked_add(count)
                .expect("BlockMatchRun range overflow");
            assert!(
                end <= self.matches.len(),
                "BlockMatchRun [{first}..{end}) out of bounds for {} matches",
                self.matches.len()
            );
            for sp in &self.matches[first..end] {
                assert_eq!(
                    sp.block_idx, run.block_idx,
                    "match span block_idx {} disagrees with BlockMatchRun {}",
                    sp.block_idx, run.block_idx
                );
            }
            cursor = end;
        }
        assert_eq!(
            cursor,
            self.matches.len(),
            "BlockMatchRun sum ({cursor}) must cover all {} matches",
            self.matches.len()
        );
    }
}

/// Lock-free readable search result store and generation-keyed span/replacement caches.
pub struct SharedSearchCache {
    pub(super) span_cache: Arc<BlockEvalCache<u64, Option<BlockSpanList>>>,
    pub(super) repl_cache: Arc<BlockEvalCache<ReplEpoch, Arc<[String]>>>,
    pub(super) publish_lock: Mutex<()>,
    pub(super) replace_lock: Mutex<()>,
    pub(super) latest_search_seq: Arc<AtomicU64>,
    pub(super) replace_cancel_seq: Arc<AtomicU64>,
    snapshot: ArcSwap<SearchSnapshot>,
    pub(super) ready_replace_all: ArcSwap<Option<ReadyReplaceAllBatch>>,
    pub(super) replace_all_completed: AtomicUsize,
    pub(super) replace_all_total: AtomicUsize,
    pub(super) revision: AtomicU64,
    pub(super) full_scan_count: AtomicU64,
    pub(super) incremental_patch_count: AtomicU64,
}

impl Default for SharedSearchCache {
    fn default() -> Self {
        Self::new()
    }
}

impl SharedSearchCache {
    pub fn new() -> Self {
        Self::with_capacities(MIN_SPAN_CACHE_CAPACITY, MIN_REPL_CACHE_CAPACITY)
    }

    /// Creates a shared search cache with explicit floor capacities for span and replacement caches.
    pub fn with_capacities(span_capacity: usize, repl_capacity: usize) -> Self {
        Self {
            span_cache: Arc::new(BlockEvalCache::new(span_capacity)),
            repl_cache: Arc::new(BlockEvalCache::new(repl_capacity)),
            publish_lock: Mutex::new(()),
            replace_lock: Mutex::new(()),
            latest_search_seq: Arc::new(AtomicU64::new(0)),
            replace_cancel_seq: Arc::new(AtomicU64::new(0)),
            snapshot: ArcSwap::from_pointee(SearchSnapshot::default()),
            ready_replace_all: ArcSwap::from_pointee(None),
            replace_all_completed: AtomicUsize::new(0),
            replace_all_total: AtomicUsize::new(0),
            revision: AtomicU64::new(0),
            full_scan_count: AtomicU64::new(0),
            incremental_patch_count: AtomicU64::new(0),
        }
    }

    /// Loads one atomic, self-consistent search snapshot (`matches`, `block_runs`, `error`, `meta`).
    pub fn snapshot(&self) -> Arc<SearchSnapshot> {
        self.snapshot.load_full()
    }

    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    /// Number of full-document scans completed by `SearchWorker`.
    pub fn full_scan_count(&self) -> u64 {
        self.full_scan_count.load(Ordering::Acquire)
    }

    /// Number of block-local incremental patches applied without rescanning all `B` blocks.
    pub fn incremental_patch_count(&self) -> u64 {
        self.incremental_patch_count.load(Ordering::Acquire)
    }

    /// Takes any completed async `Replace All` batch waiting for commit on the UI thread.
    pub fn take_ready_replace_all(&self) -> Option<ReadyReplaceAllBatch> {
        let _guard = self.replace_lock.lock().expect("search replace lock");
        let prev = self.ready_replace_all.swap(Arc::new(None));
        Arc::unwrap_or_clone(prev)
    }

    /// Returns `(completed_matches, total_matches)` for any active async `Replace All` job.
    pub fn replace_all_progress(&self) -> (usize, usize) {
        let _guard = self.replace_lock.lock().expect("search replace lock");
        (
            self.replace_all_completed.load(Ordering::Acquire),
            self.replace_all_total.load(Ordering::Acquire),
        )
    }

    pub(super) fn begin_replace_all(&self) -> u64 {
        let _guard = self.replace_lock.lock().expect("search replace lock");
        let token = self.replace_cancel_seq.fetch_add(1, Ordering::AcqRel) + 1;
        self.ready_replace_all.store(Arc::new(None));
        self.replace_all_total.store(0, Ordering::Release);
        self.replace_all_completed.store(0, Ordering::Release);
        token
    }

    pub(super) fn cancel_replace_all(&self) {
        let _guard = self.replace_lock.lock().expect("search replace lock");
        self.replace_cancel_seq.fetch_add(1, Ordering::AcqRel);
        self.ready_replace_all.store(Arc::new(None));
        self.replace_all_total.store(0, Ordering::Release);
        self.replace_all_completed.store(0, Ordering::Release);
    }

    pub(super) fn set_replace_all_progress_if_active(
        &self,
        cancel: &EvalCancelToken,
        completed: usize,
        total: usize,
    ) -> bool {
        let _guard = self.replace_lock.lock().expect("search replace lock");
        if cancel.is_cancelled() {
            return false;
        }
        self.replace_all_total.store(total, Ordering::Release);
        self.replace_all_completed
            .store(completed, Ordering::Release);
        true
    }

    pub(super) fn publish_ready_replace_all_if_active(
        &self,
        cancel: &EvalCancelToken,
        batch: ReadyReplaceAllBatch,
    ) -> Option<u64> {
        let _guard = self.replace_lock.lock().expect("search replace lock");
        if cancel.is_cancelled() {
            return None;
        }
        self.ready_replace_all.store(Arc::new(Some(batch)));
        Some(self.revision.fetch_add(1, Ordering::Release) + 1)
    }

    /// Wait-free lookup of a cached expanded replacement string for one match inside `generation`.
    pub fn cached_replacement(
        &self,
        generation: u64,
        query_epoch: u64,
        replacement_epoch: u64,
        match_offset_in_block: usize,
    ) -> Option<String> {
        self.repl_cache
            .get(&(query_epoch, replacement_epoch), generation)
            .and_then(|list| list.get(match_offset_in_block).cloned())
    }

    /// Number of block generations currently cached in the lock-free span cache.
    pub fn cached_span_block_count(&self) -> usize {
        self.span_cache.len()
    }

    /// Number of matched block generations currently cached in the lock-free replacement cache.
    pub fn cached_replacement_block_count(&self) -> usize {
        self.repl_cache.len()
    }

    /// Verifies underlying lock-free cache and published snapshot invariants on demand.
    pub fn check_invariants(&self) {
        self.span_cache.check_invariants();
        self.repl_cache.check_invariants();
        self.snapshot.load().check_invariants();
    }

    pub(super) fn clear_outputs_for_seq(
        &self,
        seq: u64,
        meta: SearchSnapshotMeta,
        err: Option<String>,
    ) -> Option<u64> {
        let _guard = self.publish_lock.lock().expect("search publish lock");
        if self.latest_search_seq.load(Ordering::Acquire) != seq {
            return None;
        }
        self.snapshot.store(Arc::new(SearchSnapshot {
            matches: Arc::new(Vec::new()),
            block_runs: Arc::new(Vec::new()),
            error: err,
            meta,
        }));
        Some(self.revision.fetch_add(1, Ordering::Release) + 1)
    }

    pub(super) fn publish_snapshot(&self, seq: u64, next: SearchSnapshot) -> Option<u64> {
        let _guard = self.publish_lock.lock().expect("search publish lock");
        if self.latest_search_seq.load(Ordering::Acquire) != seq {
            return None;
        }
        self.snapshot.store(Arc::new(next));
        Some(self.revision.fetch_add(1, Ordering::Release) + 1)
    }

    pub(super) fn publish_results(
        &self,
        seq: u64,
        matches: Vec<SearchMatchSpan>,
        runs: Vec<BlockMatchRun>,
        meta: SearchSnapshotMeta,
    ) -> Option<u64> {
        self.publish_snapshot(
            seq,
            SearchSnapshot {
                matches: Arc::new(matches),
                block_runs: Arc::new(runs),
                error: None,
                meta,
            },
        )
    }

    pub(super) fn publish_meta_update(
        &self,
        seq: u64,
        expected_prev: Option<&Arc<SearchSnapshot>>,
        next_meta: SearchSnapshotMeta,
    ) -> Option<u64> {
        let _guard = self.publish_lock.lock().expect("search publish lock");
        if self.latest_search_seq.load(Ordering::Acquire) != seq {
            return None;
        }
        let cur = self.snapshot.load_full();
        if let Some(prev) = expected_prev
            && !Arc::ptr_eq(&cur, prev)
        {
            return None;
        }
        self.snapshot.store(Arc::new(SearchSnapshot {
            matches: Arc::clone(&cur.matches),
            block_runs: Arc::clone(&cur.block_runs),
            error: cur.error.clone(),
            meta: next_meta,
        }));
        Some(self.revision.fetch_add(1, Ordering::Release) + 1)
    }

    pub(super) fn publish_incremental_patch(
        &self,
        seq: u64,
        expected_prev: &Arc<SearchSnapshot>,
        next: SearchSnapshot,
    ) -> Option<u64> {
        let _guard = self.publish_lock.lock().expect("search publish lock");
        if self.latest_search_seq.load(Ordering::Acquire) != seq {
            return None;
        }
        let cur = self.snapshot.load_full();
        if !Arc::ptr_eq(&cur, expected_prev) {
            return None;
        }
        self.snapshot.store(Arc::new(next));
        self.incremental_patch_count.fetch_add(1, Ordering::Release);
        Some(self.revision.fetch_add(1, Ordering::Release) + 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regression_replace_all_cancel_blocks_stale_progress_and_ready_batch_publish() {
        let cache = SharedSearchCache::new();
        let token = cache.begin_replace_all();
        let cancel = EvalCancelToken::when_neq(Arc::clone(&cache.replace_cancel_seq), token);

        // Active token updates progress cleanly.
        assert!(cache.set_replace_all_progress_if_active(&cancel, 5, 20));
        assert_eq!(cache.replace_all_progress(), (5, 20));

        // Cancelling resets progress and blocks both stale progress and stale ready-batch publish.
        cache.cancel_replace_all();
        assert_eq!(cache.replace_all_progress(), (0, 0));
        assert!(!cache.set_replace_all_progress_if_active(&cancel, 10, 20));
        assert_eq!(cache.replace_all_progress(), (0, 0));

        let stale_rev = cache.publish_ready_replace_all_if_active(
            &cancel,
            ReadyReplaceAllBatch {
                job_id: 1,
                doc_id: 1,
                doc_version: 1,
                query_epoch: 1,
                replacement_epoch: 1,
                items: Vec::new(),
            },
        );
        assert!(
            stale_rev.is_none(),
            "cancelled Replace All must never publish a ReadyReplaceAllBatch"
        );
        assert!(cache.take_ready_replace_all().is_none());
    }
}
