//! Shared data types and RPC boundary trait for ATProto authentication, PDS scanning,
//! common document IR, format drivers, and publishing.

use crate::IntegrationError;
use base64::engine::general_purpose::STANDARD as B64_STD;
use folio_core::PublishedPostLink;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::path::{Path, PathBuf};

/// Maximum size in bytes accepted when downloading a publication icon blob via `getBlob`.
pub const MAX_ICON_BYTES: usize = 1_048_576;

/// Supported ATProto `standard.site` body content formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PublicationFormat {
    Leaflet,
    Offprint,
    Pckt,
    GreenGale,
    Markpub,
}

impl PublicationFormat {
    /// Stable lowercase identifier persisted in `DocumentSidecar::published_posts`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Leaflet => "leaflet",
            Self::Offprint => "offprint",
            Self::Pckt => "pckt",
            Self::GreenGale => "greengale",
            Self::Markpub => "markpub",
        }
    }

    /// Human-readable label shown inside the `Publish` modal.
    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Leaflet => "Leaflet",
            Self::Offprint => "Offprint",
            Self::Pckt => "Pckt",
            Self::GreenGale => "GreenGale",
            Self::Markpub => "Markdown",
        }
    }

    /// All selectable formats in display order.
    #[must_use]
    pub const fn all() -> [Self; 5] {
        [
            Self::Leaflet,
            Self::Offprint,
            Self::Pckt,
            Self::GreenGale,
            Self::Markpub,
        ]
    }
}

/// URL path shape inferred from a publication's existing sibling `site.standard.document` records.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PathPattern {
    /// Path uses the record key directly (for example `/3mbfqhezge25u`, typical for Leaflet).
    RkeyOnly,
    /// Path prefixes the record key with a fixed directory (for example `/alice.bsky.social/<rkey>`).
    PrefixedRkey { prefix: String },
    /// Path prefixes a slug with a fixed directory (for example `/posts/<slug>`).
    PrefixedSlug { prefix: String },
    /// Path uses `/<slug>` at the publication root.
    RootSlug,
}

impl PathPattern {
    /// Renders a normalized leading-slash path for a document given its `rkey` and `slug`.
    #[must_use]
    pub fn render(&self, rkey: &str, slug: &str) -> String {
        match self {
            Self::RkeyOnly => format!("/{rkey}"),
            Self::PrefixedRkey { prefix } => {
                let clean_prefix = prefix.trim_matches('/');
                if clean_prefix.is_empty() {
                    format!("/{rkey}")
                } else {
                    format!("/{clean_prefix}/{rkey}")
                }
            }
            Self::PrefixedSlug { prefix } => {
                let clean_prefix = prefix.trim_matches('/');
                if clean_prefix.is_empty() {
                    format!("/{slug}")
                } else {
                    format!("/{clean_prefix}/{slug}")
                }
            }
            Self::RootSlug => format!("/{slug}"),
        }
    }
}

/// ATProto blob reference returned by `com.atproto.repo.uploadBlob`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlobRef {
    #[serde(rename = "$type")]
    pub kind: String,
    #[serde(rename = "ref")]
    pub link: BlobLink,
    #[serde(rename = "mimeType")]
    pub mime_type: String,
    pub size: u64,
}

/// Nested CID link inside an ATProto [`BlobRef`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlobLink {
    #[serde(rename = "$link")]
    pub cid: String,
}

/// Uploaded blob reference paired with natural pixel dimensions (needed by Leaflet/Pckt/Offprint).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadedBlobInfo {
    pub blob: BlobRef,
    pub width: u32,
    pub height: u32,
}

/// Deduplicated map from canonical local image path to its uploaded PDS blob metadata.
pub type UploadedBlobMap = BTreeMap<PathBuf, UploadedBlobInfo>;

/// Cached metadata and inferred format for one `site.standard.publication` on the user's PDS.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScannedPublication {
    pub at_uri: String,
    pub rkey: String,
    pub name: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub detected_format: PublicationFormat,
    /// `true` when neither sibling posts nor URL host matched, so fallback `Markpub` was chosen.
    #[serde(default)]
    pub format_inferred_by_fallback: bool,
    pub path_pattern: PathPattern,
    /// Cached normalized PNG icon bytes (max 64x64), base64-encoded in JSON.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "opt_bytes_b64"
    )]
    pub icon_bytes: Option<Vec<u8>>,
    /// Optional explicit user format override chosen inside the Publish dialog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format_override: Option<PublicationFormat>,
}

