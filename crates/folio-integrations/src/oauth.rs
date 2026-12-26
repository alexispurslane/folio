//! Shared internal OAuth 2.0 / 2.1 primitives built on `aws-lc-rs`, `reqwest`, `url`,
//! and `std::net::TcpListener` (zero external OAuth crates).

use crate::IntegrationError;
use crate::error::{
    MAX_HTTP_ERROR_DETAIL_CHARS, format_redacted_json_error, sanitize_and_cap_detail,
};
#[cfg(not(target_arch = "wasm32"))]
use crate::http_guard::ct_eq_str;
use crate::http_guard::{EndpointPolicy, validate_endpoint_url};
#[cfg(not(target_arch = "wasm32"))]
use aws_lc_rs::digest::{self, SHA256};
#[cfg(not(target_arch = "wasm32"))]
use aws_lc_rs::rand::{SecureRandom, SystemRandom};
#[cfg(not(target_arch = "wasm32"))]
use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64_URL;
#[cfg(not(target_arch = "wasm32"))]
use chrono::Utc;
#[cfg(not(target_arch = "wasm32"))]
use folio_core::time::Instant;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
#[cfg(target_arch = "wasm32")]
use sha2::{Digest as _, Sha256};
#[cfg(not(target_arch = "wasm32"))]
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::ErrorKind;
#[cfg(not(target_arch = "wasm32"))]
use std::io::{Read, Write};
#[cfg(not(target_arch = "wasm32"))]
use std::net::{TcpListener, TcpStream};
use std::path::Path;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;
use url::Url;

#[cfg(not(target_arch = "wasm32"))]
const MAX_LOOPBACK_REQUEST_BYTES: usize = 16 * 1024;
#[cfg(not(target_arch = "wasm32"))]
const LOOPBACK_POLL_INTERVAL: Duration = Duration::from_millis(15);
#[cfg(not(target_arch = "wasm32"))]
static NEXT_SECRET_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub(crate) fn zeroize_bytes(bytes: &mut [u8]) {
    for byte in bytes {
        // SAFETY: `byte` is a valid, aligned, exclusively borrowed `&mut u8`.
        unsafe { std::ptr::write_volatile(byte, 0) };
    }
    std::sync::atomic::compiler_fence(Ordering::SeqCst);
}

pub(crate) fn zeroize_string(s: &mut String) {
    let mut bytes = std::mem::take(s).into_bytes();
    zeroize_bytes(&mut bytes);
}

pub(crate) fn zeroize_opt_string(s: &mut Option<String>) {
    if let Some(mut inner) = s.take() {
        zeroize_string(&mut inner);
    }
}

/// Generated PKCE S256 verifier, challenge, and CSRF `state` token.
#[derive(Clone, PartialEq, Eq)]
pub struct PkceChallenge {
    pub code_verifier: String,
    pub code_challenge: String,
    pub state: String,
}

impl Drop for PkceChallenge {
    fn drop(&mut self) {
        zeroize_string(&mut self.code_verifier);
        zeroize_string(&mut self.code_challenge);
        zeroize_string(&mut self.state);
    }
}

impl std::fmt::Debug for PkceChallenge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PkceChallenge")
            .field("code_verifier", &"[REDACTED]")
            .field("code_challenge", &self.code_challenge)
            .field("state", &"[REDACTED]")
            .finish()
    }
}

impl PkceChallenge {
    /// Generates a cryptographically random PKCE S256 verifier/challenge pair and `state`.
    pub fn generate() -> Result<Self, IntegrationError> {
        let mut verifier_bytes = [0u8; 32];
        let mut state_bytes = [0u8; 16];
        #[cfg(not(target_arch = "wasm32"))]
        {
            let rng = SystemRandom::new();
            rng.fill(&mut verifier_bytes).map_err(|_| {
                IntegrationError::Crypto("CSPRNG failure generating PKCE verifier".into())
            })?;
            rng.fill(&mut state_bytes).map_err(|_| {
                IntegrationError::Crypto("CSPRNG failure generating OAuth state".into())
            })?;
        }
        #[cfg(target_arch = "wasm32")]
        {
            getrandom::getrandom(&mut verifier_bytes).map_err(|_| {
                IntegrationError::Crypto("CSPRNG failure generating PKCE verifier".into())
            })?;
            getrandom::getrandom(&mut state_bytes).map_err(|_| {
                IntegrationError::Crypto("CSPRNG failure generating OAuth state".into())
            })?;
        }

        let code_verifier = B64_URL.encode(verifier_bytes);
        zeroize_bytes(&mut verifier_bytes);

        #[cfg(not(target_arch = "wasm32"))]
        let code_challenge = {
            let challenge_hash = digest::digest(&SHA256, code_verifier.as_bytes());
            B64_URL.encode(challenge_hash.as_ref())
        };
        #[cfg(target_arch = "wasm32")]
        let code_challenge = {
            let challenge_hash = Sha256::digest(code_verifier.as_bytes());
            B64_URL.encode(challenge_hash.as_slice())
        };

        let state = B64_URL.encode(state_bytes);
        zeroize_bytes(&mut state_bytes);

        Ok(Self {
            code_verifier,
            code_challenge,
            state,
        })
    }
}

