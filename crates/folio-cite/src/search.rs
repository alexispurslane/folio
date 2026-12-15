//! Lock-free `nucleo-matcher` fuzzy search index over synced Firefox bookmarks and archived
//! browser history with bookmark, frecency, and cited-in-document ranking boosts.
//!
//! Uses an immutable `Arc<CitationIndexBase>` plus a lightweight `Arc<CitationIndexOverlay>` so
//! incremental mutations (`with_added_entry`, `with_patched_key`, `with_updated_doc_usages`,
//! `with_removed_url`, `with_removed_domain`) never deep-clone 50,000+ base entries, and runs
//! fuzzy queries over large archives in parallel on `folio_core::BlockEvalPool::global()` with
//! thread-local `Matcher` reuse.

use crate::enrich::ManualCitationLink;
use crate::filter::{domain_matches, normalize_domain};
use crate::model::{BookmarkCitation, LibraryFilter, MetadataUpdate, SourceKind};
use crate::store::build_manual_citation_record_with;
use chrono::Utc;
use folio_core::BlockEvalPool;
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

/// Minimum base entry count before `search_filtered` fans out across `BlockEvalPool::global()`.
const PARALLEL_SEARCH_THRESHOLD: usize = 10_000;

thread_local! {
    static THREAD_MATCHER: RefCell<(Matcher, Vec<char>)> =
        RefCell::new((Matcher::new(Config::DEFAULT), Vec::with_capacity(256)));
}

/// One ranked fuzzy autocomplete or library search result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    pub index: usize,
    pub cite_key: String,
    pub title: String,
    pub url: String,
    pub domain: String,
    pub folder: String,
    pub used_in_docs: Vec<String>,
    pub is_bookmark: bool,
    pub visit_count: u32,
    pub last_visit_secs: i64,
    pub source: SourceKind,
    pub score: u32,
}

#[derive(Debug, Clone)]
struct IndexedEntry {
    entry: BookmarkCitation,
    haystack: String,
    boost: u32,
}

impl IndexedEntry {
    fn new(entry: BookmarkCitation, now_secs: i64) -> Self {
        let haystack = build_haystack(&entry);
        let boost = compute_entry_boost(&entry, now_secs);
        Self {
            entry,
            haystack,
            boost,
        }
    }
}

#[derive(Debug, Default)]
struct CitationIndexBase {
    entries: Vec<BookmarkCitation>,
    /// O(1) lock-free lookup table mapping `cite_key -> index in entries`.
    by_key: HashMap<String, usize>,
    /// O(1) lock-free lookup table mapping trailing-slash-normalized `url -> index in entries`.
    by_url: HashMap<String, usize>,
    /// Pre-concatenated searchable haystacks (`title + url + authors + container + doi + folder + tags`).
    haystacks: Vec<String>,
    /// Precomputed ranking boost per item (cited + bookmark + frecency/recency).
    boosts: Vec<u32>,
}

#[derive(Debug, Clone, Default)]
struct CitationIndexOverlay {
    /// Patched or usage-updated base entries keyed by base index.
    overrides: HashMap<usize, Arc<IndexedEntry>>,
    /// Base indices hidden by `with_removed_url` or `with_removed_domain`.
    removed: HashSet<usize>,
    /// Incrementally added entries appended after `base`.
    added: Vec<Arc<IndexedEntry>>,
    added_by_key: HashMap<String, usize>,
    added_by_url: HashMap<String, usize>,
    /// Reverse index `doc_tag -> set of cite_keys` so `with_updated_doc_usages` runs in O(K).
    by_doc_tag: HashMap<String, HashSet<String>>,
    bookmarks_count: usize,
    history_count: usize,
}

impl CitationIndexOverlay {
    fn record_doc_tags(&mut self, entry: &BookmarkCitation) {
        for tag in &entry.used_in_docs {
            self.by_doc_tag
                .entry(tag.clone())
                .or_default()
                .insert(entry.cite_key.clone());
        }
    }

