//! Central document indexing broadcast hub (`DocumentIndexHub`), subscriber trait
//! (`DocIndexSubscriber`), single-owner mutating document handle (`SharedDocument`), and
//! persistent `BlockSumTree` writeback payloads (`TreeWriteback`, `TreePatch`).
//!
//! # Architecture
//!
//! - Every authoritative edit passes through `SharedDocument::edit`, which runs the mutation on
//!   the private `Mutex<DocumentBuffer>`, takes an O(1) `DocumentSnapshot` (`Arc::clone`) when
//!   `version` changed, drops the mutex, and broadcasts ONE `DocumentEvent` to every registered
//!   `DocIndexSubscriber`.
//! - Workers run on `BlockEvalPool::global()` and publish results into lock-free caches.
//! - Workers that refine `BlockSumTree` (measured heights, managed bibliography) build a
//!   persistent candidate tree off the UI thread and send a `TreeWriteback`. Committing installs
//!   the candidate in O(1) via root `Arc` swap when the root pin still matches, or automatically
//!   rebases `TreePatch` onto the live tree if the user edited or another worker committed first.
//! - Feedback loops are prevented by `EditOrigin`: `DerivedLayout` writebacks never bump `version`
//!   and never broadcast; `DerivedBibliography` writebacks broadcast so spelling, search, and
//!   heights cover the bibliography while `CitationWorker` ignores `BibliographyEntry` blocks.

use crate::document::{
    Block, BlockContentChange, ComposedBlockDelta, DocumentBuffer, DocumentSnapshot,
    TransclusionSlotState, TransclusionSyncPolicy,
};
use crate::markdown::BibliographyEntrySpec;
use crate::sum_tree::{BlockSumTree, MeasuredHeightEntry, TreeRootPin};
use arc_swap::{ArcSwap, ArcSwapOption};
use crossbeam_channel::{Receiver, SendError, Sender, unbounded};
use std::collections::HashMap;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock, Weak};

/// Identifies who caused a document mutation or broadcast event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EditOrigin {
    /// Authoritative user content edit (typing, paste, drag, undo/redo, file load).
    User,
    /// Derived layout-only writeback (measured block pixel heights). Never broadcasts.
    DerivedLayout,
    /// Derived bibliography reconciliation from `CitationWorker`. Broadcasts to indexers so
    /// search, spelling, and heights cover the bibliography without looping citations.
    DerivedBibliography,
    /// Derived transclusion synchronization from `TransclusionSyncWorker` or `FileSyncWorker`.
    /// Updates materialized transclusion spans without dirtying the parent or pushing undo.
    DerivedTransclusion,
    /// Clean external on-disk reload committed by `FileSyncWorker`. Replaces the document tree,
    /// clears undo/redo, and broadcasts so `TransclusionSyncWorker` and indexers update.
    ExternalDiskReload,
    /// Active tab or focused pane switched to another open document (content unchanged).
    ActiveSwitch,
}

/// Broadcast payload delivered to every `DocIndexSubscriber` on document edits and tab switches.
#[derive(Debug, Clone)]
pub struct DocumentEvent {
    pub doc_id: u64,
    pub snapshot: DocumentSnapshot,
    pub viewport_blocks: Range<usize>,
    pub origin: EditOrigin,
    pub is_active: bool,
    pub content_changes: Arc<[BlockContentChange]>,
}

/// Compact semantic patch fallback rebased when a document changed while a worker computed.
#[derive(Debug, Clone)]
pub enum TreePatch {
    SetHeights {
        entries: Vec<MeasuredHeightEntry>,
    },
    ReconcileBibliography {
        heading_title: String,
        entries: Vec<BibliographyEntrySpec>,
    },
    SyncTransclusion {
        transclusion_id: u64,
        target: String,
        state: TransclusionSlotState,
        blocks: Vec<Block>,
        /// Governs how this sync interacts with a slot currently marked `dirty_from_parent`.
        policy: TransclusionSyncPolicy,
    },
    ReloadFromDisk {
        reloaded: DocumentSnapshot,
        disk_sha256: String,
        /// When `false`, refuses to overwrite if the document version advanced concurrently.
        force_overwrite: bool,
    },
}

