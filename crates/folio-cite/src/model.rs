//! Shared domain models for Firefox bookmarks, cloud history archive, enriched citations,
//! global CSL settings, and document usage tags.

use serde::{Deserialize, Serialize};
use std::fmt;

/// Global citation style preset selectable by the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum CitationStyle {
    #[default]
    Mla,
    ChicagoAuthorDate,
    ChicagoNotes,
}

impl CitationStyle {
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Mla => "MLA (9th ed.)",
            Self::ChicagoAuthorDate => "Chicago Author-Date (18th ed.)",
            Self::ChicagoNotes => "Chicago Notes & Bibliography (18th ed.)",
        }
    }

    pub fn all() -> [Self; 3] {
        [Self::Mla, Self::ChicagoAuthorDate, Self::ChicagoNotes]
    }
}

/// Whether citations appear as inline parenthetical + bottom bibliography, or superscript
/// footnote + bottom footnotes block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum BibliographyPlacement {
    #[default]
    Bibliography,
    Footnote,
}

impl BibliographyPlacement {
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Bibliography => "Inline + Bibliography",
            Self::Footnote => "Superscript Footnotes",
        }
    }
}

/// Provenance of an archived URL in Folio's permanent SQLite library.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    #[default]
    Bookmark,
    History,
    Both,
}

impl SourceKind {
    pub fn as_db_str(self) -> &'static str {
        match self {
            Self::Bookmark => "bookmark",
            Self::History => "history",
            Self::Both => "both",
        }
    }

    pub fn from_db_str(s: &str) -> Self {
        match s {
            "history" => Self::History,
            "both" => Self::Both,
            _ => Self::Bookmark,
        }
    }
}

/// Filter mode for browsing the citation library drawer (`All`, `Bookmarks`, `History`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum LibraryFilter {
    #[default]
    All,
    Bookmarks,
    History,
}

/// Raw bookmark record extracted from Firefox Sync cloud or local `places.sqlite`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawFirefoxBookmark {
    pub title: String,
    pub url: String,
    pub folder: String,
    pub tags: Vec<String>,
    pub date_added_secs: i64,
}

/// Raw history visit record extracted from Firefox Sync `/storage/history` or local `places.sqlite`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawHistoryEntry {
    pub url: String,
    pub title: String,
    pub visit_count: u32,
    pub last_visit_secs: i64,
    pub frecency: i64,
    pub hidden: bool,
    /// Firefox visit transition types (e.g., 1=link, 2=typed, 5=redirect_perm, 6=redirect_temp).
    pub visit_types: Vec<u8>,
}

/// Authoritative stored citation or archived history entry backed by local SQLite.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BookmarkCitation {
    pub id: i64,
    pub cite_key: String,
    pub title: String,
    pub url: String,
    pub folder: String,
    pub firefox_tags: Vec<String>,
    pub authors: Vec<String>,
    pub date: Option<String>,
    pub publisher: Option<String>,
    pub doi: Option<String>,
    pub accessed_at: String,
    pub enriched: bool,
    /// Document paths/names in Folio that cite this entry.
    pub used_in_docs: Vec<String>,
    #[serde(default = "default_true")]
    pub is_bookmark: bool,
    #[serde(default)]
    pub visit_count: u32,
    #[serde(default)]
    pub last_visit_secs: i64,
    #[serde(default)]
    pub frecency: i64,
    #[serde(default)]
    pub source: SourceKind,
}

fn default_true() -> bool {
    true
}

impl BookmarkCitation {
    /// Returns the normalized domain host (lowercase, without leading `www.`).
    pub fn domain(&self) -> String {
        crate::filter::normalize_domain(&self.url)
    }
}

/// Partial update written after on-first-cite enrichment or manual user edits.
#[derive(Debug, Clone, Default)]
pub struct MetadataUpdate {
    pub title: Option<String>,
    pub authors: Option<Vec<String>>,
    pub date: Option<String>,
    pub publisher: Option<String>,
    pub doi: Option<String>,
    pub enriched: Option<bool>,
}

/// Summary counts returned after syncing bookmarks or history into the archive.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SyncStats {
    pub inserted: usize,
    pub updated: usize,
    pub skipped_filtered: usize,
    pub skipped_ignored: usize,
    pub total: usize,
}

/// Errors produced by `folio-cite`.
#[derive(Debug)]
pub enum CiteError {
    Io(std::io::Error),
    Sqlite(rusqlite::Error),
    Http(String),
    Format(String),
    Crypto(String),
    Auth(String),
}

impl fmt::Display for CiteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::Sqlite(e) => write!(f, "SQLite error: {e}"),
            Self::Http(e) => write!(f, "HTTP error: {e}"),
            Self::Format(e) => write!(f, "Formatting error: {e}"),
            Self::Crypto(e) => write!(f, "Sync crypto error: {e}"),
            Self::Auth(e) => write!(f, "Mozilla Accounts auth error: {e}"),
        }
    }
}

impl std::error::Error for CiteError {}

impl From<std::io::Error> for CiteError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<rusqlite::Error> for CiteError {
    fn from(e: rusqlite::Error) -> Self {
        Self::Sqlite(e)
    }
}
