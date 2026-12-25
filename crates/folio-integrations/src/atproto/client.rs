//! Authenticated PDS XRPC client implementing [`AtprotoRpc`] for both DPoP-bound OAuth 2.1
//! sessions (with automatic `use_dpop_nonce` retry and refresh rotation) and legacy Bearer JWTs.

use crate::IntegrationError;
#[cfg(not(target_arch = "wasm32"))]
use crate::atproto::auth::{extract_dpop_nonce_header, post_form_with_dpop};
use crate::atproto::auth::{is_use_dpop_nonce_error, www_authenticate_contains_error};
#[cfg(not(target_arch = "wasm32"))]
use crate::atproto::types::OAuthSessionCredentials;
use crate::atproto::types::{
    AtprotoAccountSession, AtprotoCredentials, AtprotoRpc, BlobRef, LegacySessionCredentials,
    ListedRecord, MAX_ICON_BYTES, RecordListPage, RecordWriteReceipt,
};
use crate::error::{format_http_error, format_redacted_json_error};
use crate::http_guard::{
    EndpointPolicy, MAX_LIST_RECORDS_BYTES, MAX_METADATA_AND_TOKEN_BYTES, read_bounded_body,
    read_bounded_text, validate_endpoint_url,
};
#[cfg(not(target_arch = "wasm32"))]
use crate::oauth::DpopKeyPair;
use crate::oauth::zeroize_string;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderMap};
use reqwest::{Method, StatusCode};
use serde::Deserialize;
use serde_json::Value;
use url::Url;

/// Authenticated XRPC client bound to one [`AtprotoAccountSession`].
pub struct AtprotoClient<'a> {
    http: &'a reqwest::Client,
    session: &'a mut AtprotoAccountSession,
    endpoint_policy: EndpointPolicy,
    credentials_dirty: bool,
}

struct XrpcRequest<'a> {
    method: Method,
    url: Url,
    content_type: Option<&'a str>,
    body: Option<&'a [u8]>,
    max_response_bytes: usize,
    policy: EndpointPolicy,
}

impl<'a> AtprotoClient<'a> {
    /// Creates an authenticated XRPC client mutably borrowing `session` so rotated tokens and
    /// DPoP nonces persist across requests. Enforces [`EndpointPolicy::PublicHttps`] by default.
    pub fn new(http: &'a reqwest::Client, session: &'a mut AtprotoAccountSession) -> Self {
        Self {
            http,
            session,
            endpoint_policy: EndpointPolicy::PublicHttps,
            credentials_dirty: false,
        }
    }

    /// Overrides the outbound endpoint policy (for local mock-PDS integration tests).
    #[must_use]
    pub fn with_endpoint_policy(mut self, policy: EndpointPolicy) -> Self {
        self.endpoint_policy = policy;
        self
    }

    /// Returns a shared reference to the underlying HTTP client.
    #[must_use]
    pub fn http(&self) -> &reqwest::Client {
        self.http
    }

    /// Returns a shared reference to the active session.
    #[must_use]
    pub fn session(&self) -> &AtprotoAccountSession {
        self.session
    }

    /// Returns `true` when token refresh rotation or DPoP nonce updates mutated the session.
    #[must_use]
    pub fn is_credentials_dirty(&self) -> bool {
        self.credentials_dirty
    }

    /// Returns and clears the dirty flag indicating that callers must persist `session` to disk.
    pub fn take_credentials_dirty(&mut self) -> bool {
        std::mem::replace(&mut self.credentials_dirty, false)
    }

    fn xrpc_url(&self, nsid: &str) -> Result<Url, IntegrationError> {
        let _ = validate_endpoint_url(
            &self.session.pds_url,
            "persisted PDS",
            self.endpoint_policy,
            true,
        )?;
        let base = self.session.pds_url.trim().trim_end_matches('/');
        Url::parse(&format!("{base}/xrpc/{nsid}"))
            .map_err(|e| IntegrationError::Protocol(format!("invalid XRPC URL for `{nsid}`: {e}")))
    }

