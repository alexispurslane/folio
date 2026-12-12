//! Dedicated parallel off-UI-thread `SpellWorker` and lock-free `SharedSpellCache` backed by
//! `folio_core::BlockEvalCache` and `folio_core::BlockEvalPool`, with block-local incremental
//! patching via `DocumentSnapshot::composed_delta_since`.

use crate::dict::{CheckContext, SpellDictionary};
use crate::ngram::DocNgramModel;
use crate::script_lints::{
    ScriptLintKind, SpeakerCanon, SpellIssueKind, eval_script_lints_range, merge_block_spans,
    scan_document_script_lints,
};
use crate::tokenize::{
    MiniWord, SpellSpan, check_block_spans_only, check_block_spelling, visit_valid_words,
};
use arc_swap::ArcSwap;
use crossbeam_channel::{Receiver, Sender, unbounded};
use folio_core::{
    BlockData, BlockEvalCache, ComposedBlockDelta, DocIndexSubscriber, DocumentEvent,
    DocumentSnapshot, EvalCancelToken, ScriptElementKind,
};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::{self, JoinHandle};

/// Maximum block count that populates the legacy eager `DocumentMinimap` snapshot.
/// Larger manuscripts render via `UnifiedDocumentMap`'s virtualized `BlockSumTree` + `doc_issues`.
const MAX_LEGACY_MINIMAP_BLOCKS: usize = 1_024;

/// Maximum blocks sampled around the viewport when building the per-document `DocNgramModel`.
const MAX_NGRAM_SAMPLE_BLOCKS: usize = 1_024;

/// Minimum floor capacity for the lock-free spellcheck span cache (grows automatically on larger files).
const MIN_SPELL_CACHE_CAPACITY: usize = 65_536;

/// Upper bound on composed dirty blocks handled via block-local incremental splice before
/// falling back to a full `N = ceil(B / M)` parallel sweep on `BlockEvalPool`.
const INCREMENTAL_PATCH_MAX_BLOCKS: usize = 256;

/// Frequency (in blocks) at which bounded n-gram and small-doc minimap loops check cancellation.
const CANCEL_CHECK_INTERVAL: usize = 256;

/// One misspelled word or screenplay hygiene lint located in the full document,
/// used by Next/Prev navigation, Document Map markers, and quick-fix actions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocSpellIssue {
    pub block: usize,
    pub raw_range: Range<usize>,
    pub word: String,
    pub kind: SpellIssueKind,
    pub quick_fix: Option<String>,
}

impl DocSpellIssue {
    /// Creates a standard dictionary misspelling issue.
    pub fn spelling(block: usize, raw_range: Range<usize>, word: String) -> Self {
        Self {
            block,
            raw_range,
            word,
            kind: SpellIssueKind::Spelling,
            quick_fix: None,
        }
    }

    /// Creates a screenplay hygiene lint issue with an optional one-click quick-fix replacement.
    pub fn script_lint(
        block: usize,
        raw_range: Range<usize>,
        word: String,
        lint: ScriptLintKind,
        quick_fix: Option<String>,
    ) -> Self {
        Self {
            block,
            raw_range,
            word,
            kind: SpellIssueKind::ScriptLint(lint),
            quick_fix,
        }
    }
}

/// Compact per-block word layout used by the zoomed-out Spelling Minimap drawer.
#[derive(Debug, Clone)]
pub struct MiniBlock {
    pub block_idx: usize,
    pub is_heading: bool,
    pub words: Arc<[MiniWord]>,
}

/// Complete zoomed-out minimap snapshot of the active document.
#[derive(Debug, Clone, Default)]
pub struct DocumentMinimap {
    pub blocks: Vec<MiniBlock>,
}

type OverlayMap = HashMap<u64, Arc<[SpellSpan]>>;

/// Wait-free overlay of merged `(dictionary + script lint)` spans keyed by `block.generation`,
/// populated strictly for screenplay blocks carrying `>= 1` script lint.
#[derive(Default)]
struct ScriptLintOverlay {
    dict_epoch: u64,
    merged_by_gen: OverlayMap,
}

/// Lock-free shared cache of per-block spellcheck spans, flat document issue index,
/// and per-document n-gram model updated asynchronously by `SpellWorker`.
pub struct SharedSpellCache {
    spans: Arc<BlockEvalCache<u64, Option<Arc<[SpellSpan]>>>>,
    empty_spans: Arc<[SpellSpan]>,
    script_lint_overlay: ArcSwap<ScriptLintOverlay>,
    has_script_lints: AtomicBool,
    doc_issues: ArcSwap<Vec<DocSpellIssue>>,
    minimap: ArcSwap<DocumentMinimap>,
    ngrams: ArcSwap<DocNgramModel>,
    revision: AtomicU64,
    full_sweep_count: AtomicU64,
    incremental_patch_count: AtomicU64,
}

impl Default for SharedSpellCache {
    fn default() -> Self {
        Self::new()
    }
}

