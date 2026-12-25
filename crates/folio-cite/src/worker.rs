//! Background `CitationWorker` (`DocIndexSubscriber`) and lock-free sparse `SharedCitationCache`.
//!
//! - Subscribes to `DocumentIndexHub` broadcasts with zero manual UI refresh calls.
//! - Uses `DocumentSnapshot::composed_delta_since` for `<= 256` dirty blocks (`O(k + log C)`) and
//!   all `DerivedBibliography` echoes, falling back to parallel `BlockEvalPool::global()`
//!   extraction on cold loads or bulk edits.
//! - Stores only cited block generations inside `BlockEvalCache` so uncited documents spend zero
//!   hash-table memory, prunes stale generations periodically and on `CloseDoc`, and keeps
//!   `block_has_citations` wait-free.
//! - Runs Hayagriva CSL off-thread only when citation items, style, placement, or cited library
//!   metadata actually changed, then emits a persistent off-thread `TreeWriteback` for the
//!   managed bibliography section.

use crate::csl::{FormattedDocumentCitations, format_document_citations};
use crate::model::{BibliographyPlacement, BookmarkCitation, CitationStyle};
use crate::search::CitationSearchIndex;
use arc_swap::ArcSwap;
#[cfg(not(target_arch = "wasm32"))]
use crossbeam_channel::{Receiver, Sender, unbounded};
use folio_core::{
    BlockEvalCache, CitationOccurrence, ComposedBlockDelta, DocIndexSubscriber, DocPos,
    DocumentEvent, DocumentSnapshot, EditOrigin, SharedDocument, WritebackSender,
    bibliography_matches_snapshot, build_bibliography_writeback, citation_full_sig,
    citation_occurrence_label_key, extract_block_citations, extract_snapshot_citations,
};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
#[cfg(not(target_arch = "wasm32"))]
use std::thread::{self, JoinHandle};

/// Upper bound on composed dirty blocks handled via block-local incremental splice before
/// falling back to a full parallel `BlockEvalPool` scan.
const INCREMENTAL_PATCH_MAX_BLOCKS: usize = 256;

/// Minimum capacity floor for the sparse cited-block `BlockEvalCache`.
const MIN_CITED_BLOCK_CACHE_CAPACITY: usize = 4_096;

/// Maximum stale generations tolerated in `cited_blocks` before atomically rotating to a fresh
/// table containing only live cited block generations across open documents.
const CITED_BLOCKS_PRUNE_THRESHOLD: usize = 4_096;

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
    /// Precomputed per-cite-key `(first_block_idx, occurrence_count)` so UI drawers read in O(1).
    pub key_stats: Arc<HashMap<String, (usize, usize)>>,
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
    cited_blocks: ArcSwap<BlockEvalCache<u64, ()>>,
    docs: ArcSwap<HashMap<u64, Arc<CitationDocOutput>>>,
    /// Serializes `docs`, `has_any_citations`, and `cited_blocks` writes/pruning across
    /// `CitationWorker` and `flush_sync` while keeping all reads completely wait-free.
    write_state: Mutex<HashMap<u64, Vec<u64>>>,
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

fn new_cited_blocks_table(expected_entries: usize) -> BlockEvalCache<u64, ()> {
    let cap = expected_entries.max(MIN_CITED_BLOCK_CACHE_CAPACITY);
    let table = BlockEvalCache::new(cap);
    table.prepare_epoch(0u64, cap);
    table
}

