//! Off-UI-thread on-disk file subscription worker (`FileSyncWorker`).
//!
//! Pathway 1 (Disk -> Open Documents):
//! - Maintains one ref-counted `notify::RecommendedWatcher` over the parent directories of all
//!   subscribed open documents and transclusion targets (zero watches when idle).
//! - Suppresses Folio's own saves via SHA-256 comparison, coalesces atomic save-and-rename bursts
//!   with a short debounce (~60 ms), caps single-file reads at 32 MiB, and caches parsed
//!   `DocumentSnapshot`s in a bounded 64-entry LRU.
//! - Emits persistent `TreeWriteback`s (`ReloadFromDisk` for clean open documents,
//!   `SyncTransclusion` for closed transclusion targets) over `DocumentIndexHub`, or emits
//!   `ExternalDiskConflictEvent` when Folio holds unsaved edits.

#[cfg(not(target_arch = "wasm32"))]
use folio_core::{
    DEFAULT_MAX_TRANSCLUSION_BLOCKS, DocumentBuffer, DocumentSnapshot, DocumentSnapshotHandle,
    TransclusionExpansion, TransclusionSlotState, TransclusionStatus, TransclusionSyncPolicy,
    TreeWriteback, WritebackSender, build_transclusion_writeback_with_policy,
    canonical_transclusion_key, resolve_transclusion_snapshot, sha256_hex,
};
#[cfg(target_arch = "wasm32")]
use folio_core::{DocumentSnapshotHandle, WritebackSender, canonical_transclusion_key};
#[cfg(not(target_arch = "wasm32"))]
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
#[cfg(not(target_arch = "wasm32"))]
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
#[cfg(not(target_arch = "wasm32"))]
use std::thread::{self, JoinHandle};
#[cfg(not(target_arch = "wasm32"))]
use crate::platform::{Duration, Instant, SystemTime};

/// Maximum on-disk Markdown file size processed by `FileSyncWorker` (32 MiB).
pub const MAX_SYNC_FILE_BYTES: u64 = 32 * 1024 * 1024;
#[cfg(not(target_arch = "wasm32"))]
const SMALL_DISK_COMPARE_LIMIT_BYTES: u64 = 256 * 1024;
#[cfg(not(target_arch = "wasm32"))]
const MAX_DISK_CACHE_ENTRIES: usize = 64;
#[cfg(not(target_arch = "wasm32"))]
const FS_EVENT_DEBOUNCE_MS: u64 = 60;
#[cfg(not(target_arch = "wasm32"))]
const SELF_WRITE_SUPPRESS_TTL: Duration = Duration::from_secs(5);

/// One transclusion slot subscription owned by an open parent document.
#[derive(Debug, Clone)]
pub struct TransclusionFileSub {
    pub slot_id: u64,
    pub target: String,
    pub canon_path: PathBuf,
    pub dirty_from_parent: bool,
}

/// Complete on-disk file subscription state for one open document in `FolioApp`.
#[derive(Clone)]
pub struct FileSyncSubscription {
    pub doc_id: u64,
    pub doc: DocumentSnapshotHandle,
    pub self_canon_path: Option<PathBuf>,
    pub base_sha256: Option<String>,
    pub dirty: bool,
    pub transclusions: Vec<TransclusionFileSub>,
}

/// Typed non-blocking conflict event emitted when a watched file changes on disk while Folio
/// holds unsaved edits (either in an open tab or inline inside a transclusion).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalDiskConflictEvent {
    pub canon_path: PathBuf,
    pub display_name: String,
    pub disk_sha256: String,
    pub affected_self_docs: Vec<u64>,
    pub affected_parent_docs: Vec<u64>,
    pub file_deleted: bool,
}

/// Pure subscriber projection for classifying a disk change on one canonical path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskSubscriberView {
    pub doc_id: u64,
    /// `Some(dirty)` when this document itself is backed by the changed path.
    pub self_dirty: Option<bool>,
    /// Last known saved/loaded SHA-256 of the document itself, if backed by the changed path.
    pub self_base_sha256: Option<String>,
    /// `(slot_id, dirty_from_parent)` entries on this document that transclude the changed path.
    pub transclusion_slots: Vec<(u64, bool)>,
}

