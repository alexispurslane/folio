//! Dedicated parallel off-UI-thread `SearchWorker` and lock-free `SharedSearchCache`
//! backed by `folio_core::BlockEvalCache` and `folio_core::BlockEvalPool`, with block-local
//! incremental patching via `DocumentSnapshot::composed_delta_since`.
//!
//! Architecture:
//! - Compact 12-byte `SearchMatchSpan` entries (no per-match heap `String`s in `Find` mode)
//!   paired with a sorted sparse `BlockMatchRun` index for O(log M_blocks) lookup in both the
//!   wgpu editor renderer and the virtualized Document Map.
//! - Lock-free `span_cache` (`BlockEvalCache<u64, Option<BlockSpanList>>`) invalidated in O(1)
//!   only when `query_epoch` changes, so single-block edits recalculate only the edited block.
//! - Separate lock-free `repl_cache` (`BlockEvalCache<(u64, u64), Arc<[String]>>`) populated
//!   only in `Replace` mode and only for matched blocks, so typing in the replacement box never
//!   invalidates or re-runs regex matching.
//! - Block-local edits (`<= INCREMENTAL_PATCH_MAX_BLOCKS` dirty blocks) splice directly into
//!   `(matches, block_runs)` without rescanning all `B` blocks (and reuse existing `Arc`s with
//!   zero allocation when an unmatched block stays unmatched).
//! - Cold or query-change scans run Phase 1 viewport inline warm (`< 1 ms`), followed by one
//!   parallel `N = ceil(B / M)` pass across `BlockEvalPool::global()`.
//! - Cancellable parallel `Replace All` producing a precomputed batch verified against
//!   `doc_version` before committing one atomic undoable edit on the UI thread.

use arc_swap::ArcSwap;
use crossbeam_channel::{Receiver, Sender, unbounded};
use folio_core::{
    BlockEvalCache, BlockEvalPool, BlockKindMask, CompiledSearchPattern, ComposedBlockDelta,
    DocIndexSubscriber, DocumentEvent, DocumentSnapshot, EvalCancelToken, SearchIgnoreSet,
    SearchIgnoreStore, SearchMatchSpan, SearchQuery,
};
use std::ops::Range;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Documents at or below this block count complete synchronously in Phase 1 with zero frame delay.
pub const SYNC_SEARCH_BLOCK_THRESHOLD: usize = 512;

/// Maximum viewport blocks warmed inline on the UI thread before handing off Phase 2.
const PHASE1_VIEWPORT_MAX_BLOCKS: usize = 128;

/// Upper bound on composed dirty blocks handled via block-local incremental splice before
/// falling back to a full `N = ceil(B / M)` parallel sweep on `BlockEvalPool`.
const INCREMENTAL_PATCH_MAX_BLOCKS: usize = 256;

/// Minimum floor capacity for the lock-free span cache (grows automatically on larger manuscripts).
const MIN_SPAN_CACHE_CAPACITY: usize = 65_536;

/// Minimum floor capacity for the lock-free replacement cache.
const MIN_REPL_CACHE_CAPACITY: usize = 32_768;

/// Frequency (in matched blocks) at which replacement loops poll the cancellation token.
const CANCEL_CHECK_INTERVAL: usize = 256;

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

type BlockSpanList = Arc<[(u32, u32)]>;
type ReplEpoch = (u64, u64);
type ResolvedMatchSpans = (Arc<Vec<SearchMatchSpan>>, Arc<Vec<BlockMatchRun>>);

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

/// Lock-free readable search result store and generation-keyed span/replacement caches.
pub struct SharedSearchCache {
    span_cache: Arc<BlockEvalCache<u64, Option<BlockSpanList>>>,
    repl_cache: Arc<BlockEvalCache<ReplEpoch, Arc<[String]>>>,
    publish_lock: Mutex<()>,
    latest_search_seq: Arc<AtomicU64>,
    replace_cancel_seq: Arc<AtomicU64>,
    matches: ArcSwap<Vec<SearchMatchSpan>>,
    block_runs: ArcSwap<Vec<BlockMatchRun>>,
    error: ArcSwap<Option<String>>,
    meta: ArcSwap<SearchSnapshotMeta>,
    ready_replace_all: ArcSwap<Option<ReadyReplaceAllBatch>>,
    replace_all_completed: AtomicUsize,
    replace_all_total: AtomicUsize,
    revision: AtomicU64,
    full_scan_count: AtomicU64,
    incremental_patch_count: AtomicU64,
}

impl Default for SharedSearchCache {
    fn default() -> Self {
        Self::new()
    }
}

impl SharedSearchCache {
    pub fn new() -> Self {
        Self {
            span_cache: Arc::new(BlockEvalCache::new(MIN_SPAN_CACHE_CAPACITY)),
            repl_cache: Arc::new(BlockEvalCache::new(MIN_REPL_CACHE_CAPACITY)),
            publish_lock: Mutex::new(()),
            latest_search_seq: Arc::new(AtomicU64::new(0)),
            replace_cancel_seq: Arc::new(AtomicU64::new(0)),
            matches: ArcSwap::from_pointee(Vec::new()),
            block_runs: ArcSwap::from_pointee(Vec::new()),
            error: ArcSwap::from_pointee(None),
            meta: ArcSwap::from_pointee(SearchSnapshotMeta::default()),
            ready_replace_all: ArcSwap::from_pointee(None),
            replace_all_completed: AtomicUsize::new(0),
            replace_all_total: AtomicUsize::new(0),
            revision: AtomicU64::new(0),
            full_scan_count: AtomicU64::new(0),
            incremental_patch_count: AtomicU64::new(0),
        }
    }

    pub fn matches(&self) -> Arc<Vec<SearchMatchSpan>> {
        self.matches.load_full()
    }

    pub fn block_runs(&self) -> Arc<Vec<BlockMatchRun>> {
        self.block_runs.load_full()
    }

    pub fn error(&self) -> Arc<Option<String>> {
        self.error.load_full()
    }

    pub fn meta(&self) -> SearchSnapshotMeta {
        **self.meta.load()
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
        let prev = self.ready_replace_all.swap(Arc::new(None));
        Arc::unwrap_or_clone(prev)
    }

