//! Background `CitationWorker` (`DocIndexSubscriber`) and lock-free sparse `SharedCitationCache`.
//!
//! - Subscribes to `DocumentIndexHub` broadcasts with zero manual UI refresh calls.
//! - Uses `DocumentSnapshot::composed_delta_since` for `<= 256` dirty blocks (`O(k + log C)`),
//!   falling back to parallel `BlockEvalPool::global()` extraction on cold loads or bulk edits.
//! - Stores only cited blocks inside `BlockEvalCache` so uncited documents spend zero hash-table
//!   memory and `block_has_citations` finishes with a single lock-free `ArcSwap` check.
//! - Runs Hayagriva CSL off-thread only when citation items, style, placement, or library
//!   metadata actually changed, then emits a persistent off-thread `TreeWriteback` for the
//!   managed bibliography section.

use crate::csl::{FormattedDocumentCitations, format_document_citations};
use crate::model::{BibliographyPlacement, BookmarkCitation, CitationStyle};
use crate::search::CitationSearchIndex;
use arc_swap::ArcSwap;
use crossbeam_channel::{Receiver, Sender, unbounded};
use folio_core::{
    BlockEvalCache, CitationOccurrence, ComposedBlockDelta, DocIndexSubscriber, DocPos,
    DocumentEvent, DocumentSnapshot, EditOrigin, SharedDocument, WritebackSender,
    bibliography_matches_snapshot, build_bibliography_writeback, extract_block_citations,
    extract_snapshot_citations,
};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::thread::{self, JoinHandle};

/// Upper bound on composed dirty blocks handled via block-local incremental splice before
/// falling back to a full parallel `BlockEvalPool` scan.
const INCREMENTAL_PATCH_MAX_BLOCKS: usize = 256;

/// Minimum capacity floor for the sparse cited-block `BlockEvalCache`.
const MIN_CITED_BLOCK_CACHE_CAPACITY: usize = 4_096;

/// Per-document citation formatting settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CitationDocConfig {
    pub style: CitationStyle,
    pub placement: BibliographyPlacement,
}

impl Default for CitationDocConfig {
    fn default() -> Self {
        Self {
            style: CitationStyle::Mla,
            placement: BibliographyPlacement::Bibliography,
        }
    }
}

/// Complete wait-free citation output published for one open document.
#[derive(Debug, Clone, Default)]
pub struct CitationDocOutput {
    pub buffer_id: u64,
    pub doc_version: u64,
    pub occurrences: Vec<CitationOccurrence>,
    pub formatted: FormattedDocumentCitations,
    pub inline_labels: Arc<HashMap<String, String>>,
    pub cited_authors: Arc<HashSet<String>>,
}

/// Callback notified when a document's set of cited author tokens changes.
pub type CitedAuthorsCallback = Arc<dyn Fn(u64, Arc<HashSet<String>>) + Send + Sync>;

/// Callback notified when a document's inline citation display labels change.
pub type LabelsChangedCallback = Arc<dyn Fn(u64, u64) + Send + Sync>;

/// Callback notified when a document's cited key list changes for usage persistence.
pub type UsagesChangedCallback = Arc<dyn Fn(u64, Vec<String>) + Send + Sync>;

/// Optional downstream notifications fired off-thread when a document's formatted citations change.
#[derive(Default, Clone)]
pub struct CitationWorkerHooks {
    /// Fired when a document's set of cited author surname tokens changes (wakes `SpellWorker`).
    pub on_cited_authors: Option<CitedAuthorsCallback>,
    /// Fired when a document's inline display labels change (wakes `HeightConvergenceWorker`).
    pub on_labels_changed: Option<LabelsChangedCallback>,
    /// Fired when a document's cited key list changes (updates SQLite document usage counts).
    pub on_usages_changed: Option<UsagesChangedCallback>,
}

