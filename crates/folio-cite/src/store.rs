//! Local SQLite (WAL + FTS5) citation library and document-usage index.

use crate::model::{BookmarkCitation, CiteError, MetadataUpdate, RawFirefoxBookmark, SyncStats};
use chrono::{Local, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// Authoritative SQLite store for synced Firefox bookmarks, enriched citation metadata,
/// and per-document usage backlinks.
pub struct CitationStore {
    conn: Connection,
}

impl CitationStore {
    /// Opens or initializes a persistent SQLite database in WAL mode at `path`.
    pub fn open(path: &Path) -> Result<Self, CiteError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        let store = Self { conn };
        store.init_schema(true)?;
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
                accessed_at TEXT NOT NULL,
                enriched INTEGER NOT NULL DEFAULT 0
            );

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
            ",
        )?;
        Ok(())
    }

    /// Upserts a batch of Firefox bookmarks without overwriting enriched or user-edited
    /// citation fields (`authors`, `date`, `publisher`, `doi`, `enriched`).
    pub fn upsert_firefox_bookmarks(
        &mut self,
        raw: &[RawFirefoxBookmark],
    ) -> Result<SyncStats, CiteError> {
        let today = Utc::now().format("%Y-%m-%d").to_string();
        let tx = self.conn.transaction()?;

        let mut existing_keys: HashSet<String> = HashSet::new();
        {
            let mut stmt = tx.prepare("SELECT cite_key FROM citations")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            for k in rows.flatten() {
                existing_keys.insert(k);
            }
        }

        let mut inserted = 0usize;
        let mut updated = 0usize;

        for item in raw {
            let tags_json = serde_json::to_string(&item.tags).unwrap_or_else(|_| "[]".into());
            let existing: Option<(i64, i64)> = tx
                .query_row(
                    "SELECT id, enriched FROM citations WHERE url = ?1",
                    params![item.url],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;

            if let Some((id, enriched)) = existing {
                // Only update title if not enriched/edited; always keep folder and tags fresh.
                if enriched == 0 {
                    tx.execute(
                        "UPDATE citations SET title = ?1, folder = ?2, firefox_tags_json = ?3 WHERE id = ?4",
                        params![item.title, item.folder, tags_json, id],
                    )?;
                } else {
                    tx.execute(
                        "UPDATE citations SET folder = ?1, firefox_tags_json = ?2 WHERE id = ?3",
                        params![item.folder, tags_json, id],
                    )?;
                }
                updated += 1;
            } else {
                let key = generate_unique_cite_key(&item.title, &item.url, &existing_keys);
                existing_keys.insert(key.clone());
                tx.execute(
                    "INSERT INTO citations (cite_key, title, url, folder, firefox_tags_json, accessed_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![key, item.title, item.url, item.folder, tags_json, today],
                )?;
                inserted += 1;
            }
        }

        let total: i64 = tx.query_row("SELECT COUNT(*) FROM citations", [], |r| r.get(0))?;
        tx.commit()?;

        Ok(SyncStats {
            inserted,
            updated,
            total: total as usize,
        })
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
        if let Some(enriched) = patch.enriched {
            cur.enriched = enriched;
        }

        let authors_json = serde_json::to_string(&cur.authors).unwrap_or_else(|_| "[]".into());
        let changed = self.conn.execute(
            "UPDATE citations
             SET title = ?1, authors_json = ?2, date = ?3, publisher = ?4, doi = ?5, enriched = ?6
             WHERE cite_key = ?7",
            params![
                cur.title,
                authors_json,
                cur.date,
                cur.publisher,
                cur.doi,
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
                        date, publisher, doi, accessed_at, enriched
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

    /// Lists all bookmarks with their document-usage tags joined cleanly in two queries.
    pub fn list_all_with_usage(&self) -> Result<Vec<BookmarkCitation>, CiteError> {
        let mut usage_map: HashMap<String, Vec<String>> = HashMap::new();
        {
            let mut stmt = self
                .conn
                .prepare("SELECT cite_key, doc_path FROM document_usages ORDER BY doc_path ASC")?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            for row in rows.flatten() {
                usage_map.entry(row.0).or_default().push(row.1);
            }
        }

        let mut stmt = self.conn.prepare(
            "SELECT id, cite_key, title, url, folder, firefox_tags_json, authors_json,
                    date, publisher, doi, accessed_at, enriched
             FROM citations ORDER BY id DESC",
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
                    u.occurrence_count
             FROM document_usages u
             JOIN citations c ON c.cite_key = u.cite_key
             WHERE u.doc_path = ?1
             ORDER BY c.cite_key ASC",
        )?;
        let rows = stmt.query_map(params![doc_path], |r| {
            let cite = row_to_citation(r)?;
            let count: i64 = r.get(12)?;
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
        let mut stmt = self
            .conn
            .prepare("SELECT doc_path FROM document_usages WHERE cite_key = ?1 ORDER BY doc_path ASC")?;
        let rows = stmt.query_map(params![cite_key], |r| r.get::<_, String>(0))?;
        Ok(rows.flatten().collect())
    }
}

fn row_to_citation(r: &rusqlite::Row<'_>) -> rusqlite::Result<BookmarkCitation> {
    let tags_json: String = r.get(5)?;
    let authors_json: String = r.get(6)?;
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
        accessed_at: r.get(10)?,
        enriched: r.get::<_, i64>(11)? != 0,
        used_in_docs: Vec::new(),
    })
}

fn generate_unique_cite_key(title: &str, url: &str, existing: &HashSet<String>) -> String {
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

    let base = if words.is_empty() {
        if host.is_empty() {
            "ref".to_owned()
        } else {
            host
        }
    } else if host.is_empty() {
        words.join("-")
    } else {
        format!("{host}-{}", words.join("-"))
    };

    if !existing.contains(&base) {
        return base;
    }
    let mut n = 2usize;
    loop {
        let candidate = format!("{base}-{n}");
        if !existing.contains(&candidate) {
            return candidate;
        }
        n += 1;
    }
}

fn extract_domain_slug(url: &str) -> String {
    let without_scheme = url
        .split_once("://")
        .map_or(url, |(_, rest)| rest);
    let host = without_scheme
        .split('/')
        .next()
        .unwrap_or("")
        .trim_start_matches("www.");
    let label = host.split('.').next().unwrap_or("");
    label
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}