/// Public EC P-256 JWK representation shared by Mozilla FxA (`keys_jwk`) and ATProto DPoP.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct P256PublicJwk {
    pub kty: String,
    pub crv: String,
    pub x: String,
    pub y: String,
}

impl P256PublicJwk {
    /// Builds a `P256PublicJwk` from a 65-byte uncompressed SEC1 point (`0x04 || X || Y`).
    pub fn from_uncompressed_sec1(bytes: &[u8]) -> Result<Self, IntegrationError> {
        if bytes.len() != 65 || bytes[0] != 0x04 {
            return Err(IntegrationError::Crypto(format!(
                "expected 65-byte uncompressed SEC1 P-256 point (0x04 || X || Y), got {} bytes",
                bytes.len()
            )));
        }
        Ok(Self {
            kty: "EC".to_owned(),
            crv: "P-256".to_owned(),
            x: B64_URL.encode(&bytes[1..33]),
            y: B64_URL.encode(&bytes[33..65]),
        })
    }

    /// Converts this public EC P-256 JWK back into a 65-byte uncompressed SEC1 point.
    pub fn to_uncompressed_sec1(&self) -> Result<[u8; 65], IntegrationError> {
        if self.kty != "EC" || self.crv != "P-256" {
            return Err(IntegrationError::Crypto(format!(
                "unsupported JWK curve: {}/{}",
                self.kty, self.crv
            )));
        }
        let x = B64_URL
            .decode(self.x.trim())
            .map_err(|e| IntegrationError::Crypto(format!("invalid P-256 JWK x base64: {e}")))?;
        let y = B64_URL
            .decode(self.y.trim())
            .map_err(|e| IntegrationError::Crypto(format!("invalid P-256 JWK y base64: {e}")))?;
        if x.len() != 32 || y.len() != 32 {
            return Err(IntegrationError::Crypto(
                "P-256 JWK coordinates must be 32 bytes each".into(),
            ));
        }
        let mut out = [0u8; 65];
        out[0] = 0x04;
        out[1..33].copy_from_slice(&x);
        out[33..65].copy_from_slice(&y);
        Ok(out)
    }
}

/// Persistent ES256 (`P-256`) signing keypair used to produce RFC 9449 `dpop+jwt` proofs.
#[derive(Clone)]
pub struct DpopKeyPair {
    pkcs8_der: Vec<u8>,
}

impl std::fmt::Debug for DpopKeyPair {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DpopKeyPair")
            .field("pkcs8_len", &self.pkcs8_der.len())
            .finish()
    }
}

impl Drop for DpopKeyPair {
    fn drop(&mut self) {
        zeroize_bytes(&mut self.pkcs8_der);
    }
}

#[cfg(target_arch = "wasm32")]
impl DpopKeyPair {
    pub fn generate() -> Result<Self, IntegrationError> {
        Err(IntegrationError::UnsupportedPlatform(
            "ES256 DPoP signing is only supported on desktop".into(),
        ))
    }

    pub fn from_pkcs8_b64(_pkcs8_b64: &str) -> Result<Self, IntegrationError> {
        Err(IntegrationError::UnsupportedPlatform(
            "ES256 DPoP signing is only supported on desktop".into(),
        ))
    }

    #[must_use]
    pub fn to_pkcs8_b64(&self) -> String {
        B64_URL.encode(&self.pkcs8_der)
    }

    pub fn public_jwk(&self) -> Result<P256PublicJwk, IntegrationError> {
        Err(IntegrationError::UnsupportedPlatform(
            "ES256 DPoP signing is only supported on desktop".into(),
        ))
    }

    pub fn sign_proof(
        &self,
        _method: &str,
        _url: &str,
        _nonce: Option<&str>,
        _access_token: Option<&str>,
    ) -> Result<String, IntegrationError> {
        Err(IntegrationError::UnsupportedPlatform(
            "ES256 DPoP signing is only supported on desktop".into(),
        ))
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl DpopKeyPair {
    /// Generates a fresh ES256 P-256 keypair.
    pub fn generate() -> Result<Self, IntegrationError> {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng)
            .map_err(|_| IntegrationError::Crypto("failed to generate ES256 DPoP keypair".into()))?;
        Ok(Self {
            pkcs8_der: pkcs8.as_ref().to_vec(),
        })
    }

    /// Reconstructs a `DpopKeyPair` from persisted PKCS#8 DER bytes (base64url-decoded).
    pub fn from_pkcs8_b64(pkcs8_b64: &str) -> Result<Self, IntegrationError> {
        let pkcs8_der = B64_URL
            .decode(pkcs8_b64.trim())
            .map_err(|e| IntegrationError::Crypto(format!("invalid DPoP PKCS#8 base64: {e}")))?;
        let _ = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &pkcs8_der)
            .map_err(|_| IntegrationError::Crypto("invalid ES256 DPoP PKCS#8 keypair".into()))?;
        Ok(Self { pkcs8_der })
    }

