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
use crossbeam_channel::{Receiver, Sender, bounded};
use folio_core::{
    BlockData, BlockSumTree, DocIndexSubscriber, DocumentEvent, DocumentSnapshot, EvalCancelToken,
    MeasuredHeightEntry, TreeWriteback, WritebackSender, project_block_data,
    project_block_data_with_offsets, resolve_citation_label_at,
};
use std::collections::{HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::Condvar;
use std::sync::{Arc, Mutex};
#[cfg(not(target_arch = "wasm32"))]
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

/// Monotonic typography/citation-label epoch paired with a tiny send lock so stale-epoch
/// height batches can never be enqueued onto `writeback_tx` after `set_typography` or
/// `notify_labels_changed` returns.
struct LayoutEpochGate {
    epoch: AtomicU64,
    send_lock: Mutex<()>,
}

impl LayoutEpochGate {
    fn new() -> Self {
        Self {
            epoch: AtomicU64::new(1),
            send_lock: Mutex::new(()),
        }
    }

    fn current(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }

    fn bump(&self) -> u64 {
        let _guard = self
            .send_lock
            .lock()
            .expect("height convergence layout send lock");
        self.epoch.fetch_add(1, Ordering::AcqRel) + 1
    }

    fn is_stale(&self, job_epoch: u64) -> bool {
        job_epoch != 0 && self.epoch.load(Ordering::Acquire) != job_epoch
    }

    fn send_if_current(
        &self,
        job_epoch: u64,
        writeback_tx: &WritebackSender,
        wb: TreeWriteback,
    ) -> FlushStatus {
        let _guard = self
            .send_lock
            .lock()
            .expect("height convergence layout send lock");
        if self.is_stale(job_epoch) {
            return FlushStatus::Stale;
        }
        match writeback_tx.send(wb) {
            Ok(()) => FlushStatus::Sent,
            Err(_) => FlushStatus::Disconnected,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FlushStatus {
    Sent,
    Stale,
    Disconnected,
}

struct QueuedConvergenceJob {
    seq: u64,
    layout_epoch: u64,
    job: ConvergenceJob,
}

#[derive(Default)]
struct ConvergenceMailboxInner {
    pending: Option<QueuedConvergenceJob>,
    pending_all_blocks_docs: HashSet<(u64, u64)>,
    closed: bool,
}

/// Bounded O(1)-memory coalescing mailbox keeping at most one pending `ConvergenceJob` so rapid
/// edits never accumulate historical `DocumentSnapshot`s.
struct ConvergenceMailbox {
    inner: Mutex<ConvergenceMailboxInner>,
    #[cfg(not(target_arch = "wasm32"))]
    cvar: Condvar,
    closed_flag: AtomicBool,
}

impl ConvergenceMailbox {
    fn new() -> Self {
        Self {
            inner: Mutex::new(ConvergenceMailboxInner::default()),
            #[cfg(not(target_arch = "wasm32"))]
            cvar: Condvar::new(),
            closed_flag: AtomicBool::new(false),
        }
    }

    fn push(&self, mut next: QueuedConvergenceJob, completed_seq: &AtomicU64) {
        let mut inner = self.inner.lock().expect("convergence mailbox lock");
        if inner.closed {
            completed_seq.fetch_max(next.seq, Ordering::AcqRel);
            return;
        }
        if next.job.scope == ConvergenceScope::AllBlocks {
            inner
                .pending_all_blocks_docs
                .insert((next.job.doc_id, next.job.snapshot.buffer_id()));
        }
        if let Some(mut prev) = inner.pending.take() {
            let preserve_all = prev.job.scope == ConvergenceScope::AllBlocks
                || next.job.scope == ConvergenceScope::AllBlocks;
            if next.seq > prev.seq {
                completed_seq.fetch_max(prev.seq, Ordering::AcqRel);
                if preserve_all {
                    next.job.scope = ConvergenceScope::AllBlocks;
                }
                inner.pending = Some(next);
            } else {
                completed_seq.fetch_max(next.seq, Ordering::AcqRel);
                if preserve_all {
                    prev.job.scope = ConvergenceScope::AllBlocks;
                }
                inner.pending = Some(prev);
            }
        } else {
            inner.pending = Some(next);
        }
        #[cfg(not(target_arch = "wasm32"))]
        self.cvar.notify_one();
    }

    #[cfg(target_arch = "wasm32")]
    fn try_take_next(&self) -> Option<QueuedConvergenceJob> {
        let mut inner = self.inner.lock().expect("convergence mailbox lock");
        if inner.closed {
            return None;
        }
        let mut queued = inner.pending.take()?;
        let doc_key = (queued.job.doc_id, queued.job.snapshot.buffer_id());
        if queued.job.scope == ConvergenceScope::AllBlocks {
            inner.pending_all_blocks_docs.insert(doc_key);
        } else if inner.pending_all_blocks_docs.contains(&doc_key) {
            queued.job.scope = ConvergenceScope::AllBlocks;
        }
        Some(queued)
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn take_next(&self) -> Option<QueuedConvergenceJob> {
        let mut inner = self.inner.lock().expect("convergence mailbox lock");
        loop {
            if inner.closed {
                return None;
            }
            if let Some(mut queued) = inner.pending.take() {
                let doc_key = (queued.job.doc_id, queued.job.snapshot.buffer_id());
                if queued.job.scope == ConvergenceScope::AllBlocks {
                    inner.pending_all_blocks_docs.insert(doc_key);
                } else if inner.pending_all_blocks_docs.contains(&doc_key) {
                    queued.job.scope = ConvergenceScope::AllBlocks;
                }
                return Some(queued);
            }
            inner = self.cvar.wait(inner).expect("convergence mailbox cvar");
        }
    }

    fn clear_pending_all_blocks(&self, doc_key: (u64, u64)) {
        let mut inner = self.inner.lock().expect("convergence mailbox lock");
        inner.pending_all_blocks_docs.remove(&doc_key);
    }

    #[inline]
    fn is_closed(&self) -> bool {
        self.closed_flag.load(Ordering::Acquire)
    }

    fn close(&self, completed_seq: &AtomicU64) {
        let mut inner = self.inner.lock().expect("convergence mailbox lock");
        inner.closed = true;
        self.closed_flag.store(true, Ordering::Release);
        if let Some(dropped) = inner.pending.take() {
            completed_seq.fetch_max(dropped.seq, Ordering::AcqRel);
        }
        #[cfg(not(target_arch = "wasm32"))]
        self.cvar.notify_all();
    }
}

/// Authoritative mutable submission state serialized under one mutex so `config`, `last_doc`,
/// `layout_epoch`, `submitted_seq`, and mailbox push always advance in one total order.
struct ConvergenceSubmitState {
    config: TypographyConfig,
    last_doc: Option<(u64, DocumentSnapshot, usize)>,
}

#[cfg(target_arch = "wasm32")]
type WasmConvergencePump = Arc<dyn Fn() + Send + Sync>;

/// Handle to the background height convergence worker (OS thread on native, microtask-coalesced
/// driver on `wasm32`).
pub struct HeightConvergenceWorker {
    mailbox: Arc<ConvergenceMailbox>,
    result_rx: Option<Receiver<MeasuredBlockHeight>>,
    submit_state: Mutex<ConvergenceSubmitState>,
    labels_provider: Option<CitationLabelsProvider>,
    snapshot_source: Option<WritebackSender>,
    layout_gate: Arc<LayoutEpochGate>,
    submitted_seq: Arc<AtomicU64>,
    completed_seq: Arc<AtomicU64>,
    last_viewport_center: AtomicUsize,
    #[cfg(not(target_arch = "wasm32"))]
    _handle: Option<JoinHandle<()>>,
    #[cfg(target_arch = "wasm32")]
    wasm_pump: WasmConvergencePump,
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
        Self::spawn_inner(cache, fonts, None, TypographyConfig::default(), None)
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
        Self::spawn_inner(
            cache,
            fonts,
            Some(writeback_tx),
            initial_config,
            Some(labels_provider),
        )
    }

    fn spawn_inner<S, F>(
        cache: Arc<SharedBlockCache<S, F>>,
        fonts: FontLibrary,
        writeback_tx: Option<WritebackSender>,
        initial_config: TypographyConfig,
        labels_provider: Option<CitationLabelsProvider>,
    ) -> Self
    where
        S: Eq + Copy + Send + Sync + 'static,
        F: Send + Sync + 'static,
    {
        let mailbox = Arc::new(ConvergenceMailbox::new());
        let mailbox_bg = Arc::clone(&mailbox);
        let (result_tx, result_rx) = bounded::<MeasuredBlockHeight>(4096);
        let submitted_seq = Arc::new(AtomicU64::new(0));
        let submitted_bg = Arc::clone(&submitted_seq);
        let completed_seq = Arc::new(AtomicU64::new(0));
        let completed_bg = Arc::clone(&completed_seq);
        let layout_gate = Arc::new(LayoutEpochGate::new());
        let layout_gate_bg = Arc::clone(&layout_gate);
        let snapshot_source = writeback_tx.clone();

        #[cfg(not(target_arch = "wasm32"))]
        {
            let handle = thread::Builder::new()
                .name("folio-height-convergence".into())
                .spawn(move || {
                    let mut runner = ConvergenceRunner {
                        engine: ParagraphLayoutEngine::new(fonts),
                        cache,
                        mailbox: mailbox_bg,
                        result_tx,
                        writeback_tx,
                        layout_gate: layout_gate_bg,
                        submitted_seq: submitted_bg,
                        completed_seq: completed_bg,
                    };
                    runner.run();
                })
                .expect("failed to spawn height convergence worker");

            Self {
                mailbox,
                result_rx: Some(result_rx),
                submit_state: Mutex::new(ConvergenceSubmitState {
                    config: initial_config,
                    last_doc: None,
                }),
                labels_provider,
                snapshot_source,
                layout_gate,
                submitted_seq,
                completed_seq,
                last_viewport_center: AtomicUsize::new(0),
                _handle: Some(handle),
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            let runner = Arc::new(Mutex::new(ConvergenceRunner {
                engine: ParagraphLayoutEngine::new(fonts),
                cache,
                mailbox: Arc::clone(&mailbox_bg),
                result_tx,
                writeback_tx,
                layout_gate: layout_gate_bg,
                submitted_seq: submitted_bg,
                completed_seq: completed_bg,
            }));
            let scheduled = Arc::new(AtomicBool::new(false));
            let wasm_pump: WasmConvergencePump = Arc::new(move || {
                if scheduled.swap(true, Ordering::AcqRel) {
                    return;
                }
                let runner = Arc::clone(&runner);
                let scheduled = Arc::clone(&scheduled);
                let mailbox = Arc::clone(&mailbox_bg);
                wasm_bindgen_futures::spawn_local(async move {
                    Self::drain_wasm_convergence(&runner, &mailbox, &scheduled);
                });
            });

            Self {
                mailbox,
                result_rx: Some(result_rx),
                submit_state: Mutex::new(ConvergenceSubmitState {
                    config: initial_config,
                    last_doc: None,
                }),
                labels_provider,
                snapshot_source,
                layout_gate,
                submitted_seq,
                completed_seq,
                last_viewport_center: AtomicUsize::new(0),
                wasm_pump,
            }
        }
    }

    #[cfg(target_arch = "wasm32")]
    fn drain_wasm_convergence<S, F>(
        runner: &Mutex<ConvergenceRunner<S, F>>,
        mailbox: &ConvergenceMailbox,
        scheduled: &AtomicBool,
    ) where
        S: Eq + Copy + Send + Sync + 'static,
        F: Send + Sync + 'static,
    {
        loop {
            if let Some(queued) = mailbox.try_take_next() {
                let mut guard = runner
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                guard.run_single_job(queued);
                continue;
            }
            scheduled.store(false, Ordering::Release);
            let has_more = {
                let inner = mailbox.inner.lock().expect("convergence mailbox lock");
                !inner.closed && inner.pending.is_some()
            };
            if has_more && !scheduled.swap(true, Ordering::AcqRel) {
                continue;
            }
            break;
        }
    }

    fn enqueue_locked(&self, job: ConvergenceJob, layout_epoch: u64) {
        self.last_viewport_center
            .store(job.viewport_center, Ordering::Relaxed);
        let seq = self.submitted_seq.fetch_add(1, Ordering::AcqRel) + 1;
        self.mailbox.push(
            QueuedConvergenceJob {
                seq,
                layout_epoch,
                job,
            },
            &self.completed_seq,
        );
        #[cfg(target_arch = "wasm32")]
        (self.wasm_pump)();
    }

    fn resolve_fresh_snapshot(&self, doc_id: u64, held: &mut DocumentSnapshot) -> DocumentSnapshot {
        if let Some(fresh) = self
            .snapshot_source
            .as_ref()
            .and_then(|src| src.latest_active_snapshot(doc_id))
            && fresh.buffer_id() == held.buffer_id()
            && fresh.version >= held.version
        {
            *held = fresh.clone();
            return fresh;
        }
        held.clone()
    }

    /// Submits a full `ConvergenceJob` with citation labels and scan scope, superseding older queued jobs.
    pub fn submit_job(&self, job: ConvergenceJob) {
        let _guard = self
            .submit_state
            .lock()
            .expect("height convergence submit_state lock");
        let layout_epoch = if job.scope == ConvergenceScope::AllBlocks {
            self.layout_gate.bump()
        } else {
            self.layout_gate.current()
        };
        self.enqueue_locked(job, layout_epoch);
    }

    /// Returns a clone of the worker's currently active frame typography configuration.
    pub fn typography(&self) -> TypographyConfig {
        self.submit_state
            .lock()
            .expect("height convergence submit_state lock")
            .config
            .clone()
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
        let Some(ref labels_provider) = self.labels_provider else {
            return;
        };
        let mut state = self
            .submit_state
            .lock()
            .expect("height convergence submit_state lock");
        if !force && state.config == config {
            return;
        }
        state.config = config.clone();
        let layout_epoch = self.layout_gate.bump();
        let Some((doc_id, snap, center)) = state.last_doc.as_mut() else {
            return;
        };
        let doc_id = *doc_id;
        let center = *center;
        let snapshot = self.resolve_fresh_snapshot(doc_id, snap);
        let (citation_labels, labels_epoch) = labels_provider(doc_id);
        self.enqueue_locked(
            ConvergenceJob {
                doc_id,
                snapshot,
                config,
                citation_labels,
                labels_epoch,
                scope: ConvergenceScope::AllBlocks,
                viewport_center: center,
            },
            layout_epoch,
        );
    }

    /// Re-measures the currently held snapshot when citation labels for `doc_id` change.
    pub fn notify_labels_changed(&self, doc_id: u64) {
        let Some(ref labels_provider) = self.labels_provider else {
            return;
        };
        let mut state = self
            .submit_state
            .lock()
            .expect("height convergence submit_state lock");
        let config = state.config.clone();
        let Some((held_id, snap, center)) = state.last_doc.as_mut() else {
            return;
        };
        if *held_id != doc_id {
            return;
        }
        let center = *center;
        let snapshot = self.resolve_fresh_snapshot(doc_id, snap);
        let layout_epoch = self.layout_gate.bump();
        let (citation_labels, labels_epoch) = labels_provider(doc_id);
        self.enqueue_locked(
            ConvergenceJob {
                doc_id,
                snapshot,
                config,
                citation_labels,
                labels_epoch,
                scope: ConvergenceScope::AllBlocks,
                viewport_center: center,
            },
            layout_epoch,
        );
    }

    /// Re-centers bounded height convergence when the user scrolls into an unmeasured region of
    /// a large manuscript (`block_count > DEFAULT_SHAPED_LIMIT`).
    pub fn recenter_viewport(&self, doc_id: u64, viewport_center: usize) {
        let Some(ref labels_provider) = self.labels_provider else {
            return;
        };
        if viewport_center.abs_diff(self.last_viewport_center()) < CONVERGENCE_LARGE_DOC_RADIUS / 2
        {
            return;
        }
        let mut state = self
            .submit_state
            .lock()
            .expect("height convergence submit_state lock");
        let config = state.config.clone();
        let Some((held_id, snap, center)) = state.last_doc.as_mut() else {
            return;
        };
        if *held_id != doc_id || snap.block_count() <= DEFAULT_SHAPED_LIMIT {
            return;
        }
        *center = viewport_center;
        let snapshot = self.resolve_fresh_snapshot(doc_id, snap);
        let layout_epoch = self.layout_gate.current();
        let (citation_labels, labels_epoch) = labels_provider(doc_id);
        self.enqueue_locked(
            ConvergenceJob {
                doc_id,
                snapshot,
                config,
                citation_labels,
                labels_epoch,
                scope: ConvergenceScope::OnlyUnmeasured,
                viewport_center,
            },
            layout_epoch,
        );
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
            || self.result_rx.as_ref().is_some_and(|rx| !rx.is_empty())
    }

    /// Non-blocking drain of all ready background height measurements (legacy direct-channel mode).
    pub fn drain_ready(&self) -> Vec<MeasuredBlockHeight> {
        self.drain_ready_up_to(usize::MAX)
    }

    /// Non-blocking drain of at most `max_count` ready background height measurements.
    pub fn drain_ready_up_to(&self, max_count: usize) -> Vec<MeasuredBlockHeight> {
        let Some(ref rx) = self.result_rx else {
            return Vec::new();
        };
        let mut out = Vec::with_capacity(max_count.min(256));
        while out.len() < max_count {
            let Ok(m) = rx.try_recv() else {
                break;
            };
            out.push(m);
        }
        out
    }

    /// Blocking receive of one measurement with timeout (used in unit tests).
    pub fn recv_timeout(&self, timeout: Duration) -> Option<MeasuredBlockHeight> {
        self.result_rx
            .as_ref()
            .and_then(|rx| rx.recv_timeout(timeout).ok())
    }
}

impl Drop for HeightConvergenceWorker {
    fn drop(&mut self) {
        self.layout_gate.bump();
        self.submitted_seq.fetch_add(1, Ordering::AcqRel);
        self.mailbox.close(&self.completed_seq);
        // Drop the legacy bounded-channel receiver before joining so a blocked send never deadlocks.
        self.result_rx.take();
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(handle) = self._handle.take() {
            let _ = handle.join();
        }
    }
}

impl DocIndexSubscriber for HeightConvergenceWorker {
    fn on_document_event(&self, event: &DocumentEvent) {
        if !event.is_active {
            return;
        }
        let Some(ref labels_provider) = self.labels_provider else {
            return;
        };
        let center = event.viewport_blocks.start + event.viewport_blocks.len() / 2;
        let mut state = self
            .submit_state
            .lock()
            .expect("height convergence submit_state lock");
        state.last_doc = Some((event.doc_id, event.snapshot.clone(), center));
        let layout_epoch = self.layout_gate.current();
        let (citation_labels, labels_epoch) = labels_provider(event.doc_id);
        self.enqueue_locked(
            ConvergenceJob {
                doc_id: event.doc_id,
                snapshot: event.snapshot.clone(),
                config: state.config.clone(),
                citation_labels,
                labels_epoch,
                scope: ConvergenceScope::OnlyUnmeasured,
                viewport_center: center,
            },
            layout_epoch,
        );
    }
}

struct ConvergenceRunner<S, F>
where
    S: Eq + Copy + Send + Sync + 'static,
    F: Send + Sync + 'static,
{
    engine: ParagraphLayoutEngine,
    cache: Arc<SharedBlockCache<S, F>>,
    mailbox: Arc<ConvergenceMailbox>,
    result_tx: Sender<MeasuredBlockHeight>,
    writeback_tx: Option<WritebackSender>,
    layout_gate: Arc<LayoutEpochGate>,
    submitted_seq: Arc<AtomicU64>,
    completed_seq: Arc<AtomicU64>,
}

impl<S, F> ConvergenceRunner<S, F>
where
    S: Eq + Copy + Send + Sync + 'static,
    F: Send + Sync + 'static,
{
    fn run_single_job(&mut self, queued: QueuedConvergenceJob) -> bool {
        let doc_key = (queued.job.doc_id, queued.job.snapshot.buffer_id());
        let seq = queued.seq;
        let outcome = catch_unwind(AssertUnwindSafe(|| self.process_job(&queued)));
        match outcome {
            Ok(Some(true)) => {
                self.mailbox.clear_pending_all_blocks(doc_key);
                self.completed_seq.fetch_max(seq, Ordering::AcqRel);
                true
            }
            Ok(Some(false)) | Err(_) => {
                self.completed_seq.fetch_max(seq, Ordering::AcqRel);
                true
            }
            Ok(None) => false,
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn run(&mut self) {
        while let Some(queued) = self.mailbox.take_next() {
            if !self.run_single_job(queued) {
                return;
            }
        }
    }

    fn process_job(&mut self, queued: &QueuedConvergenceJob) -> Option<bool> {
        if let Some(tx) = self.writeback_tx.clone() {
            self.process_writeback_job(queued, &tx)
        } else {
            self.process_legacy_job(queued)
        }
    }

    fn process_writeback_job(
        &mut self,
        queued: &QueuedConvergenceJob,
        writeback_tx: &WritebackSender,
    ) -> Option<bool> {
        if self.mailbox.is_closed() {
            return None;
        }
        if self.layout_gate.is_stale(queued.layout_epoch) {
            return Some(false);
        }
        let cancel = EvalCancelToken::when_neq(Arc::clone(&self.submitted_seq), queued.seq);
        let job = &queued.job;
        let total_blocks = job.snapshot.block_count();
        let mut cursor = RadialConvergenceCursor::new(total_blocks, job.viewport_center);
        let mut working_tree = job.snapshot.tree().clone();
        let mut batch = Vec::with_capacity(HEIGHT_WRITEBACK_BATCH_SIZE);

        while let Some(block_idx) = cursor.next_matching(job) {
            if self.mailbox.is_closed() {
                batch.clear();
                return None;
            }
            if self.layout_gate.is_stale(queued.layout_epoch) {
                batch.clear();
                return Some(false);
            }
            if cancel.is_cancelled() {
                return match self.flush_height_batch(queued, &mut working_tree, &mut batch, writeback_tx) {
                    FlushStatus::Sent | FlushStatus::Stale => Some(false),
                    FlushStatus::Disconnected => None,
                };
            }
            let block = job.snapshot.block(block_idx);
            let Some(height_px) =
                measure_block_height(&mut self.engine, &self.cache, job, block_idx)
            else {
                continue;
            };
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
                match self.flush_height_batch(queued, &mut working_tree, &mut batch, writeback_tx) {
                    FlushStatus::Sent => {}
                    FlushStatus::Stale => return Some(false),
                    FlushStatus::Disconnected => return None,
                }
            }
        }
        match self.flush_height_batch(queued, &mut working_tree, &mut batch, writeback_tx) {
            FlushStatus::Sent => Some(true),
            FlushStatus::Stale => Some(false),
            FlushStatus::Disconnected => None,
        }
    }

    fn process_legacy_job(&mut self, queued: &QueuedConvergenceJob) -> Option<bool> {
        let cancel = EvalCancelToken::when_neq(Arc::clone(&self.submitted_seq), queued.seq);
        let job = &queued.job;
        let total_blocks = job.snapshot.block_count();
        let mut cursor = RadialConvergenceCursor::new(total_blocks, job.viewport_center);
        while let Some(block_idx) = cursor.next_matching(job) {
            if self.mailbox.is_closed() {
                return None;
            }
            if self.layout_gate.is_stale(queued.layout_epoch) || cancel.is_cancelled() {
                return Some(false);
            }
            let block = job.snapshot.block(block_idx);
            let Some(height_px) =
                measure_block_height(&mut self.engine, &self.cache, job, block_idx)
            else {
                continue;
            };
            if self.mailbox.is_closed() {
                return None;
            }
            if self.layout_gate.is_stale(queued.layout_epoch) || cancel.is_cancelled() {
                return Some(false);
            }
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

    /// Builds ONE chained persistent `BlockSumTree` from `batch` via bottom-up path copying and
    /// sends it over `writeback_tx` only if `queued.layout_epoch` is still current.
    fn flush_height_batch(
        &self,
        queued: &QueuedConvergenceJob,
        working_tree: &mut BlockSumTree,
        batch: &mut Vec<MeasuredHeightEntry>,
        writeback_tx: &WritebackSender,
    ) -> FlushStatus {
        if batch.is_empty() {
            return if self.layout_gate.is_stale(queued.layout_epoch) {
                FlushStatus::Stale
            } else {
                FlushStatus::Sent
            };
        }
        if self.layout_gate.is_stale(queued.layout_epoch) {
            batch.clear();
            return FlushStatus::Stale;
        }
        let entries = std::mem::take(batch);
        let base_pin = working_tree.root_pin();
        let Some((candidate, applied)) = working_tree.with_batch_heights(&entries) else {
            return FlushStatus::Sent;
        };
        if applied == 0 {
            return FlushStatus::Sent;
        }
        let wb = TreeWriteback::heights(
            queued.job.doc_id,
            &queued.job.snapshot,
            Some(candidate.clone()),
            entries,
        )
        .with_base_root(base_pin);
        let status = self
            .layout_gate
            .send_if_current(queued.layout_epoch, writeback_tx, wb);
        if status == FlushStatus::Sent {
            *working_tree = candidate;
        }
        status
    }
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

fn code_block_typography(frame_typo: &TypographyConfig) -> TypographyConfig {
    let mut code_typo = frame_typo.clone();
    code_typo.article_font = crate::fonts::ArticleFont::IaWriterMono;
    code_typo.font_size_px = (frame_typo.font_size_px * 0.86).max(12.0);
    code_typo.alignment = crate::knuth_plass::AlignmentMode::RaggedRight;
    code_typo.enable_hyphenation = false;
    code_typo.enable_ligatures = false;
    code_typo.measure_px = (frame_typo.measure_px - 28.0).max(160.0);
    code_typo.display_scale = 1.0;
    code_typo
}

fn measure_block_height<S, F>(
    engine: &mut ParagraphLayoutEngine,
    cache: &SharedBlockCache<S, F>,
    job: &ConvergenceJob,
    block_idx: usize,
) -> Option<f32>
where
    S: Eq + Copy + Send + Sync + 'static,
    F: Send + Sync + 'static,
{
    if let Some(pair) = dual_dialogue_pair_at(&job.snapshot, block_idx) {
        return Some(measure_dual_dialogue_block_height(
            engine, cache, job, &pair, block_idx,
        ));
    }
    let block = job.snapshot.block(block_idx);
    if let Some(block_typo) = effective_block_typography(&block.data, &job.config) {
        return Some(measure_shaped_prose_height(
            engine,
            cache,
            job,
            block_idx,
            &block_typo,
        ));
    }
    match &block.data {
        BlockData::Divider => Some(28.0),
        BlockData::Table { rows, .. } => {
            let row_h = (job.config.font_size_px * 1.9).max(30.0);
            Some(row_h + 2.0 + (rows.len() as f32) * row_h + 16.0)
        }
        BlockData::Code { .. } => {
            let code_typo = code_block_typography(&job.config);
            let proj = project_block_data(&block.data, None, |_| None);
            let laid = engine.layout_projection_cached(&proj, &code_typo);
            let content_h =
                (laid.total_height - laid.paragraph_gap_px).max(code_typo.font_size_px * 1.5);
            Some(content_h + 28.0 + 14.0)
        }
        // Media, metadata cards, and display LaTeX depend on UI-loaded dimensions or dedicated
        // math layout; leave their Estimated or UI-measured heights untouched offscreen.
        BlockData::Image { .. }
        | BlockData::Video { .. }
        | BlockData::Transclusion { .. }
        | BlockData::DocumentMetadata(_)
        | BlockData::Latex { .. } => None,
        _ => None,
    }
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
    use folio_core::{DocumentBuffer, DocumentIndexHub};

    #[test]
    fn regression_coalesce_queued_jobs_keeps_highest_seq_on_out_of_order_delivery() {
        let mailbox = ConvergenceMailbox::new();
        let completed = AtomicU64::new(0);
        let snap = DocumentBuffer::from_markdown("Hello world").snapshot();
        let make_job = |seq: u64, doc_id: u64, scope: ConvergenceScope| QueuedConvergenceJob {
            seq,
            layout_epoch: 1,
            job: ConvergenceJob {
                doc_id,
                snapshot: snap.clone(),
                config: TypographyConfig::default(),
                citation_labels: Arc::new(HashMap::new()),
                labels_epoch: 0,
                scope,
                viewport_center: 0,
            },
        };

        // Simulate out-of-order submission where newer seq 10 arrives ahead of older seq 5.
        mailbox.push(make_job(10, 2, ConvergenceScope::OnlyUnmeasured), &completed);
        mailbox.push(make_job(5, 1, ConvergenceScope::AllBlocks), &completed);
        let winning = mailbox.take_next().expect("coalesced job");
        assert_eq!(
            winning.seq, 10,
            "coalescing must never replace a higher seq with an older out-of-order seq"
        );
        assert_eq!(
            winning.job.doc_id, 2,
            "coalescing must keep the payload belonging to the highest seq"
        );
        assert_eq!(
            winning.job.scope,
            ConvergenceScope::AllBlocks,
            "coalescing must still preserve AllBlocks scope from coalesced jobs"
        );
    }

    #[test]
    fn regression_layout_epoch_gate_drops_stale_typography_partial_flush() {
        let hub = DocumentIndexHub::new();
        let cache: Arc<SharedBlockCache<(), ()>> = Arc::new(SharedBlockCache::new());
        let mailbox = Arc::new(ConvergenceMailbox::new());
        let (result_tx, _result_rx) = bounded::<MeasuredBlockHeight>(16);
        let gate = Arc::new(LayoutEpochGate::new());
        let old_epoch = gate.current();

        let doc = DocumentBuffer::from_markdown("First block.\n\nSecond block.");
        let snap = doc.snapshot();
        let mut working_tree = snap.tree().clone();
        let mut batch = vec![MeasuredHeightEntry {
            block_idx: 0,
            generation: snap.block(0).generation,
            height_px: 22.0,
        }];
        let queued = QueuedConvergenceJob {
            seq: 1,
            layout_epoch: old_epoch,
            job: ConvergenceJob {
                doc_id: 1,
                snapshot: snap,
                config: TypographyConfig::default(),
                citation_labels: Arc::new(HashMap::new()),
                labels_epoch: 0,
                scope: ConvergenceScope::AllBlocks,
                viewport_center: 0,
            },
        };
        let runner = ConvergenceRunner {
            engine: ParagraphLayoutEngine::new(FontLibrary::load_default()),
            cache,
            mailbox,
            result_tx,
            writeback_tx: Some(hub.writeback_sender()),
            layout_gate: Arc::clone(&gate),
            submitted_seq: Arc::new(AtomicU64::new(1)),
            completed_seq: Arc::new(AtomicU64::new(0)),
        };

        // Simulate typography/citation-label change bumping layout_epoch before partial flush.
        let new_epoch = gate.bump();
        assert!(new_epoch > old_epoch);
        let status = runner.flush_height_batch(
            &queued,
            &mut working_tree,
            &mut batch,
            &hub.writeback_sender(),
        );
        assert_eq!(
            status,
            FlushStatus::Stale,
            "flush_height_batch must report Stale and drop batches from a superseded layout_epoch"
        );
        assert!(
            !hub.has_pending_writebacks(),
            "stale-epoch partial batch must never be enqueued onto writeback_tx"
        );
    }
}
