//! Background `HeightConvergence` worker that shapes off-screen blocks using O(1)
//! `DocumentSnapshot` clones, writes `Shaped` entries directly into `SharedBlockCache`,
//! and streams measured heights so total scroll height converges with zero UI-thread stalls.

use crate::block_cache::{
    BlockCacheKey, DEFAULT_SHAPED_LIMIT, SharedBlockCache, effective_block_typography,
};
use crate::fonts::FontLibrary;
use crate::layout::{ParagraphLayoutEngine, TypographyConfig};
use crossbeam_channel::{Receiver, Sender, bounded, unbounded};
use folio_core::{BlockData, DocumentSnapshot, project_block_data, resolve_citation_label};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// Maximum block radius measured on each side of `viewport_center` when a document exceeds
/// `DEFAULT_SHAPED_LIMIT` (`8,192` blocks), keeping large-manuscript convergence fast (~2,048
/// blocks around the active viewport) without thrashing `SharedBlockCache` or spinning forever.
pub const CONVERGENCE_LARGE_DOC_RADIUS: usize = 1_024;

/// One off-screen block height measurement produced by the background worker.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeasuredBlockHeight {
    pub version: u64,
    pub block_idx: usize,
    pub generation: u64,
    pub height_px: f32,
}

/// Controls which blocks the background worker visits during a convergence pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConvergenceScope {
    /// Visit only blocks whose `BlockSumTree` height is still `Estimated`.
    #[default]
    OnlyUnmeasured,
    /// Visit every block in the snapshot (used after typography or citation-label changes).
    AllBlocks,
}

/// Input job submitted to `HeightConvergenceWorker`.
#[derive(Clone)]
pub struct ConvergenceJob {
    pub snapshot: DocumentSnapshot,
    pub config: TypographyConfig,
    pub citation_labels: Arc<HashMap<String, String>>,
    pub labels_epoch: u64,
    pub scope: ConvergenceScope,
    /// Block index near the active viewport center; convergence radiates outward from here.
    pub viewport_center: usize,
}

/// Handle to the background height convergence worker thread.
pub struct HeightConvergenceWorker {
    job_tx: Sender<(u64, ConvergenceJob)>,
    result_rx: Receiver<MeasuredBlockHeight>,
    submitted_seq: AtomicU64,
    completed_seq: Arc<AtomicU64>,
    last_viewport_center: AtomicUsize,
    _handle: Option<JoinHandle<()>>,
}

impl HeightConvergenceWorker {
    /// Spawns a standalone worker with its own internal `SharedBlockCache` (used in isolated tests).
    pub fn spawn() -> Self {
        Self::spawn_with_cache(Arc::new(SharedBlockCache::<(), ()>::new()))
    }

    /// Spawns the background convergence worker connected to a shared progressive `SharedBlockCache`.
    ///
    /// As the worker shapes each off-screen prose block, it inserts `(DisplayProjection, PositionedParagraph)`
    /// directly into `cache` at the `Shaped` stage using the exact same `effective_block_typography`
    /// and citation labels as the UI renderer.
    pub fn spawn_with_cache<S, F>(cache: Arc<SharedBlockCache<S, F>>) -> Self
    where
        S: Eq + Copy + Send + Sync + 'static,
        F: Send + Sync + 'static,
    {
        Self::spawn_with_cache_and_fonts(cache, FontLibrary::load_default())
    }

    /// Spawns the background convergence worker reusing a pre-loaded `FontLibrary`.
    pub fn spawn_with_cache_and_fonts<S, F>(
        cache: Arc<SharedBlockCache<S, F>>,
        fonts: FontLibrary,
    ) -> Self
    where
        S: Eq + Copy + Send + Sync + 'static,
        F: Send + Sync + 'static,
    {
        let (job_tx, job_rx) = unbounded::<(u64, ConvergenceJob)>();
        let (result_tx, result_rx) = bounded::<MeasuredBlockHeight>(4096);
        let completed_seq = Arc::new(AtomicU64::new(0));
        let completed_bg = Arc::clone(&completed_seq);

        let handle = thread::Builder::new()
            .name("folio-height-convergence".into())
            .spawn(move || {
                let mut engine = ParagraphLayoutEngine::new(fonts);
                run_convergence_loop(&mut engine, &cache, &job_rx, &result_tx, &completed_bg);
            })
            .expect("failed to spawn height convergence worker");

        Self {
            job_tx,
            result_rx,
            submitted_seq: AtomicU64::new(0),
            completed_seq,
            last_viewport_center: AtomicUsize::new(0),
            _handle: Some(handle),
        }
    }

