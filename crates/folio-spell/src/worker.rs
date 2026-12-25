//! Dedicated parallel off-UI-thread `SpellWorker` and lock-free `SharedSpellCache` backed by
//! `folio_core::BlockEvalCache` and `folio_core::BlockEvalPool`, with block-local incremental
//! patching via `DocumentSnapshot::composed_delta_since`.

use crate::dict::{CheckContext, SpellDictionary};
use crate::ngram::DocNgramModel;
use crate::script_lints::{ScriptLintKind, SpellIssueKind, eval_script_lints_range};
use crate::tokenize::{
    MiniWord, SpellSpan, check_block_spans_only, check_block_spelling, visit_valid_words,
};
use crate::worker_patch::{
    LastScriptState, OverlayMap, combine_sweep_results, delta_touches_character,
    merge_sorted_block_spans, record_range_ngrams, shift_character_indices, splice_issues_window,
    splice_small_doc_minimap, splice_spell_issues, update_script_overlay_window,
};
use arc_swap::ArcSwap;
use folio_core::{
    BlockData, BlockEvalCache, ComposedBlockDelta, DocIndexSubscriber, DocumentEvent,
    DocumentSnapshot, EvalCancelToken,
};
use folio_core::time::{Duration, Instant};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::Condvar;
use std::sync::{Arc, Mutex, RwLock};
#[cfg(not(target_arch = "wasm32"))]
use std::thread::{self, JoinHandle};

/// Frequency (in issues) at which background Fix All checks cancellation and throttled progress.
const FIX_ALL_CANCEL_CHECK_INTERVAL: usize = 64;

