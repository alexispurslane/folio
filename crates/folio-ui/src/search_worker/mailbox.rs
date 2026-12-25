//! Bounded O(1)-memory coalescing mailbox for `SearchWorker` keeping at most one pending
//! `Scan`/`WarmReplacements` command and one pending `ReplaceAll` job.

use super::{ReplaceAllWorkerJob, ScanOrWarm, WorkerCommand};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};

#[derive(Default)]
struct SearchMailboxInner {
    pending_scan: Option<ScanOrWarm>,
    pending_replace: Option<Box<ReplaceAllWorkerJob>>,
    closed: bool,
}

pub(super) struct SearchMailbox {
    inner: Mutex<SearchMailboxInner>,
    cvar: Condvar,
    completed_scan_seq: Arc<AtomicU64>,
    completed_replace_id: Arc<AtomicU64>,
    idle_notify: Arc<(Mutex<()>, Condvar)>,
}

impl SearchMailbox {
    pub(super) fn new(
        completed_scan_seq: Arc<AtomicU64>,
        completed_replace_id: Arc<AtomicU64>,
        idle_notify: Arc<(Mutex<()>, Condvar)>,
    ) -> Self {
        Self {
            inner: Mutex::new(SearchMailboxInner::default()),
            cvar: Condvar::new(),
            completed_scan_seq,
            completed_replace_id,
            idle_notify,
        }
    }

    fn notify_idle(&self) {
        let _guard = self.idle_notify.0.lock().expect("search idle lock");
        self.idle_notify.1.notify_all();
    }

    pub(super) fn mark_scan_completed(&self, seq: u64) {
        self.completed_scan_seq.fetch_max(seq, Ordering::AcqRel);
        self.notify_idle();
    }

    pub(super) fn mark_replace_completed(&self, job_id: u64) {
        self.completed_replace_id
            .fetch_max(job_id, Ordering::AcqRel);
        self.notify_idle();
    }

    pub(super) fn push(&self, cmd: WorkerCommand) {
        let mut inner = self.inner.lock().expect("search mailbox lock");
        if inner.closed {
            match cmd {
                WorkerCommand::Scan(job) => self.mark_scan_completed(job.seq),
                WorkerCommand::WarmReplacements(job) => self.mark_scan_completed(job.seq),
                WorkerCommand::ReplaceAll(job) => self.mark_replace_completed(job.job_id),
            }
            return;
        }
        self.absorb_locked(&mut inner, cmd);
        self.cvar.notify_one();
    }

    fn absorb_locked(&self, inner: &mut SearchMailboxInner, cmd: WorkerCommand) {
        match cmd {
            WorkerCommand::Scan(job) => {
                self.absorb_scan_locked(&mut inner.pending_scan, ScanOrWarm::Scan(job));
            }
            WorkerCommand::WarmReplacements(job) => {
                self.absorb_scan_locked(&mut inner.pending_scan, ScanOrWarm::WarmReplacements(job));
            }
            WorkerCommand::ReplaceAll(job) => {
                if let Some(prev) = inner.pending_replace.as_ref() {
                    if job.job_id <= prev.job_id {
                        self.mark_replace_completed(job.job_id);
                        return;
                    }
                    self.mark_replace_completed(prev.job_id);
                }
                inner.pending_replace = Some(job);
            }
        }
    }

    fn absorb_scan_locked(&self, pending: &mut Option<ScanOrWarm>, next: ScanOrWarm) {
        let next_seq = next.seq();
        if let Some(prev) = pending.as_ref() {
            let prev_seq = prev.seq();
            if next_seq <= prev_seq {
                self.mark_scan_completed(next_seq);
                return;
            }
            self.mark_scan_completed(prev_seq);
        }
        *pending = Some(next);
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn take_next(&self) -> Option<WorkerCommand> {
        let mut inner = self.inner.lock().expect("search mailbox lock");
        loop {
            if inner.closed {
                return None;
            }
            if let Some(cmd) = Self::pop_locked(&mut inner) {
                return Some(cmd);
            }
            inner = self.cvar.wait(inner).expect("search mailbox cvar");
        }
    }

    #[cfg(target_arch = "wasm32")]
    pub(super) fn try_take_next(&self) -> Option<WorkerCommand> {
        let mut inner = self.inner.lock().expect("search mailbox lock");
        if inner.closed {
            return None;
        }
        Self::pop_locked(&mut inner)
    }

    #[cfg(target_arch = "wasm32")]
    pub(super) fn has_pending(&self) -> bool {
        let inner = self.inner.lock().expect("search mailbox lock");
        !inner.closed && (inner.pending_scan.is_some() || inner.pending_replace.is_some())
    }

    fn pop_locked(inner: &mut SearchMailboxInner) -> Option<WorkerCommand> {
        // Prefer running pending_scan first so Scan completes (`scanning = false`) before
        // ReplaceAll executes, letting ReplaceAll reuse the published snapshot and ensuring
        // a queued or cancelled ReplaceAll never drops a pending Scan or WarmReplacements.
        if let Some(scan_cmd) = inner.pending_scan.take() {
            return Some(match scan_cmd {
                ScanOrWarm::Scan(job) => WorkerCommand::Scan(job),
                ScanOrWarm::WarmReplacements(job) => WorkerCommand::WarmReplacements(job),
            });
        }
        inner
            .pending_replace
            .take()
            .map(WorkerCommand::ReplaceAll)
    }

    pub(super) fn close(&self) {
        let mut inner = self.inner.lock().expect("search mailbox lock");
        inner.closed = true;
        if let Some(scan_cmd) = inner.pending_scan.take() {
            self.mark_scan_completed(scan_cmd.seq());
        }
        if let Some(replace_job) = inner.pending_replace.take() {
            self.mark_replace_completed(replace_job.job_id);
        }
        self.cvar.notify_all();
    }
}