    /// Exports the private key as URL-safe base64 PKCS#8 DER for `0600` credential persistence.
    #[must_use]
    pub fn to_pkcs8_b64(&self) -> String {
        B64_URL.encode(&self.pkcs8_der)
    }

    fn key_pair(&self) -> Result<EcdsaKeyPair, IntegrationError> {
        EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &self.pkcs8_der)
            .map_err(|_| IntegrationError::Crypto("corrupt ES256 DPoP keypair".into()))
    }

    /// Returns the public EC P-256 JWK embedded in every DPoP proof header.
    pub fn public_jwk(&self) -> Result<P256PublicJwk, IntegrationError> {
        let kp = self.key_pair()?;
        P256PublicJwk::from_uncompressed_sec1(kp.public_key().as_ref())
    }

    /// Signs a compact RFC 9449 `dpop+jwt` proof (`ES256`) for `method` and `url` (stripped of
    /// query/fragment per RFC 9449 §4.2), with optional server `nonce` and `access_token` (`ath`).
    pub fn sign_proof(
        &self,
        method: &str,
        url: &str,
        nonce: Option<&str>,
        access_token: Option<&str>,
    ) -> Result<String, IntegrationError> {
        let htm = method.trim().to_ascii_uppercase();
        if htm.is_empty() {
            return Err(IntegrationError::Protocol(
                "DPoP proof HTTP method cannot be empty".into(),
            ));
        }
        let htu = normalize_dpop_htu(url)?;
        let kp = self.key_pair()?;
        let jwk = P256PublicJwk::from_uncompressed_sec1(kp.public_key().as_ref())?;

        let rng = SystemRandom::new();
        let mut jti_bytes = [0u8; 16];
        rng.fill(&mut jti_bytes)
            .map_err(|_| IntegrationError::Crypto("CSPRNG failure generating DPoP jti".into()))?;
        let jti = B64_URL.encode(jti_bytes);
        let iat = Utc::now().timestamp();

        let header = serde_json::json!({
            "typ": "dpop+jwt",
            "alg": "ES256",
            "jwk": jwk,
        });

        let mut payload = serde_json::Map::new();
        payload.insert("jti".to_owned(), serde_json::Value::String(jti));
        payload.insert("htm".to_owned(), serde_json::Value::String(htm));
        payload.insert("htu".to_owned(), serde_json::Value::String(htu));
        payload.insert("iat".to_owned(), serde_json::Value::Number(iat.into()));
        if let Some(n) = nonce.filter(|s| !s.is_empty()) {
            payload.insert("nonce".to_owned(), serde_json::Value::String(n.to_owned()));
        }
        if let Some(tok) = access_token {
            let hash = digest::digest(&SHA256, tok.as_bytes());
            let ath = B64_URL.encode(hash.as_ref());
            payload.insert("ath".to_owned(), serde_json::Value::String(ath));
        }

        let header_json = serde_json::to_vec(&header)
            .map_err(|e| IntegrationError::Crypto(format!("DPoP header encode error: {e}")))?;
        let payload_json = serde_json::to_vec(&serde_json::Value::Object(payload))
            .map_err(|e| IntegrationError::Crypto(format!("DPoP payload encode error: {e}")))?;

        let header_b64 = B64_URL.encode(header_json);
        let payload_b64 = B64_URL.encode(payload_json);
        let signing_input = format!("{header_b64}.{payload_b64}");

        let sig = kp
            .sign(&rng, signing_input.as_bytes())
            .map_err(|_| IntegrationError::Crypto("ES256 DPoP proof signing failed".into()))?;
        let sig_b64 = B64_URL.encode(sig.as_ref());
        Ok(format!("{signing_input}.{sig_b64}"))
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn normalize_dpop_htu(raw_url: &str) -> Result<String, IntegrationError> {
    let mut parsed = Url::parse(raw_url)
        .map_err(|e| IntegrationError::Protocol(format!("invalid DPoP target URL: {e}")))?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(IntegrationError::Protocol(
            "DPoP target URL must use http or https with a host".into(),
        ));
    }
    parsed.set_query(None);
    parsed.set_fragment(None);
    Ok(parsed.into())
}