    async fn send_authenticated(&mut self, req: XrpcRequest<'_>) -> Result<Vec<u8>, IntegrationError> {
        let http = self.http;
        let expected_did = self.session.did.clone();
        let pds_url = self.session.pds_url.clone();
        let policy = self.endpoint_policy;
        let dirty = &mut self.credentials_dirty;
        match &mut self.session.credentials {
            #[cfg(not(target_arch = "wasm32"))]
            AtprotoCredentials::OAuth(oauth) => {
                let _ = validate_endpoint_url(
                    &oauth.token_endpoint,
                    "persisted OAuth token_endpoint",
                    policy,
                    false,
                )?;
                Box::pin(send_oauth_xrpc(http, &expected_did, oauth, &req, dirty)).await
            }
            #[cfg(target_arch = "wasm32")]
            AtprotoCredentials::OAuth(_) => {
                let _ = (expected_did, policy);
                Err(IntegrationError::UnsupportedPlatform(
                    "ATProto OAuth DPoP sessions are only supported on desktop".into(),
                ))
            }
            AtprotoCredentials::Legacy(legacy) => {
                Box::pin(send_legacy_xrpc(http, &pds_url, legacy, &req, dirty)).await
            }
        }
    }

    async fn post_json_write_record(
        &mut self,
        nsid: &str,
        label: &str,
        payload: Value,
    ) -> Result<RecordWriteReceipt, IntegrationError> {
        let url = self.xrpc_url(nsid)?;
        let body = payload.to_string().into_bytes();
        let raw = self
            .send_authenticated(XrpcRequest {
                method: Method::POST,
                url,
                content_type: Some("application/json"),
                body: Some(&body),
                max_response_bytes: MAX_METADATA_AND_TOKEN_BYTES,
                policy: self.endpoint_policy,
            })
            .await?;
        serde_json::from_slice(&raw)
            .map_err(|e| IntegrationError::Protocol(format!("invalid {label} JSON: {e}")))
    }
}

impl AtprotoRpc for AtprotoClient<'_> {
    fn did(&self) -> &str {
        &self.session.did
    }

    fn pds_url(&self) -> &str {
        &self.session.pds_url
    }

    async fn list_records(
        &mut self,
        collection: &str,
        limit: u32,
        cursor: Option<&str>,
    ) -> Result<RecordListPage, IntegrationError> {
        let mut url = self.xrpc_url("com.atproto.repo.listRecords")?;
        {
            let mut qp = url.query_pairs_mut();
            qp.append_pair("repo", &self.session.did);
            qp.append_pair("collection", collection);
            qp.append_pair("limit", &limit.to_string());
            if let Some(c) = cursor.filter(|s| !s.is_empty()) {
                qp.append_pair("cursor", c);
            }
        }
        let raw = self
            .send_authenticated(XrpcRequest {
                method: Method::GET,
                url,
                content_type: None,
                body: None,
                max_response_bytes: MAX_LIST_RECORDS_BYTES,
                policy: self.endpoint_policy,
            })
            .await?;

        #[derive(Deserialize)]
        struct WireListPage {
            #[serde(default)]
            records: Vec<ListedRecord>,
            #[serde(default)]
            cursor: Option<String>,
        }
        let parsed: WireListPage = serde_json::from_slice(&raw)
            .map_err(|e| IntegrationError::Protocol(format!("invalid listRecords JSON: {e}")))?;
        Ok(RecordListPage {
            records: parsed.records,
            cursor: parsed.cursor,
        })
    }

    async fn get_blob(&mut self, cid: &str) -> Result<Vec<u8>, IntegrationError> {
        let mut url = self.xrpc_url("com.atproto.sync.getBlob")?;
        url.query_pairs_mut()
            .append_pair("did", &self.session.did)
            .append_pair("cid", cid);
        self.send_authenticated(XrpcRequest {
            method: Method::GET,
            url,
            content_type: None,
            body: None,
            max_response_bytes: MAX_ICON_BYTES,
            policy: self.endpoint_policy,
        })
        .await
    }

    async fn upload_blob(
        &mut self,
        bytes: Vec<u8>,
        mime_type: &str,
    ) -> Result<BlobRef, IntegrationError> {
        let url = self.xrpc_url("com.atproto.repo.uploadBlob")?;
        let raw = self
            .send_authenticated(XrpcRequest {
                method: Method::POST,
                url,
                content_type: Some(mime_type),
                body: Some(&bytes),
                max_response_bytes: MAX_METADATA_AND_TOKEN_BYTES,
                policy: self.endpoint_policy,
            })
            .await?;

        #[derive(Deserialize)]
        struct UploadBlobResp {
            blob: BlobRef,
        }
        let parsed: UploadBlobResp = serde_json::from_slice(&raw)
            .map_err(|e| IntegrationError::Protocol(format!("invalid uploadBlob JSON: {e}")))?;
        Ok(parsed.blob)
    }

    async fn create_record(
        &mut self,
        collection: &str,
        rkey: Option<&str>,
        record: Value,
    ) -> Result<RecordWriteReceipt, IntegrationError> {
        let mut payload = serde_json::json!({
            "repo": self.session.did,
            "collection": collection,
            "record": record,
        });
        if let Some(key) = rkey.filter(|s| !s.is_empty())
            && let Some(obj) = payload.as_object_mut()
        {
            obj.insert("rkey".to_owned(), Value::String(key.to_owned()));
        }
        self.post_json_write_record("com.atproto.repo.createRecord", "createRecord", payload)
            .await
    }

    async fn put_record(
        &mut self,
        collection: &str,
        rkey: &str,
        record: Value,
    ) -> Result<RecordWriteReceipt, IntegrationError> {
        let payload = serde_json::json!({
            "repo": self.session.did,
            "collection": collection,
            "rkey": rkey,
            "record": record,
        });
        self.post_json_write_record("com.atproto.repo.putRecord", "putRecord", payload)
            .await
    }

    async fn delete_record(
        &mut self,
        collection: &str,
        rkey: &str,
    ) -> Result<(), IntegrationError> {
        let payload = serde_json::json!({
            "repo": self.session.did,
            "collection": collection,
            "rkey": rkey,
        });
        let body = serde_json::to_vec(&payload)
            .map_err(|e| IntegrationError::Protocol(format!("serialize deleteRecord failed: {e}")))?;
        let url = self.xrpc_url("com.atproto.repo.deleteRecord")?;
        let _ = self
            .send_authenticated(XrpcRequest {
                method: Method::POST,
                url,
                content_type: Some("application/json"),
                body: Some(&body),
                max_response_bytes: MAX_METADATA_AND_TOKEN_BYTES,
                policy: self.endpoint_policy,
            })
            .await?;
        Ok(())
    }
}