    fn unrecord_doc_tags(&mut self, entry: &BookmarkCitation) {
        for tag in &entry.used_in_docs {
            if let Some(set) = self.by_doc_tag.get_mut(tag) {
                set.remove(&entry.cite_key);
                if set.is_empty() {
                    self.by_doc_tag.remove(tag);
                }
            }
        }
    }

    fn adjust_counts(&mut self, entry: &BookmarkCitation, add: bool) {
        if entry.is_bookmark {
            if add {
                self.bookmarks_count += 1;
            } else {
                self.bookmarks_count = self.bookmarks_count.saturating_sub(1);
            }
        }
        if matches!(entry.source, SourceKind::History | SourceKind::Both) {
            if add {
                self.history_count += 1;
            } else {
                self.history_count = self.history_count.saturating_sub(1);
            }
        }
    }

    fn rebuild_added_maps(&mut self) {
        self.added_by_key.clear();
        self.added_by_url.clear();
        for (idx, item) in self.added.iter().enumerate() {
            self.added_by_key.insert(item.entry.cite_key.clone(), idx);
            self.added_by_url
                .entry(normalize_url_key(&item.entry.url))
                .or_insert(idx);
        }
    }
}

/// Immutable in-memory search snapshot suitable for zero-lock swapping via `ArcSwap`.
#[derive(Debug, Clone, Default)]
pub struct CitationSearchIndex {
    base: Arc<CitationIndexBase>,
    overlay: Arc<CitationIndexOverlay>,
}

impl CitationSearchIndex {
    /// Builds an immutable search index from `entries`, pre-sorted by cited status,
    /// bookmark flag, and frecency so empty-query views show the highest-signal entries first.
    pub fn build(mut entries: Vec<BookmarkCitation>) -> Self {
        let now_secs = Utc::now().timestamp();
        entries.sort_by(compare_entries_canonical);

        let mut overlay = CitationIndexOverlay::default();
        let mut by_key = HashMap::with_capacity(entries.len());
        let mut by_url = HashMap::with_capacity(entries.len());
        let mut haystacks = Vec::with_capacity(entries.len());
        let mut boosts = Vec::with_capacity(entries.len());

        for (idx, e) in entries.iter().enumerate() {
            overlay.adjust_counts(e, true);
            overlay.record_doc_tags(e);
            by_key.insert(e.cite_key.clone(), idx);
            by_url.entry(normalize_url_key(&e.url)).or_insert(idx);
            haystacks.push(build_haystack(e));
            boosts.push(compute_entry_boost(e, now_secs));
        }

        Self {
            base: Arc::new(CitationIndexBase {
                entries,
                by_key,
                by_url,
                haystacks,
                boosts,
            }),
            overlay: Arc::new(overlay),
        }
    }

    fn base_entry(&self, idx: usize) -> Option<&BookmarkCitation> {
        if self.overlay.removed.contains(&idx) {
            return None;
        }
        self.overlay
            .overrides
            .get(&idx)
            .map(|o| &o.entry)
            .or_else(|| self.base.entries.get(idx))
    }

    fn entry_at(&self, index: usize) -> Option<&BookmarkCitation> {
        if index < self.base.entries.len() {
            self.base_entry(index)
        } else {
            self.overlay
                .added
                .get(index - self.base.entries.len())
                .map(|a| &a.entry)
        }
    }

    /// O(1) lock-free citation lookup by `cite_key`.
    pub fn get_by_key(&self, cite_key: &str) -> Option<&BookmarkCitation> {
        if let Some(&a_idx) = self.overlay.added_by_key.get(cite_key) {
            return self.overlay.added.get(a_idx).map(|a| &a.entry);
        }
        let &idx = self.base.by_key.get(cite_key)?;
        self.base_entry(idx)
    }

