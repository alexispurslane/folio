//! Dedicated parallel off-UI-thread `SpellWorker` and `SharedSpellCache` keyed by
//! `(block_generation, dict_epoch)` with viewport-first scheduling, lock-free shared reads,
//! parallel multi-core document sweeps, and bounded n-gram learning.

use crate::dict::{CheckContext, SpellDictionary};
use crate::ngram::DocNgramModel;
use crate::tokenize::{
    MiniWord, SpellSpan, check_block_spans_only, check_block_spelling, visit_valid_words,
};
use arc_swap::ArcSwap;
use crossbeam_channel::{Receiver, Sender, unbounded};
use folio_core::{BlockData, DocumentSnapshot};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::thread::{self, JoinHandle};

/// Maximum block count that populates the legacy eager `DocumentMinimap` snapshot.
/// Larger manuscripts render via `UnifiedDocumentMap`'s virtualized `BlockSumTree` + `doc_issues`.
const MAX_LEGACY_MINIMAP_BLOCKS: usize = 1_024;

/// Maximum blocks sampled around the viewport when building the per-document `DocNgramModel`.
const MAX_NGRAM_SAMPLE_BLOCKS: usize = 1_024;

/// Upper bound on cached per-generation block span entries (holds a 650k+ block manuscript
/// without cache-clear thrashing).
const MAX_CACHED_SPELL_BLOCKS: usize = 750_000;

/// Blocks processed per parallel worker chunk in Phase 2 sweeps.
const SWEEP_CHUNK_BLOCKS: usize = 4_096;

/// Frequency (in blocks) at which parallel sweep workers check for job superseding.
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

#[derive(Default)]
struct SpanCacheTable {
    dict_epoch: u64,
    /// `None` means the block was checked and had zero misspellings (zero heap allocation).
    by_gen: HashMap<u64, Option<Arc<[SpellSpan]>>>,
}