#[cfg(not(target_arch = "wasm32"))]
async fn send_oauth_xrpc(
    http: &reqwest::Client,
    expected_did: &str,
    oauth: &mut OAuthSessionCredentials,
    req: &XrpcRequest<'_>,
    credentials_dirty: &mut bool,
) -> Result<Vec<u8>, IntegrationError> {
    let dpop_key = DpopKeyPair::from_pkcs8_b64(&oauth.dpop_pkcs8_b64)?;
    let mut nonce_retries = 0u8;
    let mut refreshed = false;

    loop {
        let prev_nonce = oauth.pds_dpop_nonce.clone();
        let proof = dpop_key.sign_proof(
            req.method.as_str(),
            req.url.as_str(),
            prev_nonce.as_deref(),
            Some(&oauth.access_token),
        )?;
        let auth_value = format!("DPoP {}", oauth.access_token);
        let (status, headers, bytes) =
            execute_raw_request(http, req, &auth_value, Some(&proof)).await?;

        let new_nonce = extract_dpop_nonce_header(&headers);
        let nonce_changed = match (&prev_nonce, &new_nonce) {
            (_, None) => false,
            (Some(prev), Some(next)) => prev != next,
            (None, Some(_)) => true,
        };
        if let Some(ref n) = new_nonce
            && nonce_changed
        {
            oauth.pds_dpop_nonce = Some(n.clone());
            *credentials_dirty = true;
        }

        if status.is_success() {
            return Ok(bytes);
        }
        if nonce_changed
            && nonce_retries == 0
            && is_use_dpop_nonce_error(status, &headers, &bytes)
        {
            nonce_retries += 1;
            continue;
        }
        if !refreshed && is_expired_token_error(status, &headers, &bytes) {
            refreshed = true;
            nonce_retries = 0;
            Box::pin(refresh_oauth_session(
                http,
                expected_did,
                oauth,
                &dpop_key,
                credentials_dirty,
            ))
            .await?;
            continue;
        }
        return Err(http_status_error(status, &bytes));
    }
}