    /// O(1) lock-free citation lookup by URL (ignoring leading/trailing whitespace and trailing `/`).
    pub fn get_by_url(&self, url: &str) -> Option<&BookmarkCitation> {
        let key = normalize_url_key(url);
        if let Some(&a_idx) = self.overlay.added_by_url.get(&key) {
            return self.overlay.added.get(a_idx).map(|a| &a.entry);
        }
        let &idx = self.base.by_url.get(&key)?;
        self.base_entry(idx)
    }

    /// Returns a `SearchHit` for an exact URL already present in the library, if any.
    pub fn hit_by_url(&self, url: &str) -> Option<SearchHit> {
        let key = normalize_url_key(url);
        if let Some(&a_idx) = self.overlay.added_by_url.get(&key) {
            let item = self.overlay.added.get(a_idx)?;
            return Some(hit_from_entry(
                self.base.entries.len() + a_idx,
                &item.entry,
                u32::MAX,
            ));
        }
        let &idx = self.base.by_url.get(&key)?;
        let entry = self.base_entry(idx)?;
        Some(hit_from_entry(idx, entry, u32::MAX))
    }

    /// Builds a new `BookmarkCitation` for a manually typed/pasted link with an O(1) collision-free
    /// `cite_key` probe against the live index (zero full-library key set copies on keystrokes).
    pub fn build_manual_record(&self, link: &ManualCitationLink) -> BookmarkCitation {
        build_manual_citation_record_with(link, |k| self.get_by_key(k).is_some())
    }

    /// Returns all currently indexed `cite_key` values for collision-free key generation.
    pub fn existing_keys(&self) -> HashSet<String> {
        let mut keys = HashSet::with_capacity(self.len());
        for (idx, e) in self.base.entries.iter().enumerate() {
            if !self.overlay.removed.contains(&idx) {
                keys.insert(e.cite_key.clone());
            }
        }
        for item in &self.overlay.added {
            keys.insert(item.entry.cite_key.clone());
        }
        keys
    }

    /// Returns a new snapshot sharing `base` with `entry` inserted in the lightweight overlay
    /// (or untouched if its key or URL already exists).
    pub fn with_added_entry(&self, entry: BookmarkCitation) -> Self {
        let url_key = normalize_url_key(&entry.url);
        if self.get_by_key(&entry.cite_key).is_some() || self.get_by_url(&entry.url).is_some() {
            return self.clone();
        }
        let now_secs = Utc::now().timestamp();
        let mut next_overlay = (*self.overlay).clone();
        let a_idx = next_overlay.added.len();
        next_overlay.adjust_counts(&entry, true);
        next_overlay.record_doc_tags(&entry);
        next_overlay.added_by_key.insert(entry.cite_key.clone(), a_idx);
        next_overlay.added_by_url.insert(url_key, a_idx);
        next_overlay
            .added
            .push(Arc::new(IndexedEntry::new(entry, now_secs)));
        Self {
            base: Arc::clone(&self.base),
            overlay: Arc::new(next_overlay),
        }
    }

