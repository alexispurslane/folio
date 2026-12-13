//! PDS publication scanner, icon fetcher, and sibling-post / URL heuristic detector for
//! `PublicationFormat` and `PathPattern`.

use crate::IntegrationError;
use crate::atproto::types::{
    AtprotoRpc, ListedRecord, PathPattern, PublicationFormat, ScannedPublication,
};

/// Infers `(PublicationFormat, inferred_by_fallback)` from sibling `site.standard.document`
/// records, publication base `url`, and optional `app.greengale.publication` presence.
#[must_use]
pub fn infer_publication_format(
    _publication_url: &str,
    _sibling_docs: &[&ListedRecord],
    _has_greengale_pub: bool,
) -> (PublicationFormat, bool) {
    todo!("infer_publication_format")
}

/// Infers the URL [`PathPattern`] from existing sibling `site.standard.document` records and
/// the detected [`PublicationFormat`].
#[must_use]
pub fn infer_path_pattern(
    _sibling_docs: &[&ListedRecord],
    _format: PublicationFormat,
) -> PathPattern {
    todo!("infer_path_pattern")
}

/// Scans the authenticated user's PDS for `site.standard.publication` (and
/// `app.greengale.publication`), fetches publication icons, inspects sibling
/// `site.standard.document` records, and returns enriched [`ScannedPublication`] entries.
pub async fn scan_publications<R: AtprotoRpc>(
    _rpc: &mut R,
) -> Result<Vec<ScannedPublication>, IntegrationError> {
    todo!("scan_publications")
}
