//! Dedicated parallel off-UI-thread `SpellWorker` and lock-free `SharedSpellCache` backed by
//! `folio_core::BlockEvalCache` and `folio_core::BlockEvalPool`, with block-local incremental
//! patching via `DocumentSnapshot::composed_delta_since`.

use crate::dict::{CheckContext, SpellDictionary};
use crate::ngram::DocNgramModel;
use crate::tokenize::{
    MiniWord, SpellSpan, check_block_spans_only, check_block_spelling, visit_valid_words,
};
use arc_swap::ArcSwap;
use crossbeam_channel::{Receiver, Sender, unbounded};
use folio_core::{
    BlockData, BlockEvalCache, ComposedBlockDelta, DocIndexSubscriber, DocumentEvent,
    DocumentSnapshot, EvalCancelToken,
};
use std::collections::HashSet;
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

/// One misspelled word located in the full document, used by Next/Prev navigation and Fix All.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocSpellIssue {
    pub block: usize,
    pub raw_range: Range<usize>,
    pub word: String,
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

/// Lock-free shared cache of per-block spellcheck spans, flat document issue index,
/// and per-document n-gram model updated asynchronously by `SpellWorker`.
pub struct SharedSpellCache {
    spans: Arc<BlockEvalCache<u64, Option<Arc<[SpellSpan]>>>>,
    empty_spans: Arc<[SpellSpan]>,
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

    fn clear_outputs(&self) -> u64 {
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

#[derive(Clone, Copy)]
struct LastSpellState {
    buffer_id: u64,
    version: u64,
    dict_epoch: u64,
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
        if !job.enabled || self.dict.is_empty() {
            self.last_published = None;
            let rev = self.cache.clear_outputs();
            self.completed_seq.store(seq, Ordering::Release);
            self.notify_published(doc_id, rev);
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
        let Some(last) = self.last_published else {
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

        let total = job.snapshot.block_count();
        let (patched_map, next_ngrams) = if total <= MAX_LEGACY_MINIMAP_BLOCKS {
            let prev_map = self.cache.minimap();
            let patched_map =
                splice_small_doc_minimap(&prev_map, delta, &job.snapshot, &self.dict, ctx);
            let ngrams = self.build_bounded_ngrams(seq, job, ctx, total);
            (Some(patched_map), Some(ngrams))
        } else if !dirty_range.is_empty() {
            let mut next_ngrams = (*self.cache.ngrams()).clone();
            record_range_ngrams(
                &mut next_ngrams,
                &job.snapshot,
                dirty_range,
                &self.dict,
                ctx,
            );
            (None, Some(next_ngrams))
        } else {
            (None, None)
        };
        if self.is_superseded(seq) {
            return true;
        }

        if let Some(issues) = patched_issues {
            self.cache.doc_issues.store(Arc::new(issues));
        }
        if let Some(map) = patched_map {
            self.cache.minimap.store(Arc::new(map));
        }
        if let Some(ngrams) = next_ngrams {
            self.cache.ngrams.store(Arc::new(ngrams));
        }

        self.last_published = Some(LastSpellState {
            buffer_id: job.snapshot.buffer_id(),
            version: job.snapshot.version,
            dict_epoch: job.dict_epoch,
        });
        self.cache
            .incremental_patch_count
            .fetch_add(1, Ordering::Release);
        let rev = self.cache.revision.fetch_add(1, Ordering::Release) + 1;
        self.completed_seq.store(seq, Ordering::Release);
        self.notify_published(doc_id, rev);
        true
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
        let Some(all_issues) = self.collect_issues_parallel(seq, job) else {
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

        self.cache.doc_issues.store(Arc::new(all_issues));
        self.cache.minimap.store(Arc::new(minimap));
        self.cache.ngrams.store(Arc::new(ngrams));
        self.last_published = Some(LastSpellState {
            buffer_id: job.snapshot.buffer_id(),
            version: job.snapshot.version,
            dict_epoch: job.dict_epoch,
        });
        self.cache.full_sweep_count.fetch_add(1, Ordering::Release);
        let rev = self.cache.revision.fetch_add(1, Ordering::Release) + 1;
        self.completed_seq.store(seq, Ordering::Release);
        self.notify_published(doc_id, rev);
    }

    fn collect_issues_parallel(&self, seq: u64, job: &SpellJob) -> Option<Vec<DocSpellIssue>> {
        let cancel = EvalCancelToken::when_neq(Arc::clone(&self.submitted_seq), seq);
        let dict = Arc::clone(&self.dict);
        let personal = Arc::clone(&job.personal);
        let session_ignore = Arc::clone(&job.session_ignore);
        let cited_authors = Arc::clone(&job.cited_authors);

        let matched = self.cache.spans.eval_all_sparse(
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
        )?;

        let mut all_issues = Vec::new();
        for (block_idx, spans) in matched {
            push_block_issues(&mut all_issues, block_idx, &spans);
        }
        Some(all_issues)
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
    let lo = delta.start_block;
    let old_end = delta.old_end();
    let shift = delta.block_shift();

    let cut_lo = prev.partition_point(|it| it.block < lo);
    let cut_hi = prev.partition_point(|it| it.block < old_end);

    let mut dirty_issues = Vec::new();
    for (block_idx, spans) in dirty_matched {
        push_block_issues(&mut dirty_issues, *block_idx, spans);
    }

    if shift == 0 && prev[cut_lo..cut_hi] == dirty_issues[..] {
        return None;
    }

    let mut out = Vec::with_capacity(cut_lo + dirty_issues.len() + (prev.len() - cut_hi));
    out.extend_from_slice(&prev[..cut_lo]);
    out.extend(dirty_issues);
    for it in &prev[cut_hi..] {
        let mut shifted = it.clone();
        shifted.block = (shifted.block as isize + shift) as usize;
        out.push(shifted);
    }
    Some(out)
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
        });
    }
}