    /// Builds a map containing only the requested `cite_keys` with zero SQLite access.
    pub fn collect_by_keys<'a>(
        &self,
        keys: impl IntoIterator<Item = &'a str>,
    ) -> HashMap<String, BookmarkCitation> {
        let mut out = HashMap::new();
        for key in keys {
            if !out.contains_key(key)
                && let Some(cite) = self.get_by_key(key)
            {
                out.insert(key.to_owned(), cite.clone());
            }
        }
        out
    }

    /// Returns a new snapshot sharing `base` with `patch` applied to one `cite_key` in O(1).
    pub fn with_patched_key(&self, cite_key: &str, patch: &MetadataUpdate) -> Option<Self> {
        let now_secs = Utc::now().timestamp();
        if let Some(&a_idx) = self.overlay.added_by_key.get(cite_key) {
            let mut next_overlay = (*self.overlay).clone();
            let mut entry = next_overlay.added[a_idx].entry.clone();
            entry.apply_patch(patch);
            next_overlay.added[a_idx] = Arc::new(IndexedEntry::new(entry, now_secs));
            return Some(Self {
                base: Arc::clone(&self.base),
                overlay: Arc::new(next_overlay),
            });
        }
        let &idx = self.base.by_key.get(cite_key)?;
        if self.overlay.removed.contains(&idx) {
            return None;
        }
        let mut entry = self.base_entry(idx)?.clone();
        entry.apply_patch(patch);
        let mut next_overlay = (*self.overlay).clone();
        next_overlay
            .overrides
            .insert(idx, Arc::new(IndexedEntry::new(entry, now_secs)));
        Some(Self {
            base: Arc::clone(&self.base),
            overlay: Arc::new(next_overlay),
        })
    }

    /// Returns a new index snapshot omitting any entry whose exact URL matches `url`.
    pub fn with_removed_url(&self, url: &str) -> Self {
        let trimmed = url.trim();
        self.with_removed_where(|e| e.url == trimmed)
    }

    /// Returns a new index snapshot omitting every entry matching `domain_or_url` (or its subdomains).
    pub fn with_removed_domain(&self, domain_or_url: &str) -> Self {
        let dom = normalize_domain(domain_or_url);
        if dom.is_empty() {
            return self.clone();
        }
        self.with_removed_where(|e| domain_matches(&e.url, &dom))
    }

    fn with_removed_where(&self, pred: impl Fn(&BookmarkCitation) -> bool) -> Self {
        let mut base_to_remove = Vec::new();
        for idx in 0..self.base.entries.len() {
            if let Some(e) = self.base_entry(idx)
                && pred(e)
            {
                base_to_remove.push(idx);
            }
        }
        let any_added_removed = self.overlay.added.iter().any(|item| pred(&item.entry));
        if base_to_remove.is_empty() && !any_added_removed {
            return self.clone();
        }

        let mut next_overlay = (*self.overlay).clone();
        for idx in base_to_remove {
            if let Some(e) = self.base_entry(idx) {
                next_overlay.adjust_counts(e, false);
                next_overlay.unrecord_doc_tags(e);
            }
            next_overlay.overrides.remove(&idx);
            next_overlay.removed.insert(idx);
        }
        if any_added_removed {
            let mut kept_added = Vec::with_capacity(next_overlay.added.len());
            for item in std::mem::take(&mut next_overlay.added) {
                if pred(&item.entry) {
                    next_overlay.adjust_counts(&item.entry, false);
                    next_overlay.unrecord_doc_tags(&item.entry);
                } else {
                    kept_added.push(item);
                }
            }
            next_overlay.added = kept_added;
            next_overlay.rebuild_added_maps();
        }
        Self {
            base: Arc::clone(&self.base),
            overlay: Arc::new(next_overlay),
        }
    }

    fn compute_doc_usage_diff<'a>(
        &self,
        overlay: &CitationIndexOverlay,
        doc_tag: &str,
        cited_keys: &'a HashSet<String>,
    ) -> (Vec<&'a String>, Vec<String>) {
        let prev_keys = overlay.by_doc_tag.get(doc_tag);
        let to_add: Vec<&'a String> = cited_keys
            .iter()
            .filter(|k| {
                !prev_keys.is_some_and(|p| p.contains(*k)) && self.get_by_key(k).is_some()
            })
            .collect();
        let to_remove: Vec<String> = prev_keys
            .into_iter()
            .flat_map(|p| p.iter())
            .filter(|k| !cited_keys.contains(*k))
            .cloned()
            .collect();
        (to_add, to_remove)
    }

    fn apply_doc_usage_diff(
        &self,
        next_overlay: &mut CitationIndexOverlay,
        doc_tag: &str,
        diff: (&[&String], &[String]),
        now_secs: i64,
    ) {
        let (to_add, to_remove) = diff;
        for key in to_add {
            self.mutate_usage_in_overlay(
                next_overlay,
                UsageMutation {
                    cite_key: key,
                    doc_tag,
                    add: true,
                    now_secs,
                },
            );
        }
        for key in to_remove {
            self.mutate_usage_in_overlay(
                next_overlay,
                UsageMutation {
                    cite_key: key,
                    doc_tag,
                    add: false,
                    now_secs,
                },
            );
        }

        let tag_set = next_overlay
            .by_doc_tag
            .entry(doc_tag.to_owned())
            .or_default();
        for key in to_add {
            tag_set.insert((*key).clone());
        }
        for key in to_remove {
            tag_set.remove(key);
        }
        if tag_set.is_empty() {
            next_overlay.by_doc_tag.remove(doc_tag);
        }
    }

    /// Returns a new snapshot sharing `base` with `used_in_docs` updated for `doc_tag` in O(K)
    /// where K is the number of citations added to or removed from `doc_tag`.
    pub fn with_updated_doc_usages(&self, doc_tag: &str, cited_keys: &HashSet<String>) -> Self {
        let (to_add, to_remove) = self.compute_doc_usage_diff(&self.overlay, doc_tag, cited_keys);
        if to_add.is_empty() && to_remove.is_empty() {
            return self.clone();
        }
        let now_secs = Utc::now().timestamp();
        let mut next_overlay = (*self.overlay).clone();
        self.apply_doc_usage_diff(
            &mut next_overlay,
            doc_tag,
            (&to_add, &to_remove),
            now_secs,
        );
        Self {
            base: Arc::clone(&self.base),
            overlay: Arc::new(next_overlay),
        }
    }

    /// Applies multiple `(doc_tag, cited_keys)` usage updates in at most one overlay clone.
    pub fn with_updated_doc_usages_batch(&self, batches: &[(String, HashSet<String>)]) -> Self {
        if batches.is_empty() {
            return self.clone();
        }
        let now_secs = Utc::now().timestamp();
        let mut next_overlay: Option<CitationIndexOverlay> = None;
        for (doc_tag, cited_keys) in batches {
            let current_overlay = next_overlay.as_ref().unwrap_or(self.overlay.as_ref());
            let (to_add, to_remove) =
                self.compute_doc_usage_diff(current_overlay, doc_tag, cited_keys);
            if to_add.is_empty() && to_remove.is_empty() {
                continue;
            }
            let ov = next_overlay.get_or_insert_with(|| (*self.overlay).clone());
            self.apply_doc_usage_diff(ov, doc_tag, (&to_add, &to_remove), now_secs);
        }
        match next_overlay {
            Some(ov) => Self {
                base: Arc::clone(&self.base),
                overlay: Arc::new(ov),
            },
            None => self.clone(),
        }
    }

    fn mutate_usage_in_overlay(
        &self,
        next_overlay: &mut CitationIndexOverlay,
        req: UsageMutation<'_>,
    ) {
        let apply = |entry: &mut BookmarkCitation| {
            let had = entry.used_in_docs.iter().any(|d| d == req.doc_tag);
            if req.add && !had {
                entry.used_in_docs.push(req.doc_tag.to_owned());
                entry.used_in_docs.sort();
            } else if !req.add && had {
                entry.used_in_docs.retain(|d| d != req.doc_tag);
            }
        };

        if let Some(&a_idx) = next_overlay.added_by_key.get(req.cite_key) {
            let mut entry = next_overlay.added[a_idx].entry.clone();
            apply(&mut entry);
            next_overlay.added[a_idx] = Arc::new(IndexedEntry::new(entry, req.now_secs));
            return;
        }
        if let Some(&idx) = self.base.by_key.get(req.cite_key)
            && !next_overlay.removed.contains(&idx)
            && let Some(cur) = next_overlay
                .overrides
                .get(&idx)
                .map(|o| &o.entry)
                .or_else(|| self.base.entries.get(idx))
        {
            let mut entry = cur.clone();
            apply(&mut entry);
            next_overlay
                .overrides
                .insert(idx, Arc::new(IndexedEntry::new(entry, req.now_secs)));
        }
    }

    pub fn len(&self) -> usize {
        self.base
            .entries
            .len()
            .saturating_sub(self.overlay.removed.len())
            + self.overlay.added.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn bookmarks_count(&self) -> usize {
        self.overlay.bookmarks_count
    }

    pub fn history_count(&self) -> usize {
        self.overlay.history_count
    }

    /// Returns references to all live entries in index order (excluding removed entries, applying
    /// overrides, and including incrementally added entries).
    pub fn entries(&self) -> Vec<&BookmarkCitation> {
        let mut out = Vec::with_capacity(self.len());
        for idx in 0..self.base.entries.len() {
            if let Some(e) = self.base_entry(idx) {
                out.push(e);
            }
        }
        for item in &self.overlay.added {
            out.push(&item.entry);
        }
        out
    }

    /// Fuzzy-searches all archived entries (bookmarks + history) with ranking boosts.
    pub fn search(&self, query: &str, limit: usize) -> Vec<SearchHit> {
        self.search_filtered(query, LibraryFilter::All, limit)
    }

    /// Fuzzy-searches entries matching `filter` (`All`, `Bookmarks`, `History`) with thread-local
    /// `Matcher` reuse, bounded min-heap selection, and parallel chunking on large archives.
    pub fn search_filtered(
        &self,
        query: &str,
        filter: LibraryFilter,
        limit: usize,
    ) -> Vec<SearchHit> {
        if limit == 0 || self.is_empty() {
            return Vec::new();
        }

        let trimmed = query.trim();
        if trimmed.is_empty() {
            return self.empty_query_hits(filter, limit);
        }

        let pattern = Pattern::parse(trimmed, CaseMatching::Ignore, Normalization::Smart);
        let pool = BlockEvalPool::global();
        let mut top: BinaryHeap<(Reverse<u32>, usize)> = BinaryHeap::with_capacity(limit + 1);

        if self.base.entries.len() >= PARALLEL_SEARCH_THRESHOLD && pool.worker_count() > 1 {
            let ranges =
                BlockEvalPool::partition_blocks(self.base.entries.len(), pool.worker_count());
            let base = Arc::clone(&self.base);
            let overlay = Arc::clone(&self.overlay);
            let pattern_arc = Arc::new(pattern.clone());
            let chunk_heaps = pool.map_parallel(ranges, move |range| {
                score_base_range(
                    &base,
                    &overlay,
                    range,
                    ScoreQuery {
                        pattern: &pattern_arc,
                        filter,
                        limit,
                    },
                )
            });
            for chunk in chunk_heaps {
                for (score, idx) in chunk {
                    push_top_k(&mut top, limit, score, idx);
                }
            }
        } else {
            let chunk = score_base_range(
                &self.base,
                &self.overlay,
                0..self.base.entries.len(),
                ScoreQuery {
                    pattern: &pattern,
                    filter,
                    limit,
                },
            );
            for (score, idx) in chunk {
                push_top_k(&mut top, limit, score, idx);
            }
        }

        if !self.overlay.added.is_empty() {
            let added_hits = score_added_slice(
                &self.overlay.added,
                self.base.entries.len(),
                ScoreQuery {
                    pattern: &pattern,
                    filter,
                    limit,
                },
            );
            for (score, idx) in added_hits {
                push_top_k(&mut top, limit, score, idx);
            }
        }

        let mut ranked: Vec<(u32, usize)> = top
            .into_iter()
            .map(|(Reverse(score), idx)| (score, idx))
            .collect();
        ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

        ranked
            .into_iter()
            .filter_map(|(score, index)| {
                self.entry_at(index)
                    .map(|e| hit_from_entry(index, e, score))
            })
            .collect()
    }

    fn empty_query_hits(&self, filter: LibraryFilter, limit: usize) -> Vec<SearchHit> {
        let mut candidates: Vec<(usize, &BookmarkCitation)> =
            Vec::with_capacity(limit + self.overlay.overrides.len() + self.overlay.added.len());
        let mut base_taken = 0usize;
        for (idx, entry) in self.base.entries.iter().enumerate() {
            if base_taken >= limit {
                break;
            }
            if self.overlay.removed.contains(&idx) || self.overlay.overrides.contains_key(&idx) {
                continue;
            }
            if matches_library_filter(entry, filter) {
                candidates.push((idx, entry));
                base_taken += 1;
            }
        }
        for (&idx, item) in &self.overlay.overrides {
            if !self.overlay.removed.contains(&idx) && matches_library_filter(&item.entry, filter) {
                candidates.push((idx, &item.entry));
            }
        }
        let base_len = self.base.entries.len();
        for (a_idx, item) in self.overlay.added.iter().enumerate() {
            if matches_library_filter(&item.entry, filter) {
                candidates.push((base_len + a_idx, &item.entry));
            }
        }
        candidates.sort_by(|(_, a), (_, b)| compare_entries_canonical(a, b));
        candidates.truncate(limit);
        candidates
            .into_iter()
            .enumerate()
            .map(|(rank, (idx, e))| hit_from_entry(idx, e, u32::MAX - rank as u32))
            .collect()
    }
}