impl SharedSpellCache {
    pub fn new() -> Self {
        Self {
            spans: Arc::new(BlockEvalCache::new(MIN_SPELL_CACHE_CAPACITY)),
            empty_spans: Arc::from([]),
            script_lint_overlay: ArcSwap::from_pointee(ScriptLintOverlay::default()),
            has_script_lints: AtomicBool::new(false),
            doc_issues: ArcSwap::from_pointee(Vec::new()),
            minimap: ArcSwap::from_pointee(DocumentMinimap::default()),
            ngrams: ArcSwap::from_pointee(DocNgramModel::default()),
            revision: AtomicU64::new(0),
            full_sweep_count: AtomicU64::new(0),
            incremental_patch_count: AtomicU64::new(0),
        }
    }

    /// Wait-free lookup of cached `SpellSpan`s for `generation` checked at `dict_epoch`.
    pub fn block_spans(&self, generation: u64, dict_epoch: u64) -> Option<Arc<[SpellSpan]>> {
        if self.has_script_lints.load(Ordering::Acquire) {
            let overlay = self.script_lint_overlay.load();
            if overlay.dict_epoch == dict_epoch
                && let Some(spans) = overlay.merged_by_gen.get(&generation)
            {
                return Some(Arc::clone(spans));
            }
        }
        self.spans
            .get(&dict_epoch, generation)
            .map(|entry| entry.unwrap_or_else(|| Arc::clone(&self.empty_spans)))
    }

    /// Returns the ordered list of all misspelled words in the latest checked document snapshot.
    pub fn doc_issues(&self) -> Arc<Vec<DocSpellIssue>> {
        self.doc_issues.load_full()
    }

    /// Returns the latest zoomed-out document minimap snapshot (populated for documents up to
    /// `MAX_LEGACY_MINIMAP_BLOCKS`; larger documents use `BlockSumTree` + `doc_issues` directly).
    pub fn minimap(&self) -> Arc<DocumentMinimap> {
        self.minimap.load_full()
    }

    /// Returns the latest document unigram + bigram completion model.
    pub fn ngrams(&self) -> Arc<DocNgramModel> {
        self.ngrams.load_full()
    }

    /// Monotonic revision counter bumped whenever visible or document-wide results change.
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    /// Number of full-document parallel sweeps completed by `SpellWorker`.
    pub fn full_sweep_count(&self) -> u64 {
        self.full_sweep_count.load(Ordering::Acquire)
    }

    /// Number of block-local incremental patches completed by `SpellWorker` without rescanning `B` blocks.
    pub fn incremental_patch_count(&self) -> u64 {
        self.incremental_patch_count.load(Ordering::Acquire)
    }

    /// Verifies underlying lock-free cache invariants on demand.
    pub fn check_invariants(&self) {
        self.spans.check_invariants();
    }

    fn store_script_overlay(
        &self,
        dict_epoch: u64,
        merged_by_gen: HashMap<u64, Arc<[SpellSpan]>>,
    ) {
        let non_empty = !merged_by_gen.is_empty();
        self.script_lint_overlay.store(Arc::new(ScriptLintOverlay {
            dict_epoch,
            merged_by_gen,
        }));
        self.has_script_lints.store(non_empty, Ordering::Release);
    }

    fn clear_script_overlay(&self) {
        if self.has_script_lints.load(Ordering::Acquire) {
            self.script_lint_overlay
                .store(Arc::new(ScriptLintOverlay::default()));
            self.has_script_lints.store(false, Ordering::Release);
        }
    }

    fn clear_outputs(&self) -> u64 {
        self.clear_script_overlay();
        self.doc_issues.store(Arc::new(Vec::new()));
        self.minimap.store(Arc::new(DocumentMinimap::default()));
        self.ngrams.store(Arc::new(DocNgramModel::default()));
        self.revision.fetch_add(1, Ordering::Release) + 1
    }
}

/// Input job submitted to `SpellWorker`.
#[derive(Clone)]
pub struct SpellJob {
    pub snapshot: DocumentSnapshot,
    pub viewport_blocks: Range<usize>,
    pub dict_epoch: u64,
    pub personal: Arc<HashSet<String>>,
    pub session_ignore: Arc<HashSet<String>>,
    pub cited_authors: Arc<HashSet<String>>,
    pub enabled: bool,
}

/// Push callback notified with `(doc_id, revision)` immediately after spellcheck diagnostics publish.
type SpellPublishedCallback = Arc<dyn Fn(u64, u64) + Send + Sync>;

/// Dedicated background spellcheck coordinator thread (`folio-spellcheck`) subscribed to
/// `DocumentIndexHub`.
pub struct SpellWorker {
    job_tx: Sender<(u64, u64, SpellJob)>,
    submitted_seq: Arc<AtomicU64>,
    completed_seq: Arc<AtomicU64>,
    enabled: AtomicBool,
    dict_epoch: AtomicU64,
    personal: ArcSwap<HashSet<String>>,
    session_ignore: ArcSwap<HashSet<String>>,
    cited_authors: ArcSwap<HashSet<String>>,
    last_event: Mutex<Option<(u64, DocumentSnapshot, Range<usize>)>>,
    on_published: Arc<RwLock<Option<SpellPublishedCallback>>>,
    _handle: Option<JoinHandle<()>>,
}