    /// Returns `(completed_matches, total_matches)` for any active async `Replace All` job.
    pub fn replace_all_progress(&self) -> (usize, usize) {
        (
            self.replace_all_completed.load(Ordering::Acquire),
            self.replace_all_total.load(Ordering::Acquire),
        )
    }

    fn set_replace_all_progress(&self, completed: usize, total: usize) {
        self.replace_all_total.store(total, Ordering::Release);
        self.replace_all_completed.store(completed, Ordering::Release);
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

    /// Verifies underlying lock-free cache invariants on demand.
    pub fn check_invariants(&self) {
        self.span_cache.check_invariants();
        self.repl_cache.check_invariants();
    }

    fn clear_outputs_for_seq(
        &self,
        seq: u64,
        meta: SearchSnapshotMeta,
        err: Option<String>,
    ) -> Option<u64> {
        let _guard = self.publish_lock.lock().expect("search publish lock");
        if self.latest_search_seq.load(Ordering::Acquire) != seq {
            return None;
        }
        self.matches.store(Arc::new(Vec::new()));
        self.block_runs.store(Arc::new(Vec::new()));
        self.error.store(Arc::new(err));
        self.meta.store(Arc::new(meta));
        Some(self.revision.fetch_add(1, Ordering::Release) + 1)
    }

    fn publish_results(
        &self,
        seq: u64,
        matches: Vec<SearchMatchSpan>,
        runs: Vec<BlockMatchRun>,
        meta: SearchSnapshotMeta,
    ) -> Option<u64> {
        let _guard = self.publish_lock.lock().expect("search publish lock");
        if self.latest_search_seq.load(Ordering::Acquire) != seq {
            return None;
        }
        self.matches.store(Arc::new(matches));
        self.block_runs.store(Arc::new(runs));
        self.error.store(Arc::new(None));
        self.meta.store(Arc::new(meta));
        Some(self.revision.fetch_add(1, Ordering::Release) + 1)
    }
}

struct IncrementalPatchCtx {
    seq: u64,
    prev_meta: SearchSnapshotMeta,
    delta: ComposedBlockDelta,
}

enum WorkerCommand {
    Scan(Box<ScanJob>),
    WarmReplacements(Box<WarmReplacementsJob>),
    ReplaceAll(Box<ReplaceAllWorkerJob>),
}

struct ScanJob {
    seq: u64,
    req: SearchRequest,
    pattern: Arc<CompiledSearchPattern>,
}

struct WarmReplacementsJob {
    seq: u64,
    doc_id: u64,
    buffer_id: u64,
    doc_version: u64,
    query_epoch: u64,
    replacement_epoch: u64,
    snapshot: DocumentSnapshot,
    pattern: Arc<CompiledSearchPattern>,
    replacement_template: Arc<str>,
    runs: Arc<Vec<BlockMatchRun>>,
    matches: Arc<Vec<SearchMatchSpan>>,
}

struct ReplaceAllWorkerJob {
    job_id: u64,
    cancel_token: u64,
    req: ReplaceAllRequest,
    pattern: Arc<CompiledSearchPattern>,
}

struct SearchSubscriptionConfig {
    query: SearchQuery,
    query_epoch: u64,
    replacement_epoch: u64,
    replace_mode: bool,
    last_event: Option<(u64, DocumentSnapshot, Range<usize>)>,
}

impl Default for SearchSubscriptionConfig {
    fn default() -> Self {
        Self {
            query: SearchQuery {
                pattern: String::new(),
                replacement: String::new(),
                regex_mode: true,
                exact_case: false,
                block_kind_mask: BlockKindMask::ALL,
            },
            query_epoch: 0,
            replacement_epoch: 0,
            replace_mode: false,
            last_event: None,
        }
    }
}

/// Push callback notified with the new cache `revision` after scan or `Replace All` publish.
type SearchPublishedCallback = Arc<dyn Fn(u64) + Send + Sync>;

/// Dedicated background search coordinator (`folio-search`) dispatching `N = ceil(B / M)` block
/// sweeps across `folio_core::BlockEvalPool::global()` and patching single-block edits inline.
pub struct SearchWorker {
    cmd_tx: Sender<WorkerCommand>,
    cache: Arc<SharedSearchCache>,
    ignores: Arc<SearchIgnoreStore>,
    sub_config: Mutex<SearchSubscriptionConfig>,
    submitted_scan_seq: AtomicU64,
    completed_scan_seq: Arc<AtomicU64>,
    next_replace_job_id: AtomicU64,
    submitted_replace_id: AtomicU64,
    completed_replace_id: Arc<AtomicU64>,
    on_published: Arc<RwLock<Option<SearchPublishedCallback>>>,
    _handle: Option<JoinHandle<()>>,
}

impl SearchWorker {
    pub fn spawn(cache: Arc<SharedSearchCache>) -> Self {
        let (cmd_tx, cmd_rx) = unbounded::<WorkerCommand>();
        let completed_scan_seq = Arc::new(AtomicU64::new(0));
        let completed_replace_id = Arc::new(AtomicU64::new(0));
        let on_published: Arc<RwLock<Option<SearchPublishedCallback>>> =
            Arc::new(RwLock::new(None));
        let worker_loop = SearchWorkerLoop {
            cmd_rx,
            cache: Arc::clone(&cache),
            completed_scan_seq: Arc::clone(&completed_scan_seq),
            completed_replace_id: Arc::clone(&completed_replace_id),
            on_published: Arc::clone(&on_published),
        };
        let handle = thread::Builder::new()
            .name("folio-search".into())
            .spawn(move || worker_loop.run())
            .expect("failed to spawn search worker");

        Self {
            cmd_tx,
            cache,
            ignores: Arc::new(SearchIgnoreStore::new()),
            sub_config: Mutex::new(SearchSubscriptionConfig::default()),
            submitted_scan_seq: AtomicU64::new(0),
            completed_scan_seq,
            next_replace_job_id: AtomicU64::new(0),
            submitted_replace_id: AtomicU64::new(0),
            completed_replace_id,
            on_published,
            _handle: Some(handle),
        }
    }