/// Captured query fields from a local loopback OAuth callback request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthCallbackParams {
    pub code: String,
    pub state: Option<String>,
    pub iss: Option<String>,
}

/// Validated query parameters extracted from an ATProto OAuth callback URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedAtprotoOAuthCallback {
    pub code: String,
    pub state: String,
    pub iss: String,
}

fn format_oauth_callback_error(err_code: &str, error_description: Option<&str>) -> String {
    let safe_code = sanitize_and_cap_detail(err_code, 64).unwrap_or_else(|| "unknown".into());
    let safe_desc = error_description
        .and_then(|d| sanitize_and_cap_detail(d, MAX_HTTP_ERROR_DETAIL_CHARS));
    match safe_desc {
        Some(desc) => format!("OAuth authorization failed ({safe_code}): {desc}"),
        None => format!("OAuth authorization failed ({safe_code})"),
    }
}

/// Returns `true` when `callback_url` matches `expected_redirect_uri` on scheme, authority
/// presence, host, effective port, and normalized path (per RFC 8252 §7.1 and RFC 3986).
#[must_use]
pub fn oauth_callback_matches_redirect_uri(
    callback_url: &str,
    expected_redirect_uri: &str,
) -> bool {
    if callback_url.chars().any(char::is_control)
        || expected_redirect_uri.chars().any(char::is_control)
    {
        return false;
    }
    let Ok(cb) = Url::parse(callback_url) else {
        return false;
    };
    let Ok(expected) = Url::parse(expected_redirect_uri) else {
        return false;
    };
    if !cb.username().is_empty()
        || cb.password().is_some()
        || !expected.username().is_empty()
        || expected.password().is_some()
    {
        return false;
    }
    let host_matches = match (cb.host_str(), expected.host_str()) {
        (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
        (None, None) => true,
        _ => false,
    };
    cb.scheme().eq_ignore_ascii_case(expected.scheme())
        && cb.has_authority() == expected.has_authority()
        && host_matches
        && cb.port_or_known_default() == expected.port_or_known_default()
        && cb.path().trim_end_matches('/') == expected.path().trim_end_matches('/')
}

/// Parses and validates an ATProto OAuth callback URL against `expected_redirect_uri`.
pub fn parse_atproto_oauth_callback_url(
    callback_url: &str,
    expected_redirect_uri: &str,
) -> Result<ParsedAtprotoOAuthCallback, IntegrationError> {
    if !oauth_callback_matches_redirect_uri(callback_url, expected_redirect_uri) {
        return Err(IntegrationError::Auth(
            "OAuth callback URL did not match expected redirect URI".into(),
        ));
    }
    let parsed = Url::parse(callback_url)
        .map_err(|e| IntegrationError::Auth(format!("could not parse OAuth callback URL: {e}")))?;

    let mut code = None;
    let mut state = None;
    let mut iss = None;
    let mut error = None;
    let mut error_description = None;

    for (k, v) in parsed.query_pairs() {
        if v.trim().is_empty() {
            continue;
        }
        match k.as_ref() {
            "code" => code = Some(v.into_owned()),
            "state" => state = Some(v.into_owned()),
            "iss" => iss = Some(v.into_owned()),
            "error" => error = Some(v.into_owned()),
            "error_description" => error_description = Some(v.into_owned()),
            _ => {}
        }
    }

    if let Some(err_code) = error {
        return Err(IntegrationError::Auth(format_oauth_callback_error(
            &err_code,
            error_description.as_deref(),
        )));
    }
    let Some(code) = code else {
        return Err(IntegrationError::Auth(
            "OAuth callback did not contain a `code` query parameter".into(),
        ));
    };
    let Some(state) = state else {
        return Err(IntegrationError::Auth(
            "OAuth callback did not contain a `state` query parameter".into(),
        ));
    };
    let Some(iss) = iss else {
        return Err(IntegrationError::Auth(
            "OAuth callback did not contain an `iss` query parameter".into(),
        ));
    };
    Ok(ParsedAtprotoOAuthCallback { code, state, iss })
}

fn is_disallowed_custom_oauth_scheme(scheme: &str) -> bool {
    matches!(
        scheme,
        "http"
            | "https"
            | "javascript"
            | "vbscript"
            | "data"
            | "file"
            | "blob"
            | "filesystem"
            | "about"
            | "ftp"
            | "ftps"
            | "ws"
            | "wss"
            | "mailto"
            | "tel"
            | "view-source"
    )
}

/// Checks structural validity of a custom-scheme OAuth redirect URI per RFC 8252 §7.1 and
/// RFC 3986 §3.1: rejects disallowed schemes, opaque `cannot_be_a_base` URIs, credentials, `..`
/// path traversal, and empty authorities (`scheme:///path`).
fn is_valid_custom_oauth_redirect_structure(parsed: &Url) -> bool {
    if is_disallowed_custom_oauth_scheme(parsed.scheme())
        || parsed.cannot_be_a_base()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed
            .path_segments()
            .is_some_and(|mut segs| segs.any(|seg| seg == ".."))
    {
        return false;
    }
    if parsed.has_authority() {
        parsed.host_str().is_some_and(|h| !h.is_empty())
    } else {
        parsed.path().starts_with('/') && parsed.path().len() > 1
    }
}

/// Validates a configured OAuth `redirect_uri`: either a policy-compliant HTTP(S) endpoint URL
/// or a safe custom app URI scheme (per RFC 8252 §7.1 and RFC 3986 §3.1) with no query/fragment.
pub(crate) fn validate_oauth_redirect_uri(
    raw: &str,
    label: &str,
    policy: EndpointPolicy,
) -> Result<Url, IntegrationError> {
    if raw.is_empty() || raw.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(IntegrationError::Protocol(format!(
            "{label} URL must not be empty or contain whitespace or control characters"
        )));
    }
    let parsed = Url::parse(raw)
        .map_err(|e| IntegrationError::Protocol(format!("invalid {label} URL: {e}")))?;
    if matches!(parsed.scheme(), "http" | "https") {
        return validate_endpoint_url(raw, label, policy, false);
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(IntegrationError::Protocol(format!(
            "{label} URL must not include a query or fragment"
        )));
    }
    if !is_valid_custom_oauth_redirect_structure(&parsed) {
        return Err(IntegrationError::Protocol(format!(
            "{label} URL `{raw}` is not a valid custom-scheme OAuth redirect URI"
        )));
    }
    Ok(parsed)
}

