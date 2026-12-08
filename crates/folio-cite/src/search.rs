//! Lock-free `nucleo-matcher` fuzzy search index over synced Firefox bookmarks and archived
//! browser history with bookmark, frecency, and cited-in-document ranking boosts.

use crate::model::{BookmarkCitation, LibraryFilter, SourceKind};
use chrono::Utc;
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use std::cmp::Reverse;
use std::collections::BinaryHeap;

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
    /// Pre-concatenated searchable haystacks (`title + url + authors + folder + tags`) so
    /// queries perform zero string allocations per item.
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
        let mut haystacks = Vec::with_capacity(entries.len());
        let mut boosts = Vec::with_capacity(entries.len());

        for e in &entries {
            if e.is_bookmark {
                bookmarks_count += 1;
            }
            if matches!(e.source, SourceKind::History | SourceKind::Both) {
                history_count += 1;
            }

            let mut s = String::with_capacity(e.title.len() + e.url.len() + e.folder.len() + 32);
            s.push_str(&e.title);
            s.push(' ');
            s.push_str(&e.url);
            if !e.authors.is_empty() {
                s.push(' ');
                s.push_str(&e.authors.join(" "));
            }
            if !e.folder.is_empty() {
                s.push(' ');
                s.push_str(&e.folder);
            }
            if !e.firefox_tags.is_empty() {
                s.push(' ');
                s.push_str(&e.firefox_tags.join(" "));
            }
            haystacks.push(s);
            boosts.push(compute_entry_boost(e, now_secs));
        }

        Self {
            entries,
            haystacks,
            boosts,
            bookmarks_count,
            history_count,
        }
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