    /// Registers a push callback fired with the new `revision` right after `SharedSearchCache`
    /// publishes scan matches or a completed async `Replace All` batch.
    pub fn set_on_published(&self, cb: Arc<dyn Fn(u64) + Send + Sync>) {
        if let Ok(mut guard) = self.on_published.write() {
            *guard = Some(cb);
        }
    }

    pub fn cache(&self) -> &Arc<SharedSearchCache> {
        &self.cache
    }

    /// Returns the shared single-owner per-document ignore store synchronized on every edit.
    pub fn ignore_store(&self) -> Arc<SearchIgnoreStore> {
        Arc::clone(&self.ignores)
    }

    /// Updates the active search query, epochs, and replace mode used for automatic
    /// `DocumentIndexHub` broadcasts.
    pub fn set_active_config(
        &self,
        query: SearchQuery,
        query_epoch: u64,
        replacement_epoch: u64,
        replace_mode: bool,
    ) {
        if let Ok(mut cfg) = self.sub_config.lock() {
            cfg.query = query;
            cfg.query_epoch = query_epoch;
            cfg.replacement_epoch = replacement_epoch;
            cfg.replace_mode = replace_mode;
        }
    }

    /// Updates the ignored-match set associated with `doc_id`.
    pub fn set_doc_ignores(&self, doc_id: u64, ignores: Arc<SearchIgnoreSet>) {
        self.ignores.set_doc_ignores(doc_id, ignores);
    }

    /// Removes stored ignore sets for a closed document.
    pub fn remove_doc_ignores(&self, doc_id: u64) {
        self.ignores.remove_doc(doc_id);
    }

    /// Submits a search using `SYNC_SEARCH_BLOCK_THRESHOLD` for immediate small-document scans.
    pub fn submit_search(&self, req: SearchRequest) {
        self.submit_search_with_threshold(req, SYNC_SEARCH_BLOCK_THRESHOLD);
    }

    /// Submits a search with an explicit synchronous block threshold (`0` forces async Phase 2).
    pub fn submit_search_with_threshold(&self, req: SearchRequest, sync_threshold: usize) {
        self.cancel_replace_all();
        let seq = self.cache.latest_search_seq.fetch_add(1, Ordering::AcqRel) + 1;
        let Some(compiled) = self.compile_or_publish_empty(seq, &req) else {
            return;
        };

        if !req.replace_mode {
            self.cache.repl_cache.clear();
        }

        let prev_meta = self.cache.meta();
        let same_query_doc = !prev_meta.scanning
            && prev_meta.doc_id == req.doc_id
            && prev_meta.buffer_id == req.snapshot.buffer_id()
            && prev_meta.query_epoch == req.query_epoch
            && self.cache.error().is_none();

        if same_query_doc && prev_meta.doc_version == req.doc_version {
            self.handle_replacement_epoch_only_change(seq, req, Arc::new(compiled), prev_meta);
            return;
        }

        let total_blocks = req.snapshot.block_count();
        self.cache
            .span_cache
            .prepare_epoch(req.query_epoch, total_blocks);

        // Block-local incremental fast path: splice only the dirty blocks without rescanning all B.
        if same_query_doc
            && let Some(Some(delta)) = req.snapshot.composed_delta_since(prev_meta.doc_version)
            && delta.new_len <= INCREMENTAL_PATCH_MAX_BLOCKS
        {
            self.apply_incremental_patch(
                IncrementalPatchCtx {
                    seq,
                    prev_meta,
                    delta,
                },
                req,
                compiled,
            );
            return;
        }

        if total_blocks <= sync_threshold {
            self.run_complete_inline_scan(seq, &req, &compiled);
            return;
        }

        let vp_start = req.viewport_blocks.start.min(total_blocks);
        let vp_end = req
            .viewport_blocks
            .end
            .min(total_blocks)
            .min(vp_start.saturating_add(PHASE1_VIEWPORT_MAX_BLOCKS));
        let (vp_spans, vp_runs) = self.scan_inline_and_cache(&req, &compiled, vp_start..vp_end);
        if let Some(rev) = self.cache.publish_results(
            seq,
            vp_spans,
            vp_runs,
            SearchSnapshotMeta {
                doc_id: req.doc_id,
                buffer_id: req.snapshot.buffer_id(),
                doc_version: req.doc_version,
                query_epoch: req.query_epoch,
                replacement_epoch: req.replacement_epoch,
                scanning: true,
                replacements_ready: false,
            },
        ) {
            notify_search_published(&self.on_published, rev);
        }

        self.submitted_scan_seq.store(seq, Ordering::Release);
        let _ = self.cmd_tx.send(WorkerCommand::Scan(Box::new(ScanJob {
            seq,
            req,
            pattern: Arc::new(compiled),
        })));
    }