/// Lock-free sparse citation cache read wait-freely by rendering, layout shaping, and sidebars.
pub struct SharedCitationCache {
    has_any_citations: AtomicBool,
    cited_blocks: Arc<BlockEvalCache<u64, Arc<[CitationOccurrence]>>>,
    docs: ArcSwap<HashMap<u64, Arc<CitationDocOutput>>>,
    empty_output: Arc<CitationDocOutput>,
    empty_labels: Arc<HashMap<String, String>>,
    labels_epoch: Arc<AtomicU64>,
    revision: AtomicU64,
    full_scan_count: AtomicU64,
    incremental_patch_count: AtomicU64,
}

impl Default for SharedCitationCache {
    fn default() -> Self {
        Self::new()
    }
}

impl SharedCitationCache {
    pub fn new() -> Self {
        let cited_blocks = Arc::new(BlockEvalCache::new(MIN_CITED_BLOCK_CACHE_CAPACITY));
        cited_blocks.prepare_epoch(0u64, MIN_CITED_BLOCK_CACHE_CAPACITY);
        Self {
            has_any_citations: AtomicBool::new(false),
            cited_blocks,
            docs: ArcSwap::from_pointee(HashMap::new()),
            empty_output: Arc::new(CitationDocOutput::default()),
            empty_labels: Arc::new(HashMap::new()),
            labels_epoch: Arc::new(AtomicU64::new(1)),
            revision: AtomicU64::new(0),
            full_scan_count: AtomicU64::new(0),
            incremental_patch_count: AtomicU64::new(0),
        }
    }

    /// Wait-free read of the latest published `CitationDocOutput` for `doc_id`.
    pub fn doc_output(&self, doc_id: u64) -> Arc<CitationDocOutput> {
        self.docs
            .load()
            .get(&doc_id)
            .cloned()
            .unwrap_or_else(|| Arc::clone(&self.empty_output))
    }

    /// Wait-free read of inline display citation labels for `doc_id`.
    pub fn inline_labels_for_doc(&self, doc_id: u64) -> Arc<HashMap<String, String>> {
        self.docs
            .load()
            .get(&doc_id)
            .map(|o| Arc::clone(&o.inline_labels))
            .unwrap_or_else(|| Arc::clone(&self.empty_labels))
    }

    /// Wait-free check for whether `block_gen` in `(doc_id, doc_version)` contains any citations.
    ///
    /// - When `CitationWorker` has indexed `doc_version` and found zero citations, returns `false`
    ///   without probing `BlockEvalCache` or scanning block text.
    /// - When `CitationWorker` has indexed `doc_version` and found citations, performs one O(1)
    ///   wait-free probe in the sparse cited-block cache.
    /// - While a newly loaded file or active keystroke is still in flight, invokes
    ///   `fallback_contains_start` (`block.data.contains_citation_start()`) so uncited blocks
    ///   keep hitting `SharedBlockCache` at `labels_epoch = 0`.
    pub fn block_has_citations(
        &self,
        block_gen: u64,
        doc_id: u64,
        doc_version: u64,
        fallback_contains_start: impl FnOnce() -> bool,
    ) -> bool {
        let docs = self.docs.load();
        let Some(out) = docs.get(&doc_id) else {
            return fallback_contains_start();
        };
        if out.doc_version != doc_version {
            return fallback_contains_start();
        }
        if out.occurrences.is_empty() || !self.has_any_citations.load(Ordering::Acquire) {
            return false;
        }
        self.cited_blocks.get(&0u64, block_gen).is_some()
    }

    /// Wait-free check for whether `block_gen` is known to contain citations across any open doc,
    /// falling back to `fallback_contains_start` if no cached entry exists yet.
    pub fn block_has_citations_any(
        &self,
        block_gen: u64,
        fallback_contains_start: impl FnOnce() -> bool,
    ) -> bool {
        if !self.has_any_citations.load(Ordering::Acquire) {
            return fallback_contains_start();
        }
        self.cited_blocks
            .get(&0u64, block_gen)
            .map_or_else(fallback_contains_start, |_| true)
    }

    /// Monotonic epoch bumped only when inline citation display labels actually change.
    pub fn labels_epoch(&self) -> u64 {
        self.labels_epoch.load(Ordering::Acquire)
    }

    /// Shared atomic reference to `labels_epoch` for lock-free render-service wiring.
    pub fn labels_epoch_atomic(&self) -> &Arc<AtomicU64> {
        &self.labels_epoch
    }