/// Pure classification of how `FileSyncWorker` must react to a change on one canonical path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileSyncDecision {
    /// Self-write echo, unchanged content hash, or no live subscriber.
    Ignore,
    /// Clean open document(s) reload from disk via `TreeWriteback(ReloadFromDisk)`.
    /// Open parents update via the `DocumentIndexHub` -> `TransclusionSyncWorker` baton handoff.
    ReloadOpenDocs { doc_ids: Vec<u64> },
    /// No open document backs this path and no parent holds unsaved inline edits:
    /// push `TreeWriteback(SyncTransclusion)` directly to all referencing parent slots.
    SyncClosedTransclusions { targets: Vec<(u64, u64)> },
    /// At least one open document or transclusion slot holds unsaved edits: never overwrite;
    /// surface a non-blocking inline conflict banner.
    Conflict {
        affected_self_docs: Vec<u64>,
        affected_parent_docs: Vec<u64>,
    },
}

/// Pure decision function classifying an on-disk file change against live subscribers.
pub fn classify_disk_change(
    disk_sha256: Option<&str>,
    last_self_write_sha256: Option<&str>,
    subs: &[DiskSubscriberView],
) -> FileSyncDecision {
    if subs.is_empty() {
        return FileSyncDecision::Ignore;
    }
    if let (Some(disk), Some(self_sha)) = (disk_sha256, last_self_write_sha256)
        && disk == self_sha
    {
        return FileSyncDecision::Ignore;
    }

    let self_docs: Vec<&DiskSubscriberView> =
        subs.iter().filter(|s| s.self_dirty.is_some()).collect();
    let mut parent_docs: Vec<u64> = subs
        .iter()
        .filter(|s| !s.transclusion_slots.is_empty())
        .map(|s| s.doc_id)
        .collect();
    parent_docs.sort_unstable();
    parent_docs.dedup();

    if !self_docs.is_empty() {
        return classify_open_self_docs(disk_sha256, &self_docs, parent_docs);
    }

    let any_dirty_parent = subs
        .iter()
        .any(|s| s.transclusion_slots.iter().any(|&(_, dirty)| dirty));
    if any_dirty_parent {
        return FileSyncDecision::Conflict {
            affected_self_docs: Vec::new(),
            affected_parent_docs: parent_docs,
        };
    }

    let mut targets: Vec<(u64, u64)> = subs
        .iter()
        .flat_map(|s| s.transclusion_slots.iter().map(move |&(tid, _)| (s.doc_id, tid)))
        .collect();
    targets.sort_unstable();
    targets.dedup();
    if targets.is_empty() {
        FileSyncDecision::Ignore
    } else {
        FileSyncDecision::SyncClosedTransclusions { targets }
    }
}

fn classify_open_self_docs(
    disk_sha256: Option<&str>,
    self_docs: &[&DiskSubscriberView],
    affected_parent_docs: Vec<u64>,
) -> FileSyncDecision {
    let mut dirty_self = Vec::new();
    let mut clean_self = Vec::new();
    for s in self_docs {
        let matches_base = disk_sha256.is_some() && s.self_base_sha256.as_deref() == disk_sha256;
        if matches_base {
            continue;
        }
        if s.self_dirty == Some(true) {
            dirty_self.push(s.doc_id);
        } else if disk_sha256.is_some() {
            clean_self.push(s.doc_id);
        }
    }
    if !dirty_self.is_empty() {
        dirty_self.sort_unstable();
        dirty_self.dedup();
        return FileSyncDecision::Conflict {
            affected_self_docs: dirty_self,
            affected_parent_docs,
        };
    }
    if !clean_self.is_empty() {
        clean_self.sort_unstable();
        clean_self.dedup();
        return FileSyncDecision::ReloadOpenDocs {
            doc_ids: clean_self,
        };
    }
    FileSyncDecision::Ignore
}

/// Callback invoked by `FileSyncWorker` when an external disk change conflicts with unsaved edits.
pub type ConflictCallback = Arc<dyn Fn(ExternalDiskConflictEvent) + Send + Sync>;

/// No-op external disk watcher on `wasm32` where files live in `WasmVfs` / IndexedDB.
#[cfg(target_arch = "wasm32")]
pub struct FileSyncWorker;

#[cfg(target_arch = "wasm32")]
impl FileSyncWorker {
    pub fn spawn(
        _writeback_tx: WritebackSender,
        _on_conflict: ConflictCallback,
        _enable_os_watcher: bool,
    ) -> Self {
        Self
    }

