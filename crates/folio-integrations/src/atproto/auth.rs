//! ATProto identity resolution, OAuth 2.1 (PAR + ES256 DPoP + loopback), and legacy
//! `com.atproto.server.createSession` (with `AuthFactorTokenRequired` email 2FA).

use crate::IntegrationError;
#[cfg(not(target_arch = "wasm32"))]
use crate::atproto::types::OAuthSessionCredentials;
use crate::atproto::types::{
    AtprotoAccountSession, AtprotoAuthOutcome, AtprotoCredentials, LegacySessionCredentials,
};
use crate::error::{format_http_error, format_redacted_json_error};
#[cfg(not(target_arch = "wasm32"))]
use crate::http_guard::ct_eq_str;
use crate::http_guard::{
    EndpointPolicy, MAX_METADATA_AND_TOKEN_BYTES, is_blocked_local_hostname, read_bounded_text,
    validate_endpoint_url,
};
use crate::oauth::{DpopKeyPair, LoopbackCallbackListener, PkceChallenge, zeroize_string};
#[cfg(not(target_arch = "wasm32"))]
use crate::oauth::{
    OAuthCallbackParams, parse_atproto_oauth_callback_url, validate_oauth_redirect_uri,
};
use reqwest::StatusCode;
use reqwest::header::{CONTENT_TYPE, HeaderMap};
use serde::Deserialize;
use serde_json::Value;
use std::net::IpAddr;
use std::time::Duration;
use url::Url;

/// Default hosted native ATProto OAuth client metadata URL for Folio.
pub const DEFAULT_ATPROTO_CLIENT_ID: &str =
    "https://alexispurslane.github.io/folio/client-metadata.json";

/// Default native mobile ATProto OAuth custom-scheme redirect URI.
///
/// Uses reverse-DNS of the `client_id` host (`alexispurslane.github.io`) with a single slash
/// (`:/path`) per ATProto OAuth Specification (§Native Clients) and RFC 8252 §7.1.
pub const DEFAULT_ATPROTO_MOBILE_REDIRECT_URI: &str = "io.github.alexispurslane:/oauth/callback";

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
    pub endpoint_policy: crate::EndpointPolicy,
}