impl ScannedPublication {
    /// Effective format used when publishing to this publication.
    #[must_use]
    pub fn effective_format(&self) -> PublicationFormat {
        self.format_override.unwrap_or(self.detected_format)
    }
}

mod opt_bytes_b64 {
    use super::B64_STD;
    use base64::Engine;
    use serde::{Deserialize, Deserializer, Serializer, de};

    pub(super) fn serialize<S>(
        value: &Option<Vec<u8>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match value {
            Some(bytes) => serializer.serialize_some(&B64_STD.encode(bytes)),
            None => serializer.serialize_none(),
        }
    }

    pub(super) fn deserialize<'de, D>(deserializer: D) -> Result<Option<Vec<u8>>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let encoded: Option<String> = Option::deserialize(deserializer)?;
        match encoded {
            None => Ok(None),
            Some(raw) => B64_STD
                .decode(raw.trim())
                .map(Some)
                .map_err(|err| de::Error::custom(format!("invalid base64 icon bytes: {err}"))),
        }
    }
}

/// Persistent ATProto OAuth 2.1 credentials (DPoP-bound tokens + persisted ES256 PKCS#8 key).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthSessionCredentials {
    pub client_id: String,
    pub issuer: String,
    pub token_endpoint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revocation_endpoint: Option<String>,
    pub access_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    pub dpop_pkcs8_b64: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_dpop_nonce: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pds_dpop_nonce: Option<String>,
}

impl fmt::Debug for OAuthSessionCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuthSessionCredentials")
            .field("client_id", &self.client_id)
            .field("issuer", &self.issuer)
            .field("token_endpoint", &self.token_endpoint)
            .field("revocation_endpoint", &self.revocation_endpoint)
            .field("access_token", &"[REDACTED]")
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("dpop_pkcs8_b64", &"[REDACTED]")
            .field("auth_dpop_nonce", &self.auth_dpop_nonce)
            .field("pds_dpop_nonce", &self.pds_dpop_nonce)
            .finish()
    }
}

/// Persistent legacy ATProto `com.atproto.server.createSession` credentials.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegacySessionCredentials {
    pub access_jwt: String,
    pub refresh_jwt: String,
}

impl fmt::Debug for LegacySessionCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LegacySessionCredentials")
            .field("access_jwt", &"[REDACTED]")
            .field("refresh_jwt", &"[REDACTED]")
            .finish()
    }
}

/// Active ATProto credential mode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum AtprotoCredentials {
    OAuth(OAuthSessionCredentials),
    Legacy(LegacySessionCredentials),
}

/// Persisted ATProto account session and cached scanned publications (`0600` JSON file).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AtprotoAccountSession {
    pub did: String,
    pub handle: String,
    pub pds_url: String,
    pub credentials: AtprotoCredentials,
    #[serde(default)]
    pub publications: Vec<ScannedPublication>,
}

impl fmt::Debug for AtprotoAccountSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AtprotoAccountSession")
            .field("did", &self.did)
            .field("handle", &self.handle)
            .field("pds_url", &self.pds_url)
            .field("credentials", &self.credentials)
            .field("publications_count", &self.publications.len())
            .finish()
    }
}

impl AtprotoAccountSession {
    /// Default persistent credential + publication cache path inside the user's local data dir.
    #[must_use]
    pub fn default_path() -> Option<PathBuf> {
        dirs::data_local_dir().map(|d| d.join("folio").join("atproto_account.json"))
    }

    pub fn load(path: &Path) -> Result<Option<Self>, IntegrationError> {
        crate::oauth::load_secret_json(path)
    }

    pub fn save(&self, path: &Path) -> Result<(), IntegrationError> {
        crate::oauth::save_secret_json(path, self)
    }

    pub fn delete(path: &Path) -> Result<(), IntegrationError> {
        crate::oauth::delete_secret_json(path)
    }
}

/// Outcome of a legacy `createSession` sign-in attempt (supports Bluesky email 2FA challenge).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AtprotoAuthOutcome {
    Authenticated(Box<AtprotoAccountSession>),
    NeedsEmail2Fa {
        handle: String,
        pds_url: String,
        message: String,
    },
}

