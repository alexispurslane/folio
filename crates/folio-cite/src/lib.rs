//! Firefox places.sqlite WAL-safe bookmark sync, local SQLite citation store,
//! lock-free nucleo fuzzy search, on-first-cite enrichment, Hayagriva CSL, and export.

pub mod csl;
pub mod enrich;
pub mod export;
pub mod firefox;
pub mod model;
pub mod search;
pub mod store;

pub use csl::{FormattedBibEntry, FormattedDocumentCitations, format_document_citations};
pub use enrich::{fetch_url_metadata, parse_html_metadata};
pub use export::{export_bibtex, export_csl_json, export_hayagriva_yaml, export_html};
pub use firefox::{
    FirefoxSyncWatcher, discover_firefox_profiles, discover_firefox_profiles_in_home,
    read_firefox_bookmarks_wal_safe,
};
pub use model::{
    BibliographyPlacement, BookmarkCitation, CitationStyle, CiteError, MetadataUpdate,
    RawFirefoxBookmark, SyncStats,
};
pub use search::{CitationSearchIndex, SearchHit};
pub use store::CitationStore;
