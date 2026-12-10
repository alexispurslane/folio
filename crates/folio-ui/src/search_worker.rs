//! Dedicated parallel off-UI-thread `SearchWorker` and generation-keyed `SharedSearchCache`.
//!
//! Architecture:
//! - Compact 12-byte `SearchMatchSpan` entries (no per-match heap `String`s in `Find` mode)
//!   paired with a sorted sparse `BlockMatchRun` index for O(log M_blocks) lookup in both the
//!   wgpu editor renderer and the virtualized Document Map.
//! - Generation-keyed `span_cache` (`RwLock` for contention-free parallel wave reads) invalidated
//!   only when `query_epoch` changes, so single-block edits re-scan only the edited block.
//! - Separate `repl_cache` keyed by `(query_epoch, replacement_epoch, block.generation)` populated
//!   only in `Replace` mode and only for matched blocks, so typing in the replacement box never
//!   invalidates or re-runs regex matching.
//! - Viewport-first Phase 1 inline scan (`< 1 ms`), followed by ordered parallel Phase 2 waves
//!   sized from `std::thread::available_parallelism()` with atomic cancellation on the next query.
//! - Cancellable parallel `Replace All` producing a precomputed batch verified against
//!   `doc_version` before committing one atomic undoable edit on the UI thread.

use arc_swap::ArcSwap;
use crossbeam_channel::{Receiver, Sender, unbounded};
use folio_core::{
    CompiledSearchPattern, DocumentSnapshot, SearchIgnoreSet, SearchMatchSpan, SearchQuery,
};
use std::collections::HashMap;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::{self, JoinHandle};

/// Documents at or below this block count complete synchronously in Phase 1 with zero frame delay.
pub const SYNC_SEARCH_BLOCK_THRESHOLD: usize = 512;

/// Maximum viewport blocks warmed inline on the UI thread before handing off Phase 2.
const PHASE1_VIEWPORT_MAX_BLOCKS: usize = 128;

/// Blocks scanned per parallel worker chunk in Phase 2 waves.
const CHUNK_BLOCKS: usize = 4_096;

/// Frequency (in blocks) at which worker threads poll the atomic cancellation sequence.
const CANCEL_CHECK_INTERVAL: usize = 256;

/// Upper bound on cached per-generation block span entries (holds a 505k-block manuscript).
const MAX_CACHED_SPAN_BLOCKS: usize = 600_000;

/// Upper bound on cached per-generation block replacement lists (matched blocks in Replace mode).
const MAX_CACHED_REPL_BLOCKS: usize = 250_000;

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
    pub doc_version: u64,
    pub query_epoch: u64,
    pub replacement_epoch: u64,
    pub scanning: bool,
    pub replacements_ready: bool,
}

/// Precomputed single replacement tuple `(block_idx, block_id, raw_range, replacement)`.
pub type ReplaceAllItem = (usize, u64, Range<usize>, String);

type BlockSpanList = Arc<[(u32, u32)]>;
type SpanCacheEntry = (u64, Option<BlockSpanList>);
type ReplCacheEntry = (u64, Arc<[String]>);
type MatchedBlockSpans = (u32, BlockSpanList);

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

#[derive(Default)]
struct SpanCacheTable {
    query_epoch: u64,
    by_gen: HashMap<u64, Option<BlockSpanList>>,
}

#[derive(Default)]
struct ReplacementCacheTable {
    query_epoch: u64,
    replacement_epoch: u64,
    by_gen: HashMap<u64, Arc<[String]>>,
}

/// Lock-free readable search result store and generation-keyed span/replacement cache.
pub struct SharedSearchCache {
    span_cache: RwLock<SpanCacheTable>,
    repl_cache: RwLock<ReplacementCacheTable>,
    publish_lock: Mutex<()>,
    latest_search_seq: AtomicU64,
    replace_cancel_seq: AtomicU64,
    matches: ArcSwap<Vec<SearchMatchSpan>>,
    block_runs: ArcSwap<Vec<BlockMatchRun>>,
    error: ArcSwap<Option<String>>,
    meta: ArcSwap<SearchSnapshotMeta>,
    ready_replace_all: ArcSwap<Option<ReadyReplaceAllBatch>>,
    revision: AtomicU64,
}

impl Default for SharedSearchCache {
    fn default() -> Self {
        Self::new()
    }
}