    fn apply_incremental_patch(
        &self,
        patch_ctx: IncrementalPatchCtx,
        req: SearchRequest,
        pattern: CompiledSearchPattern,
    ) {
        let IncrementalPatchCtx {
            seq,
            prev_meta,
            delta,
        } = patch_ctx;
        let total = req.snapshot.block_count();
        let dirty_range = delta.start_block..delta.new_end().min(total);
        let dirty_matched = self.cache.span_cache.eval_range_sparse_inline(
            &req.snapshot,
            dirty_range,
            &req.query_epoch,
            |block| {
                let found = pattern.find_block_spans(block, &req.ignores);
                (!found.is_empty()).then(|| Arc::<[(u32, u32)]>::from(found))
            },
        );

        let prev_matches = self.cache.matches();
        let prev_runs = self.cache.block_runs();
        let patched = splice_search_matches(&prev_matches, &prev_runs, delta, &dirty_matched);
        let (active_matches, active_runs) = match patched {
            Some((next_m, next_r)) => (Arc::new(next_m), Arc::new(next_r)),
            None => (prev_matches, prev_runs),
        };

        let same_repl_ready =
            prev_meta.replacement_epoch == req.replacement_epoch && prev_meta.replacements_ready;
        let mut replacements_ready = false;
        let mut need_bg_repls = false;
        if req.replace_mode {
            if same_repl_ready || active_runs.is_empty() {
                if !dirty_matched.is_empty() {
                    let epoch = (req.query_epoch, req.replacement_epoch);
                    self.cache
                        .repl_cache
                        .prepare_epoch(epoch, active_runs.len());
                    let dirty_runs =
                        dirty_runs_in_slice(&active_runs, delta.start_block..delta.new_end());
                    let ctx = ReplInlineCtx {
                        cache: &self.cache.repl_cache,
                        snapshot: &req.snapshot,
                        pattern: &pattern,
                        template: &req.query.replacement,
                        epoch,
                        matches: &active_matches,
                    };
                    warm_replacements_slice(&ctx, dirty_runs, &EvalCancelToken::never());
                }
                replacements_ready = true;
            } else {
                need_bg_repls = true;
            }
        }

        let next_meta = SearchSnapshotMeta {
            doc_id: req.doc_id,
            buffer_id: req.snapshot.buffer_id(),
            doc_version: req.doc_version,
            query_epoch: req.query_epoch,
            replacement_epoch: req.replacement_epoch,
            scanning: false,
            replacements_ready,
        };
        let rev = {
            let _guard = self.cache.publish_lock.lock().expect("search publish lock");
            if self.cache.latest_search_seq.load(Ordering::Acquire) != seq {
                return;
            }
            self.cache.matches.store(Arc::clone(&active_matches));
            self.cache.block_runs.store(Arc::clone(&active_runs));
            self.cache.error.store(Arc::new(None));
            self.cache.meta.store(Arc::new(next_meta));
            self.cache
                .incremental_patch_count
                .fetch_add(1, Ordering::Release);
            self.cache.revision.fetch_add(1, Ordering::Release) + 1
        };
        notify_search_published(&self.on_published, rev);

        if need_bg_repls {
            self.submitted_scan_seq.store(seq, Ordering::Release);
            let _ = self.cmd_tx.send(WorkerCommand::WarmReplacements(Box::new(
                WarmReplacementsJob {
                    seq,
                    doc_id: req.doc_id,
                    buffer_id: req.snapshot.buffer_id(),
                    doc_version: req.doc_version,
                    query_epoch: req.query_epoch,
                    replacement_epoch: req.replacement_epoch,
                    snapshot: req.snapshot,
                    pattern: Arc::new(pattern),
                    replacement_template: Arc::from(req.query.replacement.as_str()),
                    runs: active_runs,
                    matches: active_matches,
                },
            )));
        }
    }

    fn compile_or_publish_empty(
        &self,
        seq: u64,
        req: &SearchRequest,
    ) -> Option<CompiledSearchPattern> {
        let err = match CompiledSearchPattern::compile(&req.query) {
            Ok(Some(pat)) => return Some(pat),
            Ok(None) => None,
            Err(e) => Some(e),
        };
        self.cache.repl_cache.clear();
        if let Some(rev) = self.cache.clear_outputs_for_seq(
            seq,
            SearchSnapshotMeta {
                doc_id: req.doc_id,
                buffer_id: req.snapshot.buffer_id(),
                doc_version: req.doc_version,
                query_epoch: req.query_epoch,
                replacement_epoch: req.replacement_epoch,
                scanning: false,
                replacements_ready: false,
            },
            err,
        ) {
            notify_search_published(&self.on_published, rev);
        }
        None
    }

    fn scan_inline_and_cache(
        &self,
        req: &SearchRequest,
        pattern: &CompiledSearchPattern,
        range: Range<usize>,
    ) -> (Vec<SearchMatchSpan>, Vec<BlockMatchRun>) {
        let matched = self.cache.span_cache.eval_range_sparse_inline(
            &req.snapshot,
            range,
            &req.query_epoch,
            |block| {
                let found = pattern.find_block_spans(block, &req.ignores);
                (!found.is_empty()).then(|| Arc::<[(u32, u32)]>::from(found))
            },
        );
        assemble_matched_spans(&matched)
    }

    fn handle_replacement_epoch_only_change(
        &self,
        seq: u64,
        req: SearchRequest,
        pattern: Arc<CompiledSearchPattern>,
        prev_meta: SearchSnapshotMeta,
    ) {
        let runs = self.cache.block_runs();
        let same_repl = (prev_meta.replacement_epoch == req.replacement_epoch
            && prev_meta.replacements_ready)
            || runs.is_empty();
        let next_meta = SearchSnapshotMeta {
            doc_id: req.doc_id,
            buffer_id: req.snapshot.buffer_id(),
            doc_version: req.doc_version,
            query_epoch: req.query_epoch,
            replacement_epoch: req.replacement_epoch,
            scanning: false,
            replacements_ready: req.replace_mode && same_repl,
        };
        let published_rev = {
            let _guard = self.cache.publish_lock.lock().expect("search publish lock");
            if self.cache.latest_search_seq.load(Ordering::Acquire) == seq {
                self.cache.meta.store(Arc::new(next_meta));
                Some(self.cache.revision.fetch_add(1, Ordering::Release) + 1)
            } else {
                None
            }
        };
        if let Some(rev) = published_rev {
            notify_search_published(&self.on_published, rev);
        }
        if !req.replace_mode || same_repl {
            return;
        }
        let matches = self.cache.matches();
        self.submitted_scan_seq.store(seq, Ordering::Release);
        let _ = self.cmd_tx.send(WorkerCommand::WarmReplacements(Box::new(
            WarmReplacementsJob {
                seq,
                doc_id: req.doc_id,
                buffer_id: req.snapshot.buffer_id(),
                doc_version: req.doc_version,
                query_epoch: req.query_epoch,
                replacement_epoch: req.replacement_epoch,
                snapshot: req.snapshot,
                pattern,
                replacement_template: Arc::from(req.query.replacement.as_str()),
                runs,
                matches,
            },
        )));
    }

