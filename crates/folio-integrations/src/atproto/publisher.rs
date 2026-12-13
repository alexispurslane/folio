//! ATProto TID generation, deduplicated PDS image upload, and multi-publication publisher.

use crate::atproto::types::{
    AtprotoRpc, PublishRequest, PublicationPublishResult,
};

/// Generates a valid 13-character base32-sortable ATProto TID (`[234567abcdefghijklmnopqrstuvwxyz]`).
#[must_use]
pub fn generate_tid() -> String {
    todo!("generate_tid")
}

/// Uploads unique local images once and creates or updates (`putRecord`) the document across
/// every selected publication in `request`.
pub async fn publish_to_publications<R: AtprotoRpc>(
    _rpc: &mut R,
    _request: &PublishRequest,
) -> Vec<PublicationPublishResult> {
    todo!("publish_to_publications")
}