    /// Monotonic revision counter bumped whenever any document's published citation output changes.
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    /// Number of full-document parallel scans performed by `CitationWorker`.
    pub fn full_scan_count(&self) -> u64 {
        self.full_scan_count.load(Ordering::Acquire)
    }

    /// Number of block-local incremental patches performed by `CitationWorker`.
    pub fn incremental_patch_count(&self) -> u64 {
        self.incremental_patch_count.load(Ordering::Acquire)
    }

    fn record_cited_block(&self, block_gen: u64, occs: Vec<CitationOccurrence>) {
        if occs.is_empty() {
            return;
        }
        self.cited_blocks.insert(&0u64, block_gen, Arc::from(occs));
        self.has_any_citations.store(true, Ordering::Release);
    }

    fn publish_doc(&self, doc_id: u64, output: Arc<CitationDocOutput>, labels_changed: bool) {
        let mut next = (**self.docs.load()).clone();
        next.insert(doc_id, output);
        let any_cited = next.values().any(|o| !o.occurrences.is_empty());
        self.has_any_citations.store(any_cited, Ordering::Release);
        self.docs.store(Arc::new(next));
        if labels_changed {
            self.labels_epoch.fetch_add(1, Ordering::AcqRel);
        }
        self.revision.fetch_add(1, Ordering::Release);
    }

    fn remove_doc(&self, doc_id: u64) {
        let mut next = (**self.docs.load()).clone();
        if next.remove(&doc_id).is_some() {
            let any_cited = next.values().any(|o| !o.occurrences.is_empty());
            self.has_any_citations.store(any_cited, Ordering::Release);
            self.docs.store(Arc::new(next));
            self.revision.fetch_add(1, Ordering::Release);
        }
    }
}

enum CitationCmd {
    DocEvent(DocumentEvent),
    SetDocConfig {
        doc_id: u64,
        config: CitationDocConfig,
    },
    SetDefaultConfig(CitationDocConfig),
    LibraryUpdated,
    CloseDoc(u64),
}

/// Callback notified with `(doc_id, labels_changed)` immediately after `SharedCitationCache::publish_doc`.
type CitationPublishedCallback = Arc<dyn Fn(u64, bool) + Send + Sync>;

/// Dedicated background citation indexing and Hayagriva CSL formatting worker subscribed to
/// `DocumentIndexHub`.
pub struct CitationWorker {
    cmd_tx: Sender<(u64, CitationCmd)>,
    cache: Arc<SharedCitationCache>,
    search_index: Arc<ArcSwap<CitationSearchIndex>>,
    submitted_seq: Arc<AtomicU64>,
    completed_seq: Arc<AtomicU64>,
    on_published: Arc<RwLock<Option<CitationPublishedCallback>>>,
    _handle: Option<JoinHandle<()>>,
}

impl CitationWorker {
    /// Spawns the background citation worker thread connected to `cache`, `search_index`,
    /// `writeback_tx`, and optional downstream `hooks`.
    pub fn spawn(
        cache: Arc<SharedCitationCache>,
        search_index: Arc<ArcSwap<CitationSearchIndex>>,
        writeback_tx: WritebackSender,
        default_config: CitationDocConfig,
        hooks: CitationWorkerHooks,
    ) -> Self {
        let (cmd_tx, cmd_rx) = unbounded::<(u64, CitationCmd)>();
        let submitted_seq = Arc::new(AtomicU64::new(0));
        let completed_seq = Arc::new(AtomicU64::new(0));
        let on_published: Arc<RwLock<Option<CitationPublishedCallback>>> =
            Arc::new(RwLock::new(None));
        let completed_bg = Arc::clone(&completed_seq);
        let cache_bg = Arc::clone(&cache);
        let index_bg = Arc::clone(&search_index);
        let on_published_bg = Arc::clone(&on_published);

        let handle = thread::Builder::new()
            .name("folio-citations".into())
            .spawn(move || {
                let mut state = CitationWorkerLoop {
                    cache: cache_bg,
                    search_index: index_bg,
                    writeback_tx,
                    hooks,
                    on_published: on_published_bg,
                    default_config,
                    docs: HashMap::new(),
                    last_notified_active_doc: None,
                    completed_seq: completed_bg,
                };
                state.run(&cmd_rx);
            })
            .expect("failed to spawn folio-citations worker");

        Self {
            cmd_tx,
            cache,
            search_index,
            submitted_seq,
            completed_seq,
            on_published,
            _handle: Some(handle),
        }
    }