/// Precomputed persistent `BlockSumTree` candidate plus fallback patch returned by a worker.
#[derive(Debug, Clone)]
pub struct TreeWriteback {
    pub doc_id: u64,
    pub base_buffer_id: u64,
    pub base_root: TreeRootPin,
    pub base_version: u64,
    pub candidate_tree: Option<BlockSumTree>,
    pub candidate_delta: Option<ComposedBlockDelta>,
    pub candidate_next_id: u64,
    pub patch: TreePatch,
}

impl TreeWriteback {
    /// Builds a derived-layout height writeback anchored to `snapshot`.
    pub fn heights(
        doc_id: u64,
        snapshot: &DocumentSnapshot,
        candidate_tree: Option<BlockSumTree>,
        entries: Vec<MeasuredHeightEntry>,
    ) -> Self {
        Self {
            doc_id,
            base_buffer_id: snapshot.buffer_id(),
            base_root: snapshot.root_pin(),
            base_version: snapshot.version,
            candidate_tree,
            candidate_delta: None,
            candidate_next_id: snapshot.next_id(),
            patch: TreePatch::SetHeights { entries },
        }
    }

    /// Builds an external-disk-reload writeback anchored to `base`.
    pub fn reload_from_disk(
        doc_id: u64,
        base: &DocumentSnapshot,
        reloaded: DocumentSnapshot,
        disk_sha256: String,
        force_overwrite: bool,
    ) -> Self {
        Self {
            doc_id,
            base_buffer_id: base.buffer_id(),
            base_root: base.root_pin(),
            base_version: base.version,
            candidate_tree: Some(reloaded.tree().clone()),
            candidate_delta: None,
            candidate_next_id: reloaded.next_id(),
            patch: TreePatch::ReloadFromDisk {
                reloaded,
                disk_sha256,
                force_overwrite,
            },
        }
    }

    /// Overrides the expected `base_root` pin for chained persistent off-thread batches built
    /// sequentially on top of a prior batch's `candidate_tree`.
    pub fn with_base_root(mut self, base_root: TreeRootPin) -> Self {
        self.base_root = base_root;
        self
    }

    /// Returns the `EditOrigin` corresponding to this writeback's patch kind.
    pub const fn origin(&self) -> EditOrigin {
        match self.patch {
            TreePatch::SetHeights { .. } => EditOrigin::DerivedLayout,
            TreePatch::ReconcileBibliography { .. } => EditOrigin::DerivedBibliography,
            TreePatch::SyncTransclusion { .. } => EditOrigin::DerivedTransclusion,
            TreePatch::ReloadFromDisk { .. } => EditOrigin::ExternalDiskReload,
        }
    }
}

/// Observable outcome of applying a `TreeWriteback` to a `DocumentBuffer`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WritebackOutcome {
    /// Whether any block in `DocumentBuffer` actually changed.
    pub changed: bool,
    /// Whether the writeback installed `candidate_tree` via an O(1) root `Arc` pointer swap.
    pub swapped_root: bool,
    /// Origin of the applied writeback (`DerivedLayout` or `DerivedBibliography`).
    pub origin: EditOrigin,
}

/// Background block-level indexing worker subscribed to `DocumentIndexHub`.
pub trait DocIndexSubscriber: Send + Sync {
    /// Receives a non-blocking broadcast event (implementations enqueue onto a coalescing mailbox).
    fn on_document_event(&self, event: &DocumentEvent);
}

/// Optional push notification callback fired immediately after a `TreeWriteback` is enqueued.
type WritebackCallback = Arc<dyn Fn() + Send + Sync>;

/// Cloneable writeback channel handle that routes `DerivedBibliography` ahead of `DerivedLayout`
/// writebacks and immediately invokes the registered `DocumentIndexHub` writeback callback.
#[derive(Clone)]
pub struct WritebackSender {
    bib_tx: Sender<TreeWriteback>,
    height_tx: Sender<TreeWriteback>,
    on_writeback: Arc<RwLock<Option<WritebackCallback>>>,
    latest_active_snapshot: Arc<ArcSwapOption<(u64, DocumentSnapshot)>>,
}

impl WritebackSender {
    /// Sends `wb` on the priority queue for its `EditOrigin` and immediately fires the callback.
    pub fn send(&self, wb: TreeWriteback) -> Result<(), Box<SendError<TreeWriteback>>> {
        let tx = match wb.origin() {
            EditOrigin::DerivedBibliography
            | EditOrigin::DerivedTransclusion
            | EditOrigin::ExternalDiskReload => &self.bib_tx,
            _ => &self.height_tx,
        };
        tx.send(wb).map_err(Box::new)?;
        let cb = self.on_writeback.read().ok().and_then(|g| g.clone());
        if let Some(cb) = cb {
            cb();
        }
        Ok(())
    }