    /// Submits a full `ConvergenceJob` with citation labels and scan scope, superseding older queued jobs.
    pub fn submit_job(&self, job: ConvergenceJob) {
        self.last_viewport_center
            .store(job.viewport_center, Ordering::Relaxed);
        let seq = self.submitted_seq.fetch_add(1, Ordering::AcqRel) + 1;
        let _ = self.job_tx.send((seq, job));
    }

    /// Returns the `viewport_center` of the most recently submitted convergence job.
    pub fn last_viewport_center(&self) -> usize {
        self.last_viewport_center.load(Ordering::Relaxed)
    }

    /// Submits a snapshot with default empty citation labels and `OnlyUnmeasured` scope.
    pub fn submit(&self, snapshot: DocumentSnapshot, config: TypographyConfig) {
        self.submit_job(ConvergenceJob {
            snapshot,
            config,
            citation_labels: Arc::new(HashMap::new()),
            labels_epoch: 0,
            scope: ConvergenceScope::OnlyUnmeasured,
            viewport_center: 0,
        });
    }

    /// Returns `true` while any submitted convergence job has not yet completed or buffered
    /// results are waiting to be drained, allowing the UI to turn off polling when idle.
    pub fn has_pending_work(&self) -> bool {
        self.completed_seq.load(Ordering::Acquire) < self.submitted_seq.load(Ordering::Acquire)
            || !self.result_rx.is_empty()
    }

    /// Non-blocking drain of all ready background height measurements.
    pub fn drain_ready(&self) -> Vec<MeasuredBlockHeight> {
        self.drain_ready_up_to(usize::MAX)
    }

    /// Non-blocking drain of at most `max_count` ready background height measurements so UI
    /// convergence ticks stay strictly sub-millisecond even on multi-million-word documents.
    pub fn drain_ready_up_to(&self, max_count: usize) -> Vec<MeasuredBlockHeight> {
        let mut out = Vec::with_capacity(max_count.min(256));
        while out.len() < max_count {
            let Ok(m) = self.result_rx.try_recv() else {
                break;
            };
            out.push(m);
        }
        out
    }

    /// Blocking receive of one measurement with timeout.
    pub fn recv_timeout(&self, timeout: Duration) -> Option<MeasuredBlockHeight> {
        self.result_rx.recv_timeout(timeout).ok()
    }
}

fn run_convergence_loop<S, F>(
    engine: &mut ParagraphLayoutEngine,
    cache: &SharedBlockCache<S, F>,
    job_rx: &Receiver<(u64, ConvergenceJob)>,
    result_tx: &Sender<MeasuredBlockHeight>,
    completed_bg: &AtomicU64,
) where
    S: Eq + Copy + Send + Sync + 'static,
    F: Send + Sync + 'static,
{
    while let Ok((seq, job)) = job_rx.recv() {
        let (seq, job) = coalesce_queued_jobs(job_rx, seq, job);
        match process_convergence_job(engine, cache, &job, job_rx, result_tx) {
            Some(true) => completed_bg.store(seq, Ordering::Release),
            Some(false) => {}
            None => return,
        }
    }
}

/// Drains to the newest queued job so stale edits are skipped immediately, preserving `AllBlocks`
/// if any coalesced job requested a full re-layout.
fn coalesce_queued_jobs(
    job_rx: &Receiver<(u64, ConvergenceJob)>,
    mut seq: u64,
    mut job: ConvergenceJob,
) -> (u64, ConvergenceJob) {
    let mut scope = job.scope;
    while let Ok((newer_seq, newer)) = job_rx.try_recv() {
        if newer.scope == ConvergenceScope::AllBlocks {
            scope = ConvergenceScope::AllBlocks;
        }
        seq = newer_seq;
        job = newer;
    }
    job.scope = scope;
    (seq, job)
}

/// Measures blocks for one convergence job radiating outward from `job.viewport_center`.
/// Returns `None` if `result_tx` disconnected, `Some(false)` if aborted early for a newer queued
/// job, and `Some(true)` if finished.
fn process_convergence_job<S, F>(
    engine: &mut ParagraphLayoutEngine,
    cache: &SharedBlockCache<S, F>,
    job: &ConvergenceJob,
    job_rx: &Receiver<(u64, ConvergenceJob)>,
    result_tx: &Sender<MeasuredBlockHeight>,
) -> Option<bool>
where
    S: Eq + Copy + Send + Sync + 'static,
    F: Send + Sync + 'static,
{
    let total_blocks = job.snapshot.block_count();
    let mut cursor = RadialConvergenceCursor::new(total_blocks, job.viewport_center);
    while let Some(block_idx) = cursor.next_matching(job) {
        if !job_rx.is_empty() {
            return Some(false);
        }
        let block = job.snapshot.block(block_idx);
        let height_px = measure_block_height(engine, cache, job, block_idx);
        let msg = MeasuredBlockHeight {
            version: job.snapshot.version,
            block_idx,
            generation: block.generation,
            height_px,
        };
        result_tx.send(msg).ok()?;
    }
    Some(true)
}