fn compare_entries_canonical(a: &BookmarkCitation, b: &BookmarkCitation) -> std::cmp::Ordering {
    let a_cited = !a.used_in_docs.is_empty();
    let b_cited = !b.used_in_docs.is_empty();
    b_cited
        .cmp(&a_cited)
        .then_with(|| b.is_bookmark.cmp(&a.is_bookmark))
        .then_with(|| b.frecency.cmp(&a.frecency))
        .then_with(|| b.last_visit_secs.cmp(&a.last_visit_secs))
        .then_with(|| b.id.cmp(&a.id))
}

fn matches_library_filter(e: &BookmarkCitation, filter: LibraryFilter) -> bool {
    match filter {
        LibraryFilter::All => true,
        LibraryFilter::Bookmarks => e.is_bookmark,
        LibraryFilter::History => matches!(e.source, SourceKind::History | SourceKind::Both),
    }
}

fn push_top_k(top: &mut BinaryHeap<(Reverse<u32>, usize)>, limit: usize, score: u32, idx: usize) {
    let candidate = (Reverse(score), idx);
    if top.len() < limit {
        top.push(candidate);
    } else if let Some(&worst) = top.peek()
        && candidate < worst
    {
        top.pop();
        top.push(candidate);
    }
}

#[derive(Clone, Copy)]
struct UsageMutation<'a> {
    cite_key: &'a str,
    doc_tag: &'a str,
    add: bool,
    now_secs: i64,
}