impl SpellWorker {
    /// Spawns the background spellcheck coordinator sharing `dict` and `cache`.
    pub fn spawn(dict: Arc<SpellDictionary>, cache: Arc<SharedSpellCache>) -> Self {
        let (job_tx, job_rx) = unbounded::<(u64, u64, SpellJob)>();
        let submitted_seq = Arc::new(AtomicU64::new(0));
        let completed_seq = Arc::new(AtomicU64::new(0));
        let on_published: Arc<RwLock<Option<SpellPublishedCallback>>> =
            Arc::new(RwLock::new(None));
        let worker_loop = SpellWorkerLoop {
            job_rx,
            dict,
            cache,
            submitted_seq: Arc::clone(&submitted_seq),
            completed_seq: Arc::clone(&completed_seq),
            on_published: Arc::clone(&on_published),
            last_published: None,
        };

        let handle = thread::Builder::new()
            .name("folio-spellcheck".into())
            .spawn(move || worker_loop.run())
            .expect("failed to spawn spellcheck worker");

        Self {
            job_tx,
            submitted_seq,
            completed_seq,
            enabled: AtomicBool::new(true),
            dict_epoch: AtomicU64::new(1),
            personal: ArcSwap::from_pointee(HashSet::new()),
            session_ignore: ArcSwap::from_pointee(HashSet::new()),
            cited_authors: ArcSwap::from_pointee(HashSet::new()),
            last_event: Mutex::new(None),
            on_published,
            _handle: Some(handle),
        }
    }

    /// Registers a push callback fired with `(doc_id, revision)` right after `SharedSpellCache` publishes.
    pub fn set_on_published(&self, cb: Arc<dyn Fn(u64, u64) + Send + Sync>) {
        if let Ok(mut guard) = self.on_published.write() {
            *guard = Some(cb);
        }
    }

    /// Submits a new snapshot job, superseding any queued older jobs.
    pub fn submit(&self, job: SpellJob) {
        self.submit_for_doc(0, job);
    }

    fn submit_for_doc(&self, doc_id: u64, job: SpellJob) {
        let seq = self.submitted_seq.fetch_add(1, Ordering::AcqRel) + 1;
        let _ = self.job_tx.send((seq, doc_id, job));
    }

    /// Returns `true` while any submitted snapshot has not yet published its outputs.
    pub fn has_pending_work(&self) -> bool {
        self.completed_seq.load(Ordering::Acquire) < self.submitted_seq.load(Ordering::Acquire)
    }

    /// Current monotonic dictionary epoch (incremented when personal, ignore, or cited-author
    /// word sets change).
    pub fn dict_epoch(&self) -> u64 {
        self.dict_epoch.load(Ordering::Acquire)
    }

    /// Wait-free read of the current personal dictionary set.
    pub fn personal(&self) -> Arc<HashSet<String>> {
        self.personal.load_full()
    }

    /// Wait-free read of the current session-ignored word set.
    pub fn session_ignore(&self) -> Arc<HashSet<String>> {
        self.session_ignore.load_full()
    }

    /// Wait-free read of the current cited-author surname set.
    pub fn cited_authors(&self) -> Arc<HashSet<String>> {
        self.cited_authors.load_full()
    }

    /// Enables or disables background spellchecking and re-evaluates the latest held snapshot.
    pub fn set_enabled(&self, enabled: bool) {
        let prev = self.enabled.swap(enabled, Ordering::AcqRel);
        if prev != enabled {
            self.resubmit_last();
        }
    }

    /// Replaces the personal dictionary set, bumps `dict_epoch`, and re-evaluates the held snapshot.
    pub fn set_personal(&self, personal: Arc<HashSet<String>>) {
        let current = self.personal.load();
        if *current.as_ref() != *personal {
            self.personal.store(personal);
            self.dict_epoch.fetch_add(1, Ordering::AcqRel);
            self.resubmit_last();
        }
    }

    /// Replaces the session-ignored word set, bumps `dict_epoch`, and re-evaluates the held snapshot.
    pub fn set_session_ignore(&self, ignore: Arc<HashSet<String>>) {
        let current = self.session_ignore.load();
        if *current.as_ref() != *ignore {
            self.session_ignore.store(ignore);
            self.dict_epoch.fetch_add(1, Ordering::AcqRel);
            self.resubmit_last();
        }
    }

    /// Replaces the cited-author surname set (typically called from `CitationWorkerHooks`),
    /// bumps `dict_epoch` only if changed, and re-evaluates the held snapshot.
    pub fn set_cited_authors(&self, authors: Arc<HashSet<String>>) {
        let current = self.cited_authors.load();
        if *current.as_ref() != *authors {
            self.cited_authors.store(authors);
            self.dict_epoch.fetch_add(1, Ordering::AcqRel);
            self.resubmit_last();
        }
    }

    fn resubmit_last(&self) {
        let held = self.last_event.lock().ok().and_then(|g| g.clone());
        if let Some((doc_id, snapshot, viewport_blocks)) = held {
            self.submit_with_config(doc_id, snapshot, viewport_blocks);
        }
    }

    fn submit_with_config(
        &self,
        doc_id: u64,
        snapshot: DocumentSnapshot,
        viewport_blocks: Range<usize>,
    ) {
        self.submit_for_doc(
            doc_id,
            SpellJob {
                snapshot,
                viewport_blocks,
                dict_epoch: self.dict_epoch.load(Ordering::Acquire),
                personal: self.personal.load_full(),
                session_ignore: self.session_ignore.load_full(),
                cited_authors: self.cited_authors.load_full(),
                enabled: self.enabled.load(Ordering::Acquire),
            },
        );
    }
}

