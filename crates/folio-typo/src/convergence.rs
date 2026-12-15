//! Background `HeightConvergenceWorker` (`DocIndexSubscriber`) that shapes off-screen blocks
//! using O(1) `DocumentSnapshot` clones, writes `Shaped` entries directly into `SharedBlockCache`,
//! and emits chained persistent `TreeWriteback` batches (`O(k log B)` path-copy built off-thread
//! for O(1) root pointer swaps on the UI thread).

use crate::block_cache::{
    BlockCacheKey, DEFAULT_SHAPED_LIMIT, SharedBlockCache, effective_block_typography,
    measured_prose_block_height,
};
use crate::fonts::FontLibrary;
use crate::layout::{ParagraphLayoutEngine, TypographyConfig};
use crate::screenplay::{
    DualDialoguePair, dual_dialogue_block_tree_height, dual_dialogue_column_typography,
    dual_dialogue_pair_at,
};
use arc_swap::ArcSwap;
use crossbeam_channel::{Receiver, Sender, bounded, unbounded};
use folio_core::{
    BlockData, BlockSumTree, DocIndexSubscriber, DocumentEvent, DocumentSnapshot,
    MeasuredHeightEntry, TreeWriteback, WritebackSender, project_block_data,
    project_block_data_with_offsets, resolve_citation_label_at,
};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// Maximum block radius measured on each side of `viewport_center` when a document exceeds
/// `DEFAULT_SHAPED_LIMIT` (`8,192` blocks), keeping large-manuscript convergence fast (~2,048
/// blocks around the active viewport) without thrashing `SharedBlockCache` or spinning forever.
pub const CONVERGENCE_LARGE_DOC_RADIUS: usize = 1_024;

/// Number of measured blocks grouped into each off-thread persistent `TreeWriteback` batch.
pub const HEIGHT_WRITEBACK_BATCH_SIZE: usize = 128;

/// Provider returning `(inline_citation_labels, labels_epoch)` for a given `doc_id`.
pub type CitationLabelsProvider =
    Arc<dyn Fn(u64) -> (Arc<HashMap<String, String>>, u64) + Send + Sync>;

/// One off-screen block height measurement produced in legacy direct-channel mode.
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
    pub doc_id: u64,
    pub snapshot: DocumentSnapshot,
    pub config: TypographyConfig,
    pub citation_labels: Arc<HashMap<String, String>>,
    pub labels_epoch: u64,
    pub scope: ConvergenceScope,
    /// Block index near the active viewport center; convergence radiates outward from here.
    pub viewport_center: usize,
}

struct SubscribedState {
    config: ArcSwap<TypographyConfig>,
    labels_provider: CitationLabelsProvider,
    last_doc: Mutex<Option<(u64, DocumentSnapshot, usize)>>,
}

/// Handle to the background height convergence worker thread.
pub struct HeightConvergenceWorker {
    job_tx: Sender<(u64, ConvergenceJob)>,
    result_rx: Receiver<MeasuredBlockHeight>,
    submit_lock: Mutex<()>,
    submitted_seq: AtomicU64,
    completed_seq: Arc<AtomicU64>,
    last_viewport_center: AtomicUsize,
    subscribed: Option<SubscribedState>,
    _handle: Option<JoinHandle<()>>,
}

impl HeightConvergenceWorker {
    /// Spawns a standalone worker with its own internal `SharedBlockCache` (used in isolated tests).
    pub fn spawn() -> Self {
        Self::spawn_with_cache(Arc::new(SharedBlockCache::<(), ()>::new()))
    }