/// Inline rich-text feature carried by a UTF-8 byte-indexed [`CommonFacet`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FacetKind {
    Bold,
    Italic,
    Underline,
    Code,
    Strikethrough,
    Link(String),
}

/// UTF-8 byte-indexed inline formatting span over a block's `plaintext`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommonFacet {
    pub byte_start: usize,
    pub byte_end: usize,
    pub kind: FacetKind,
}

/// Plain text paired with verified UTF-8 byte-indexed inline facets.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FacetedText {
    pub plaintext: String,
    pub facets: Vec<CommonFacet>,
}

/// One list item in the shared document IR.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommonListItem {
    pub text: FacetedText,
    pub checked: Option<bool>,
}

/// Resolved source of an image block before PDS upload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageSource {
    LocalFile(PathBuf),
    RemoteUrl(String),
}

/// Canonical block representation produced once by `common_doc` and consumed by all format drivers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommonBlock {
    Paragraph(FacetedText),
    Heading { level: u8, text: FacetedText },
    Blockquote { paragraphs: Vec<FacetedText> },
    BulletList { items: Vec<CommonListItem> },
    OrderedList { start: u32, items: Vec<CommonListItem> },
    TaskList { items: Vec<CommonListItem> },
    CodeBlock { language: Option<String>, code: String },
    MathBlock { tex: String },
    HorizontalRule,
    Image { source: ImageSource, alt: String },
}

/// Complete shared IR extracted once from `folio_core::DocumentSnapshot` for publishing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommonPublishDoc {
    pub title: String,
    pub description: Option<String>,
    pub tags: Vec<String>,
    pub slug: String,
    /// Canonical Markdown representation (used directly by GreenGale and Markpub).
    pub markdown: String,
    /// Stripped plain text with zero Markdown formatting (used for `site.standard.document.textContent`).
    pub text_content: String,
    pub blocks: Vec<CommonBlock>,
    /// Deduplicated local image file paths referenced by `CommonBlock::Image`.
    pub local_images: Vec<PathBuf>,
    /// Optional document directory used to resolve relative local image paths in Markdown.
    pub doc_dir: Option<PathBuf>,
}

/// One record returned by `com.atproto.repo.listRecords`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListedRecord {
    pub uri: String,
    pub cid: String,
    pub value: Value,
}

/// One page returned by `com.atproto.repo.listRecords`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordListPage {
    pub records: Vec<ListedRecord>,
    pub cursor: Option<String>,
}

/// Receipt returned by `createRecord` or `putRecord`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordWriteReceipt {
    pub uri: String,
    pub cid: String,
}

/// Request payload passed to `publish_to_publications`.
#[derive(Debug, Clone)]
pub struct PublishRequest {
    pub doc: CommonPublishDoc,
    pub publications: Vec<ScannedPublication>,
    pub existing_links: BTreeMap<String, PublishedPostLink>,
    pub now_iso8601: String,
}

/// Per-publication publish outcome so partial multi-publication publishes keep every success.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicationPublishResult {
    pub publication_uri: String,
    pub publication_name: String,
    pub outcome: Result<PublishedPostLink, String>,
}

/// Minimal async RPC trait abstracting PDS reads/writes so scanner and publisher tests run
/// deterministically without network I/O.
pub trait AtprotoRpc {
    fn did(&self) -> &str;

    fn pds_url(&self) -> &str;

    fn list_records(
        &mut self,
        collection: &str,
        limit: u32,
        cursor: Option<&str>,
    ) -> impl Future<Output = Result<RecordListPage, IntegrationError>>;

    fn get_blob(
        &mut self,
        cid: &str,
    ) -> impl Future<Output = Result<Vec<u8>, IntegrationError>>;

    fn upload_blob(
        &mut self,
        bytes: Vec<u8>,
        mime_type: &str,
    ) -> impl Future<Output = Result<BlobRef, IntegrationError>>;

    fn create_record(
        &mut self,
        collection: &str,
        rkey: Option<&str>,
        record: Value,
    ) -> impl Future<Output = Result<RecordWriteReceipt, IntegrationError>>;

    fn put_record(
        &mut self,
        collection: &str,
        rkey: &str,
        record: Value,
    ) -> impl Future<Output = Result<RecordWriteReceipt, IntegrationError>>;
}
