//! Authenticated PDS XRPC client implementing [`AtprotoRpc`] for both DPoP-bound OAuth 2.1
//! sessions (with automatic `use_dpop_nonce` retry and refresh rotation) and legacy Bearer JWTs.

use crate::IntegrationError;
use crate::atproto::auth::{
    extract_dpop_nonce_header, is_use_dpop_nonce_error, post_form_with_dpop,
};
use crate::atproto::types::{
    AtprotoAccountSession, AtprotoCredentials, AtprotoRpc, BlobRef, LegacySessionCredentials,
    ListedRecord, OAuthSessionCredentials, RecordListPage, RecordWriteReceipt,
};
use crate::oauth::DpopKeyPair;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderMap};
use reqwest::{Method, StatusCode};
use serde::Deserialize;
use serde_json::Value;
use url::Url;

/// Authenticated XRPC client bound to one [`AtprotoAccountSession`].
pub struct AtprotoClient<'a> {
    http: &'a reqwest::Client,
    session: &'a mut AtprotoAccountSession,
}

struct XrpcRequest<'a> {
    method: Method,
    url: Url,
    content_type: Option<&'a str>,
    body: Option<&'a [u8]>,
}

impl<'a> AtprotoClient<'a> {
    /// Creates an authenticated XRPC client mutably borrowing `session` so rotated tokens and
    /// DPoP nonces persist across requests.
    pub fn new(http: &'a reqwest::Client, session: &'a mut AtprotoAccountSession) -> Self {
        Self { http, session }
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

    fn xrpc_url(&self, nsid: &str) -> Result<Url, IntegrationError> {
        let base = self.session.pds_url.trim_end_matches('/');
        Url::parse(&format!("{base}/xrpc/{nsid}"))
            .map_err(|e| IntegrationError::Protocol(format!("invalid XRPC URL for `{nsid}`: {e}")))
    }

    async fn send_authenticated(&mut self, req: XrpcRequest<'_>) -> Result<Vec<u8>, IntegrationError> {
        let http = self.http;
        let pds_url = self.session.pds_url.clone();
        match &mut self.session.credentials {
            AtprotoCredentials::OAuth(oauth) => Box::pin(send_oauth_xrpc(http, oauth, &req)).await,
            AtprotoCredentials::Legacy(legacy) => {
                Box::pin(send_legacy_xrpc(http, &pds_url, legacy, &req)).await
            }
        }
    }
}

impl AtprotoRpc for AtprotoClient<'_> {
    fn did(&self) -> &str {
        &self.session.did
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
        let url = self.xrpc_url("com.atproto.repo.createRecord")?;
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
        let body = payload.to_string().into_bytes();
        let raw = self
            .send_authenticated(XrpcRequest {
                method: Method::POST,
                url,
                content_type: Some("application/json"),
                body: Some(&body),
            })
            .await?;

        serde_json::from_slice(&raw)
            .map_err(|e| IntegrationError::Protocol(format!("invalid createRecord JSON: {e}")))
    }

    async fn put_record(
        &mut self,
        collection: &str,
        rkey: &str,
        record: Value,
    ) -> Result<RecordWriteReceipt, IntegrationError> {
        let url = self.xrpc_url("com.atproto.repo.putRecord")?;
        let body = serde_json::json!({
            "repo": self.session.did,
            "collection": collection,
            "rkey": rkey,
            "record": record,
        })
        .to_string()
        .into_bytes();
        let raw = self
            .send_authenticated(XrpcRequest {
                method: Method::POST,
                url,
                content_type: Some("application/json"),
                body: Some(&body),
            })
            .await?;

        serde_json::from_slice(&raw)
            .map_err(|e| IntegrationError::Protocol(format!("invalid putRecord JSON: {e}")))
    }
}

async fn send_oauth_xrpc(
    http: &reqwest::Client,
    oauth: &mut OAuthSessionCredentials,
    req: &XrpcRequest<'_>,
) -> Result<Vec<u8>, IntegrationError> {
    let dpop_key = DpopKeyPair::from_pkcs8_b64(&oauth.dpop_pkcs8_b64)?;
    let mut nonce_retries = 0u8;
    let mut refreshed = false;

    loop {
        let proof = dpop_key.sign_proof(
            req.method.as_str(),
            req.url.as_str(),
            oauth.pds_dpop_nonce.as_deref(),
            Some(&oauth.access_token),
        )?;
        let auth_value = format!("DPoP {}", oauth.access_token);
        let (status, headers, bytes) =
            execute_raw_request(http, req, &auth_value, Some(&proof)).await?;

        let new_nonce = extract_dpop_nonce_header(&headers);
        if let Some(ref n) = new_nonce {
            oauth.pds_dpop_nonce = Some(n.clone());
        }

        if status.is_success() {
            return Ok(bytes);
        }
        if new_nonce.is_some()
            && nonce_retries == 0
            && is_use_dpop_nonce_error(status, &headers, &bytes)
        {
            nonce_retries += 1;
            continue;
        }
        if !refreshed && is_expired_token_error(status, &headers, &bytes) {
            refreshed = true;
            nonce_retries = 0;
            Box::pin(refresh_oauth_session(http, oauth, &dpop_key)).await?;
            continue;
        }
        return Err(http_status_error(status, &bytes));
    }
}

