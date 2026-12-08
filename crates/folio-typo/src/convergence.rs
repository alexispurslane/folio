//! Background `HeightConvergence` worker that shapes off-screen blocks using O(1)
//! `DocumentSnapshot` clones so total scroll height converges with zero UI-thread stalls.

use crate::fonts::FontLibrary;
use crate::knuth_plass::AlignmentMode;
use crate::layout::{ParagraphLayoutEngine, TypographyConfig};
use crossbeam_channel::{Receiver, Sender, bounded, unbounded};
use folio_core::{BlockData, DocumentSnapshot, project_block_data};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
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

/// Handle to the background height convergence worker thread.
pub struct HeightConvergenceWorker {
    job_tx: Sender<(DocumentSnapshot, TypographyConfig)>,
    result_rx: Receiver<MeasuredBlockHeight>,
    active: Arc<AtomicBool>,
    _handle: Option<JoinHandle<()>>,
}

impl HeightConvergenceWorker {
    /// Spawns the background convergence worker thread with its own font/layout context.
    pub fn spawn() -> Self {
        let (job_tx, job_rx) = unbounded::<(DocumentSnapshot, TypographyConfig)>();
        let (result_tx, result_rx) = bounded::<MeasuredBlockHeight>(4096);
        let active = Arc::new(AtomicBool::new(false));
        let active_bg = Arc::clone(&active);

        let handle = thread::Builder::new()
            .name("folio-height-convergence".into())
            .spawn(move || {
                let mut engine = ParagraphLayoutEngine::new(FontLibrary::load_default());

                while let Ok(mut job) = job_rx.recv() {
                    active_bg.store(true, Ordering::Release);
                    // Drain to the newest queued snapshot so stale edits are skipped immediately.
                    while let Ok(newer) = job_rx.try_recv() {
                        job = newer;
                    }

                    let (snapshot, config) = job;
                    let mut next_idx = 0usize;
                    while let Some(block_idx) = snapshot.next_unmeasured_from(next_idx) {
                        // Abort early if a newer snapshot arrived while shaping off-screen blocks.
                        if !job_rx.is_empty() {
                            break;
                        }
                        let block = snapshot.block(block_idx);
                        let proj = project_block_data(&block.data, None, |_| None);
                        let laid = if matches!(block.data, BlockData::BibliographyEntry { .. }) {
                            let mut bib_cfg = config.clone();
                            bib_cfg.font_size_px = (config.font_size_px * 0.94).max(13.0);
                            bib_cfg.alignment = AlignmentMode::RaggedRight;
                            bib_cfg.hanging_indent_px = 28.0;
                            engine.layout_projection(&proj, &bib_cfg)
                        } else {
                            engine.layout_projection(&proj, &config)
                        };

                        let msg = MeasuredBlockHeight {
                            version: snapshot.version,
                            block_idx,
                            generation: block.generation,
                            height_px: laid.total_height,
                        };
                        if result_tx.send(msg).is_err() {
                            active_bg.store(false, Ordering::Release);
                            return;
                        }
                        next_idx = block_idx + 1;
                    }
                    if job_rx.is_empty() {
                        active_bg.store(false, Ordering::Release);
                    }
                }
                active_bg.store(false, Ordering::Release);
            })
            .expect("failed to spawn height convergence worker");

        Self {
            job_tx,
            result_rx,
            active,
            _handle: Some(handle),
        }
    }

    /// Submits a new document snapshot and typography config, superseding older queued jobs.
    pub fn submit(&self, snapshot: DocumentSnapshot, config: TypographyConfig) {
        self.active.store(true, Ordering::Release);
        let _ = self.job_tx.send((snapshot, config));
    }

    /// Returns `true` while the background worker is still measuring off-screen blocks or
    /// has buffered results waiting to be drained, allowing the UI to turn off polling when idle.
    pub fn has_pending_work(&self) -> bool {
        self.active.load(Ordering::Acquire) || !self.result_rx.is_empty()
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
