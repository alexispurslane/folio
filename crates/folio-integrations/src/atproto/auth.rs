//! ATProto identity resolution, OAuth 2.1 (PAR + ES256 DPoP + loopback), and legacy
//! `com.atproto.server.createSession` (with `AuthFactorTokenRequired` email 2FA).

use crate::IntegrationError;
use crate::atproto::types::{
    AtprotoAccountSession, AtprotoAuthOutcome, AtprotoCredentials, LegacySessionCredentials,
    OAuthSessionCredentials,
};
use crate::oauth::{DpopKeyPair, LoopbackCallbackListener, PkceChallenge};
use reqwest::StatusCode;
use reqwest::header::{CONTENT_TYPE, HeaderMap};
use serde::Deserialize;
use serde_json::Value;
use std::time::Duration;
use url::Url;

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
    client: &reqwest::Client,
    handle_or_did: &str,
    cfg: &AtprotoClientConfig,
) -> Result<(String, String, String), IntegrationError> {
    let trimmed = handle_or_did.trim().trim_start_matches('@').trim();
    if trimmed.is_empty() {
        return Err(IntegrationError::Auth(
            "enter an ATProto handle or DID".into(),
        ));
    }

    if trimmed.starts_with("did:") {
        let did = trimmed.to_owned();
        let doc = fetch_did_document(client, &did, cfg).await?;
        let pds_url = extract_pds_endpoint(&doc)?;
        let handle = extract_handle_from_did_doc(&doc).unwrap_or_else(|| did.clone());
        return Ok((did, handle, pds_url));
    }

    let handle = trimmed.to_ascii_lowercase();
    if !handle.contains('.') || handle.contains('/') || handle.chars().any(char::is_whitespace) {
        return Err(IntegrationError::Auth(format!(
            "invalid ATProto handle `{handle}`"
        )));
    }

    let did = resolve_handle_to_did(client, &handle, cfg).await?;
    let doc = fetch_did_document(client, &did, cfg).await?;
    let pds_url = extract_pds_endpoint(&doc)?;
    Ok((did, handle, pds_url))
}

async fn resolve_handle_to_did(
    client: &reqwest::Client,
    handle: &str,
    cfg: &AtprotoClientConfig,
) -> Result<String, IntegrationError> {
    let api_base = cfg.public_api_url.trim_end_matches('/');
    let mut resolve_url =
        Url::parse(&format!("{api_base}/xrpc/com.atproto.identity.resolveHandle")).map_err(
            |e| IntegrationError::Protocol(format!("invalid public API URL: {e}")),
        )?;
    resolve_url.query_pairs_mut().append_pair("handle", handle);

    if let Ok(resp) = client.get(resolve_url).send().await
        && resp.status().is_success()
        && let Ok(text) = resp.text().await
        && let Ok(val) = serde_json::from_str::<Value>(&text)
        && let Some(did) = val.get("did").and_then(Value::as_str)
        && did.starts_with("did:")
    {
        return Ok(did.to_owned());
    }

    let well_known_url = format!("https://{handle}/.well-known/atproto-did");
    if let Ok(resp) = client.get(&well_known_url).send().await
        && resp.status().is_success()
        && let Ok(text) = resp.text().await
    {
        let candidate = text.trim();
        if candidate.starts_with("did:") {
            return Ok(candidate.to_owned());
        }
    }

    Err(IntegrationError::Auth(format!(
        "could not resolve ATProto handle `{handle}` to a DID"
    )))
}

async fn fetch_did_document(
    client: &reqwest::Client,
    did: &str,
    cfg: &AtprotoClientConfig,
) -> Result<Value, IntegrationError> {
    let doc_url = if did.starts_with("did:plc:") {
        format!("{}/{did}", cfg.plc_directory_url.trim_end_matches('/'))
    } else if let Some(host_part) = did.strip_prefix("did:web:") {
        let decoded_host = host_part.replace("%3A", ":").replace("%3a", ":");
        if decoded_host.is_empty()
            || decoded_host.contains('/')
            || decoded_host.chars().any(char::is_whitespace)
        {
            return Err(IntegrationError::Protocol(format!(
                "invalid did:web identifier `{did}`"
            )));
        }
        format!("https://{decoded_host}/.well-known/did.json")
    } else {
        return Err(IntegrationError::Protocol(format!(
            "unsupported ATProto DID method `{did}`"
        )));
    };

    let resp = client
        .get(&doc_url)
        .send()
        .await
        .map_err(|e| IntegrationError::Http(format!("fetching DID document failed: {e}")))?;
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| IntegrationError::Http(format!("reading DID document failed: {e}")))?;
    if !status.is_success() {
        return Err(IntegrationError::Protocol(format!(
            "DID document lookup for `{did}` returned {status}"
        )));
    }
    serde_json::from_str(&text)
        .map_err(|e| IntegrationError::Protocol(format!("invalid DID document JSON: {e}")))
}

