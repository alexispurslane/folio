//! Thin secondary format drivers turning [`CommonPublishDoc`] + [`UploadedBlobMap`] into
//! wire-format JSON for Leaflet, Offprint, Pckt, GreenGale, and Markpub.

use crate::atproto::types::{
    CommonPublishDoc, PublicationFormat, RecordWriteReceipt, UploadedBlobMap,
};
use serde_json::Value;

/// Encodes the open-union `content` object for `Leaflet`, `Offprint`, `Pckt`, or `Markpub`.
#[must_use]
pub fn encode_content_for_format(
    _format: PublicationFormat,
    _doc: &CommonPublishDoc,
    _blobs: &UploadedBlobMap,
) -> Value {
    todo!("encode_content_for_format")
}

/// Builds the companion `app.greengale.document` record JSON for GreenGale dual-publishing.
#[must_use]
pub fn build_greengale_document_record(
    _doc: &CommonPublishDoc,
    _blobs: &UploadedBlobMap,
    _published_at: &str,
) -> Value {
    todo!("build_greengale_document_record")
}

/// Parameters for assembling one `site.standard.document` record payload.
#[derive(Debug, Clone)]
pub struct StandardDocumentBuildArgs<'a> {
    pub publication_uri: &'a str,
    pub path: &'a str,
    pub format: PublicationFormat,
    pub published_at: &'a str,
    pub updated_at: Option<&'a str>,
    pub greengale_receipt: Option<&'a RecordWriteReceipt>,
}

/// Builds a complete `site.standard.document` record JSON value ready for `createRecord`/`putRecord`.
#[must_use]
pub fn build_standard_document_record(
    _doc: &CommonPublishDoc,
    _blobs: &UploadedBlobMap,
    _args: &StandardDocumentBuildArgs<'_>,
) -> Value {
    todo!("build_standard_document_record")
}
