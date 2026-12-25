//! Permanent append-only SQLite (WAL) archive for synced Firefox bookmarks, browser history,
//! enriched citation metadata, ignored URL/domain rules, and document usage backlinks.

use crate::enrich::ManualCitationLink;
#[cfg(not(target_arch = "wasm32"))]
use crate::filter::{compute_frecency, domain_matches, should_index_history_entry};
use crate::filter::normalize_domain;
#[cfg(not(target_arch = "wasm32"))]
use crate::model::{
    CiteError, MetadataUpdate, RawFirefoxBookmark, RawHistoryEntry, SyncStats,
};
use crate::model::{BookmarkCitation, CitationKind, SourceKind};
#[cfg(not(target_arch = "wasm32"))]
use chrono::Local;
use chrono::Utc;
#[cfg(not(target_arch = "wasm32"))]
use rusqlite::{Connection, OptionalExtension, params};
#[cfg(not(target_arch = "wasm32"))]
use std::collections::HashMap;
use std::collections::HashSet;
#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;

/// On `wasm32`, `CitationStore` is backed directly by [`crate::portable_store::PortableCitationBackend`]
/// (persisted to `folio_core::vfs` JSON bytes) with the exact same public API as native SQLite.
#[cfg(target_arch = "wasm32")]
pub type CitationStore = crate::portable_store::PortableCitationBackend;

#[cfg(not(target_arch = "wasm32"))]
struct ExistingBookmarkRow {
    id: i64,
    enriched: i64,
    title: String,
    folder: String,
    tags_json: String,
    is_bookmark: i64,
    source: String,
    frecency: i64,
}

#[cfg(not(target_arch = "wasm32"))]
struct ExistingHistoryRow {
    id: i64,
    enriched: i64,
    is_bookmark: i64,
    title: String,
    visit_count: i64,
    last_visit_secs: i64,
    frecency: i64,
    source: String,
}

#[cfg(not(target_arch = "wasm32"))]
struct SyncBatchContext<'a> {
    tx: rusqlite::Transaction<'a>,
    today: String,
    now_secs: i64,
    ignored_urls: HashSet<String>,
    ignored_domains: HashSet<String>,
    /// Loaded lazily only if this sync batch actually inserts a new citation row.
    existing_keys: Option<HashSet<String>>,
    /// Per-base next collision suffix counter so batch key allocation stays amortized O(1).
    base_counters: HashMap<String, usize>,
    stats: SyncStats,
}

#[cfg(not(target_arch = "wasm32"))]
impl SyncBatchContext<'_> {
    fn is_ignored(&self, url: &str) -> bool {
        CitationStore::is_ignored(url, &self.ignored_urls, &self.ignored_domains)
    }

    fn alloc_cite_key(&mut self, title: &str, url: &str) -> Result<String, CiteError> {
        if self.existing_keys.is_none() {
            self.existing_keys = Some(CitationStore::load_existing_cite_keys(&self.tx)?);
        }
        let keys = self
            .existing_keys
            .as_mut()
            .expect("existing_keys initialized directly above");
        let base = build_cite_key_base(title, url);
        let key = if !keys.contains(&base) {
            base
        } else {
            let n = self.base_counters.entry(base.clone()).or_insert(2);
            loop {
                let candidate = format!("{base}-{n}");
                *n += 1;
                if !keys.contains(&candidate) {
                    break candidate;
                }
            }
        };
        keys.insert(key.clone());
        Ok(key)
    }

    fn finish(mut self) -> Result<SyncStats, CiteError> {
        let total: i64 = self
            .tx
            .query_row("SELECT COUNT(*) FROM citations", [], |r| r.get(0))?;
        self.tx.commit()?;
        self.stats.total = total as usize;
        Ok(self.stats)
    }
}

/// Authoritative append-only SQLite store for synced Firefox bookmarks, filtered browser
/// history, enriched citation metadata, manual forget rules, and per-document usage backlinks.
#[cfg(not(target_arch = "wasm32"))]
pub struct CitationStore {
    conn: Connection,
}

