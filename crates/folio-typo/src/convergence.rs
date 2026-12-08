//! Background `HeightConvergence` worker that shapes off-screen blocks using O(1)
//! `DocumentSnapshot` clones so total scroll height converges with zero UI-thread stalls.

use crate::fonts::FontLibrary;
use crate::layout::{ParagraphLayoutEngine, TypographyConfig};
use crossbeam_channel::{Receiver, Sender, bounded, unbounded};
use folio_core::{DocumentSnapshot, parse_block, project_block};
use std::borrow::Cow;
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
    _handle: Option<JoinHandle<()>>,
}

impl HeightConvergenceWorker {
    /// Spawns the background convergence worker thread with its own font/layout context.
    pub fn spawn() -> Self {
        let (job_tx, job_rx) = unbounded::<(DocumentSnapshot, TypographyConfig)>();
        let (result_tx, result_rx) = bounded::<MeasuredBlockHeight>(4096);

        let handle = thread::Builder::new()
            .name("folio-height-convergence".into())
            .spawn(move || {
                let mut engine = ParagraphLayoutEngine::new(FontLibrary::load_default());

                while let Ok(mut job) = job_rx.recv() {
                    // Drain to the newest queued snapshot so stale edits are skipped immediately.
                    while let Ok(newer) = job_rx.try_recv() {
                        job = newer;
                    }

                    let (snapshot, config) = job;
                    for (block_idx, block) in snapshot.blocks.iter().enumerate() {
                        // Abort early if a newer snapshot arrived while shaping off-screen blocks.
                        if !job_rx.is_empty() {
                            break;
                        }
                        if block.height_state.is_measured() {
                            continue;
                        }

                        let slice: Cow<'_, str> =
                            Cow::from(snapshot.rope.byte_slice(block.byte_range.clone()));
                        let parsed = parse_block(&slice);
                        let proj = project_block(&slice, &parsed, None, |_| None);
                        let laid = engine.layout_projection(&proj, &config);

                        let msg = MeasuredBlockHeight {
                            version: snapshot.version,
                            block_idx,
                            generation: block.generation,
                            height_px: laid.total_height,
                        };
                        if result_tx.send(msg).is_err() {
                            return;
                        }
                    }
                }
            })
            .expect("failed to spawn height convergence worker");

        Self {
            job_tx,
            result_rx,
            _handle: Some(handle),
        }
    }

    /// Submits a new document snapshot and typography config, superseding older queued jobs.
    pub fn submit(&self, snapshot: DocumentSnapshot, config: TypographyConfig) {
        let _ = self.job_tx.send((snapshot, config));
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