    fn run_complete_inline_scan(
        &self,
        seq: u64,
        req: &SearchRequest,
        pattern: &CompiledSearchPattern,
    ) {
        let range = 0..req.snapshot.block_count();
        let (spans, runs) = self.scan_inline_and_cache(req, pattern, range);
        let mut replacements_ready = false;
        if req.replace_mode {
            let epoch = (req.query_epoch, req.replacement_epoch);
            self.cache.repl_cache.prepare_epoch(epoch, runs.len());
            let ctx = ReplInlineCtx {
                cache: &self.cache.repl_cache,
                snapshot: &req.snapshot,
                pattern,
                template: &req.query.replacement,
                epoch,
                matches: &spans,
            };
            warm_replacements_slice(&ctx, &runs, &EvalCancelToken::never());
            replacements_ready = true;
        }
        if let Some(rev) = self.cache.publish_results(
            seq,
            spans,
            runs,
            SearchSnapshotMeta {
                doc_id: req.doc_id,
                buffer_id: req.snapshot.buffer_id(),
                doc_version: req.doc_version,
                query_epoch: req.query_epoch,
                replacement_epoch: req.replacement_epoch,
                scanning: false,
                replacements_ready,
            },
        ) {
            self.cache.full_scan_count.fetch_add(1, Ordering::Release);
            notify_search_published(&self.on_published, rev);
        }
    }

    /// Cancels any active background scan and clears published outputs.
    pub fn cancel_and_clear(&self) {
        self.cancel_replace_all();
        let seq = self.cache.latest_search_seq.fetch_add(1, Ordering::AcqRel) + 1;
        self.cache.repl_cache.clear();
        if let Some(rev) =
            self.cache
                .clear_outputs_for_seq(seq, SearchSnapshotMeta::default(), None)
        {
            notify_search_published(&self.on_published, rev);
        }
    }

    /// Synchronously assembles `Replace All` tuples from the active cache for small documents.
    pub fn assemble_inline_replace_all(
        &self,
        req: &ReplaceAllRequest,
    ) -> Option<Vec<ReplaceAllItem>> {
        let pattern = CompiledSearchPattern::compile(&req.query).ok()??;
        let runs = self.cache.block_runs();
        let matches = self.cache.matches();
        let ctx = ReplInlineCtx {
            cache: &self.cache.repl_cache,
            snapshot: &req.snapshot,
            pattern: &pattern,
            template: &req.query.replacement,
            epoch: (req.query_epoch, req.replacement_epoch),
            matches: &matches,
        };
        assemble_replace_all_items(&ctx, &runs, &EvalCancelToken::never())
    }

    /// Submits an async parallel `Replace All` job and returns its monotonic `job_id`.
    pub fn submit_replace_all(&self, req: ReplaceAllRequest) -> Option<u64> {
        let pattern = Arc::new(CompiledSearchPattern::compile(&req.query).ok()??);
        let cancel_token = self.cache.replace_cancel_seq.fetch_add(1, Ordering::AcqRel) + 1;
        self.cache.ready_replace_all.store(Arc::new(None));
        self.cache.set_replace_all_progress(0, 0);
        let job_id = self.next_replace_job_id.fetch_add(1, Ordering::AcqRel) + 1;
        self.submitted_replace_id.store(job_id, Ordering::Release);
        let _ = self
            .cmd_tx
            .send(WorkerCommand::ReplaceAll(Box::new(ReplaceAllWorkerJob {
                job_id,
                cancel_token,
                req,
                pattern,
            })));
        Some(job_id)
    }

    /// Immediately cancels any in-flight `Replace All` computation and drops unapplied batches.
    pub fn cancel_replace_all(&self) {
        self.cache.replace_cancel_seq.fetch_add(1, Ordering::AcqRel);
        self.cache.ready_replace_all.store(Arc::new(None));
        self.cache.set_replace_all_progress(0, 0);
    }

    /// Returns `true` while any background scan or `Replace All` job is still in flight.
    pub fn has_pending_work(&self) -> bool {
        let scan_pending = self.completed_scan_seq.load(Ordering::Acquire)
            < self.submitted_scan_seq.load(Ordering::Acquire);
        let replace_pending = self.completed_replace_id.load(Ordering::Acquire)
            < self.submitted_replace_id.load(Ordering::Acquire);
        scan_pending || replace_pending
    }

    /// Blocks until every queued scan and `Replace All` job completes (used in tests).
    pub fn wait_idle(&self) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while self.has_pending_work() && std::time::Instant::now() < deadline {
            thread::sleep(std::time::Duration::from_millis(2));
        }
    }
}

impl DocIndexSubscriber for SearchWorker {
    fn on_document_event(&self, event: &DocumentEvent) {
        if !event.content_changes.is_empty() {
            self.ignores
                .apply_content_changes(event.doc_id, &event.content_changes);
        }
        if !event.is_active {
            return;
        }
        let req = {
            let Ok(mut cfg) = self.sub_config.lock() else {
                return;
            };
            cfg.last_event = Some((
                event.doc_id,
                event.snapshot.clone(),
                event.viewport_blocks.clone(),
            ));
            if cfg.query.pattern.is_empty() {
                None
            } else {
                let ignores = self.ignores.snapshot_for(event.doc_id);
                Some(SearchRequest {
                    doc_id: event.doc_id,
                    doc_version: event.snapshot.version,
                    query_epoch: cfg.query_epoch,
                    replacement_epoch: cfg.replacement_epoch,
                    snapshot: event.snapshot.clone(),
                    viewport_blocks: event.viewport_blocks.clone(),
                    query: cfg.query.clone(),
                    ignores,
                    replace_mode: cfg.replace_mode,
                })
            }
        };
        if let Some(req) = req {
            self.submit_search(req);
        }
    }
}

struct SearchWorkerLoop {
    cmd_rx: Receiver<WorkerCommand>,
    cache: Arc<SharedSearchCache>,
    completed_scan_seq: Arc<AtomicU64>,
    completed_replace_id: Arc<AtomicU64>,
    on_published: Arc<RwLock<Option<SearchPublishedCallback>>>,
}

impl SearchWorkerLoop {
    fn run(self) {
        while let Ok(first) = self.cmd_rx.recv() {
            let next = self.coalesce_queued(first);
            match next {
                WorkerCommand::Scan(job) => self.run_scan_job(*job),
                WorkerCommand::WarmReplacements(job) => self.run_warm_replacements(*job),
                WorkerCommand::ReplaceAll(job) => self.run_replace_all(*job),
            }
        }
    }