fn extract_pds_endpoint(doc: &Value) -> Result<String, IntegrationError> {
    let services = doc
        .get("service")
        .and_then(Value::as_array)
        .ok_or_else(|| IntegrationError::Protocol("DID document missing `service` array".into()))?;
    for svc in services {
        let id = svc.get("id").and_then(Value::as_str).unwrap_or("");
        let kind = svc.get("type").and_then(Value::as_str).unwrap_or("");
        let matches_pds =
            id == "#atproto_pds" || id.ends_with("#atproto_pds") || kind == "AtprotoPersonalDataServer";
        if !matches_pds {
            continue;
        }
        let Some(endpoint) = svc.get("serviceEndpoint").and_then(Value::as_str) else {
            continue;
        };
        let cleaned = endpoint.trim().trim_end_matches('/');
        let parsed = Url::parse(cleaned).map_err(|e| {
            IntegrationError::Protocol(format!("invalid PDS serviceEndpoint URL: {e}"))
        })?;
        if matches!(parsed.scheme(), "http" | "https") && parsed.host_str().is_some() {
            return Ok(cleaned.to_owned());
        }
    }
    Err(IntegrationError::Protocol(
        "DID document does not advertise an `#atproto_pds` service endpoint".into(),
    ))
}

fn extract_handle_from_did_doc(doc: &Value) -> Option<String> {
    let aliases = doc.get("alsoKnownAs")?.as_array()?;
    for entry in aliases {
        if let Some(raw) = entry.as_str()
            && let Some(handle) = raw.strip_prefix("at://")
            && !handle.trim().is_empty()
        {
            return Some(handle.trim().to_ascii_lowercase());
        }
    }
    None
}

/// Discovers the Authorization Server endpoints for a PDS via RFC 9728 / RFC 8414.
pub async fn discover_atproto_oauth_servers(
    client: &reqwest::Client,
    pds_url: &str,
) -> Result<DiscoveredOAuthServer, IntegrationError> {
    #[derive(Deserialize)]
    struct ProtectedResourceMeta {
        #[serde(default)]
        authorization_servers: Vec<String>,
    }
    #[derive(Deserialize)]
    struct AuthServerMeta {
        issuer: String,
        authorization_endpoint: String,
        token_endpoint: String,
        pushed_authorization_request_endpoint: String,
        #[serde(default)]
        revocation_endpoint: Option<String>,
    }

    let pds = pds_url.trim().trim_end_matches('/');
    let pr_url = format!("{pds}/.well-known/oauth-protected-resource");
    let pr_meta: ProtectedResourceMeta = fetch_json_get(client, &pr_url, "PDS OAuth resource").await?;
    let expected_issuer = pr_meta
        .authorization_servers
        .into_iter()
        .map(|s| s.trim().trim_end_matches('/').to_owned())
        .find(|s| !s.is_empty())
        .ok_or_else(|| {
            IntegrationError::Protocol(
                "PDS `.well-known/oauth-protected-resource` listed no authorization_servers".into(),
            )
        })?;

    let as_url = format!("{expected_issuer}/.well-known/oauth-authorization-server");
    let meta: AuthServerMeta = fetch_json_get(client, &as_url, "OAuth authorization server").await?;
    if meta.issuer.trim_end_matches('/') != expected_issuer.trim_end_matches('/') {
        return Err(IntegrationError::Protocol(format!(
            "OAuth authorization server issuer mismatch: expected `{expected_issuer}`, got `{}`",
            meta.issuer
        )));
    }

    Ok(DiscoveredOAuthServer {
        issuer: meta.issuer,
        authorization_endpoint: meta.authorization_endpoint,
        token_endpoint: meta.token_endpoint,
        pushed_authorization_request_endpoint: meta.pushed_authorization_request_endpoint,
        revocation_endpoint: meta.revocation_endpoint,
    })
}