    /// Registers a push callback fired with `(doc_id, labels_changed)` immediately after publish.
    pub fn set_on_published(&self, cb: Arc<dyn Fn(u64, bool) + Send + Sync>) {
        if let Ok(mut guard) = self.on_published.write() {
            *guard = Some(cb);
        }
    }

    /// Returns the lock-free `SharedCitationCache` updated by this worker.
    pub fn cache(&self) -> &Arc<SharedCitationCache> {
        &self.cache
    }

    /// Returns `true` while any queued event or reformat request has not finished processing.
    pub fn has_pending_work(&self) -> bool {
        self.completed_seq.load(Ordering::Acquire) < self.submitted_seq.load(Ordering::Acquire)
    }

    /// Updates citation style and bibliography placement for `doc_id` and reformats using its
    /// already-held latest `DocumentSnapshot`.
    pub fn set_doc_config(&self, doc_id: u64, config: CitationDocConfig) {
        self.send_cmd(CitationCmd::SetDocConfig { doc_id, config });
    }

    /// Updates the default config applied to newly seen documents without custom overrides.
    pub fn set_default_config(&self, config: CitationDocConfig) {
        self.send_cmd(CitationCmd::SetDefaultConfig(config));
    }

    /// Notifies the worker that citation metadata or bookmarks in `search_index` changed so all
    /// open documents reformat automatically against their held snapshots.
    pub fn notify_library_updated(&self) {
        self.send_cmd(CitationCmd::LibraryUpdated);
    }

    /// Drops cached state for a closed document.
    pub fn close_doc(&self, doc_id: u64) {
        self.send_cmd(CitationCmd::CloseDoc(doc_id));
    }

    /// Synchronous citation extraction, Hayagriva formatting, and bibliography reconciliation
    /// used strictly right before explicit Save or Export writes so disk output is never stale.
    pub fn flush_sync(
        &self,
        doc_id: u64,
        doc: &SharedDocument,
        config: CitationDocConfig,
    ) -> Arc<CitationDocOutput> {
        let snap = doc.snapshot();
        let occs = extract_snapshot_citations(&snap);
        for block_occs in group_by_block(&occs) {
            let block_gen = snap.block(block_occs[0].block_idx).generation;
            self.cache.record_cited_block(block_gen, block_occs);
        }
        let lib = self.search_index.load();
        let library_map = lib.collect_by_keys(
            occs.iter()
                .flat_map(|o| o.items.iter().map(|i| i.key.as_str())),
        );
        let formatted =
            format_document_citations(&occs, &library_map, config.style, config.placement);
        let specs = formatted.bibliography_specs();
        if let Some(wb) =
            build_bibliography_writeback(doc_id, &snap, &formatted.heading_title, &specs)
        {
            let _ = doc.apply_writeback(wb);
        }
        let post_snap = doc.snapshot();
        let inline_labels = Arc::new(build_inline_labels_map(&occs, &formatted.inline_labels));
        let cited_authors = Arc::new(collect_author_tokens(&library_map));
        let prev = self.cache.doc_output(doc_id);
        let labels_changed = *prev.inline_labels != *inline_labels;
        let output = Arc::new(CitationDocOutput {
            buffer_id: post_snap.buffer_id(),
            doc_version: post_snap.version,
            occurrences: occs,
            formatted,
            inline_labels,
            cited_authors,
        });
        self.cache
            .publish_doc(doc_id, Arc::clone(&output), labels_changed);
        output
    }

    fn send_cmd(&self, cmd: CitationCmd) {
        let seq = self.submitted_seq.fetch_add(1, Ordering::AcqRel) + 1;
        let _ = self.cmd_tx.send((seq, cmd));
    }
}

