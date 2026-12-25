//! Pure in-memory `DocIndexSubscriber` worker (`TransclusionSyncWorker`) that propagates edits
//! from open or inline-edited target documents to every referencing open parent document over
//! `DocumentIndexHub` as persistent `TreeWriteback`s.
//!
//! Pathway 2 (In-App Open Document -> Open Parent Transclusions):
//! - Zero filesystem I/O, zero Markdown parsing, zero OS file watches.
//! - Uses an immediate coalesced mailbox and an O(1) reverse dependency index
//!   (`target_canon_path -> Vec<(parent_doc_id, slot_id)>`).
//! - When no open document contains any transclusion slots (`active_parent_count == 0`),
//!   `on_document_event` returns in one atomic load with zero wakeups.

use folio_core::{
    DEFAULT_MAX_TRANSCLUSION_BLOCKS, DocIndexSubscriber, DocumentBuffer, DocumentEvent,
    DocumentSnapshot, DocumentSnapshotHandle, EditOrigin, TransclusionExpansion,
    TransclusionStatus, TransclusionSyncPolicy, TransclusionWritebackTracker, WritebackSender,
    canonical_transclusion_key, resolve_transclusion_snapshot,
};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
#[cfg(target_arch = "wasm32")]
use std::sync::atomic::AtomicBool;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::{Arc, Condvar, Mutex};
#[cfg(target_arch = "wasm32")]
use std::sync::{Arc, Mutex};
#[cfg(not(target_arch = "wasm32"))]
use std::thread::{self, JoinHandle};

/// Maximum file size read from disk for a single transcluded Markdown target (32 MiB).
pub const MAX_TRANSCLUSION_FILE_BYTES: u64 = crate::file_sync_worker::MAX_SYNC_FILE_BYTES;

/// One transclusion slot owned by an open parent document registered with `TransclusionSyncWorker`.
#[derive(Debug, Clone)]
pub struct ParentTransclusionSlot {
    pub slot_id: u64,
    pub target: String,
    pub canon_path: Option<PathBuf>,
}

/// Registration payload for one open document (or background inline-edited transclusion target).
#[derive(Clone)]
pub struct TransclusionDocRegistration {
    pub doc_id: u64,
    pub doc: DocumentSnapshotHandle,
    pub canon_path: Option<PathBuf>,
    pub slots: Vec<ParentTransclusionSlot>,
}

enum ControlCmd {
    RegisterOrUpdate(Box<TransclusionDocRegistration>),
    Unregister(u64),
    CloseDocAndRevertDependents(u64),
    NotifyTargetSaved(PathBuf),
}

struct PendingDocEvent {
    seq: u64,
    doc_id: u64,
    snapshot: DocumentSnapshot,
    origin: EditOrigin,
}

#[derive(Default)]
struct Mailbox {
    closed: bool,
    controls: VecDeque<(u64, ControlCmd)>,
    doc_events: HashMap<u64, PendingDocEvent>,
    doc_order: VecDeque<u64>,
}

enum WorkItem {
    Control(u64, ControlCmd),
    DocEvent(PendingDocEvent),
}

impl Mailbox {
    fn push_control(&mut self, seq: u64, cmd: ControlCmd) -> bool {
        if self.closed {
            return false;
        }
        if let ControlCmd::Unregister(id) | ControlCmd::CloseDocAndRevertDependents(id) = &cmd {
            self.doc_events.remove(id);
        }
        self.controls.push_back((seq, cmd));
        true
    }

    fn pop_next(&mut self) -> Option<WorkItem> {
        if let Some((seq, cmd)) = self.controls.pop_front() {
            return Some(WorkItem::Control(seq, cmd));
        }
        while let Some(doc_id) = self.doc_order.pop_front() {
            if let Some(ev) = self.doc_events.remove(&doc_id) {
                return Some(WorkItem::DocEvent(ev));
            }
        }
        None
    }

    fn min_pending_seq(&self) -> Option<u64> {
        let min_ctrl = self.controls.front().map(|(s, _)| *s);
        let min_doc = self.doc_events.values().map(|e| e.seq).min();
        match (min_ctrl, min_doc) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }
}