async fn fetch_json_get<T: serde::de::DeserializeOwned>(
    client: &reqwest::Client,
    url: &str,
    label: &str,
) -> Result<T, IntegrationError> {
    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| IntegrationError::Http(format!("fetching {label} metadata failed: {e}")))?;
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| IntegrationError::Http(format!("reading {label} metadata failed: {e}")))?;
    if !status.is_success() {
        return Err(IntegrationError::Protocol(format!(
            "{label} metadata endpoint returned {status}: {text}"
        )));
    }
    serde_json::from_str(&text)
        .map_err(|e| IntegrationError::Protocol(format!("invalid {label} metadata JSON: {e}")))
}

pub(crate) fn extract_dpop_nonce_header(headers: &HeaderMap) -> Option<String> {
    headers
        .get("dpop-nonce")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

pub(crate) fn is_use_dpop_nonce_error(status: StatusCode, headers: &HeaderMap, body: &[u8]) -> bool {
    if status != StatusCode::BAD_REQUEST && status != StatusCode::UNAUTHORIZED {
        return false;
    }
    if let Ok(v) = serde_json::from_slice::<Value>(body)
        && v.get("error").and_then(Value::as_str) == Some("use_dpop_nonce")
    {
        return true;
    }
    headers
        .get("www-authenticate")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|s| s.to_ascii_lowercase().contains("use_dpop_nonce"))
}

/// Posts a URL-encoded form to an ATProto Authorization Server endpoint with an ES256 `DPoP`
/// proof, retrying once automatically when the server challenges with `use_dpop_nonce`.
pub(crate) async fn post_form_with_dpop(
    client: &reqwest::Client,
    endpoint: &str,
    form: &[(&str, &str)],
    dpop_key: &DpopKeyPair,
    dpop_nonce: &mut Option<String>,
) -> Result<(StatusCode, String), IntegrationError> {
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    for &(k, v) in form {
        serializer.append_pair(k, v);
    }
    let body = serializer.finish();

    for attempt in 0..2 {
        let proof = dpop_key.sign_proof("POST", endpoint, dpop_nonce.as_deref(), None)?;
        let resp = client
            .post(endpoint)
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header("DPoP", proof)
            .body(body.clone())
            .send()
            .await
            .map_err(|e| IntegrationError::Http(format!("OAuth POST `{endpoint}` failed: {e}")))?;

        let status = resp.status();
        let headers = resp.headers().clone();
        let new_nonce = extract_dpop_nonce_header(&headers);
        if let Some(ref n) = new_nonce {
            *dpop_nonce = Some(n.clone());
        }
        let text = resp
            .text()
            .await
            .map_err(|e| IntegrationError::Http(format!("reading OAuth response failed: {e}")))?;

        if attempt == 0
            && new_nonce.is_some()
            && is_use_dpop_nonce_error(status, &headers, text.as_bytes())
        {
            continue;
        }
        return Ok((status, text));
    }

    Err(IntegrationError::Protocol(
        "exhausted DPoP nonce retry budget".into(),
    ))
}

fn build_effective_client_id(cfg: &AtprotoClientConfig, redirect_uri: &str) -> String {
    if cfg.client_id.trim() == "http://localhost" {
        let qs = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("redirect_uri", redirect_uri)
            .append_pair("scope", &cfg.scope)
            .finish();
        return format!("http://localhost?{qs}");
    }
    cfg.client_id.trim().to_owned()
}