/// One-shot loopback HTTP listener (`127.0.0.1:0`) for desktop native OAuth callbacks.
pub struct LoopbackCallbackListener {
    #[cfg(not(target_arch = "wasm32"))]
    listener: TcpListener,
    #[cfg(not(target_arch = "wasm32"))]
    port: u16,
    redirect_uri: String,
    #[cfg(not(target_arch = "wasm32"))]
    callback_path: String,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl LoopbackCallbackListener {
    /// Binds `127.0.0.1:0` and returns a listener ready to accept `callback_path` (e.g. `"/callback"`).
    pub fn bind(callback_path: &str) -> Result<Self, IntegrationError> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = callback_path;
            Err(IntegrationError::UnsupportedPlatform(
                "loopback OAuth callback listener is only supported on desktop".into(),
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let trimmed = callback_path.trim();
            let normalized_path = if trimmed.is_empty() {
                "/callback".to_owned()
            } else if trimmed.starts_with('/') {
                trimmed.to_owned()
            } else {
                format!("/{trimmed}")
            };
            let listener = TcpListener::bind("127.0.0.1:0")?;
            let port = listener.local_addr()?.port();
            let redirect_uri = format!("http://127.0.0.1:{port}{normalized_path}");
            Ok(Self {
                listener,
                port,
                redirect_uri,
                callback_path: normalized_path,
                cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            })
        }
    }

    /// Attaches a shared cancellation flag so callers can abort `wait_for_callback` immediately.
    #[must_use]
    pub fn with_cancel_flag(
        mut self,
        cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> Self {
        self.cancel = cancel;
        self
    }

    /// Returns the full bound redirect URI (`http://127.0.0.1:<port><callback_path>`).
    #[must_use]
    pub fn redirect_uri(&self) -> &str {
        &self.redirect_uri
    }

    /// Blocks (inside `spawn_blocking` or caller thread) until one callback matching
    /// `expected_state` (in constant time) arrives, `cancel` is raised, or `timeout` elapses.
    ///
    /// Stray probes with mismatched `Host`, malformed targets, non-GET methods, wrong paths, or
    /// missing/mismatched `state` receive `400`/`404`/`405` and do NOT abort the listener.
    #[cfg(target_arch = "wasm32")]
    pub fn wait_for_callback(
        self,
        _expected_state: &str,
        _timeout: Duration,
    ) -> Result<OAuthCallbackParams, IntegrationError> {
        Err(IntegrationError::UnsupportedPlatform(
            "loopback OAuth callback listener is only supported on desktop".into(),
        ))
    }

    /// Blocks (inside `spawn_blocking` or caller thread) until one callback matching
    /// `expected_state` (in constant time) arrives, `cancel` is raised, or `timeout` elapses.
    ///
    /// Stray probes with mismatched `Host`, malformed targets, non-GET methods, wrong paths, or
    /// missing/mismatched `state` receive `400`/`404`/`405` and do NOT abort the listener.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn wait_for_callback(
        self,
        expected_state: &str,
        timeout: Duration,
    ) -> Result<OAuthCallbackParams, IntegrationError> {
        self.listener.set_nonblocking(true)?;
        let deadline = Instant::now() + timeout;

        loop {
            if self.cancel.load(std::sync::atomic::Ordering::Relaxed) {
                return Err(IntegrationError::Auth("OAuth sign-in cancelled".into()));
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(IntegrationError::Auth(
                    "timed out waiting for OAuth browser callback".into(),
                ));
            }
            let remaining = deadline.saturating_duration_since(now);
            match self.listener.accept() {
                Ok((stream, _)) => {
                    if let Some(outcome) = handle_loopback_stream(
                        stream,
                        self.port,
                        &self.callback_path,
                        expected_state,
                        remaining,
                    ) {
                        return outcome;
                    }
                }
                Err(err) if err.kind() == ErrorKind::WouldBlock => {
                    std::thread::sleep(LOOPBACK_POLL_INTERVAL.min(remaining));
                }
                Err(err) => return Err(IntegrationError::Io(err)),
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn validate_loopback_host_header(head: &str, port: u16) -> bool {
    let expected_host = format!("127.0.0.1:{port}");
    let mut found_host: Option<&str> = None;
    for line in head.lines().skip(1) {
        let trimmed = line.trim_end_matches('\r');
        if trimmed.is_empty() {
            break;
        }
        let Some((k, v)) = trimmed.split_once(':') else {
            return false;
        };
        if k.trim().eq_ignore_ascii_case("host") && found_host.replace(v.trim()).is_some() {
            return false;
        }
    }
    found_host.is_some_and(|h| h.eq_ignore_ascii_case(&expected_host))
}

#[cfg(not(target_arch = "wasm32"))]
fn parse_loopback_origin_target(target: &str, port: u16) -> Option<Url> {
    if !target.starts_with('/') || target.starts_with("//") {
        return None;
    }
    let parsed = Url::parse(&format!("http://127.0.0.1:{port}{target}")).ok()?;
    if parsed.host_str() != Some("127.0.0.1")
        || parsed.port() != Some(port)
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return None;
    }
    Some(parsed)
}

#[cfg(not(target_arch = "wasm32"))]
fn handle_loopback_stream(
    mut stream: TcpStream,
    port: u16,
    expected_path: &str,
    expected_state: &str,
    remaining: Duration,
) -> Option<Result<OAuthCallbackParams, IntegrationError>> {
    let io_timeout = remaining.min(Duration::from_secs(5));
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(io_timeout));
    let _ = stream.set_write_timeout(Some(io_timeout));

    let head = read_http_request_head(&mut stream)?;
    let request_line = head.lines().next()?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?;
    let target = parts.next()?;

    if !method.eq_ignore_ascii_case("GET") {
        write_http_response(
            &mut stream,
            "405 Method Not Allowed",
            "text/plain; charset=utf-8",
            "Method Not Allowed",
        );
        return None;
    }

    if !validate_loopback_host_header(&head, port) {
        write_http_response(
            &mut stream,
            "400 Bad Request",
            "text/plain; charset=utf-8",
            "Invalid Host header",
        );
        return None;
    }

    let Some(parsed) = parse_loopback_origin_target(target, port) else {
        write_http_response(
            &mut stream,
            "400 Bad Request",
            "text/plain; charset=utf-8",
            "Invalid OAuth callback request",
        );
        return None;
    };

    if parsed.path() != expected_path {
        write_http_response(
            &mut stream,
            "404 Not Found",
            "text/plain; charset=utf-8",
            "Not Found",
        );
        return None;
    }

    parse_loopback_callback_query(&mut stream, &parsed, expected_state)
}

#[cfg(not(target_arch = "wasm32"))]
fn read_http_request_head(stream: &mut TcpStream) -> Option<String> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    while buf.len() < MAX_LOOPBACK_REQUEST_BYTES {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                let take = n.min(MAX_LOOPBACK_REQUEST_BYTES - buf.len());
                buf.extend_from_slice(&chunk[..take]);
                if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    if buf.is_empty() {
        return None;
    }
    Some(String::from_utf8_lossy(&buf).into_owned())
}

#[cfg(not(target_arch = "wasm32"))]
fn parse_loopback_callback_query(
    stream: &mut TcpStream,
    parsed: &Url,
    expected_state: &str,
) -> Option<Result<OAuthCallbackParams, IntegrationError>> {
    let mut code = None;
    let mut state = None;
    let mut iss = None;
    let mut error = None;
    let mut error_description = None;

    for (k, v) in parsed.query_pairs() {
        match k.as_ref() {
            "code" if !v.is_empty() => code = Some(v.into_owned()),
            "state" if !v.is_empty() => state = Some(v.into_owned()),
            "iss" if !v.is_empty() => iss = Some(v.into_owned()),
            "error" if !v.is_empty() => error = Some(v.into_owned()),
            "error_description" if !v.is_empty() => error_description = Some(v.into_owned()),
            _ => {}
        }
    }

    let state_matches = !expected_state.is_empty()
        && state
            .as_deref()
            .is_some_and(|st| ct_eq_str(st, expected_state));
    if !state_matches {
        let html = "<!doctype html><html><head><meta charset=\"utf-8\"><title>Folio</title></head><body><p>Invalid OAuth state — you can close this tab.</p></body></html>";
        write_http_response(stream, "400 Bad Request", "text/html; charset=utf-8", html);
        return None;
    }

    if let Some(err_code) = error {
        let html = "<!doctype html><html><head><meta charset=\"utf-8\"><title>Folio</title></head><body><p>Sign-in did not complete — you can close this tab.</p></body></html>";
        write_http_response(stream, "400 Bad Request", "text/html; charset=utf-8", html);
        return Some(Err(IntegrationError::Auth(format_oauth_callback_error(
            &err_code,
            error_description.as_deref(),
        ))));
    }

    let Some(code) = code else {
        let html = "<!doctype html><html><head><meta charset=\"utf-8\"><title>Folio</title></head><body><p>Missing authorization code — you can close this tab.</p></body></html>";
        write_http_response(stream, "400 Bad Request", "text/html; charset=utf-8", html);
        return Some(Err(IntegrationError::Auth(
            "OAuth callback did not contain a `code` query parameter".into(),
        )));
    };

    let html = "<!doctype html><html><head><meta charset=\"utf-8\"><title>Folio</title></head><body><p>Signed in to Folio — you can close this tab.</p></body></html>";
    write_http_response(stream, "200 OK", "text/html; charset=utf-8", html);
    Some(Ok(OAuthCallbackParams { code, state, iss }))
}

#[cfg(not(target_arch = "wasm32"))]
fn write_http_response(stream: &mut TcpStream, status: &str, content_type: &str, body: &str) {
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.flush();
}

/// Distinguished result of parsing user-pasted OAuth callback input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OAuthRedirectInput {
    /// A pasted HTTP(S) redirect URL with required `code` and non-empty `state`.
    RedirectUrl {
        url: Url,
        code: String,
        state: String,
    },
    /// A bare authorization code pasted directly without a URL wrapper.
    BareCode(String),
}

fn unwrap_pasted_oauth_input(input: &str) -> &str {
    let mut cur = input.trim();
    loop {
        let next = if let Some(inner) = cur.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
            inner.trim()
        } else if let Some(inner) = cur.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
            inner.trim()
        } else if let Some(inner) = cur.strip_prefix('<').and_then(|s| s.strip_suffix('>')) {
            inner.trim()
        } else {
            cur
        };
        if next.len() == cur.len() {
            return cur;
        }
        cur = next;
    }
}