impl DocIndexSubscriber for SpellWorker {
    fn on_document_event(&self, event: &DocumentEvent) {
        if !event.is_active {
            return;
        }
        if let Ok(mut guard) = self.last_event.lock() {
            *guard = Some((
                event.doc_id,
                event.snapshot.clone(),
                event.viewport_blocks.clone(),
            ));
        }
        self.submit_with_config(
            event.doc_id,
            event.snapshot.clone(),
            event.viewport_blocks.clone(),
        );
    }
}

struct LastScriptState {
    character_blocks: Vec<usize>,
    speaker_canon: Arc<SpeakerCanon>,
    linted_blocks: Vec<(usize, u64)>,
}

struct LastSpellState {
    buffer_id: u64,
    version: u64,
    dict_epoch: u64,
    block_count: usize,
    script: Option<LastScriptState>,
}

#[derive(Clone, Copy)]
struct IncrementalPatchReq<'a> {
    seq: u64,
    doc_id: u64,
    job: &'a SpellJob,
    ctx: &'a CheckContext<'a>,
    delta: ComposedBlockDelta,
}

struct IncrementalSpellOutputs {
    patched_issues: Option<Vec<DocSpellIssue>>,
    patched_map: Option<DocumentMinimap>,
    next_ngrams: Option<DocNgramModel>,
    script: Option<LastScriptState>,
}

struct SpellWorkerLoop {
    job_rx: Receiver<(u64, u64, SpellJob)>,
    dict: Arc<SpellDictionary>,
    cache: Arc<SharedSpellCache>,
    submitted_seq: Arc<AtomicU64>,
    completed_seq: Arc<AtomicU64>,
    on_published: Arc<RwLock<Option<SpellPublishedCallback>>>,
    last_published: Option<LastSpellState>,
}

impl SpellWorkerLoop {
    fn run(mut self) {
        while let Ok((mut seq, mut doc_id, mut job)) = self.job_rx.recv() {
            // Coalesce queued jobs so rapid typing only checks the newest snapshot.
            while let Ok((newer_seq, newer_doc_id, newer_job)) = self.job_rx.try_recv() {
                seq = newer_seq;
                doc_id = newer_doc_id;
                job = newer_job;
            }
            self.process_job(seq, doc_id, job);
        }
    }

    fn is_superseded(&self, seq: u64) -> bool {
        self.submitted_seq.load(Ordering::Acquire) != seq
    }

    fn notify_published(&self, doc_id: u64, revision: u64) {
        let cb = self.on_published.read().ok().and_then(|g| g.clone());
        if let Some(cb) = cb {
            cb(doc_id, revision);
        }
    }

    fn process_job(&mut self, seq: u64, doc_id: u64, job: SpellJob) {
        if !job.enabled || (self.dict.is_empty() && job.snapshot.script_block_count() == 0) {
            self.last_published = None;
            let rev = self.cache.clear_outputs();
            self.notify_published(doc_id, rev);
            self.completed_seq.store(seq, Ordering::Release);
            return;
        }

        self.cache
            .spans
            .prepare_epoch(job.dict_epoch, job.snapshot.block_count());
        let ctx = CheckContext {
            personal: &job.personal,
            session_ignore: &job.session_ignore,
            cited_authors: &job.cited_authors,
        };

        if self.try_incremental_patch(seq, doc_id, &job, &ctx) {
            return;
        }

        self.warm_viewport(seq, doc_id, &job, &ctx);
        if self.is_superseded(seq) {
            return;
        }

        self.sweep_document(seq, doc_id, &job, &ctx);
    }

    /// Block-local fast path: when `job.snapshot` evolved from `self.last_published` through
    /// a small composed splice (`<= INCREMENTAL_PATCH_MAX_BLOCKS`), evaluate only those dirty
    /// blocks and splice `doc_issues` in `O(log I)` without walking all `B` blocks.
    fn try_incremental_patch(
        &mut self,
        seq: u64,
        doc_id: u64,
        job: &SpellJob,
        ctx: &CheckContext<'_>,
    ) -> bool {
        let Some(last) = self.last_published.as_ref() else {
            return false;
        };
        if last.buffer_id != job.snapshot.buffer_id() || last.dict_epoch != job.dict_epoch {
            return false;
        }
        let Some(maybe_delta) = job.snapshot.composed_delta_since(last.version) else {
            return false;
        };
        let Some(delta) = maybe_delta else {
            // Exact same version and epoch: warm any newly scrolled viewport blocks only.
            self.warm_viewport(seq, doc_id, job, ctx);
            if !self.is_superseded(seq) {
                self.completed_seq.store(seq, Ordering::Release);
            }
            return true;
        };
        if delta.new_len > INCREMENTAL_PATCH_MAX_BLOCKS {
            return false;
        }

        let has_script = job.snapshot.script_block_count() > 0;
        let old_total = last.block_count;
        if last.script.is_some() != has_script {
            return false;
        }
        let req = IncrementalPatchReq {
            seq,
            doc_id,
            job,
            ctx,
            delta,
        };
        if let Some(last_script) = last.script.as_ref() {
            if delta_touches_character(delta, &last_script.character_blocks, &job.snapshot) {
                return false;
            }
            return self.patch_script_incremental(req, old_total);
        }

        let dirty_range = delta.start_block..delta.new_end().min(job.snapshot.block_count());
        let dirty_matched = self.cache.spans.eval_range_sparse_inline(
            &job.snapshot,
            dirty_range.clone(),
            &job.dict_epoch,
            |block| {
                let spans = check_block_spans_only(&block.data, &self.dict, ctx);
                (!spans.is_empty()).then(|| Arc::from(spans))
            },
        );
        if self.is_superseded(seq) {
            return true;
        }

        let prev_issues = self.cache.doc_issues();
        let patched_issues = splice_spell_issues(&prev_issues, delta, &dirty_matched);
        let (patched_map, next_ngrams) = self.update_incremental_aux(req, dirty_range);
        if self.is_superseded(seq) {
            return true;
        }

        self.publish_incremental_outputs(
            req,
            IncrementalSpellOutputs {
                patched_issues,
                patched_map,
                next_ngrams,
                script: None,
            },
        );
        true
    }