/// Starts ATProto OAuth 2.1: resolves identity, discovers AS, binds `127.0.0.1:0`, sends PAR
/// with ES256 DPoP (+ `use_dpop_nonce` retry), and returns `PendingAtprotoOAuth` with browser URL.
pub async fn start_atproto_oauth(
    client: &reqwest::Client,
    handle_or_did: &str,
    cfg: &AtprotoClientConfig,
) -> Result<PendingAtprotoOAuth, IntegrationError> {
    let (did, handle, pds_url) =
        Box::pin(resolve_handle_and_pds(client, handle_or_did, cfg)).await?;
    let server = Box::pin(discover_atproto_oauth_servers(client, &pds_url)).await?;
    let listener = LoopbackCallbackListener::bind("/callback")?;
    let redirect_uri = listener.redirect_uri().to_owned();
    let client_id = build_effective_client_id(cfg, &redirect_uri);
    let pkce = PkceChallenge::generate()?;
    let dpop_key = DpopKeyPair::generate()?;
    let mut auth_dpop_nonce: Option<String> = None;

    let form = [
        ("client_id", client_id.as_str()),
        ("redirect_uri", redirect_uri.as_str()),
        ("response_type", "code"),
        ("scope", cfg.scope.as_str()),
        ("state", pkce.state.as_str()),
        ("code_challenge", pkce.code_challenge.as_str()),
        ("code_challenge_method", "S256"),
        ("login_hint", handle.as_str()),
    ];
    let (status, text) = Box::pin(post_form_with_dpop(
        client,
        &server.pushed_authorization_request_endpoint,
        &form,
        &dpop_key,
        &mut auth_dpop_nonce,
    ))
    .await?;

    if !status.is_success() {
        return Err(IntegrationError::Auth(format!(
            "ATProto PAR request failed ({status}): {text}"
        )));
    }

    #[derive(Deserialize)]
    struct ParResponse {
        request_uri: String,
    }
    let par: ParResponse = serde_json::from_str(&text)
        .map_err(|e| IntegrationError::Protocol(format!("invalid PAR response JSON: {e}")))?;

    let mut auth_url = Url::parse(&server.authorization_endpoint)
        .map_err(|e| IntegrationError::Protocol(format!("invalid authorization_endpoint: {e}")))?;
    auth_url
        .query_pairs_mut()
        .append_pair("client_id", &client_id)
        .append_pair("request_uri", &par.request_uri);

    Ok(PendingAtprotoOAuth {
        handle,
        did,
        pds_url,
        client_id,
        redirect_uri,
        authorize_url: auth_url.into(),
        server,
        pkce,
        dpop_key,
        auth_dpop_nonce,
        listener,
    })
}

/// Awaits the loopback callback, verifies `state`/`iss`/`sub`, exchanges the code with PKCE +
/// ES256 DPoP (+ nonce retry), and returns a persistent [`AtprotoAccountSession`].
pub async fn complete_atproto_oauth(
    client: &reqwest::Client,
    pending: PendingAtprotoOAuth,
    timeout: Duration,
) -> Result<AtprotoAccountSession, IntegrationError> {
    let PendingAtprotoOAuth {
        handle,
        did,
        pds_url,
        client_id,
        redirect_uri,
        authorize_url: _,
        server,
        pkce,
        dpop_key,
        mut auth_dpop_nonce,
        listener,
    } = pending;

    let callback = tokio::task::spawn_blocking(move || listener.wait_for_callback(timeout))
        .await
        .map_err(|e| IntegrationError::Protocol(format!("loopback listener task failed: {e}")))??;

    if callback.state.as_deref() != Some(pkce.state.as_str()) {
        return Err(IntegrationError::Auth(
            "OAuth callback `state` did not match; start sign-in again".into(),
        ));
    }
    let returned_iss = callback.iss.as_deref().map(|s| s.trim_end_matches('/'));
    if returned_iss != Some(server.issuer.trim_end_matches('/')) {
        return Err(IntegrationError::Auth(
            "OAuth callback `iss` did not match the discovered authorization server".into(),
        ));
    }

    let form = [
        ("grant_type", "authorization_code"),
        ("client_id", client_id.as_str()),
        ("redirect_uri", redirect_uri.as_str()),
        ("code", callback.code.as_str()),
        ("code_verifier", pkce.code_verifier.as_str()),
    ];
    let (status, text) = Box::pin(post_form_with_dpop(
        client,
        &server.token_endpoint,
        &form,
        &dpop_key,
        &mut auth_dpop_nonce,
    ))
    .await?;

    if !status.is_success() {
        return Err(IntegrationError::Auth(format!(
            "ATProto OAuth token exchange failed ({status}): {text}"
        )));
    }

    #[derive(Deserialize)]
    struct TokenResponse {
        access_token: String,
        #[serde(default)]
        refresh_token: Option<String>,
        sub: String,
        #[serde(default)]
        token_type: Option<String>,
    }
    let tok: TokenResponse = serde_json::from_str(&text)
        .map_err(|e| IntegrationError::Protocol(format!("invalid OAuth token JSON: {e}")))?;

    if let Some(ref tt) = tok.token_type
        && !tt.eq_ignore_ascii_case("dpop")
    {
        return Err(IntegrationError::Protocol(format!(
            "unexpected ATProto OAuth token_type `{tt}` (expected DPoP)"
        )));
    }
    if tok.sub != did {
        return Err(IntegrationError::Auth(format!(
            "OAuth token subject `{}` did not match expected DID `{did}`",
            tok.sub
        )));
    }

    Ok(AtprotoAccountSession {
        did,
        handle,
        pds_url,
        credentials: AtprotoCredentials::OAuth(OAuthSessionCredentials {
            client_id,
            issuer: server.issuer,
            token_endpoint: server.token_endpoint,
            revocation_endpoint: server.revocation_endpoint,
            access_token: tok.access_token,
            refresh_token: tok.refresh_token,
            dpop_pkcs8_b64: dpop_key.to_pkcs8_b64(),
            auth_dpop_nonce,
            pds_dpop_nonce: None,
        }),
        publications: Vec::new(),
    })
}