#[cfg(not(target_arch = "wasm32"))]
async fn refresh_oauth_session(
    http: &reqwest::Client,
    expected_did: &str,
    oauth: &mut OAuthSessionCredentials,
    dpop_key: &DpopKeyPair,
    credentials_dirty: &mut bool,
) -> Result<(), IntegrationError> {
    let mut refresh_token = oauth
        .refresh_token
        .clone()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            IntegrationError::Auth(
                "ATProto OAuth access token expired and no refresh token is stored".into(),
            )
        })?;

    let prev_auth_nonce = oauth.auth_dpop_nonce.clone();
    let form = [
        ("grant_type", "refresh_token"),
        ("client_id", oauth.client_id.as_str()),
        ("refresh_token", refresh_token.as_str()),
    ];
    let post_res = post_form_with_dpop(
        http,
        &oauth.token_endpoint,
        &form,
        dpop_key,
        &mut oauth.auth_dpop_nonce,
    )
    .await;
    zeroize_string(&mut refresh_token);
    if oauth.auth_dpop_nonce != prev_auth_nonce {
        *credentials_dirty = true;
    }
    let (status, mut text) = post_res?;

    if !status.is_success() {
        let msg = format_http_error("ATProto OAuth token refresh failed", status, text.as_bytes());
        zeroize_string(&mut text);
        return Err(IntegrationError::Auth(msg));
    }

    #[derive(Deserialize)]
    struct RefreshResp {
        access_token: String,
        #[serde(default)]
        refresh_token: Option<String>,
        #[serde(default)]
        sub: Option<String>,
        #[serde(default)]
        token_type: Option<String>,
    }
    let parsed_res = serde_json::from_str::<RefreshResp>(&text).map_err(|e| {
        IntegrationError::Protocol(format_redacted_json_error("invalid OAuth refresh JSON", &e))
    });
    zeroize_string(&mut text);
    let parsed = parsed_res?;
    if !parsed
        .token_type
        .as_deref()
        .is_some_and(|tt| tt.eq_ignore_ascii_case("dpop"))
    {
        return Err(IntegrationError::Protocol(
            "ATProto OAuth refresh response missing or non-DPoP `token_type`".into(),
        ));
    }
    if let Some(ref sub) = parsed.sub
        && sub != expected_did
    {
        return Err(IntegrationError::Auth(format!(
            "ATProto OAuth refresh `sub` `{sub}` did not match session DID `{expected_did}`"
        )));
    }

    oauth.access_token = parsed.access_token;
    if let Some(rt) = parsed.refresh_token.filter(|s| !s.is_empty()) {
        oauth.refresh_token = Some(rt);
    }
    *credentials_dirty = true;
    Ok(())
}

async fn send_legacy_xrpc(
    http: &reqwest::Client,
    pds_url: &str,
    legacy: &mut LegacySessionCredentials,
    req: &XrpcRequest<'_>,
    credentials_dirty: &mut bool,
) -> Result<Vec<u8>, IntegrationError> {
    let mut auth_value = format!("Bearer {}", legacy.access_jwt);
    let first_res = execute_raw_request(http, req, &auth_value, None).await;
    zeroize_string(&mut auth_value);
    let (status, headers, bytes) = first_res?;
    if status.is_success() {
        return Ok(bytes);
    }
    if !is_expired_token_error(status, &headers, &bytes) {
        return Err(http_status_error(status, &bytes));
    }

    Box::pin(refresh_legacy_session(
        http,
        pds_url,
        req.policy,
        legacy,
        credentials_dirty,
    ))
    .await?;

    let mut retry_auth = format!("Bearer {}", legacy.access_jwt);
    let retry_res = execute_raw_request(http, req, &retry_auth, None).await;
    zeroize_string(&mut retry_auth);
    let (retry_status, _, retry_bytes) = retry_res?;
    if retry_status.is_success() {
        return Ok(retry_bytes);
    }
    Err(http_status_error(retry_status, &retry_bytes))
}