    fn coalesce_queued(&self, mut current: WorkerCommand) -> WorkerCommand {
        while let Ok(newer) = self.cmd_rx.try_recv() {
            match &current {
                WorkerCommand::Scan(old) => {
                    self.completed_scan_seq.fetch_max(old.seq, Ordering::AcqRel);
                }
                WorkerCommand::WarmReplacements(old) => {
                    self.completed_scan_seq.fetch_max(old.seq, Ordering::AcqRel);
                }
                WorkerCommand::ReplaceAll(old) => {
                    self.completed_replace_id
                        .fetch_max(old.job_id, Ordering::AcqRel);
                }
            }
            current = newer;
        }
        current
    }

    fn scan_cancel_token(&self, seq: u64) -> EvalCancelToken {
        EvalCancelToken::when_neq(Arc::clone(&self.cache.latest_search_seq), seq)
    }

    fn eval_all_match_spans(
        &self,
        snapshot: DocumentSnapshot,
        query_epoch: u64,
        matcher: (Arc<CompiledSearchPattern>, Arc<SearchIgnoreSet>),
        cancel: EvalCancelToken,
    ) -> Option<(Vec<SearchMatchSpan>, Vec<BlockMatchRun>)> {
        let (pattern, ignores) = matcher;
        let matched =
            self.cache
                .span_cache
                .eval_all_sparse(snapshot, query_epoch, cancel, move |block| {
                    let found = pattern.find_block_spans(block, &ignores);
                    (!found.is_empty()).then(|| Arc::<[(u32, u32)]>::from(found))
                })?;
        Some(assemble_matched_spans(&matched))
    }

    fn run_scan_job(&self, job: ScanJob) {
        let cancel = self.scan_cancel_token(job.seq);
        let matcher = (Arc::clone(&job.pattern), Arc::clone(&job.req.ignores));
        let Some((all_matches, all_runs)) = self.eval_all_match_spans(
            job.req.snapshot.clone(),
            job.req.query_epoch,
            matcher,
            cancel.clone(),
        ) else {
            self.completed_scan_seq.fetch_max(job.seq, Ordering::AcqRel);
            return;
        };

        let published_rev = self.cache.publish_results(
            job.seq,
            all_matches,
            all_runs,
            SearchSnapshotMeta {
                doc_id: job.req.doc_id,
                buffer_id: job.req.snapshot.buffer_id(),
                doc_version: job.req.doc_version,
                query_epoch: job.req.query_epoch,
                replacement_epoch: job.req.replacement_epoch,
                scanning: false,
                replacements_ready: false,
            },
        );
        if let Some(rev) = published_rev {
            self.cache.full_scan_count.fetch_add(1, Ordering::Release);
            notify_search_published(&self.on_published, rev);
        }

        if published_rev.is_some() && job.req.replace_mode && !cancel.is_cancelled() {
            let warm_job = WarmReplacementsJob {
                seq: job.seq,
                doc_id: job.req.doc_id,
                buffer_id: job.req.snapshot.buffer_id(),
                doc_version: job.req.doc_version,
                query_epoch: job.req.query_epoch,
                replacement_epoch: job.req.replacement_epoch,
                snapshot: job.req.snapshot,
                pattern: job.pattern,
                replacement_template: Arc::from(job.req.query.replacement.as_str()),
                runs: self.cache.block_runs(),
                matches: self.cache.matches(),
            };
            self.warm_replacements_and_publish(warm_job);
        }
        self.completed_scan_seq.fetch_max(job.seq, Ordering::AcqRel);
    }

    fn run_warm_replacements(&self, job: WarmReplacementsJob) {
        let seq = job.seq;
        self.warm_replacements_and_publish(job);
        self.completed_scan_seq.fetch_max(seq, Ordering::AcqRel);
    }

    fn warm_replacements_and_publish(&self, job: WarmReplacementsJob) {
        let cancel = self.scan_cancel_token(job.seq);
        if cancel.is_cancelled() {
            return;
        }
        let warm_req = ReplParallelJob {
            repl_cache: Arc::clone(&self.cache.repl_cache),
            snapshot: job.snapshot,
            pattern: job.pattern,
            template: job.replacement_template,
            epoch: (job.query_epoch, job.replacement_epoch),
            runs: job.runs,
            matches: job.matches,
            cancel: cancel.clone(),
        };
        if !warm_replacements_parallel(warm_req) {
            return;
        }
        let rev = {
            let _guard = self.cache.publish_lock.lock().expect("search publish lock");
            if cancel.is_cancelled() {
                return;
            }
            self.cache.meta.store(Arc::new(SearchSnapshotMeta {
                doc_id: job.doc_id,
                buffer_id: job.buffer_id,
                doc_version: job.doc_version,
                query_epoch: job.query_epoch,
                replacement_epoch: job.replacement_epoch,
                scanning: false,
                replacements_ready: true,
            }));
            self.cache.revision.fetch_add(1, Ordering::Release) + 1
        };
        notify_search_published(&self.on_published, rev);
    }