    /// Spawns the background convergence worker connected to a shared progressive `SharedBlockCache`.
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
        Self::spawn_inner(cache, fonts, None, None)
    }

    /// Spawns the background convergence worker wired to `DocumentIndexHub`: builds chained
    /// persistent `BlockSumTree` writeback batches off-thread and subscribes via `DocIndexSubscriber`.
    pub fn spawn_subscribed<S, F>(
        cache: Arc<SharedBlockCache<S, F>>,
        fonts: FontLibrary,
        writeback_tx: WritebackSender,
        initial_config: TypographyConfig,
        labels_provider: CitationLabelsProvider,
    ) -> Self
    where
        S: Eq + Copy + Send + Sync + 'static,
        F: Send + Sync + 'static,
    {
        let state = SubscribedState {
            config: ArcSwap::from_pointee(initial_config),
            labels_provider,
            last_doc: Mutex::new(None),
        };
        Self::spawn_inner(cache, fonts, Some(writeback_tx), Some(state))
    }

    fn spawn_inner<S, F>(
        cache: Arc<SharedBlockCache<S, F>>,
        fonts: FontLibrary,
        writeback_tx: Option<WritebackSender>,
        subscribed: Option<SubscribedState>,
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
                let mut runner = ConvergenceRunner {
                    engine: ParagraphLayoutEngine::new(fonts),
                    cache,
                    job_rx,
                    result_tx,
                    writeback_tx,
                    completed_seq: completed_bg,
                };
                runner.run();
            })
            .expect("failed to spawn height convergence worker");

        Self {
            job_tx,
            result_rx,
            submit_lock: Mutex::new(()),
            submitted_seq: AtomicU64::new(0),
            completed_seq,
            last_viewport_center: AtomicUsize::new(0),
            subscribed,
            _handle: Some(handle),
        }
    }

    /// Submits a full `ConvergenceJob` with citation labels and scan scope, superseding older queued jobs.
    pub fn submit_job(&self, job: ConvergenceJob) {
        let _guard = self
            .submit_lock
            .lock()
            .expect("height convergence submit lock");
        self.last_viewport_center
            .store(job.viewport_center, Ordering::Relaxed);
        let seq = self.submitted_seq.fetch_add(1, Ordering::AcqRel) + 1;
        let _ = self.job_tx.send((seq, job));
    }

    /// Updates frame typography and re-measures all blocks in the currently held snapshot.
    pub fn set_typography(&self, config: TypographyConfig) {
        self.apply_typography(config, true);
    }

    /// Updates frame typography and re-measures only when `config` differs from the worker's
    /// current typography, avoiding redundant full-document sweeps on unchanged pane widths.
    pub fn set_typography_if_changed(&self, config: TypographyConfig) {
        self.apply_typography(config, false);
    }

    fn apply_typography(&self, config: TypographyConfig, force: bool) {
        let Some(ref sub) = self.subscribed else {
            return;
        };
        let guard = sub.last_doc.lock().expect("height convergence last_doc lock");
        if !force && **sub.config.load() == config {
            return;
        }
        sub.config.store(Arc::new(config.clone()));
        let Some((doc_id, snap, center)) = guard.as_ref() else {
            return;
        };
        let (citation_labels, labels_epoch) = (sub.labels_provider)(*doc_id);
        self.submit_job(ConvergenceJob {
            doc_id: *doc_id,
            snapshot: snap.clone(),
            config,
            citation_labels,
            labels_epoch,
            scope: ConvergenceScope::AllBlocks,
            viewport_center: *center,
        });
    }

    /// Re-measures the currently held snapshot when citation labels for `doc_id` change.
    pub fn notify_labels_changed(&self, doc_id: u64) {
        self.resubmit_held(Some(doc_id), ConvergenceScope::AllBlocks);
    }

    /// Re-centers bounded height convergence when the user scrolls into an unmeasured region of
    /// a large manuscript (`block_count > DEFAULT_SHAPED_LIMIT`).
    pub fn recenter_viewport(&self, doc_id: u64, viewport_center: usize) {
        let Some(ref sub) = self.subscribed else {
            return;
        };
        if viewport_center.abs_diff(self.last_viewport_center()) < CONVERGENCE_LARGE_DOC_RADIUS / 2
        {
            return;
        }
        let mut guard = sub.last_doc.lock().expect("height convergence last_doc lock");
        let Some((held_id, snap, center)) = guard.as_mut() else {
            return;
        };
        if *held_id != doc_id || snap.block_count() <= DEFAULT_SHAPED_LIMIT {
            return;
        }
        *center = viewport_center;
        let (citation_labels, labels_epoch) = (sub.labels_provider)(doc_id);
        self.submit_job(ConvergenceJob {
            doc_id,
            snapshot: snap.clone(),
            config: (**sub.config.load()).clone(),
            citation_labels,
            labels_epoch,
            scope: ConvergenceScope::OnlyUnmeasured,
            viewport_center,
        });
    }

    fn resubmit_held(&self, filter_doc: Option<u64>, scope: ConvergenceScope) {
        let Some(ref sub) = self.subscribed else {
            return;
        };
        let guard = sub.last_doc.lock().expect("height convergence last_doc lock");
        let Some((doc_id, snap, center)) = guard.as_ref() else {
            return;
        };
        if filter_doc.is_some_and(|want| want != *doc_id) {
            return;
        }
        let (citation_labels, labels_epoch) = (sub.labels_provider)(*doc_id);
        self.submit_job(ConvergenceJob {
            doc_id: *doc_id,
            snapshot: snap.clone(),
            config: (**sub.config.load()).clone(),
            citation_labels,
            labels_epoch,
            scope,
            viewport_center: *center,
        });
    }

    /// Returns the `viewport_center` of the most recently submitted convergence job.
    pub fn last_viewport_center(&self) -> usize {
        self.last_viewport_center.load(Ordering::Relaxed)
    }

    /// Submits a snapshot with default empty citation labels and `OnlyUnmeasured` scope.
    pub fn submit(&self, snapshot: DocumentSnapshot, config: TypographyConfig) {
        self.submit_job(ConvergenceJob {
            doc_id: 0,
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

    /// Non-blocking drain of all ready background height measurements (legacy direct-channel mode).
    pub fn drain_ready(&self) -> Vec<MeasuredBlockHeight> {
        self.drain_ready_up_to(usize::MAX)
    }

    /// Non-blocking drain of at most `max_count` ready background height measurements.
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

    /// Blocking receive of one measurement with timeout (used in unit tests).
    pub fn recv_timeout(&self, timeout: Duration) -> Option<MeasuredBlockHeight> {
        self.result_rx.recv_timeout(timeout).ok()
    }
}

impl DocIndexSubscriber for HeightConvergenceWorker {
    fn on_document_event(&self, event: &DocumentEvent) {
        if !event.is_active {
            return;
        }
        let Some(ref sub) = self.subscribed else {
            return;
        };
        let center = event.viewport_blocks.start + event.viewport_blocks.len() / 2;
        let mut guard = sub.last_doc.lock().expect("height convergence last_doc lock");
        *guard = Some((event.doc_id, event.snapshot.clone(), center));
        let (citation_labels, labels_epoch) = (sub.labels_provider)(event.doc_id);
        self.submit_job(ConvergenceJob {
            doc_id: event.doc_id,
            snapshot: event.snapshot.clone(),
            config: (**sub.config.load()).clone(),
            citation_labels,
            labels_epoch,
            scope: ConvergenceScope::OnlyUnmeasured,
            viewport_center: center,
        });
    }
}

struct ConvergenceRunner<S, F>
where
    S: Eq + Copy + Send + Sync + 'static,
    F: Send + Sync + 'static,
{
    engine: ParagraphLayoutEngine,
    cache: Arc<SharedBlockCache<S, F>>,
    job_rx: Receiver<(u64, ConvergenceJob)>,
    result_tx: Sender<MeasuredBlockHeight>,
    writeback_tx: Option<WritebackSender>,
    completed_seq: Arc<AtomicU64>,
}

impl<S, F> ConvergenceRunner<S, F>
where
    S: Eq + Copy + Send + Sync + 'static,
    F: Send + Sync + 'static,
{
    fn run(&mut self) {
        while let Ok((seq, job)) = self.job_rx.recv() {
            let (seq, job) = coalesce_queued_jobs(&self.job_rx, seq, job);
            match self.process_job(&job) {
                Some(true) | Some(false) => {
                    self.completed_seq.fetch_max(seq, Ordering::AcqRel);
                }
                None => return,
            }
        }
    }

    fn process_job(&mut self, job: &ConvergenceJob) -> Option<bool> {
        if let Some(tx) = self.writeback_tx.clone() {
            self.process_writeback_job(job, &tx)
        } else {
            self.process_legacy_job(job)
        }
    }

    fn process_writeback_job(
        &mut self,
        job: &ConvergenceJob,
        writeback_tx: &WritebackSender,
    ) -> Option<bool> {
        let total_blocks = job.snapshot.block_count();
        let mut cursor = RadialConvergenceCursor::new(total_blocks, job.viewport_center);
        let mut working_tree = job.snapshot.tree().clone();
        let mut batch = Vec::with_capacity(HEIGHT_WRITEBACK_BATCH_SIZE);

        while let Some(block_idx) = cursor.next_matching(job) {
            if !self.job_rx.is_empty() {
                flush_height_batch(job, &mut working_tree, &mut batch, writeback_tx)?;
                return Some(false);
            }
            let block = job.snapshot.block(block_idx);
            let height_px = measure_block_height(&mut self.engine, &self.cache, job, block_idx);
            batch.push(MeasuredHeightEntry {
                block_idx,
                generation: block.generation,
                height_px,
            });
            // Keep Dual Dialogue right-tail overflow height in sync when editing a left-column
            // or non-tail right-column block during incremental OnlyUnmeasured passes.
            if let Some(pair) = dual_dialogue_pair_at(&job.snapshot, block_idx) {
                let tail_idx = pair.right_range.end - 1;
                if tail_idx != block_idx && job.snapshot.block(tail_idx).height_state.is_measured()
                {
                    let tail_block = job.snapshot.block(tail_idx);
                    let tail_h = measure_dual_dialogue_block_height(
                        &mut self.engine,
                        &self.cache,
                        job,
                        &pair,
                        tail_idx,
                    );
                    batch.push(MeasuredHeightEntry {
                        block_idx: tail_idx,
                        generation: tail_block.generation,
                        height_px: tail_h,
                    });
                }
            }
            if batch.len() >= HEIGHT_WRITEBACK_BATCH_SIZE {
                flush_height_batch(job, &mut working_tree, &mut batch, writeback_tx)?;
            }
        }
        flush_height_batch(job, &mut working_tree, &mut batch, writeback_tx)?;
        Some(true)
    }

    fn process_legacy_job(&mut self, job: &ConvergenceJob) -> Option<bool> {
        let total_blocks = job.snapshot.block_count();
        let mut cursor = RadialConvergenceCursor::new(total_blocks, job.viewport_center);
        while let Some(block_idx) = cursor.next_matching(job) {
            if !self.job_rx.is_empty() {
                return Some(false);
            }
            let block = job.snapshot.block(block_idx);
            let height_px = measure_block_height(&mut self.engine, &self.cache, job, block_idx);
            let msg = MeasuredBlockHeight {
                version: job.snapshot.version,
                block_idx,
                generation: block.generation,
                height_px,
            };
            self.result_tx.send(msg).ok()?;
        }
        Some(true)
    }
}

/// Builds ONE chained persistent `BlockSumTree` from `batch` via bottom-up path copying and
/// sends it over `writeback_tx`, advancing `working_tree` so consecutive batches swap in O(1).
fn flush_height_batch(
    job: &ConvergenceJob,
    working_tree: &mut BlockSumTree,
    batch: &mut Vec<MeasuredHeightEntry>,
    writeback_tx: &WritebackSender,
) -> Option<()> {
    if batch.is_empty() {
        return Some(());
    }
    let entries = std::mem::take(batch);
    let base_pin = working_tree.root_pin();
    let Some((candidate, applied)) = working_tree.with_batch_heights(&entries) else {
        return Some(());
    };
    if applied == 0 {
        return Some(());
    }
    *working_tree = candidate.clone();
    let wb = TreeWriteback::heights(job.doc_id, &job.snapshot, Some(candidate), entries)
        .with_base_root(base_pin);
    writeback_tx.send(wb).ok()
}

/// Drains to the highest-sequence queued job so stale edits are skipped immediately without ever
/// letting an out-of-order lower sequence overwrite a newer job, preserving `AllBlocks` if any
/// coalesced job requested a full re-layout.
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
        if newer_seq > seq {
            seq = newer_seq;
            job = newer;
        }
    }
    job.scope = scope;
    (seq, job)
}