impl DocIndexSubscriber for CitationWorker {
    fn on_document_event(&self, event: &DocumentEvent) {
        self.send_cmd(CitationCmd::DocEvent(event.clone()));
    }
}

struct TrackedCitationDoc {
    buffer_id: u64,
    doc_version: u64,
    snapshot: DocumentSnapshot,
    config: CitationDocConfig,
    occurrences: Vec<CitationOccurrence>,
    formatted: FormattedDocumentCitations,
    inline_labels: Arc<HashMap<String, String>>,
    cited_authors: Arc<HashSet<String>>,
}

struct CitationWorkerLoop {
    cache: Arc<SharedCitationCache>,
    search_index: Arc<ArcSwap<CitationSearchIndex>>,
    writeback_tx: WritebackSender,
    hooks: CitationWorkerHooks,
    on_published: Arc<RwLock<Option<CitationPublishedCallback>>>,
    default_config: CitationDocConfig,
    docs: HashMap<u64, TrackedCitationDoc>,
    /// Last active document pushed through `on_cited_authors`, so switching tabs or resuming an
    /// inactive document whose citations changed always syncs `SpellWorker` from one single writer.
    last_notified_active_doc: Option<u64>,
    completed_seq: Arc<AtomicU64>,
}

impl CitationWorkerLoop {
    fn run(&mut self, cmd_rx: &Receiver<(u64, CitationCmd)>) {
        while let Ok((seq, cmd)) = cmd_rx.recv() {
            let (max_seq, batch) = coalesce_cmds(cmd_rx, seq, cmd);
            for item in batch {
                self.handle_cmd(item);
            }
            self.completed_seq.store(max_seq, Ordering::Release);
        }
    }

    fn handle_cmd(&mut self, cmd: CitationCmd) {
        match cmd {
            CitationCmd::DocEvent(event) => self.process_doc_event(event),
            CitationCmd::SetDocConfig { doc_id, config } => {
                if let Some(tracked) = self.docs.get_mut(&doc_id) {
                    if tracked.config != config {
                        tracked.config = config;
                        let snap = tracked.snapshot.clone();
                        self.reformat_tracked(doc_id, &snap, true, false);
                    }
                } else {
                    self.docs.insert(
                        doc_id,
                        TrackedCitationDoc {
                            buffer_id: 0,
                            doc_version: 0,
                            snapshot: folio_core::DocumentBuffer::from_markdown("").snapshot(),
                            config,
                            occurrences: Vec::new(),
                            formatted: FormattedDocumentCitations::default(),
                            inline_labels: Arc::new(HashMap::new()),
                            cited_authors: Arc::new(HashSet::new()),
                        },
                    );
                }
            }
            CitationCmd::SetDefaultConfig(cfg) => {
                self.default_config = cfg;
            }
            CitationCmd::LibraryUpdated => {
                let ids: Vec<(u64, DocumentSnapshot)> = self
                    .docs
                    .iter()
                    .filter(|(_, d)| d.buffer_id != 0)
                    .map(|(&id, d)| (id, d.snapshot.clone()))
                    .collect();
                for (doc_id, snap) in ids {
                    self.reformat_tracked(doc_id, &snap, true, false);
                }
            }
            CitationCmd::CloseDoc(doc_id) => {
                self.docs.remove(&doc_id);
                self.cache.remove_doc(doc_id);
                if self.last_notified_active_doc == Some(doc_id) {
                    self.last_notified_active_doc = None;
                }
            }
        }
    }

    fn should_emit_active_authors(&self, event: &DocumentEvent) -> bool {
        event.is_active
            && (event.origin == EditOrigin::ActiveSwitch
                || self.last_notified_active_doc != Some(event.doc_id))
    }

    fn emit_cited_authors(
        &mut self,
        doc_id: u64,
        authors: Arc<HashSet<String>>,
        mark_active: bool,
    ) {
        if let Some(ref cb) = self.hooks.on_cited_authors {
            cb(doc_id, authors);
        }
        if mark_active {
            self.last_notified_active_doc = Some(doc_id);
        }
    }

