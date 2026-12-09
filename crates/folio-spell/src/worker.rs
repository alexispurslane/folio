//! Dedicated off-UI-thread `SpellWorker` and `SharedSpellCache` keyed by
//! `(block_generation, dict_epoch)` with viewport-first scheduling, document minimap
//! snapshot generation, and incremental n-gram learning.

use crate::dict::{CheckContext, SpellDictionary};
use crate::ngram::DocNgramModel;
use crate::tokenize::{MiniWord, SpellSpan, check_block_spelling, tokenize_prose_block};
use arc_swap::ArcSwap;
use crossbeam_channel::{Sender, unbounded};
use folio_core::{BlockData, DocumentSnapshot};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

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

#[derive(Clone)]
struct CachedBlockSpell {
    dict_epoch: u64,
    spans: Arc<[SpellSpan]>,
    minimap_words: Arc<[MiniWord]>,
    valid_words: Arc<[String]>,
}

/// Shared cache of per-block spellcheck spans, minimap pills, flat document issue index,
/// and per-document n-gram model updated asynchronously by `SpellWorker`.
pub struct SharedSpellCache {
    blocks: Mutex<HashMap<u64, CachedBlockSpell>>,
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
            blocks: Mutex::new(HashMap::new()),
            doc_issues: ArcSwap::from_pointee(Vec::new()),
            minimap: ArcSwap::from_pointee(DocumentMinimap::default()),
            ngrams: ArcSwap::from_pointee(DocNgramModel::default()),
            revision: AtomicU64::new(0),
        }
    }

    /// Returns cached `SpellSpan`s for `generation` if checked at `dict_epoch`.
    pub fn block_spans(&self, generation: u64, dict_epoch: u64) -> Option<Arc<[SpellSpan]>> {
        let guard = self.blocks.lock().expect("spell cache lock");
        guard
            .get(&generation)
            .filter(|e| e.dict_epoch == dict_epoch)
            .map(|e| Arc::clone(&e.spans))
    }

    /// Returns the ordered list of all misspelled words in the latest checked document snapshot.
    pub fn doc_issues(&self) -> Arc<Vec<DocSpellIssue>> {
        self.doc_issues.load_full()
    }

    /// Returns the latest zoomed-out document minimap snapshot.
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

    fn get_cached(&self, generation: u64, dict_epoch: u64) -> Option<CachedBlockSpell> {
        let guard = self.blocks.lock().expect("spell cache lock");
        guard
            .get(&generation)
            .filter(|e| e.dict_epoch == dict_epoch)
            .cloned()
    }

    fn insert_cached(&self, generation: u64, entry: CachedBlockSpell) {
        let mut guard = self.blocks.lock().expect("spell cache lock");
        if guard.len() >= 16_384 && !guard.contains_key(&generation) {
            // Simple bounded cap keeping memory strictly predictable on multi-book sessions.
            guard.clear();
        }
        guard.insert(generation, entry);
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
    submitted_seq: AtomicU64,
    completed_seq: Arc<AtomicU64>,
    _handle: Option<JoinHandle<()>>,
}