    fn publish_incremental_outputs(
        &mut self,
        req: IncrementalPatchReq<'_>,
        out: IncrementalSpellOutputs,
    ) {
        if let Some(issues) = out.patched_issues {
            self.cache.doc_issues.store(Arc::new(issues));
        }
        if let Some(map) = out.patched_map {
            self.cache.minimap.store(Arc::new(map));
        }
        if let Some(ngrams) = out.next_ngrams {
            self.cache.ngrams.store(Arc::new(ngrams));
        }
        self.last_published = Some(LastSpellState {
            buffer_id: req.job.snapshot.buffer_id(),
            version: req.job.snapshot.version,
            dict_epoch: req.job.dict_epoch,
            block_count: req.job.snapshot.block_count(),
            script: out.script,
        });
        self.cache
            .incremental_patch_count
            .fetch_add(1, Ordering::Release);
        let rev = self.cache.revision.fetch_add(1, Ordering::Release) + 1;
        self.notify_published(req.doc_id, rev);
        self.completed_seq.store(req.seq, Ordering::Release);
    }

    /// Incremental patch for screenplay documents when no `Character` block was added, removed,
    /// or edited: re-evaluates the dirty slice plus immediate `±1` neighbor blocks so
    /// `EmptyCharacterCue` and `OrphanParenthetical` stay exact without a full sweep.
    fn patch_script_incremental(&mut self, req: IncrementalPatchReq<'_>, old_total: usize) -> bool {
        let Some(last_script) = self.last_published.as_ref().and_then(|s| s.script.as_ref()) else {
            return false;
        };
        let total = req.job.snapshot.block_count();
        let win_start = req.delta.start_block.saturating_sub(1);
        let old_win_end = (req.delta.old_end() + 1).min(old_total);
        let new_win_end = (req.delta.new_end() + 1).min(total);
        let shift = req.delta.block_shift();

        let dict_window = self.cache.spans.eval_range_sparse_inline(
            &req.job.snapshot,
            win_start..new_win_end,
            &req.job.dict_epoch,
            |block| {
                let spans = check_block_spans_only(&block.data, &self.dict, req.ctx);
                (!spans.is_empty()).then(|| Arc::from(spans))
            },
        );
        let script_window = eval_script_lints_range(
            &req.job.snapshot,
            win_start..new_win_end,
            &last_script.speaker_canon,
        );
        if self.is_superseded(req.seq) {
            return true;
        }

        let (window_issues, window_overlay) =
            merge_sorted_block_spans(&dict_window, &script_window);
        let prev_issues = self.cache.doc_issues();
        let patched_issues =
            splice_issues_window(&prev_issues, win_start..old_win_end, shift, &window_issues);

        let (next_overlay, next_linted) = update_script_overlay_window(
            &self.cache.script_lint_overlay.load().merged_by_gen,
            &last_script.linted_blocks,
            win_start..old_win_end,
            shift,
            &window_overlay,
        );
        let next_chars =
            shift_character_indices(&last_script.character_blocks, req.delta.old_end(), shift);
        let next_canon = Arc::clone(&last_script.speaker_canon);

        let dirty_range = req.delta.start_block..req.delta.new_end().min(total);
        let (patched_map, next_ngrams) = self.update_incremental_aux(req, dirty_range);
        if self.is_superseded(req.seq) {
            return true;
        }

        self.cache
            .store_script_overlay(req.job.dict_epoch, next_overlay);
        self.publish_incremental_outputs(
            req,
            IncrementalSpellOutputs {
                patched_issues,
                patched_map,
                next_ngrams,
                script: Some(LastScriptState {
                    character_blocks: next_chars,
                    speaker_canon: next_canon,
                    linted_blocks: next_linted,
                }),
            },
        );
        true
    }