    pub fn update_subscription(&self, _sub: FileSyncSubscription) {}
    pub fn remove_subscription(&self, _doc_id: u64) {}
    pub fn record_self_write(&self, _canon_path: PathBuf, _sha256: String) {}
    pub fn notify_path_changed(&self, _path: PathBuf) {}
    pub fn refresh_all(&self) {}
    pub fn force_reload_path(&self, _canon_path: PathBuf) {}
    pub fn set_os_watcher_enabled(&self, _enabled: bool) {}
    pub fn watched_dir_count(&self) -> usize {
        0
    }
    pub fn has_pending_work(&self) -> bool {
        false
    }
    pub fn canonical_key(path: &Path) -> PathBuf {
        canonical_transclusion_key(path)
    }
}

#[cfg(not(target_arch = "wasm32"))]
enum FileSyncCmd {
    UpdateSubscription(Box<FileSyncSubscription>),
    RemoveSubscription(u64),
    RecordSelfWrite { canon_path: PathBuf, sha256: String },
    NotifyPathChanged(PathBuf),
    RefreshAll,
    ForceReloadPath(PathBuf),
    SetOsWatcherEnabled(bool),
}

#[cfg(not(target_arch = "wasm32"))]
enum FileSyncMsg {
    Cmd(u64, FileSyncCmd),
    FsEvent(Event),
    Shutdown,
}

/// Off-UI-thread file subscription and `notify` watcher worker.
#[cfg(not(target_arch = "wasm32"))]
pub struct FileSyncWorker {
    tx: Sender<FileSyncMsg>,
    handle: Option<JoinHandle<()>>,
    submitted_seq: Arc<AtomicU64>,
    completed_seq: Arc<AtomicU64>,
    watched_dirs: Arc<AtomicUsize>,
}

#[cfg(not(target_arch = "wasm32"))]
impl FileSyncWorker {
    /// Spawns one persistent `"folio-file-sync"` worker thread delivering `TreeWriteback`s into
    /// `writeback_tx` and conflict notifications into `on_conflict`.
    pub fn spawn(
        writeback_tx: WritebackSender,
        on_conflict: ConflictCallback,
        enable_os_watcher: bool,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        let fs_tx = tx.clone();
        let submitted_seq = Arc::new(AtomicU64::new(0));
        let completed_seq = Arc::new(AtomicU64::new(0));
        let watched_dirs = Arc::new(AtomicUsize::new(0));

        let worker_completed = Arc::clone(&completed_seq);
        let worker_watched = Arc::clone(&watched_dirs);
        let handle = thread::Builder::new()
            .name("folio-file-sync".to_owned())
            .spawn(move || {
                let mut state = WorkerState::new(
                    writeback_tx,
                    on_conflict,
                    fs_tx,
                    worker_watched,
                    enable_os_watcher,
                );
                state.run(rx, worker_completed);
            })
            .ok();

        Self {
            tx,
            handle,
            submitted_seq,
            completed_seq,
            watched_dirs,
        }
    }

    fn send_cmd(&self, cmd: FileSyncCmd) -> u64 {
        let seq = self.submitted_seq.fetch_add(1, Ordering::AcqRel) + 1;
        if self.tx.send(FileSyncMsg::Cmd(seq, cmd)).is_err() {
            self.completed_seq.store(seq, Ordering::Release);
        }
        seq
    }

    /// Registers or updates the complete file subscription set for one open document.
    pub fn update_subscription(&self, sub: FileSyncSubscription) {
        let _ = self.send_cmd(FileSyncCmd::UpdateSubscription(Box::new(sub)));
    }

    /// Removes all file subscriptions for a closed document and releases unused directory watches.
    pub fn remove_subscription(&self, doc_id: u64) {
        let _ = self.send_cmd(FileSyncCmd::RemoveSubscription(doc_id));
    }

    /// Records the SHA-256 of bytes Folio just wrote to `canon_path` to suppress self-write echoes.
    pub fn record_self_write(&self, canon_path: PathBuf, sha256: String) {
        let _ = self.send_cmd(FileSyncCmd::RecordSelfWrite { canon_path, sha256 });
    }

    /// Explicitly notifies the worker that `path` changed on disk (used by deterministic headless tests).
    pub fn notify_path_changed(&self, path: PathBuf) {
        let _ = self.send_cmd(FileSyncCmd::NotifyPathChanged(path));
    }

    /// Explicitly checks all subscribed paths on disk without overwriting dirty documents.
    pub fn refresh_all(&self) {
        let _ = self.send_cmd(FileSyncCmd::RefreshAll);
    }

    /// Forces a clean disk reload for `canon_path` (invoked when the user clicks "Reload from disk").
    pub fn force_reload_path(&self, canon_path: PathBuf) {
        let _ = self.send_cmd(FileSyncCmd::ForceReloadPath(canon_path));
    }