/// Authenticates via legacy `com.atproto.server.createSession` (app password or main password
/// with optional `auth_factor_token` email 2FA code).
pub async fn create_legacy_session(
    client: &reqwest::Client,
    handle_or_did: &str,
    password: &str,
    auth_factor_token: Option<&str>,
    cfg: &AtprotoClientConfig,
) -> Result<AtprotoAuthOutcome, IntegrationError> {
    if password.is_empty() {
        return Err(IntegrationError::Auth(
            "enter an app password or account password".into(),
        ));
    }

    let (resolved_did, resolved_handle, pds_url) =
        Box::pin(resolve_handle_and_pds(client, handle_or_did, cfg)).await?;
    let identifier = if handle_or_did.trim().starts_with("did:") {
        resolved_did.as_str()
    } else {
        resolved_handle.as_str()
    };

    let mut payload = serde_json::json!({
        "identifier": identifier,
        "password": password,
    });
    if let Some(code) = auth_factor_token.map(str::trim).filter(|s| !s.is_empty())
        && let Some(obj) = payload.as_object_mut()
    {
        obj.insert("authFactorToken".to_owned(), Value::String(code.to_owned()));
    }

    let endpoint = format!("{pds_url}/xrpc/com.atproto.server.createSession");
    let resp = client
        .post(&endpoint)
        .header(CONTENT_TYPE, "application/json")
        .body(payload.to_string())
        .send()
        .await
        .map_err(|e| IntegrationError::Http(format!("createSession request failed: {e}")))?;

    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| IntegrationError::Http(format!("reading createSession response failed: {e}")))?;

    if !status.is_success() {
        if let Ok(err_json) = serde_json::from_str::<Value>(&text)
            && err_json.get("error").and_then(Value::as_str) == Some("AuthFactorTokenRequired")
        {
            let message = err_json
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("A sign-in verification code was sent to your email address.")
                .to_owned();
            return Ok(AtprotoAuthOutcome::NeedsEmail2Fa {
                handle: resolved_handle,
                pds_url,
                message,
            });
        }
        return Err(IntegrationError::Auth(format!(
            "ATProto createSession rejected credentials ({status}): {text}"
        )));
    }

    #[derive(Deserialize)]
    struct CreateSessionResp {
        did: String,
        handle: String,
        #[serde(rename = "accessJwt")]
        access_jwt: String,
        #[serde(rename = "refreshJwt")]
        refresh_jwt: String,
    }
    let parsed: CreateSessionResp = serde_json::from_str(&text)
        .map_err(|e| IntegrationError::Protocol(format!("invalid createSession JSON: {e}")))?;

    Ok(AtprotoAuthOutcome::Authenticated(Box::new(
        AtprotoAccountSession {
            did: parsed.did,
            handle: parsed.handle,
            pds_url,
            credentials: AtprotoCredentials::Legacy(LegacySessionCredentials {
                access_jwt: parsed.access_jwt,
                refresh_jwt: parsed.refresh_jwt,
            }),
            publications: Vec::new(),
        },
    )))
}