/// Computes the half-open `[lo, hi)` convergence window and clamped `center` for `total_blocks`.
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
    if let Some(pair) = dual_dialogue_pair_at(&job.snapshot, block_idx) {
        return measure_dual_dialogue_block_height(engine, cache, job, &pair, block_idx);
    }
    let block = job.snapshot.block(block_idx);
    if let Some(block_typo) = effective_block_typography(&block.data, &job.config) {
        return measure_shaped_prose_height(engine, cache, job, block_idx, &block_typo);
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

fn measure_shaped_prose_height<S, F>(
    engine: &mut ParagraphLayoutEngine,
    cache: &SharedBlockCache<S, F>,
    job: &ConvergenceJob,
    block_idx: usize,
    block_typo: &TypographyConfig,
) -> f32
where
    S: Eq + Copy + Send + Sync + 'static,
    F: Send + Sync + 'static,
{
    let block = job.snapshot.block(block_idx);
    let effective_labels_epoch =
        if job.citation_labels.is_empty() || !block.data.contains_citation_start() {
            0
        } else {
            job.labels_epoch
        };
    let key = BlockCacheKey::new(block.generation, effective_labels_epoch, block_typo);
    if let Some((_, existing_laid)) = cache.peek_shaped(key) {
        return measured_prose_block_height(&block.data, &existing_laid, block_typo.font_size_px);
    }
    let proj = Arc::new(project_block_data_with_offsets(
        &block.data,
        None,
        |byte_start, items| {
            resolve_citation_label_at(block_idx, byte_start, items, &job.citation_labels)
        },
    ));
    let laid = engine.layout_projection_cached(&proj, block_typo);
    let height_px = measured_prose_block_height(&block.data, &laid, block_typo.font_size_px);
    cache.insert_worker_shaped(key, proj, laid);
    height_px
}

fn measure_dual_dialogue_block_height<S, F>(
    engine: &mut ParagraphLayoutEngine,
    cache: &SharedBlockCache<S, F>,
    job: &ConvergenceJob,
    pair: &DualDialoguePair,
    block_idx: usize,
) -> f32
where
    S: Eq + Copy + Send + Sync + 'static,
    F: Send + Sync + 'static,
{
    let mut measure_col = |idx: usize| -> f32 {
        let Some(kind) = job.snapshot.block(idx).data.script_kind() else {
            return 0.0;
        };
        let (col_typo, _) = dual_dialogue_column_typography(&job.config, kind);
        measure_shaped_prose_height(engine, cache, job, idx, &col_typo)
    };

    let left_heights: Vec<f32> = pair.left_range.clone().map(&mut measure_col).collect();
    let right_heights: Vec<f32> = pair.right_range.clone().map(&mut measure_col).collect();
    dual_dialogue_block_tree_height(pair, block_idx, &left_heights, &right_heights)
}

#[cfg(test)]
mod tests {
    use super::*;
    use folio_core::DocumentBuffer;

    #[test]
    fn regression_coalesce_queued_jobs_keeps_highest_seq_on_out_of_order_delivery() {
        let (tx, rx) = unbounded::<(u64, ConvergenceJob)>();
        let snap = DocumentBuffer::from_markdown("Hello world").snapshot();
        let make_job = |doc_id: u64, scope: ConvergenceScope| ConvergenceJob {
            doc_id,
            snapshot: snap.clone(),
            config: TypographyConfig::default(),
            citation_labels: Arc::new(HashMap::new()),
            labels_epoch: 0,
            scope,
            viewport_center: 0,
        };

        // Simulate channel-order inversion where newer seq 10 arrives ahead of older seq 5.
        tx.send((5, make_job(1, ConvergenceScope::AllBlocks)))
            .expect("send stale job");
        let (winning_seq, winning_job) = coalesce_queued_jobs(
            &rx,
            10,
            make_job(2, ConvergenceScope::OnlyUnmeasured),
        );
        assert_eq!(
            winning_seq, 10,
            "coalescing must never replace a higher seq with an older out-of-order seq"
        );
        assert_eq!(
            winning_job.doc_id, 2,
            "coalescing must keep the payload belonging to the highest seq"
        );
        assert_eq!(
            winning_job.scope,
            ConvergenceScope::AllBlocks,
            "coalescing must still preserve AllBlocks scope from coalesced jobs"
        );
    }
}