impl Default for AtprotoClientConfig {
    fn default() -> Self {
        Self {
            client_id: default_atproto_client_id(),
            scope: DEFAULT_ATPROTO_OAUTH_SCOPE.to_owned(),
            plc_directory_url: "https://plc.directory".to_owned(),
            public_api_url: "https://public.api.bsky.app".to_owned(),
            endpoint_policy: crate::EndpointPolicy::PublicHttps,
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
    #[cfg(not(target_arch = "wasm32"))]
    config: AtprotoClientConfig,
}

/// In-flight native mobile ATProto OAuth 2.1 session awaiting a deep-link callback URL.
#[derive(Debug)]
pub struct PendingAtprotoDeepLinkOAuth {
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
    #[cfg(not(target_arch = "wasm32"))]
    config: AtprotoClientConfig,
}

/// Resolves a user handle (or DID) to `(did, normalized_handle, pds_url)`.
pub async fn resolve_handle_and_pds(
    client: &reqwest::Client,
    handle_or_did: &str,
    cfg: &AtprotoClientConfig,
) -> Result<(String, String, String), IntegrationError> {
    let raw = handle_or_did.trim();
    let trimmed = raw.strip_prefix('@').unwrap_or(raw).trim();
    if trimmed.is_empty() {
        return Err(IntegrationError::Auth(
            "enter an ATProto handle or DID".into(),
        ));
    }

    if trimmed.starts_with("did:") {
        validate_atproto_did(trimmed, cfg.endpoint_policy)?;
        let did = trimmed.to_owned();
        let doc = fetch_did_document(client, &did, cfg).await?;
        let pds_url = extract_pds_endpoint(&doc, cfg.endpoint_policy)?;
        let handle = verify_did_doc_handle(client, &doc, &did, cfg)
            .await
            .unwrap_or_else(|| did.clone());
        return Ok((did, handle, pds_url));
    }

    let handle = trimmed.to_ascii_lowercase();
    validate_atproto_handle(&handle)?;

    let did = resolve_handle_to_did(client, &handle, cfg).await?;
    validate_atproto_did(&did, cfg.endpoint_policy)?;
    let doc = fetch_did_document(client, &did, cfg).await?;
    if !did_doc_claims_handle(&doc, &handle) {
        return Err(IntegrationError::Auth(format!(
            "DID document for `{did}` does not bidirectionally claim handle `{handle}`"
        )));
    }
    let pds_url = extract_pds_endpoint(&doc, cfg.endpoint_policy)?;
    Ok((did, handle, pds_url))
}

async fn verify_did_doc_handle(
    client: &reqwest::Client,
    doc: &Value,
    expected_did: &str,
    cfg: &AtprotoClientConfig,
) -> Option<String> {
    let cand = extract_handle_from_did_doc(doc)?;
    validate_atproto_handle(&cand).ok()?;
    let forward = resolve_handle_to_did(client, &cand, cfg).await.ok()?;
    (forward == expected_did).then_some(cand)
}

fn validate_atproto_handle(handle: &str) -> Result<(), IntegrationError> {
    if is_valid_domain_labels(handle, true) {
        Ok(())
    } else {
        Err(IntegrationError::Auth(format!(
            "invalid ATProto handle `{handle}`"
        )))
    }
}

fn is_valid_domain_labels(host: &str, require_alpha_tld: bool) -> bool {
    if host.is_empty() || host.len() > 253 || !host.is_ascii() {
        return false;
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    for &label in &labels {
        if label.is_empty() || label.len() > 63 {
            return false;
        }
        let bytes = label.as_bytes();
        if bytes[0] == b'-' || bytes[bytes.len() - 1] == b'-' {
            return false;
        }
        if !bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'-')
        {
            return false;
        }
    }
    if require_alpha_tld {
        let tld = labels[labels.len() - 1];
        if !tld.as_bytes()[0].is_ascii_alphabetic() {
            return false;
        }
    }
    true
}

fn validate_atproto_did(did: &str, policy: EndpointPolicy) -> Result<(), IntegrationError> {
    if let Some(suffix) = did.strip_prefix("did:plc:") {
        let valid = !suffix.is_empty()
            && suffix
                .bytes()
                .all(|b| matches!(b, b'a'..=b'z' | b'2'..=b'7'));
        if valid {
            return Ok(());
        }
        return Err(IntegrationError::Protocol(format!(
            "invalid did:plc identifier `{did}`"
        )));
    }
    if let Some(host_part) = did.strip_prefix("did:web:") {
        let _ = parse_did_web_host(did, host_part, policy)?;
        return Ok(());
    }
    Err(IntegrationError::Protocol(format!(
        "unsupported ATProto DID method `{did}`"
    )))
}

fn parse_did_web_host(
    did: &str,
    host_part: &str,
    policy: EndpointPolicy,
) -> Result<String, IntegrationError> {
    let forbidden = |ch: char| {
        matches!(ch, '@' | '?' | '#' | '/' | '\\' | ':') || ch.is_whitespace() || ch.is_control()
    };
    if host_part.is_empty() || host_part.chars().any(forbidden) {
        return Err(IntegrationError::Protocol(format!(
            "invalid did:web identifier `{did}`"
        )));
    }
    let (raw_host, opt_port) = split_did_web_port(host_part);
    if raw_host.contains('%') {
        return Err(IntegrationError::Protocol(format!(
            "invalid did:web host encoding in `{did}`"
        )));
    }
    if opt_port.is_some() && !matches!(policy, EndpointPolicy::LoopbackHttpForTests) {
        return Err(IntegrationError::Protocol(format!(
            "custom ports are forbidden in did:web identifier `{did}`"
        )));
    }
    if raw_host.parse::<IpAddr>().is_ok() {
        return Err(IntegrationError::Protocol(format!(
            "IP literals are forbidden in did:web identifier `{did}`"
        )));
    }
    let lower_host = raw_host.to_ascii_lowercase();
    let allow_test_localhost = matches!(policy, EndpointPolicy::LoopbackHttpForTests)
        && opt_port.is_some()
        && lower_host == "localhost";
    let host_ok = allow_test_localhost
        || (!is_blocked_local_hostname(&lower_host) && is_valid_domain_labels(raw_host, true));
    if !host_ok {
        return Err(IntegrationError::Protocol(format!(
            "invalid did:web hostname `{did}`"
        )));
    }
    if let Some(port_str) = opt_port {
        let port_ok = !port_str.is_empty()
            && port_str.len() <= 5
            && port_str.bytes().all(|b| b.is_ascii_digit())
            && port_str.parse::<u16>().is_ok_and(|p| p > 0);
        if !port_ok {
            return Err(IntegrationError::Protocol(format!(
                "invalid did:web port in `{did}`"
            )));
        }
        Ok(format!("{raw_host}:{port_str}"))
    } else {
        Ok(raw_host.to_owned())
    }
}

fn split_did_web_port(host_part: &str) -> (&str, Option<&str>) {
    if let Some((host, port)) = host_part.split_once("%3A") {
        (host, Some(port))
    } else if let Some((host, port)) = host_part.split_once("%3a") {
        (host, Some(port))
    } else {
        (host_part, None)
    }
}

fn validate_atproto_url(
    raw: &str,
    label: &str,
    policy: EndpointPolicy,
    origin_only: bool,
) -> Result<String, IntegrationError> {
    let _ = validate_endpoint_url(raw, label, policy, origin_only)?;
    Ok(raw.trim().to_owned())
}

async fn resolve_handle_to_did(
    client: &reqwest::Client,
    handle: &str,
    cfg: &AtprotoClientConfig,
) -> Result<String, IntegrationError> {
    let valid_api = validate_atproto_url(
        &cfg.public_api_url,
        "ATProto public API",
        cfg.endpoint_policy,
        false,
    )?;
    let api_base = valid_api.trim_end_matches('/');
    let mut resolve_url =
        Url::parse(&format!("{api_base}/xrpc/com.atproto.identity.resolveHandle")).map_err(
            |e| IntegrationError::Protocol(format!("invalid public API URL: {e}")),
        )?;
    resolve_url.query_pairs_mut().append_pair("handle", handle);

    if let Ok(resp) = client.get(resolve_url).send().await
        && resp.status().is_success()
        && let Ok(text) =
            read_bounded_text(resp, MAX_METADATA_AND_TOKEN_BYTES, "resolveHandle response").await
        && let Ok(val) = serde_json::from_str::<Value>(&text)
        && let Some(did) = val.get("did").and_then(Value::as_str)
        && validate_atproto_did(did, cfg.endpoint_policy).is_ok()
    {
        return Ok(did.to_owned());
    }

    let well_known_url = format!("https://{handle}/.well-known/atproto-did");
    if validate_endpoint_url(&well_known_url, "atproto-did", cfg.endpoint_policy, false).is_ok()
        && let Ok(resp) = client.get(&well_known_url).send().await
        && resp.status().is_success()
        && let Ok(text) =
            read_bounded_text(resp, MAX_METADATA_AND_TOKEN_BYTES, "atproto-did response").await
    {
        let candidate = text.trim();
        if validate_atproto_did(candidate, cfg.endpoint_policy).is_ok() {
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
    validate_atproto_did(did, cfg.endpoint_policy)?;
    let doc_url = if did.starts_with("did:plc:") {
        let valid_plc = validate_atproto_url(
            &cfg.plc_directory_url,
            "PLC directory",
            cfg.endpoint_policy,
            false,
        )?;
        format!("{}/{did}", valid_plc.trim_end_matches('/'))
    } else if let Some(host_part) = did.strip_prefix("did:web:") {
        let decoded_host = parse_did_web_host(did, host_part, cfg.endpoint_policy)?;
        let candidate = format!("https://{decoded_host}/.well-known/did.json");
        let parsed = Url::parse(&candidate)
            .map_err(|e| IntegrationError::Protocol(format!("invalid did:web URL: {e}")))?;
        if parsed.path() != "/.well-known/did.json"
            || parsed.query().is_some()
            || parsed.fragment().is_some()
            || !parsed.username().is_empty()
            || parsed.password().is_some()
        {
            return Err(IntegrationError::Protocol(format!(
                "invalid did:web URL for `{did}`"
            )));
        }
        candidate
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
    if status.is_redirection() {
        return Err(IntegrationError::Protocol(format!(
            "DID document lookup for `{did}` returned forbidden redirect (HTTP {status})"
        )));
    }
    let text = read_bounded_text(resp, MAX_METADATA_AND_TOKEN_BYTES, "DID document").await?;
    if !status.is_success() {
        return Err(IntegrationError::Protocol(format_http_error(
            &format!("DID document lookup for `{did}` failed"),
            status,
            text.as_bytes(),
        )));
    }
    let doc: Value = serde_json::from_str(&text)
        .map_err(|e| IntegrationError::Protocol(format!("invalid DID document JSON: {e}")))?;
    if doc.get("id").and_then(Value::as_str) != Some(did) {
        return Err(IntegrationError::Protocol(format!(
            "DID document `id` did not match expected DID `{did}`"
        )));
    }
    Ok(doc)
}

fn extract_pds_endpoint(doc: &Value, policy: EndpointPolicy) -> Result<String, IntegrationError> {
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
        if validate_atproto_url(cleaned, "PDS serviceEndpoint", policy, true).is_ok() {
            return Ok(cleaned.to_owned());
        }
    }
    Err(IntegrationError::Protocol(
        "DID document does not advertise a valid `#atproto_pds` service endpoint".into(),
    ))
}

fn did_doc_claims_handle(doc: &Value, normalized_handle: &str) -> bool {
    let Some(aliases) = doc.get("alsoKnownAs").and_then(Value::as_array) else {
        return false;
    };
    aliases.iter().any(|entry| {
        entry
            .as_str()
            .and_then(|raw| raw.strip_prefix("at://"))
            .is_some_and(|claimed| claimed.trim().eq_ignore_ascii_case(normalized_handle))
    })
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

/// Discovers the Authorization Server endpoints for a PDS via RFC 9728 / RFC 8414
/// using an explicit [`EndpointPolicy`].
pub async fn discover_atproto_oauth_servers_with_policy(
    client: &reqwest::Client,
    pds_url: &str,
    policy: EndpointPolicy,
) -> Result<DiscoveredOAuthServer, IntegrationError> {
    #[derive(Deserialize)]
    struct ProtectedResourceMeta {
        #[serde(default)]
        resource: Option<String>,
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

    let pds_validated = validate_atproto_url(pds_url, "PDS", policy, true)?;
    let pds = pds_validated.trim_end_matches('/');
    let pr_url = format!("{pds}/.well-known/oauth-protected-resource");
    let pr_meta: ProtectedResourceMeta =
        fetch_json_get(client, &pr_url, "PDS OAuth resource").await?;
    let pr_resource = pr_meta
        .resource
        .as_deref()
        .map(|s| s.trim().trim_end_matches('/'));
    if pr_resource != Some(pds) {
        return Err(IntegrationError::Protocol(format!(
            "PDS protected-resource `resource` mismatch: expected `{pds}`, got `{}`",
            pr_resource.unwrap_or("<missing>")
        )));
    }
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
    let _ = validate_atproto_url(&expected_issuer, "OAuth authorization_server", policy, true)?;

    let as_url = format!("{expected_issuer}/.well-known/oauth-authorization-server");
    let meta: AuthServerMeta =
        fetch_json_get(client, &as_url, "OAuth authorization server").await?;
    if meta.issuer.trim_end_matches('/') != expected_issuer.trim_end_matches('/') {
        return Err(IntegrationError::Protocol(format!(
            "OAuth authorization server issuer mismatch: expected `{expected_issuer}`, got `{}`",
            meta.issuer
        )));
    }

    let authorization_endpoint =
        validate_atproto_url(&meta.authorization_endpoint, "authorization_endpoint", policy, false)?;
    let token_endpoint =
        validate_atproto_url(&meta.token_endpoint, "token_endpoint", policy, false)?;
    let pushed_authorization_request_endpoint = validate_atproto_url(
        &meta.pushed_authorization_request_endpoint,
        "pushed_authorization_request_endpoint",
        policy,
        false,
    )?;
    let revocation_endpoint = match meta.revocation_endpoint.as_deref() {
        Some(raw) if !raw.trim().is_empty() => {
            Some(validate_atproto_url(raw, "revocation_endpoint", policy, false)?)
        }
        _ => None,
    };

    Ok(DiscoveredOAuthServer {
        issuer: meta.issuer,
        authorization_endpoint,
        token_endpoint,
        pushed_authorization_request_endpoint,
        revocation_endpoint,
    })
}

/// Discovers the Authorization Server endpoints for a PDS via RFC 9728 / RFC 8414
/// under the strict production [`EndpointPolicy::PublicHttps`] policy.
pub async fn discover_atproto_oauth_servers(
    client: &reqwest::Client,
    pds_url: &str,
) -> Result<DiscoveredOAuthServer, IntegrationError> {
    discover_atproto_oauth_servers_with_policy(client, pds_url, EndpointPolicy::PublicHttps).await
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
    if status.is_redirection() {
        return Err(IntegrationError::Protocol(format!(
            "{label} metadata endpoint returned forbidden redirect (HTTP {status})"
        )));
    }
    let text = read_bounded_text(
        resp,
        MAX_METADATA_AND_TOKEN_BYTES,
        &format!("{label} metadata"),
    )
    .await?;
    if !status.is_success() {
        return Err(IntegrationError::Protocol(format_http_error(
            &format!("{label} metadata endpoint failed"),
            status,
            text.as_bytes(),
        )));
    }
    serde_json::from_str(&text)
        .map_err(|e| IntegrationError::Protocol(format!("invalid {label} metadata JSON: {e}")))
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn extract_dpop_nonce_header(headers: &HeaderMap) -> Option<String> {
    headers
        .get("dpop-nonce")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

pub(crate) fn www_authenticate_contains_error(headers: &HeaderMap, error_code: &str) -> bool {
    let needle = error_code.to_ascii_lowercase();
    let quoted = format!("error=\"{needle}\"");
    let unquoted = format!("error={needle}");

    headers
        .get_all("www-authenticate")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|raw| {
            let lower = raw.to_ascii_lowercase();
            if lower.contains(&quoted) {
                return true;
            }
            let mut search_from = 0usize;
            while let Some(rel) = lower[search_from..].find(&unquoted) {
                let end = search_from + rel + unquoted.len();
                let boundary_ok = lower[end..]
                    .bytes()
                    .next()
                    .is_none_or(|b| matches!(b, b',' | b';' | b' ' | b'\t'));
                if boundary_ok {
                    return true;
                }
                search_from = end;
            }
            false
        })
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
    www_authenticate_contains_error(headers, "use_dpop_nonce")
}

/// Posts a URL-encoded form to an ATProto Authorization Server endpoint with an ES256 `DPoP`
/// proof, retrying once automatically when the server challenges with a fresh `use_dpop_nonce`.
#[cfg(not(target_arch = "wasm32"))]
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
    let mut body = serializer.finish();

    for attempt in 0..2 {
        let prev_nonce = dpop_nonce.clone();
        let proof = dpop_key.sign_proof("POST", endpoint, prev_nonce.as_deref(), None)?;
        let resp = client
            .post(endpoint)
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header("DPoP", proof)
            .body(body.clone())
            .send()
            .await
            .map_err(|e| IntegrationError::Http(format!("OAuth POST `{endpoint}` failed: {e}")))?;

        let status = resp.status();
        if status.is_redirection() {
            zeroize_string(&mut body);
            return Err(IntegrationError::Protocol(format!(
                "OAuth POST `{endpoint}` returned forbidden redirect (HTTP {status})"
            )));
        }
        let headers = resp.headers().clone();
        let new_nonce = extract_dpop_nonce_header(&headers);
        let nonce_changed = match (&prev_nonce, &new_nonce) {
            (_, None) => false,
            (Some(prev), Some(next)) => prev != next,
            (None, Some(_)) => true,
        };
        if let Some(ref n) = new_nonce {
            *dpop_nonce = Some(n.clone());
        }
        let text =
            read_bounded_text(resp, MAX_METADATA_AND_TOKEN_BYTES, "OAuth response").await?;

        if attempt == 0
            && nonce_changed
            && is_use_dpop_nonce_error(status, &headers, text.as_bytes())
        {
            continue;
        }
        zeroize_string(&mut body);
        return Ok((status, text));
    }

    zeroize_string(&mut body);
    Err(IntegrationError::Protocol(
        "exhausted DPoP nonce retry budget".into(),
    ))
}

#[cfg(not(target_arch = "wasm32"))]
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
#[cfg(target_arch = "wasm32")]
pub async fn start_atproto_oauth(
    _client: &reqwest::Client,
    _handle_or_did: &str,
    _cfg: &AtprotoClientConfig,
) -> Result<PendingAtprotoOAuth, IntegrationError> {
    Err(IntegrationError::UnsupportedPlatform(
        "ATProto loopback OAuth is only supported on desktop; sign in with an app password instead"
            .into(),
    ))
}

#[cfg(not(target_arch = "wasm32"))]
async fn start_atproto_oauth_for_redirect(
    client: &reqwest::Client,
    handle_or_did: &str,
    redirect_uri: &str,
    cfg: &AtprotoClientConfig,
) -> Result<PendingAtprotoDeepLinkOAuth, IntegrationError> {
    let (did, handle, pds_url) =
        Box::pin(resolve_handle_and_pds(client, handle_or_did, cfg)).await?;
    let server = Box::pin(discover_atproto_oauth_servers_with_policy(
        client,
        &pds_url,
        cfg.endpoint_policy,
    ))
    .await?;
    let client_id = build_effective_client_id(cfg, redirect_uri);
    let pkce = PkceChallenge::generate()?;
    let dpop_key = DpopKeyPair::generate()?;
    let mut auth_dpop_nonce: Option<String> = None;

    let form = [
        ("client_id", client_id.as_str()),
        ("redirect_uri", redirect_uri),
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
        return Err(IntegrationError::Auth(format_http_error(
            "ATProto PAR request failed",
            status,
            text.as_bytes(),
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

    Ok(PendingAtprotoDeepLinkOAuth {
        handle,
        did,
        pds_url,
        client_id,
        redirect_uri: redirect_uri.to_owned(),
        authorize_url: auth_url.into(),
        server,
        pkce,
        dpop_key,
        auth_dpop_nonce,
        config: cfg.clone(),
    })
}

/// Starts ATProto OAuth 2.1: resolves identity, discovers AS, binds `127.0.0.1:0`, sends PAR
/// with ES256 DPoP (+ `use_dpop_nonce` retry), and returns `PendingAtprotoOAuth` with browser URL.
#[cfg(not(target_arch = "wasm32"))]
pub async fn start_atproto_oauth(
    client: &reqwest::Client,
    handle_or_did: &str,
    cfg: &AtprotoClientConfig,
) -> Result<PendingAtprotoOAuth, IntegrationError> {
    let listener = LoopbackCallbackListener::bind("/callback")?;
    let redirect_uri = listener.redirect_uri().to_owned();
    let core =
        Box::pin(start_atproto_oauth_for_redirect(client, handle_or_did, &redirect_uri, cfg))
            .await?;

    Ok(PendingAtprotoOAuth {
        handle: core.handle,
        did: core.did,
        pds_url: core.pds_url,
        client_id: core.client_id,
        redirect_uri: core.redirect_uri,
        authorize_url: core.authorize_url,
        server: core.server,
        pkce: core.pkce,
        dpop_key: core.dpop_key,
        auth_dpop_nonce: core.auth_dpop_nonce,
        listener,
        config: core.config,
    })
}

/// Awaits the loopback callback, verifies `state`/`iss`/`sub`/`token_type`/`scope` and
/// re-verifies `sub -> PDS -> issuer`, exchanges the code with PKCE + ES256 DPoP (+ nonce retry),
/// and returns a persistent [`AtprotoAccountSession`].
#[cfg(target_arch = "wasm32")]
pub async fn complete_atproto_oauth(
    _client: &reqwest::Client,
    _pending: PendingAtprotoOAuth,
    _timeout: Duration,
) -> Result<AtprotoAccountSession, IntegrationError> {
    Err(IntegrationError::UnsupportedPlatform(
        "ATProto loopback OAuth is only supported on desktop; sign in with an app password instead"
            .into(),
    ))
}

#[cfg(not(target_arch = "wasm32"))]
async fn finish_atproto_oauth_exchange(
    client: &reqwest::Client,
    pending: PendingAtprotoDeepLinkOAuth,
    callback: OAuthCallbackParams,
) -> Result<AtprotoAccountSession, IntegrationError> {
    let PendingAtprotoDeepLinkOAuth {
        handle,
        did,
        pds_url: _,
        client_id,
        redirect_uri,
        authorize_url: _,
        server,
        pkce,
        dpop_key,
        mut auth_dpop_nonce,
        config,
    } = pending;

    if !callback
        .state
        .as_deref()
        .is_some_and(|st| ct_eq_str(st, &pkce.state))
    {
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
    let (status, mut text) = Box::pin(post_form_with_dpop(
        client,
        &server.token_endpoint,
        &form,
        &dpop_key,
        &mut auth_dpop_nonce,
    ))
    .await?;

    if !status.is_success() {
        let msg = format_http_error("ATProto OAuth token exchange failed", status, text.as_bytes());
        zeroize_string(&mut text);
        return Err(IntegrationError::Auth(msg));
    }

    #[derive(Deserialize)]
    struct TokenResponse {
        access_token: String,
        #[serde(default)]
        refresh_token: Option<String>,
        sub: String,
        #[serde(default)]
        token_type: Option<String>,
        #[serde(default)]
        scope: Option<String>,
    }
    let parsed_tok = serde_json::from_str::<TokenResponse>(&text).map_err(|e| {
        IntegrationError::Protocol(format_redacted_json_error("invalid OAuth token JSON", &e))
    });
    zeroize_string(&mut text);
    let tok = parsed_tok?;

    match tok.token_type.as_deref() {
        Some(tt) if tt.eq_ignore_ascii_case("dpop") => {}
        Some(tt) => {
            return Err(IntegrationError::Protocol(format!(
                "unexpected ATProto OAuth token_type `{tt}` (expected DPoP)"
            )));
        }
        None => {
            return Err(IntegrationError::Protocol(
                "ATProto OAuth token response missing required `token_type: DPoP`".into(),
            ));
        }
    }
    match tok.scope.as_deref() {
        Some(granted_scope) if granted_scope.split_whitespace().any(|s| s == "atproto") => {}
        Some(granted_scope) => {
            return Err(IntegrationError::Auth(format!(
                "ATProto OAuth token scope `{granted_scope}` does not include required `atproto`"
            )));
        }
        None => {
            return Err(IntegrationError::Auth(
                "ATProto OAuth token response missing required `scope` containing `atproto`".into(),
            ));
        }
    }
    validate_atproto_did(&tok.sub, config.endpoint_policy)?;
    if tok.sub != did {
        return Err(IntegrationError::Auth(format!(
            "OAuth token subject `{}` did not match expected DID `{did}`",
            tok.sub
        )));
    }

    let verified_pds =
        Box::pin(verify_subject_pds_issuer(client, &tok.sub, &server.issuer, &config)).await?;

    Ok(AtprotoAccountSession {
        did,
        handle,
        pds_url: verified_pds,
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

/// Awaits the loopback callback, verifies `state`/`iss`/`sub`/`token_type`/`scope` and
/// re-verifies `sub -> PDS -> issuer`, exchanges the code with PKCE + ES256 DPoP (+ nonce retry),
/// and returns a persistent [`AtprotoAccountSession`].
#[cfg(not(target_arch = "wasm32"))]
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
        authorize_url,
        server,
        pkce,
        dpop_key,
        auth_dpop_nonce,
        listener,
        config,
    } = pending;

    let expected_state = pkce.state.clone();
    let callback =
        tokio::task::spawn_blocking(move || listener.wait_for_callback(&expected_state, timeout))
            .await
            .map_err(|e| IntegrationError::Protocol(format!("loopback listener task failed: {e}")))??;

    let core = PendingAtprotoDeepLinkOAuth {
        handle,
        did,
        pds_url,
        client_id,
        redirect_uri,
        authorize_url,
        server,
        pkce,
        dpop_key,
        auth_dpop_nonce,
        config,
    };
    Box::pin(finish_atproto_oauth_exchange(client, core, callback)).await
}

/// Starts ATProto OAuth 2.1 for a native deep-link redirect URI (without binding a loopback
/// listener).
#[cfg(target_arch = "wasm32")]
pub async fn start_atproto_deep_link_oauth(
    _client: &reqwest::Client,
    _handle_or_did: &str,
    _redirect_uri: &str,
    _cfg: &AtprotoClientConfig,
) -> Result<PendingAtprotoDeepLinkOAuth, IntegrationError> {
    Err(IntegrationError::UnsupportedPlatform(
        "ATProto deep-link OAuth is only supported on native platforms; sign in with an app password instead".into(),
    ))
}

/// Starts ATProto OAuth 2.1 for a native deep-link redirect URI (without binding a loopback
/// listener).
#[cfg(not(target_arch = "wasm32"))]
pub async fn start_atproto_deep_link_oauth(
    client: &reqwest::Client,
    handle_or_did: &str,
    redirect_uri: &str,
    cfg: &AtprotoClientConfig,
) -> Result<PendingAtprotoDeepLinkOAuth, IntegrationError> {
    let _ = validate_oauth_redirect_uri(redirect_uri, "ATProto redirect_uri", cfg.endpoint_policy)?;
    Box::pin(start_atproto_oauth_for_redirect(client, handle_or_did, redirect_uri, cfg)).await
}

/// Completes a deep-link ATProto OAuth 2.1 flow from a delivered callback URL.
#[cfg(target_arch = "wasm32")]
pub async fn complete_atproto_deep_link_oauth(
    _client: &reqwest::Client,
    _pending: PendingAtprotoDeepLinkOAuth,
    _callback_url: &str,
) -> Result<AtprotoAccountSession, IntegrationError> {
    Err(IntegrationError::UnsupportedPlatform(
        "ATProto deep-link OAuth is only supported on native platforms; sign in with an app password instead".into(),
    ))
}

/// Completes a deep-link ATProto OAuth 2.1 flow from a delivered callback URL.
#[cfg(not(target_arch = "wasm32"))]
pub async fn complete_atproto_deep_link_oauth(
    client: &reqwest::Client,
    pending: PendingAtprotoDeepLinkOAuth,
    callback_url: &str,
) -> Result<AtprotoAccountSession, IntegrationError> {
    let parsed = parse_atproto_oauth_callback_url(callback_url, &pending.redirect_uri)?;
    let callback = OAuthCallbackParams {
        code: parsed.code,
        state: Some(parsed.state),
        iss: Some(parsed.iss),
    };
    Box::pin(finish_atproto_oauth_exchange(client, pending, callback)).await
}

/// Revokes ATProto OAuth session tokens at the discovered `revocation_endpoint` (best-effort).
#[cfg(target_arch = "wasm32")]
pub async fn revoke_atproto_session(
    _client: &reqwest::Client,
    session: &mut AtprotoAccountSession,
    _policy: EndpointPolicy,
) -> Result<(), IntegrationError> {
    match session.credentials {
        AtprotoCredentials::Legacy(_) => Ok(()),
        AtprotoCredentials::OAuth(_) => Err(IntegrationError::UnsupportedPlatform(
            "ATProto OAuth session revocation is only supported on desktop".into(),
        )),
    }
}

/// Revokes ATProto OAuth session tokens at the discovered `revocation_endpoint` (best-effort).
#[cfg(not(target_arch = "wasm32"))]
pub async fn revoke_atproto_session(
    client: &reqwest::Client,
    session: &mut AtprotoAccountSession,
    policy: EndpointPolicy,
) -> Result<(), IntegrationError> {
    let AtprotoCredentials::OAuth(ref mut oauth) = session.credentials else {
        return Ok(());
    };
    let Some(ref rev_url) = oauth.revocation_endpoint.clone() else {
        return Ok(());
    };
    let _ = validate_endpoint_url(rev_url, "ATProto revocation_endpoint", policy, false)?;
    let dpop_key = DpopKeyPair::from_pkcs8_b64(&oauth.dpop_pkcs8_b64)?;
    let token_to_revoke = oauth
        .refresh_token
        .as_deref()
        .unwrap_or(oauth.access_token.as_str());
    let form = [
        ("client_id", oauth.client_id.as_str()),
        ("token", token_to_revoke),
    ];
    let _ = Box::pin(post_form_with_dpop(
        client,
        rev_url,
        &form,
        &dpop_key,
        &mut oauth.auth_dpop_nonce,
    ))
    .await;
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
async fn verify_subject_pds_issuer(
    client: &reqwest::Client,
    sub_did: &str,
    expected_issuer: &str,
    cfg: &AtprotoClientConfig,
) -> Result<String, IntegrationError> {
    let doc = Box::pin(fetch_did_document(client, sub_did, cfg)).await?;
    let pds_url = extract_pds_endpoint(&doc, cfg.endpoint_policy)?;
    let discovered = Box::pin(discover_atproto_oauth_servers_with_policy(
        client,
        &pds_url,
        cfg.endpoint_policy,
    ))
    .await?;
    if discovered.issuer.trim_end_matches('/') != expected_issuer.trim_end_matches('/') {
        return Err(IntegrationError::Auth(format!(
            "re-verified issuer `{}` for `{sub_did}` did not match `{expected_issuer}`",
            discovered.issuer
        )));
    }
    Ok(pds_url)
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
    let mut body_json = payload.to_string();
    let send_res = client
        .post(&endpoint)
        .header(CONTENT_TYPE, "application/json")
        .body(body_json.clone())
        .send()
        .await;
    zeroize_string(&mut body_json);
    let resp = send_res
        .map_err(|e| IntegrationError::Http(format!("createSession request failed: {e}")))?;

    let status = resp.status();
    if status.is_redirection() {
        return Err(IntegrationError::Protocol(format!(
            "ATProto createSession returned forbidden redirect (HTTP {status})"
        )));
    }
    let mut text = read_bounded_text(
        resp,
        MAX_METADATA_AND_TOKEN_BYTES,
        "createSession response",
    )
    .await?;

    if !status.is_success() {
        if let Ok(err_json) = serde_json::from_str::<Value>(&text)
            && err_json.get("error").and_then(Value::as_str) == Some("AuthFactorTokenRequired")
        {
            let message = err_json
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("A sign-in verification code was sent to your email address.")
                .to_owned();
            zeroize_string(&mut text);
            return Ok(AtprotoAuthOutcome::NeedsEmail2Fa {
                handle: resolved_handle,
                pds_url,
                message,
            });
        }
        let msg = format_http_error(
            "ATProto createSession rejected credentials",
            status,
            text.as_bytes(),
        );
        zeroize_string(&mut text);
        return Err(IntegrationError::Auth(msg));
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
    let parsed_res = serde_json::from_str::<CreateSessionResp>(&text).map_err(|e| {
        IntegrationError::Protocol(format_redacted_json_error(
            "invalid createSession JSON",
            &e,
        ))
    });
    zeroize_string(&mut text);
    let parsed = parsed_res?;

    if parsed.did != resolved_did {
        return Err(IntegrationError::Auth(format!(
            "createSession returned DID `{}` which did not match resolved DID `{resolved_did}`",
            parsed.did
        )));
    }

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