/// Minimum elapsed time between throttled Fix All progress notifications after the first chunk.
const FIX_ALL_PROGRESS_INTERVAL: Duration = Duration::from_millis(25);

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
        Self::with_capacity(MIN_SPELL_CACHE_CAPACITY)
    }

    /// Creates a shared spell cache with an explicit floor capacity for the span cache.
    pub fn with_capacity(min_capacity: usize) -> Self {
        Self {
            spans: Arc::new(BlockEvalCache::new(min_capacity)),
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

/// Single precomputed spell Fix All replacement `(block_idx, raw_range, replacement)`.
pub type SpellFixAllReplacement = (usize, Range<usize>, String);

/// Request submitted to resolve `Fix All` suggestions off the UI thread against an immutable snapshot.
#[derive(Clone)]
pub struct FixAllRequest {
    pub job_id: u64,
    pub doc_id: u64,
    pub doc_version: u64,
    pub snapshot: DocumentSnapshot,
    pub issues: Vec<DocSpellIssue>,
}

/// Progress or completion notification emitted by `SpellWorker` during a background `Fix All` run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpellFixAllEvent {
    Progress {
        job_id: u64,
        completed: usize,
        total: usize,
    },
    Ready {
        job_id: u64,
        doc_id: u64,
        doc_version: u64,
        replacements: Vec<SpellFixAllReplacement>,
    },
}

/// Push callback notified with `(doc_id, revision)` immediately after spellcheck diagnostics publish.
type SpellPublishedCallback = Arc<dyn Fn(u64, u64) + Send + Sync>;

/// Push callback notified with progress and final replacements for background `Fix All` jobs.
type SpellFixAllCallback = Arc<dyn Fn(SpellFixAllEvent) + Send + Sync>;

struct FixAllWorkerJob {
    seq: u64,
    cancel_token: u64,
    req: FixAllRequest,
    personal: Arc<HashSet<String>>,
    session_ignore: Arc<HashSet<String>>,
    cited_authors: Arc<HashSet<String>>,
}

enum SpellWorkerCommand {
    Check {
        seq: u64,
        doc_id: u64,
        job: SpellJob,
    },
    FixAll(Box<FixAllWorkerJob>),
}

#[derive(Default)]
struct SpellMailboxInner {
    pending_check: Option<(u64, u64, SpellJob)>,
    pending_fix_all: Option<Box<FixAllWorkerJob>>,
    closed: bool,
}

/// Bounded O(1)-memory coalescing mailbox keeping at most one pending `Check` and one pending
/// `FixAll` job so rapid edits never accumulate historical `DocumentSnapshot`s.
struct SpellMailbox {
    inner: Mutex<SpellMailboxInner>,
    #[cfg(not(target_arch = "wasm32"))]
    cvar: Condvar,
}

impl SpellMailbox {
    fn new() -> Self {
        Self {
            inner: Mutex::new(SpellMailboxInner::default()),
            #[cfg(not(target_arch = "wasm32"))]
            cvar: Condvar::new(),
        }
    }

    fn push_check(&self, seq: u64, doc_id: u64, job: SpellJob, completed_seq: &AtomicU64) {
        let mut inner = self.inner.lock().expect("spell mailbox lock");
        if inner.closed {
            completed_seq.fetch_max(seq, Ordering::AcqRel);
            return;
        }
        if let Some((cur_seq, _, _)) = inner.pending_check.as_ref() {
            if seq > *cur_seq {
                completed_seq.fetch_max(*cur_seq, Ordering::AcqRel);
                inner.pending_check = Some((seq, doc_id, job));
            } else {
                completed_seq.fetch_max(seq, Ordering::AcqRel);
            }
        } else {
            inner.pending_check = Some((seq, doc_id, job));
        }
        #[cfg(not(target_arch = "wasm32"))]
        self.cvar.notify_one();
    }

    fn push_fix_all(&self, job: Box<FixAllWorkerJob>, completed_fix_all_seq: &AtomicU64) {
        let mut inner = self.inner.lock().expect("spell mailbox lock");
        if inner.closed {
            completed_fix_all_seq.fetch_max(job.seq, Ordering::AcqRel);
            return;
        }
        if let Some(old) = inner.pending_fix_all.as_ref() {
            if job.seq > old.seq {
                completed_fix_all_seq.fetch_max(old.seq, Ordering::AcqRel);
                inner.pending_fix_all = Some(job);
            } else {
                completed_fix_all_seq.fetch_max(job.seq, Ordering::AcqRel);
            }
        } else {
            inner.pending_fix_all = Some(job);
        }
        #[cfg(not(target_arch = "wasm32"))]
        self.cvar.notify_one();
    }

    #[cfg(target_arch = "wasm32")]
    fn try_take_next(&self) -> Option<SpellWorkerCommand> {
        let mut inner = self.inner.lock().expect("spell mailbox lock");
        if inner.closed {
            return None;
        }
        if let Some((seq, doc_id, job)) = inner.pending_check.take() {
            return Some(SpellWorkerCommand::Check { seq, doc_id, job });
        }
        if let Some(job) = inner.pending_fix_all.take() {
            return Some(SpellWorkerCommand::FixAll(job));
        }
        None
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn take_next(&self) -> Option<SpellWorkerCommand> {
        let mut inner = self.inner.lock().expect("spell mailbox lock");
        loop {
            if inner.closed {
                return None;
            }
            if let Some((seq, doc_id, job)) = inner.pending_check.take() {
                return Some(SpellWorkerCommand::Check { seq, doc_id, job });
            }
            if let Some(job) = inner.pending_fix_all.take() {
                return Some(SpellWorkerCommand::FixAll(job));
            }
            inner = self.cvar.wait(inner).expect("spell mailbox cvar");
        }
    }

    fn close(&self, completed_seq: &AtomicU64, completed_fix_all_seq: &AtomicU64) {
        let mut inner = self.inner.lock().expect("spell mailbox lock");
        inner.closed = true;
        if let Some((seq, _, _)) = inner.pending_check.take() {
            completed_seq.fetch_max(seq, Ordering::AcqRel);
        }
        if let Some(job) = inner.pending_fix_all.take() {
            completed_fix_all_seq.fetch_max(job.seq, Ordering::AcqRel);
        }
        #[cfg(not(target_arch = "wasm32"))]
        self.cvar.notify_all();
    }
}

/// Authoritative mutable submission state serialized behind `SpellWorker::submit_state` so
/// `last_event`, `enabled`, `dict_epoch`, dictionary sets, `submitted_seq`, and mailbox push
/// always advance in one total order across the UI and citation worker threads.
struct SpellSubmitState {
    enabled: bool,
    dict_epoch: u64,
    personal: Arc<HashSet<String>>,
    session_ignore: Arc<HashSet<String>>,
    cited_authors: Arc<HashSet<String>>,
    last_event: Option<(u64, DocumentSnapshot, Range<usize>)>,
}

/// Dedicated background spellcheck coordinator (`folio-spellcheck`) subscribed to
/// `DocumentIndexHub` (OS thread on native, microtask-coalesced `spawn_local` driver on `wasm32`).
pub struct SpellWorker {
    mailbox: Arc<SpellMailbox>,
    submitted_seq: Arc<AtomicU64>,
    completed_seq: Arc<AtomicU64>,
    next_fix_all_id: AtomicU64,
    submitted_fix_all_seq: Arc<AtomicU64>,
    completed_fix_all_seq: Arc<AtomicU64>,
    fix_all_cancel_seq: Arc<AtomicU64>,
    submit_state: Mutex<SpellSubmitState>,
    // Wait-free read mirrors updated strictly while holding `submit_state`.
    dict_epoch: AtomicU64,
    personal: ArcSwap<HashSet<String>>,
    session_ignore: ArcSwap<HashSet<String>>,
    cited_authors: ArcSwap<HashSet<String>>,
    on_published: Arc<RwLock<Option<SpellPublishedCallback>>>,
    on_fix_all: Arc<RwLock<Option<SpellFixAllCallback>>>,
    #[cfg(not(target_arch = "wasm32"))]
    _handle: Option<JoinHandle<()>>,
    #[cfg(target_arch = "wasm32")]
    wasm_loop: Arc<Mutex<SpellWorkerLoop>>,
    #[cfg(target_arch = "wasm32")]
    wasm_scheduled: Arc<AtomicBool>,
}

impl SpellWorker {
    /// Spawns the background spellcheck coordinator sharing `dict` and `cache`.
    pub fn spawn(dict: Arc<SpellDictionary>, cache: Arc<SharedSpellCache>) -> Self {
        let mailbox = Arc::new(SpellMailbox::new());
        let submitted_seq = Arc::new(AtomicU64::new(0));
        let completed_seq = Arc::new(AtomicU64::new(0));
        let submitted_fix_all_seq = Arc::new(AtomicU64::new(0));
        let completed_fix_all_seq = Arc::new(AtomicU64::new(0));
        let fix_all_cancel_seq = Arc::new(AtomicU64::new(0));
        let on_published: Arc<RwLock<Option<SpellPublishedCallback>>> =
            Arc::new(RwLock::new(None));
        let on_fix_all: Arc<RwLock<Option<SpellFixAllCallback>>> = Arc::new(RwLock::new(None));
        let worker_loop = SpellWorkerLoop {
            #[cfg(not(target_arch = "wasm32"))]
            mailbox: Arc::clone(&mailbox),
            dict,
            cache,
            submitted_seq: Arc::clone(&submitted_seq),
            completed_seq: Arc::clone(&completed_seq),
            completed_fix_all_seq: Arc::clone(&completed_fix_all_seq),
            fix_all_cancel_seq: Arc::clone(&fix_all_cancel_seq),
            on_published: Arc::clone(&on_published),
            on_fix_all: Arc::clone(&on_fix_all),
            last_published: None,
        };

        #[cfg(not(target_arch = "wasm32"))]
        let handle = thread::Builder::new()
            .name("folio-spellcheck".into())
            .spawn(move || worker_loop.run())
            .expect("failed to spawn spellcheck worker");

        let empty_personal = Arc::new(HashSet::new());
        let empty_ignore = Arc::new(HashSet::new());
        let empty_authors = Arc::new(HashSet::new());
        Self {
            mailbox,
            submitted_seq,
            completed_seq,
            next_fix_all_id: AtomicU64::new(0),
            submitted_fix_all_seq,
            completed_fix_all_seq,
            fix_all_cancel_seq,
            submit_state: Mutex::new(SpellSubmitState {
                enabled: true,
                dict_epoch: 1,
                personal: Arc::clone(&empty_personal),
                session_ignore: Arc::clone(&empty_ignore),
                cited_authors: Arc::clone(&empty_authors),
                last_event: None,
            }),
            dict_epoch: AtomicU64::new(1),
            personal: ArcSwap::new(empty_personal),
            session_ignore: ArcSwap::new(empty_ignore),
            cited_authors: ArcSwap::new(empty_authors),
            on_published,
            on_fix_all,
            #[cfg(not(target_arch = "wasm32"))]
            _handle: Some(handle),
            #[cfg(target_arch = "wasm32")]
            wasm_loop: Arc::new(Mutex::new(worker_loop)),
            #[cfg(target_arch = "wasm32")]
            wasm_scheduled: Arc::new(AtomicBool::new(false)),
        }
    }

    #[cfg(target_arch = "wasm32")]
    fn schedule_wasm_drain(&self) {
        if self.wasm_scheduled.swap(true, Ordering::AcqRel) {
            return;
        }
        let mailbox = Arc::clone(&self.mailbox);
        let worker_loop = Arc::clone(&self.wasm_loop);
        let scheduled = Arc::clone(&self.wasm_scheduled);
        wasm_bindgen_futures::spawn_local(async move {
            loop {
                if let Some(cmd) = mailbox.try_take_next() {
                    let mut guard = worker_loop
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    guard.run_command(cmd);
                    continue;
                }
                scheduled.store(false, Ordering::Release);
                let has_more = {
                    let inner = mailbox.inner.lock().expect("spell mailbox lock");
                    !inner.closed
                        && (inner.pending_check.is_some() || inner.pending_fix_all.is_some())
                };
                if has_more && !scheduled.swap(true, Ordering::AcqRel) {
                    continue;
                }
                break;
            }
        });
    }

    /// Registers a push callback fired with `(doc_id, revision)` right after `SharedSpellCache` publishes.
    pub fn set_on_published(&self, cb: Arc<dyn Fn(u64, u64) + Send + Sync>) {
        if let Ok(mut guard) = self.on_published.write() {
            *guard = Some(cb);
        }
    }

    /// Registers a push callback notified with background `Fix All` progress and completion batches.
    pub fn set_on_fix_all_event(&self, cb: Arc<dyn Fn(SpellFixAllEvent) + Send + Sync>) {
        if let Ok(mut guard) = self.on_fix_all.write() {
            *guard = Some(cb);
        }
    }

    /// Allocates a monotonic `job_id` for a new `FixAllRequest`.
    pub fn next_fix_all_job_id(&self) -> u64 {
        self.next_fix_all_id.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// Submits a background `Fix All` job, superseding any earlier in-flight `Fix All` run.
    pub fn submit_fix_all(&self, req: FixAllRequest) {
        let state = self.submit_state.lock().expect("spell submit_state lock");
        let cancel_token = self.fix_all_cancel_seq.fetch_add(1, Ordering::AcqRel) + 1;
        let seq = self.submitted_fix_all_seq.fetch_add(1, Ordering::AcqRel) + 1;
        self.mailbox.push_fix_all(
            Box::new(FixAllWorkerJob {
                seq,
                cancel_token,
                req,
                personal: Arc::clone(&state.personal),
                session_ignore: Arc::clone(&state.session_ignore),
                cited_authors: Arc::clone(&state.cited_authors),
            }),
            &self.completed_fix_all_seq,
        );
        #[cfg(target_arch = "wasm32")]
        self.schedule_wasm_drain();
    }

    /// Immediately cancels any in-flight or queued background `Fix All` job.
    pub fn cancel_fix_all(&self) {
        self.fix_all_cancel_seq.fetch_add(1, Ordering::AcqRel);
    }

    /// Submits a new snapshot job, superseding any queued older jobs.
    pub fn submit(&self, job: SpellJob) {
        let _guard = self.submit_state.lock().expect("spell submit_state lock");
        self.enqueue_raw_check_locked(0, job);
    }

    fn enqueue_raw_check_locked(&self, doc_id: u64, job: SpellJob) {
        let seq = self.submitted_seq.fetch_add(1, Ordering::AcqRel) + 1;
        self.mailbox
            .push_check(seq, doc_id, job, &self.completed_seq);
        #[cfg(target_arch = "wasm32")]
        self.schedule_wasm_drain();
    }

    fn enqueue_last_event_locked(&self, state: &SpellSubmitState) {
        if let Some((doc_id, snapshot, viewport_blocks)) = state.last_event.clone() {
            self.enqueue_raw_check_locked(
                doc_id,
                SpellJob {
                    snapshot,
                    viewport_blocks,
                    dict_epoch: state.dict_epoch,
                    personal: Arc::clone(&state.personal),
                    session_ignore: Arc::clone(&state.session_ignore),
                    cited_authors: Arc::clone(&state.cited_authors),
                    enabled: state.enabled,
                },
            );
        }
    }

    /// Returns `true` while any submitted snapshot or background `Fix All` job has not yet completed.
    pub fn has_pending_work(&self) -> bool {
        let check_pending = self.completed_seq.load(Ordering::Acquire)
            < self.submitted_seq.load(Ordering::Acquire);
        let fix_all_pending = self.completed_fix_all_seq.load(Ordering::Acquire)
            < self.submitted_fix_all_seq.load(Ordering::Acquire);
        check_pending || fix_all_pending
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
        let mut state = self.submit_state.lock().expect("spell submit_state lock");
        if state.enabled != enabled {
            state.enabled = enabled;
            self.enqueue_last_event_locked(&state);
        }
    }

    /// Replaces the personal dictionary set, bumps `dict_epoch`, and re-evaluates the held snapshot.
    pub fn set_personal(&self, personal: Arc<HashSet<String>>) {
        let mut state = self.submit_state.lock().expect("spell submit_state lock");
        if *state.personal != *personal {
            state.personal = Arc::clone(&personal);
            state.dict_epoch += 1;
            self.personal.store(personal);
            self.dict_epoch.store(state.dict_epoch, Ordering::Release);
            self.enqueue_last_event_locked(&state);
        }
    }

    /// Replaces the session-ignored word set, bumps `dict_epoch`, and re-evaluates the held snapshot.
    pub fn set_session_ignore(&self, ignore: Arc<HashSet<String>>) {
        let mut state = self.submit_state.lock().expect("spell submit_state lock");
        if *state.session_ignore != *ignore {
            state.session_ignore = Arc::clone(&ignore);
            state.dict_epoch += 1;
            self.session_ignore.store(ignore);
            self.dict_epoch.store(state.dict_epoch, Ordering::Release);
            self.enqueue_last_event_locked(&state);
        }
    }

    /// Replaces the cited-author surname set only if `doc_id` is still the active document held by
    /// `SpellWorker`, keeping `dict_epoch` and submission serialized atomically.
    pub fn set_cited_authors_for_doc(&self, doc_id: u64, authors: Arc<HashSet<String>>) {
        let mut state = self.submit_state.lock().expect("spell submit_state lock");
        let is_active_doc = state
            .last_event
            .as_ref()
            .is_some_and(|(held_doc, _, _)| *held_doc == doc_id);
        if !is_active_doc || *state.cited_authors == *authors {
            return;
        }
        state.cited_authors = Arc::clone(&authors);
        state.dict_epoch += 1;
        self.cited_authors.store(authors);
        self.dict_epoch.store(state.dict_epoch, Ordering::Release);
        self.enqueue_last_event_locked(&state);
    }

    /// Replaces the cited-author surname set unconditionally, bumps `dict_epoch` only if changed,
    /// and re-evaluates the held snapshot.
    pub fn set_cited_authors(&self, authors: Arc<HashSet<String>>) {
        let mut state = self.submit_state.lock().expect("spell submit_state lock");
        if *state.cited_authors != *authors {
            state.cited_authors = Arc::clone(&authors);
            state.dict_epoch += 1;
            self.cited_authors.store(authors);
            self.dict_epoch.store(state.dict_epoch, Ordering::Release);
            self.enqueue_last_event_locked(&state);
        }
    }
}

impl DocIndexSubscriber for SpellWorker {
    fn on_document_event(&self, event: &DocumentEvent) {
        if !event.is_active {
            return;
        }
        let mut state = self.submit_state.lock().expect("spell submit_state lock");
        let version_or_doc_changed = state.last_event.as_ref().is_some_and(|(prev_doc, prev_snap, _)| {
            *prev_doc != event.doc_id || prev_snap.version != event.snapshot.version
        });
        state.last_event = Some((
            event.doc_id,
            event.snapshot.clone(),
            event.viewport_blocks.clone(),
        ));
        if version_or_doc_changed {
            self.cancel_fix_all();
        }
        self.enqueue_last_event_locked(&state);
    }
}

impl Drop for SpellWorker {
    fn drop(&mut self) {
        self.submitted_seq.fetch_add(1, Ordering::AcqRel);
        self.fix_all_cancel_seq.fetch_add(1, Ordering::AcqRel);
        self.mailbox
            .close(&self.completed_seq, &self.completed_fix_all_seq);
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(handle) = self._handle.take() {
            let _ = handle.join();
        }
    }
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
    populated_dirty_spans: bool,
}

struct SpellWorkerLoop {
    #[cfg(not(target_arch = "wasm32"))]
    mailbox: Arc<SpellMailbox>,
    dict: Arc<SpellDictionary>,
    cache: Arc<SharedSpellCache>,
    submitted_seq: Arc<AtomicU64>,
    completed_seq: Arc<AtomicU64>,
    completed_fix_all_seq: Arc<AtomicU64>,
    fix_all_cancel_seq: Arc<AtomicU64>,
    on_published: Arc<RwLock<Option<SpellPublishedCallback>>>,
    on_fix_all: Arc<RwLock<Option<SpellFixAllCallback>>>,
    last_published: Option<LastSpellState>,
}

impl SpellWorkerLoop {
    fn run_command(&mut self, next: SpellWorkerCommand) {
        match next {
            SpellWorkerCommand::Check { seq, doc_id, job } => {
                let outcome = catch_unwind(AssertUnwindSafe(|| {
                    self.process_job(seq, doc_id, job);
                }));
                if outcome.is_err() {
                    self.last_published = None;
                    self.completed_seq.fetch_max(seq, Ordering::AcqRel);
                }
            }
            SpellWorkerCommand::FixAll(job) => {
                let seq = job.seq;
                let outcome = catch_unwind(AssertUnwindSafe(|| {
                    self.process_fix_all(*job);
                }));
                if outcome.is_err() {
                    self.completed_fix_all_seq.fetch_max(seq, Ordering::AcqRel);
                }
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn run(mut self) {
        while let Some(next) = self.mailbox.take_next() {
            self.run_command(next);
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

    fn notify_fix_all(&self, event: SpellFixAllEvent) {
        let cb = self.on_fix_all.read().ok().and_then(|g| g.clone());
        if let Some(cb) = cb {
            cb(event);
        }
    }

    fn process_fix_all(&self, job: FixAllWorkerJob) {
        let cancel =
            EvalCancelToken::when_neq(Arc::clone(&self.fix_all_cancel_seq), job.cancel_token);
        if cancel.is_cancelled() {
            self.completed_fix_all_seq
                .fetch_max(job.seq, Ordering::AcqRel);
            return;
        }

        let ctx = CheckContext {
            personal: &job.personal,
            session_ignore: &job.session_ignore,
            cited_authors: &job.cited_authors,
        };
        let total = job.req.issues.len();
        let block_count = job.req.snapshot.block_count();
        let mut replacements: Vec<SpellFixAllReplacement> = Vec::new();
        let mut word_cache: HashMap<&str, Option<String>> = HashMap::new();
        let mut last_progress = Instant::now();

        for (processed, issue) in job.req.issues.iter().rev().enumerate() {
            if processed > 0 && processed % FIX_ALL_CANCEL_CHECK_INTERVAL == 0 {
                if cancel.is_cancelled() {
                    self.completed_fix_all_seq
                        .fetch_max(job.seq, Ordering::AcqRel);
                    return;
                }
                if processed == FIX_ALL_CANCEL_CHECK_INTERVAL
                    || last_progress.elapsed() >= FIX_ALL_PROGRESS_INTERVAL
                {
                    self.notify_fix_all(SpellFixAllEvent::Progress {
                        job_id: job.req.job_id,
                        completed: processed,
                        total,
                    });
                    last_progress = Instant::now();
                }
            }

            if issue.block >= block_count {
                continue;
            }
            let block_text = job.req.snapshot.block(issue.block).data.editable_text();
            if block_text.get(issue.raw_range.clone()) != Some(issue.word.as_str()) {
                continue;
            }
            let replacement = match issue.kind {
                SpellIssueKind::ScriptLint(_) => issue.quick_fix.clone(),
                SpellIssueKind::Spelling => word_cache
                    .entry(issue.word.as_str())
                    .or_insert_with(|| self.dict.suggest(&issue.word, 1, &ctx).into_iter().next())
                    .clone(),
            };
            if let Some(repl) = replacement {
                replacements.push((issue.block, issue.raw_range.clone(), repl));
            }
        }

        if !cancel.is_cancelled() {
            self.notify_fix_all(SpellFixAllEvent::Ready {
                job_id: job.req.job_id,
                doc_id: job.req.doc_id,
                doc_version: job.req.doc_version,
                replacements,
            });
        }
        self.completed_fix_all_seq
            .fetch_max(job.seq, Ordering::AcqRel);
    }

    fn process_job(&mut self, seq: u64, doc_id: u64, job: SpellJob) {
        if self.is_superseded(seq) {
            self.completed_seq.fetch_max(seq, Ordering::AcqRel);
            return;
        }
        if !job.enabled || (self.dict.is_empty() && job.snapshot.script_block_count() == 0) {
            self.last_published = None;
            let rev = self.cache.clear_outputs();
            self.notify_published(doc_id, rev);
            self.completed_seq.fetch_max(seq, Ordering::AcqRel);
            return;
        }

        let cancel = EvalCancelToken::when_neq(Arc::clone(&self.submitted_seq), seq);
        let Some(spans_reset) = self.cache.spans.prepare_epoch_if_active(
            job.dict_epoch,
            job.snapshot.block_count(),
            &cancel,
        ) else {
            self.completed_seq.fetch_max(seq, Ordering::AcqRel);
            return;
        };
        if spans_reset {
            self.last_published = None;
        }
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
            self.completed_seq.fetch_max(seq, Ordering::AcqRel);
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
            self.completed_seq.fetch_max(seq, Ordering::AcqRel);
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
                if block.transclusion_id.is_some() {
                    return None;
                }
                let spans = check_block_spans_only(&block.data, &self.dict, ctx);
                (!spans.is_empty()).then(|| Arc::from(spans))
            },
        );
        if self.is_superseded(seq) {
            return true;
        }

        let prev_issues = self.cache.doc_issues();
        let patched_issues = splice_spell_issues(&prev_issues, delta, &dirty_matched);
        let (patched_map, next_ngrams) = self.update_incremental_aux(req, dirty_range, old_total);
        if self.is_superseded(seq) {
            return true;
        }

        let populated_dirty_spans = !dirty_matched.is_empty();
        self.publish_incremental_outputs(
            req,
            IncrementalSpellOutputs {
                patched_issues,
                patched_map,
                next_ngrams,
                script: None,
                populated_dirty_spans,
            },
        );
        true
    }

    fn publish_incremental_outputs(
        &mut self,
        req: IncrementalPatchReq<'_>,
        out: IncrementalSpellOutputs,
    ) {
        let has_visible_change = out.patched_issues.is_some() || out.populated_dirty_spans;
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
        if has_visible_change {
            self.notify_published(req.doc_id, rev);
        }
        self.completed_seq.fetch_max(req.seq, Ordering::AcqRel);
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
                if block.transclusion_id.is_some() {
                    return None;
                }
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
        let populated_dirty_spans = window_issues
            .iter()
            .any(|issue| dirty_range.contains(&issue.block));
        let (patched_map, next_ngrams) = self.update_incremental_aux(req, dirty_range, old_total);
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
                populated_dirty_spans,
            },
        );
        true
    }

    fn update_incremental_aux(
        &self,
        req: IncrementalPatchReq<'_>,
        dirty_range: Range<usize>,
        old_total: usize,
    ) -> (Option<DocumentMinimap>, Option<DocNgramModel>) {
        let total = req.job.snapshot.block_count();
        let next_ngrams = if !dirty_range.is_empty() {
            let mut ngrams = (*self.cache.ngrams()).clone();
            record_range_ngrams(
                &mut ngrams,
                &req.job.snapshot,
                dirty_range,
                &self.dict,
                req.ctx,
            );
            Some(ngrams)
        } else {
            None
        };
        let was_small = old_total <= MAX_LEGACY_MINIMAP_BLOCKS;
        let is_small = total <= MAX_LEGACY_MINIMAP_BLOCKS;
        let patched_map = match (was_small, is_small) {
            (true, true) => {
                let prev_map = self.cache.minimap();
                if prev_map.blocks.len() == old_total {
                    Some(splice_small_doc_minimap(
                        &prev_map,
                        req.delta,
                        &req.job.snapshot,
                        &self.dict,
                        req.ctx,
                    ))
                } else {
                    self.build_small_doc_minimap(req.seq, req.job, req.ctx, total)
                }
            }
            (false, true) => self.build_small_doc_minimap(req.seq, req.job, req.ctx, total),
            (true, false) => Some(DocumentMinimap::default()),
            (false, false) => None,
        };
        (patched_map, next_ngrams)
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
                if block.transclusion_id.is_some() {
                    return None;
                }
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

        let cancel = EvalCancelToken::when_neq(Arc::clone(&self.submitted_seq), seq);
        let Some((all_issues, next_overlay, next_script_state)) =
            combine_sweep_results(&job.snapshot, &dict_matched, &cancel)
        else {
            return;
        };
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
        self.completed_seq.fetch_max(seq, Ordering::AcqRel);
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
                if block.transclusion_id.is_some() {
                    return None;
                }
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