impl SharedCitationCache {
    pub fn new() -> Self {
        Self {
            has_any_citations: AtomicBool::new(false),
            cited_blocks: ArcSwap::from_pointee(new_cited_blocks_table(
                MIN_CITED_BLOCK_CACHE_CAPACITY,
            )),
            docs: ArcSwap::from_pointee(HashMap::new()),
            write_state: Mutex::new(HashMap::new()),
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
        if out.occurrences.is_empty() {
            return false;
        }
        self.cited_blocks.load().get(&0u64, block_gen).is_some()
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
            .load()
            .get(&0u64, block_gen)
            .map_or_else(fallback_contains_start, |()| true)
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

    /// Number of block generations currently stored in the sparse `cited_blocks` table.
    pub fn cited_blocks_len(&self) -> usize {
        self.cited_blocks.load().len()
    }

    fn rebuild_cited_blocks_locked(&self, live_by_doc: &HashMap<u64, Vec<u64>>) {
        let live_total: usize = live_by_doc.values().map(Vec::len).sum();
        let fresh = new_cited_blocks_table(live_total);
        for gens in live_by_doc.values() {
            for &gen_id in gens {
                fresh.insert(&0u64, gen_id, ());
            }
        }
        self.cited_blocks.store(Arc::new(fresh));
    }

    fn publish_doc(
        &self,
        doc_id: u64,
        output: Arc<CitationDocOutput>,
        live_gens: Vec<u64>,
        labels_changed: bool,
    ) {
        let mut live_by_doc = self
            .write_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let cur_docs = self.docs.load();
        if let Some(prev) = cur_docs.get(&doc_id)
            && prev.buffer_id == output.buffer_id
            && output.doc_version < prev.doc_version
        {
            return;
        }

        if live_gens.is_empty() {
            live_by_doc.remove(&doc_id);
        } else {
            let table = self.cited_blocks.load();
            for &gen_id in &live_gens {
                table.insert(&0u64, gen_id, ());
            }
            live_by_doc.insert(doc_id, live_gens);
        }

        let live_total: usize = live_by_doc.values().map(Vec::len).sum();
        if self.cited_blocks.load().len() > live_total.saturating_add(CITED_BLOCKS_PRUNE_THRESHOLD)
        {
            self.rebuild_cited_blocks_locked(&live_by_doc);
        }

        let mut next = (**cur_docs).clone();
        next.insert(doc_id, output);
        let any_cited = next.values().any(|o| !o.occurrences.is_empty());
        if any_cited {
            self.has_any_citations.store(true, Ordering::Release);
            self.docs.store(Arc::new(next));
        } else {
            self.docs.store(Arc::new(next));
            self.has_any_citations.store(false, Ordering::Release);
        }
        if labels_changed {
            self.labels_epoch.fetch_add(1, Ordering::AcqRel);
        }
        self.revision.fetch_add(1, Ordering::Release);
    }

    fn remove_doc(&self, doc_id: u64) {
        let mut live_by_doc = self
            .write_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let removed_gens = live_by_doc.remove(&doc_id).is_some();
        let mut next = (**self.docs.load()).clone();
        let removed_doc = next.remove(&doc_id).is_some();
        if removed_doc {
            let any_cited = next.values().any(|o| !o.occurrences.is_empty());
            self.docs.store(Arc::new(next));
            self.has_any_citations.store(any_cited, Ordering::Release);
            self.revision.fetch_add(1, Ordering::Release);
        }
        if removed_gens {
            self.rebuild_cited_blocks_locked(&live_by_doc);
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
/// `DocumentIndexHub` (OS thread on native, microtask-coalesced `spawn_local` driver on `wasm32`).
pub struct CitationWorker {
    #[cfg(not(target_arch = "wasm32"))]
    cmd_tx: Option<Sender<(u64, CitationCmd)>>,
    cache: Arc<SharedCitationCache>,
    search_index: Arc<ArcSwap<CitationSearchIndex>>,
    submitted_seq: Arc<AtomicU64>,
    completed_seq: Arc<AtomicU64>,
    on_published: Arc<RwLock<Option<CitationPublishedCallback>>>,
    #[cfg(not(target_arch = "wasm32"))]
    handle: Option<JoinHandle<()>>,
    #[cfg(target_arch = "wasm32")]
    wasm_queue: Arc<Mutex<Vec<(u64, CitationCmd)>>>,
    #[cfg(target_arch = "wasm32")]
    wasm_loop: Arc<Mutex<CitationWorkerLoop>>,
    #[cfg(target_arch = "wasm32")]
    wasm_scheduled: Arc<AtomicBool>,
}

impl Drop for CitationWorker {
    fn drop(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.cmd_tx.take();
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }
}

impl CitationWorker {
    /// Spawns the background citation worker connected to `cache`, `search_index`,
    /// `writeback_tx`, and optional downstream `hooks`.
    pub fn spawn(
        cache: Arc<SharedCitationCache>,
        search_index: Arc<ArcSwap<CitationSearchIndex>>,
        writeback_tx: WritebackSender,
        default_config: CitationDocConfig,
        hooks: CitationWorkerHooks,
    ) -> Self {
        let submitted_seq = Arc::new(AtomicU64::new(0));
        let completed_seq = Arc::new(AtomicU64::new(0));
        let on_published: Arc<RwLock<Option<CitationPublishedCallback>>> =
            Arc::new(RwLock::new(None));
        let completed_bg = Arc::clone(&completed_seq);
        let cache_bg = Arc::clone(&cache);
        let index_bg = Arc::clone(&search_index);
        let on_published_bg = Arc::clone(&on_published);

        let worker_loop = CitationWorkerLoop {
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

        #[cfg(not(target_arch = "wasm32"))]
        {
            let (cmd_tx, cmd_rx) = unbounded::<(u64, CitationCmd)>();
            let handle = thread::Builder::new()
                .name("folio-citations".into())
                .spawn(move || {
                    let mut state = worker_loop;
                    state.run(&cmd_rx);
                })
                .expect("failed to spawn folio-citations worker");

            Self {
                cmd_tx: Some(cmd_tx),
                cache,
                search_index,
                submitted_seq,
                completed_seq,
                on_published,
                handle: Some(handle),
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            Self {
                cache,
                search_index,
                submitted_seq,
                completed_seq,
                on_published,
                wasm_queue: Arc::new(Mutex::new(Vec::new())),
                wasm_loop: Arc::new(Mutex::new(worker_loop)),
                wasm_scheduled: Arc::new(AtomicBool::new(false)),
            }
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

    /// Notifies the worker that citation metadata or bookmarks in `search_index` changed so open
    /// cited documents reformat automatically against their held snapshots.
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
        let live_gens = collect_cited_block_gens(&post_snap, &occs);
        let inline_labels = Arc::new(build_inline_labels_map(&occs, &formatted.inline_labels));
        let cited_authors = Arc::new(collect_author_tokens(&library_map));
        let key_stats = Arc::new(build_citation_key_stats(&occs));
        let prev = self.cache.doc_output(doc_id);
        let (prev_sig, prev_multi) =
            inline_label_summary(&prev.occurrences, &prev.formatted.inline_labels);
        let (new_sig, new_multi) = inline_label_summary(&occs, &formatted.inline_labels);
        let labels_changed =
            prev_sig != new_sig || ((prev_multi || new_multi) && *prev.inline_labels != *inline_labels);
        let output = Arc::new(CitationDocOutput {
            buffer_id: post_snap.buffer_id(),
            doc_version: post_snap.version,
            occurrences: occs,
            formatted,
            inline_labels,
            cited_authors,
            key_stats,
        });
        self.cache
            .publish_doc(doc_id, Arc::clone(&output), live_gens, labels_changed);
        output
    }

    fn send_cmd(&self, cmd: CitationCmd) {
        let seq = self.submitted_seq.fetch_add(1, Ordering::AcqRel) + 1;
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(ref tx) = self.cmd_tx {
            let _ = tx.send((seq, cmd));
        }
        #[cfg(target_arch = "wasm32")]
        {
            self.wasm_queue
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push((seq, cmd));
            if !self.wasm_scheduled.swap(true, Ordering::AcqRel) {
                let queue = Arc::clone(&self.wasm_queue);
                let worker_loop = Arc::clone(&self.wasm_loop);
                let scheduled = Arc::clone(&self.wasm_scheduled);
                wasm_bindgen_futures::spawn_local(async move {
                    drain_wasm_citation_queue(&queue, &worker_loop, &scheduled);
                });
            }
        }
    }
}

#[cfg(target_arch = "wasm32")]
fn drain_wasm_citation_queue(
    queue: &Mutex<Vec<(u64, CitationCmd)>>,
    worker_loop: &Mutex<CitationWorkerLoop>,
    scheduled: &AtomicBool,
) {
    loop {
        let drained = std::mem::take(
            &mut *queue
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        if !drained.is_empty() {
            let max_seq = drained.last().map_or(0, |(s, _)| *s);
            let raw: Vec<CitationCmd> = drained.into_iter().map(|(_, c)| c).collect();
            let batch = coalesce_cmd_vec(raw);
            let mut guard = worker_loop
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for item in batch {
                guard.handle_cmd(item);
            }
            guard.completed_seq.store(max_seq, Ordering::Release);
            continue;
        }
        scheduled.store(false, Ordering::Release);
        let has_more = !queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty();
        if has_more && !scheduled.swap(true, Ordering::AcqRel) {
            continue;
        }
        break;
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
    key_stats: Arc<HashMap<String, (usize, usize)>>,
    published_sig_labels: HashSet<(String, String)>,
    published_has_multi_label: bool,
    last_emitted_usages: Option<Vec<String>>,
    has_published: bool,
}

impl TrackedCitationDoc {
    fn new(
        snapshot: DocumentSnapshot,
        config: CitationDocConfig,
        occurrences: Vec<CitationOccurrence>,
    ) -> Self {
        Self {
            buffer_id: snapshot.buffer_id(),
            doc_version: snapshot.version,
            snapshot,
            config,
            occurrences,
            formatted: FormattedDocumentCitations::default(),
            inline_labels: Arc::new(HashMap::new()),
            cited_authors: Arc::new(HashSet::new()),
            key_stats: Arc::new(HashMap::new()),
            published_sig_labels: HashSet::new(),
            published_has_multi_label: false,
            last_emitted_usages: None,
            has_published: false,
        }
    }
}

#[derive(Clone, Copy, Default)]
struct ReformatOptions {
    publish_if_unchanged: bool,
    occurrences_changed: bool,
    emit_active_authors: bool,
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
    #[cfg(not(target_arch = "wasm32"))]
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
                        self.reformat_tracked(doc_id, &snap, ReformatOptions::default());
                    }
                } else {
                    let mut tracked = TrackedCitationDoc::new(
                        folio_core::DocumentBuffer::from_markdown("").snapshot(),
                        config,
                        Vec::new(),
                    );
                    tracked.buffer_id = 0;
                    tracked.doc_version = 0;
                    self.docs.insert(doc_id, tracked);
                }
            }
            CitationCmd::SetDefaultConfig(cfg) => {
                self.default_config = cfg;
            }
            CitationCmd::LibraryUpdated => {
                let ids: Vec<(u64, DocumentSnapshot)> = self
                    .docs
                    .iter()
                    .filter(|(_, d)| d.buffer_id != 0 && !d.occurrences.is_empty())
                    .map(|(&id, d)| (id, d.snapshot.clone()))
                    .collect();
                for (doc_id, snap) in ids {
                    self.reformat_tracked(doc_id, &snap, ReformatOptions::default());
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
                || event.origin == EditOrigin::ExternalDiskReload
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
        let origin = event.origin;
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
                    Some(Some(delta))
                        if delta.new_len <= INCREMENTAL_PATCH_MAX_BLOCKS
                            || origin == EditOrigin::DerivedBibliography =>
                    {
                        let patched =
                            patch_occurrences_incrementally(&prev.occurrences, &snap, delta);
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
            self.publish_unchanged_items_fast_path(doc_id, snap, new_occs, emit_active_authors);
            return;
        }

        let occurrences_changed = !prev_had_state
            || self
                .docs
                .get(&doc_id)
                .is_some_and(|prev| prev.occurrences != new_occs);
        if let Some(tracked) = self.docs.get_mut(&doc_id) {
            tracked.buffer_id = snap.buffer_id();
            tracked.doc_version = snap.version;
            tracked.snapshot = snap.clone();
            tracked.occurrences = new_occs;
        } else {
            self.docs.insert(
                doc_id,
                TrackedCitationDoc::new(snap.clone(), default_cfg, new_occs),
            );
        }
        self.reformat_tracked(
            doc_id,
            &snap,
            ReformatOptions {
                publish_if_unchanged: true,
                occurrences_changed,
                emit_active_authors,
            },
        );
    }

    fn publish_unchanged_items_fast_path(
        &mut self,
        doc_id: u64,
        snap: DocumentSnapshot,
        new_occs: Vec<CitationOccurrence>,
        emit_active_authors: bool,
    ) {
        let mut authors_to_emit = None;
        if let Some(tracked) = self.docs.get_mut(&doc_id) {
            let occurrences_changed = tracked.occurrences != new_occs;
            tracked.doc_version = snap.version;
            tracked.snapshot = snap;
            tracked.occurrences = new_occs;
            if occurrences_changed {
                tracked.inline_labels = Arc::new(build_inline_labels_map(
                    &tracked.occurrences,
                    &tracked.formatted.inline_labels,
                ));
                tracked.key_stats = Arc::new(build_citation_key_stats(&tracked.occurrences));
            }
            let live_gens = collect_cited_block_gens(&tracked.snapshot, &tracked.occurrences);
            let out = Arc::new(CitationDocOutput {
                buffer_id: tracked.buffer_id,
                doc_version: tracked.doc_version,
                occurrences: tracked.occurrences.clone(),
                formatted: tracked.formatted.clone(),
                inline_labels: Arc::clone(&tracked.inline_labels),
                cited_authors: Arc::clone(&tracked.cited_authors),
                key_stats: Arc::clone(&tracked.key_stats),
            });
            self.cache.publish_doc(doc_id, out, live_gens, false);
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
    }

    fn full_scan_snapshot(&self, snap: &DocumentSnapshot) -> Vec<CitationOccurrence> {
        self.cache.full_scan_count.fetch_add(1, Ordering::Relaxed);
        extract_snapshot_citations(snap)
    }

    fn reformat_tracked(
        &mut self,
        doc_id: u64,
        snap: &DocumentSnapshot,
        opts: ReformatOptions,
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
        let (new_sig_labels, new_has_multi) =
            inline_label_summary(&tracked.occurrences, &formatted.inline_labels);
        let key_stats = Arc::new(build_citation_key_stats(&tracked.occurrences));

        let formatted_changed = tracked.formatted != formatted;
        let labels_changed = tracked.published_sig_labels != new_sig_labels
            || ((tracked.published_has_multi_label || new_has_multi)
                && *tracked.inline_labels != *inline_labels);
        let authors_changed = *tracked.cited_authors != *cited_authors;
        let keys: Vec<String> = tracked
            .occurrences
            .iter()
            .flat_map(|o| o.items.iter().map(|i| i.key.clone()))
            .collect();
        let mut sorted_keys = keys.clone();
        sorted_keys.sort();
        let usages_changed = tracked.last_emitted_usages.as_ref() != Some(&sorted_keys);
        let first_publish = !tracked.has_published;

        if !opts.publish_if_unchanged
            && !first_publish
            && !formatted_changed
            && !labels_changed
            && !authors_changed
            && !usages_changed
        {
            return;
        }

        tracked.formatted = formatted.clone();
        tracked.inline_labels = Arc::clone(&inline_labels);
        tracked.cited_authors = Arc::clone(&cited_authors);
        tracked.key_stats = Arc::clone(&key_stats);
        tracked.published_sig_labels = new_sig_labels;
        tracked.published_has_multi_label = new_has_multi;
        tracked.has_published = true;
        if usages_changed {
            tracked.last_emitted_usages = Some(sorted_keys);
        }

        let live_gens = collect_cited_block_gens(snap, &tracked.occurrences);
        let output = Arc::new(CitationDocOutput {
            buffer_id: tracked.buffer_id,
            doc_version: tracked.doc_version,
            occurrences: tracked.occurrences.clone(),
            formatted: formatted.clone(),
            inline_labels,
            cited_authors: Arc::clone(&cited_authors),
            key_stats,
        });
        self.cache
            .publish_doc(doc_id, output, live_gens, labels_changed);
        if first_publish || formatted_changed || labels_changed || opts.occurrences_changed {
            notify_citation_published(&self.on_published, doc_id, labels_changed);
        }

        let specs = formatted.bibliography_specs();
        if let Some(wb) =
            build_bibliography_writeback(doc_id, snap, &formatted.heading_title, &specs)
        {
            let _ = self.writeback_tx.send(wb);
        }

        if usages_changed
            && let Some(ref cb) = self.hooks.on_usages_changed
        {
            cb(doc_id, keys);
        }
        if authors_changed || opts.emit_active_authors {
            self.emit_cited_authors(doc_id, cited_authors, opts.emit_active_authors);
        }
        if labels_changed
            && let Some(ref cb) = self.hooks.on_labels_changed
        {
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

/// Coalesces a batch of queued commands so only the newest `DocumentEvent` per `doc_id` runs,
/// while preserving config updates, library updates, and close events in order.
fn coalesce_cmd_vec(raw: Vec<CitationCmd>) -> Vec<CitationCmd> {
    let mut latest_event_pos: HashMap<u64, usize> = HashMap::new();
    for (idx, cmd) in raw.iter().enumerate() {
        if let CitationCmd::DocEvent(ev) = cmd {
            latest_event_pos.insert(ev.doc_id, idx);
        }
    }
    raw.into_iter()
        .enumerate()
        .filter(|(idx, cmd)| match cmd {
            CitationCmd::DocEvent(ev) => latest_event_pos.get(&ev.doc_id) == Some(idx),
            _ => true,
        })
        .map(|(_, cmd)| cmd)
        .collect()
}

/// Coalesces burst events in the channel so only the newest `DocumentEvent` per `doc_id` runs,
/// while preserving config updates, library updates, and close events in order.
#[cfg(not(target_arch = "wasm32"))]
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
    (max_seq, coalesce_cmd_vec(raw))
}

fn patch_occurrences_incrementally(
    prev: &[CitationOccurrence],
    snap: &DocumentSnapshot,
    delta: ComposedBlockDelta,
) -> Vec<CitationOccurrence> {
    let mut dirty_occs = Vec::new();
    let new_end = delta.new_end().min(snap.block_count());
    for (rel, block) in snap.iter_blocks(delta.start_block..new_end).enumerate() {
        if block.transclusion_id.is_some()
            || !block.data.supports_inline_markdown()
            || !block.data.contains_citation_start()
        {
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

fn collect_cited_block_gens(snap: &DocumentSnapshot, occs: &[CitationOccurrence]) -> Vec<u64> {
    let mut gens = Vec::new();
    let mut last_block_idx: Option<usize> = None;
    for occ in occs {
        if last_block_idx == Some(occ.block_idx) || occ.block_idx >= snap.block_count() {
            continue;
        }
        last_block_idx = Some(occ.block_idx);
        gens.push(snap.block(occ.block_idx).generation);
    }
    gens
}

fn inline_label_summary(
    occs: &[CitationOccurrence],
    labels: &[String],
) -> (HashSet<(String, String)>, bool) {
    let mut by_sig: HashMap<String, &str> = HashMap::new();
    let mut pairs = HashSet::with_capacity(occs.len());
    let mut has_multi = false;
    for (occ, label) in occs.iter().zip(labels.iter()) {
        let sig = citation_full_sig(&occ.items);
        if let Some(&prev) = by_sig.get(&sig) {
            if prev != label.as_str() {
                has_multi = true;
            }
        } else {
            by_sig.insert(sig.clone(), label.as_str());
        }
        pairs.insert((sig, label.clone()));
    }
    (pairs, has_multi)
}

/// Compares citation lists by referenced items only (ignoring byte offsets and block indices)
/// so edits that merely shift offsets without changing citations skip Hayagriva CSL reformatting.
pub fn citation_items_equal(a: &[CitationOccurrence], b: &[CitationOccurrence]) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| x.items == y.items)
}

/// Builds the inline citation display lookup table keyed by per-occurrence span
/// (`#{block_idx}:{byte_start}:{full_sig}`), locator-qualified fallback (`key@loc;...`),
/// and bare key fallback (`key;...`).
pub fn build_inline_labels_map(
    occs: &[CitationOccurrence],
    labels: &[String],
) -> HashMap<String, String> {
    let mut map = HashMap::with_capacity(occs.len().saturating_mul(2));
    for (occ, label) in occs.iter().zip(labels.iter()) {
        let full_sig = citation_full_sig(&occ.items);
        let occ_key =
            citation_occurrence_label_key(occ.block_idx, occ.byte_range.start, &full_sig);
        map.insert(occ_key, label.clone());
        map.entry(full_sig).or_insert_with(|| label.clone());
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

/// Precomputes `(first_block_idx, occurrence_count)` per cite key in a single `O(O)` pass
/// (deduplicating repeated keys within the same inline citation bracket).
pub fn build_citation_key_stats(
    occurrences: &[CitationOccurrence],
) -> HashMap<String, (usize, usize)> {
    let mut stats: HashMap<String, (usize, usize)> = HashMap::new();
    for occ in occurrences {
        let mut seen_in_occ: Vec<&str> = Vec::with_capacity(occ.items.len());
        for tok in &occ.items {
            if seen_in_occ.contains(&tok.key.as_str()) {
                continue;
            }
            seen_in_occ.push(tok.key.as_str());
            stats
                .entry(tok.key.clone())
                .and_modify(|(_, count)| *count += 1)
                .or_insert((occ.block_idx, 1));
        }
    }
    stats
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

#[cfg(test)]
mod key_stats_tests {
    use super::*;
    use folio_core::{DocumentBuffer, DocumentIndexHub};

    #[test]
    fn citation_doc_output_precomputes_first_block_and_occurrence_counts_deduped_per_bracket() {
        let hub = DocumentIndexHub::new();
        let buf = DocumentBuffer::from_markdown(
            "Intro.\n\nFirst [@alpha; @alpha] and [@beta].\n\nLater [@alpha].\n",
        );
        let shared = SharedDocument::new(1, buf, Arc::clone(&hub));
        let cache = Arc::new(SharedCitationCache::new());
        let search_index = Arc::new(ArcSwap::from_pointee(CitationSearchIndex::build(
            Vec::new(),
        )));
        let worker = CitationWorker::spawn(
            Arc::clone(&cache),
            search_index,
            hub.writeback_sender(),
            CitationDocConfig::default(),
            CitationWorkerHooks::default(),
        );
        let out = worker.flush_sync(1, &shared, CitationDocConfig::default());
        assert_eq!(out.key_stats.get("alpha").copied(), Some((1, 2)));
        assert_eq!(out.key_stats.get("beta").copied(), Some((1, 1)));
    }
}