#[derive(Clone, Copy)]
struct ScoreQuery<'a> {
    pattern: &'a Pattern,
    filter: LibraryFilter,
    limit: usize,
}

fn score_base_range(
    base: &CitationIndexBase,
    overlay: &CitationIndexOverlay,
    range: Range<usize>,
    query: ScoreQuery<'_>,
) -> Vec<(u32, usize)> {
    let has_removed = !overlay.removed.is_empty();
    let has_overrides = !overlay.overrides.is_empty();
    THREAD_MATCHER.with(|cell| {
        let mut state = cell.borrow_mut();
        let (matcher, char_buf) = &mut *state;
        let mut top: BinaryHeap<(Reverse<u32>, usize)> = BinaryHeap::with_capacity(query.limit + 1);

        for idx in range {
            if has_removed && overlay.removed.contains(&idx) {
                continue;
            }
            let (entry, hay, boost) = if has_overrides
                && let Some(ov) = overlay.overrides.get(&idx)
            {
                (&ov.entry, ov.haystack.as_str(), ov.boost)
            } else {
                (&base.entries[idx], base.haystacks[idx].as_str(), base.boosts[idx])
            };
            if !matches_library_filter(entry, query.filter) {
                continue;
            }
            let utf32 = Utf32Str::new(hay, char_buf);
            if let Some(raw_score) = query.pattern.score(utf32, matcher) {
                let score = raw_score.saturating_add(boost);
                push_top_k(&mut top, query.limit, score, idx);
            }
        }
        top.into_iter()
            .map(|(Reverse(score), idx)| (score, idx))
            .collect()
    })
}

