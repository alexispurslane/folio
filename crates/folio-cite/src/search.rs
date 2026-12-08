//! Lock-free `nucleo-matcher` fuzzy search index over synced Firefox bookmarks.

use crate::model::BookmarkCitation;
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use std::cmp::Reverse;
use std::collections::BinaryHeap;

/// One ranked fuzzy autocomplete result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    pub index: usize,
    pub cite_key: String,
    pub title: String,
    pub url: String,
    pub folder: String,
    pub used_in_docs: Vec<String>,
    pub score: u32,
}

/// Immutable in-memory search snapshot suitable for zero-lock swapping via `ArcSwap`.
#[derive(Debug, Clone, Default)]
pub struct CitationSearchIndex {
    entries: Vec<BookmarkCitation>,
    /// Pre-concatenated searchable haystacks (`title + url + authors + folder + tags`) so
    /// queries perform zero string allocations per bookmark.
    haystacks: Vec<String>,
}

impl CitationSearchIndex {
    /// Builds an immutable search index from `entries`.
    pub fn build(entries: Vec<BookmarkCitation>) -> Self {
        let haystacks = entries
            .iter()
            .map(|e| {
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
                s
            })
            .collect();
        Self { entries, haystacks }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entries(&self) -> &[BookmarkCitation] {
        &self.entries
    }

    /// Fuzzy-searches by title, URL, author, folder, and tags, returning up to `limit` top
    /// ranked matches with minimal per-item allocation.
    pub fn search(&self, query: &str, limit: usize) -> Vec<SearchHit> {
        if limit == 0 || self.entries.is_empty() {
            return Vec::new();
        }
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return self
                .entries
                .iter()
                .enumerate()
                .take(limit)
                .map(|(index, e)| SearchHit {
                    index,
                    cite_key: e.cite_key.clone(),
                    title: e.title.clone(),
                    url: e.url.clone(),
                    folder: e.folder.clone(),
                    used_in_docs: e.used_in_docs.clone(),
                    score: u32::MAX - index as u32,
                })
                .collect();
        }

        let mut matcher = Matcher::new(Config::DEFAULT);
        let pattern = Pattern::parse(trimmed, CaseMatching::Ignore, Normalization::Smart);
        let mut char_buf = Vec::with_capacity(256);

        // Min-heap of size `limit` holding `(Reverse(score), index)` so we never sort 50k items.
        let mut top: BinaryHeap<(Reverse<u32>, usize)> = BinaryHeap::with_capacity(limit + 1);

        for (idx, hay) in self.haystacks.iter().enumerate() {
            let utf32 = Utf32Str::new(hay, &mut char_buf);
            if let Some(score) = pattern.score(utf32, &mut matcher) {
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
            .map(|(score, index)| {
                let e = &self.entries[index];
                SearchHit {
                    index,
                    cite_key: e.cite_key.clone(),
                    title: e.title.clone(),
                    url: e.url.clone(),
                    folder: e.folder.clone(),
                    used_in_docs: e.used_in_docs.clone(),
                    score,
                }
            })
            .collect()
    }
}