    fn run_replace_all(&self, job: ReplaceAllWorkerJob) {
        let cancel =
            EvalCancelToken::when_neq(Arc::clone(&self.cache.replace_cancel_seq), job.cancel_token);
        if cancel.is_cancelled() {
            self.completed_replace_id
                .fetch_max(job.job_id, Ordering::AcqRel);
            return;
        }

        let Some((spans, runs)) = self.resolve_spans_for_replace_all(&job, &cancel) else {
            self.completed_replace_id
                .fetch_max(job.job_id, Ordering::AcqRel);
            return;
        };

        let total_matches = spans.len();
        self.cache.set_replace_all_progress(0, total_matches);

        let epoch = (job.req.query_epoch, job.req.replacement_epoch);
        let warm_ok = warm_replacements_parallel(ReplParallelJob {
            repl_cache: Arc::clone(&self.cache.repl_cache),
            snapshot: job.req.snapshot.clone(),
            pattern: Arc::clone(&job.pattern),
            template: Arc::from(job.req.query.replacement.as_str()),
            epoch,
            runs: Arc::clone(&runs),
            matches: Arc::clone(&spans),
            cancel: cancel.clone(),
        });
        if !warm_ok {
            self.completed_replace_id
                .fetch_max(job.job_id, Ordering::AcqRel);
            return;
        }

        let inline_ctx = ReplInlineCtx {
            cache: &self.cache.repl_cache,
            snapshot: &job.req.snapshot,
            pattern: &job.pattern,
            template: &job.req.query.replacement,
            epoch,
            matches: &spans,
        };
        let mut last_notify = Instant::now();
        let Some(items) = assemble_replace_all_items_with_progress(&inline_ctx, &runs, &cancel, |done| {
            self.cache.set_replace_all_progress(done, total_matches);
            if last_notify.elapsed() >= Duration::from_millis(25) {
                let rev = self.cache.revision.fetch_add(1, Ordering::Release) + 1;
                notify_search_published(&self.on_published, rev);
                last_notify = Instant::now();
            }
        }) else {
            self.completed_replace_id
                .fetch_max(job.job_id, Ordering::AcqRel);
            return;
        };

        let mut published_rev = None;
        if !cancel.is_cancelled() {
            self.cache
                .ready_replace_all
                .store(Arc::new(Some(ReadyReplaceAllBatch {
                    job_id: job.job_id,
                    doc_id: job.req.doc_id,
                    doc_version: job.req.doc_version,
                    query_epoch: job.req.query_epoch,
                    replacement_epoch: job.req.replacement_epoch,
                    items,
                })));
            published_rev = Some(self.cache.revision.fetch_add(1, Ordering::Release) + 1);
        }
        if let Some(rev) = published_rev {
            notify_search_published(&self.on_published, rev);
        }
        self.completed_replace_id
            .fetch_max(job.job_id, Ordering::AcqRel);
    }

    fn resolve_spans_for_replace_all(
        &self,
        job: &ReplaceAllWorkerJob,
        cancel: &EvalCancelToken,
    ) -> Option<ResolvedMatchSpans> {
        let meta = self.cache.meta();
        if !meta.scanning
            && meta.doc_id == job.req.doc_id
            && meta.buffer_id == job.req.snapshot.buffer_id()
            && meta.doc_version == job.req.doc_version
            && meta.query_epoch == job.req.query_epoch
        {
            return Some((self.cache.matches(), self.cache.block_runs()));
        }

        let matcher = (Arc::clone(&job.pattern), Arc::clone(&job.req.ignores));
        let (spans, runs) = self.eval_all_match_spans(
            job.req.snapshot.clone(),
            job.req.query_epoch,
            matcher,
            cancel.clone(),
        )?;
        Some((Arc::new(spans), Arc::new(runs)))
    }
}

fn notify_search_published(slot: &RwLock<Option<SearchPublishedCallback>>, revision: u64) {
    let cb = slot.read().ok().and_then(|g| g.clone());
    if let Some(cb) = cb {
        cb(revision);
    }
}

struct ReplInlineCtx<'a> {
    cache: &'a BlockEvalCache<ReplEpoch, Arc<[String]>>,
    snapshot: &'a DocumentSnapshot,
    pattern: &'a CompiledSearchPattern,
    template: &'a str,
    epoch: ReplEpoch,
    matches: &'a [SearchMatchSpan],
}

struct ReplParallelJob {
    repl_cache: Arc<BlockEvalCache<ReplEpoch, Arc<[String]>>>,
    snapshot: DocumentSnapshot,
    pattern: Arc<CompiledSearchPattern>,
    template: Arc<str>,
    epoch: ReplEpoch,
    runs: Arc<Vec<BlockMatchRun>>,
    matches: Arc<Vec<SearchMatchSpan>>,
    cancel: EvalCancelToken,
}

fn dirty_runs_in_slice(runs: &[BlockMatchRun], range: Range<usize>) -> &[BlockMatchRun] {
    let start = runs.partition_point(|r| (r.block_idx as usize) < range.start);
    let end = runs.partition_point(|r| (r.block_idx as usize) < range.end);
    &runs[start..end]
}

fn splice_search_matches(
    prev_matches: &[SearchMatchSpan],
    prev_runs: &[BlockMatchRun],
    delta: ComposedBlockDelta,
    dirty_matched: &[(usize, BlockSpanList)],
) -> Option<(Vec<SearchMatchSpan>, Vec<BlockMatchRun>)> {
    let lo = delta.start_block;
    let old_end = delta.old_end();
    let shift = delta.block_shift();

    let run_lo = prev_runs.partition_point(|r| (r.block_idx as usize) < lo);
    let run_hi = prev_runs.partition_point(|r| (r.block_idx as usize) < old_end);
    let match_lo = prev_runs
        .get(run_lo)
        .map_or(prev_matches.len(), |r| r.first_match as usize);
    let match_hi = prev_runs
        .get(run_hi)
        .map_or(prev_matches.len(), |r| r.first_match as usize);

    // Zero-allocation fast path: in-block edit where replaced slice stays completely unmatched.
    if shift == 0 && run_lo == run_hi && dirty_matched.is_empty() {
        return None;
    }

    let dirty_match_count: usize = dirty_matched.iter().map(|(_, list)| list.len()).sum();
    let total_matches = match_lo + dirty_match_count + (prev_matches.len() - match_hi);
    let total_runs = run_lo + dirty_matched.len() + (prev_runs.len() - run_hi);

    let mut next_matches = Vec::with_capacity(total_matches);
    let mut next_runs = Vec::with_capacity(total_runs);

    next_matches.extend_from_slice(&prev_matches[..match_lo]);
    next_runs.extend_from_slice(&prev_runs[..run_lo]);

    for (block_idx, list) in dirty_matched {
        if let (Ok(b_u32), Ok(first_u32), Ok(count_u32)) = (
            u32::try_from(*block_idx),
            u32::try_from(next_matches.len()),
            u32::try_from(list.len()),
        ) {
            next_runs.push(BlockMatchRun {
                block_idx: b_u32,
                first_match: first_u32,
                count: count_u32,
            });
            for &(s, e) in list.iter() {
                next_matches.push(SearchMatchSpan {
                    block_idx: b_u32,
                    start: s,
                    end: e,
                });
            }
        }
    }

    let match_delta = next_matches.len() as isize - match_hi as isize;
    for r in &prev_runs[run_hi..] {
        next_runs.push(BlockMatchRun {
            block_idx: (r.block_idx as isize + shift) as u32,
            first_match: (r.first_match as isize + match_delta) as u32,
            count: r.count,
        });
    }
    if shift == 0 {
        next_matches.extend_from_slice(&prev_matches[match_hi..]);
    } else {
        for sp in &prev_matches[match_hi..] {
            next_matches.push(SearchMatchSpan {
                block_idx: (sp.block_idx as isize + shift) as u32,
                start: sp.start,
                end: sp.end,
            });
        }
    }
    Some((next_matches, next_runs))
}