fn score_added_slice(
    added: &[Arc<IndexedEntry>],
    base_len: usize,
    query: ScoreQuery<'_>,
) -> Vec<(u32, usize)> {
    THREAD_MATCHER.with(|cell| {
        let mut state = cell.borrow_mut();
        let (matcher, char_buf) = &mut *state;
        let mut top: BinaryHeap<(Reverse<u32>, usize)> = BinaryHeap::with_capacity(query.limit + 1);

        for (a_idx, item) in added.iter().enumerate() {
            if !matches_library_filter(&item.entry, query.filter) {
                continue;
            }
            let utf32 = Utf32Str::new(&item.haystack, char_buf);
            if let Some(raw_score) = query.pattern.score(utf32, matcher) {
                let score = raw_score.saturating_add(item.boost);
                push_top_k(&mut top, query.limit, score, base_len + a_idx);
            }
        }
        top.into_iter()
            .map(|(Reverse(score), idx)| (score, idx))
            .collect()
    })
}

fn build_haystack(e: &BookmarkCitation) -> String {
    let mut s = String::with_capacity(
        e.cite_key.len() + e.title.len() + e.url.len() + e.folder.len() + 52,
    );
    s.push_str(&e.cite_key);
    s.push(' ');
    s.push_str(&e.title);
    s.push(' ');
    s.push_str(&e.url);
    if !e.authors.is_empty() {
        s.push(' ');
        s.push_str(&e.authors.join(" "));
    }
    if let Some(ref container) = e.container_title {
        s.push(' ');
        s.push_str(container);
    }
    if let Some(ref doi) = e.doi {
        s.push(' ');
        s.push_str(doi);
    }
    if !e.folder.is_empty() {
        s.push(' ');
        s.push_str(&e.folder);
    }
    if !e.firefox_tags.is_empty() {
        s.push(' ');
        s.push_str(&e.firefox_tags.join(" "));
    }
    s
}

