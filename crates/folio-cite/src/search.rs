//! Lock-free `nucleo-matcher` fuzzy search index over synced Firefox bookmarks and archived
//! browser history with bookmark, frecency, and cited-in-document ranking boosts.

use crate::enrich::ManualCitationLink;
use crate::filter::{domain_matches, normalize_domain};
use crate::model::{BookmarkCitation, LibraryFilter, MetadataUpdate, SourceKind};
use crate::store::build_manual_citation_record_with;
use chrono::Utc;
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};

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

/// Immutable in-memory search snapshot suitable for zero-lock swapping via `ArcSwap`.
#[derive(Debug, Clone, Default)]
pub struct CitationSearchIndex {
    entries: Vec<BookmarkCitation>,
    /// O(1) lock-free lookup table mapping `cite_key -> index in entries`.
    by_key: HashMap<String, usize>,
    /// O(1) lock-free lookup table mapping trailing-slash-normalized `url -> index in entries`.
    by_url: HashMap<String, usize>,
    /// Pre-concatenated searchable haystacks (`title + url + authors + container + doi + folder + tags`)
    /// so queries perform zero string allocations per item.
    haystacks: Vec<String>,
    /// Precomputed ranking boost per item (cited + bookmark + frecency/recency).
    boosts: Vec<u32>,
    bookmarks_count: usize,
    history_count: usize,
}

impl CitationSearchIndex {
    /// Builds an immutable search index from `entries`, pre-sorted by cited status,
    /// bookmark flag, and frecency so empty-query views show the highest-signal entries first.
    pub fn build(mut entries: Vec<BookmarkCitation>) -> Self {
        let now_secs = Utc::now().timestamp();
        entries.sort_by(|a, b| {
            let a_cited = !a.used_in_docs.is_empty();
            let b_cited = !b.used_in_docs.is_empty();
            b_cited
                .cmp(&a_cited)
                .then_with(|| b.is_bookmark.cmp(&a.is_bookmark))
                .then_with(|| b.frecency.cmp(&a.frecency))
                .then_with(|| b.last_visit_secs.cmp(&a.last_visit_secs))
                .then_with(|| b.id.cmp(&a.id))
        });

        let mut bookmarks_count = 0usize;
        let mut history_count = 0usize;
        let mut by_key = HashMap::with_capacity(entries.len());
        let mut by_url = HashMap::with_capacity(entries.len());
        let mut haystacks = Vec::with_capacity(entries.len());
        let mut boosts = Vec::with_capacity(entries.len());

        for (idx, e) in entries.iter().enumerate() {
            if e.is_bookmark {
                bookmarks_count += 1;
            }
            if matches!(e.source, SourceKind::History | SourceKind::Both) {
                history_count += 1;
            }
            by_key.insert(e.cite_key.clone(), idx);
            by_url.entry(normalize_url_key(&e.url)).or_insert(idx);
            haystacks.push(build_haystack(e));
            boosts.push(compute_entry_boost(e, now_secs));
        }

        Self {
            entries,
            by_key,
            by_url,
            haystacks,
            boosts,
            bookmarks_count,
            history_count,
        }
    }

    /// O(1) lock-free citation lookup by `cite_key`.
    pub fn get_by_key(&self, cite_key: &str) -> Option<&BookmarkCitation> {
        let &idx = self.by_key.get(cite_key)?;
        self.entries.get(idx)
    }

    /// O(1) lock-free citation lookup by URL (ignoring leading/trailing whitespace and trailing `/`).
    pub fn get_by_url(&self, url: &str) -> Option<&BookmarkCitation> {
        let &idx = self.by_url.get(&normalize_url_key(url))?;
        self.entries.get(idx)
    }

    /// Returns a `SearchHit` for an exact URL already present in the library, if any.
    pub fn hit_by_url(&self, url: &str) -> Option<SearchHit> {
        let &idx = self.by_url.get(&normalize_url_key(url))?;
        let entry = self.entries.get(idx)?;
        Some(hit_from_entry(idx, entry, u32::MAX))
    }

    /// Builds a new `BookmarkCitation` for a manually typed/pasted link with an O(1) collision-free
    /// `cite_key` probe against `by_key` (zero full-library key set copies on keystrokes).
    pub fn build_manual_record(&self, link: &ManualCitationLink) -> BookmarkCitation {
        build_manual_citation_record_with(link, |k| self.by_key.contains_key(k))
    }

    /// Returns all currently indexed `cite_key` values for collision-free key generation.
    pub fn existing_keys(&self) -> HashSet<String> {
        self.by_key.keys().cloned().collect()
    }

