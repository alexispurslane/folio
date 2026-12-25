//! Portable pure-Rust relational citation store backend implementing the exact semantics of
//! SQLite `CitationStore` (`citations`, `document_usages`, `daily_writing_stats`,
//! `ignored_rules`, `domain_favicons`) and persisting to JSON bytes via `folio_core::vfs`.

use crate::filter::{
    compute_frecency, domain_matches, normalize_domain, should_index_history_entry,
};
use crate::model::{
    BookmarkCitation, CitationKind, CiteError, MetadataUpdate, RawFirefoxBookmark, RawHistoryEntry,
    SourceKind, SyncStats,
};
use crate::store::{
    build_cite_key_base, generate_unique_cite_key_with, is_url_ignored,
};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64_STD;
use chrono::{Local, Utc};
use folio_core::vfs::{WasmVfs, global_wasm_vfs};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

const PORTABLE_STORE_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredUsageRow {
    cite_key: String,
    doc_path: String,
    occurrence_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredFaviconRow {
    png_b64: String,
    #[serde(default)]
    fetched_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PortableStoreSnapshot {
    #[serde(default = "default_schema_version")]
    version: u32,
    #[serde(default = "default_next_id")]
    next_id: i64,
    #[serde(default)]
    citations: Vec<BookmarkCitation>,
    #[serde(default)]
    document_usages: Vec<StoredUsageRow>,
    #[serde(default)]
    daily_writing_stats: BTreeMap<String, u64>,
    #[serde(default)]
    ignored_rules: Vec<(String, String)>,
    #[serde(default)]
    domain_favicons: BTreeMap<String, StoredFaviconRow>,
}

fn default_schema_version() -> u32 {
    PORTABLE_STORE_SCHEMA_VERSION
}

fn default_next_id() -> i64 {
    1
}

#[derive(Clone)]
struct FaviconRecord {
    png_bytes: Vec<u8>,
    fetched_at: i64,
}

/// Pure-Rust relational citation store persisted to JSON bytes via `folio_core::vfs`.
pub struct PortableCitationBackend {
    next_id: i64,
    citations: BTreeMap<i64, BookmarkCitation>,
    id_by_url: HashMap<String, i64>,
    id_by_key: HashMap<String, i64>,
    document_usages: BTreeMap<(String, String), usize>,
    daily_writing_stats: BTreeMap<String, u64>,
    ignored_rules: BTreeSet<(String, String)>,
    domain_favicons: BTreeMap<String, FaviconRecord>,
    backing: Option<(WasmVfs, PathBuf)>,
}

impl PortableCitationBackend {
    fn empty(backing: Option<(WasmVfs, PathBuf)>) -> Self {
        Self {
            next_id: 1,
            citations: BTreeMap::new(),
            id_by_url: HashMap::new(),
            id_by_key: HashMap::new(),
            document_usages: BTreeMap::new(),
            daily_writing_stats: BTreeMap::new(),
            ignored_rules: BTreeSet::new(),
            domain_favicons: BTreeMap::new(),
            backing,
        }
    }

    /// Opens or initializes a persistent citation archive at `path` inside the global `WasmVfs`.
    pub fn open(path: &Path) -> Result<Self, CiteError> {
        Self::open_in_vfs(global_wasm_vfs().clone(), path)
    }

    /// Opens or initializes a persistent citation archive at `path` inside an explicit `WasmVfs`.
    pub fn open_in_vfs(vfs: WasmVfs, path: &Path) -> Result<Self, CiteError> {
        let mut store = match vfs.read_bytes(path) {
            Ok(bytes) if !bytes.is_empty() => Self::from_json_bytes(&bytes)?,
            Ok(_) => Self::empty(None),
            Err(err) if err.kind() == ErrorKind::NotFound => Self::empty(None),
            Err(err) => return Err(CiteError::Io(err)),
        };
        store.backing = Some((vfs, path.to_path_buf()));
        store.flush()?;
        Ok(store)
    }

    /// Opens an isolated in-memory portable citation archive.
    pub fn open_in_memory() -> Result<Self, CiteError> {
        Ok(Self::empty(None))
    }

    /// Serializes the full portable citation store state to UTF-8 JSON bytes.
    pub fn to_json_bytes(&self) -> Result<Vec<u8>, CiteError> {
        let citations = self.citations.values().cloned().collect();
        let document_usages = self
            .document_usages
            .iter()
            .map(|((cite_key, doc_path), &occurrence_count)| StoredUsageRow {
                cite_key: cite_key.clone(),
                doc_path: doc_path.clone(),
                occurrence_count,
            })
            .collect();
        let ignored_rules = self.ignored_rules.iter().cloned().collect();
        let domain_favicons = self
            .domain_favicons
            .iter()
            .map(|(dom, rec)| {
                (
                    dom.clone(),
                    StoredFaviconRow {
                        png_b64: B64_STD.encode(&rec.png_bytes),
                        fetched_at: rec.fetched_at,
                    },
                )
            })
            .collect();
        let snapshot = PortableStoreSnapshot {
            version: PORTABLE_STORE_SCHEMA_VERSION,
            next_id: self.next_id,
            citations,
            document_usages,
            daily_writing_stats: self.daily_writing_stats.clone(),
            ignored_rules,
            domain_favicons,
        };
        serde_json::to_vec(&snapshot)
            .map_err(|e| CiteError::Storage(format!("failed to serialize citation store: {e}")))
    }

    /// Restores an in-memory portable citation store from JSON bytes produced by [`Self::to_json_bytes`].
    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self, CiteError> {
        let snapshot: PortableStoreSnapshot = serde_json::from_slice(bytes)
            .map_err(|e| CiteError::Storage(format!("corrupt portable citation store JSON: {e}")))?;
        let mut store = Self::empty(None);
        let mut max_id = 0i64;
        for mut row in snapshot.citations {
            row.used_in_docs.clear();
            max_id = max_id.max(row.id);
            store.id_by_url.insert(row.url.clone(), row.id);
            store.id_by_key.insert(row.cite_key.clone(), row.id);
            store.citations.insert(row.id, row);
        }
        store.next_id = snapshot.next_id.max(max_id.saturating_add(1)).max(1);
        for usage in snapshot.document_usages {
            store
                .document_usages
                .insert((usage.cite_key, usage.doc_path), usage.occurrence_count);
        }
        store.daily_writing_stats = snapshot.daily_writing_stats;
        store.ignored_rules = snapshot.ignored_rules.into_iter().collect();
        for (dom, fav) in snapshot.domain_favicons {
            if let Ok(png_bytes) = B64_STD.decode(fav.png_b64.trim())
                && !png_bytes.is_empty()
            {
                store.domain_favicons.insert(
                    dom,
                    FaviconRecord {
                        png_bytes,
                        fetched_at: fav.fetched_at,
                    },
                );
            }
        }
        Ok(store)
    }

    fn flush(&self) -> Result<(), CiteError> {
        let Some((vfs, path)) = &self.backing else {
            return Ok(());
        };
        let bytes = self.to_json_bytes()?;
        vfs.write_bytes(path, &bytes)?;
        Ok(())
    }

    fn build_ignore_sets(&self) -> (HashSet<String>, HashSet<String>) {
        let mut ignored_urls = HashSet::new();
        let mut ignored_domains = HashSet::new();
        for (kind, pattern) in &self.ignored_rules {
            match kind.as_str() {
                "url" => {
                    ignored_urls.insert(pattern.clone());
                }
                "domain" => {
                    let dom = normalize_domain(pattern);
                    if !dom.is_empty() {
                        ignored_domains.insert(dom);
                    }
                }
                _ => {}
            }
        }
        (ignored_urls, ignored_domains)
    }

    fn alloc_cite_key(
        &self,
        title: &str,
        url: &str,
        base_counters: &mut HashMap<String, usize>,
    ) -> String {
        let base = build_cite_key_base(title, url);
        if !self.id_by_key.contains_key(&base) {
            return base;
        }
        let counter = base_counters.entry(base.clone()).or_insert(2);
        loop {
            let candidate = format!("{base}-{counter}");
            *counter += 1;
            if !self.id_by_key.contains_key(&candidate) {
                return candidate;
            }
        }
    }

    fn insert_row(&mut self, mut row: BookmarkCitation) -> i64 {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        row.id = id;
        row.used_in_docs.clear();
        self.id_by_url.insert(row.url.clone(), id);
        self.id_by_key.insert(row.cite_key.clone(), id);
        self.citations.insert(id, row);
        id
    }

    fn remove_citation_by_id(&mut self, id: i64) -> bool {
        let Some(removed) = self.citations.remove(&id) else {
            return false;
        };
        self.id_by_url.remove(&removed.url);
        self.id_by_key.remove(&removed.cite_key);
        self.document_usages
            .retain(|(key, _), _| key != &removed.cite_key);
        true
    }

    fn usage_docs_for_key(&self, cite_key: &str) -> Vec<String> {
        self.document_usages
            .keys()
            .filter(|(k, _)| k == cite_key)
            .map(|(_, doc)| doc.clone())
            .collect()
    }

    fn begin_sync_batch(&self) -> SyncBatchCtx {
        let (ignored_urls, ignored_domains) = self.build_ignore_sets();
        SyncBatchCtx {
            today: Utc::now().format("%Y-%m-%d").to_string(),
            now_secs: Utc::now().timestamp(),
            ignored_urls,
            ignored_domains,
            base_counters: HashMap::new(),
            stats: SyncStats::default(),
        }
    }

    fn finish_sync_batch(&mut self, mut stats: SyncStats) -> Result<SyncStats, CiteError> {
        stats.total = self.citations.len();
        if stats.inserted > 0 || stats.updated > 0 {
            self.flush()?;
        }
        Ok(stats)
    }

    pub fn upsert_firefox_bookmarks(
        &mut self,
        raw: &[RawFirefoxBookmark],
    ) -> Result<SyncStats, CiteError> {
        let mut ctx = self.begin_sync_batch();

        for item in raw {
            if ctx.is_ignored(&item.url) {
                ctx.stats.skipped_ignored += 1;
                continue;
            }
            if let Some(&id) = self.id_by_url.get(&item.url) {
                let old = self.citations.get_mut(&id).expect("indexed citation row");
                let new_source = if matches!(old.source, SourceKind::History | SourceKind::Both) {
                    SourceKind::Both
                } else {
                    SourceKind::Bookmark
                };
                let new_frecency = old.frecency.max(250);
                let title_changed = !old.enriched && old.title != item.title;
                let changed = title_changed
                    || old.folder != item.folder
                    || old.firefox_tags != item.tags
                    || !old.is_bookmark
                    || old.source != new_source
                    || old.frecency != new_frecency;
                if !changed {
                    continue;
                }
                if !old.enriched {
                    old.title.clone_from(&item.title);
                }
                old.folder.clone_from(&item.folder);
                old.firefox_tags.clone_from(&item.tags);
                old.is_bookmark = true;
                old.source = new_source;
                old.frecency = new_frecency;
                ctx.stats.updated += 1;
            } else {
                let cite_key = self.alloc_cite_key(&item.title, &item.url, &mut ctx.base_counters);
                let frecency =
                    compute_frecency(1, item.date_added_secs, ctx.now_secs, true).max(250);
                let mut row = new_webpage_row(cite_key, item.title.clone(), item.url.clone(), &ctx.today);
                row.folder.clone_from(&item.folder);
                row.firefox_tags.clone_from(&item.tags);
                row.is_bookmark = true;
                row.last_visit_secs = item.date_added_secs.max(0);
                row.frecency = frecency;
                row.source = SourceKind::Bookmark;
                self.insert_row(row);
                ctx.stats.inserted += 1;
            }
        }
        self.finish_sync_batch(ctx.stats)
    }

    pub fn upsert_manual_citation(
        &mut self,
        record: &BookmarkCitation,
    ) -> Result<BookmarkCitation, CiteError> {
        let trimmed_url = record.url.trim();
        let alt_url = if let Some(stripped) = trimmed_url.strip_suffix('/') {
            stripped.to_owned()
        } else {
            format!("{trimmed_url}/")
        };

        self.ignored_rules
            .remove(&("url".to_owned(), trimmed_url.to_owned()));
        self.ignored_rules
            .remove(&("url".to_owned(), alt_url.clone()));

        let (first_url, second_url) = if trimmed_url <= alt_url.as_str() {
            (trimmed_url, alt_url.as_str())
        } else {
            (alt_url.as_str(), trimmed_url)
        };
        let existing_id = self
            .id_by_url
            .get(first_url)
            .or_else(|| self.id_by_url.get(second_url))
            .copied();

        if let Some(id) = existing_id {
            let key = {
                let row = self.citations.get_mut(&id).expect("indexed citation row");
                row.is_bookmark = true;
                row.cite_key.clone()
            };
            self.flush()?;
            return self
                .get_by_key(&key)?
                .ok_or_else(|| CiteError::Storage("missing upserted citation".into()));
        }

        let cite_key = if !record.cite_key.is_empty() && !self.id_by_key.contains_key(&record.cite_key)
        {
            record.cite_key.clone()
        } else {
            generate_unique_cite_key_with(&record.title, trimmed_url, |k| {
                self.id_by_key.contains_key(k)
            })
        };

        let accessed_at = if record.accessed_at.is_empty() {
            Utc::now().format("%Y-%m-%d").to_string()
        } else {
            record.accessed_at.clone()
        };
        let now_secs = Utc::now().timestamp();
        let frecency = record.frecency.max(500);

        self.insert_row(BookmarkCitation {
            id: 0,
            cite_key: cite_key.clone(),
            title: record.title.clone(),
            url: trimmed_url.to_owned(),
            folder: record.folder.clone(),
            firefox_tags: record.firefox_tags.clone(),
            authors: record.authors.clone(),
            date: record.date.clone(),
            publisher: record.publisher.clone(),
            doi: record.doi.clone(),
            entry_type: record.entry_type,
            container_title: record.container_title.clone(),
            volume: record.volume.clone(),
            issue: record.issue.clone(),
            pages: record.pages.clone(),
            accessed_at,
            enriched: record.enriched,
            used_in_docs: Vec::new(),
            is_bookmark: true,
            visit_count: record.visit_count,
            last_visit_secs: record.last_visit_secs.max(now_secs),
            frecency,
            source: SourceKind::Bookmark,
        });
        self.flush()?;
        self.get_by_key(&cite_key)?
            .ok_or_else(|| CiteError::Storage("missing inserted citation".into()))
    }

    pub fn upsert_history_entries(
        &mut self,
        raw: &[RawHistoryEntry],
    ) -> Result<SyncStats, CiteError> {
        let mut ctx = self.begin_sync_batch();

        for item in raw {
            if !should_index_history_entry(&item.url, &item.title, item.hidden, &item.visit_types) {
                ctx.stats.skipped_filtered += 1;
                continue;
            }
            if ctx.is_ignored(&item.url) {
                ctx.stats.skipped_ignored += 1;
                continue;
            }
            let title = item.title.trim();
            if let Some(&id) = self.id_by_url.get(&item.url) {
                let old = self.citations.get_mut(&id).expect("indexed citation row");
                let new_vc = old.visit_count.max(item.visit_count);
                let new_last = old.last_visit_secs.max(item.last_visit_secs);
                let computed_frec =
                    compute_frecency(new_vc, new_last, ctx.now_secs, old.is_bookmark);
                let new_frec = old.frecency.max(item.frecency).max(computed_frec);
                let new_source = if old.is_bookmark {
                    SourceKind::Both
                } else {
                    SourceKind::History
                };
                let title_changed = !old.enriched && !old.is_bookmark && old.title != title;
                let changed = title_changed
                    || new_vc != old.visit_count
                    || new_last != old.last_visit_secs
                    || new_frec != old.frecency
                    || old.source != new_source;
                if !changed {
                    continue;
                }
                if !old.enriched && !old.is_bookmark {
                    old.title = title.to_owned();
                }
                old.visit_count = new_vc;
                old.last_visit_secs = new_last;
                old.frecency = new_frec;
                old.source = new_source;
                ctx.stats.updated += 1;
            } else {
                let cite_key = self.alloc_cite_key(title, &item.url, &mut ctx.base_counters);
                let frec = item.frecency.max(compute_frecency(
                    item.visit_count,
                    item.last_visit_secs,
                    ctx.now_secs,
                    false,
                ));
                let mut row = new_webpage_row(cite_key, title.to_owned(), item.url.clone(), &ctx.today);
                row.visit_count = item.visit_count.max(1);
                row.last_visit_secs = item.last_visit_secs.max(0);
                row.frecency = frec;
                row.source = SourceKind::History;
                self.insert_row(row);
                ctx.stats.inserted += 1;
            }
        }
        self.finish_sync_batch(ctx.stats)
    }

    pub fn forget_url(&mut self, url: &str) -> Result<usize, CiteError> {
        let trimmed = url.trim();
        if trimmed.is_empty() {
            return Ok(0);
        }
        let stripped = trimmed.trim_end_matches('/');
        let with_slash = format!("{stripped}/");
        self.ignored_rules
            .insert(("url".to_owned(), stripped.to_owned()));

        let ids: Vec<i64> = self
            .citations
            .values()
            .filter(|c| c.url == trimmed || c.url == stripped || c.url == with_slash)
            .map(|c| c.id)
            .collect();
        let mut removed = 0usize;
        for id in ids {
            if self.remove_citation_by_id(id) {
                removed += 1;
            }
        }
        self.flush()?;
        Ok(removed)
    }

    pub fn forget_domain(&mut self, domain_or_url: &str) -> Result<usize, CiteError> {
        let dom = normalize_domain(domain_or_url);
        if dom.is_empty() {
            return Ok(0);
        }
        self.ignored_rules.insert(("domain".to_owned(), dom.clone()));

        let ids: Vec<i64> = self
            .citations
            .values()
            .filter(|c| domain_matches(&c.url, &dom))
            .map(|c| c.id)
            .collect();
        let mut removed = 0usize;
        for id in ids {
            if self.remove_citation_by_id(id) {
                removed += 1;
            }
        }
        let suffix = format!(".{dom}");
        self.domain_favicons
            .retain(|k, _| k != &dom && !k.ends_with(&suffix));
        self.flush()?;
        Ok(removed)
    }

    pub fn upsert_domain_favicons(
        &mut self,
        items: &[(String, Vec<u8>)],
    ) -> Result<usize, CiteError> {
        if items.is_empty() {
            return Ok(0);
        }
        let now_secs = Utc::now().timestamp();
        let mut count = 0usize;
        for (domain, png_bytes) in items {
            let dom = normalize_domain(domain);
            if dom.is_empty() || png_bytes.is_empty() {
                continue;
            }
            self.domain_favicons.insert(
                dom,
                FaviconRecord {
                    png_bytes: png_bytes.clone(),
                    fetched_at: now_secs,
                },
            );
            count += 1;
        }
        if count > 0 {
            self.flush()?;
        }
        Ok(count)
    }

    pub fn load_all_favicons(&self) -> Result<HashMap<String, Vec<u8>>, CiteError> {
        let mut out = HashMap::with_capacity(self.domain_favicons.len());
        for (dom, rec) in &self.domain_favicons {
            if !rec.png_bytes.is_empty() {
                out.insert(dom.clone(), rec.png_bytes.clone());
            }
        }
        Ok(out)
    }

    pub fn load_favicons_for_domains(
        &self,
        domains: &[String],
    ) -> Result<HashMap<String, Vec<u8>>, CiteError> {
        let mut out = HashMap::new();
        for raw in domains {
            let dom = normalize_domain(raw);
            if dom.is_empty() || out.contains_key(&dom) {
                continue;
            }
            if let Some(rec) = self.domain_favicons.get(&dom)
                && !rec.png_bytes.is_empty()
            {
                out.insert(dom, rec.png_bytes.clone());
            }
        }
        Ok(out)
    }

    pub fn list_ignored_rules(&self) -> Result<Vec<(String, String)>, CiteError> {
        Ok(self.ignored_rules.iter().cloned().collect())
    }

    pub fn unignore_rule(&mut self, kind: &str, pattern: &str) -> Result<bool, CiteError> {
        let removed = self
            .ignored_rules
            .remove(&(kind.to_owned(), pattern.to_owned()));
        if removed {
            self.flush()?;
        }
        Ok(removed)
    }

    pub fn archive_counts(&self) -> Result<(usize, usize), CiteError> {
        let bm = self.citations.values().filter(|c| c.is_bookmark).count();
        let hist = self
            .citations
            .values()
            .filter(|c| matches!(c.source, SourceKind::History | SourceKind::Both))
            .count();
        Ok((bm, hist))
    }

    pub fn record_document_citations(
        &mut self,
        doc_path: &str,
        cite_keys: &[String],
    ) -> Result<(), CiteError> {
        let mut counts: HashMap<&str, usize> = HashMap::new();
        for k in cite_keys {
            *counts.entry(k.as_str()).or_insert(0) += 1;
        }
        self.document_usages.retain(|(_, doc), _| doc != doc_path);
        for (key, count) in counts {
            self.document_usages
                .insert((key.to_owned(), doc_path.to_owned()), count);
        }
        self.flush()?;
        Ok(())
    }

    pub fn update_metadata(
        &mut self,
        cite_key: &str,
        patch: &MetadataUpdate,
    ) -> Result<bool, CiteError> {
        let Some(&id) = self.id_by_key.get(cite_key) else {
            return Ok(false);
        };
        let row = self.citations.get_mut(&id).expect("indexed citation row");
        row.apply_patch(patch);
        self.flush()?;
        Ok(true)
    }

    pub fn get_by_key(&self, cite_key: &str) -> Result<Option<BookmarkCitation>, CiteError> {
        let Some(&id) = self.id_by_key.get(cite_key) else {
            return Ok(None);
        };
        let mut row = self.citations.get(&id).expect("indexed citation row").clone();
        row.used_in_docs = self.usage_docs_for_key(cite_key);
        Ok(Some(row))
    }

    pub fn get_by_keys(
        &self,
        cite_keys: &[String],
    ) -> Result<HashMap<String, BookmarkCitation>, CiteError> {
        let mut out = HashMap::with_capacity(cite_keys.len());
        for key in cite_keys {
            if out.contains_key(key) {
                continue;
            }
            if let Some(&id) = self.id_by_key.get(key)
                && let Some(row) = self.citations.get(&id)
            {
                out.insert(key.clone(), row.clone());
            }
        }
        Ok(out)
    }

    pub fn list_all_with_usage(&self) -> Result<Vec<BookmarkCitation>, CiteError> {
        let mut out: Vec<BookmarkCitation> = self
            .citations
            .values()
            .cloned()
            .map(|mut c| {
                c.used_in_docs = self.usage_docs_for_key(&c.cite_key);
                c
            })
            .collect();
        out.sort_by_key(|c| (Reverse(c.is_bookmark), Reverse(c.frecency), Reverse(c.id)));
        Ok(out)
    }

    pub fn list_for_document(
        &self,
        doc_path: &str,
    ) -> Result<Vec<(BookmarkCitation, usize)>, CiteError> {
        let mut out = Vec::new();
        for ((key, doc), &count) in &self.document_usages {
            if doc != doc_path {
                continue;
            }
            if let Some(&id) = self.id_by_key.get(key)
                && let Some(row) = self.citations.get(&id)
            {
                let mut cite = row.clone();
                cite.used_in_docs = self.usage_docs_for_key(&cite.cite_key);
                out.push((cite, count));
            }
        }
        // `document_usages` is a BTreeMap keyed by `(cite_key, doc_path)`, so `out` is already
        // ordered by `cite_key ASC`.
        Ok(out)
    }

    pub fn words_typed_today(&self) -> Result<u64, CiteError> {
        let today = Local::now().format("%Y-%m-%d").to_string();
        Ok(self.daily_writing_stats.get(&today).copied().unwrap_or(0))
    }

    pub fn add_words_typed_today(&mut self, delta: u64) -> Result<u64, CiteError> {
        if delta == 0 {
            return self.words_typed_today();
        }
        let today = Local::now().format("%Y-%m-%d").to_string();
        let entry = self.daily_writing_stats.entry(today).or_insert(0);
        *entry = entry.saturating_add(delta);
        let updated = *entry;
        self.flush()?;
        Ok(updated)
    }
}

struct SyncBatchCtx {
    today: String,
    now_secs: i64,
    ignored_urls: HashSet<String>,
    ignored_domains: HashSet<String>,
    base_counters: HashMap<String, usize>,
    stats: SyncStats,
}

impl SyncBatchCtx {
    fn is_ignored(&self, url: &str) -> bool {
        is_url_ignored(url, &self.ignored_urls, &self.ignored_domains)
    }
}

fn new_webpage_row(cite_key: String, title: String, url: String, today: &str) -> BookmarkCitation {
    BookmarkCitation {
        id: 0,
        cite_key,
        title,
        url,
        folder: String::new(),
        firefox_tags: Vec::new(),
        authors: Vec::new(),
        date: None,
        publisher: None,
        doi: None,
        entry_type: CitationKind::Webpage,
        container_title: None,
        volume: None,
        issue: None,
        pages: None,
        accessed_at: today.to_owned(),
        enriched: false,
        used_in_docs: Vec::new(),
        is_bookmark: false,
        visit_count: 0,
        last_visit_secs: 0,
        frecency: 0,
        source: SourceKind::Bookmark,
    }
}