fn compute_entry_boost(e: &BookmarkCitation, now_secs: i64) -> u32 {
    let mut boost = 0u32;
    if !e.used_in_docs.is_empty() {
        boost += 40;
    }
    if e.is_bookmark {
        boost += 28;
    }
    if e.visit_count > 0 {
        let log_visits = (e.visit_count.saturating_add(1)).ilog2();
        boost += (log_visits * 3).min(18);
    }
    if e.last_visit_secs > 0 {
        let age_days = (now_secs - e.last_visit_secs).max(0) / 86_400;
        if age_days <= 7 {
            boost += 10;
        } else if age_days <= 30 {
            boost += 6;
        } else if age_days <= 90 {
            boost += 3;
        }
    }
    boost
}

fn normalize_url_key(url: &str) -> String {
    url.trim().trim_end_matches('/').to_owned()
}

fn hit_from_entry(index: usize, e: &BookmarkCitation, score: u32) -> SearchHit {
    SearchHit {
        index,
        cite_key: e.cite_key.clone(),
        title: e.title.clone(),
        url: e.url.clone(),
        domain: e.domain(),
        folder: e.folder.clone(),
        used_in_docs: e.used_in_docs.clone(),
        is_bookmark: e.is_bookmark,
        visit_count: e.visit_count,
        last_visit_secs: e.last_visit_secs,
        source: e.source,
        score,
    }
}