async fn refresh_oauth_session(
    http: &reqwest::Client,
    oauth: &mut OAuthSessionCredentials,
    dpop_key: &DpopKeyPair,
) -> Result<(), IntegrationError> {
    let refresh_token = oauth
        .refresh_token
        .clone()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            IntegrationError::Auth(
                "ATProto OAuth access token expired and no refresh token is stored".into(),
            )
        })?;

    let form = [
        ("grant_type", "refresh_token"),
        ("client_id", oauth.client_id.as_str()),
        ("refresh_token", refresh_token.as_str()),
    ];
    let (status, text) = post_form_with_dpop(
        http,
        &oauth.token_endpoint,
        &form,
        dpop_key,
        &mut oauth.auth_dpop_nonce,
    )
    .await?;

    if !status.is_success() {
        return Err(IntegrationError::Auth(format!(
            "ATProto OAuth token refresh failed ({status}): {text}"
        )));
    }

    #[derive(Deserialize)]
    struct RefreshResp {
        access_token: String,
        #[serde(default)]
        refresh_token: Option<String>,
    }
    let parsed: RefreshResp = serde_json::from_str(&text)
        .map_err(|e| IntegrationError::Protocol(format!("invalid OAuth refresh JSON: {e}")))?;
    oauth.access_token = parsed.access_token;
    if let Some(rt) = parsed.refresh_token.filter(|s| !s.is_empty()) {
        oauth.refresh_token = Some(rt);
    }
    Ok(())
}

async fn send_legacy_xrpc(
    http: &reqwest::Client,
    pds_url: &str,
    legacy: &mut LegacySessionCredentials,
    req: &XrpcRequest<'_>,
) -> Result<Vec<u8>, IntegrationError> {
    let auth_value = format!("Bearer {}", legacy.access_jwt);
    let (status, headers, bytes) = execute_raw_request(http, req, &auth_value, None).await?;
    if status.is_success() {
        return Ok(bytes);
    }
    if !is_expired_token_error(status, &headers, &bytes) {
        return Err(http_status_error(status, &bytes));
    }

    Box::pin(refresh_legacy_session(http, pds_url, legacy)).await?;

    let retry_auth = format!("Bearer {}", legacy.access_jwt);
    let (retry_status, _, retry_bytes) = execute_raw_request(http, req, &retry_auth, None).await?;
    if retry_status.is_success() {
        return Ok(retry_bytes);
    }
    Err(http_status_error(retry_status, &retry_bytes))
}

async fn refresh_legacy_session(
    http: &reqwest::Client,
    pds_url: &str,
    legacy: &mut LegacySessionCredentials,
) -> Result<(), IntegrationError> {
    let url = format!(
        "{}/xrpc/com.atproto.server.refreshSession",
        pds_url.trim_end_matches('/')
    );
    let resp = http
        .post(&url)
        .header(AUTHORIZATION, format!("Bearer {}", legacy.refresh_jwt))
        .send()
        .await
        .map_err(|e| IntegrationError::Http(format!("refreshSession request failed: {e}")))?;

    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| IntegrationError::Http(format!("reading refreshSession response failed: {e}")))?;
    if !status.is_success() {
        return Err(IntegrationError::Auth(format!(
            "ATProto refreshSession failed ({status}): {text}"
        )));
    }

    #[derive(Deserialize)]
    struct RefreshSessionResp {
        #[serde(rename = "accessJwt")]
        access_jwt: String,
        #[serde(rename = "refreshJwt")]
        refresh_jwt: String,
    }
    let parsed: RefreshSessionResp = serde_json::from_str(&text)
        .map_err(|e| IntegrationError::Protocol(format!("invalid refreshSession JSON: {e}")))?;
    legacy.access_jwt = parsed.access_jwt;
    legacy.refresh_jwt = parsed.refresh_jwt;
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
    let headers = resp.headers().clone();
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| IntegrationError::Http(format!("reading ATProto XRPC body failed: {e}")))?;
    Ok((status, headers, bytes.to_vec()))
}

fn is_expired_token_error(status: StatusCode, headers: &HeaderMap, body: &[u8]) -> bool {
    if is_use_dpop_nonce_error(status, headers, body) {
        return false;
    }
    if status == StatusCode::UNAUTHORIZED {
        return true;
    }
    if status == StatusCode::BAD_REQUEST
        && let Ok(val) = serde_json::from_slice::<Value>(body)
        && let Some(err) = val.get("error").and_then(Value::as_str)
    {
        return matches!(err, "ExpiredToken" | "InvalidToken");
    }
    false
}

fn http_status_error(status: StatusCode, body: &[u8]) -> IntegrationError {
    let snippet = String::from_utf8_lossy(body);
    let msg = format!("ATProto PDS returned {status}: {snippet}");
    if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
        IntegrationError::Auth(msg)
    } else {
        IntegrationError::Http(msg)
    }
}
