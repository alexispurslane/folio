//! Background `DocIndexSubscriber` worker that runs [`compute_screenplay_page_breaks`]
//! off the UI thread over immutable `DocumentSnapshot` clones.

use super::{
    PaperSize, ScreenplayPageBreakMap, ScreenplayPdfOptions,
    compute_screenplay_page_breaks_cancellable,
};
use crossbeam_channel::{Receiver, Sender, TryRecvError, unbounded};
use folio_core::{DocIndexSubscriber, DocumentEvent, DocumentSnapshot, EditOrigin, EvalCancelToken};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::thread::{self, JoinHandle};

/// Callback invoked on the worker thread whenever a document's `ScreenplayPageBreakMap`
/// finishes computing without cancellation.
///
/// Arguments: `(doc_id, doc_version, paper_size, map)`.
pub type PaginationPublishedCallback =
    Arc<dyn Fn(u64, u64, PaperSize, Arc<ScreenplayPageBreakMap>) + Send + Sync>;

struct PaginationRequest {
    seq: u64,
    doc_id: u64,
    snapshot: DocumentSnapshot,
    paper: PaperSize,
}

enum PaginationCommand {
    Compute(PaginationRequest),
    ForgetDoc { seq: u64, doc_id: u64 },
    RepaginateAll { seq: u64, paper: PaperSize },
}

/// Independent background worker subscribing to `DocumentIndexHub` to compute export-accurate
/// screenplay PDF page-break maps off the UI thread.
pub struct ScreenplayPaginationWorker {
    tx: Sender<PaginationCommand>,
    submitted_seq: Arc<AtomicU64>,
    completed_seq: Arc<AtomicU64>,
    paper: Arc<AtomicU8>,
    on_published: Arc<RwLock<Option<PaginationPublishedCallback>>>,
    _handle: Option<JoinHandle<()>>,
}

impl ScreenplayPaginationWorker {
    /// Spawns the background screenplay pagination worker thread.
    pub fn spawn() -> Self {
        let (tx, rx) = unbounded::<PaginationCommand>();
        let submitted_seq = Arc::new(AtomicU64::new(0));
        let completed_seq = Arc::new(AtomicU64::new(0));
        let paper = Arc::new(AtomicU8::new(0));
        let on_published: Arc<RwLock<Option<PaginationPublishedCallback>>> =
            Arc::new(RwLock::new(None));

        let submitted_bg = Arc::clone(&submitted_seq);
        let completed_bg = Arc::clone(&completed_seq);
        let on_pub_bg = Arc::clone(&on_published);

        let handle = thread::Builder::new()
            .name("folio-script-page".into())
            .spawn(move || {
                run_pagination_loop(rx, submitted_bg, completed_bg, on_pub_bg);
            })
            .ok();

        Self {
            tx,
            submitted_seq,
            completed_seq,
            paper,
            on_published,
            _handle: handle,
        }
    }

    /// Registers the push callback invoked when a pagination pass completes.
    pub fn set_on_published(&self, cb: PaginationPublishedCallback) {
        if let Ok(mut guard) = self.on_published.write() {
            *guard = Some(cb);
        }
    }

    /// Updates the paper size used for subsequent pagination passes and repaginates open
    /// screenplay documents when the paper size changes.
    pub fn set_paper_size(&self, paper: PaperSize) {
        let code = match paper {
            PaperSize::UsLetter => 0,
            PaperSize::A4 => 1,
        };
        let prev = self.paper.swap(code, Ordering::AcqRel);
        if prev != code {
            let seq = self.submitted_seq.fetch_add(1, Ordering::AcqRel) + 1;
            if self
                .tx
                .send(PaginationCommand::RepaginateAll { seq, paper })
                .is_err()
            {
                self.completed_seq.store(seq, Ordering::Release);
            }
        }
    }

    /// Returns the currently configured paper size.
    pub fn paper_size(&self) -> PaperSize {
        match self.paper.load(Ordering::Acquire) {
            1 => PaperSize::A4,
            _ => PaperSize::UsLetter,
        }
    }

