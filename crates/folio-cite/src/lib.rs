//! WAL-safe local Firefox/Zen `places.sqlite` reader, permanent SQLite citation store with
//! Forget controls, lock-free nucleo fuzzy search with bookmark/frecency boost, enrichment,
//! Hayagriva CSL, and export.

pub mod chromium;
pub mod csl;
pub mod enrich;
pub mod export;
pub mod favicon;
pub mod filter;
pub mod firefox;
pub mod local_watcher;
pub mod model;
pub mod net_guard;
pub mod portable_store;
pub mod search;
#[cfg(not(target_arch = "wasm32"))]
mod sqlite_snapshot;
pub mod store;
pub mod worker;

pub use chromium::{
    chromium_time_to_unix_secs, discover_chromium_profiles, discover_chromium_profiles_in_home,
    parse_chromium_bookmarks_json, read_chromium_bookmarks, read_chromium_favicons_wal_safe,
    read_chromium_history_wal_safe, read_chromium_profile_wal_safe,
};
pub use csl::{FormattedBibEntry, FormattedDocumentCitations, format_document_citations};
pub use enrich::{
    ManualCitationLink, extract_doi_from_url, fetch_citation_metadata, fetch_doi_metadata,
    fetch_url_metadata, parse_crossref_json, parse_csl_json, parse_html_metadata,
    parse_manual_citation_url,
};
pub use export::{
    export_bibliography_html, export_bibliography_markdown, export_bibliography_plain_text,
    export_bibtex, export_csl_json, export_hayagriva_yaml, export_html, export_markdown,
};
pub use favicon::{
    fetch_domain_favicon, fetch_favicon_from_urls, normalize_favicon_to_png,
    read_firefox_favicons_wal_safe,
};
pub use filter::{
    compute_frecency, domain_matches, is_noise_auth_or_local_url, is_search_engine_url,
    is_untitled_stub, normalize_domain, should_index_history_entry,
};
pub use firefox::{
    FirefoxSyncWatcher, discover_firefox_profiles, discover_firefox_profiles_in_home,
    read_firefox_bookmarks_wal_safe, read_firefox_history_wal_safe, read_firefox_places_wal_safe,
};
pub use local_watcher::{LocalBrowserProfile, LocalBrowserWatcher};
pub use model::{
    BibliographyPlacement, BookmarkCitation, CitationKind, CitationStyle, CiteError, LibraryFilter,
    MetadataUpdate, RawFirefoxBookmark, RawHistoryEntry, SourceKind, SyncStats,
};
pub use net_guard::{build_public_http_client, is_public_ip, validate_public_http_url};
#[cfg(not(target_arch = "wasm32"))]
pub use net_guard::{apply_platform_tls_roots, webpki_root_certificates};
pub use portable_store::PortableCitationBackend;
pub use search::{CitationSearchIndex, SearchHit};
pub use store::{CitationStore, build_manual_citation_record};
pub use worker::{
    CitationDocConfig, CitationDocOutput, CitationWorker, CitationWorkerHooks, SharedCitationCache,
    build_inline_labels_map, citation_items_equal, collect_author_tokens,
};