/// Computes the half-open `[lo, hi)` convergence window and clamped `center` for `total_blocks`.
/// Documents up to `DEFAULT_SHAPED_LIMIT` (`8,192` blocks) converge completely; larger documents
/// converge a `2 * CONVERGENCE_LARGE_DOC_RADIUS` (`2,048`) window centered on `viewport_center`.
fn convergence_window(total_blocks: usize, viewport_center: usize) -> (usize, usize, usize) {
    if total_blocks == 0 {
        return (0, 0, 0);
    }
    let center = viewport_center.min(total_blocks - 1);
    if total_blocks <= DEFAULT_SHAPED_LIMIT {
        return (0, total_blocks, center);
    }
    let span = (CONVERGENCE_LARGE_DOC_RADIUS * 2).min(total_blocks);
    let lo = center
        .saturating_sub(CONVERGENCE_LARGE_DOC_RADIUS)
        .min(total_blocks - span);
    (lo, lo + span, center)
}

struct RadialConvergenceCursor {
    lo: usize,
    hi: usize,
    right: usize,
    left_next: Option<usize>,
    prefer_right: bool,
}

impl RadialConvergenceCursor {
    fn new(total_blocks: usize, viewport_center: usize) -> Self {
        let (lo, hi, center) = convergence_window(total_blocks, viewport_center);
        Self {
            lo,
            hi,
            right: center,
            left_next: center.checked_sub(1).filter(|&i| i >= lo),
            prefer_right: true,
        }
    }

    fn next_matching(&mut self, job: &ConvergenceJob) -> Option<usize> {
        let first_right = self.prefer_right;
        self.prefer_right = !self.prefer_right;
        if first_right {
            self.advance_right(job).or_else(|| self.advance_left(job))
        } else {
            self.advance_left(job).or_else(|| self.advance_right(job))
        }
    }

    fn advance_right(&mut self, job: &ConvergenceJob) -> Option<usize> {
        if self.right >= self.hi {
            return None;
        }
        let idx = match job.scope {
            ConvergenceScope::OnlyUnmeasured => job
                .snapshot
                .next_unmeasured_from(self.right)
                .filter(|&i| i < self.hi),
            ConvergenceScope::AllBlocks => Some(self.right),
        };
        match idx {
            Some(found) => {
                self.right = found + 1;
                Some(found)
            }
            None => {
                self.right = self.hi;
                None
            }
        }
    }

    fn advance_left(&mut self, job: &ConvergenceJob) -> Option<usize> {
        while let Some(idx) = self.left_next {
            self.left_next = if idx > self.lo { Some(idx - 1) } else { None };
            let needs_work = match job.scope {
                ConvergenceScope::AllBlocks => true,
                ConvergenceScope::OnlyUnmeasured => {
                    !job.snapshot.block(idx).height_state.is_measured()
                }
            };
            if needs_work {
                return Some(idx);
            }
        }
        None
    }
}

fn measure_block_height<S, F>(
    engine: &mut ParagraphLayoutEngine,
    cache: &SharedBlockCache<S, F>,
    job: &ConvergenceJob,
    block_idx: usize,
) -> f32
where
    S: Eq + Copy + Send + Sync + 'static,
    F: Send + Sync + 'static,
{
    let block = job.snapshot.block(block_idx);
    if let Some(block_typo) = effective_block_typography(&block.data, &job.config) {
        let effective_labels_epoch = if block.citations.is_empty() {
            0
        } else {
            job.labels_epoch
        };
        let key = BlockCacheKey::new(block.generation, effective_labels_epoch, &block_typo);
        if let Some((_, existing_laid)) = cache.peek_shaped(key) {
            return existing_laid.total_height;
        }
        let proj = Arc::new(project_block_data(&block.data, None, |items| {
            resolve_citation_label(items, &job.citation_labels)
        }));
        let laid = engine.layout_projection_cached(&proj, &block_typo);
        let height_px = laid.total_height;
        cache.insert_worker_shaped(key, proj, laid);
        return height_px;
    }
    if matches!(block.data, BlockData::Divider) {
        return 28.0;
    }
    if let BlockData::Table { rows, .. } = &block.data {
        let row_h = (job.config.font_size_px * 1.9).max(30.0);
        return row_h + 2.0 + (rows.len() as f32) * row_h + 16.0;
    }
    let proj = project_block_data(&block.data, None, |_| None);
    engine.layout_projection(&proj, &job.config).total_height
}