    fn process_doc_event(&mut self, event: DocumentEvent) {
        let doc_id = event.doc_id;
        let emit_active_authors = self.should_emit_active_authors(&event);
        let snap = event.snapshot;
        let default_cfg = self.default_config;

        let (new_occs, prev_had_state) = match self.docs.get(&doc_id) {
            Some(prev) if prev.buffer_id == snap.buffer_id() => {
                if prev.doc_version == snap.version {
                    if emit_active_authors {
                        let authors = Arc::clone(&prev.cited_authors);
                        self.emit_cited_authors(doc_id, authors, true);
                    }
                    return;
                }
                match snap.composed_delta_since(prev.doc_version) {
                    Some(None) => (prev.occurrences.clone(), true),
                    Some(Some(delta)) if delta.new_len <= INCREMENTAL_PATCH_MAX_BLOCKS => {
                        let patched = patch_occurrences_incrementally(
                            &prev.occurrences,
                            &snap,
                            delta,
                            &self.cache,
                        );
                        self.cache
                            .incremental_patch_count
                            .fetch_add(1, Ordering::Relaxed);
                        (patched, true)
                    }
                    _ => {
                        let scanned = self.full_scan_snapshot(&snap);
                        (scanned, true)
                    }
                }
            }
            _ => {
                let scanned = self.full_scan_snapshot(&snap);
                (scanned, false)
            }
        };

        let items_same = prev_had_state
            && self
                .docs
                .get(&doc_id)
                .is_some_and(|prev| citation_items_equal(&new_occs, &prev.occurrences));
        let bib_matches = self.docs.get(&doc_id).is_some_and(|prev| {
            let specs = prev.formatted.bibliography_specs();
            bibliography_matches_snapshot(&snap, &prev.formatted.heading_title, &specs)
        });

        if prev_had_state && items_same && bib_matches {
            let mut authors_to_emit = None;
            if let Some(tracked) = self.docs.get_mut(&doc_id) {
                let occurrences_changed = tracked.occurrences != new_occs;
                tracked.doc_version = snap.version;
                tracked.snapshot = snap;
                tracked.occurrences = new_occs;
                let out = Arc::new(CitationDocOutput {
                    buffer_id: tracked.buffer_id,
                    doc_version: tracked.doc_version,
                    occurrences: tracked.occurrences.clone(),
                    formatted: tracked.formatted.clone(),
                    inline_labels: Arc::clone(&tracked.inline_labels),
                    cited_authors: Arc::clone(&tracked.cited_authors),
                });
                self.cache.publish_doc(doc_id, out, false);
                if occurrences_changed {
                    notify_citation_published(&self.on_published, doc_id, false);
                }
                if emit_active_authors {
                    authors_to_emit = Some(Arc::clone(&tracked.cited_authors));
                }
            }
            if let Some(authors) = authors_to_emit {
                self.emit_cited_authors(doc_id, authors, true);
            }
            return;
        }

        let cfg = self
            .docs
            .get(&doc_id)
            .map_or(default_cfg, |prev| prev.config);
        self.docs.insert(
            doc_id,
            TrackedCitationDoc {
                buffer_id: snap.buffer_id(),
                doc_version: snap.version,
                snapshot: snap.clone(),
                config: cfg,
                occurrences: new_occs,
                formatted: FormattedDocumentCitations::default(),
                inline_labels: self
                    .docs
                    .get(&doc_id)
                    .map(|p| Arc::clone(&p.inline_labels))
                    .unwrap_or_else(|| Arc::new(HashMap::new())),
                cited_authors: self
                    .docs
                    .get(&doc_id)
                    .map(|p| Arc::clone(&p.cited_authors))
                    .unwrap_or_else(|| Arc::new(HashSet::new())),
            },
        );
        self.reformat_tracked(doc_id, &snap, false, emit_active_authors);
    }

    fn full_scan_snapshot(&self, snap: &DocumentSnapshot) -> Vec<CitationOccurrence> {
        self.cache.full_scan_count.fetch_add(1, Ordering::Relaxed);
        let occs = extract_snapshot_citations(snap);
        for block_occs in group_by_block(&occs) {
            let block_gen = snap.block(block_occs[0].block_idx).generation;
            self.cache.record_cited_block(block_gen, block_occs);
        }
        occs
    }

