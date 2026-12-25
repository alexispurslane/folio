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

/// Scholarly / web entry classification used by DOI enrichment, Hayagriva CSL, and exporters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CitationKind {
    #[default]
    Webpage,
    JournalArticle,
    ConferencePaper,
    Book,
    BookChapter,
    Preprint,
    Report,
}

impl CitationKind {
    pub fn all() -> [Self; 7] {
        [
            Self::Webpage,
            Self::JournalArticle,
            Self::ConferencePaper,
            Self::Book,
            Self::BookChapter,
            Self::Preprint,
            Self::Report,
        ]
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Webpage => "Website",
            Self::JournalArticle => "Journal Article",
            Self::ConferencePaper => "Conference Paper",
            Self::Book => "Book",
            Self::BookChapter => "Book Chapter",
            Self::Preprint => "Preprint",
            Self::Report => "Report",
        }
    }

    pub fn as_db_str(self) -> &'static str {
        match self {
            Self::Webpage => "webpage",
            Self::JournalArticle => "journal-article",
            Self::ConferencePaper => "paper-conference",
            Self::Book => "book",
            Self::BookChapter => "book-chapter",
            Self::Preprint => "preprint",
            Self::Report => "report",
        }
    }

    /// Parses stored DB strings as well as Crossref and CSL-JSON `type` identifiers.
    pub fn from_type_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "journal-article" | "article-journal" | "article" => Self::JournalArticle,
            "proceedings-article" | "paper-conference" | "inproceedings" | "conference-paper" => {
                Self::ConferencePaper
            }
            "book" | "monograph" | "edited-book" | "reference-book" => Self::Book,
            "book-chapter" | "chapter" | "book-section" | "incollection" => Self::BookChapter,
            "posted-content" | "preprint" => Self::Preprint,
            "report" | "techreport" | "standard" => Self::Report,
            _ => Self::Webpage,
        }
    }
}

impl fmt::Display for CitationKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.display_name())
    }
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
    #[serde(default)]
    pub entry_type: CitationKind,
    #[serde(default)]
    pub container_title: Option<String>,
    #[serde(default)]
    pub volume: Option<String>,
    #[serde(default)]
    pub issue: Option<String>,
    #[serde(default)]
    pub pages: Option<String>,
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

    /// Applies an enrichment or user-edit `MetadataUpdate` in place (mirrors `CitationStore::update_metadata`).
    pub fn apply_patch(&mut self, patch: &MetadataUpdate) {
        if let Some(ref title) = patch.title
            && !title.trim().is_empty()
        {
            self.title = title.trim().to_owned();
        }
        if let Some(ref authors) = patch.authors {
            self.authors = authors.clone();
        }
        if let Some(ref date) = patch.date {
            self.date = (!date.trim().is_empty()).then(|| date.trim().to_owned());
        }
        if let Some(ref publisher) = patch.publisher {
            self.publisher = (!publisher.trim().is_empty()).then(|| publisher.trim().to_owned());
        }
        if let Some(ref doi) = patch.doi {
            self.doi = (!doi.trim().is_empty()).then(|| doi.trim().to_owned());
        }
        if let Some(entry_type) = patch.entry_type {
            self.entry_type = entry_type;
        }
        if let Some(ref container_title) = patch.container_title {
            self.container_title =
                (!container_title.trim().is_empty()).then(|| container_title.trim().to_owned());
        }
        if let Some(ref volume) = patch.volume {
            self.volume = (!volume.trim().is_empty()).then(|| volume.trim().to_owned());
        }
        if let Some(ref issue) = patch.issue {
            self.issue = (!issue.trim().is_empty()).then(|| issue.trim().to_owned());
        }
        if let Some(ref pages) = patch.pages {
            self.pages = (!pages.trim().is_empty()).then(|| pages.trim().to_owned());
        }
        if let Some(ref accessed_at) = patch.accessed_at
            && !accessed_at.trim().is_empty()
        {
            self.accessed_at = accessed_at.trim().to_owned();
        }
        if let Some(enriched) = patch.enriched {
            self.enriched = enriched;
        }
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
    pub entry_type: Option<CitationKind>,
    pub container_title: Option<String>,
    pub volume: Option<String>,
    pub issue: Option<String>,
    pub pages: Option<String>,
    pub accessed_at: Option<String>,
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
    #[cfg(not(target_arch = "wasm32"))]
    Sqlite(rusqlite::Error),
    Storage(String),
    Http(String),
    Format(String),
    Crypto(String),
    Auth(String),
}

impl fmt::Display for CiteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O error: {e}"),
            #[cfg(not(target_arch = "wasm32"))]
            Self::Sqlite(e) => write!(f, "SQLite error: {e}"),
            Self::Storage(e) => write!(f, "Storage error: {e}"),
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

#[cfg(not(target_arch = "wasm32"))]
impl From<rusqlite::Error> for CiteError {
    fn from(e: rusqlite::Error) -> Self {
        Self::Sqlite(e)
    }
}