impl SpellWorker {
    /// Spawns the background spellcheck worker sharing `dict` and `cache`.
    pub fn spawn(dict: Arc<SpellDictionary>, cache: Arc<SharedSpellCache>) -> Self {
        let (job_tx, job_rx) = unbounded::<(u64, SpellJob)>();
        let completed_seq = Arc::new(AtomicU64::new(0));
        let completed_bg = Arc::clone(&completed_seq);

        let handle = thread::Builder::new()
            .name("folio-spellcheck".into())
            .spawn(move || {
                while let Ok((mut seq, mut job)) = job_rx.recv() {
                    // Coalesce queued jobs so rapid typing only checks the newest snapshot.
                    while let Ok((newer_seq, newer_job)) = job_rx.try_recv() {
                        seq = newer_seq;
                        job = newer_job;
                    }

                    if !job.enabled || dict.is_empty() {
                        cache.clear_outputs();
                        completed_bg.store(seq, Ordering::Release);
                        continue;
                    }

                    let ctx = CheckContext {
                        personal: &job.personal,
                        session_ignore: &job.session_ignore,
                        cited_authors: &job.cited_authors,
                    };

                    let total = job.snapshot.block_count();
                    let vp_start = job.viewport_blocks.start.min(total);
                    let vp_end = job.viewport_blocks.end.min(total);

                    // Phase 1: Viewport blocks FIRST (< 0.5 ms) so visible red squiggles land immediately.
                    let mut viewport_updated = false;
                    for block_idx in vp_start..vp_end {
                        if !job_rx.is_empty() {
                            break;
                        }
                        let block = job.snapshot.block(block_idx);
                        if cache.get_cached(block.generation, job.dict_epoch).is_none() {
                            let entry =
                                compute_block_entry(&block.data, job.dict_epoch, &dict, &ctx);
                            cache.insert_cached(block.generation, entry);
                            viewport_updated = true;
                        }
                    }
                    if viewport_updated {
                        cache.revision.fetch_add(1, Ordering::Release);
                    }

                    if !job_rx.is_empty() {
                        continue;
                    }

                    // Phase 2: Full-document sweep reusing cached generations while assembling
                    // the ordered DocSpellIssue list, zoomed-out DocumentMinimap, and DocNgramModel.
                    let mut all_issues = Vec::new();
                    let mut mini_blocks = Vec::with_capacity(total);
                    let mut ngrams = DocNgramModel::default();
                    let mut aborted = false;

                    for block_idx in 0..total {
                        if block_idx % 64 == 0 && !job_rx.is_empty() {
                            aborted = true;
                            break;
                        }
                        let block = job.snapshot.block(block_idx);
                        let entry = match cache.get_cached(block.generation, job.dict_epoch) {
                            Some(hit) => hit,
                            None => {
                                let built =
                                    compute_block_entry(&block.data, job.dict_epoch, &dict, &ctx);
                                cache.insert_cached(block.generation, built.clone());
                                built
                            }
                        };

                        for sp in entry.spans.iter() {
                            all_issues.push(DocSpellIssue {
                                block: block_idx,
                                raw_range: sp.raw_range.clone(),
                                word: sp.word.clone(),
                            });
                        }
                        if !entry.valid_words.is_empty() {
                            ngrams.record_tokens(entry.valid_words.as_ref());
                        }
                        mini_blocks.push(MiniBlock {
                            block_idx,
                            is_heading: matches!(block.data, BlockData::Heading { .. }),
                            words: entry.minimap_words,
                        });
                    }

                    if !aborted {
                        cache.doc_issues.store(Arc::new(all_issues));
                        cache.minimap.store(Arc::new(DocumentMinimap {
                            blocks: mini_blocks,
                        }));
                        cache.ngrams.store(Arc::new(ngrams));
                        cache.revision.fetch_add(1, Ordering::Release);
                        completed_bg.store(seq, Ordering::Release);
                    }
                }
            })
            .expect("failed to spawn spellcheck worker");

        Self {
            job_tx,
            submitted_seq: AtomicU64::new(0),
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

fn compute_block_entry(
    data: &BlockData,
    dict_epoch: u64,
    dict: &SpellDictionary,
    ctx: &CheckContext<'_>,
) -> CachedBlockSpell {
    let (spans, minimap_words) = check_block_spelling(data, dict, ctx);
    let tokens = tokenize_prose_block(data);
    let valid_words: Vec<String> = tokens
        .into_iter()
        .filter(|t| dict.check_word(&t.text, ctx))
        .map(|t| t.text)
        .collect();
    CachedBlockSpell {
        dict_epoch,
        spans: Arc::from(spans),
        minimap_words: Arc::from(minimap_words),
        valid_words: Arc::from(valid_words),
    }
}
