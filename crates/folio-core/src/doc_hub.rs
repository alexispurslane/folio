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

use crate::document::{BlockContentChange, ComposedBlockDelta, DocumentBuffer, DocumentSnapshot};
use crate::markdown::BibliographyEntrySpec;
use crate::sum_tree::{BlockSumTree, MeasuredHeightEntry, TreeRootPin};
use arc_swap::ArcSwapOption;
use crossbeam_channel::{Receiver, SendError, Sender, unbounded};
use std::ops::Range;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};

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

/// Cloneable writeback channel handle that enqueues a `TreeWriteback` and immediately invokes
/// the registered `DocumentIndexHub` writeback callback (if any).
#[derive(Clone)]
pub struct WritebackSender {
    tx: Sender<TreeWriteback>,
    on_writeback: Arc<RwLock<Option<WritebackCallback>>>,
}

impl WritebackSender {
    /// Sends `wb` on the underlying channel and immediately fires the registered callback on success.
    pub fn send(&self, wb: TreeWriteback) -> Result<(), Box<SendError<TreeWriteback>>> {
        self.tx.send(wb).map_err(Box::new)?;
        let cb = self.on_writeback.read().ok().and_then(|g| g.clone());
        if let Some(cb) = cb {
            cb();
        }
        Ok(())
    }
}

/// Central document broadcast bus coordinating all registered block-level indexing workers
/// and collecting persistent `TreeWriteback` payloads from workers that refine `BlockSumTree`.
pub struct DocumentIndexHub {
    subscribers: RwLock<Vec<Arc<dyn DocIndexSubscriber>>>,
    writeback_tx: Sender<TreeWriteback>,
    writeback_rx: Receiver<TreeWriteback>,
    on_writeback: Arc<RwLock<Option<WritebackCallback>>>,
    active_doc_id: AtomicU64,
    active_viewport_start: AtomicUsize,
    active_viewport_end: AtomicUsize,
    latest_active_snapshot: ArcSwapOption<(u64, DocumentSnapshot)>,
}

impl DocumentIndexHub {
    /// Creates a new empty `DocumentIndexHub` with an unbounded non-blocking writeback channel.
    pub fn new() -> Arc<Self> {
        let (writeback_tx, writeback_rx) = unbounded();
        Arc::new(Self {
            subscribers: RwLock::new(Vec::new()),
            writeback_tx,
            writeback_rx,
            on_writeback: Arc::new(RwLock::new(None)),
            active_doc_id: AtomicU64::new(0),
            active_viewport_start: AtomicUsize::new(0),
            active_viewport_end: AtomicUsize::new(32),
            latest_active_snapshot: ArcSwapOption::empty(),
        })
    }

    /// Registers a background indexing subscriber to receive all future `DocumentEvent`s.
    pub fn register(&self, subscriber: Arc<dyn DocIndexSubscriber>) {
        if let Ok(mut guard) = self.subscribers.write() {
            guard.push(subscriber);
        }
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
            tx: self.writeback_tx.clone(),
            on_writeback: Arc::clone(&self.on_writeback),
        }
    }

    /// Returns `true` when at least one `TreeWriteback` is queued for commit.
    pub fn has_pending_writebacks(&self) -> bool {
        !self.writeback_rx.is_empty()
    }

    /// Non-blocking drain of up to `max_count` queued `TreeWriteback`s.
    pub fn drain_writebacks(&self, max_count: usize) -> Vec<TreeWriteback> {
        let mut out = Vec::with_capacity(max_count.min(64));
        while out.len() < max_count {
            let Ok(wb) = self.writeback_rx.try_recv() else {
                break;
            };
            out.push(wb);
        }
        out
    }

    /// Updates the wait-free active viewport block range attached to subsequent broadcasts.
    pub fn set_active_viewport(&self, range: Range<usize>) {
        self.active_viewport_start
            .store(range.start, Ordering::Relaxed);
        self.active_viewport_end.store(range.end, Ordering::Relaxed);
    }

    /// Reads the latest wait-free active viewport block range.
    pub fn active_viewport(&self) -> Range<usize> {
        let start = self.active_viewport_start.load(Ordering::Relaxed);
        let end = self.active_viewport_end.load(Ordering::Relaxed);
        start..end.max(start)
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
        self.active_doc_id.store(doc_id, Ordering::Release);
        self.set_active_viewport(viewport_blocks.clone());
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
        let is_active = self.active_doc_id.load(Ordering::Acquire) == doc_id;
        let viewport_blocks = if is_active {
            self.latest_active_snapshot
                .store(Some(Arc::new((doc_id, snapshot.clone()))));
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
    }

    fn broadcast(&self, event: &DocumentEvent) {
        let Ok(guard) = self.subscribers.read() else {
            return;
        };
        for subscriber in guard.iter() {
            subscriber.on_document_event(event);
        }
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

    /// Executes a mutation on the underlying `DocumentBuffer`, releases the mutex, and
    /// automatically broadcasts ONE `DocumentEvent` if `version` increased.
    pub fn edit<R>(&self, origin: EditOrigin, f: impl FnOnce(&mut DocumentBuffer) -> R) -> R {
        let (result, maybe_event) = {
            let mut doc = self.inner.lock().expect("shared document lock");
            let before = doc.version();
            let result = f(&mut doc);
            let changes = doc.take_pending_content_changes();
            let snap = (doc.version() != before && origin != EditOrigin::DerivedLayout)
                .then(|| (doc.snapshot(), Arc::<[BlockContentChange]>::from(changes)));
            (result, snap)
        };
        if let Some((snap, changes)) = maybe_event {
            self.hub
                .publish_with_changes(self.doc_id, snap, origin, changes);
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
        let (outcome, maybe_event) = {
            let mut doc = self.inner.lock().expect("shared document lock");
            let token = before(&doc);
            let outcome = doc.apply_tree_writeback(wb);
            if outcome.changed {
                after(&doc, token);
            }
            let changes = doc.take_pending_content_changes();
            let snap = (outcome.changed && outcome.origin == EditOrigin::DerivedBibliography)
                .then(|| (doc.snapshot(), Arc::<[BlockContentChange]>::from(changes)));
            (outcome, snap)
        };
        if let Some((snap, changes)) = maybe_event {
            self.hub.publish_with_changes(
                self.doc_id,
                snap,
                EditOrigin::DerivedBibliography,
                changes,
            );
        }
        outcome
    }
}