    fn reformat_tracked(
        &mut self,
        doc_id: u64,
        snap: &DocumentSnapshot,
        force_emit: bool,
        emit_active_authors: bool,
    ) {
        let Some(tracked) = self.docs.get_mut(&doc_id) else {
            return;
        };
        let lib = self.search_index.load();
        let library_map = lib.collect_by_keys(
            tracked
                .occurrences
                .iter()
                .flat_map(|o| o.items.iter().map(|i| i.key.as_str())),
        );
        let formatted = format_document_citations(
            &tracked.occurrences,
            &library_map,
            tracked.config.style,
            tracked.config.placement,
        );
        let inline_labels = Arc::new(build_inline_labels_map(
            &tracked.occurrences,
            &formatted.inline_labels,
        ));
        let cited_authors = Arc::new(collect_author_tokens(&library_map));

        let labels_changed = force_emit || *tracked.inline_labels != *inline_labels;
        let authors_changed = *tracked.cited_authors != *cited_authors;

        tracked.formatted = formatted.clone();
        tracked.inline_labels = Arc::clone(&inline_labels);
        tracked.cited_authors = Arc::clone(&cited_authors);

        let output = Arc::new(CitationDocOutput {
            buffer_id: tracked.buffer_id,
            doc_version: tracked.doc_version,
            occurrences: tracked.occurrences.clone(),
            formatted: formatted.clone(),
            inline_labels,
            cited_authors: Arc::clone(&cited_authors),
        });
        self.cache.publish_doc(doc_id, output, labels_changed);
        notify_citation_published(&self.on_published, doc_id, labels_changed);

        let specs = formatted.bibliography_specs();
        if let Some(wb) =
            build_bibliography_writeback(doc_id, snap, &formatted.heading_title, &specs)
        {
            let _ = self.writeback_tx.send(wb);
        }

        if let Some(ref cb) = self.hooks.on_usages_changed {
            let keys: Vec<String> = tracked
                .occurrences
                .iter()
                .flat_map(|o| o.items.iter().map(|i| i.key.clone()))
                .collect();
            cb(doc_id, keys);
        }
        if authors_changed || emit_active_authors {
            self.emit_cited_authors(doc_id, cited_authors, emit_active_authors);
        }
        if labels_changed && let Some(ref cb) = self.hooks.on_labels_changed {
            cb(doc_id, self.cache.labels_epoch());
        }
    }
}

fn notify_citation_published(
    slot: &RwLock<Option<CitationPublishedCallback>>,
    doc_id: u64,
    labels_changed: bool,
) {
    let cb = slot.read().ok().and_then(|g| g.clone());
    if let Some(cb) = cb {
        cb(doc_id, labels_changed);
    }
}

/// Coalesces burst events in the channel so only the newest `DocumentEvent` per `doc_id` runs,
/// while preserving config updates, library updates, and close events in order.
fn coalesce_cmds(
    rx: &Receiver<(u64, CitationCmd)>,
    first_seq: u64,
    first_cmd: CitationCmd,
) -> (u64, Vec<CitationCmd>) {
    let mut max_seq = first_seq;
    let mut raw = vec![first_cmd];
    while let Ok((seq, cmd)) = rx.try_recv() {
        max_seq = seq;
        raw.push(cmd);
    }
    let mut latest_event_pos: HashMap<u64, usize> = HashMap::new();
    for (idx, cmd) in raw.iter().enumerate() {
        if let CitationCmd::DocEvent(ev) = cmd {
            latest_event_pos.insert(ev.doc_id, idx);
        }
    }
    let filtered: Vec<CitationCmd> = raw
        .into_iter()
        .enumerate()
        .filter(|(idx, cmd)| match cmd {
            CitationCmd::DocEvent(ev) => latest_event_pos.get(&ev.doc_id) == Some(idx),
            _ => true,
        })
        .collect::<Vec<_>>()
        .into_iter()
        .map(|(_, cmd)| cmd)
        .collect();
    (max_seq, filtered)
}

