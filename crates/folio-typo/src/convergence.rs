//! Background `HeightConvergence` worker that shapes off-screen blocks using O(1)
//! `DocumentSnapshot` clones, writes `Shaped` entries directly into `SharedBlockCache`,
//! and streams measured heights so total scroll height converges with zero UI-thread stalls.

use crate::block_cache::{BlockCacheKey, SharedBlockCache, effective_block_typography};
use crate::fonts::FontLibrary;
use crate::layout::{ParagraphLayoutEngine, TypographyConfig};
use crossbeam_channel::{Receiver, Sender, bounded, unbounded};
use folio_core::{BlockData, DocumentSnapshot, project_block_data, resolve_citation_label};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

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
}

/// Handle to the background height convergence worker thread.
pub struct HeightConvergenceWorker {
    job_tx: Sender<(u64, ConvergenceJob)>,
    result_rx: Receiver<MeasuredBlockHeight>,
    submitted_seq: AtomicU64,
    completed_seq: Arc<AtomicU64>,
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

                while let Ok((mut seq, mut job)) = job_rx.recv() {
                    // Drain to the newest queued job so stale edits are skipped immediately,
                    // preserving `AllBlocks` if any coalesced job requested a full re-layout.
                    let mut scope = job.scope;
                    while let Ok((newer_seq, newer)) = job_rx.try_recv() {
                        if newer.scope == ConvergenceScope::AllBlocks {
                            scope = ConvergenceScope::AllBlocks;
                        }
                        seq = newer_seq;
                        job = newer;
                    }
                    job.scope = scope;

                    let total_blocks = job.snapshot.block_count();
                    let mut next_idx = 0usize;
                    let mut aborted = false;
                    loop {
                        // Abort early if a newer job arrived while shaping off-screen blocks.
                        if !job_rx.is_empty() {
                            aborted = true;
                            break;
                        }
                        let block_idx = match job.scope {
                            ConvergenceScope::OnlyUnmeasured => {
                                match job.snapshot.next_unmeasured_from(next_idx) {
                                    Some(idx) => idx,
                                    None => break,
                                }
                            }
                            ConvergenceScope::AllBlocks => {
                                if next_idx >= total_blocks {
                                    break;
                                }
                                next_idx
                            }
                        };

                        let block = job.snapshot.block(block_idx);
                        let height_px = if let Some(block_typo) =
                            effective_block_typography(&block.data, &job.config)
                        {
                            let effective_labels_epoch = if block.citations.is_empty() {
                                0
                            } else {
                                job.labels_epoch
                            };
                            let key = BlockCacheKey::new(
                                block.generation,
                                effective_labels_epoch,
                                &block_typo,
                            );

                            if let Some((_, existing_laid)) = cache.peek_shaped(key) {
                                existing_laid.total_height
                            } else {
                                let proj =
                                    Arc::new(project_block_data(&block.data, None, |items| {
                                        resolve_citation_label(items, &job.citation_labels)
                                    }));
                                let laid = engine.layout_projection_cached(&proj, &block_typo);
                                let h = laid.total_height;
                                cache.insert_worker_shaped(key, proj, laid);
                                h
                            }
                        } else if matches!(block.data, BlockData::Divider) {
                            28.0
                        } else {
                            let proj = project_block_data(&block.data, None, |_| None);
                            engine.layout_projection(&proj, &job.config).total_height
                        };

                        let msg = MeasuredBlockHeight {
                            version: job.snapshot.version,
                            block_idx,
                            generation: block.generation,
                            height_px,
                        };
                        if result_tx.send(msg).is_err() {
                            return;
                        }
                        next_idx = block_idx + 1;
                    }
                    if !aborted {
                        completed_bg.store(seq, Ordering::Release);
                    }
                }
            })
            .expect("failed to spawn height convergence worker");

        Self {
            job_tx,
            result_rx,
            submitted_seq: AtomicU64::new(0),
            completed_seq,
            _handle: Some(handle),
        }
    }

    /// Submits a full `ConvergenceJob` with citation labels and scan scope, superseding older queued jobs.
    pub fn submit_job(&self, job: ConvergenceJob) {
        let seq = self.submitted_seq.fetch_add(1, Ordering::AcqRel) + 1;
        let _ = self.job_tx.send((seq, job));
    }

    /// Submits a snapshot with default empty citation labels and `OnlyUnmeasured` scope.
    pub fn submit(&self, snapshot: DocumentSnapshot, config: TypographyConfig) {
        self.submit_job(ConvergenceJob {
            snapshot,
            config,
            citation_labels: Arc::new(HashMap::new()),
            labels_epoch: 0,
            scope: ConvergenceScope::OnlyUnmeasured,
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
        let mut out = Vec::new();
        while let Ok(m) = self.result_rx.try_recv() {
            out.push(m);
        }
        out
    }

    /// Blocking receive of one measurement with timeout.
    pub fn recv_timeout(&self, timeout: Duration) -> Option<MeasuredBlockHeight> {
        self.result_rx.recv_timeout(timeout).ok()
    }
}