    /// Enables or disables the live OS `notify` directory watcher.
    pub fn set_os_watcher_enabled(&self, enabled: bool) {
        let _ = self.send_cmd(FileSyncCmd::SetOsWatcherEnabled(enabled));
    }

    /// Returns the number of parent directories currently watched by the OS watcher.
    pub fn watched_dir_count(&self) -> usize {
        self.watched_dirs.load(Ordering::Acquire)
    }

    /// Returns `true` while any submitted command has not yet finished.
    pub fn has_pending_work(&self) -> bool {
        self.completed_seq.load(Ordering::Acquire) < self.submitted_seq.load(Ordering::Acquire)
    }

    /// Ensures `path` is normalized for subscription keys.
    pub fn canonical_key(path: &Path) -> PathBuf {
        canonical_transclusion_key(path)
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for FileSyncWorker {
    fn drop(&mut self) {
        let _ = self.tx.send(FileSyncMsg::Shutdown);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
struct CachedDiskFile {
    mtime: Option<SystemTime>,
    len: u64,
    sha256: String,
    raw: Option<String>,
    snapshot: DocumentSnapshot,
    last_used: u64,
}

#[cfg(not(target_arch = "wasm32"))]
struct LoadedDiskFile {
    sha256: String,
    snapshot: DocumentSnapshot,
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EvalTrigger {
    FsWatch,
    ExplicitSync,
    ForceReload,
}

#[cfg(not(target_arch = "wasm32"))]
struct WorkerState {
    writeback_tx: WritebackSender,
    on_conflict: ConflictCallback,
    fs_tx: Sender<FileSyncMsg>,
    watched_dir_count: Arc<AtomicUsize>,
    os_watcher: Option<RecommendedWatcher>,
    watched_dirs: HashMap<PathBuf, usize>,
    subs_by_doc: HashMap<u64, FileSyncSubscription>,
    path_to_docs: HashMap<PathBuf, HashSet<u64>>,
    self_writes: HashMap<PathBuf, (String, Instant)>,
    disk_cache: HashMap<PathBuf, CachedDiskFile>,
    access_clock: u64,
    pending_debounce: HashMap<PathBuf, Instant>,
}

#[cfg(not(target_arch = "wasm32"))]
impl WorkerState {
    fn new(
        writeback_tx: WritebackSender,
        on_conflict: ConflictCallback,
        fs_tx: Sender<FileSyncMsg>,
        watched_dir_count: Arc<AtomicUsize>,
        enable_os_watcher: bool,
    ) -> Self {
        let mut state = Self {
            writeback_tx,
            on_conflict,
            fs_tx,
            watched_dir_count,
            os_watcher: None,
            watched_dirs: HashMap::new(),
            subs_by_doc: HashMap::new(),
            path_to_docs: HashMap::new(),
            self_writes: HashMap::new(),
            disk_cache: HashMap::new(),
            access_clock: 0,
            pending_debounce: HashMap::new(),
        };
        if enable_os_watcher {
            state.set_os_watcher_enabled(true);
        }
        state
    }

    fn run(&mut self, rx: Receiver<FileSyncMsg>, completed_seq: Arc<AtomicU64>) {
        loop {
            let next_msg = if let Some(timeout) = self.next_debounce_timeout() {
                match rx.recv_timeout(timeout) {
                    Ok(msg) => Some(msg),
                    Err(RecvTimeoutError::Timeout) => {
                        self.flush_due_debounced_paths();
                        continue;
                    }
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            } else {
                match rx.recv() {
                    Ok(msg) => Some(msg),
                    Err(_) => break,
                }
            };
            let Some(msg) = next_msg else {
                continue;
            };
            match msg {
                FileSyncMsg::Shutdown => break,
                FileSyncMsg::FsEvent(ev) => self.record_fs_event(ev),
                FileSyncMsg::Cmd(seq, cmd) => {
                    self.handle_cmd(cmd);
                    completed_seq.store(seq, Ordering::Release);
                }
            }
            self.flush_due_debounced_paths();
        }
        // Drop OS watcher explicitly before returning so `fs_tx` closes cleanly.
        self.os_watcher = None;
        self.watched_dir_count.store(0, Ordering::Release);
    }

    fn next_debounce_timeout(&self) -> Option<Duration> {
        let earliest = self.pending_debounce.values().copied().min()?;
        Some(earliest.saturating_duration_since(Instant::now()))
    }

    fn flush_due_debounced_paths(&mut self) {
        if self.pending_debounce.is_empty() {
            return;
        }
        let now = Instant::now();
        let due: Vec<PathBuf> = self
            .pending_debounce
            .iter()
            .filter(|&(_, &deadline)| deadline <= now)
            .map(|(p, _)| p.clone())
            .collect();
        for p in due {
            self.pending_debounce.remove(&p);
            self.evaluate_disk_path(&p, EvalTrigger::FsWatch);
        }
    }

    fn record_fs_event(&mut self, ev: Event) {
        let deadline = Instant::now() + Duration::from_millis(FS_EVENT_DEBOUNCE_MS);
        for raw_path in ev.paths {
            let canon = canonical_transclusion_key(&raw_path);
            if self.path_to_docs.contains_key(&canon) {
                self.pending_debounce.insert(canon, deadline);
                continue;
            }
            if self.watched_dirs.contains_key(&canon) {
                let matching: Vec<PathBuf> = self
                    .path_to_docs
                    .keys()
                    .filter(|p| p.parent().is_some_and(|dir| canonical_transclusion_key(dir) == canon))
                    .cloned()
                    .collect();
                for sub_path in matching {
                    self.pending_debounce.insert(sub_path, deadline);
                }
            }
        }
    }

    fn handle_cmd(&mut self, cmd: FileSyncCmd) {
        match cmd {
            FileSyncCmd::UpdateSubscription(sub) => self.update_subscription(*sub),
            FileSyncCmd::RemoveSubscription(doc_id) => self.remove_subscription(doc_id),
            FileSyncCmd::RecordSelfWrite { canon_path, sha256 } => {
                let key = canonical_transclusion_key(&canon_path);
                self.self_writes.insert(key.clone(), (sha256, Instant::now()));
                self.disk_cache.remove(&key);
            }
            FileSyncCmd::NotifyPathChanged(path) => {
                let canon = canonical_transclusion_key(&path);
                self.pending_debounce.remove(&canon);
                self.evaluate_disk_path(&canon, EvalTrigger::FsWatch);
            }
            FileSyncCmd::RefreshAll => {
                let all_paths: Vec<PathBuf> = self.path_to_docs.keys().cloned().collect();
                for canon in all_paths {
                    self.evaluate_disk_path(&canon, EvalTrigger::ExplicitSync);
                }
            }
            FileSyncCmd::ForceReloadPath(path) => {
                let canon = canonical_transclusion_key(&path);
                self.self_writes.remove(&canon);
                self.disk_cache.remove(&canon);
                self.pending_debounce.remove(&canon);
                self.evaluate_disk_path(&canon, EvalTrigger::ForceReload);
            }
            FileSyncCmd::SetOsWatcherEnabled(enabled) => self.set_os_watcher_enabled(enabled),
        }
    }

    fn set_os_watcher_enabled(&mut self, enabled: bool) {
        if !enabled {
            self.os_watcher = None;
            self.watched_dir_count.store(0, Ordering::Release);
            return;
        }
        if self.os_watcher.is_some() {
            return;
        }
        let fs_tx = self.fs_tx.clone();
        let watcher = notify::recommended_watcher(move |res: notify::Result<Event>| {
            if let Ok(ev) = res
                && !ev.paths.is_empty()
            {
                let _ = fs_tx.send(FileSyncMsg::FsEvent(ev));
            }
        });
        if let Ok(mut w) = watcher {
            for dir in self.watched_dirs.keys() {
                if dir.is_dir() {
                    let _ = w.watch(dir, RecursiveMode::NonRecursive);
                }
            }
            self.os_watcher = Some(w);
            self.sync_watched_dir_metric();
        }
    }

    fn sync_watched_dir_metric(&self) {
        let count = if self.os_watcher.is_some() {
            self.watched_dirs.len()
        } else {
            0
        };
        self.watched_dir_count.store(count, Ordering::Release);
    }

    fn update_subscription(&mut self, sub: FileSyncSubscription) {
        let doc_id = sub.doc_id;
        let prev = self.subs_by_doc.remove(&doc_id);
        let old_self = prev.as_ref().and_then(|p| p.self_canon_path.clone());
        let old_trans_paths: HashSet<PathBuf> = prev
            .as_ref()
            .map(|p| p.transclusions.iter().map(|t| t.canon_path.clone()).collect())
            .unwrap_or_default();
        let old_paths = prev.as_ref().map(collect_sub_paths).unwrap_or_default();
        let new_paths = collect_sub_paths(&sub);

        for old_p in &old_paths {
            if !new_paths.contains(old_p) {
                self.detach_doc_from_path(doc_id, old_p);
            }
        }
        for new_p in &new_paths {
            if !old_paths.contains(new_p) {
                self.attach_doc_to_path(doc_id, new_p);
            }
        }

        let new_self = sub.self_canon_path.clone();
        let snap_opt = sub.doc.snapshot();
        let mut to_evaluate: Vec<PathBuf> = sub
            .transclusions
            .iter()
            .filter(|t| {
                !old_trans_paths.contains(&t.canon_path)
                    || snap_opt.as_ref().is_some_and(|snap| {
                        snap.transclusion_slot(t.slot_id)
                            .is_some_and(|s| matches!(s.state, TransclusionSlotState::Pending))
                    })
            })
            .map(|t| t.canon_path.clone())
            .collect();

        self.subs_by_doc.insert(doc_id, sub);
        self.sync_watched_dir_metric();

        if let Some(prev_self) = old_self
            && new_self.as_deref() != Some(prev_self.as_path())
            && self.path_to_docs.contains_key(&prev_self)
            && !to_evaluate.contains(&prev_self)
        {
            to_evaluate.push(prev_self);
        }

        for canon in to_evaluate {
            if !self.has_open_self_doc(&canon) {
                self.evaluate_disk_path(&canon, EvalTrigger::ExplicitSync);
            }
        }
    }

    fn remove_subscription(&mut self, doc_id: u64) {
        let Some(removed) = self.subs_by_doc.remove(&doc_id) else {
            return;
        };
        let removed_self = removed.self_canon_path.clone();
        for p in collect_sub_paths(&removed) {
            self.detach_doc_from_path(doc_id, &p);
        }
        self.sync_watched_dir_metric();

        // If a closed open-target tab is still transcluded by open parent(s), re-sync them from disk.
        if let Some(canon) = removed_self
            && !self.has_open_self_doc(&canon)
            && self.path_to_docs.contains_key(&canon)
        {
            self.evaluate_disk_path(&canon, EvalTrigger::ExplicitSync);
        }
    }

    fn attach_doc_to_path(&mut self, doc_id: u64, canon: &Path) {
        let key = canon.to_path_buf();
        let inserted_new_path = !self.path_to_docs.contains_key(&key);
        self.path_to_docs.entry(key).or_default().insert(doc_id);
        if inserted_new_path
            && let Some(dir) = canon.parent().map(canonical_transclusion_key)
        {
            let count = self.watched_dirs.entry(dir.clone()).or_insert(0);
            *count += 1;
            if *count == 1
                && let Some(ref mut w) = self.os_watcher
                && dir.is_dir()
            {
                let _ = w.watch(&dir, RecursiveMode::NonRecursive);
            }
        }
    }

    fn detach_doc_from_path(&mut self, doc_id: u64, canon: &Path) {
        let remove_path = self.path_to_docs.get_mut(canon).is_some_and(|set| {
            set.remove(&doc_id);
            set.is_empty()
        });
        if !remove_path {
            return;
        }
        self.path_to_docs.remove(canon);
        self.pending_debounce.remove(canon);
        let Some(dir) = canon.parent().map(canonical_transclusion_key) else {
            return;
        };
        let unwatch = self.watched_dirs.get_mut(&dir).is_some_and(|count| {
            *count = count.saturating_sub(1);
            *count == 0
        });
        if !unwatch {
            return;
        }
        self.watched_dirs.remove(&dir);
        if let Some(ref mut w) = self.os_watcher {
            let _ = w.unwatch(&dir);
        }
    }

    fn has_open_self_doc(&self, canon: &Path) -> bool {
        self.path_to_docs.get(canon).is_some_and(|doc_ids| {
            doc_ids.iter().any(|id| {
                self.subs_by_doc
                    .get(id)
                    .and_then(|s| s.self_canon_path.as_deref())
                    .is_some_and(|p| p == canon)
            })
        })
    }

    fn build_subscriber_views(&self, canon: &Path) -> Vec<DiskSubscriberView> {
        let Some(doc_ids) = self.path_to_docs.get(canon) else {
            return Vec::new();
        };
        let mut views = Vec::with_capacity(doc_ids.len());
        for &doc_id in doc_ids {
            let Some(sub) = self.subs_by_doc.get(&doc_id) else {
                continue;
            };
            let is_self = sub.self_canon_path.as_deref() == Some(canon);
            let Some(live_snap) = sub.doc.snapshot() else {
                continue;
            };
            let slots: Vec<(u64, bool)> = sub
                .transclusions
                .iter()
                .filter(|t| t.canon_path == canon)
                .map(|t| {
                    let live_dirty = live_snap
                        .transclusion_slot(t.slot_id)
                        .map_or(t.dirty_from_parent, |s| s.dirty_from_parent);
                    (t.slot_id, live_dirty)
                })
                .collect();
            views.push(DiskSubscriberView {
                doc_id,
                self_dirty: is_self.then_some(sub.dirty),
                self_base_sha256: is_self.then(|| sub.base_sha256.clone()).flatten(),
                transclusion_slots: slots,
            });
        }
        views
    }

    fn active_self_write_sha(&mut self, canon: &Path) -> Option<String> {
        if let Some((sha, stamp)) = self.self_writes.get(canon) {
            if stamp.elapsed() <= SELF_WRITE_SUPPRESS_TTL {
                return Some(sha.clone());
            }
            self.self_writes.remove(canon);
        }
        None
    }

    fn evaluate_disk_path(&mut self, canon: &Path, trigger: EvalTrigger) {
        let views = self.build_subscriber_views(canon);
        if views.is_empty() {
            return;
        }
        let loaded = self.load_disk_file(canon);
        let disk_sha = loaded.as_ref().map(|f| f.sha256.as_str());

        if trigger == EvalTrigger::ForceReload {
            self.apply_forced_reload(canon, loaded);
            return;
        }

        let self_write_sha = match trigger {
            EvalTrigger::FsWatch => {
                let sha = self.active_self_write_sha(canon);
                if sha.as_deref() != disk_sha {
                    self.self_writes.remove(canon);
                }
                sha
            }
            EvalTrigger::ExplicitSync | EvalTrigger::ForceReload => None,
        };

        match classify_disk_change(disk_sha, self_write_sha.as_deref(), &views) {
            FileSyncDecision::Ignore => {}
            FileSyncDecision::ReloadOpenDocs { doc_ids } => {
                if let Some(file) = loaded {
                    self.emit_open_doc_reloads(&doc_ids, &file, false);
                }
            }
            FileSyncDecision::SyncClosedTransclusions { targets } => {
                self.emit_closed_transclusion_syncs(
                    canon,
                    &targets,
                    loaded.as_ref().map(|f| &f.snapshot),
                    TransclusionSyncPolicy::SkipParentDirty,
                );
            }
            FileSyncDecision::Conflict {
                affected_self_docs,
                affected_parent_docs,
            } => {
                let display_name = canon
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("document.md")
                    .to_owned();
                let event = ExternalDiskConflictEvent {
                    canon_path: canon.to_path_buf(),
                    display_name,
                    disk_sha256: disk_sha.unwrap_or("deleted").to_owned(),
                    affected_self_docs,
                    affected_parent_docs,
                    file_deleted: loaded.is_none(),
                };
                (self.on_conflict)(event);
            }
        }
    }

    fn apply_forced_reload(&mut self, canon: &Path, loaded: Option<LoadedDiskFile>) {
        let views = self.build_subscriber_views(canon);
        let self_doc_ids: Vec<u64> = views
            .iter()
            .filter(|v| v.self_dirty.is_some())
            .map(|v| v.doc_id)
            .collect();
        if !self_doc_ids.is_empty() {
            if let Some(file) = loaded {
                self.emit_open_doc_reloads(&self_doc_ids, &file, true);
            }
            return;
        }
        let targets: Vec<(u64, u64)> = views
            .iter()
            .flat_map(|v| v.transclusion_slots.iter().map(move |&(tid, _)| (v.doc_id, tid)))
            .collect();
        if !targets.is_empty() {
            self.emit_closed_transclusion_syncs(
                canon,
                &targets,
                loaded.as_ref().map(|f| &f.snapshot),
                TransclusionSyncPolicy::ForceClearDirty,
            );
        }
    }

    fn emit_open_doc_reloads(
        &mut self,
        doc_ids: &[u64],
        file: &LoadedDiskFile,
        force_overwrite: bool,
    ) {
        for &doc_id in doc_ids {
            let Some(sub) = self.subs_by_doc.get_mut(&doc_id) else {
                continue;
            };
            let Some(base_snap) = sub.doc.snapshot() else {
                continue;
            };
            let wb = TreeWriteback::reload_from_disk(
                doc_id,
                &base_snap,
                file.snapshot.clone(),
                file.sha256.clone(),
                force_overwrite,
            );
            sub.base_sha256 = Some(file.sha256.clone());
            if force_overwrite {
                sub.dirty = false;
            }
            let _ = self.writeback_tx.send(wb);
        }
    }

    fn emit_closed_transclusion_syncs(
        &self,
        canon: &Path,
        targets: &[(u64, u64)],
        target_snap: Option<&DocumentSnapshot>,
        policy: TransclusionSyncPolicy,
    ) {
        let mut by_parent: HashMap<u64, Vec<u64>> = HashMap::new();
        for &(doc_id, tid) in targets {
            by_parent.entry(doc_id).or_default().push(tid);
        }
        for (parent_doc_id, slot_ids) in by_parent {
            let Some(sub) = self.subs_by_doc.get(&parent_doc_id) else {
                continue;
            };
            let Some(parent_snap) = sub.doc.snapshot() else {
                continue;
            };
            let mut emitted_any = false;
            for tid in slot_ids {
                let Some(slot) = parent_snap.transclusion_slot(tid) else {
                    continue;
                };
                let target_str = sub
                    .transclusions
                    .iter()
                    .find(|t| t.slot_id == tid && t.canon_path == canon)
                    .map_or_else(|| slot.target.clone(), |t| t.target.clone());
                let trimmed = target_str.trim();
                let expansion = match target_snap {
                    Some(snap) => {
                        resolve_transclusion_snapshot(trimmed, snap, DEFAULT_MAX_TRANSCLUSION_BLOCKS)
                    }
                    None => TransclusionExpansion::Status(TransclusionStatus::Missing {
                        target: trimmed.to_owned(),
                    }),
                };
                let Some(mut wb) = build_transclusion_writeback_with_policy(
                    parent_doc_id,
                    &parent_snap,
                    (tid, slot.target.clone()),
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

    fn load_disk_file(&mut self, canon: &Path) -> Option<LoadedDiskFile> {
        let Ok(meta) = std::fs::metadata(canon) else {
            self.disk_cache.remove(canon);
            return None;
        };
        if !meta.is_file() || meta.len() > MAX_SYNC_FILE_BYTES {
            self.disk_cache.remove(canon);
            return None;
        }
        let mtime = meta.modified().ok();
        let len = meta.len();
        self.access_clock = self.access_clock.wrapping_add(1);
        let stamp = self.access_clock;

        if len > SMALL_DISK_COMPARE_LIMIT_BYTES
            && let Some(cached) = self.disk_cache.get_mut(canon)
            && cached.mtime == mtime
            && cached.len == len
        {
            cached.last_used = stamp;
            return Some(LoadedDiskFile {
                sha256: cached.sha256.clone(),
                snapshot: cached.snapshot.clone(),
            });
        }
        let Ok(md) = std::fs::read_to_string(canon) else {
            self.disk_cache.remove(canon);
            return None;
        };
        if let Some(cached) = self.disk_cache.get_mut(canon)
            && cached.raw.as_deref() == Some(md.as_str())
        {
            cached.last_used = stamp;
            return Some(LoadedDiskFile {
                sha256: cached.sha256.clone(),
                snapshot: cached.snapshot.clone(),
            });
        }
        let sha256 = sha256_hex(md.as_bytes());
        let snapshot = DocumentBuffer::from_markdown(&md).snapshot();
        let stored_raw = (len <= SMALL_DISK_COMPARE_LIMIT_BYTES).then_some(md);
        if !self.disk_cache.contains_key(canon) && self.disk_cache.len() >= MAX_DISK_CACHE_ENTRIES {
            evict_oldest_disk_cache_entry(&mut self.disk_cache);
        }
        self.disk_cache.insert(
            canon.to_path_buf(),
            CachedDiskFile {
                mtime,
                len,
                sha256: sha256.clone(),
                raw: stored_raw,
                snapshot: snapshot.clone(),
                last_used: stamp,
            },
        );
        Some(LoadedDiskFile { sha256, snapshot })
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn collect_sub_paths(sub: &FileSyncSubscription) -> HashSet<PathBuf> {
    let mut set = HashSet::new();
    if let Some(ref self_p) = sub.self_canon_path {
        set.insert(self_p.clone());
    }
    for t in &sub.transclusions {
        set.insert(t.canon_path.clone());
    }
    set
}

#[cfg(not(target_arch = "wasm32"))]
fn evict_oldest_disk_cache_entry(disk_cache: &mut HashMap<PathBuf, CachedDiskFile>) {
    let oldest = disk_cache
        .iter()
        .min_by_key(|(_, entry)| entry.last_used)
        .map(|(k, _)| k.clone());
    if let Some(key) = oldest {
        disk_cache.remove(&key);
    }
}
