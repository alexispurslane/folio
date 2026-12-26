//! External account integrations for Folio built on one shared internal OAuth 2.0/2.1 core:
//!
//! - `oauth`: PKCE S256, P-256 JWK / ES256 DPoP JWT signing, loopback callback listener,
//!   and `0600` atomic credential storage (zero external OAuth crates).
//! - `firefox_sync`: self-contained Mozilla Accounts + Firefox Sync 1.5 cloud client.
//! - `atproto`: self-contained ATProto OAuth 2.1 / legacy `createSession` client, PDS
//!   publication scanner & heuristic format detector, shared UTF-8 byte-facet & blob encoder,
//!   thin format drivers (`leaflet`, `offprint`, `pckt`, `greengale`, `markpub`), and publisher.

pub mod atproto;
pub mod error;
pub mod firefox_sync;
pub mod http_guard;
pub mod oauth;
pub mod publish;
pub mod release_sig;
pub mod substack;
pub mod updater;

pub use error::IntegrationError;
pub use http_guard::{EndpointPolicy, build_no_redirect_http_client};
pub use oauth::{
    ParsedAtprotoOAuthCallback, oauth_callback_matches_redirect_uri,
    parse_atproto_oauth_callback_url,
};

macro_rules! impl_secret_json_file {
    ($ty:ty, $filename:literal) => {
        impl $ty {
            /// Default persistent `0600` JSON path inside the user's local data directory.
            #[must_use]
            pub fn default_path() -> Option<std::path::PathBuf> {
                $crate::oauth::folio_data_file($filename)
            }

            pub fn load(path: &std::path::Path) -> Result<Option<Self>, $crate::IntegrationError> {
                $crate::oauth::load_secret_json(path)
            }

            pub fn save(&self, path: &std::path::Path) -> Result<(), $crate::IntegrationError> {
                $crate::oauth::save_secret_json(path, self)
            }

            pub fn delete(path: &std::path::Path) -> Result<(), $crate::IntegrationError> {
                $crate::oauth::delete_secret_json(path)
            }
        }
    };
}
pub(crate) use impl_secret_json_file;

pub(crate) mod opt_bytes_b64 {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD as B64_STD;
    use serde::{Deserialize, Deserializer, Serializer, de};

    pub(crate) fn serialize<S>(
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

    pub(crate) fn deserialize<'de, D>(deserializer: D) -> Result<Option<Vec<u8>>, D::Error>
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