/// Parses either a pasted OAuth redirect URL (`https://...?code=...&state=...`, requiring a
/// non-empty `state` parameter) or a bare authorization code string.
pub fn parse_oauth_redirect(input: &str) -> Result<OAuthRedirectInput, IntegrationError> {
    let trimmed = unwrap_pasted_oauth_input(input);
    if trimmed.is_empty() {
        return Err(IntegrationError::Auth(
            "paste the redirect URL or authorization code".into(),
        ));
    }
    if trimmed.contains("://") || trimmed.contains(":/") {
        if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(IntegrationError::Auth(
                "redirect URL must not contain whitespace or control characters".into(),
            ));
        }
        let parsed = Url::parse(trimmed)
            .map_err(|e| IntegrationError::Auth(format!("could not parse redirect URL: {e}")))?;
        let is_valid_http = matches!(parsed.scheme(), "http" | "https")
            && parsed.host_str().is_some()
            && parsed.username().is_empty()
            && parsed.password().is_none();
        if !is_valid_http && !is_valid_custom_oauth_redirect_structure(&parsed) {
            return Err(IntegrationError::Auth(
                "redirect URL must use http://, https://, or a valid custom app URI scheme".into(),
            ));
        }
        let mut code = None;
        let mut state = None;
        let mut error = None;
        for (k, v) in parsed.query_pairs() {
            match k.as_ref() {
                "code" if !v.is_empty() => code = Some(v.into_owned()),
                "state" if !v.is_empty() => state = Some(v.into_owned()),
                "error" if !v.is_empty() => error = Some(v.into_owned()),
                _ => {}
            }
        }
        if let Some(code) = code {
            let Some(state) = state else {
                return Err(IntegrationError::Auth(
                    "redirect URL is missing required `state` query parameter; start sign-in again"
                        .into(),
                ));
            };
            return Ok(OAuthRedirectInput::RedirectUrl {
                url: parsed,
                code,
                state,
            });
        }
        if let Some(err) = error {
            let safe_err = sanitize_and_cap_detail(&err, 64).unwrap_or_else(|| "unknown".into());
            return Err(IntegrationError::Auth(format!(
                "redirect URL reported OAuth error `{safe_err}`"
            )));
        }
        return Err(IntegrationError::Auth(
            "redirect URL does not contain a `code` query parameter".into(),
        ));
    }
    if trimmed.chars().any(|c| {
        c.is_whitespace() || c.is_control() || matches!(c, '?' | '#' | '/' | '\\' | ':')
    }) {
        return Err(IntegrationError::Auth(
            "invalid authorization code; paste the full https:// redirect URL or a bare code"
                .into(),
        ));
    }
    Ok(OAuthRedirectInput::BareCode(trimmed.to_owned()))
}