    /// Returns `true` while any submitted document pagination job has not yet completed.
    pub fn has_pending_work(&self) -> bool {
        self.completed_seq.load(Ordering::Acquire) < self.submitted_seq.load(Ordering::Acquire)
    }

    /// Releases retained pagination state (`pending_by_doc` and `last_published`) for a closed document.
    pub fn forget_doc(&self, doc_id: u64) {
        let seq = self.submitted_seq.fetch_add(1, Ordering::AcqRel) + 1;
        if self
            .tx
            .send(PaginationCommand::ForgetDoc { seq, doc_id })
            .is_err()
        {
            self.completed_seq.store(seq, Ordering::Release);
        }
    }
}

impl DocIndexSubscriber for ScreenplayPaginationWorker {
    fn on_document_event(&self, event: &DocumentEvent) {
        if event.origin == EditOrigin::DerivedLayout {
            return;
        }
        let seq = self.submitted_seq.fetch_add(1, Ordering::AcqRel) + 1;
        let req = PaginationRequest {
            seq,
            doc_id: event.doc_id,
            snapshot: event.snapshot.clone(),
            paper: self.paper_size(),
        };
        if self.tx.send(PaginationCommand::Compute(req)).is_err() {
            self.completed_seq.store(seq, Ordering::Release);
        }
    }
}

#[derive(Default)]
struct WorkerLoopState {
    pending_by_doc: HashMap<u64, PaginationRequest>,
    last_published: HashMap<u64, Arc<ScreenplayPageBreakMap>>,
    last_snapshots: HashMap<u64, DocumentSnapshot>,
    max_seen_seq: u64,
}

impl WorkerLoopState {
    fn apply_cmd(&mut self, cmd: PaginationCommand) {
        match cmd {
            PaginationCommand::Compute(req) => {
                self.max_seen_seq = self.max_seen_seq.max(req.seq);
                self.pending_by_doc.insert(req.doc_id, req);
            }
            PaginationCommand::ForgetDoc { seq, doc_id } => {
                self.max_seen_seq = self.max_seen_seq.max(seq);
                self.pending_by_doc.remove(&doc_id);
                self.last_published.remove(&doc_id);
                self.last_snapshots.remove(&doc_id);
            }
            PaginationCommand::RepaginateAll { seq, paper } => {
                self.max_seen_seq = self.max_seen_seq.max(seq);
                for req in self.pending_by_doc.values_mut() {
                    req.paper = paper;
                    req.seq = seq;
                }
                for (&doc_id, snap) in &self.last_snapshots {
                    self.pending_by_doc
                        .entry(doc_id)
                        .or_insert_with(|| PaginationRequest {
                            seq,
                            doc_id,
                            snapshot: snap.clone(),
                            paper,
                        });
                }
            }
        }
    }

    fn drain_ready(&mut self, rx: &Receiver<PaginationCommand>) -> bool {
        loop {
            match rx.try_recv() {
                Ok(more) => self.apply_cmd(more),
                Err(TryRecvError::Empty) => return true,
                Err(TryRecvError::Disconnected) => return false,
            }
        }
    }

    fn record_and_publish(
        &mut self,
        req: &PaginationRequest,
        map: ScreenplayPageBreakMap,
        on_published: &RwLock<Option<PaginationPublishedCallback>>,
    ) {
        let is_empty = map.runs.is_empty() && map.anchors.is_empty();
        if is_empty {
            self.last_snapshots.remove(&req.doc_id);
        } else {
            self.last_snapshots.insert(req.doc_id, req.snapshot.clone());
        }
        let should_publish = match self.last_published.get(&req.doc_id) {
            None => !is_empty,
            Some(prev) => prev.as_ref() != &map,
        };
        if !should_publish {
            return;
        }
        let Some(cb) = on_published.read().ok().and_then(|g| g.clone()) else {
            return;
        };
        let arc_map = Arc::new(map);
        if is_empty {
            self.last_published.remove(&req.doc_id);
        } else {
            self.last_published.insert(req.doc_id, Arc::clone(&arc_map));
        }
        cb(req.doc_id, req.snapshot.version, req.paper, arc_map);
    }
}