    fn update_incremental_aux(
        &self,
        req: IncrementalPatchReq<'_>,
        dirty_range: Range<usize>,
    ) -> (Option<DocumentMinimap>, Option<DocNgramModel>) {
        let total = req.job.snapshot.block_count();
        if total <= MAX_LEGACY_MINIMAP_BLOCKS {
            let prev_map = self.cache.minimap();
            let patched_map = splice_small_doc_minimap(
                &prev_map,
                req.delta,
                &req.job.snapshot,
                &self.dict,
                req.ctx,
            );
            let ngrams = self.build_bounded_ngrams(req.seq, req.job, req.ctx, total);
            (Some(patched_map), Some(ngrams))
        } else if !dirty_range.is_empty() {
            let mut next_ngrams = (*self.cache.ngrams()).clone();
            record_range_ngrams(
                &mut next_ngrams,
                &req.job.snapshot,
                dirty_range,
                &self.dict,
                req.ctx,
            );
            (None, Some(next_ngrams))
        } else {
            (None, None)
        }
    }

    /// Phase 1: Viewport blocks FIRST (< 0.5 ms) so visible red squiggles land immediately.
    fn warm_viewport(&self, seq: u64, doc_id: u64, job: &SpellJob, ctx: &CheckContext<'_>) {
        if self.is_superseded(seq) {
            return;
        }
        let before = self.cache.spans.len();
        let _ = self.cache.spans.eval_range_sparse_inline(
            &job.snapshot,
            job.viewport_blocks.clone(),
            &job.dict_epoch,
            |block| {
                let spans = check_block_spans_only(&block.data, &self.dict, ctx);
                (!spans.is_empty()).then(|| Arc::from(spans))
            },
        );
        if self.cache.spans.len() > before {
            let rev = self.cache.revision.fetch_add(1, Ordering::Release) + 1;
            self.notify_published(doc_id, rev);
        }
    }

    /// Phase 2: Single parallel `N = ceil(B / M)` pass on `BlockEvalPool::global()` reusing
    /// lock-free cached generations while assembling `DocSpellIssue`, bounded `DocNgramModel`,
    /// and small-doc `DocumentMinimap`.
    fn sweep_document(&mut self, seq: u64, doc_id: u64, job: &SpellJob, ctx: &CheckContext<'_>) {
        let total = job.snapshot.block_count();
        let Some(dict_matched) = self.collect_dict_matched_parallel(seq, job) else {
            return;
        };
        if self.is_superseded(seq) {
            return;
        }

        let (all_issues, next_overlay, next_script_state) =
            combine_sweep_results(&job.snapshot, &dict_matched);
        if self.is_superseded(seq) {
            return;
        }

        let ngrams = self.build_bounded_ngrams(seq, job, ctx, total);
        if self.is_superseded(seq) {
            return;
        }

        let minimap = if total <= MAX_LEGACY_MINIMAP_BLOCKS {
            self.build_small_doc_minimap(seq, job, ctx, total)
        } else {
            Some(DocumentMinimap::default())
        };
        let Some(minimap) = minimap else {
            return;
        };
        if self.is_superseded(seq) {
            return;
        }

        if let Some(overlay) = next_overlay {
            self.cache.store_script_overlay(job.dict_epoch, overlay);
        } else {
            self.cache.clear_script_overlay();
        }
        self.cache.doc_issues.store(Arc::new(all_issues));
        self.cache.minimap.store(Arc::new(minimap));
        self.cache.ngrams.store(Arc::new(ngrams));
        self.last_published = Some(LastSpellState {
            buffer_id: job.snapshot.buffer_id(),
            version: job.snapshot.version,
            dict_epoch: job.dict_epoch,
            block_count: total,
            script: next_script_state,
        });
        self.cache.full_sweep_count.fetch_add(1, Ordering::Release);
        let rev = self.cache.revision.fetch_add(1, Ordering::Release) + 1;
        self.notify_published(doc_id, rev);
        self.completed_seq.store(seq, Ordering::Release);
    }

    fn collect_dict_matched_parallel(
        &self,
        seq: u64,
        job: &SpellJob,
    ) -> Option<Vec<(usize, Arc<[SpellSpan]>)>> {
        let cancel = EvalCancelToken::when_neq(Arc::clone(&self.submitted_seq), seq);
        let dict = Arc::clone(&self.dict);
        let personal = Arc::clone(&job.personal);
        let session_ignore = Arc::clone(&job.session_ignore);
        let cited_authors = Arc::clone(&job.cited_authors);

        self.cache.spans.eval_all_sparse(
            job.snapshot.clone(),
            job.dict_epoch,
            cancel,
            move |block| {
                let ctx = CheckContext {
                    personal: &personal,
                    session_ignore: &session_ignore,
                    cited_authors: &cited_authors,
                };
                let spans = check_block_spans_only(&block.data, &dict, &ctx);
                (!spans.is_empty()).then(|| Arc::from(spans))
            },
        )
    }

    fn build_bounded_ngrams(
        &self,
        seq: u64,
        job: &SpellJob,
        ctx: &CheckContext<'_>,
        total: usize,
    ) -> DocNgramModel {
        let mut ngrams = DocNgramModel::default();
        if total == 0 {
            return ngrams;
        }
        let sample_range = if total <= MAX_NGRAM_SAMPLE_BLOCKS {
            0..total
        } else {
            let center = (job.viewport_blocks.start + job.viewport_blocks.end) / 2;
            let half = MAX_NGRAM_SAMPLE_BLOCKS / 2;
            let lo = center
                .saturating_sub(half)
                .min(total - MAX_NGRAM_SAMPLE_BLOCKS);
            lo..(lo + MAX_NGRAM_SAMPLE_BLOCKS)
        };
        let mut block_tokens: Vec<String> = Vec::new();
        for (offset, block) in job.snapshot.iter_blocks(sample_range).enumerate() {
            if offset % CANCEL_CHECK_INTERVAL == 0 && self.is_superseded(seq) {
                return ngrams;
            }
            block_tokens.clear();
            visit_valid_words(&block.data, &self.dict, ctx, &mut |word| {
                block_tokens.push(word.to_owned());
            });
            if !block_tokens.is_empty() {
                ngrams.record_tokens(&block_tokens);
            }
        }
        ngrams
    }