/// Parses either a pasted OAuth redirect URL (`...?code=...&state=...`, requiring `state`) or a
/// bare authorization code string.
pub fn parse_oauth_redirect_input(
    input: &str,
) -> Result<(String, Option<String>), IntegrationError> {
    match parse_oauth_redirect(input)? {
        OAuthRedirectInput::RedirectUrl { code, state, .. } => Ok((code, Some(state))),
        OAuthRedirectInput::BareCode(code) => Ok((code, None)),
    }
}

/// Atomically persists secret JSON credentials with Unix mode `0600` (creating missing parent
/// directories with `0700` and opening the temporary file with `0600` before writing any bytes).
pub fn save_secret_json<T: Serialize>(path: &Path, value: &T) -> Result<(), IntegrationError> {
    let mut payload = serde_json::to_vec_pretty(value)
        .map_err(|e| IntegrationError::Auth(format!("failed to serialize credentials: {e}")))?;

    let write_res = write_secret_file_atomic(path, &payload);
    zeroize_bytes(&mut payload);
    write_res
}

fn write_secret_file_atomic(path: &Path, payload: &[u8]) -> Result<(), IntegrationError> {
    #[cfg(target_arch = "wasm32")]
    {
        folio_core::vfs::write(path, payload).map_err(IntegrationError::Io)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let parent = match path.parent() {
            Some(p) if !p.as_os_str().is_empty() => {
                create_secret_parent_dirs(p)?;
                p
            }
            _ => Path::new("."),
        };

        let seq = NEXT_SECRET_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_path = parent.join(format!(".folio-secret-{}-{seq}.tmp", std::process::id()));

        let res = (|| -> std::io::Result<()> {
            let mut opts = OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let mut file = opts.open(&tmp_path)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                file.set_permissions(fs::Permissions::from_mode(0o600))?;
            }
            file.write_all(payload)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&tmp_path, path)?;
            sync_parent_dir(parent)?;
            Ok(())
        })();

        if res.is_err() {
            let _ = fs::remove_file(&tmp_path);
        }
        res.map_err(IntegrationError::Io)
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn create_secret_parent_dirs(dir: &Path) -> std::io::Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn sync_parent_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        let f = fs::File::open(dir)?;
        if let Err(err) = f.sync_all()
            && !matches!(err.kind(), ErrorKind::InvalidInput | ErrorKind::Unsupported)
        {
            return Err(err);
        }
    }
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