async fn refresh_legacy_session(
    http: &reqwest::Client,
    pds_url: &str,
    policy: EndpointPolicy,
    legacy: &mut LegacySessionCredentials,
    credentials_dirty: &mut bool,
) -> Result<(), IntegrationError> {
    let _ = validate_endpoint_url(pds_url, "persisted PDS", policy, true)?;
    let url = format!(
        "{}/xrpc/com.atproto.server.refreshSession",
        pds_url.trim().trim_end_matches('/')
    );
    let mut bearer = format!("Bearer {}", legacy.refresh_jwt);
    let send_res = http
        .post(&url)
        .header(AUTHORIZATION, bearer.as_str())
        .send()
        .await;
    zeroize_string(&mut bearer);
    let resp = send_res
        .map_err(|e| IntegrationError::Http(format!("refreshSession request failed: {e}")))?;

    let status = resp.status();
    if status.is_redirection() {
        return Err(IntegrationError::Protocol(format!(
            "ATProto refreshSession returned forbidden redirect (HTTP {status})"
        )));
    }
    let mut text = read_bounded_text(
        resp,
        MAX_METADATA_AND_TOKEN_BYTES,
        "refreshSession response",
    )
    .await?;
    if !status.is_success() {
        let msg = format_http_error("ATProto refreshSession failed", status, text.as_bytes());
        zeroize_string(&mut text);
        return Err(IntegrationError::Auth(msg));
    }

    #[derive(Deserialize)]
    struct RefreshSessionResp {
        #[serde(rename = "accessJwt")]
        access_jwt: String,
        #[serde(rename = "refreshJwt")]
        refresh_jwt: String,
    }
    let parsed_res = serde_json::from_str::<RefreshSessionResp>(&text).map_err(|e| {
        IntegrationError::Protocol(format_redacted_json_error(
            "invalid refreshSession JSON",
            &e,
        ))
    });
    zeroize_string(&mut text);
    let parsed = parsed_res?;
    legacy.access_jwt = parsed.access_jwt;
    legacy.refresh_jwt = parsed.refresh_jwt;
    *credentials_dirty = true;
    Ok(())
}

async fn execute_raw_request(
    http: &reqwest::Client,
    req: &XrpcRequest<'_>,
    authorization: &str,
    dpop_proof: Option<&str>,
) -> Result<(StatusCode, HeaderMap, Vec<u8>), IntegrationError> {
    let mut builder = http
        .request(req.method.clone(), req.url.clone())
        .header(AUTHORIZATION, authorization);
    if let Some(proof) = dpop_proof {
        builder = builder.header("DPoP", proof);
    }
    if let Some(ct) = req.content_type {
        builder = builder.header(CONTENT_TYPE, ct);
    }
    if let Some(body) = req.body {
        builder = builder.body(body.to_vec());
    }

    let resp = builder
        .send()
        .await
        .map_err(|e| IntegrationError::Http(format!("ATProto XRPC request failed: {e}")))?;
    let status = resp.status();
    if status.is_redirection() {
        return Err(IntegrationError::Protocol(format!(
            "ATProto XRPC request returned forbidden redirect (HTTP {status})"
        )));
    }
    let headers = resp.headers().clone();
    let bytes = read_bounded_body(resp, req.max_response_bytes, "ATProto XRPC response").await?;
    Ok((status, headers, bytes))
}

fn is_expired_token_error(status: StatusCode, headers: &HeaderMap, body: &[u8]) -> bool {
    if is_use_dpop_nonce_error(status, headers, body) {
        return false;
    }
    if status != StatusCode::UNAUTHORIZED && status != StatusCode::BAD_REQUEST {
        return false;
    }
    if status == StatusCode::UNAUTHORIZED
        && www_authenticate_contains_error(headers, "invalid_token")
    {
        return true;
    }
    if let Ok(val) = serde_json::from_slice::<Value>(body)
        && let Some(err) = val.get("error").and_then(Value::as_str)
    {
        return matches!(err, "ExpiredToken" | "InvalidToken" | "invalid_token");
    }
    false
}

fn http_status_error(status: StatusCode, body: &[u8]) -> IntegrationError {
    let msg = format_http_error("ATProto PDS request failed", status, body);
    if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
        IntegrationError::Auth(msg)
    } else {
        IntegrationError::Http(msg)
    }
}