impl SharedSearchCache {
    pub fn new() -> Self {
        Self {
            span_cache: RwLock::new(SpanCacheTable::default()),
            repl_cache: RwLock::new(ReplacementCacheTable::default()),
            publish_lock: Mutex::new(()),
            latest_search_seq: AtomicU64::new(0),
            replace_cancel_seq: AtomicU64::new(0),
            matches: ArcSwap::from_pointee(Vec::new()),
            block_runs: ArcSwap::from_pointee(Vec::new()),
            error: ArcSwap::from_pointee(None),
            meta: ArcSwap::from_pointee(SearchSnapshotMeta::default()),
            ready_replace_all: ArcSwap::from_pointee(None),
            revision: AtomicU64::new(0),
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

    /// Takes any completed async `Replace All` batch waiting for commit on the UI thread.
    pub fn take_ready_replace_all(&self) -> Option<ReadyReplaceAllBatch> {
        let prev = self.ready_replace_all.swap(Arc::new(None));
        Arc::unwrap_or_clone(prev)
    }

    /// Returns a cached expanded replacement string for one match inside `generation` if warmed.
    pub fn cached_replacement(
        &self,
        generation: u64,
        query_epoch: u64,
        replacement_epoch: u64,
        match_offset_in_block: usize,
    ) -> Option<String> {
        let guard = self.repl_cache.read().expect("search repl cache read");
        if guard.query_epoch != query_epoch || guard.replacement_epoch != replacement_epoch {
            return None;
        }
        guard
            .by_gen
            .get(&generation)
            .and_then(|list| list.get(match_offset_in_block))
            .cloned()
    }

    /// Number of block generations currently cached in the span cache.
    pub fn cached_span_block_count(&self) -> usize {
        self.span_cache
            .read()
            .expect("search span cache read")
            .by_gen
            .len()
    }

    /// Number of matched block generations currently cached in the replacement cache.
    pub fn cached_replacement_block_count(&self) -> usize {
        self.repl_cache
            .read()
            .expect("search repl cache read")
            .by_gen
            .len()
    }

    fn clear_outputs_for_seq(&self, seq: u64, meta: SearchSnapshotMeta, err: Option<String>) {
        let _guard = self.publish_lock.lock().expect("search publish lock");
        if self.latest_search_seq.load(Ordering::Acquire) != seq {
            return;
        }
        self.matches.store(Arc::new(Vec::new()));
        self.block_runs.store(Arc::new(Vec::new()));
        self.error.store(Arc::new(err));
        self.meta.store(Arc::new(meta));
        self.revision.fetch_add(1, Ordering::Release);
    }

    fn publish_wave(
        &self,
        seq: u64,
        matches: Vec<SearchMatchSpan>,
        runs: Vec<BlockMatchRun>,
        meta: SearchSnapshotMeta,
    ) -> bool {
        let _guard = self.publish_lock.lock().expect("search publish lock");
        if self.latest_search_seq.load(Ordering::Acquire) != seq {
            return false;
        }
        self.matches.store(Arc::new(matches));
        self.block_runs.store(Arc::new(runs));
        self.error.store(Arc::new(None));
        self.meta.store(Arc::new(meta));
        self.revision.fetch_add(1, Ordering::Release);
        true
    }

    fn merge_span_entries(&self, query_epoch: u64, entries: Vec<SpanCacheEntry>) {
        if entries.is_empty() {
            return;
        }
        let mut guard = self.span_cache.write().expect("search span cache write");
        if guard.query_epoch != query_epoch {
            guard.by_gen.clear();
            guard.query_epoch = query_epoch;
        }
        if guard.by_gen.len() + entries.len() > MAX_CACHED_SPAN_BLOCKS {
            guard.by_gen.clear();
        }
        for (gen_id, spans) in entries {
            guard.by_gen.insert(gen_id, spans);
        }
    }

    fn merge_repl_entries(
        &self,
        query_epoch: u64,
        replacement_epoch: u64,
        entries: Vec<ReplCacheEntry>,
    ) {
        if entries.is_empty() {
            return;
        }
        let mut guard = self.repl_cache.write().expect("search repl cache write");
        if guard.query_epoch != query_epoch || guard.replacement_epoch != replacement_epoch {
            guard.by_gen.clear();
            guard.query_epoch = query_epoch;
            guard.replacement_epoch = replacement_epoch;
        }
        if guard.by_gen.len() + entries.len() > MAX_CACHED_REPL_BLOCKS {
            guard.by_gen.clear();
        }
        for (gen_id, repls) in entries {
            guard.by_gen.insert(gen_id, repls);
        }
    }

    fn reset_span_cache_if_stale(&self, query_epoch: u64) {
        let mut guard = self.span_cache.write().expect("search span cache write");
        if guard.query_epoch != query_epoch {
            guard.by_gen.clear();
            guard.query_epoch = query_epoch;
        }
    }

    fn clear_repl_cache(&self) {
        let mut guard = self.repl_cache.write().expect("search repl cache write");
        guard.by_gen.clear();
        guard.query_epoch = 0;
        guard.replacement_epoch = 0;
    }
}

enum WorkerCommand {
    Scan(Box<ScanJob>),
    WarmReplacements(Box<WarmReplacementsJob>),
    ReplaceAll(Box<ReplaceAllWorkerJob>),
}

struct ViewportCarry {
    range: Range<usize>,
    spans: Vec<SearchMatchSpan>,
    runs: Vec<BlockMatchRun>,
}

struct ScanJob {
    seq: u64,
    req: SearchRequest,
    pattern: CompiledSearchPattern,
    viewport: ViewportCarry,
}

struct WarmReplacementsJob {
    seq: u64,
    doc_id: u64,
    doc_version: u64,
    query_epoch: u64,
    replacement_epoch: u64,
    snapshot: DocumentSnapshot,
    pattern: CompiledSearchPattern,
    replacement_template: String,
    runs: Arc<Vec<BlockMatchRun>>,
    matches: Arc<Vec<SearchMatchSpan>>,
}

struct ReplaceAllWorkerJob {
    job_id: u64,
    cancel_token: u64,
    req: ReplaceAllRequest,
    pattern: CompiledSearchPattern,
}

/// Dedicated background search coordinator (`folio-search`) fanning out chunk scans across CPU cores.
pub struct SearchWorker {
    cmd_tx: Sender<WorkerCommand>,
    cache: Arc<SharedSearchCache>,
    submitted_scan_seq: AtomicU64,
    completed_scan_seq: Arc<AtomicU64>,
    next_replace_job_id: AtomicU64,
    submitted_replace_id: AtomicU64,
    completed_replace_id: Arc<AtomicU64>,
    _handle: Option<JoinHandle<()>>,
}

impl SearchWorker {
    pub fn spawn(cache: Arc<SharedSearchCache>) -> Self {
        let (cmd_tx, cmd_rx) = unbounded::<WorkerCommand>();
        let completed_scan_seq = Arc::new(AtomicU64::new(0));
        let completed_replace_id = Arc::new(AtomicU64::new(0));
        let worker_loop = SearchWorkerLoop {
            cmd_rx,
            cache: Arc::clone(&cache),
            completed_scan_seq: Arc::clone(&completed_scan_seq),
            completed_replace_id: Arc::clone(&completed_replace_id),
        };
        let handle = thread::Builder::new()
            .name("folio-search".into())
            .spawn(move || worker_loop.run())
            .expect("failed to spawn search worker");

        Self {
            cmd_tx,
            cache,
            submitted_scan_seq: AtomicU64::new(0),
            completed_scan_seq,
            next_replace_job_id: AtomicU64::new(0),
            submitted_replace_id: AtomicU64::new(0),
            completed_replace_id,
            _handle: Some(handle),
        }
    }

    pub fn cache(&self) -> &Arc<SharedSearchCache> {
        &self.cache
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
            self.cache.clear_repl_cache();
        }

        // If match spans for `(doc_id, doc_version, query_epoch)` are already complete,
        // typing in the replacement box never invalidates or re-runs regex matching.
        let prev_meta = self.cache.meta();
        if !prev_meta.scanning
            && prev_meta.doc_id == req.doc_id
            && prev_meta.doc_version == req.doc_version
            && prev_meta.query_epoch == req.query_epoch
            && self.cache.error().is_none()
        {
            self.handle_replacement_epoch_only_change(seq, req, compiled, prev_meta);
            return;
        }

        let total_blocks = req.snapshot.block_count();
        self.cache.reset_span_cache_if_stale(req.query_epoch);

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
        let vp_range = vp_start..vp_end;
        let (vp_spans, vp_runs) = self.scan_inline_and_cache(&req, &compiled, vp_range.clone());
        self.cache.publish_wave(
            seq,
            vp_spans.clone(),
            vp_runs.clone(),
            SearchSnapshotMeta {
                doc_id: req.doc_id,
                doc_version: req.doc_version,
                query_epoch: req.query_epoch,
                replacement_epoch: req.replacement_epoch,
                scanning: true,
                replacements_ready: false,
            },
        );

        self.submitted_scan_seq.store(seq, Ordering::Release);
        let _ = self.cmd_tx.send(WorkerCommand::Scan(Box::new(ScanJob {
            seq,
            req,
            pattern: compiled,
            viewport: ViewportCarry {
                range: vp_range,
                spans: vp_spans,
                runs: vp_runs,
            },
        })));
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
        self.cache.clear_repl_cache();
        self.cache.clear_outputs_for_seq(
            seq,
            SearchSnapshotMeta {
                doc_id: req.doc_id,
                doc_version: req.doc_version,
                query_epoch: req.query_epoch,
                replacement_epoch: req.replacement_epoch,
                scanning: false,
                replacements_ready: false,
            },
            err,
        );
        None
    }

    fn scan_inline_and_cache(
        &self,
        req: &SearchRequest,
        pattern: &CompiledSearchPattern,
        range: Range<usize>,
    ) -> (Vec<SearchMatchSpan>, Vec<BlockMatchRun>) {
        let ctx = ScanChunkCtx {
            cache: &self.cache,
            snapshot: &req.snapshot,
            pattern,
            ignores: &req.ignores,
            query_epoch: req.query_epoch,
        };
        let chunk = scan_chunk_inner(&ctx, range, || false).expect("inline scan never cancels");
        self.cache
            .merge_span_entries(req.query_epoch, chunk.new_entries);
        let mut spans = Vec::new();
        let mut runs = Vec::new();
        append_chunk_matches(&mut spans, &mut runs, &chunk.matched_blocks);
        (spans, runs)
    }

    fn handle_replacement_epoch_only_change(
        &self,
        seq: u64,
        req: SearchRequest,
        pattern: CompiledSearchPattern,
        prev_meta: SearchSnapshotMeta,
    ) {
        let runs = self.cache.block_runs();
        let same_repl = (prev_meta.replacement_epoch == req.replacement_epoch
            && prev_meta.replacements_ready)
            || runs.is_empty();
        let next_meta = SearchSnapshotMeta {
            doc_id: req.doc_id,
            doc_version: req.doc_version,
            query_epoch: req.query_epoch,
            replacement_epoch: req.replacement_epoch,
            scanning: false,
            replacements_ready: req.replace_mode && same_repl,
        };
        {
            let _guard = self.cache.publish_lock.lock().expect("search publish lock");
            if self.cache.latest_search_seq.load(Ordering::Acquire) == seq {
                self.cache.meta.store(Arc::new(next_meta));
                self.cache.revision.fetch_add(1, Ordering::Release);
            }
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
                doc_version: req.doc_version,
                query_epoch: req.query_epoch,
                replacement_epoch: req.replacement_epoch,
                snapshot: req.snapshot,
                pattern,
                replacement_template: req.query.replacement,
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
            let ctx = ReplComputeCtx {
                cache: &self.cache,
                doc_id: req.doc_id,
                doc_version: req.doc_version,
                snapshot: &req.snapshot,
                pattern,
                replacement_template: &req.query.replacement,
                query_epoch: req.query_epoch,
                replacement_epoch: req.replacement_epoch,
                matches: &spans,
            };
            let repl_entries =
                compute_replacements_slice(&ctx, &runs, || false).unwrap_or_default();
            self.cache
                .merge_repl_entries(req.query_epoch, req.replacement_epoch, repl_entries);
            replacements_ready = true;
        }
        self.cache.publish_wave(
            seq,
            spans,
            runs,
            SearchSnapshotMeta {
                doc_id: req.doc_id,
                doc_version: req.doc_version,
                query_epoch: req.query_epoch,
                replacement_epoch: req.replacement_epoch,
                scanning: false,
                replacements_ready,
            },
        );
    }

    /// Cancels any active background scan and clears published outputs.
    pub fn cancel_and_clear(&self) {
        self.cancel_replace_all();
        let seq = self.cache.latest_search_seq.fetch_add(1, Ordering::AcqRel) + 1;
        self.cache.clear_repl_cache();
        self.cache
            .clear_outputs_for_seq(seq, SearchSnapshotMeta::default(), None);
    }

    /// Synchronously assembles `Replace All` tuples from the active cache for small documents.
    pub fn assemble_inline_replace_all(
        &self,
        req: &ReplaceAllRequest,
    ) -> Option<Vec<ReplaceAllItem>> {
        let pattern = CompiledSearchPattern::compile(&req.query).ok()??;
        let runs = self.cache.block_runs();
        let matches = self.cache.matches();
        let ctx = ReplComputeCtx {
            cache: &self.cache,
            doc_id: req.doc_id,
            doc_version: req.doc_version,
            snapshot: &req.snapshot,
            pattern: &pattern,
            replacement_template: &req.query.replacement,
            query_epoch: req.query_epoch,
            replacement_epoch: req.replacement_epoch,
            matches: &matches,
        };
        assemble_replace_all_items(&ctx, &runs, || false)
    }

    /// Submits an async parallel `Replace All` job and returns its monotonic `job_id`.
    pub fn submit_replace_all(&self, req: ReplaceAllRequest) -> Option<u64> {
        let pattern = CompiledSearchPattern::compile(&req.query).ok()??;
        let cancel_token = self.cache.replace_cancel_seq.fetch_add(1, Ordering::AcqRel) + 1;
        self.cache.ready_replace_all.store(Arc::new(None));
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

struct SearchWorkerLoop {
    cmd_rx: Receiver<WorkerCommand>,
    cache: Arc<SharedSearchCache>,
    completed_scan_seq: Arc<AtomicU64>,
    completed_replace_id: Arc<AtomicU64>,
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

    fn is_scan_cancelled(&self, seq: u64) -> bool {
        self.cache.latest_search_seq.load(Ordering::Acquire) != seq
    }

    fn run_scan_job(&self, job: ScanJob) {
        let total_blocks = job.req.snapshot.block_count();
        let workers = parallel_worker_count();
        let wave_blocks = CHUNK_BLOCKS * workers;

        let mut all_matches: Vec<SearchMatchSpan> = Vec::new();
        let mut all_runs: Vec<BlockMatchRun> = Vec::new();

        let mut wave_start = 0usize;
        while wave_start < total_blocks {
            if self.is_scan_cancelled(job.seq) {
                self.completed_scan_seq.fetch_max(job.seq, Ordering::AcqRel);
                return;
            }
            let wave_end = (wave_start + wave_blocks).min(total_blocks);
            let Some(chunk_outputs) = self.scan_wave_parallel(&job, wave_start..wave_end, workers)
            else {
                self.completed_scan_seq.fetch_max(job.seq, Ordering::AcqRel);
                return;
            };

            let mut new_cache_entries = Vec::new();
            for chunk in chunk_outputs {
                append_chunk_matches(&mut all_matches, &mut all_runs, &chunk.matched_blocks);
                new_cache_entries.extend(chunk.new_entries);
            }
            self.cache
                .merge_span_entries(job.req.query_epoch, new_cache_entries);

            let is_final = wave_end >= total_blocks;
            let (pub_matches, pub_runs) = if is_final {
                (all_matches.clone(), all_runs.clone())
            } else {
                assemble_progressive_with_viewport(&all_matches, &all_runs, wave_end, &job.viewport)
            };

            let published = self.cache.publish_wave(
                job.seq,
                pub_matches,
                pub_runs,
                SearchSnapshotMeta {
                    doc_id: job.req.doc_id,
                    doc_version: job.req.doc_version,
                    query_epoch: job.req.query_epoch,
                    replacement_epoch: job.req.replacement_epoch,
                    scanning: !is_final,
                    replacements_ready: false,
                },
            );
            if !published {
                self.completed_scan_seq.fetch_max(job.seq, Ordering::AcqRel);
                return;
            }
            wave_start = wave_end;
        }

        if job.req.replace_mode && !self.is_scan_cancelled(job.seq) {
            let ctx = ReplComputeCtx {
                cache: &self.cache,
                doc_id: job.req.doc_id,
                doc_version: job.req.doc_version,
                snapshot: &job.req.snapshot,
                pattern: &job.pattern,
                replacement_template: &job.req.query.replacement,
                query_epoch: job.req.query_epoch,
                replacement_epoch: job.req.replacement_epoch,
                matches: &all_matches,
            };
            self.warm_replacements_parallel(job.seq, &ctx, &all_runs);
        }
        self.completed_scan_seq.fetch_max(job.seq, Ordering::AcqRel);
    }

    fn scan_wave_parallel(
        &self,
        job: &ScanJob,
        wave_range: Range<usize>,
        workers: usize,
    ) -> Option<Vec<ChunkScanOutput>> {
        let ranges = partition_ranges(wave_range, CHUNK_BLOCKS);
        let ctx = ScanChunkCtx {
            cache: &self.cache,
            snapshot: &job.req.snapshot,
            pattern: &job.pattern,
            ignores: &job.req.ignores,
            query_epoch: job.req.query_epoch,
        };
        run_parallel_chunks(&ctx, ranges, workers, || self.is_scan_cancelled(job.seq))
    }

    fn run_warm_replacements(&self, job: WarmReplacementsJob) {
        if !self.is_scan_cancelled(job.seq) {
            let ctx = ReplComputeCtx {
                cache: &self.cache,
                doc_id: job.doc_id,
                doc_version: job.doc_version,
                snapshot: &job.snapshot,
                pattern: &job.pattern,
                replacement_template: &job.replacement_template,
                query_epoch: job.query_epoch,
                replacement_epoch: job.replacement_epoch,
                matches: &job.matches,
            };
            self.warm_replacements_parallel(job.seq, &ctx, &job.runs);
        }
        self.completed_scan_seq.fetch_max(job.seq, Ordering::AcqRel);
    }

    fn warm_replacements_parallel(
        &self,
        seq: u64,
        ctx: &ReplComputeCtx<'_>,
        runs: &[BlockMatchRun],
    ) {
        let workers = parallel_worker_count();
        let Some(entries) =
            compute_replacements_parallel(ctx, runs, workers, || self.is_scan_cancelled(seq))
        else {
            return;
        };
        self.cache
            .merge_repl_entries(ctx.query_epoch, ctx.replacement_epoch, entries);
        let _guard = self.cache.publish_lock.lock().expect("search publish lock");
        if self.cache.latest_search_seq.load(Ordering::Acquire) != seq {
            return;
        }
        self.cache.meta.store(Arc::new(SearchSnapshotMeta {
            doc_id: ctx.doc_id,
            doc_version: ctx.doc_version,
            query_epoch: ctx.query_epoch,
            replacement_epoch: ctx.replacement_epoch,
            scanning: false,
            replacements_ready: true,
        }));
        self.cache.revision.fetch_add(1, Ordering::Release);
    }

    fn run_replace_all(&self, job: ReplaceAllWorkerJob) {
        let is_cancelled =
            || self.cache.replace_cancel_seq.load(Ordering::Acquire) != job.cancel_token;
        if is_cancelled() {
            self.completed_replace_id
                .fetch_max(job.job_id, Ordering::AcqRel);
            return;
        }

        let Some((spans, runs)) = self.resolve_spans_for_replace_all(&job, &is_cancelled) else {
            self.completed_replace_id
                .fetch_max(job.job_id, Ordering::AcqRel);
            return;
        };

        let repl_ctx = ReplComputeCtx {
            cache: &self.cache,
            doc_id: job.req.doc_id,
            doc_version: job.req.doc_version,
            snapshot: &job.req.snapshot,
            pattern: &job.pattern,
            replacement_template: &job.req.query.replacement,
            query_epoch: job.req.query_epoch,
            replacement_epoch: job.req.replacement_epoch,
            matches: &spans,
        };
        let workers = parallel_worker_count();
        let Some(new_repls) =
            compute_replacements_parallel(&repl_ctx, &runs, workers, is_cancelled)
        else {
            self.completed_replace_id
                .fetch_max(job.job_id, Ordering::AcqRel);
            return;
        };
        self.cache
            .merge_repl_entries(job.req.query_epoch, job.req.replacement_epoch, new_repls);

        let Some(items) = assemble_replace_all_items(&repl_ctx, &runs, is_cancelled) else {
            self.completed_replace_id
                .fetch_max(job.job_id, Ordering::AcqRel);
            return;
        };

        if !is_cancelled() {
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
            self.cache.revision.fetch_add(1, Ordering::Release);
        }
        self.completed_replace_id
            .fetch_max(job.job_id, Ordering::AcqRel);
    }

    fn resolve_spans_for_replace_all(
        &self,
        job: &ReplaceAllWorkerJob,
        is_cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Option<(Vec<SearchMatchSpan>, Vec<BlockMatchRun>)> {
        let meta = self.cache.meta();
        if !meta.scanning
            && meta.doc_id == job.req.doc_id
            && meta.doc_version == job.req.doc_version
            && meta.query_epoch == job.req.query_epoch
        {
            return Some((
                self.cache.matches().as_ref().clone(),
                self.cache.block_runs().as_ref().clone(),
            ));
        }

        let total = job.req.snapshot.block_count();
        let workers = parallel_worker_count();
        let chunk_size = total.div_ceil(workers).max(1);
        let ranges = partition_ranges(0..total, chunk_size);
        let ctx = ScanChunkCtx {
            cache: &self.cache,
            snapshot: &job.req.snapshot,
            pattern: &job.pattern,
            ignores: &job.req.ignores,
            query_epoch: job.req.query_epoch,
        };
        let chunks = run_parallel_chunks(&ctx, ranges, workers, is_cancelled)?;
        let mut spans = Vec::new();
        let mut runs = Vec::new();
        for chunk in chunks {
            append_chunk_matches(&mut spans, &mut runs, &chunk.matched_blocks);
        }
        Some((spans, runs))
    }
}

struct ScanChunkCtx<'a> {
    cache: &'a SharedSearchCache,
    snapshot: &'a DocumentSnapshot,
    pattern: &'a CompiledSearchPattern,
    ignores: &'a SearchIgnoreSet,
    query_epoch: u64,
}

struct ReplComputeCtx<'a> {
    cache: &'a SharedSearchCache,
    doc_id: u64,
    doc_version: u64,
    snapshot: &'a DocumentSnapshot,
    pattern: &'a CompiledSearchPattern,
    replacement_template: &'a str,
    query_epoch: u64,
    replacement_epoch: u64,
    matches: &'a [SearchMatchSpan],
}

struct ChunkScanOutput {
    matched_blocks: Vec<MatchedBlockSpans>,
    new_entries: Vec<SpanCacheEntry>,
}

fn parallel_worker_count() -> usize {
    thread::available_parallelism()
        .map(|n| (n.get() / 2).max(1))
        .unwrap_or(2)
}

fn partition_ranges(total: Range<usize>, chunk_size: usize) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut pos = total.start;
    while pos < total.end {
        let end = (pos + chunk_size).min(total.end);
        ranges.push(pos..end);
        pos = end;
    }
    ranges
}

fn run_parallel_chunks<F>(
    ctx: &ScanChunkCtx<'_>,
    ranges: Vec<Range<usize>>,
    workers: usize,
    is_cancelled: F,
) -> Option<Vec<ChunkScanOutput>>
where
    F: Fn() -> bool + Sync,
{
    if ranges.len() <= 1 || workers <= 1 {
        let Some(range) = ranges.into_iter().next() else {
            return Some(Vec::new());
        };
        return scan_chunk_inner(ctx, range, &is_cancelled).map(|c| vec![c]);
    }

    let results: Vec<Option<ChunkScanOutput>> = thread::scope(|scope| {
        let handles: Vec<_> = ranges
            .into_iter()
            .map(|r| {
                let cancel = &is_cancelled;
                scope.spawn(move || scan_chunk_inner(ctx, r, cancel))
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().ok().flatten())
            .collect()
    });

    let mut ordered = Vec::with_capacity(results.len());
    for maybe in results {
        ordered.push(maybe?);
    }
    Some(ordered)
}

fn scan_chunk_inner(
    ctx: &ScanChunkCtx<'_>,
    range: Range<usize>,
    is_cancelled: impl Fn() -> bool,
) -> Option<ChunkScanOutput> {
    let mut matched_blocks = Vec::new();
    let mut new_entries = Vec::new();
    let guard = ctx.cache.span_cache.read().expect("search span cache read");
    let use_cache = guard.query_epoch == ctx.query_epoch && !guard.by_gen.is_empty();

    for (offset, block) in ctx.snapshot.iter_blocks(range.clone()).enumerate() {
        if offset % CANCEL_CHECK_INTERVAL == 0 && is_cancelled() {
            return None;
        }
        let block_idx = range.start + offset;
        let block_spans = if use_cache && let Some(cached) = guard.by_gen.get(&block.generation) {
            cached.clone()
        } else {
            let found = ctx.pattern.find_block_spans(block, ctx.ignores);
            let boxed = (!found.is_empty()).then(|| Arc::<[(u32, u32)]>::from(found));
            new_entries.push((block.generation, boxed.clone()));
            boxed
        };
        if let Some(list) = block_spans
            && let Ok(b_u32) = u32::try_from(block_idx)
        {
            matched_blocks.push((b_u32, list));
        }
    }
    Some(ChunkScanOutput {
        matched_blocks,
        new_entries,
    })
}

fn append_chunk_matches(
    all_matches: &mut Vec<SearchMatchSpan>,
    all_runs: &mut Vec<BlockMatchRun>,
    matched_blocks: &[MatchedBlockSpans],
) {
    for (b_u32, list) in matched_blocks {
        if let (Ok(first_u32), Ok(count_u32)) =
            (u32::try_from(all_matches.len()), u32::try_from(list.len()))
        {
            all_runs.push(BlockMatchRun {
                block_idx: *b_u32,
                first_match: first_u32,
                count: count_u32,
            });
            for &(s, e) in list.iter() {
                all_matches.push(SearchMatchSpan {
                    block_idx: *b_u32,
                    start: s,
                    end: e,
                });
            }
        }
    }
}

fn assemble_progressive_with_viewport(
    all_matches: &[SearchMatchSpan],
    all_runs: &[BlockMatchRun],
    wave_end: usize,
    viewport: &ViewportCarry,
) -> (Vec<SearchMatchSpan>, Vec<BlockMatchRun>) {
    if viewport.spans.is_empty() || wave_end > viewport.range.start {
        return (all_matches.to_vec(), all_runs.to_vec());
    }
    let mut matches = Vec::with_capacity(all_matches.len() + viewport.spans.len());
    matches.extend_from_slice(all_matches);
    let base_offset = matches.len() as u32;
    matches.extend_from_slice(&viewport.spans);

    let mut runs = Vec::with_capacity(all_runs.len() + viewport.runs.len());
    runs.extend_from_slice(all_runs);
    for r in &viewport.runs {
        runs.push(BlockMatchRun {
            block_idx: r.block_idx,
            first_match: r.first_match + base_offset,
            count: r.count,
        });
    }
    (matches, runs)
}

fn compute_replacements_parallel<F>(
    ctx: &ReplComputeCtx<'_>,
    runs: &[BlockMatchRun],
    workers: usize,
    is_cancelled: F,
) -> Option<Vec<ReplCacheEntry>>
where
    F: Fn() -> bool + Sync,
{
    if runs.is_empty() {
        return Some(Vec::new());
    }
    if runs.len() <= 256 || workers <= 1 {
        return compute_replacements_slice(ctx, runs, &is_cancelled);
    }

    let chunk_size = runs.len().div_ceil(workers).max(1);
    let slices: Vec<&[BlockMatchRun]> = runs.chunks(chunk_size).collect();
    let results: Vec<Option<Vec<ReplCacheEntry>>> = thread::scope(|scope| {
        let handles: Vec<_> = slices
            .into_iter()
            .map(|slice| {
                let cancel = &is_cancelled;
                scope.spawn(move || compute_replacements_slice(ctx, slice, cancel))
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().ok().flatten())
            .collect()
    });

    let mut out = Vec::new();
    for maybe in results {
        out.extend(maybe?);
    }
    Some(out)
}

fn visit_matched_blocks(
    ctx: &ReplComputeCtx<'_>,
    runs: &[BlockMatchRun],
    is_cancelled: impl Fn() -> bool,
    mut on_block: impl FnMut(&ReplacementCacheTable, usize, &folio_core::Block, &[SearchMatchSpan]),
) -> Option<()> {
    let guard = ctx.cache.repl_cache.read().expect("search repl cache read");
    for (idx, run) in runs.iter().enumerate() {
        if idx % CANCEL_CHECK_INTERVAL == 0 && is_cancelled() {
            return None;
        }
        let block_idx = run.block_idx as usize;
        if block_idx >= ctx.snapshot.block_count() {
            continue;
        }
        let first = run.first_match as usize;
        let end = (first + run.count as usize).min(ctx.matches.len());
        on_block(
            &guard,
            block_idx,
            ctx.snapshot.block(block_idx),
            &ctx.matches[first..end],
        );
    }
    Some(())
}

fn compute_replacements_slice(
    ctx: &ReplComputeCtx<'_>,
    runs: &[BlockMatchRun],
    is_cancelled: impl Fn() -> bool,
) -> Option<Vec<ReplCacheEntry>> {
    let mut new_entries = Vec::new();
    let mut scratch_spans: Vec<(u32, u32)> = Vec::new();
    visit_matched_blocks(
        ctx,
        runs,
        is_cancelled,
        |table, _block_idx, block, spans| {
            let cache_valid = table.query_epoch == ctx.query_epoch
                && table.replacement_epoch == ctx.replacement_epoch
                && table.by_gen.contains_key(&block.generation);
            if cache_valid {
                return;
            }
            scratch_spans.clear();
            scratch_spans.extend(spans.iter().map(|sp| (sp.start, sp.end)));
            let repls = ctx.pattern.compute_block_replacements(
                block,
                &scratch_spans,
                ctx.replacement_template,
            );
            new_entries.push((block.generation, Arc::<[String]>::from(repls)));
        },
    )?;
    Some(new_entries)
}

fn assemble_replace_all_items(
    ctx: &ReplComputeCtx<'_>,
    runs: &[BlockMatchRun],
    is_cancelled: impl Fn() -> bool,
) -> Option<Vec<ReplaceAllItem>> {
    let mut items = Vec::with_capacity(ctx.matches.len());
    let mut scratch_spans: Vec<(u32, u32)> = Vec::new();
    visit_matched_blocks(ctx, runs, is_cancelled, |table, block_idx, block, spans| {
        let cache_valid = table.query_epoch == ctx.query_epoch
            && table.replacement_epoch == ctx.replacement_epoch;
        let cached = cache_valid
            .then(|| table.by_gen.get(&block.generation))
            .flatten()
            .filter(|list| list.len() == spans.len());
        let computed;
        let repls: &[String] = if let Some(hit) = cached {
            hit.as_ref()
        } else {
            scratch_spans.clear();
            scratch_spans.extend(spans.iter().map(|sp| (sp.start, sp.end)));
            computed = ctx.pattern.compute_block_replacements(
                block,
                &scratch_spans,
                ctx.replacement_template,
            );
            &computed
        };
        for (sp, repl) in spans.iter().zip(repls.iter()) {
            items.push((block_idx, block.id, sp.raw_range(), repl.clone()));
        }
    })?;
    Some(items)
}