/// Loads a previously persisted secret JSON file, returning `Ok(None)` if absent.
///
/// Redacts `serde_json::Error` value details so corrupt secret files never leak credentials
/// into UI toasts or logs, and zeroizes the temporary file contents buffer before returning.
pub fn load_secret_json<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, IntegrationError> {
    let mut raw = match folio_core::vfs::read_to_string(path) {
        Ok(s) => s,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(IntegrationError::Io(err)),
    };
    let parsed = serde_json::from_str::<T>(&raw)
        .map_err(|e| IntegrationError::Auth(format_redacted_json_error("corrupt saved credentials", &e)));
    zeroize_string(&mut raw);
    Ok(Some(parsed?))
}

/// Deletes a secret JSON file if it exists.
pub fn delete_secret_json(path: &Path) -> Result<(), IntegrationError> {
    match folio_core::vfs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(IntegrationError::Io(err)),
    }
}

/// Resolves a default Folio local data file path (`<data_local_dir>/folio/<filename>` on native,
/// or `/folio/<filename>` inside `WasmVfs` on `wasm32`).
pub(crate) fn folio_data_file(filename: &str) -> Option<std::path::PathBuf> {
    #[cfg(target_arch = "wasm32")]
    {
        Some(std::path::PathBuf::from("/folio").join(filename))
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        dirs::data_local_dir().map(|d| d.join("folio").join(filename))
    }
}
