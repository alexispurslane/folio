//! Self-contained ATProto OAuth 2.1 / `createSession` client, PDS publication scanner,
//! shared UTF-8 byte-facet & blob encoder, thin format drivers, and `standard.site` publisher.

pub mod auth;
pub mod client;
pub mod drivers;
pub mod publisher;
pub mod scanner;
pub mod types;

pub use crate::publish::common_doc;
pub use crate::publish::{extract_common_publish_doc, slugify_ascii};
pub use auth::{
    DEFAULT_ATPROTO_CLIENT_ID, DEFAULT_ATPROTO_MOBILE_REDIRECT_URI, DEFAULT_ATPROTO_OAUTH_SCOPE,
    AtprotoClientConfig, PendingAtprotoDeepLinkOAuth, PendingAtprotoOAuth,
    complete_atproto_deep_link_oauth, complete_atproto_oauth, create_legacy_session,
    default_atproto_client_id, discover_atproto_oauth_servers,
    discover_atproto_oauth_servers_with_policy, resolve_handle_and_pds, revoke_atproto_session,
    start_atproto_deep_link_oauth, start_atproto_oauth,
};
pub use client::AtprotoClient;
pub use drivers::{
    GreenGaleDocumentBuildArgs, StandardContentTarget, StandardDocumentBuildArgs,
    build_greengale_document_record, build_standard_document_record, encode_content_for_format,
};
pub use publisher::{generate_tid, publish_to_publications};
pub use scanner::{infer_path_pattern, infer_publication_format, scan_publications};
pub use types::{
    AtprotoAccountSession, AtprotoAuthOutcome, AtprotoCredentials, AtprotoRpc, BlobRef,
    CommonBlock, CommonFacet, CommonListItem, CommonPublishDoc, FacetKind, FacetedText,
    ImageSource, LegacySessionCredentials, OAuthSessionCredentials, PathPattern, PublishRequest,
    PublicationFormat, PublicationPublishResult, RecordListPage, RecordWriteReceipt,
    ScannedPublication, UploadedBlobInfo, UploadedBlobMap,
};