    fn build_small_doc_minimap(
        &self,
        seq: u64,
        job: &SpellJob,
        ctx: &CheckContext<'_>,
        total: usize,
    ) -> Option<DocumentMinimap> {
        let mut mini_blocks = Vec::with_capacity(total);
        for (block_idx, block) in job.snapshot.iter_blocks(0..total).enumerate() {
            if block_idx % CANCEL_CHECK_INTERVAL == 0 && self.is_superseded(seq) {
                return None;
            }
            let (_, mini_words) = check_block_spelling(&block.data, &self.dict, ctx);
            mini_blocks.push(MiniBlock {
                block_idx,
                is_heading: matches!(block.data, BlockData::Heading { .. }),
                words: Arc::from(mini_words),
            });
        }
        Some(DocumentMinimap {
            blocks: mini_blocks,
        })
    }
}

fn splice_spell_issues(
    prev: &[DocSpellIssue],
    delta: ComposedBlockDelta,
    dirty_matched: &[(usize, Arc<[SpellSpan]>)],
) -> Option<Vec<DocSpellIssue>> {
    let mut dirty_issues = Vec::new();
    for (block_idx, spans) in dirty_matched {
        push_block_issues(&mut dirty_issues, *block_idx, spans);
    }
    splice_issues_window(
        prev,
        delta.start_block..delta.old_end(),
        delta.block_shift(),
        &dirty_issues,
    )
}

fn splice_issues_window(
    prev: &[DocSpellIssue],
    old_window: Range<usize>,
    shift: isize,
    replacement: &[DocSpellIssue],
) -> Option<Vec<DocSpellIssue>> {
    let cut_lo = prev.partition_point(|it| it.block < old_window.start);
    let cut_hi = prev.partition_point(|it| it.block < old_window.end);

    if shift == 0 && prev[cut_lo..cut_hi] == replacement[..] {
        return None;
    }

    let mut out = Vec::with_capacity(cut_lo + replacement.len() + (prev.len() - cut_hi));
    out.extend_from_slice(&prev[..cut_lo]);
    out.extend_from_slice(replacement);
    for it in &prev[cut_hi..] {
        let mut shifted = it.clone();
        shifted.block = (shifted.block as isize + shift) as usize;
        out.push(shifted);
    }
    Some(out)
}

type SweepCombineOutput = (
    Vec<DocSpellIssue>,
    Option<OverlayMap>,
    Option<LastScriptState>,
);

fn combine_sweep_results(
    snapshot: &DocumentSnapshot,
    dict_matched: &[(usize, Arc<[SpellSpan]>)],
) -> SweepCombineOutput {
    if snapshot.script_block_count() == 0 {
        let mut all_issues = Vec::new();
        for (block_idx, spans) in dict_matched {
            push_block_issues(&mut all_issues, *block_idx, spans);
        }
        return (all_issues, None, None);
    }

    let sweep = scan_document_script_lints(snapshot);
    let (all_issues, overlay_entries) = merge_sorted_block_spans(dict_matched, &sweep.by_block);
    let mut merged_by_gen = HashMap::with_capacity(overlay_entries.len());
    let mut linted_blocks = Vec::with_capacity(overlay_entries.len());
    for (block_idx, generation, spans) in overlay_entries {
        merged_by_gen.insert(generation, spans);
        linted_blocks.push((block_idx, generation));
    }

    let state = LastScriptState {
        character_blocks: sweep.character_blocks,
        speaker_canon: sweep.speaker_canon,
        linted_blocks,
    };
    (all_issues, Some(merged_by_gen), Some(state))
}

type MergedWindowOutput = (Vec<DocSpellIssue>, Vec<(usize, u64, Arc<[SpellSpan]>)>);

fn merge_sorted_block_spans(
    dict_matched: &[(usize, Arc<[SpellSpan]>)],
    script_matched: &[(usize, u64, Vec<SpellSpan>)],
) -> MergedWindowOutput {
    let mut issues = Vec::new();
    let mut overlay_entries = Vec::with_capacity(script_matched.len());
    let mut di = 0usize;
    let mut si = 0usize;

    while di < dict_matched.len() || si < script_matched.len() {
        let next_dict = dict_matched.get(di).map(|(idx, _)| *idx);
        let next_script = script_matched.get(si).map(|(idx, _, _)| *idx);
        match (next_dict, next_script) {
            (Some(d_idx), Some(s_idx)) if d_idx < s_idx => {
                push_block_issues(&mut issues, d_idx, &dict_matched[di].1);
                di += 1;
            }
            (Some(d_idx), None) => {
                push_block_issues(&mut issues, d_idx, &dict_matched[di].1);
                di += 1;
            }
            (Some(d_idx), Some(s_idx)) if d_idx == s_idx => {
                let (_, generation, script_spans) = &script_matched[si];
                let merged = merge_block_spans(&dict_matched[di].1, script_spans);
                push_block_issues(&mut issues, s_idx, &merged);
                overlay_entries.push((s_idx, *generation, Arc::from(merged)));
                di += 1;
                si += 1;
            }
            (_, Some(s_idx)) => {
                let (_, generation, script_spans) = &script_matched[si];
                push_block_issues(&mut issues, s_idx, script_spans);
                overlay_entries.push((s_idx, *generation, Arc::from(script_spans.as_slice())));
                si += 1;
            }
            (None, None) => break,
        }
    }
    (issues, overlay_entries)
}