fn patch_occurrences_incrementally(
    prev: &[CitationOccurrence],
    snap: &DocumentSnapshot,
    delta: ComposedBlockDelta,
    cache: &SharedCitationCache,
) -> Vec<CitationOccurrence> {
    let mut dirty_occs = Vec::new();
    let new_end = delta.new_end().min(snap.block_count());
    for (rel, block) in snap.iter_blocks(delta.start_block..new_end).enumerate() {
        if !block.data.supports_inline_markdown() || !block.data.contains_citation_start() {
            continue;
        }
        let block_idx = delta.start_block + rel;
        let mut block_occs = extract_block_citations(&block.data);
        for occ in &mut block_occs {
            occ.block_idx = block_idx;
            occ.pos_range = DocPos::new(block_idx, occ.byte_range.start)
                ..DocPos::new(block_idx, occ.byte_range.end);
        }
        if !block_occs.is_empty() {
            cache.record_cited_block(block.generation, block_occs.clone());
            dirty_occs.extend(block_occs);
        }
    }

    let prefix_end = prev.partition_point(|o| o.block_idx < delta.start_block);
    let suffix_start = prev.partition_point(|o| o.block_idx < delta.old_end());
    let shift = delta.block_shift();

    let mut out = Vec::with_capacity(prefix_end + dirty_occs.len() + (prev.len() - suffix_start));
    out.extend_from_slice(&prev[..prefix_end]);
    out.extend(dirty_occs);
    for occ in &prev[suffix_start..] {
        let mut shifted = occ.clone();
        let next_idx = (shifted.block_idx as isize + shift).max(0) as usize;
        shifted.block_idx = next_idx;
        shifted.pos_range = DocPos::new(next_idx, shifted.byte_range.start)
            ..DocPos::new(next_idx, shifted.byte_range.end);
        out.push(shifted);
    }
    out
}

fn group_by_block(occs: &[CitationOccurrence]) -> Vec<Vec<CitationOccurrence>> {
    let mut groups: Vec<Vec<CitationOccurrence>> = Vec::new();
    for occ in occs {
        if let Some(last) = groups.last_mut()
            && last[0].block_idx == occ.block_idx
        {
            last.push(occ.clone());
        } else {
            groups.push(vec![occ.clone()]);
        }
    }
    groups
}

/// Compares citation lists by referenced items only (ignoring byte offsets and block indices)
/// so edits that merely shift offsets without changing citations skip Hayagriva CSL reformatting.
pub fn citation_items_equal(a: &[CitationOccurrence], b: &[CitationOccurrence]) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| x.items == y.items)
}

/// Builds the inline citation display lookup table keyed by both full signature (`key@loc;...`)
/// and base key signature (`key;...`).
pub fn build_inline_labels_map(
    occs: &[CitationOccurrence],
    labels: &[String],
) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for (occ, label) in occs.iter().zip(labels.iter()) {
        let full_sig: String = occ
            .items
            .iter()
            .map(|i| match &i.locator {
                Some(loc) => format!("{}@{loc}", i.key),
                None => i.key.clone(),
            })
            .collect::<Vec<_>>()
            .join(";");
        map.insert(full_sig, label.clone());
        let key_sig: String = occ
            .items
            .iter()
            .map(|i| i.key.as_str())
            .collect::<Vec<_>>()
            .join(";");
        map.entry(key_sig).or_insert_with(|| label.clone());
    }
    map
}

/// Extracts lowercase surname/name tokens from all cited sources for spellcheck suppression.
pub fn collect_author_tokens(cited_map: &HashMap<String, BookmarkCitation>) -> HashSet<String> {
    let mut authors = HashSet::new();
    for rec in cited_map.values() {
        for author in &rec.authors {
            for raw_tok in author.split(|c: char| !c.is_alphabetic() && c != '-') {
                let trimmed = raw_tok.trim_matches('-');
                if trimmed.chars().count() >= 2 {
                    authors.insert(trimmed.to_lowercase());
                }
            }
        }
    }
    authors
}