fn run_pagination_loop(
    rx: Receiver<PaginationCommand>,
    submitted_seq: Arc<AtomicU64>,
    completed_seq: Arc<AtomicU64>,
    on_published: Arc<RwLock<Option<PaginationPublishedCallback>>>,
) {
    let mut state = WorkerLoopState::default();

    loop {
        if state.pending_by_doc.is_empty() {
            let Ok(first) = rx.recv() else {
                break;
            };
            state.apply_cmd(first);
        }

        if !state.drain_ready(&rx) {
            break;
        }

        let Some(next_doc_id) = state
            .pending_by_doc
            .values()
            .max_by_key(|r| r.seq)
            .map(|r| r.doc_id)
        else {
            if rx.is_empty() {
                completed_seq.store(state.max_seen_seq, Ordering::Release);
            }
            continue;
        };
        let Some(req) = state.pending_by_doc.remove(&next_doc_id) else {
            continue;
        };

        let cancel = EvalCancelToken::when_neq(Arc::clone(&submitted_seq), state.max_seen_seq);
        let opts = ScreenplayPdfOptions {
            paper: req.paper,
            ..ScreenplayPdfOptions::default()
        };
        if let Some(map) =
            compute_screenplay_page_breaks_cancellable(&req.snapshot, &opts, &cancel)
        {
            state.record_and_publish(&req, map, &on_published);
            if state.pending_by_doc.is_empty() && rx.is_empty() {
                completed_seq.store(state.max_seen_seq, Ordering::Release);
            }
        } else {
            // Re-queue so another document's work is never lost if a different doc triggered cancel;
            // a newer event for `req.doc_id` overwrites this entry on the next drain.
            state.pending_by_doc.insert(req.doc_id, req);
            // Block cleanly if a sender bumped `submitted_seq` and has not yet delivered its command,
            // avoiding busy-spin and exiting immediately if the sender disconnected.
            if rx.is_empty() && submitted_seq.load(Ordering::Acquire) != state.max_seen_seq {
                let Ok(next_cmd) = rx.recv() else {
                    break;
                };
                state.apply_cmd(next_cmd);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use folio_core::{BlockData, DocumentBuffer, ScriptElementKind};
    use std::time::Duration;

    #[test]
    fn typo17_disconnected_channel_with_stale_seq_exits_without_livelock() {
        let (tx, rx) = unbounded::<PaginationCommand>();
        // Simulate a sender incrementing submitted_seq to 2, sending only seq 1, and then
        // dropping `tx` (e.g. panic or drop mid-send) while pending_by_doc holds doc 1.
        let submitted_seq = Arc::new(AtomicU64::new(2));
        let completed_seq = Arc::new(AtomicU64::new(0));
        let on_published: Arc<RwLock<Option<PaginationPublishedCallback>>> =
            Arc::new(RwLock::new(None));

        let doc = DocumentBuffer::from_blocks(vec![
            BlockData::script(ScriptElementKind::SceneHeading, "INT. LAB - DAY"),
            BlockData::script(ScriptElementKind::Action, "Test line."),
        ]);
        tx.send(PaginationCommand::Compute(PaginationRequest {
            seq: 1,
            doc_id: 1,
            snapshot: doc.snapshot(),
            paper: PaperSize::UsLetter,
        }))
        .unwrap();
        drop(tx);

        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let submitted_bg = Arc::clone(&submitted_seq);
        let completed_bg = Arc::clone(&completed_seq);
        let on_pub_bg = Arc::clone(&on_published);
        std::thread::spawn(move || {
            run_pagination_loop(rx, submitted_bg, completed_bg, on_pub_bg);
            let _ = done_tx.send(());
        });

        assert!(
            done_rx.recv_timeout(Duration::from_millis(500)).is_ok(),
            "run_pagination_loop livelocked after channel disconnected with submitted_seq != max_seen_seq"
        );
    }
}
