//! Data types, target identity helpers, URL normalization, and `0600` config persistence for
//! Substack publishing.

use crate::IntegrationError;
use base64::engine::general_purpose::STANDARD as B64_STD;
use folio_core::SubstackDraftLink;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use url::{Host, Url};

/// Disjoint prefix for Substack publication target keys shared with ATProto AT-URIs in
/// `IntegrationSettings::default_publish_publications`.
pub const SUBSTACK_TARGET_PREFIX: &str = "substack:";

/// Conservative maximum character count for native Substack `latex_block` nodes (safely below
/// Substack's ~1,000-character limit). Longer display equations are rasterized to PNG.
pub const SUBSTACK_LATEX_MAX_CHARS: usize = 950;

/// Returns the canonical target ID string for a normalized Substack publication origin URL.
#[must_use]
pub fn substack_target_id(normalized_origin: &str) -> String {
    format!("{SUBSTACK_TARGET_PREFIX}{normalized_origin}")
}

/// Extracts the normalized Substack origin URL from a canonical Substack target ID, if present.
#[must_use]
pub fn parse_substack_target_id(target_id: &str) -> Option<&str> {
    target_id.strip_prefix(SUBSTACK_TARGET_PREFIX)
}

/// Returns `true` when `host` is a Substack publication subdomain (`<slug>.substack.com`).
#[must_use]
pub fn is_substack_subdomain_host(host: &str) -> bool {
    let lower = host.to_ascii_lowercase();
    lower
        .strip_suffix(".substack.com")
        .is_some_and(|slug| !slug.is_empty() && !slug.contains('.'))
}

fn is_valid_substack_slug(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= 63
        && !raw.starts_with('-')
        && !raw.ends_with('-')
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// Normalizes a user-entered Substack publication identifier or URL (`"alexis"`,
/// `"alexis.substack.com"`, `"https://alexis.substack.com/publish/posts"`, or custom domain
/// `"https://newsletter.example.com"`) into a canonical `https://<host>` origin URL.
pub fn normalize_substack_publication_url(raw: &str) -> Result<String, IntegrationError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return Err(IntegrationError::Protocol(
            "Enter a Substack subdomain or https:// publication URL.".into(),
        ));
    }

    let candidate = if trimmed.contains("://") {
        trimmed.to_owned()
    } else if !trimmed.contains('.') && !trimmed.contains(':') && !trimmed.contains('/') {
        if !is_valid_substack_slug(trimmed) {
            return Err(IntegrationError::Protocol(format!(
                "Invalid Substack publication slug: {trimmed}"
            )));
        }
        format!("https://{}.substack.com", trimmed.to_ascii_lowercase())
    } else if trimmed.contains(':') {
        return Err(IntegrationError::Protocol(
            "Substack publication URL must use https://.".into(),
        ));
    } else {
        format!("https://{trimmed}")
    };

    let parsed = Url::parse(&candidate)
        .map_err(|err| IntegrationError::Protocol(format!("Invalid Substack URL: {err}")))?;
    if parsed.scheme() != "https" {
        return Err(IntegrationError::Protocol(
            "Substack publication URL must use https://.".into(),
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(IntegrationError::Protocol(
            "Substack publication URL must not contain embedded credentials.".into(),
        ));
    }
    let Some(Host::Domain(domain)) = parsed.host() else {
        return Err(IntegrationError::Protocol(
            "Substack publication URL must use a domain name.".into(),
        ));
    };
    let host_lower = domain.trim_end_matches('.').to_ascii_lowercase();
    if !host_lower.contains('.')
        || host_lower == "substack.com"
        || host_lower == "www.substack.com"
        || host_lower == "localhost"
    {
        return Err(IntegrationError::Protocol(
            "Enter your publication URL (for example yourname.substack.com), not substack.com."
                .into(),
        ));
    }
    if let Some(port) = parsed.port() {
        Ok(format!("https://{host_lower}:{port}"))
    } else {
        Ok(format!("https://{host_lower}"))
    }
}

fn default_name_for_origin(origin: &str) -> String {
    let host = Url::parse(origin)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .unwrap_or_else(|| origin.to_owned());
    if let Some(slug) = host.strip_suffix(".substack.com") {
        let mut chars = slug.chars();
        if let Some(first) = chars.next() {
            return format!("{}{}", first.to_ascii_uppercase(), chars.as_str());
        }
    }
    host
}

/// Configured Substack publication persisted in `substack_config.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubstackPublication {
    pub id: String,
    pub name: String,
    pub url: String,
    #[serde(default)]
    pub custom_domain: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "opt_bytes_b64"
    )]
    pub icon_bytes: Option<Vec<u8>>,
}