    /// Wait-free read of the latest active `DocumentSnapshot` when `doc_id` is currently active.
    pub fn latest_active_snapshot(&self, doc_id: u64) -> Option<DocumentSnapshot> {
        self.latest_active_snapshot
            .load_full()
            .filter(|arc| arc.0 == doc_id)
            .map(|arc| arc.1.clone())
    }
}

struct PublishPayload {
    doc_id: u64,
    snapshot: DocumentSnapshot,
    origin: EditOrigin,
    content_changes: Arc<[BlockContentChange]>,
}

#[derive(Default)]
struct PublishState {
    last_published_version: HashMap<u64, (u64, u64)>,
}

fn pack_viewport(range: Range<usize>) -> u64 {
    let start = u32::try_from(range.start).unwrap_or(u32::MAX);
    let end = u32::try_from(range.end.max(range.start)).unwrap_or(u32::MAX);
    (u64::from(start) << 32) | u64::from(end)
}

fn unpack_viewport(packed: u64) -> Range<usize> {
    let start = (packed >> 32) as usize;
    let end = (packed as u32) as usize;
    start..end.max(start)
}

/// Central document broadcast bus coordinating all registered block-level indexing workers
/// and collecting persistent `TreeWriteback` payloads from workers that refine `BlockSumTree`.
pub struct DocumentIndexHub {
    subscribers: ArcSwap<Vec<Arc<dyn DocIndexSubscriber>>>,
    subscribers_lock: Mutex<()>,
    publish_state: Mutex<PublishState>,
    bib_tx: Sender<TreeWriteback>,
    bib_rx: Receiver<TreeWriteback>,
    height_tx: Sender<TreeWriteback>,
    height_rx: Receiver<TreeWriteback>,
    on_writeback: Arc<RwLock<Option<WritebackCallback>>>,
    active_doc_id: AtomicU64,
    active_viewport: AtomicU64,
    latest_active_snapshot: Arc<ArcSwapOption<(u64, DocumentSnapshot)>>,
}

impl DocumentIndexHub {
    /// Creates a new empty `DocumentIndexHub` with split bibliography and height writeback queues.
    pub fn new() -> Arc<Self> {
        let (bib_tx, bib_rx) = unbounded();
        let (height_tx, height_rx) = unbounded();
        Arc::new(Self {
            subscribers: ArcSwap::from_pointee(Vec::new()),
            subscribers_lock: Mutex::new(()),
            publish_state: Mutex::new(PublishState::default()),
            bib_tx,
            bib_rx,
            height_tx,
            height_rx,
            on_writeback: Arc::new(RwLock::new(None)),
            active_doc_id: AtomicU64::new(0),
            active_viewport: AtomicU64::new(pack_viewport(0..32)),
            latest_active_snapshot: Arc::new(ArcSwapOption::empty()),
        })
    }

    /// Registers a background indexing subscriber to receive all future `DocumentEvent`s.
    pub fn register(&self, subscriber: Arc<dyn DocIndexSubscriber>) {
        let _guard = self
            .subscribers_lock
            .lock()
            .expect("document hub subscribers lock");
        let mut next = (**self.subscribers.load()).clone();
        next.push(subscriber);
        self.subscribers.store(Arc::new(next));
    }

    /// Registers a push callback fired immediately after any worker enqueues a `TreeWriteback`.
    pub fn set_on_writeback(&self, cb: Arc<dyn Fn() + Send + Sync>) {
        if let Ok(mut guard) = self.on_writeback.write() {
            *guard = Some(cb);
        }
    }

    /// Returns a cloneable non-blocking channel sender for workers returning `TreeWriteback`s.
    pub fn writeback_sender(&self) -> WritebackSender {
        WritebackSender {
            bib_tx: self.bib_tx.clone(),
            height_tx: self.height_tx.clone(),
            on_writeback: Arc::clone(&self.on_writeback),
            latest_active_snapshot: Arc::clone(&self.latest_active_snapshot),
        }
    }

    /// Returns `true` when at least one `TreeWriteback` is queued for commit.
    pub fn has_pending_writebacks(&self) -> bool {
        !self.bib_rx.is_empty() || !self.height_rx.is_empty()
    }