fn delta_touches_character(
    delta: ComposedBlockDelta,
    prev_character_blocks: &[usize],
    snapshot: &DocumentSnapshot,
) -> bool {
    let old_lo = prev_character_blocks.partition_point(|&idx| idx < delta.start_block);
    if prev_character_blocks
        .get(old_lo)
        .is_some_and(|&idx| idx < delta.old_end())
    {
        return true;
    }
    let new_end = delta.new_end().min(snapshot.block_count());
    snapshot
        .iter_blocks(delta.start_block..new_end)
        .any(|block| block.data.script_kind() == Some(ScriptElementKind::Character))
}

fn update_script_overlay_window(
    prev_overlay: &OverlayMap,
    prev_linted: &[(usize, u64)],
    old_window: Range<usize>,
    shift: isize,
    window_overlay: &[(usize, u64, Arc<[SpellSpan]>)],
) -> (OverlayMap, Vec<(usize, u64)>) {
    let cut_lo = prev_linted.partition_point(|(idx, _)| *idx < old_window.start);
    let cut_hi = prev_linted.partition_point(|(idx, _)| *idx < old_window.end);

    let mut next_overlay = prev_overlay.clone();
    for &(_idx, old_gen) in &prev_linted[cut_lo..cut_hi] {
        next_overlay.remove(&old_gen);
    }

    let mut next_linted =
        Vec::with_capacity(cut_lo + window_overlay.len() + (prev_linted.len() - cut_hi));
    next_linted.extend_from_slice(&prev_linted[..cut_lo]);
    for (block_idx, generation, spans) in window_overlay {
        next_overlay.insert(*generation, Arc::clone(spans));
        next_linted.push((*block_idx, *generation));
    }
    for &(idx, generation) in &prev_linted[cut_hi..] {
        next_linted.push(((idx as isize + shift) as usize, generation));
    }
    (next_overlay, next_linted)
}

fn shift_character_indices(
    prev_chars: &[usize],
    old_end: usize,
    shift: isize,
) -> Vec<usize> {
    if shift == 0 {
        return prev_chars.to_vec();
    }
    prev_chars
        .iter()
        .map(|&idx| {
            if idx >= old_end {
                (idx as isize + shift) as usize
            } else {
                idx
            }
        })
        .collect()
}

fn splice_small_doc_minimap(
    prev: &DocumentMinimap,
    delta: ComposedBlockDelta,
    snapshot: &DocumentSnapshot,
    dict: &SpellDictionary,
    ctx: &CheckContext<'_>,
) -> DocumentMinimap {
    let total = snapshot.block_count();
    let lo = delta.start_block.min(prev.blocks.len());
    let old_end = delta.old_end().min(prev.blocks.len());
    let new_end = delta.new_end().min(total);
    let shift = delta.block_shift();

    let mut blocks = Vec::with_capacity(total);
    blocks.extend_from_slice(&prev.blocks[..lo]);
    for (offset, block) in snapshot.iter_blocks(lo..new_end).enumerate() {
        let (_, mini_words) = check_block_spelling(&block.data, dict, ctx);
        blocks.push(MiniBlock {
            block_idx: lo + offset,
            is_heading: matches!(block.data, BlockData::Heading { .. }),
            words: Arc::from(mini_words),
        });
    }
    for mb in &prev.blocks[old_end..] {
        let mut shifted = mb.clone();
        shifted.block_idx = (shifted.block_idx as isize + shift) as usize;
        blocks.push(shifted);
    }
    DocumentMinimap { blocks }
}

fn record_range_ngrams(
    ngrams: &mut DocNgramModel,
    snapshot: &DocumentSnapshot,
    range: Range<usize>,
    dict: &SpellDictionary,
    ctx: &CheckContext<'_>,
) {
    let mut block_tokens: Vec<String> = Vec::new();
    for block in snapshot.iter_blocks(range) {
        block_tokens.clear();
        visit_valid_words(&block.data, dict, ctx, &mut |word| {
            block_tokens.push(word.to_owned());
        });
        if !block_tokens.is_empty() {
            ngrams.record_tokens(&block_tokens);
        }
    }
}

fn push_block_issues(out: &mut Vec<DocSpellIssue>, block_idx: usize, spans: &[SpellSpan]) {
    for sp in spans {
        out.push(DocSpellIssue {
            block: block_idx,
            raw_range: sp.raw_range.clone(),
            word: sp.word.clone(),
            kind: sp.kind,
            quick_fix: sp.quick_fix.clone(),
        });
    }
}