#[cfg(not(target_arch = "wasm32"))]
impl CitationStore {
    /// Opens or initializes a persistent SQLite database in WAL mode at `path`.
    pub fn open(path: &Path) -> Result<Self, CiteError> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
            }
        }
        let conn = Connection::open(path)?;
        let store = Self { conn };
        store.init_schema(true)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
            for suffix in ["-wal", "-shm"] {
                let mut peer = path.as_os_str().to_os_string();
                peer.push(suffix);
                let peer_path = std::path::PathBuf::from(peer);
                if peer_path.exists() {
                    let _ =
                        std::fs::set_permissions(&peer_path, std::fs::Permissions::from_mode(0o600));
                }
            }
        }
        Ok(store)
    }

    /// Opens an isolated in-memory SQLite database (ideal for deterministic unit tests).
    pub fn open_in_memory() -> Result<Self, CiteError> {
        let conn = Connection::open_in_memory()?;
        let store = Self { conn };
        store.init_schema(false)?;
        Ok(store)
    }

    fn init_schema(&self, enable_wal: bool) -> Result<(), CiteError> {
        self.conn.execute_batch("PRAGMA busy_timeout = 5000;")?;
        if enable_wal {
            self.conn
                .execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")?;
        }
        self.conn.execute_batch(
            "
            PRAGMA foreign_keys = ON;

            CREATE TABLE IF NOT EXISTS citations (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                cite_key TEXT NOT NULL UNIQUE,
                title TEXT NOT NULL,
                url TEXT NOT NULL UNIQUE,
                folder TEXT NOT NULL DEFAULT '',
                firefox_tags_json TEXT NOT NULL DEFAULT '[]',
                authors_json TEXT NOT NULL DEFAULT '[]',
                date TEXT,
                publisher TEXT,
                doi TEXT,
                entry_type TEXT NOT NULL DEFAULT 'webpage',
                container_title TEXT,
                volume TEXT,
                issue TEXT,
                pages TEXT,
                accessed_at TEXT NOT NULL,
                enriched INTEGER NOT NULL DEFAULT 0,
                is_bookmark INTEGER NOT NULL DEFAULT 1,
                visit_count INTEGER NOT NULL DEFAULT 0,
                last_visit_secs INTEGER NOT NULL DEFAULT 0,
                frecency INTEGER NOT NULL DEFAULT 0,
                source TEXT NOT NULL DEFAULT 'bookmark'
            );

            CREATE INDEX IF NOT EXISTS idx_citations_ranking
                ON citations(is_bookmark DESC, frecency DESC, id DESC);
            CREATE INDEX IF NOT EXISTS idx_citations_source
                ON citations(source);

            CREATE TABLE IF NOT EXISTS document_usages (
                cite_key TEXT NOT NULL,
                doc_path TEXT NOT NULL,
                occurrence_count INTEGER NOT NULL DEFAULT 1,
                PRIMARY KEY (cite_key, doc_path)
            );

            CREATE INDEX IF NOT EXISTS idx_document_usages_doc ON document_usages(doc_path);
            CREATE INDEX IF NOT EXISTS idx_document_usages_key ON document_usages(cite_key);

            CREATE TABLE IF NOT EXISTS daily_writing_stats (
                day TEXT PRIMARY KEY,
                words_typed INTEGER NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS ignored_rules (
                kind TEXT NOT NULL,
                pattern TEXT NOT NULL,
                PRIMARY KEY (kind, pattern)
            );

            CREATE TABLE IF NOT EXISTS domain_favicons (
                domain TEXT PRIMARY KEY,
                png_bytes BLOB NOT NULL,
                fetched_at INTEGER NOT NULL DEFAULT 0
            );
            ",
        )?;

        // Migrate pre-archive Folio SQLite databases seamlessly.
        self.ensure_column("citations", "is_bookmark", "INTEGER NOT NULL DEFAULT 1")?;
        self.ensure_column("citations", "visit_count", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_column("citations", "last_visit_secs", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_column("citations", "frecency", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_column("citations", "source", "TEXT NOT NULL DEFAULT 'bookmark'")?;
        self.ensure_column("citations", "entry_type", "TEXT NOT NULL DEFAULT 'webpage'")?;
        self.ensure_column("citations", "container_title", "TEXT")?;
        self.ensure_column("citations", "volume", "TEXT")?;
        self.ensure_column("citations", "issue", "TEXT")?;
        self.ensure_column("citations", "pages", "TEXT")?;
        Ok(())
    }

    fn ensure_column(&self, table: &str, col: &str, def: &str) -> Result<(), CiteError> {
        let mut stmt = self.conn.prepare(&format!("PRAGMA table_info({table})"))?;
        let exists = stmt
            .query_map([], |r| r.get::<_, String>(1))?
            .flatten()
            .any(|name| name == col);
        if !exists {
            self.conn
                .execute(&format!("ALTER TABLE {table} ADD COLUMN {col} {def}"), [])?;
        }
        Ok(())
    }

    fn load_ignore_sets(
        tx: &rusqlite::Transaction<'_>,
    ) -> Result<(HashSet<String>, HashSet<String>), CiteError> {
        let mut ignored_urls = HashSet::new();
        let mut ignored_domains = HashSet::new();
        let mut stmt = tx.prepare_cached("SELECT kind, pattern FROM ignored_rules")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        for row in rows.flatten() {
            match row.0.as_str() {
                "url" => {
                    ignored_urls.insert(row.1);
                }
                "domain" => {
                    let dom = normalize_domain(&row.1);
                    if !dom.is_empty() {
                        ignored_domains.insert(dom);
                    }
                }
                _ => {}
            }
        }
        Ok((ignored_urls, ignored_domains))
    }

    fn is_ignored(
        url: &str,
        ignored_urls: &HashSet<String>,
        ignored_domains: &HashSet<String>,
    ) -> bool {
        is_url_ignored(url, ignored_urls, ignored_domains)
    }

    fn load_existing_cite_keys(
        tx: &rusqlite::Transaction<'_>,
    ) -> Result<HashSet<String>, CiteError> {
        let mut existing_keys = HashSet::new();
        let mut stmt = tx.prepare_cached("SELECT cite_key FROM citations")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        for k in rows.flatten() {
            existing_keys.insert(k);
        }
        Ok(existing_keys)
    }

    fn begin_sync_batch(&mut self) -> Result<SyncBatchContext<'_>, CiteError> {
        let today = Utc::now().format("%Y-%m-%d").to_string();
        let now_secs = Utc::now().timestamp();
        let tx = self.conn.transaction()?;
        let (ignored_urls, ignored_domains) = Self::load_ignore_sets(&tx)?;
        Ok(SyncBatchContext {
            tx,
            today,
            now_secs,
            ignored_urls,
            ignored_domains,
            existing_keys: None,
            base_counters: HashMap::new(),
            stats: SyncStats {
                inserted: 0,
                updated: 0,
                skipped_filtered: 0,
                skipped_ignored: 0,
                total: 0,
            },
        })
    }

    /// Upserts a batch of Firefox bookmarks into the permanent archive without deleting
    /// older entries or overwriting enriched/user-edited metadata.
    pub fn upsert_firefox_bookmarks(
        &mut self,
        raw: &[RawFirefoxBookmark],
    ) -> Result<SyncStats, CiteError> {
        let mut ctx = self.begin_sync_batch()?;
        for item in raw {
            if ctx.is_ignored(&item.url) {
                ctx.stats.skipped_ignored += 1;
                continue;
            }
            let tags_json = serde_json::to_string(&item.tags).unwrap_or_else(|_| "[]".into());
            let existing = {
                let mut stmt = ctx.tx.prepare_cached(
                    "SELECT id, enriched, title, folder, firefox_tags_json,
                            is_bookmark, source, frecency
                     FROM citations WHERE url = ?1",
                )?;
                stmt.query_row(params![item.url], |r| {
                    Ok(ExistingBookmarkRow {
                        id: r.get(0)?,
                        enriched: r.get(1)?,
                        title: r.get(2)?,
                        folder: r.get(3)?,
                        tags_json: r.get(4)?,
                        is_bookmark: r.get(5)?,
                        source: r.get(6)?,
                        frecency: r.get(7)?,
                    })
                })
                .optional()?
            };

            if let Some(old) = existing {
                let new_source = if old.source == "history" || old.source == "both" {
                    SourceKind::Both.as_db_str()
                } else {
                    SourceKind::Bookmark.as_db_str()
                };
                let new_frecency = old.frecency.max(250);
                let title_changed = old.enriched == 0 && old.title != item.title;
                let changed = title_changed
                    || old.folder != item.folder
                    || old.tags_json != tags_json
                    || old.is_bookmark != 1
                    || old.source != new_source
                    || old.frecency != new_frecency;
                if !changed {
                    continue;
                }
                if old.enriched == 0 {
                    let mut stmt = ctx.tx.prepare_cached(
                        "UPDATE citations
                         SET title = ?1, folder = ?2, firefox_tags_json = ?3,
                             is_bookmark = 1, source = ?4, frecency = ?5
                         WHERE id = ?6",
                    )?;
                    stmt.execute(params![
                        item.title,
                        item.folder,
                        tags_json,
                        new_source,
                        new_frecency,
                        old.id
                    ])?;
                } else {
                    let mut stmt = ctx.tx.prepare_cached(
                        "UPDATE citations
                         SET folder = ?1, firefox_tags_json = ?2,
                             is_bookmark = 1, source = ?3, frecency = ?4
                         WHERE id = ?5",
                    )?;
                    stmt.execute(params![
                        item.folder,
                        tags_json,
                        new_source,
                        new_frecency,
                        old.id
                    ])?;
                }
                ctx.stats.updated += 1;
            } else {
                let key = ctx.alloc_cite_key(&item.title, &item.url)?;
                let frecency = compute_frecency(1, item.date_added_secs, ctx.now_secs, true).max(250);
                let mut stmt = ctx.tx.prepare_cached(
                    "INSERT INTO citations
                     (cite_key, title, url, folder, firefox_tags_json, accessed_at,
                      is_bookmark, visit_count, last_visit_secs, frecency, source)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, 0, ?7, ?8, 'bookmark')",
                )?;
                stmt.execute(params![
                    key,
                    item.title,
                    item.url,
                    item.folder,
                    tags_json,
                    ctx.today,
                    item.date_added_secs.max(0),
                    frecency
                ])?;
                ctx.stats.inserted += 1;
            }
        }
        ctx.finish()
    }

    /// Inserts or reuses a manually added web citation from a pasted or typed URL after `[@`.
    ///
    /// Deduplicates on normalized URL (ignoring trailing slashes), preserves existing enriched
    /// metadata if the URL is already stored, and removes any exact-URL ignore rule so an
    /// explicit manual add always succeeds.
    pub fn upsert_manual_citation(
        &mut self,
        record: &BookmarkCitation,
    ) -> Result<BookmarkCitation, CiteError> {
        let tx = self.conn.transaction()?;
        let trimmed_url = record.url.trim();
        let alt_url = if let Some(stripped) = trimmed_url.strip_suffix('/') {
            stripped.to_owned()
        } else {
            format!("{trimmed_url}/")
        };

        tx.execute(
            "DELETE FROM ignored_rules WHERE kind = 'url' AND (pattern = ?1 OR pattern = ?2)",
            params![trimmed_url, alt_url],
        )?;

        let existing_key: Option<String> = tx
            .query_row(
                "SELECT cite_key FROM citations WHERE url = ?1 OR url = ?2 LIMIT 1",
                params![trimmed_url, alt_url],
                |r| r.get(0),
            )
            .optional()?;

        if let Some(key) = existing_key {
            tx.execute(
                "UPDATE citations SET is_bookmark = 1 WHERE cite_key = ?1",
                params![key],
            )?;
            tx.commit()?;
            return self
                .get_by_key(&key)?
                .ok_or(CiteError::Sqlite(rusqlite::Error::QueryReturnedNoRows));
        }

        let existing_keys = Self::load_existing_cite_keys(&tx)?;
        let cite_key = if !record.cite_key.is_empty() && !existing_keys.contains(&record.cite_key) {
            record.cite_key.clone()
        } else {
            generate_unique_cite_key(&record.title, trimmed_url, &existing_keys)
        };

        let tags_json = serde_json::to_string(&record.firefox_tags).unwrap_or_else(|_| "[]".into());
        let authors_json = serde_json::to_string(&record.authors).unwrap_or_else(|_| "[]".into());
        let accessed_at = if record.accessed_at.is_empty() {
            Utc::now().format("%Y-%m-%d").to_string()
        } else {
            record.accessed_at.clone()
        };
        let now_secs = Utc::now().timestamp();
        let frecency = record.frecency.max(500);

        tx.execute(
            "INSERT INTO citations
             (cite_key, title, url, folder, firefox_tags_json, authors_json, date, publisher, doi,
              accessed_at, enriched, is_bookmark, visit_count, last_visit_secs, frecency, source,
              entry_type, container_title, volume, issue, pages)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 1, ?12, ?13, ?14, 'bookmark',
                     ?15, ?16, ?17, ?18, ?19)",
            params![
                cite_key,
                record.title,
                trimmed_url,
                record.folder,
                tags_json,
                authors_json,
                record.date,
                record.publisher,
                record.doi,
                accessed_at,
                if record.enriched { 1 } else { 0 },
                i64::from(record.visit_count),
                record.last_visit_secs.max(now_secs),
                frecency,
                record.entry_type.as_db_str(),
                record.container_title,
                record.volume,
                record.issue,
                record.pages,
            ],
        )?;
        tx.commit()?;

        self.get_by_key(&cite_key)?
            .ok_or(CiteError::Sqlite(rusqlite::Error::QueryReturnedNoRows))
    }

    /// Appends filtered Firefox Sync / local browser history into the permanent SQLite archive.
    ///
    /// - Drops hidden redirects, untitled stubs, search-engine result pages, and local/OAuth noise.
    /// - Skips manually forgotten URLs and domains (`ignored_rules`).
    /// - Never deletes older entries when Firefox expires history from its cloud store.
    pub fn upsert_history_entries(
        &mut self,
        raw: &[RawHistoryEntry],
    ) -> Result<SyncStats, CiteError> {
        let mut ctx = self.begin_sync_batch()?;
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
            let existing = {
                let mut stmt = ctx.tx.prepare_cached(
                    "SELECT id, enriched, is_bookmark, title, visit_count,
                            last_visit_secs, frecency, source
                     FROM citations WHERE url = ?1",
                )?;
                stmt.query_row(params![item.url], |r| {
                    Ok(ExistingHistoryRow {
                        id: r.get(0)?,
                        enriched: r.get(1)?,
                        is_bookmark: r.get(2)?,
                        title: r.get(3)?,
                        visit_count: r.get(4)?,
                        last_visit_secs: r.get(5)?,
                        frecency: r.get(6)?,
                        source: r.get(7)?,
                    })
                })
                .optional()?
            };

            if let Some(old) = existing {
                let new_vc = (old.visit_count.max(0) as u32).max(item.visit_count);
                let new_last = old.last_visit_secs.max(item.last_visit_secs);
                let computed_frec =
                    compute_frecency(new_vc, new_last, ctx.now_secs, old.is_bookmark != 0);
                let new_frec = old.frecency.max(item.frecency).max(computed_frec);
                let new_source = if old.is_bookmark != 0 {
                    SourceKind::Both.as_db_str()
                } else {
                    SourceKind::History.as_db_str()
                };
                let title_changed =
                    old.enriched == 0 && old.is_bookmark == 0 && old.title != title;
                let changed = title_changed
                    || i64::from(new_vc) != old.visit_count
                    || new_last != old.last_visit_secs
                    || new_frec != old.frecency
                    || old.source != new_source;
                if !changed {
                    continue;
                }
                if old.enriched == 0 && old.is_bookmark == 0 {
                    let mut stmt = ctx.tx.prepare_cached(
                        "UPDATE citations
                         SET title = ?1, visit_count = ?2, last_visit_secs = ?3,
                             frecency = ?4, source = ?5
                         WHERE id = ?6",
                    )?;
                    stmt.execute(params![
                        title,
                        i64::from(new_vc),
                        new_last,
                        new_frec,
                        new_source,
                        old.id
                    ])?;
                } else {
                    let mut stmt = ctx.tx.prepare_cached(
                        "UPDATE citations
                         SET visit_count = ?1, last_visit_secs = ?2,
                             frecency = ?3, source = ?4
                         WHERE id = ?5",
                    )?;
                    stmt.execute(params![
                        i64::from(new_vc),
                        new_last,
                        new_frec,
                        new_source,
                        old.id
                    ])?;
                }
                ctx.stats.updated += 1;
            } else {
                let key = ctx.alloc_cite_key(title, &item.url)?;
                let frec = item.frecency.max(compute_frecency(
                    item.visit_count,
                    item.last_visit_secs,
                    ctx.now_secs,
                    false,
                ));
                let mut stmt = ctx.tx.prepare_cached(
                    "INSERT INTO citations
                     (cite_key, title, url, folder, firefox_tags_json, accessed_at,
                      is_bookmark, visit_count, last_visit_secs, frecency, source)
                     VALUES (?1, ?2, ?3, '', '[]', ?4, 0, ?5, ?6, ?7, 'history')",
                )?;
                stmt.execute(params![
                    key,
                    title,
                    item.url,
                    ctx.today,
                    i64::from(item.visit_count.max(1)),
                    item.last_visit_secs.max(0),
                    frec
                ])?;
                ctx.stats.inserted += 1;
            }
        }
        ctx.finish()
    }

    /// Permanently removes a specific URL (including trailing-slash variants) and its usage rows
    /// from the archive, recording an ignore rule so future sync passes never re-import it.
    pub fn forget_url(&mut self, url: &str) -> Result<usize, CiteError> {
        let trimmed = url.trim();
        if trimmed.is_empty() {
            return Ok(0);
        }
        let stripped = trimmed.trim_end_matches('/');
        let with_slash = format!("{stripped}/");
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT OR IGNORE INTO ignored_rules (kind, pattern) VALUES ('url', ?1)",
            params![stripped],
        )?;
        let keys: Vec<String> = {
            let mut stmt = tx.prepare(
                "SELECT cite_key FROM citations WHERE url = ?1 OR url = ?2 OR url = ?3",
            )?;
            let rows = stmt.query_map(params![trimmed, stripped, with_slash], |r| {
                r.get::<_, String>(0)
            })?;
            rows.flatten().collect()
        };
        for key in &keys {
            tx.execute(
                "DELETE FROM document_usages WHERE cite_key = ?1",
                params![key],
            )?;
        }
        let removed = tx.execute(
            "DELETE FROM citations WHERE url = ?1 OR url = ?2 OR url = ?3",
            params![trimmed, stripped, with_slash],
        )?;
        tx.commit()?;
        Ok(removed)
    }

    /// Permanently removes every archived entry matching `domain` (or its subdomains), cleans up
    /// orphaned usage rows and subdomain favicons, and records a permanent domain ignore rule.
    pub fn forget_domain(&mut self, domain_or_url: &str) -> Result<usize, CiteError> {
        let dom = normalize_domain(domain_or_url);
        if dom.is_empty() {
            return Ok(0);
        }
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT OR IGNORE INTO ignored_rules (kind, pattern) VALUES ('domain', ?1)",
            params![dom],
        )?;

        let mut to_delete: Vec<(i64, String)> = Vec::new();
        {
            let mut stmt = tx.prepare("SELECT id, cite_key, url FROM citations")?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?;
            for (id, cite_key, url) in rows.flatten() {
                if domain_matches(&url, &dom) {
                    to_delete.push((id, cite_key));
                }
            }
        }
        let mut removed = 0usize;
        for (id, cite_key) in to_delete {
            tx.execute(
                "DELETE FROM document_usages WHERE cite_key = ?1",
                params![cite_key],
            )?;
            removed += tx.execute("DELETE FROM citations WHERE id = ?1", params![id])?;
        }
        let sub_pattern = format!("%.{}", dom);
        let _ = tx.execute(
            "DELETE FROM domain_favicons WHERE domain = ?1 OR domain LIKE ?2",
            params![dom, sub_pattern],
        );
        tx.commit()?;
        Ok(removed)
    }

    /// Upserts normalized PNG favicons keyed by normalized domain.
    pub fn upsert_domain_favicons(
        &mut self,
        items: &[(String, Vec<u8>)],
    ) -> Result<usize, CiteError> {
        if items.is_empty() {
            return Ok(0);
        }
        let now_secs = Utc::now().timestamp();
        let tx = self.conn.transaction()?;
        let mut count = 0usize;
        for (domain, png_bytes) in items {
            let dom = normalize_domain(domain);
            if dom.is_empty() || png_bytes.is_empty() {
                continue;
            }
            tx.execute(
                "INSERT INTO domain_favicons (domain, png_bytes, fetched_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(domain) DO UPDATE SET png_bytes = excluded.png_bytes, fetched_at = excluded.fetched_at",
                params![dom, png_bytes, now_secs],
            )?;
            count += 1;
        }
        tx.commit()?;
        Ok(count)
    }

    /// Loads all cached domain favicons (`domain -> PNG bytes`) for instant in-memory UI display.
    pub fn load_all_favicons(&self) -> Result<HashMap<String, Vec<u8>>, CiteError> {
        let mut stmt = self
            .conn
            .prepare("SELECT domain, png_bytes FROM domain_favicons")?;
        let rows = stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
        })?;
        let mut out = HashMap::new();
        for (dom, bytes) in rows.flatten() {
            if !bytes.is_empty() {
                out.insert(dom, bytes);
            }
        }
        Ok(out)
    }

    /// Loads cached favicons (`domain -> PNG bytes`) strictly for the requested domains.
    pub fn load_favicons_for_domains(
        &self,
        domains: &[String],
    ) -> Result<HashMap<String, Vec<u8>>, CiteError> {
        let mut unique = Vec::new();
        let mut seen = HashSet::new();
        for raw in domains {
            let dom = normalize_domain(raw);
            if !dom.is_empty() && seen.insert(dom.clone()) {
                unique.push(dom);
            }
        }
        if unique.is_empty() {
            return Ok(HashMap::new());
        }
        let mut stmt = self
            .conn
            .prepare("SELECT png_bytes FROM domain_favicons WHERE domain = ?1")?;
        let mut out = HashMap::with_capacity(unique.len());
        for dom in unique {
            let bytes: Option<Vec<u8>> = stmt
                .query_row(params![dom], |r| r.get::<_, Vec<u8>>(0))
                .optional()?;
            if let Some(png) = bytes
                && !png.is_empty()
            {
                out.insert(dom, png);
            }
        }
        Ok(out)
    }

    /// Lists all active `(kind, pattern)` ignore rules (`("url", ...)` or `("domain", ...)`).
    pub fn list_ignored_rules(&self) -> Result<Vec<(String, String)>, CiteError> {
        let mut stmt = self
            .conn
            .prepare("SELECT kind, pattern FROM ignored_rules ORDER BY kind, pattern")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        Ok(rows.flatten().collect())
    }

    /// Removes one ignore rule so future syncs may index that URL or domain again.
    pub fn unignore_rule(&mut self, kind: &str, pattern: &str) -> Result<bool, CiteError> {
        let changed = self.conn.execute(
            "DELETE FROM ignored_rules WHERE kind = ?1 AND pattern = ?2",
            params![kind, pattern],
        )?;
        Ok(changed > 0)
    }

    /// Returns `(bookmarks_count, history_only_or_visited_count)` for the archive status summary.
    pub fn archive_counts(&self) -> Result<(usize, usize), CiteError> {
        let bm: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM citations WHERE is_bookmark != 0",
            [],
            |r| r.get(0),
        )?;
        let hist: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM citations WHERE source = 'history' OR source = 'both'",
            [],
            |r| r.get(0),
        )?;
        Ok((bm.max(0) as usize, hist.max(0) as usize))
    }

    /// Replaces the tracked citation usage records for `doc_path` inside one transaction.
    pub fn record_document_citations(
        &mut self,
        doc_path: &str,
        cite_keys: &[String],
    ) -> Result<(), CiteError> {
        let mut counts: HashMap<&str, usize> = HashMap::new();
        for k in cite_keys {
            *counts.entry(k.as_str()).or_insert(0) += 1;
        }

        let tx = self.conn.transaction()?;
        tx.execute(
            "DELETE FROM document_usages WHERE doc_path = ?1",
            params![doc_path],
        )?;
        for (key, count) in counts {
            tx.execute(
                "INSERT INTO document_usages (cite_key, doc_path, occurrence_count)
                 VALUES (?1, ?2, ?3)",
                params![key, doc_path, count as i64],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Applies enriched or user-edited metadata fields to `cite_key`.
    pub fn update_metadata(
        &mut self,
        cite_key: &str,
        patch: &MetadataUpdate,
    ) -> Result<bool, CiteError> {
        let Some(mut cur) = self.get_by_key(cite_key)? else {
            return Ok(false);
        };
        if let Some(ref title) = patch.title
            && !title.trim().is_empty()
        {
            cur.title = title.trim().to_owned();
        }
        if let Some(ref authors) = patch.authors {
            cur.authors = authors.clone();
        }
        if let Some(ref date) = patch.date {
            cur.date = (!date.trim().is_empty()).then(|| date.trim().to_owned());
        }
        if let Some(ref publisher) = patch.publisher {
            cur.publisher = (!publisher.trim().is_empty()).then(|| publisher.trim().to_owned());
        }
        if let Some(ref doi) = patch.doi {
            cur.doi = (!doi.trim().is_empty()).then(|| doi.trim().to_owned());
        }
        if let Some(entry_type) = patch.entry_type {
            cur.entry_type = entry_type;
        }
        if let Some(ref container_title) = patch.container_title {
            cur.container_title =
                (!container_title.trim().is_empty()).then(|| container_title.trim().to_owned());
        }
        if let Some(ref volume) = patch.volume {
            cur.volume = (!volume.trim().is_empty()).then(|| volume.trim().to_owned());
        }
        if let Some(ref issue) = patch.issue {
            cur.issue = (!issue.trim().is_empty()).then(|| issue.trim().to_owned());
        }
        if let Some(ref pages) = patch.pages {
            cur.pages = (!pages.trim().is_empty()).then(|| pages.trim().to_owned());
        }
        if let Some(ref accessed_at) = patch.accessed_at
            && !accessed_at.trim().is_empty()
        {
            cur.accessed_at = accessed_at.trim().to_owned();
        }
        if let Some(enriched) = patch.enriched {
            cur.enriched = enriched;
        }

        let authors_json = serde_json::to_string(&cur.authors).unwrap_or_else(|_| "[]".into());
        let changed = self.conn.execute(
            "UPDATE citations
             SET title = ?1, authors_json = ?2, date = ?3, publisher = ?4, doi = ?5,
                 entry_type = ?6, container_title = ?7, volume = ?8, issue = ?9, pages = ?10,
                 accessed_at = ?11, enriched = ?12
             WHERE cite_key = ?13",
            params![
                cur.title,
                authors_json,
                cur.date,
                cur.publisher,
                cur.doi,
                cur.entry_type.as_db_str(),
                cur.container_title,
                cur.volume,
                cur.issue,
                cur.pages,
                cur.accessed_at,
                i64::from(cur.enriched),
                cite_key
            ],
        )?;
        Ok(changed > 0)
    }

    /// Fetches one citation by `cite_key`, including its sorted `used_in_docs` tags.
    pub fn get_by_key(&self, cite_key: &str) -> Result<Option<BookmarkCitation>, CiteError> {
        let mut row = self
            .conn
            .query_row(
                "SELECT id, cite_key, title, url, folder, firefox_tags_json, authors_json,
                        date, publisher, doi, accessed_at, enriched,
                        is_bookmark, visit_count, last_visit_secs, frecency, source,
                        entry_type, container_title, volume, issue, pages
                 FROM citations WHERE cite_key = ?1",
                params![cite_key],
                row_to_citation,
            )
            .optional()?;

        if let Some(ref mut cite) = row {
            cite.used_in_docs = self.usage_docs_for_key(&cite.cite_key)?;
        }
        Ok(row)
    }

    /// Fetches only the requested `cite_keys` in O(K log N) using the unique `cite_key` index.
    pub fn get_by_keys(
        &self,
        cite_keys: &[String],
    ) -> Result<HashMap<String, BookmarkCitation>, CiteError> {
        let mut out = HashMap::with_capacity(cite_keys.len());
        let mut stmt = self.conn.prepare(
            "SELECT id, cite_key, title, url, folder, firefox_tags_json, authors_json,
                    date, publisher, doi, accessed_at, enriched,
                    is_bookmark, visit_count, last_visit_secs, frecency, source,
                    entry_type, container_title, volume, issue, pages
             FROM citations WHERE cite_key = ?1",
        )?;
        for key in cite_keys {
            if out.contains_key(key) {
                continue;
            }
            if let Some(cite) = stmt.query_row(params![key], row_to_citation).optional()? {
                out.insert(key.clone(), cite);
            }
        }
        Ok(out)
    }

    /// Lists all archived entries (bookmarks + history) with their document-usage tags joined.
    pub fn list_all_with_usage(&self) -> Result<Vec<BookmarkCitation>, CiteError> {
        let mut usage_map: HashMap<String, Vec<String>> = HashMap::new();
        {
            let mut stmt = self
                .conn
                .prepare("SELECT cite_key, doc_path FROM document_usages ORDER BY doc_path ASC")?;
            let rows =
                stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            for row in rows.flatten() {
                usage_map.entry(row.0).or_default().push(row.1);
            }
        }

        let mut stmt = self.conn.prepare(
            "SELECT id, cite_key, title, url, folder, firefox_tags_json, authors_json,
                    date, publisher, doi, accessed_at, enriched,
                    is_bookmark, visit_count, last_visit_secs, frecency, source,
                    entry_type, container_title, volume, issue, pages
             FROM citations
             ORDER BY is_bookmark DESC, frecency DESC, id DESC",
        )?;
        let rows = stmt.query_map([], row_to_citation)?;
        let mut out = Vec::new();
        for item in rows {
            let mut cite = item?;
            if let Some(docs) = usage_map.remove(&cite.cite_key) {
                cite.used_in_docs = docs;
            }
            out.push(cite);
        }
        Ok(out)
    }

    /// Lists every citation used in `doc_path` together with its occurrence count.
    pub fn list_for_document(
        &self,
        doc_path: &str,
    ) -> Result<Vec<(BookmarkCitation, usize)>, CiteError> {
        let mut stmt = self.conn.prepare(
            "SELECT c.id, c.cite_key, c.title, c.url, c.folder, c.firefox_tags_json,
                    c.authors_json, c.date, c.publisher, c.doi, c.accessed_at, c.enriched,
                    c.is_bookmark, c.visit_count, c.last_visit_secs, c.frecency, c.source,
                    c.entry_type, c.container_title, c.volume, c.issue, c.pages,
                    u.occurrence_count
             FROM document_usages u
             JOIN citations c ON c.cite_key = u.cite_key
             WHERE u.doc_path = ?1
             ORDER BY c.cite_key ASC",
        )?;
        let rows = stmt.query_map(params![doc_path], |r| {
            let cite = row_to_citation(r)?;
            let count: i64 = r.get(22)?;
            Ok((cite, count.max(0) as usize))
        })?;
        let mut out = Vec::new();
        for pair in rows {
            let (mut cite, count) = pair?;
            cite.used_in_docs = self.usage_docs_for_key(&cite.cite_key)?;
            out.push((cite, count));
        }
        Ok(out)
    }

    /// Returns total words typed today (local calendar day).
    pub fn words_typed_today(&self) -> Result<u64, CiteError> {
        let today = Local::now().format("%Y-%m-%d").to_string();
        let count: Option<i64> = self
            .conn
            .query_row(
                "SELECT words_typed FROM daily_writing_stats WHERE day = ?1",
                params![today],
                |r| r.get(0),
            )
            .optional()?;
        Ok(count.unwrap_or(0).max(0) as u64)
    }

    /// Adds `delta` newly typed words to today's persisted total and returns the updated count.
    pub fn add_words_typed_today(&mut self, delta: u64) -> Result<u64, CiteError> {
        if delta == 0 {
            return self.words_typed_today();
        }
        let today = Local::now().format("%Y-%m-%d").to_string();
        self.conn.execute(
            "INSERT INTO daily_writing_stats (day, words_typed)
             VALUES (?1, ?2)
             ON CONFLICT(day) DO UPDATE SET words_typed = words_typed + excluded.words_typed",
            params![today, delta as i64],
        )?;
        self.words_typed_today()
    }

    fn usage_docs_for_key(&self, cite_key: &str) -> Result<Vec<String>, CiteError> {
        let mut stmt = self.conn.prepare(
            "SELECT doc_path FROM document_usages WHERE cite_key = ?1 ORDER BY doc_path ASC",
        )?;
        let rows = stmt.query_map(params![cite_key], |r| r.get::<_, String>(0))?;
        Ok(rows.flatten().collect())
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn row_to_citation(r: &rusqlite::Row<'_>) -> rusqlite::Result<BookmarkCitation> {
    let tags_json: String = r.get(5)?;
    let authors_json: String = r.get(6)?;
    let source_str: String = r.get(16)?;
    let entry_type_str: String = r.get(17)?;
    Ok(BookmarkCitation {
        id: r.get(0)?,
        cite_key: r.get(1)?,
        title: r.get(2)?,
        url: r.get(3)?,
        folder: r.get(4)?,
        firefox_tags: serde_json::from_str(&tags_json).unwrap_or_default(),
        authors: serde_json::from_str(&authors_json).unwrap_or_default(),
        date: r.get(7)?,
        publisher: r.get(8)?,
        doi: r.get(9)?,
        entry_type: CitationKind::from_type_str(&entry_type_str),
        container_title: r.get(18)?,
        volume: r.get(19)?,
        issue: r.get(20)?,
        pages: r.get(21)?,
        accessed_at: r.get(10)?,
        enriched: r.get::<_, i64>(11)? != 0,
        used_in_docs: Vec::new(),
        is_bookmark: r.get::<_, i64>(12)? != 0,
        visit_count: r.get::<_, i64>(13)?.max(0) as u32,
        last_visit_secs: r.get(14)?,
        frecency: r.get(15)?,
        source: SourceKind::from_db_str(&source_str),
    })
}

/// Constructs a new `BookmarkCitation` ready for immediate in-memory indexing and async SQLite
/// persistence from a manually pasted or typed `ManualCitationLink`.
pub fn build_manual_citation_record(
    link: &ManualCitationLink,
    existing_keys: &HashSet<String>,
) -> BookmarkCitation {
    build_manual_citation_record_with(link, |k| existing_keys.contains(k))
}

pub(crate) fn build_manual_citation_record_with<F>(
    link: &ManualCitationLink,
    key_exists: F,
) -> BookmarkCitation
where
    F: Fn(&str) -> bool,
{
    let cite_key = generate_unique_cite_key_with(&link.fallback_title, &link.url, key_exists);
    let today = Utc::now().format("%Y-%m-%d").to_string();
    let now_secs = Utc::now().timestamp();
    BookmarkCitation {
        id: 0,
        cite_key,
        title: link.fallback_title.clone(),
        url: link.url.clone(),
        folder: "Manual".to_owned(),
        firefox_tags: Vec::new(),
        authors: Vec::new(),
        date: None,
        publisher: None,
        doi: link.doi.clone(),
        entry_type: CitationKind::Webpage,
        container_title: None,
        volume: None,
        issue: None,
        pages: None,
        accessed_at: today,
        enriched: false,
        used_in_docs: Vec::new(),
        is_bookmark: true,
        visit_count: 1,
        last_visit_secs: now_secs,
        frecency: 500,
        source: SourceKind::Bookmark,
    }
}

pub(crate) fn is_url_ignored(
    url: &str,
    ignored_urls: &HashSet<String>,
    ignored_domains: &HashSet<String>,
) -> bool {
    if ignored_urls.contains(url) {
        return true;
    }
    if ignored_domains.is_empty() {
        return false;
    }
    let dom = normalize_domain(url);
    if dom.is_empty() {
        return false;
    }
    let mut tail = dom.as_str();
    loop {
        if ignored_domains.contains(tail) {
            return true;
        }
        let Some(dot) = tail.find('.') else {
            return false;
        };
        tail = &tail[dot + 1..];
    }
}

pub(crate) fn build_cite_key_base(title: &str, url: &str) -> String {
    let host = extract_domain_slug(url);
    let words: Vec<String> = title
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| w.len() >= 3)
        .filter(|w| {
            !matches!(
                w.to_ascii_lowercase().as_str(),
                "the" | "and" | "for" | "with" | "from" | "that" | "this"
            )
        })
        .take(2)
        .map(|w| w.to_ascii_lowercase())
        .collect();

    if words.is_empty() {
        if host.is_empty() {
            "ref".to_owned()
        } else {
            host
        }
    } else if host.is_empty() {
        words.join("-")
    } else {
        format!("{host}-{}", words.join("-"))
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn generate_unique_cite_key(title: &str, url: &str, existing: &HashSet<String>) -> String {
    generate_unique_cite_key_with(title, url, |k| existing.contains(k))
}

pub(crate) fn generate_unique_cite_key_with<F>(title: &str, url: &str, key_exists: F) -> String
where
    F: Fn(&str) -> bool,
{
    let base = build_cite_key_base(title, url);
    if !key_exists(&base) {
        return base;
    }
    let mut n = 2usize;
    loop {
        let candidate = format!("{base}-{n}");
        if !key_exists(&candidate) {
            return candidate;
        }
        n += 1;
    }
}

fn extract_domain_slug(url: &str) -> String {
    let host = normalize_domain(url);
    let label = host.split('.').next().unwrap_or("");
    label
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}
