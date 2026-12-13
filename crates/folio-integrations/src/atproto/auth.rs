//! ATProto identity resolution, OAuth 2.1 (PAR + ES256 DPoP + loopback), and legacy
//! `com.atproto.server.createSession` (with `AuthFactorTokenRequired` email 2FA).

use crate::IntegrationError;
use crate::atproto::types::{AtprotoAccountSession, AtprotoAuthOutcome};
use crate::oauth::{DpopKeyPair, LoopbackCallbackListener, PkceChallenge};
use std::time::Duration;

/// Default hosted native ATProto OAuth client metadata URL for Folio.
pub const DEFAULT_ATPROTO_CLIENT_ID: &str = "https://xenolandscapes.com/folio/client-metadata.json";

/// Default granular ATProto OAuth scope for `standard.site` + GreenGale + image blobs.
pub const DEFAULT_ATPROTO_OAUTH_SCOPE: &str =
    "atproto blob:image/* include:site.standard.authFull repo:app.greengale.document";

/// Resolves the active ATProto OAuth `client_id` (`FOLIO_ATPROTO_CLIENT_ID` env var or default).
#[must_use]
pub fn default_atproto_client_id() -> String {
    std::env::var("FOLIO_ATPROTO_CLIENT_ID")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_ATPROTO_CLIENT_ID.to_owned())
}

/// Configurable ATProto OAuth client parameters (allows pointing tests at local mock servers).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AtprotoClientConfig {
    pub client_id: String,
    pub scope: String,
    pub plc_directory_url: String,
    pub public_api_url: String,
}

impl Default for AtprotoClientConfig {
    fn default() -> Self {
        Self {
            client_id: default_atproto_client_id(),
            scope: DEFAULT_ATPROTO_OAUTH_SCOPE.to_owned(),
            plc_directory_url: "https://plc.directory".to_owned(),
            public_api_url: "https://public.api.bsky.app".to_owned(),
        }
    }
}

/// Discovered ATProto Authorization Server metadata from `.well-known` endpoints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredOAuthServer {
    pub issuer: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub pushed_authorization_request_endpoint: String,
    pub revocation_endpoint: Option<String>,
}

/// In-flight browser ATProto OAuth 2.1 session awaiting the loopback callback.
pub struct PendingAtprotoOAuth {
    pub handle: String,
    pub did: String,
    pub pds_url: String,
    pub client_id: String,
    pub redirect_uri: String,
    pub authorize_url: String,
    pub server: DiscoveredOAuthServer,
    pub pkce: PkceChallenge,
    pub dpop_key: DpopKeyPair,
    pub auth_dpop_nonce: Option<String>,
    pub listener: LoopbackCallbackListener,
}

/// Resolves a user handle (or DID) to `(did, normalized_handle, pds_url)`.
pub async fn resolve_handle_and_pds(
    _client: &reqwest::Client,
    _handle_or_did: &str,
    _cfg: &AtprotoClientConfig,
) -> Result<(String, String, String), IntegrationError> {
    todo!("resolve_handle_and_pds")
}

/// Discovers the Authorization Server endpoints for a PDS via RFC 9728 / RFC 8414.
pub async fn discover_atproto_oauth_servers(
    _client: &reqwest::Client,
    _pds_url: &str,
) -> Result<DiscoveredOAuthServer, IntegrationError> {
    todo!("discover_atproto_oauth_servers")
}

/// Starts ATProto OAuth 2.1: resolves identity, discovers AS, binds `127.0.0.1:0`, sends PAR
/// with ES256 DPoP (+ `use_dpop_nonce` retry), and returns `PendingAtprotoOAuth` with browser URL.
pub async fn start_atproto_oauth(
    _client: &reqwest::Client,
    _handle_or_did: &str,
    _cfg: &AtprotoClientConfig,
) -> Result<PendingAtprotoOAuth, IntegrationError> {
    todo!("start_atproto_oauth")
}

/// Awaits the loopback callback, verifies `state`/`iss`/`sub`, exchanges the code with PKCE +
/// ES256 DPoP (+ nonce retry), and returns a persistent [`AtprotoAccountSession`].
pub async fn complete_atproto_oauth(
    _client: &reqwest::Client,
    _pending: PendingAtprotoOAuth,
    _timeout: Duration,
) -> Result<AtprotoAccountSession, IntegrationError> {
    todo!("complete_atproto_oauth")
}

/// Authenticates via legacy `com.atproto.server.createSession` (app password or main password
/// with optional `auth_factor_token` email 2FA code).
pub async fn create_legacy_session(
    _client: &reqwest::Client,
    _handle_or_did: &str,
    _password: &str,
    _auth_factor_token: Option<&str>,
    _cfg: &AtprotoClientConfig,
) -> Result<AtprotoAuthOutcome, IntegrationError> {
    todo!("create_legacy_session")
}