/// Pure in-memory `DocIndexSubscriber` streaming live open-target edits into referencing parents.
pub struct TransclusionSyncWorker {
    #[cfg(not(target_arch = "wasm32"))]
    mailbox: Arc<(Mutex<Mailbox>, Condvar)>,
    #[cfg(not(target_arch = "wasm32"))]
    handle: Option<JoinHandle<()>>,
    #[cfg(target_arch = "wasm32")]
    mailbox: Arc<Mutex<Mailbox>>,
    #[cfg(target_arch = "wasm32")]
    loop_state: Arc<Mutex<SyncLoopState>>,
    #[cfg(target_arch = "wasm32")]
    pump_scheduled: Arc<AtomicBool>,
    submitted_seq: Arc<AtomicU64>,
    completed_seq: Arc<AtomicU64>,
    active_parent_count: Arc<AtomicUsize>,
}

/// Compatibility alias while callers adopt the `TransclusionSyncWorker` name.
pub type TransclusionWorker = TransclusionSyncWorker;

impl TransclusionSyncWorker {
    /// Spawns one persistent `"folio-transclusion-sync"` background thread on native targets, or
    /// initializes a coalesced microtask worker on `wasm32`.
    pub fn spawn(writeback_tx: WritebackSender) -> Self {
        let submitted_seq = Arc::new(AtomicU64::new(0));
        let completed_seq = Arc::new(AtomicU64::new(0));
        let active_parent_count = Arc::new(AtomicUsize::new(0));

        #[cfg(not(target_arch = "wasm32"))]
        {
            let mailbox = Arc::new((Mutex::new(Mailbox::default()), Condvar::new()));
            let worker_mailbox = Arc::clone(&mailbox);
            let worker_completed = Arc::clone(&completed_seq);
            let worker_parents = Arc::clone(&active_parent_count);
            let handle = thread::Builder::new()
                .name("folio-transclusion-sync".to_owned())
                .spawn(move || {
                    let mut state = SyncLoopState::new(writeback_tx, worker_parents);
                    state.run(&worker_mailbox, &worker_completed);
                })
                .ok();

            Self {
                mailbox,
                handle,
                submitted_seq,
                completed_seq,
                active_parent_count,
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            let mailbox = Arc::new(Mutex::new(Mailbox::default()));
            let loop_state = Arc::new(Mutex::new(SyncLoopState::new(
                writeback_tx,
                Arc::clone(&active_parent_count),
            )));
            Self {
                mailbox,
                loop_state,
                pump_scheduled: Arc::new(AtomicBool::new(false)),
                submitted_seq,
                completed_seq,
                active_parent_count,
            }
        }
    }

    #[cfg(target_arch = "wasm32")]
    fn schedule_wasm_pump(&self) {
        if self.pump_scheduled.swap(true, Ordering::AcqRel) {
            return;
        }
        let mailbox = Arc::clone(&self.mailbox);
        let state = Arc::clone(&self.loop_state);
        let completed = Arc::clone(&self.completed_seq);
        let scheduled = Arc::clone(&self.pump_scheduled);
        wasm_bindgen_futures::spawn_local(async move {
            drain_wasm_transclusion_queue(mailbox, state, completed, scheduled);
        });
    }

    fn enqueue_control(&self, cmd: ControlCmd) -> u64 {
        let seq = self.submitted_seq.fetch_add(1, Ordering::AcqRel) + 1;
        #[cfg(not(target_arch = "wasm32"))]
        {
            let (lock, cvar) = &*self.mailbox;
            let enqueued = lock.lock().is_ok_and(|mut g| g.push_control(seq, cmd));
            if enqueued {
                cvar.notify_one();
            } else {
                self.completed_seq.store(seq, Ordering::Release);
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            let enqueued = self.mailbox.lock().is_ok_and(|mut g| g.push_control(seq, cmd));
            if enqueued {
                self.schedule_wasm_pump();
            } else {
                self.completed_seq.store(seq, Ordering::Release);
            }
        }
        seq
    }

    /// Registers or refreshes one open document or background target and immediately syncs any
    /// newly linked open target <-> open parent pairs in memory.
    pub fn register_or_update_doc(&self, reg: TransclusionDocRegistration) {
        let _ = self.enqueue_control(ControlCmd::RegisterOrUpdate(Box::new(reg)));
    }

    /// Unregisters a detached or promoted background target without reverting referencing parents.
    pub fn unregister_doc(&self, doc_id: u64) {
        let _ = self.enqueue_control(ControlCmd::Unregister(doc_id));
    }

    /// Unregisters a closed document (or discarded background target) and reverts any surviving
    /// referencing open parent slots back to the authoritative saved file on disk or `WasmVfs`.
    pub fn close_doc_and_revert_dependents(&self, doc_id: u64) {
        let _ = self.enqueue_control(ControlCmd::CloseDocAndRevertDependents(doc_id));
    }

    /// Clears `dirty_from_parent` on any open parent referencing `canon_path` after a save.
    pub fn notify_target_saved(&self, canon_path: PathBuf) {
        let key = canonical_transclusion_key(&canon_path);
        let _ = self.enqueue_control(ControlCmd::NotifyTargetSaved(key));
    }

    /// Returns `true` while any queued control command or coalesced document event is in flight.
    pub fn has_pending_work(&self) -> bool {
        self.completed_seq.load(Ordering::Acquire) < self.submitted_seq.load(Ordering::Acquire)
    }
}

impl DocIndexSubscriber for TransclusionSyncWorker {
    fn on_document_event(&self, event: &DocumentEvent) {
        if matches!(
            event.origin,
            EditOrigin::DerivedLayout | EditOrigin::ActiveSwitch | EditOrigin::DerivedTransclusion
        ) {
            return;
        }
        if self.active_parent_count.load(Ordering::Acquire) == 0 {
            return;
        }
        let seq = self.submitted_seq.fetch_add(1, Ordering::AcqRel) + 1;
        #[cfg(not(target_arch = "wasm32"))]
        let (lock, cvar) = &*self.mailbox;
        #[cfg(target_arch = "wasm32")]
        let lock = &*self.mailbox;
        let Ok(mut guard) = lock.lock() else {
            self.completed_seq.store(seq, Ordering::Release);
            return;
        };
        if guard.closed {
            self.completed_seq.store(seq, Ordering::Release);
            return;
        }
        let merged_origin = guard
            .doc_events
            .get(&event.doc_id)
            .map_or(event.origin, |prev| {
                if prev.origin == EditOrigin::ExternalDiskReload
                    || event.origin == EditOrigin::ExternalDiskReload
                {
                    EditOrigin::ExternalDiskReload
                } else {
                    event.origin
                }
            });
        let is_new = !guard.doc_events.contains_key(&event.doc_id);
        guard.doc_events.insert(
            event.doc_id,
            PendingDocEvent {
                seq,
                doc_id: event.doc_id,
                snapshot: event.snapshot.clone(),
                origin: merged_origin,
            },
        );
        if is_new {
            guard.doc_order.push_back(event.doc_id);
        }
        #[cfg(not(target_arch = "wasm32"))]
        cvar.notify_one();
        #[cfg(target_arch = "wasm32")]
        {
            drop(guard);
            self.schedule_wasm_pump();
        }
    }
}

impl Drop for TransclusionSyncWorker {
    fn drop(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let (lock, cvar) = &*self.mailbox;
            if let Ok(mut guard) = lock.lock() {
                guard.closed = true;
                cvar.notify_all();
            }
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
        #[cfg(target_arch = "wasm32")]
        if let Ok(mut guard) = self.mailbox.lock() {
            guard.closed = true;
        }
    }
}

#[cfg(target_arch = "wasm32")]
fn pop_mailbox_nonblocking(mailbox: &Mutex<Mailbox>) -> Option<WorkItem> {
    let mut guard = mailbox.lock().ok()?;
    (!guard.closed).then(|| guard.pop_next()).flatten()
}

#[cfg(target_arch = "wasm32")]
fn drain_wasm_transclusion_queue(
    mailbox: Arc<Mutex<Mailbox>>,
    state: Arc<Mutex<SyncLoopState>>,
    completed: Arc<AtomicU64>,
    scheduled: Arc<AtomicBool>,
) {
    let mut max_completed = completed.load(Ordering::Acquire);
    loop {
        if let Some(item) = pop_mailbox_nonblocking(&mailbox) {
            let item_seq = state.lock().map_or(0, |mut st| st.process_item(item));
            max_completed = max_completed.max(item_seq);
            let safe_completed = mailbox
                .lock()
                .ok()
                .and_then(|g| g.min_pending_seq())
                .map_or(max_completed, |min_pending| {
                    max_completed.min(min_pending.saturating_sub(1))
                });
            completed.store(safe_completed, Ordering::Release);
            continue;
        }
        scheduled.store(false, Ordering::Release);
        let has_more = mailbox
            .lock()
            .ok()
            .is_some_and(|g| !g.closed && g.min_pending_seq().is_some());
        if has_more && !scheduled.swap(true, Ordering::AcqRel) {
            continue;
        }
        break;
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn wait_next_work_item(mailbox: &(Mutex<Mailbox>, Condvar)) -> Option<WorkItem> {
    let (lock, cvar) = mailbox;
    let mut guard = lock.lock().ok()?;
    loop {
        if let Some(next) = guard.pop_next() {
            return Some(next);
        }
        if guard.closed {
            return None;
        }
        guard = cvar.wait(guard).ok()?;
    }
}

struct RegisteredDoc {
    doc: DocumentSnapshotHandle,
    canon_path: Option<PathBuf>,
    slots: Vec<ParentTransclusionSlot>,
}

fn load_vfs_transclusion_snapshot(canon: &std::path::Path) -> Option<DocumentSnapshot> {
    let len = crate::platform::file_byte_len(canon)?;
    if len > MAX_TRANSCLUSION_FILE_BYTES {
        return None;
    }
    let md = folio_core::vfs::read_to_string(canon).ok()?;
    Some(DocumentBuffer::from_markdown(&md).snapshot())
}

struct SyncLoopState {
    writeback_tx: WritebackSender,
    active_parent_count: Arc<AtomicUsize>,
    docs: HashMap<u64, RegisteredDoc>,
    path_to_doc: HashMap<PathBuf, u64>,
    reverse_deps: HashMap<PathBuf, Vec<(u64, u64)>>,
    wb_tracker: TransclusionWritebackTracker,
}

impl SyncLoopState {
    fn new(writeback_tx: WritebackSender, active_parent_count: Arc<AtomicUsize>) -> Self {
        Self {
            writeback_tx,
            active_parent_count,
            docs: HashMap::new(),
            path_to_doc: HashMap::new(),
            reverse_deps: HashMap::new(),
            wb_tracker: TransclusionWritebackTracker::default(),
        }
    }

    fn process_item(&mut self, item: WorkItem) -> u64 {
        match item {
            WorkItem::Control(seq, cmd) => {
                self.handle_control(cmd);
                seq
            }
            WorkItem::DocEvent(ev) => {
                self.handle_doc_event(ev.doc_id, &ev.snapshot, ev.origin);
                ev.seq
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn run(&mut self, mailbox: &(Mutex<Mailbox>, Condvar), completed_seq: &AtomicU64) {
        let (lock, _) = mailbox;
        let mut max_completed = 0u64;
        while let Some(item) = wait_next_work_item(mailbox) {
            let item_seq = self.process_item(item);
            max_completed = max_completed.max(item_seq);
            let safe_completed = lock
                .lock()
                .ok()
                .and_then(|g| g.min_pending_seq())
                .map_or(max_completed, |min_pending| {
                    max_completed.min(min_pending.saturating_sub(1))
                });
            completed_seq.store(safe_completed, Ordering::Release);
        }
    }

    fn handle_control(&mut self, cmd: ControlCmd) {
        match cmd {
            ControlCmd::RegisterOrUpdate(reg) => self.register_or_update(*reg),
            ControlCmd::Unregister(doc_id) => self.unregister(doc_id),
            ControlCmd::CloseDocAndRevertDependents(doc_id) => {
                self.close_doc_and_revert_dependents(doc_id);
            }
            ControlCmd::NotifyTargetSaved(canon) => {
                if let Some(&target_doc_id) = self.path_to_doc.get(&canon)
                    && let Some(snap) = self.docs.get(&target_doc_id).and_then(|d| d.doc.snapshot())
                {
                    self.propagate_target_to_parents(
                        &canon,
                        Some(&snap),
                        TransclusionSyncPolicy::ForceClearDirty,
                    );
                }
            }
        }
    }

    fn handle_doc_event(&mut self, doc_id: u64, snapshot: &DocumentSnapshot, origin: EditOrigin) {
        let Some(canon) = self.docs.get(&doc_id).and_then(|d| d.canon_path.clone()) else {
            return;
        };
        let policy = if origin == EditOrigin::ExternalDiskReload {
            TransclusionSyncPolicy::ForceClearDirty
        } else {
            TransclusionSyncPolicy::LiveInMemoryPreserveDirty
        };
        self.propagate_target_to_parents(&canon, Some(snapshot), policy);
    }

    fn register_or_update(&mut self, reg: TransclusionDocRegistration) {
        let doc_id = reg.doc_id;
        self.remove_doc_indices(doc_id);

        if let Some(ref canon) = reg.canon_path {
            self.path_to_doc.insert(canon.clone(), doc_id);
        }
        for slot in &reg.slots {
            if let Some(ref target_canon) = slot.canon_path {
                self.reverse_deps
                    .entry(target_canon.clone())
                    .or_default()
                    .push((doc_id, slot.slot_id));
            }
        }

        let canon_for_downstream = reg.canon_path.clone();
        let doc_for_downstream = reg.doc.clone();
        self.docs.insert(
            doc_id,
            RegisteredDoc {
                doc: reg.doc,
                canon_path: reg.canon_path,
                slots: reg.slots,
            },
        );
        self.sync_active_parent_count();

        // 1. Resolve this parent's own slots that point to currently open targets (or empty target).
        self.sync_parent_open_slots(doc_id);

        // 2. If any existing open parent references this newly registered doc's path, sync them live!
        if let Some(canon) = canon_for_downstream
            && self.reverse_deps.contains_key(&canon)
            && let Some(snap) = doc_for_downstream.snapshot()
        {
            self.propagate_target_to_parents(
                &canon,
                Some(&snap),
                TransclusionSyncPolicy::LiveInMemoryPreserveDirty,
            );
        }
    }

    fn unregister(&mut self, doc_id: u64) {
        self.wb_tracker.forget_doc(doc_id);
        self.remove_doc_indices(doc_id);
        self.sync_active_parent_count();
    }

    fn close_doc_and_revert_dependents(&mut self, doc_id: u64) {
        let closed_canon = self.docs.get(&doc_id).and_then(|d| d.canon_path.clone());
        self.wb_tracker.forget_doc(doc_id);
        self.remove_doc_indices(doc_id);
        self.sync_active_parent_count();

        if let Some(canon) = closed_canon
            && !self.path_to_doc.contains_key(&canon)
            && self.reverse_deps.contains_key(&canon)
        {
            let disk_snap = load_vfs_transclusion_snapshot(&canon);
            self.propagate_target_to_parents(
                &canon,
                disk_snap.as_ref(),
                TransclusionSyncPolicy::ForceClearDirty,
            );
        }
    }

    fn remove_doc_indices(&mut self, doc_id: u64) {
        let Some(old) = self.docs.remove(&doc_id) else {
            return;
        };
        if let Some(ref canon) = old.canon_path
            && self.path_to_doc.get(canon) == Some(&doc_id)
        {
            self.path_to_doc.remove(canon);
        }
        for slot in &old.slots {
            if let Some(ref target_canon) = slot.canon_path {
                let empty = if let Some(list) = self.reverse_deps.get_mut(target_canon) {
                    list.retain(|&(pid, _)| pid != doc_id);
                    list.is_empty()
                } else {
                    false
                };
                if empty {
                    self.reverse_deps.remove(target_canon);
                }
            }
        }
    }

    fn sync_active_parent_count(&self) {
        let count = self.docs.values().filter(|d| !d.slots.is_empty()).count();
        self.active_parent_count.store(count, Ordering::Release);
    }

    fn sync_parent_open_slots(&mut self, parent_doc_id: u64) {
        let Some((parent_snap, slots)) = self
            .docs
            .get(&parent_doc_id)
            .filter(|e| !e.slots.is_empty())
            .and_then(|e| Some((e.doc.snapshot()?, e.slots.clone())))
        else {
            return;
        };
        let mut emitted_any = false;
        for slot in &slots {
            let trimmed = slot.target.trim();
            let expansion = if trimmed.is_empty() {
                TransclusionExpansion::Status(TransclusionStatus::Unconfigured)
            } else if let Some(ref target_canon) = slot.canon_path
                && let Some(&target_doc_id) = self.path_to_doc.get(target_canon)
                && let Some(target_snap) = self.docs.get(&target_doc_id).and_then(|d| d.doc.snapshot())
            {
                resolve_transclusion_snapshot(
                    trimmed,
                    &target_snap,
                    DEFAULT_MAX_TRANSCLUSION_BLOCKS,
                )
            } else {
                #[cfg(target_arch = "wasm32")]
                {
                    match slot.canon_path.as_deref().and_then(load_vfs_transclusion_snapshot) {
                        Some(snap) => resolve_transclusion_snapshot(
                            trimmed,
                            &snap,
                            DEFAULT_MAX_TRANSCLUSION_BLOCKS,
                        ),
                        None => TransclusionExpansion::Status(TransclusionStatus::Missing {
                            target: trimmed.to_owned(),
                        }),
                    }
                }
                #[cfg(not(target_arch = "wasm32"))]
                {
                    continue;
                }
            };

            let Some(mut wb) = self.wb_tracker.build_writeback(
                (parent_doc_id, &parent_snap),
                (slot.slot_id, slot.target.clone()),
                expansion,
                TransclusionSyncPolicy::LiveInMemoryPreserveDirty,
            ) else {
                continue;
            };
            if emitted_any {
                wb.candidate_tree = None;
                wb.candidate_delta = None;
            }
            emitted_any = true;
            let _ = self.writeback_tx.send(wb);
        }
    }

    fn propagate_target_to_parents(
        &mut self,
        target_canon: &PathBuf,
        target_snap: Option<&DocumentSnapshot>,
        policy: TransclusionSyncPolicy,
    ) {
        let Some(dependents) = self.reverse_deps.get(target_canon) else {
            return;
        };
        let mut by_parent: HashMap<u64, Vec<u64>> = HashMap::new();
        for &(parent_doc_id, slot_id) in dependents {
            by_parent.entry(parent_doc_id).or_default().push(slot_id);
        }
        for (parent_doc_id, slot_ids) in by_parent {
            let Some(parent_snap) = self.docs.get(&parent_doc_id).and_then(|d| d.doc.snapshot())
            else {
                continue;
            };
            let mut emitted_any = false;
            for slot_id in slot_ids {
                let Some(slot) = parent_snap.transclusion_slot(slot_id) else {
                    continue;
                };
                let trimmed = slot.target.trim();
                let expansion = match target_snap {
                    Some(snap) => resolve_transclusion_snapshot(
                        trimmed,
                        snap,
                        DEFAULT_MAX_TRANSCLUSION_BLOCKS,
                    ),
                    None => TransclusionExpansion::Status(TransclusionStatus::Missing {
                        target: trimmed.to_owned(),
                    }),
                };
                let Some(mut wb) = self.wb_tracker.build_writeback(
                    (parent_doc_id, &parent_snap),
                    (slot_id, slot.target.clone()),
                    expansion,
                    policy,
                ) else {
                    continue;
                };
                if emitted_any {
                    wb.candidate_tree = None;
                    wb.candidate_delta = None;
                }
                emitted_any = true;
                let _ = self.writeback_tx.send(wb);
            }
        }
    }
}