impl SubstackPublication {
    /// Builds a normalized [`SubstackPublication`] from a user-entered URL or Substack slug and
    /// optional display name.
    pub fn from_url(raw_url: &str, name: Option<&str>) -> Result<Self, IntegrationError> {
        let url = normalize_substack_publication_url(raw_url)?;
        let host = Url::parse(&url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_owned))
            .unwrap_or_default();
        let custom_domain = !is_substack_subdomain_host(&host);
        let display_name = name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map_or_else(|| default_name_for_origin(&url), str::to_owned);
        Ok(Self {
            id: substack_target_id(&url),
            name: display_name,
            url,
            custom_domain,
            icon_bytes: None,
        })
    }
}

/// Persisted Substack integration configuration (`0600` JSON file).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SubstackAccountConfig {
    pub publications: Vec<SubstackPublication>,
}

impl SubstackAccountConfig {
    /// Default persistent config path inside the user's local data directory.
    #[must_use]
    pub fn default_path() -> Option<PathBuf> {
        dirs::data_local_dir().map(|d| d.join("folio").join("substack_config.json"))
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

    /// Inserts or updates a publication by normalized origin URL (`url`), preserving stable order.
    pub fn upsert_publication(&mut self, publication: SubstackPublication) {
        if let Some(existing) = self
            .publications
            .iter_mut()
            .find(|p| p.url.eq_ignore_ascii_case(&publication.url))
        {
            existing.id = publication.id;
            existing.name = publication.name;
            existing.url = publication.url;
            existing.custom_domain = publication.custom_domain;
            if publication.icon_bytes.is_some() {
                existing.icon_bytes = publication.icon_bytes;
            }
            return;
        }
        self.publications.push(publication);
    }

    /// Removes the publication matching `target_id` (or normalized origin `url`).
    pub fn remove_publication(&mut self, id_or_url: &str) -> bool {
        let before = self.publications.len();
        self.publications
            .retain(|p| p.id != id_or_url && !p.url.eq_ignore_ascii_case(id_or_url));
        self.publications.len() != before
    }
}

/// Pre-publish summary of Substack fallback conversions required for one essay.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SubstackConversionNotice {
    pub inline_math_unicode_count: usize,
    pub inline_math_code_count: usize,
    pub rasterized_table_count: usize,
    pub rasterized_math_count: usize,
}

impl SubstackConversionNotice {
    /// Returns `true` when zero Substack-specific fallback conversions are required.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.inline_math_unicode_count == 0
            && self.inline_math_code_count == 0
            && self.rasterized_table_count == 0
            && self.rasterized_math_count == 0
    }

    /// Formats a quiet single-line summary for the Publish dialog, or `None` when empty.
    #[must_use]
    pub fn summary_label(self) -> Option<String> {
        if self.is_empty() {
            return None;
        }
        let mut parts = Vec::new();
        if self.rasterized_table_count > 0 {
            let n = self.rasterized_table_count;
            parts.push(format!(
                "{n} {} rendered as PNG",
                if n == 1 { "table" } else { "tables" }
            ));
        }
        if self.rasterized_math_count > 0 {
            let n = self.rasterized_math_count;
            parts.push(format!(
                "{n} long {} rendered as PNG",
                if n == 1 { "equation" } else { "equations" }
            ));
        }
        let inline_total = self.inline_math_unicode_count + self.inline_math_code_count;
        if inline_total > 0 {
            parts.push(format!(
                "{inline_total} inline {} converted",
                if inline_total == 1 {
                    "equation"
                } else {
                    "equations"
                }
            ));
        }
        Some(format!("Substack: {}", parts.join(" · ")))
    }
}

/// Pre-rasterized PNG bytes and dimensions passed into the Substack ProseMirror builder for
/// tables and over-limit display math blocks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RasterizedBlockImage {
    pub png_bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// Local or rasterized image uploaded by the companion extension via `POST /api/v1/image`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubstackImagePayload {
    pub placeholder_id: String,
    pub filename: String,
    pub mime_type: String,
    pub width: u32,
    pub height: u32,
    pub bytes: Vec<u8>,
}

/// Complete Substack draft handoff payload served by the one-shot localhost bridge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubstackDraftPayload {
    pub publication_url: String,
    pub existing_draft_id: Option<String>,
    pub title: String,
    pub subtitle: String,
    pub draft_body_json: String,
    pub images: Vec<SubstackImagePayload>,
}

/// Verified result returned by the companion extension after creating or updating a draft.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubstackBridgeResult {
    pub draft_id: String,
    pub draft_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_url: Option<String>,
}

/// One publication discovered from `GET /api/v1/user/profile/self` inside the browser extension.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredSubstackPublication {
    pub name: String,
    pub url: String,
}

/// Per-publication Substack publish outcome reported back to the Folio UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubstackPublishOutcome {
    pub target_id: String,
    pub publication_url: String,
    pub publication_name: String,
    pub outcome: Result<SubstackDraftLink, String>,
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
