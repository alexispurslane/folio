//! Shared `DocumentSnapshot -> CommonPublishDoc` driver producing stripped plain-text
//! `textContent`, canonical Markdown, structured blocks with UTF-8 byte-indexed facets, and
//! deduplicated local image paths.

use crate::atproto::types::CommonPublishDoc;
use folio_core::DocumentSnapshot;
use std::path::Path;

/// Extracts a [`CommonPublishDoc`] once from `snapshot` for publishing across any number of
/// target `standard.site` publications.
#[must_use]
pub fn extract_common_publish_doc(
    _snapshot: &DocumentSnapshot,
    _doc_dir: Option<&Path>,
    _fallback_title: &str,
) -> CommonPublishDoc {
    todo!("extract_common_publish_doc")
}