    /// Non-blocking drain of up to `max_count` queued `TreeWriteback`s, draining
    /// `DerivedBibliography` ahead of `DerivedLayout` height batches.
    pub fn drain_writebacks(&self, max_count: usize) -> Vec<TreeWriteback> {
        self.drain_writebacks_matching(max_count, |_| true)
    }

    /// Non-blocking drain of up to `max_count` matching `TreeWriteback`s, prioritizing
    /// `DerivedBibliography` ahead of `DerivedLayout` and skipping rejected entries (such as
    /// closed documents) without spending `max_count` budget.
    pub fn drain_writebacks_matching(
        &self,
        max_count: usize,
        mut keep: impl FnMut(&TreeWriteback) -> bool,
    ) -> Vec<TreeWriteback> {
        if max_count == 0 {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(max_count.min(64));
        let mut budget = DrainBudget {
            max_count,
            max_discard: max_count.saturating_mul(64).max(1_024),
            discarded: 0,
        };
        drain_queue_filtered(&self.bib_rx, &mut budget, &mut out, &mut keep);
        drain_queue_filtered(&self.height_rx, &mut budget, &mut out, &mut keep);
        out
    }

    /// Updates the atomic active viewport block range attached to subsequent broadcasts.
    pub fn set_active_viewport(&self, range: Range<usize>) {
        self.active_viewport
            .store(pack_viewport(range), Ordering::Release);
    }

    /// Reads the latest atomic active viewport block range without tearing.
    pub fn active_viewport(&self) -> Range<usize> {
        unpack_viewport(self.active_viewport.load(Ordering::Acquire))
    }

    /// Returns the currently active `doc_id`, or `0` before the first activation.
    pub fn active_doc_id(&self) -> u64 {
        self.active_doc_id.load(Ordering::Acquire)
    }

    /// Wait-free read of the most recently published `(doc_id, DocumentSnapshot)` for the active doc.
    pub fn latest_active_snapshot(&self) -> Option<(u64, DocumentSnapshot)> {
        self.latest_active_snapshot
            .load_full()
            .map(|arc| (*arc).clone())
    }

    /// Marks `doc_id` active, records `viewport_blocks`, and broadcasts one `ActiveSwitch` event.
    pub fn activate_document(
        &self,
        doc_id: u64,
        snapshot: DocumentSnapshot,
        viewport_blocks: Range<usize>,
    ) {
        let mut state = self
            .publish_state
            .lock()
            .expect("document hub publish_state lock");
        self.active_doc_id.store(doc_id, Ordering::Release);
        self.set_active_viewport(viewport_blocks.clone());
        let buf_id = snapshot.buffer_id();
        let should_record = state
            .last_published_version
            .get(&doc_id)
            .is_none_or(|&(prev_buf, prev_ver)| prev_buf != buf_id || snapshot.version >= prev_ver);
        if should_record {
            state
                .last_published_version
                .insert(doc_id, (buf_id, snapshot.version));
        }
        self.latest_active_snapshot
            .store(Some(Arc::new((doc_id, snapshot.clone()))));
        let event = DocumentEvent {
            doc_id,
            snapshot,
            viewport_blocks,
            origin: EditOrigin::ActiveSwitch,
            is_active: true,
            content_changes: Arc::from([]),
        };
        self.broadcast(&event);
        drop(state);
    }

    /// Publishes one document change event to every registered subscriber.
    pub fn publish(&self, doc_id: u64, snapshot: DocumentSnapshot, origin: EditOrigin) {
        self.publish_with_changes(doc_id, snapshot, origin, Arc::from([]));
    }

    /// Publishes one document change event along with its ordered intra-block content changes.
    pub fn publish_with_changes(
        &self,
        doc_id: u64,
        snapshot: DocumentSnapshot,
        origin: EditOrigin,
        content_changes: Arc<[BlockContentChange]>,
    ) {
        if origin == EditOrigin::DerivedLayout {
            return;
        }
        let guard = self
            .publish_state
            .lock()
            .expect("document hub publish_state lock");
        self.publish_with_changes_locked(
            guard,
            PublishPayload {
                doc_id,
                snapshot,
                origin,
                content_changes,
            },
        );
    }

    fn publish_with_changes_locked(
        &self,
        mut state: MutexGuard<'_, PublishState>,
        payload: PublishPayload,
    ) {
        let PublishPayload {
            doc_id,
            snapshot,
            origin,
            content_changes,
        } = payload;
        if origin == EditOrigin::DerivedLayout {
            return;
        }
        let buf_id = snapshot.buffer_id();
        let is_stale_version = state
            .last_published_version
            .get(&doc_id)
            .is_some_and(|&(prev_buf, prev_ver)| prev_buf == buf_id && snapshot.version <= prev_ver);
        if !is_stale_version {
            state
                .last_published_version
                .insert(doc_id, (buf_id, snapshot.version));
        }
        let is_active = self.active_doc_id.load(Ordering::Acquire) == doc_id;
        let viewport_blocks = if is_active {
            if !is_stale_version {
                self.latest_active_snapshot
                    .store(Some(Arc::new((doc_id, snapshot.clone()))));
            }
            self.active_viewport()
        } else {
            0..snapshot.block_count().min(32)
        };
        let event = DocumentEvent {
            doc_id,
            snapshot,
            viewport_blocks,
            origin,
            is_active,
            content_changes,
        };
        self.broadcast(&event);
        drop(state);
    }

    fn refresh_layout_snapshot_locked(
        &self,
        _state: MutexGuard<'_, PublishState>,
        doc_id: u64,
        snapshot: DocumentSnapshot,
    ) {
        if self.active_doc_id.load(Ordering::Acquire) != doc_id {
            return;
        }
        let matches_active = self.latest_active_snapshot.load_full().is_some_and(|cur| {
            cur.0 == doc_id
                && cur.1.buffer_id() == snapshot.buffer_id()
                && cur.1.version == snapshot.version
        });
        if matches_active {
            self.latest_active_snapshot
                .store(Some(Arc::new((doc_id, snapshot))));
        }
    }

    fn broadcast(&self, event: &DocumentEvent) {
        let subs = self.subscribers.load();
        for subscriber in subs.iter() {
            subscriber.on_document_event(event);
        }
    }
}

struct DrainBudget {
    max_count: usize,
    max_discard: usize,
    discarded: usize,
}

fn drain_queue_filtered(
    rx: &Receiver<TreeWriteback>,
    budget: &mut DrainBudget,
    out: &mut Vec<TreeWriteback>,
    keep: &mut impl FnMut(&TreeWriteback) -> bool,
) {
    while out.len() < budget.max_count {
        let Ok(wb) = rx.try_recv() else {
            break;
        };
        if keep(&wb) {
            out.push(wb);
        } else {
            budget.discarded += 1;
            if budget.discarded >= budget.max_discard {
                break;
            }
        }
    }
}

/// Weak read-only snapshot handle to a `DocumentBuffer` without retaining `Arc<DocumentIndexHub>`,
/// preventing reference cycles when `DocIndexSubscriber` or background workers hold live handles.
#[derive(Clone)]
pub struct DocumentSnapshotHandle {
    inner: Weak<Mutex<DocumentBuffer>>,
}

impl DocumentSnapshotHandle {
    /// Captures an O(1) `DocumentSnapshot`, or returns `None` once the owning document drops.
    pub fn snapshot(&self) -> Option<DocumentSnapshot> {
        let arc = self.inner.upgrade()?;
        let guard = arc.lock().ok()?;
        Some(guard.snapshot())
    }
}

/// Single-owner document handle keeping `Mutex<DocumentBuffer>` private so every content
/// mutation automatically snapshots and broadcasts a `DocumentEvent` after dropping the lock.
#[derive(Clone)]
pub struct SharedDocument {
    doc_id: u64,
    inner: Arc<Mutex<DocumentBuffer>>,
    hub: Arc<DocumentIndexHub>,
}

impl SharedDocument {
    /// Creates a new `SharedDocument` bound to `doc_id` and `hub`.
    pub fn new(doc_id: u64, buffer: DocumentBuffer, hub: Arc<DocumentIndexHub>) -> Self {
        Self {
            doc_id,
            inner: Arc::new(Mutex::new(buffer)),
            hub,
        }
    }

