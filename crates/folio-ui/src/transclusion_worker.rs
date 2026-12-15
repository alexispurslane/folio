//! Dedicated off-UI-thread worker that resolves single-level `BlockData::Transclusion` targets
//! from saved files on disk and pushes persistent `TreeWriteback`s over `DocumentIndexHub`.
//!
//! No filesystem I/O, canonicalization, or Markdown parsing runs on the UI thread. Any target
//! document that itself contains a transclusion (`transclusion_count() > 0`) is rejected in O(1)
//! with `TransclusionStatus::NestedTransclusion`. Updates flow into parent documents only on
//! initial load, target change, target save, or explicit external refresh (never on unsaved
//! keystrokes in another tab), and never dirty the parent document.

use folio_core::{
    DEFAULT_MAX_TRANSCLUSION_BLOCKS, DocumentBuffer, DocumentSnapshot, TransclusionExpansion,
    TransclusionStatus, WritebackSender, build_transclusion_writeback,
    canonical_transclusion_key, resolve_transclusion_path, resolve_transclusion_snapshot,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::SystemTime;

const SMALL_DISK_COMPARE_LIMIT_BYTES: u64 = 256 * 1024;
/// Maximum file size read from disk for a single transcluded Markdown target (32 MiB).
pub const MAX_TRANSCLUSION_FILE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_DISK_CACHE_ENTRIES: usize = 64;

/// One parent document queued for off-thread transclusion synchronization.
#[derive(Debug, Clone)]
pub struct TransclusionParentJob {
    pub doc_id: u64,
    pub snapshot: DocumentSnapshot,
    pub base_dir: Option<PathBuf>,
    /// Specific slot IDs to check, or empty to check all non-parent-dirty slots on `snapshot`.
    pub slot_ids: Vec<u64>,
    /// When `Some(path)`, only slots resolving to `path` are synchronized (used on target save).
    pub only_target_path: Option<PathBuf>,
}

/// Self-contained synchronization job submitted by `FolioApp` to `TransclusionWorker`.
#[derive(Debug, Clone, Default)]
pub struct TransclusionJob {
    pub parents: Vec<TransclusionParentJob>,
}

struct CachedDiskDoc {
    mtime: Option<SystemTime>,
    len: u64,
    raw: Option<String>,
    snapshot: DocumentSnapshot,
    last_used: u64,
}

/// Off-UI-thread worker resolving saved single-level transclusions into persistent `TreeWriteback`s.
pub struct TransclusionWorker {
    tx: Option<Sender<(u64, TransclusionJob)>>,
    handle: Option<thread::JoinHandle<()>>,
    submitted_seq: Arc<AtomicU64>,
    completed_seq: Arc<AtomicU64>,
}

impl TransclusionWorker {
    /// Spawns one persistent `"folio-transclusion"` background worker thread delivering
    /// persistent `TreeWriteback`s into `writeback_tx`.
    pub fn spawn(writeback_tx: WritebackSender) -> Self {
        let (tx, rx) = mpsc::channel();
        let submitted_seq = Arc::new(AtomicU64::new(0));
        let completed_seq = Arc::new(AtomicU64::new(0));

        let worker_completed = Arc::clone(&completed_seq);
        let handle = thread::Builder::new()
            .name("folio-transclusion".to_owned())
            .spawn(move || run_worker_loop(rx, worker_completed, writeback_tx))
            .ok();

        Self {
            tx: Some(tx),
            handle,
            submitted_seq,
            completed_seq,
        }
    }

    /// Submits a transclusion synchronization job and returns its monotonic sequence number.
    pub fn submit(&self, job: TransclusionJob) -> u64 {
        let seq = self.submitted_seq.fetch_add(1, Ordering::AcqRel) + 1;
        let sent = self
            .tx
            .as_ref()
            .is_some_and(|tx| tx.send((seq, job)).is_ok());
        if !sent {
            self.completed_seq.store(seq, Ordering::Release);
        }
        seq
    }

    /// Returns `true` while any submitted synchronization job has not yet completed.
    pub fn has_pending_work(&self) -> bool {
        self.completed_seq.load(Ordering::Acquire) < self.submitted_seq.load(Ordering::Acquire)
    }
}

impl Drop for TransclusionWorker {
    fn drop(&mut self) {
        drop(self.tx.take());
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn run_worker_loop(
    rx: Receiver<(u64, TransclusionJob)>,
    completed_seq: Arc<AtomicU64>,
    writeback_tx: WritebackSender,
) {
    let mut disk_cache: HashMap<PathBuf, CachedDiskDoc> = HashMap::new();
    let mut access_clock = 0u64;
    while let Ok((seq, job)) = rx.recv() {
        for parent in job.parents {
            evaluate_parent_job(parent, &mut disk_cache, &mut access_clock, &writeback_tx);
        }
        completed_seq.store(seq, Ordering::Release);
    }
}

fn evaluate_parent_job(
    parent: TransclusionParentJob,
    disk_cache: &mut HashMap<PathBuf, CachedDiskDoc>,
    access_clock: &mut u64,
    writeback_tx: &WritebackSender,
) {
    if parent.snapshot.transclusions().is_empty() {
        return;
    }
    let only_canon = parent
        .only_target_path
        .as_deref()
        .map(canonical_transclusion_key);
    let force_if_dirty = only_canon.is_some();

    let slot_ids: Vec<u64> = if parent.slot_ids.is_empty() {
        parent.snapshot.transclusions().keys().copied().collect()
    } else {
        parent.slot_ids
    };

    let mut emitted_any = false;

    for tid in slot_ids {
        let Some(slot) = parent.snapshot.transclusion_slot(tid).cloned() else {
            continue;
        };
        // Never overwrite unsaved edits made through this parent unless the target itself was just saved.
        if slot.dirty_from_parent && !force_if_dirty {
            continue;
        }
        let trimmed = slot.target.trim();
        let expansion = if trimmed.is_empty() {
            if force_if_dirty {
                continue;
            }
            TransclusionExpansion::Status(TransclusionStatus::Unconfigured)
        } else {
            match resolve_transclusion_path(trimmed, parent.base_dir.as_deref()) {
                None => {
                    if force_if_dirty {
                        continue;
                    }
                    TransclusionExpansion::Status(TransclusionStatus::Missing {
                        target: trimmed.to_owned(),
                    })
                }
                Some(resolved_path) => {
                    let canon = canonical_transclusion_key(&resolved_path);
                    if let Some(ref filter) = only_canon
                        && canon != *filter
                        && resolved_path != *filter
                    {
                        continue;
                    }
                    match load_disk_snapshot(&canon, disk_cache, access_clock) {
                        Some(target_snap) => resolve_transclusion_snapshot(
                            trimmed,
                            &target_snap,
                            DEFAULT_MAX_TRANSCLUSION_BLOCKS,
                        ),
                        None => TransclusionExpansion::Status(TransclusionStatus::Missing {
                            target: trimmed.to_owned(),
                        }),
                    }
                }
            }
        };

        let Some(mut wb) = build_transclusion_writeback(
            parent.doc_id,
            &parent.snapshot,
            (tid, slot.target.clone()),
            expansion,
            force_if_dirty,
        ) else {
            continue;
        };

        if emitted_any {
            wb.candidate_tree = None;
            wb.candidate_delta = None;
        }
        emitted_any = true;
        let _ = writeback_tx.send(wb);
    }
}

fn load_disk_snapshot(
    canon: &Path,
    disk_cache: &mut HashMap<PathBuf, CachedDiskDoc>,
    access_clock: &mut u64,
) -> Option<DocumentSnapshot> {
    let Ok(meta) = std::fs::metadata(canon) else {
        disk_cache.remove(canon);
        return None;
    };
    if !meta.is_file() || meta.len() > MAX_TRANSCLUSION_FILE_BYTES {
        disk_cache.remove(canon);
        return None;
    }
    let mtime = meta.modified().ok();
    let len = meta.len();
    *access_clock = access_clock.wrapping_add(1);
    let stamp = *access_clock;
    if len > SMALL_DISK_COMPARE_LIMIT_BYTES
        && let Some(cached) = disk_cache.get_mut(canon)
        && cached.mtime == mtime
        && cached.len == len
    {
        cached.last_used = stamp;
        return Some(cached.snapshot.clone());
    }
    let Ok(md) = std::fs::read_to_string(canon) else {
        disk_cache.remove(canon);
        return None;
    };
    if let Some(cached) = disk_cache.get_mut(canon)
        && cached.raw.as_deref() == Some(md.as_str())
    {
        cached.last_used = stamp;
        return Some(cached.snapshot.clone());
    }
    let snap = DocumentBuffer::from_markdown(&md).snapshot();
    let stored_raw = (len <= SMALL_DISK_COMPARE_LIMIT_BYTES).then_some(md);
    if !disk_cache.contains_key(canon) && disk_cache.len() >= MAX_DISK_CACHE_ENTRIES {
        evict_oldest_disk_cache_entry(disk_cache);
    }
    disk_cache.insert(
        canon.to_path_buf(),
        CachedDiskDoc {
            mtime,
            len,
            raw: stored_raw,
            snapshot: snap.clone(),
            last_used: stamp,
        },
    );
    Some(snap)
}

fn evict_oldest_disk_cache_entry(disk_cache: &mut HashMap<PathBuf, CachedDiskDoc>) {
    let oldest = disk_cache
        .iter()
        .min_by_key(|(_, entry)| entry.last_used)
        .map(|(k, _)| k.clone());
    if let Some(key) = oldest {
        disk_cache.remove(&key);
    }
}
