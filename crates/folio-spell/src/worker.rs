//! Dedicated parallel off-UI-thread `SpellWorker` and lock-free `SharedSpellCache` backed by
//! `folio_core::BlockEvalCache` and `folio_core::BlockEvalPool`.

use crate::dict::{CheckContext, SpellDictionary};
use crate::ngram::DocNgramModel;
use crate::tokenize::{
    MiniWord, SpellSpan, check_block_spans_only, check_block_spelling, visit_valid_words,
};
use arc_swap::ArcSwap;
use crossbeam_channel::{Receiver, Sender, unbounded};
use folio_core::{BlockData, BlockEvalCache, DocumentSnapshot, EvalCancelToken};
use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::{self, JoinHandle};

/// Maximum block count that populates the legacy eager `DocumentMinimap` snapshot.
/// Larger manuscripts render via `UnifiedDocumentMap`'s virtualized `BlockSumTree` + `doc_issues`.
const MAX_LEGACY_MINIMAP_BLOCKS: usize = 1_024;

/// Maximum blocks sampled around the viewport when building the per-document `DocNgramModel`.
const MAX_NGRAM_SAMPLE_BLOCKS: usize = 1_024;

/// Minimum floor capacity for the lock-free spellcheck span cache (grows automatically on larger files).
const MIN_SPELL_CACHE_CAPACITY: usize = 65_536;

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

    /// Verifies underlying lock-free cache invariants on demand.
    pub fn check_invariants(&self) {
        self.spans.check_invariants();
    }

    fn clear_outputs(&self) {
        self.doc_issues.store(Arc::new(Vec::new()));
        self.minimap.store(Arc::new(DocumentMinimap::default()));
        self.ngrams.store(Arc::new(DocNgramModel::default()));
        self.revision.fetch_add(1, Ordering::Release);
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

/// Dedicated background spellcheck coordinator thread (`folio-spellcheck`).
pub struct SpellWorker {
    job_tx: Sender<(u64, SpellJob)>,
    submitted_seq: Arc<AtomicU64>,
    completed_seq: Arc<AtomicU64>,
    _handle: Option<JoinHandle<()>>,
}

impl SpellWorker {
    /// Spawns the background spellcheck coordinator sharing `dict` and `cache`.
    pub fn spawn(dict: Arc<SpellDictionary>, cache: Arc<SharedSpellCache>) -> Self {
        let (job_tx, job_rx) = unbounded::<(u64, SpellJob)>();
        let submitted_seq = Arc::new(AtomicU64::new(0));
        let completed_seq = Arc::new(AtomicU64::new(0));
        let worker_loop = SpellWorkerLoop {
            job_rx,
            dict,
            cache,
            submitted_seq: Arc::clone(&submitted_seq),
            completed_seq: Arc::clone(&completed_seq),
        };

        let handle = thread::Builder::new()
            .name("folio-spellcheck".into())
            .spawn(move || worker_loop.run())
            .expect("failed to spawn spellcheck worker");

        Self {
            job_tx,
            submitted_seq,
            completed_seq,
            _handle: Some(handle),
        }
    }

    /// Submits a new snapshot job, superseding any queued older jobs.
    pub fn submit(&self, job: SpellJob) {
        let seq = self.submitted_seq.fetch_add(1, Ordering::AcqRel) + 1;
        let _ = self.job_tx.send((seq, job));
    }

    /// Returns `true` while any submitted snapshot has not yet published its outputs.
    pub fn has_pending_work(&self) -> bool {
        self.completed_seq.load(Ordering::Acquire) < self.submitted_seq.load(Ordering::Acquire)
    }
}

struct SpellWorkerLoop {
    job_rx: Receiver<(u64, SpellJob)>,
    dict: Arc<SpellDictionary>,
    cache: Arc<SharedSpellCache>,
    submitted_seq: Arc<AtomicU64>,
    completed_seq: Arc<AtomicU64>,
}

impl SpellWorkerLoop {
    fn run(self) {
        while let Ok((mut seq, mut job)) = self.job_rx.recv() {
            // Coalesce queued jobs so rapid typing only checks the newest snapshot.
            while let Ok((newer_seq, newer_job)) = self.job_rx.try_recv() {
                seq = newer_seq;
                job = newer_job;
            }
            self.process_job(seq, job);
        }
    }

    fn is_superseded(&self, seq: u64) -> bool {
        self.submitted_seq.load(Ordering::Acquire) != seq
    }

    fn process_job(&self, seq: u64, job: SpellJob) {
        if !job.enabled || self.dict.is_empty() {
            self.cache.clear_outputs();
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

        self.warm_viewport(seq, &job, &ctx);
        if self.is_superseded(seq) {
            return;
        }

        self.sweep_document(seq, &job, &ctx);
    }

    /// Phase 1: Viewport blocks FIRST (< 0.5 ms) so visible red squiggles land immediately.
    fn warm_viewport(&self, seq: u64, job: &SpellJob, ctx: &CheckContext<'_>) {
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
            self.cache.revision.fetch_add(1, Ordering::Release);
        }
    }

    /// Phase 2: Single parallel `N = ceil(B / M)` pass on `BlockEvalPool::global()` reusing
    /// lock-free cached generations while assembling `DocSpellIssue`, bounded `DocNgramModel`,
    /// and small-doc `DocumentMinimap`.
    fn sweep_document(&self, seq: u64, job: &SpellJob, ctx: &CheckContext<'_>) {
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
        self.cache.revision.fetch_add(1, Ordering::Release);
        self.completed_seq.store(seq, Ordering::Release);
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

fn push_block_issues(out: &mut Vec<DocSpellIssue>, block_idx: usize, spans: &[SpellSpan]) {
    for sp in spans {
        out.push(DocSpellIssue {
            block: block_idx,
            raw_range: sp.raw_range.clone(),
            word: sp.word.clone(),
        });
    }
}