fn assemble_matched_spans(
    matched_blocks: &[(usize, BlockSpanList)],
) -> (Vec<SearchMatchSpan>, Vec<BlockMatchRun>) {
    let total_spans: usize = matched_blocks.iter().map(|(_, list)| list.len()).sum();
    let mut all_matches = Vec::with_capacity(total_spans);
    let mut all_runs = Vec::with_capacity(matched_blocks.len());
    for (block_idx, list) in matched_blocks {
        if let (Ok(b_u32), Ok(first_u32), Ok(count_u32)) = (
            u32::try_from(*block_idx),
            u32::try_from(all_matches.len()),
            u32::try_from(list.len()),
        ) {
            all_runs.push(BlockMatchRun {
                block_idx: b_u32,
                first_match: first_u32,
                count: count_u32,
            });
            for &(s, e) in list.iter() {
                all_matches.push(SearchMatchSpan {
                    block_idx: b_u32,
                    start: s,
                    end: e,
                });
            }
        }
    }
    (all_matches, all_runs)
}

fn warm_replacements_parallel(job: ReplParallelJob) -> bool {
    if job.runs.is_empty() {
        return true;
    }
    job.repl_cache.prepare_epoch(job.epoch, job.runs.len());
    let pool = BlockEvalPool::global();
    if job.runs.len() <= 256 || pool.worker_count() <= 1 {
        let ctx = ReplInlineCtx {
            cache: &job.repl_cache,
            snapshot: &job.snapshot,
            pattern: &job.pattern,
            template: &job.template,
            epoch: job.epoch,
            matches: &job.matches,
        };
        return warm_replacements_slice(&ctx, &job.runs, &job.cancel);
    }

    let ranges = BlockEvalPool::partition_blocks(job.runs.len(), pool.worker_count());
    let shared = Arc::new(job);
    let outcomes = pool.map_parallel(ranges, move |range| {
        let ctx = ReplInlineCtx {
            cache: &shared.repl_cache,
            snapshot: &shared.snapshot,
            pattern: &shared.pattern,
            template: &shared.template,
            epoch: shared.epoch,
            matches: &shared.matches,
        };
        warm_replacements_slice(&ctx, &shared.runs[range], &shared.cancel)
    });
    outcomes.into_iter().all(|ok| ok)
}

fn warm_replacements_slice(
    ctx: &ReplInlineCtx<'_>,
    runs: &[BlockMatchRun],
    cancel: &EvalCancelToken,
) -> bool {
    let mut scratch_spans: Vec<(u32, u32)> = Vec::new();
    for (idx, run) in runs.iter().enumerate() {
        if idx % CANCEL_CHECK_INTERVAL == 0 && cancel.is_cancelled() {
            return false;
        }
        let block_idx = run.block_idx as usize;
        if block_idx >= ctx.snapshot.block_count() {
            continue;
        }
        let block = ctx.snapshot.block(block_idx);
        if ctx.cache.get(&ctx.epoch, block.generation).is_some() {
            continue;
        }
        let first = run.first_match as usize;
        let end = (first + run.count as usize).min(ctx.matches.len());
        scratch_spans.clear();
        scratch_spans.extend(ctx.matches[first..end].iter().map(|sp| (sp.start, sp.end)));
        let repls = ctx
            .pattern
            .compute_block_replacements(block, &scratch_spans, ctx.template);
        ctx.cache
            .insert(&ctx.epoch, block.generation, Arc::<[String]>::from(repls));
    }
    true
}

fn assemble_replace_all_items(
    ctx: &ReplInlineCtx<'_>,
    runs: &[BlockMatchRun],
    cancel: &EvalCancelToken,
) -> Option<Vec<ReplaceAllItem>> {
    assemble_replace_all_items_with_progress(ctx, runs, cancel, |_| {})
}

fn assemble_replace_all_items_with_progress(
    ctx: &ReplInlineCtx<'_>,
    runs: &[BlockMatchRun],
    cancel: &EvalCancelToken,
    mut on_progress: impl FnMut(usize),
) -> Option<Vec<ReplaceAllItem>> {
    let mut items = Vec::with_capacity(ctx.matches.len());
    let mut scratch_spans: Vec<(u32, u32)> = Vec::new();
    for (idx, run) in runs.iter().enumerate() {
        if idx % CANCEL_CHECK_INTERVAL == 0 {
            if cancel.is_cancelled() {
                return None;
            }
            if idx > 0 {
                on_progress(items.len());
            }
        }
        let block_idx = run.block_idx as usize;
        if block_idx >= ctx.snapshot.block_count() {
            continue;
        }
        let first = run.first_match as usize;
        let end = (first + run.count as usize).min(ctx.matches.len());
        let spans = &ctx.matches[first..end];
        let block = ctx.snapshot.block(block_idx);
        let cached = ctx
            .cache
            .get(&ctx.epoch, block.generation)
            .filter(|list| list.len() == spans.len());
        let computed;
        let repls: &[String] = if let Some(ref hit) = cached {
            hit.as_ref()
        } else {
            scratch_spans.clear();
            scratch_spans.extend(spans.iter().map(|sp| (sp.start, sp.end)));
            computed = ctx
                .pattern
                .compute_block_replacements(block, &scratch_spans, ctx.template);
            &computed
        };
        for (sp, repl) in spans.iter().zip(repls.iter()) {
            items.push((block_idx, block.id, sp.raw_range(), repl.clone()));
        }
    }
    Some(items)
}