    /// Returns the document identifier bound to this handle.
    #[inline]
    pub const fn doc_id(&self) -> u64 {
        self.doc_id
    }

    /// Returns the central `DocumentIndexHub` bound to this handle.
    #[inline]
    pub fn hub(&self) -> &Arc<DocumentIndexHub> {
        &self.hub
    }

    /// Acquires read-only access to the underlying `DocumentBuffer`.
    pub fn read<R>(&self, f: impl FnOnce(&DocumentBuffer) -> R) -> R {
        let guard = self.inner.lock().expect("shared document lock");
        f(&guard)
    }

    /// Attempts non-blocking read-only access to the underlying `DocumentBuffer`.
    pub fn try_read<R>(&self, f: impl FnOnce(&DocumentBuffer) -> R) -> Option<R> {
        self.inner.try_lock().ok().map(|guard| f(&guard))
    }

    /// Takes an O(1) immutable `DocumentSnapshot` (`Arc::clone` of root and delta history).
    pub fn snapshot(&self) -> DocumentSnapshot {
        self.read(DocumentBuffer::snapshot)
    }

    /// Returns a cycle-free weak handle capable of taking O(1) `DocumentSnapshot`s without
    /// retaining `Arc<DocumentIndexHub>`.
    pub fn snapshot_handle(&self) -> DocumentSnapshotHandle {
        DocumentSnapshotHandle {
            inner: Arc::downgrade(&self.inner),
        }
    }