/// Shared cache of per-block spellcheck spans, flat document issue index,
/// and per-document n-gram model updated asynchronously by `SpellWorker`.
pub struct SharedSpellCache {
    spans: RwLock<SpanCacheTable>,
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
            spans: RwLock::new(SpanCacheTable::default()),
            empty_spans: Arc::from([]),
            doc_issues: ArcSwap::from_pointee(Vec::new()),
            minimap: ArcSwap::from_pointee(DocumentMinimap::default()),
            ngrams: ArcSwap::from_pointee(DocNgramModel::default()),
            revision: AtomicU64::new(0),
        }
    }

    /// Returns cached `SpellSpan`s for `generation` if checked at `dict_epoch`.
    pub fn block_spans(&self, generation: u64, dict_epoch: u64) -> Option<Arc<[SpellSpan]>> {
        let guard = self.spans.read().expect("spell cache read lock");
        if guard.dict_epoch != dict_epoch {
            return None;
        }
        guard.by_gen.get(&generation).map(|entry| {
            entry
                .as_ref()
                .map_or_else(|| Arc::clone(&self.empty_spans), Arc::clone)
        })
    }

    /// Returns the ordered list of all misspelled words in the latest checked document snapshot.
    pub fn doc_issues(&self) -> Arc<Vec<DocSpellIssue>> {
        self.doc_issues.load_full()
    }

    /// Returns the latest zoomed-out document minimap snapshot (populated for documents up to
    /// `8,192` blocks; larger documents use virtualized `BlockSumTree` + `doc_issues` directly).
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

    fn ensure_epoch(&self, dict_epoch: u64) {
        {
            let guard = self.spans.read().expect("spell cache read lock");
            if guard.dict_epoch == dict_epoch {
                return;
            }
        }
        let mut guard = self.spans.write().expect("spell cache write lock");
        if guard.dict_epoch != dict_epoch {
            guard.dict_epoch = dict_epoch;
            guard.by_gen.clear();
        }
    }

    fn insert_batch(&self, dict_epoch: u64, entries: Vec<(u64, Option<Arc<[SpellSpan]>>)>) {
        if entries.is_empty() {
            return;
        }
        let mut guard = self.spans.write().expect("spell cache write lock");
        if guard.dict_epoch != dict_epoch {
            guard.dict_epoch = dict_epoch;
            guard.by_gen.clear();
        }
        if guard.by_gen.len() + entries.len() > MAX_CACHED_SPELL_BLOCKS {
            guard.by_gen.clear();
        }
        for (generation, spans) in entries {
            guard.by_gen.insert(generation, spans);
        }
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

/// Dedicated background spellcheck worker thread (`folio-spellcheck`).
pub struct SpellWorker {
    job_tx: Sender<(u64, SpellJob)>,
    submitted_seq: Arc<AtomicU64>,
    completed_seq: Arc<AtomicU64>,
    _handle: Option<JoinHandle<()>>,
}

impl SpellWorker {
    /// Spawns the background spellcheck worker sharing `dict` and `cache`.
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

type SpanCacheEntry = (u64, Option<Arc<[SpellSpan]>>);
type ChunkCachePartition = (Vec<DocSpellIssue>, Vec<(usize, u64)>);

struct ChunkSweepOutput {
    issues: Vec<DocSpellIssue>,
    new_entries: Vec<SpanCacheEntry>,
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

        self.cache.ensure_epoch(job.dict_epoch);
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
        let total = job.snapshot.block_count();
        let vp_start = job.viewport_blocks.start.min(total);
        let vp_end = job.viewport_blocks.end.min(total);
        if vp_start >= vp_end {
            return;
        }

        let mut new_entries = Vec::new();
        for (offset, block) in job.snapshot.iter_blocks(vp_start..vp_end).enumerate() {
            if offset % 16 == 0 && self.is_superseded(seq) {
                return;
            }
            if self
                .cache
                .block_spans(block.generation, job.dict_epoch)
                .is_none()
            {
                let spans = check_block_spans_only(&block.data, &self.dict, ctx);
                let stored = (!spans.is_empty()).then(|| Arc::from(spans));
                new_entries.push((block.generation, stored));
            }
        }
        if !new_entries.is_empty() {
            self.cache.insert_batch(job.dict_epoch, new_entries);
            self.cache.revision.fetch_add(1, Ordering::Release);
        }
    }

    /// Phase 2: Parallel full-document sweep reusing cached generations while assembling
    /// the ordered `DocSpellIssue` list, bounded `DocNgramModel`, and small-doc `DocumentMinimap`.
    fn sweep_document(&self, seq: u64, job: &SpellJob, ctx: &CheckContext<'_>) {
        let total = job.snapshot.block_count();
        let Some(all_issues) = self.collect_issues_parallel(seq, job, ctx, total) else {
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

    fn collect_issues_parallel(
        &self,
        seq: u64,
        job: &SpellJob,
        ctx: &CheckContext<'_>,
        total: usize,
    ) -> Option<Vec<DocSpellIssue>> {
        if total == 0 {
            return Some(Vec::new());
        }
        let max_workers = thread::available_parallelism()
            .map(usize::from)
            .unwrap_or(4)
            .clamp(1, 16);
        let worker_count = max_workers.min(total.div_ceil(SWEEP_CHUNK_BLOCKS).max(1));

        let mut all_issues = Vec::new();
        let mut cursor = 0usize;
        while cursor < total {
            if self.is_superseded(seq) {
                return None;
            }
            let wave_chunks = build_wave_chunks(cursor, total, worker_count);
            cursor = wave_chunks.last().map_or(total, |r| r.end);

            let wave_results = self.run_sweep_wave(seq, job, ctx, &wave_chunks)?;
            let mut batch_entries = Vec::new();
            for chunk_out in wave_results {
                all_issues.extend(chunk_out.issues);
                batch_entries.extend(chunk_out.new_entries);
            }
            if !batch_entries.is_empty() {
                self.cache.insert_batch(job.dict_epoch, batch_entries);
            }
        }
        Some(all_issues)
    }

    fn run_sweep_wave(
        &self,
        seq: u64,
        job: &SpellJob,
        ctx: &CheckContext<'_>,
        chunks: &[Range<usize>],
    ) -> Option<Vec<ChunkSweepOutput>> {
        if chunks.len() == 1 {
            return self
                .sweep_chunk(seq, job, ctx, chunks[0].clone())
                .map(|out| vec![out]);
        }
        let outputs: Vec<Option<ChunkSweepOutput>> = thread::scope(|scope| {
            let handles: Vec<_> = chunks
                .iter()
                .map(|range| {
                    let range = range.clone();
                    scope.spawn(move || self.sweep_chunk(seq, job, ctx, range))
                })
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().ok().flatten())
                .collect()
        });
        outputs.into_iter().collect()
    }

    fn sweep_chunk(
        &self,
        seq: u64,
        job: &SpellJob,
        ctx: &CheckContext<'_>,
        range: Range<usize>,
    ) -> Option<ChunkSweepOutput> {
        let (mut issues, misses) = self.partition_cached_chunk(seq, job, range)?;
        if misses.is_empty() {
            return Some(ChunkSweepOutput {
                issues,
                new_entries: Vec::new(),
            });
        }

        let mut new_entries = Vec::with_capacity(misses.len());
        let mut miss_issues = Vec::new();
        for (i, (block_idx, generation)) in misses.into_iter().enumerate() {
            if i % CANCEL_CHECK_INTERVAL == 0 && self.is_superseded(seq) {
                return None;
            }
            let block = job.snapshot.block(block_idx);
            let spans = check_block_spans_only(&block.data, &self.dict, ctx);
            if spans.is_empty() {
                new_entries.push((generation, None));
            } else {
                let arc_spans: Arc<[SpellSpan]> = Arc::from(spans);
                push_block_issues(&mut miss_issues, block_idx, &arc_spans);
                new_entries.push((generation, Some(arc_spans)));
            }
        }

        if issues.is_empty() {
            issues = miss_issues;
        } else if !miss_issues.is_empty() {
            issues.extend(miss_issues);
            issues.sort_by_key(|it| (it.block, it.raw_range.start));
        }

        Some(ChunkSweepOutput {
            issues,
            new_entries,
        })
    }

    fn partition_cached_chunk(
        &self,
        seq: u64,
        job: &SpellJob,
        range: Range<usize>,
    ) -> Option<ChunkCachePartition> {
        let mut issues = Vec::new();
        let mut misses = Vec::new();
        let guard = self.cache.spans.read().expect("spell cache read lock");
        let epoch_ok = guard.dict_epoch == job.dict_epoch;

        for (offset, block) in job.snapshot.iter_blocks(range.clone()).enumerate() {
            if offset % CANCEL_CHECK_INTERVAL == 0 && self.is_superseded(seq) {
                return None;
            }
            let block_idx = range.start + offset;
            let cached = epoch_ok
                .then(|| guard.by_gen.get(&block.generation))
                .flatten();
            match cached {
                Some(Some(spans)) => push_block_issues(&mut issues, block_idx, spans),
                Some(None) => {}
                None => misses.push((block_idx, block.generation)),
            }
        }
        Some((issues, misses))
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

fn build_wave_chunks(start: usize, total: usize, worker_count: usize) -> Vec<Range<usize>> {
    let mut chunks = Vec::with_capacity(worker_count);
    let mut pos = start;
    for _ in 0..worker_count {
        if pos >= total {
            break;
        }
        let end = (pos + SWEEP_CHUNK_BLOCKS).min(total);
        chunks.push(pos..end);
        pos = end;
    }
    chunks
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
