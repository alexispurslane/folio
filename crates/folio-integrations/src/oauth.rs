//! Shared internal OAuth 2.0 / 2.1 primitives built on `aws-lc-rs`, `reqwest`, `url`,
//! and `std::net::TcpListener` (zero external OAuth crates).

use crate::IntegrationError;
use aws_lc_rs::digest::{self, SHA256};
use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64_URL;
use chrono::Utc;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use url::Url;

const MAX_LOOPBACK_REQUEST_BYTES: usize = 16 * 1024;
const LOOPBACK_POLL_INTERVAL: Duration = Duration::from_millis(15);
static NEXT_SECRET_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub(crate) fn zeroize_bytes(bytes: &mut [u8]) {
    for byte in bytes {
        // SAFETY: `byte` is a valid, aligned, exclusively borrowed `&mut u8`.
        unsafe { std::ptr::write_volatile(byte, 0) };
    }
    std::sync::atomic::compiler_fence(Ordering::SeqCst);
}

/// Generated PKCE S256 verifier, challenge, and CSRF `state` token.
#[derive(Clone, PartialEq, Eq)]
pub struct PkceChallenge {
    pub code_verifier: String,
    pub code_challenge: String,
    pub state: String,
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
        let rng = SystemRandom::new();

        let mut verifier_bytes = [0u8; 32];
        rng.fill(&mut verifier_bytes)
            .map_err(|_| IntegrationError::Crypto("CSPRNG failure generating PKCE verifier".into()))?;
        let code_verifier = B64_URL.encode(verifier_bytes);
        let challenge_hash = digest::digest(&SHA256, code_verifier.as_bytes());
        let code_challenge = B64_URL.encode(challenge_hash.as_ref());

        let mut state_bytes = [0u8; 16];
        rng.fill(&mut state_bytes)
            .map_err(|_| IntegrationError::Crypto("CSPRNG failure generating OAuth state".into()))?;
        let state = B64_URL.encode(state_bytes);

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

/// One-shot loopback HTTP listener (`127.0.0.1:0`) for desktop native OAuth callbacks.
pub struct LoopbackCallbackListener {
    listener: TcpListener,
    redirect_uri: String,
    callback_path: String,
}

impl LoopbackCallbackListener {
    /// Binds `127.0.0.1:0` and returns a listener ready to accept `callback_path` (e.g. `"/callback"`).
    pub fn bind(callback_path: &str) -> Result<Self, IntegrationError> {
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
            redirect_uri,
            callback_path: normalized_path,
        })
    }

    /// Returns the full bound redirect URI (`http://127.0.0.1:<port><callback_path>`).
    #[must_use]
    pub fn redirect_uri(&self) -> &str {
        &self.redirect_uri
    }

    /// Blocks (inside `spawn_blocking` or caller thread) until one callback arrives or `timeout` elapses.
    pub fn wait_for_callback(
        self,
        timeout: Duration,
    ) -> Result<OAuthCallbackParams, IntegrationError> {
        self.listener.set_nonblocking(true)?;
        let deadline = Instant::now() + timeout;

        loop {
            let now = Instant::now();
            if now >= deadline {
                return Err(IntegrationError::Auth(
                    "timed out waiting for OAuth browser callback".into(),
                ));
            }
            let remaining = deadline.saturating_duration_since(now);
            match self.listener.accept() {
                Ok((stream, _)) => {
                    if let Some(outcome) =
                        handle_loopback_stream(stream, &self.callback_path, remaining)
                    {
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

fn handle_loopback_stream(
    mut stream: TcpStream,
    expected_path: &str,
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

    let Ok(parsed) = Url::parse(&format!("http://127.0.0.1{target}")) else {
        write_http_response(
            &mut stream,
            "400 Bad Request",
            "text/plain; charset=utf-8",
            "Invalid OAuth callback request",
        );
        return Some(Err(IntegrationError::Protocol(
            "malformed OAuth callback URL".into(),
        )));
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

    Some(parse_loopback_callback_query(&mut stream, &parsed))
}

fn read_http_request_head(stream: &mut TcpStream) -> Option<String> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    while buf.len() < MAX_LOOPBACK_REQUEST_BYTES {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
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

fn parse_loopback_callback_query(
    stream: &mut TcpStream,
    parsed: &Url,
) -> Result<OAuthCallbackParams, IntegrationError> {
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

    if let Some(err_code) = error {
        let html = "<!doctype html><html><head><meta charset=\"utf-8\"><title>Folio</title></head><body><p>Sign-in did not complete — you can close this tab.</p></body></html>";
        write_http_response(stream, "400 Bad Request", "text/html; charset=utf-8", html);
        let msg = match error_description {
            Some(desc) => format!("OAuth authorization failed ({err_code}): {desc}"),
            None => format!("OAuth authorization failed ({err_code})"),
        };
        return Err(IntegrationError::Auth(msg));
    }

    let Some(code) = code else {
        let html = "<!doctype html><html><head><meta charset=\"utf-8\"><title>Folio</title></head><body><p>Missing authorization code — you can close this tab.</p></body></html>";
        write_http_response(stream, "400 Bad Request", "text/html; charset=utf-8", html);
        return Err(IntegrationError::Auth(
            "OAuth callback did not contain a `code` query parameter".into(),
        ));
    };

    let html = "<!doctype html><html><head><meta charset=\"utf-8\"><title>Folio</title></head><body><p>Signed in to Folio — you can close this tab.</p></body></html>";
    write_http_response(stream, "200 OK", "text/html; charset=utf-8", html);
    Ok(OAuthCallbackParams { code, state, iss })
}

fn write_http_response(stream: &mut TcpStream, status: &str, content_type: &str, body: &str) {
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.flush();
}

/// Parses either a pasted OAuth redirect URL (`...?code=...&state=...`) or a bare code string.
pub fn parse_oauth_redirect_input(
    input: &str,
) -> Result<(String, Option<String>), IntegrationError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(IntegrationError::Auth(
            "paste the redirect URL or authorization code".into(),
        ));
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        let parsed = Url::parse(trimmed)
            .map_err(|e| IntegrationError::Auth(format!("could not parse redirect URL: {e}")))?;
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
            return Ok((code, state));
        }
        if let Some(err) = error {
            return Err(IntegrationError::Auth(format!(
                "redirect URL reported OAuth error `{err}`"
            )));
        }
        return Err(IntegrationError::Auth(
            "redirect URL does not contain a `code` query parameter".into(),
        ));
    }
    Ok((trimmed.to_owned(), None))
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

fn create_secret_parent_dirs(dir: &Path) -> std::io::Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)
}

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
pub fn load_secret_json<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, IntegrationError> {
    let raw = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(IntegrationError::Io(err)),
    };
    let parsed: T = serde_json::from_str(&raw)
        .map_err(|e| IntegrationError::Auth(format!("corrupt saved credentials: {e}")))?;
    Ok(Some(parsed))
}

/// Deletes a secret JSON file if it exists.
pub fn delete_secret_json(path: &Path) -> Result<(), IntegrationError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(IntegrationError::Io(err)),
    }
}

/// Resolves a default Folio local data file path (`<data_local_dir>/folio/<filename>`).
pub(crate) fn folio_data_file(filename: &str) -> Option<std::path::PathBuf> {
    dirs::data_local_dir().map(|d| d.join("folio").join(filename))
}