    /// Returns a cloned snapshot with `entry` inserted (or untouched if its key/URL already exists).
    pub fn with_added_entry(&self, entry: BookmarkCitation) -> Self {
        let url_key = normalize_url_key(&entry.url);
        if self.by_key.contains_key(&entry.cite_key) || self.by_url.contains_key(&url_key) {
            return self.clone();
        }
        let now_secs = Utc::now().timestamp();
        let mut next = self.clone();
        let idx = next.entries.len();
        if entry.is_bookmark {
            next.bookmarks_count += 1;
        }
        if matches!(entry.source, SourceKind::History | SourceKind::Both) {
            next.history_count += 1;
        }
        next.by_key.insert(entry.cite_key.clone(), idx);
        next.by_url.insert(url_key, idx);
        next.haystacks.push(build_haystack(&entry));
        next.boosts.push(compute_entry_boost(&entry, now_secs));
        next.entries.push(entry);
        next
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

    /// Returns a cloned snapshot with `patch` applied to one `cite_key` (no SQLite scan needed).
    pub fn with_patched_key(&self, cite_key: &str, patch: &MetadataUpdate) -> Option<Self> {
        let &idx = self.by_key.get(cite_key)?;
        let mut next = self.clone();
        next.entries[idx].apply_patch(patch);
        next.haystacks[idx] = build_haystack(&next.entries[idx]);
        Some(next)
    }

    /// Returns a new index snapshot omitting any entry whose exact URL matches `url`.
    pub fn with_removed_url(&self, url: &str) -> Self {
        let trimmed = url.trim();
        let kept: Vec<BookmarkCitation> = self
            .entries
            .iter()
            .filter(|e| e.url != trimmed)
            .cloned()
            .collect();
        Self::build(kept)
    }

    /// Returns a new index snapshot omitting every entry matching `domain_or_url` (or its subdomains).
    pub fn with_removed_domain(&self, domain_or_url: &str) -> Self {
        let dom = normalize_domain(domain_or_url);
        let kept: Vec<BookmarkCitation> = self
            .entries
            .iter()
            .filter(|e| !domain_matches(&e.url, &dom))
            .cloned()
            .collect();
        Self::build(kept)
    }

    /// Returns a cloned snapshot with `used_in_docs` updated for `doc_tag` (no SQLite scan needed).
    pub fn with_updated_doc_usages(&self, doc_tag: &str, cited_keys: &HashSet<String>) -> Self {
        let mut next = self.clone();
        let now_secs = Utc::now().timestamp();
        for (idx, e) in next.entries.iter_mut().enumerate() {
            let should_have = cited_keys.contains(&e.cite_key);
            let had = e.used_in_docs.iter().any(|d| d == doc_tag);
            if should_have && !had {
                e.used_in_docs.push(doc_tag.to_owned());
                e.used_in_docs.sort();
                next.boosts[idx] = compute_entry_boost(e, now_secs);
            } else if !should_have && had {
                e.used_in_docs.retain(|d| d != doc_tag);
                next.boosts[idx] = compute_entry_boost(e, now_secs);
            }
        }
        next
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn bookmarks_count(&self) -> usize {
        self.bookmarks_count
    }

    pub fn history_count(&self) -> usize {
        self.history_count
    }

    pub fn entries(&self) -> &[BookmarkCitation] {
        &self.entries
    }

    /// Fuzzy-searches all archived entries (bookmarks + history) with ranking boosts.
    pub fn search(&self, query: &str, limit: usize) -> Vec<SearchHit> {
        self.search_filtered(query, LibraryFilter::All, limit)
    }

    /// Fuzzy-searches entries matching `filter` (`All`, `Bookmarks`, `History`) in O(N) scan
    /// with a bounded min-heap of size `limit` and zero per-entry heap allocations.
    pub fn search_filtered(
        &self,
        query: &str,
        filter: LibraryFilter,
        limit: usize,
    ) -> Vec<SearchHit> {
        if limit == 0 || self.entries.is_empty() {
            return Vec::new();
        }
        let matches_filter = |e: &BookmarkCitation| -> bool {
            match filter {
                LibraryFilter::All => true,
                LibraryFilter::Bookmarks => e.is_bookmark,
                LibraryFilter::History => {
                    matches!(e.source, SourceKind::History | SourceKind::Both)
                }
            }
        };

        let trimmed = query.trim();
        if trimmed.is_empty() {
            return self
                .entries
                .iter()
                .enumerate()
                .filter(|(_, e)| matches_filter(e))
                .take(limit)
                .map(|(index, e)| hit_from_entry(index, e, u32::MAX - index as u32))
                .collect();
        }

        let mut matcher = Matcher::new(Config::DEFAULT);
        let pattern = Pattern::parse(trimmed, CaseMatching::Ignore, Normalization::Smart);
        let mut char_buf = Vec::with_capacity(256);

        // Min-heap of size `limit` holding `(Reverse(boosted_score), index)`.
        let mut top: BinaryHeap<(Reverse<u32>, usize)> = BinaryHeap::with_capacity(limit + 1);

        for (idx, hay) in self.haystacks.iter().enumerate() {
            if !matches_filter(&self.entries[idx]) {
                continue;
            }
            let utf32 = Utf32Str::new(hay, &mut char_buf);
            if let Some(raw_score) = pattern.score(utf32, &mut matcher) {
                let score = raw_score.saturating_add(self.boosts[idx]);
                if top.len() < limit {
                    top.push((Reverse(score), idx));
                } else if let Some(&(Reverse(min_score), _)) = top.peek()
                    && score > min_score
                {
                    top.pop();
                    top.push((Reverse(score), idx));
                }
            }
        }

        let mut ranked: Vec<(u32, usize)> = top
            .into_iter()
            .map(|(Reverse(score), idx)| (score, idx))
            .collect();
        ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

        ranked
            .into_iter()
            .map(|(score, index)| hit_from_entry(index, &self.entries[index], score))
            .collect()
    }
}

fn build_haystack(e: &BookmarkCitation) -> String {
    let mut s = String::with_capacity(e.title.len() + e.url.len() + e.folder.len() + 48);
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