    /// Executes a mutation on the underlying `DocumentBuffer`, acquires `publish_state` in
    /// lock order `inner -> publish_state` before dropping `inner`, and broadcasts ONE
    /// `DocumentEvent` if `version` increased.
    pub fn edit<R>(&self, origin: EditOrigin, f: impl FnOnce(&mut DocumentBuffer) -> R) -> R {
        let mut doc = self.inner.lock().expect("shared document lock");
        let before = doc.version();
        let result = f(&mut doc);
        let changes = doc.take_pending_content_changes();
        let maybe_event = (doc.version() != before && origin != EditOrigin::DerivedLayout)
            .then(|| (doc.snapshot(), Arc::<[BlockContentChange]>::from(changes)));
        if let Some((snap, changes)) = maybe_event {
            let publish_guard = self
                .hub
                .publish_state
                .lock()
                .expect("document hub publish_state lock");
            drop(doc);
            self.hub.publish_with_changes_locked(
                publish_guard,
                PublishPayload {
                    doc_id: self.doc_id,
                    snapshot: snap,
                    origin,
                    content_changes: changes,
                },
            );
        }
        result
    }

    /// Applies a worker-produced `TreeWriteback` (via O(1) root swap when untouched or automatic
    /// patch rebase otherwise) and broadcasts only when `outcome.origin == DerivedBibliography`.
    pub fn apply_writeback(&self, wb: TreeWriteback) -> WritebackOutcome {
        self.apply_writeback_observed(wb, |_| (), |_, ()| {})
    }

    /// Applies a `TreeWriteback` while letting the caller observe pre- and post-commit buffer
    /// state (such as scroll-anchor Y offsets) inside the same mutex acquisition.
    pub fn apply_writeback_observed<A>(
        &self,
        wb: TreeWriteback,
        before: impl FnOnce(&DocumentBuffer) -> A,
        after: impl FnOnce(&DocumentBuffer, A),
    ) -> WritebackOutcome {
        let mut doc = self.inner.lock().expect("shared document lock");
        let token = before(&doc);
        let outcome = doc.apply_tree_writeback(wb);
        if outcome.changed {
            after(&doc, token);
        }
        let changes = doc.take_pending_content_changes();
        if outcome.changed
            && matches!(
                outcome.origin,
                EditOrigin::DerivedBibliography
                    | EditOrigin::DerivedTransclusion
                    | EditOrigin::ExternalDiskReload
            )
        {
            let snap = doc.snapshot();
            let publish_guard = self
                .hub
                .publish_state
                .lock()
                .expect("document hub publish_state lock");
            drop(doc);
            self.hub.publish_with_changes_locked(
                publish_guard,
                PublishPayload {
                    doc_id: self.doc_id,
                    snapshot: snap,
                    origin: outcome.origin,
                    content_changes: Arc::<[BlockContentChange]>::from(changes),
                },
            );
        } else if outcome.changed && outcome.origin == EditOrigin::DerivedLayout {
            let snap = doc.snapshot();
            let publish_guard = self
                .hub
                .publish_state
                .lock()
                .expect("document hub publish_state lock");
            drop(doc);
            self.hub
                .refresh_layout_snapshot_locked(publish_guard, self.doc_id, snap);
        }
        outcome
    }
}
