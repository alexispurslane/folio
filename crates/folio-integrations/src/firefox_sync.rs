//! Direct Mozilla Firefox Sync 1.5 cloud client (Mozilla Accounts OAuth 2.0 PKCE +
//! `keys_jwk`/`keys_jwe` ECDH-ES A256GCM + Token Server `X-KeyID` + Sync Storage 1.5
//! HAWK + AES-256-CBC/HMAC-SHA256 BSO decryption of `/storage/history` and `/storage/bookmarks`)
//! built on `crate::oauth`.
//!
//! Works completely standalone without requiring a local Firefox or Zen installation.

use crate::IntegrationError;
#[cfg(not(target_arch = "wasm32"))]
use crate::error::{format_http_error, format_redacted_json_error};
#[cfg(not(target_arch = "wasm32"))]
use crate::http_guard::{
    MAX_METADATA_AND_TOKEN_BYTES, MAX_SYNC_STORAGE_PAGE_BYTES, ct_eq_str, read_bounded_text,
};
use crate::http_guard::validate_endpoint_url;
#[cfg(not(target_arch = "wasm32"))]
use crate::oauth::{OAuthRedirectInput, P256PublicJwk, PkceChallenge, parse_oauth_redirect};
use crate::oauth::{
    delete_secret_json, folio_data_file, load_secret_json, save_secret_json, zeroize_bytes,
    zeroize_string,
};
#[cfg(not(target_arch = "wasm32"))]
use aws_lc_rs::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
#[cfg(not(target_arch = "wasm32"))]
use aws_lc_rs::agreement::{self, ECDH_P256, EphemeralPrivateKey, UnparsedPublicKey};
#[cfg(not(target_arch = "wasm32"))]
use aws_lc_rs::cipher::{
    AES_256, DecryptionContext, EncryptionContext, PaddedBlockDecryptingKey,
    PaddedBlockEncryptingKey, UnboundCipherKey,
};
#[cfg(not(target_arch = "wasm32"))]
use aws_lc_rs::digest::{self, SHA256};
#[cfg(not(target_arch = "wasm32"))]
use aws_lc_rs::hmac;
#[cfg(not(target_arch = "wasm32"))]
use aws_lc_rs::iv::FixedLength;
#[cfg(not(target_arch = "wasm32"))]
use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD as B64_STD, URL_SAFE_NO_PAD as B64_URL};
#[cfg(not(target_arch = "wasm32"))]
use chrono::Utc;
use folio_cite::{RawFirefoxBookmark, RawHistoryEntry};
#[cfg(not(target_arch = "wasm32"))]
use folio_cite::compute_frecency;
use reqwest::header::CONTENT_TYPE;
use serde::{Deserialize, Serialize};
#[cfg(not(target_arch = "wasm32"))]
use std::collections::HashMap;
use std::path::{Path, PathBuf};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::{Arc, Mutex};
#[cfg(not(target_arch = "wasm32"))]
use subtle::ConstantTimeEq;
use url::Url;

pub use crate::oauth::parse_oauth_redirect_input;

/// Mozilla public FxA OAuth client ID supporting PKCE + `oldsync` scoped keys.
pub const DEFAULT_FXA_CLIENT_ID: &str = "a2270f727f45f648";
/// Mozilla standard OAuth redirect URI for public native desktop/mobile clients.
pub const DEFAULT_FXA_REDIRECT_URI: &str =
    "https://accounts.firefox.com/oauth/success/a2270f727f45f648";
/// OAuth scope for profile + Sync 1.5 scoped encryption keys.
pub const OLDSYNC_SCOPE: &str = "https://identity.mozilla.com/apps/oldsync";
pub const FULL_OAUTH_SCOPE: &str = "profile https://identity.mozilla.com/apps/oldsync";

/// Configurable Mozilla Accounts and Sync 1.5 Token Server endpoints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncEndpoints {
    pub authorization_url: String,
    pub token_url: String,
    pub revocation_url: String,
    pub profile_url: String,
    pub tokenserver_url: String,
    pub client_id: String,
    pub redirect_uri: String,
    #[serde(skip)]
    pub endpoint_policy: crate::EndpointPolicy,
}

impl SyncEndpoints {
    /// Validates every FxA and Token Server endpoint URL against `self.endpoint_policy`.
    pub fn validate(&self) -> Result<(), IntegrationError> {
        let policy = self.endpoint_policy;
        let _ = validate_endpoint_url(&self.authorization_url, "FxA authorization_url", policy, false)?;
        let _ = validate_endpoint_url(&self.token_url, "FxA token_url", policy, false)?;
        let _ = validate_endpoint_url(&self.revocation_url, "FxA revocation_url", policy, false)?;
        let _ = validate_endpoint_url(&self.profile_url, "FxA profile_url", policy, false)?;
        let _ = validate_endpoint_url(&self.tokenserver_url, "Sync tokenserver_url", policy, false)?;
        let _ = validate_endpoint_url(&self.redirect_uri, "FxA redirect_uri", policy, false)?;
        Ok(())
    }
}

impl Default for SyncEndpoints {
    fn default() -> Self {
        Self {
            authorization_url: "https://accounts.firefox.com/authorization".to_owned(),
            token_url: "https://oauth.accounts.firefox.com/v1/token".to_owned(),
            revocation_url: "https://oauth.accounts.firefox.com/v1/destroy".to_owned(),
            profile_url: "https://profile.accounts.firefox.com/v1/profile".to_owned(),
            tokenserver_url: "https://token.services.mozilla.com/1.0/sync/1.5".to_owned(),
            client_id: DEFAULT_FXA_CLIENT_ID.to_owned(),
            redirect_uri: DEFAULT_FXA_REDIRECT_URI.to_owned(),
            endpoint_policy: crate::EndpointPolicy::PublicHttps,
        }
    }
}

/// Persisted Mozilla Accounts + Sync 1.5 credentials stored on disk with `0600` permissions.
#[derive(Clone, Serialize, Deserialize)]
pub struct FirefoxSyncCredentials {
    pub email: Option<String>,
    pub refresh_token: String,
    pub kid: String,
    /// URL-safe base64 64-byte scoped key `kSync` (`enc = k[0..32]`, `hmac = k[32..64]`).
    pub k_b64: String,
    pub last_history_modified: Option<f64>,
    pub last_bookmarks_modified: Option<f64>,
    #[serde(default)]
    pub endpoints: SyncEndpoints,
}

impl Drop for FirefoxSyncCredentials {
    fn drop(&mut self) {
        zeroize_string(&mut self.refresh_token);
        zeroize_string(&mut self.kid);
        zeroize_string(&mut self.k_b64);
    }
}

impl std::fmt::Debug for FirefoxSyncCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FirefoxSyncCredentials")
            .field("email", &self.email)
            .field("refresh_token", &"[REDACTED]")
            .field("kid", &self.kid)
            .field("k_b64", &"[REDACTED]")
            .field("last_history_modified", &self.last_history_modified)
            .field("last_bookmarks_modified", &self.last_bookmarks_modified)
            .field("endpoints", &self.endpoints)
            .finish()
    }
}

impl FirefoxSyncCredentials {
    /// Default persistent credential path inside the user's local data directory.
    #[must_use]
    pub fn default_path() -> Option<PathBuf> {
        folio_data_file("firefox_sync_account.json")
    }

    pub fn load(path: &Path) -> Result<Option<Self>, IntegrationError> {
        load_secret_json(path)
    }

    pub fn save(&self, path: &Path) -> Result<(), IntegrationError> {
        save_secret_json(path, self)
    }

    pub fn delete(path: &Path) -> Result<(), IntegrationError> {
        delete_secret_json(path)
    }
}

/// Ephemeral in-flight browser OAuth 2.0 PKCE + P-256 `keys_jwk` sign-in state.
#[derive(Clone)]
pub struct PendingFxAuth {
    pub endpoints: SyncEndpoints,
    pub state: String,
    pub code_verifier: String,
    pub auth_url: String,
    /// Single-use ephemeral P-256 private key consumed when decrypting `keys_jwe`.
    #[cfg(not(target_arch = "wasm32"))]
    private_key: Arc<Mutex<Option<EphemeralPrivateKey>>>,
}

impl Drop for PendingFxAuth {
    fn drop(&mut self) {
        zeroize_string(&mut self.state);
        zeroize_string(&mut self.code_verifier);
    }
}

impl std::fmt::Debug for PendingFxAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingFxAuth")
            .field("state", &"[REDACTED]")
            .field("auth_url", &self.auth_url)
            .finish()
    }
}

impl PendingFxAuth {
    /// Generates fresh PKCE verifier/challenge, random OAuth state, and ephemeral P-256 JWK.
    #[cfg(target_arch = "wasm32")]
    pub fn begin(_endpoints: SyncEndpoints) -> Result<Self, IntegrationError> {
        Err(IntegrationError::UnsupportedPlatform(
            "Firefox Sync cloud encryption is only supported on desktop".into(),
        ))
    }

    /// Generates fresh PKCE verifier/challenge, random OAuth state, and ephemeral P-256 JWK.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn begin(endpoints: SyncEndpoints) -> Result<Self, IntegrationError> {
        endpoints.validate()?;
        let pkce = PkceChallenge::generate()?;
        let rng = SystemRandom::new();

        let priv_key = EphemeralPrivateKey::generate(&ECDH_P256, &rng).map_err(|_| {
            IntegrationError::Crypto("failed to generate ephemeral P-256 keypair".into())
        })?;
        let pub_key = priv_key
            .compute_public_key()
            .map_err(|_| IntegrationError::Crypto("failed to compute P-256 public key".into()))?;
        let jwk = P256PublicJwk::from_uncompressed_sec1(pub_key.as_ref())?;
        let jwk_json = serde_json::to_vec(&jwk)
            .map_err(|e| IntegrationError::Crypto(format!("failed to encode keys_jwk: {e}")))?;
        let keys_jwk = B64_URL.encode(jwk_json);

        let mut url = Url::parse(&endpoints.authorization_url)
            .map_err(|e| IntegrationError::Auth(format!("invalid authorization URL: {e}")))?;
        url.query_pairs_mut()
            .append_pair("client_id", &endpoints.client_id)
            .append_pair("redirect_uri", &endpoints.redirect_uri)
            .append_pair("scope", FULL_OAUTH_SCOPE)
            .append_pair("access_type", "offline")
            .append_pair("action", "signin")
            .append_pair("state", &pkce.state)
            .append_pair("code_challenge", &pkce.code_challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("keys_jwk", &keys_jwk);

        Ok(Self {
            endpoints,
            state: pkce.state.clone(),
            code_verifier: pkce.code_verifier.clone(),
            auth_url: url.into(),
            private_key: Arc::new(Mutex::new(Some(priv_key))),
        })
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[must_use]
    pub fn has_private_key(&self) -> bool {
        self.private_key
            .lock()
            .map(|guard| guard.is_some())
            .unwrap_or(false)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn take_private_key(&self) -> Result<EphemeralPrivateKey, IntegrationError> {
        self.private_key
            .lock()
            .map_err(|_| IntegrationError::Crypto("ephemeral key lock poisoned".into()))?
            .take()
            .ok_or_else(|| {
                IntegrationError::Auth(
                    "this sign-in session was already used; start a new sign-in".into(),
                )
            })
    }
}

/// Decrypted `oldsync` scoped key unwrapped from FxA's `keys_jwe`.
#[derive(Clone, PartialEq, Eq)]
pub struct ScopedSyncKey {
    pub kid: String,
    pub k_b64: String,
}

impl Drop for ScopedSyncKey {
    fn drop(&mut self) {
        zeroize_string(&mut self.kid);
        zeroize_string(&mut self.k_b64);
    }
}

impl std::fmt::Debug for ScopedSyncKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScopedSyncKey")
            .field("kid", &self.kid)
            .field("k_b64", &"[REDACTED]")
            .finish()
    }
}

/// Sync 1.5 AES-256-CBC + HMAC-SHA256 encryption key pair (`kSync` or collection bulk key).
#[derive(Clone)]
pub struct KeyBundle {
    pub enc_key: [u8; 32],
    pub hmac_key: [u8; 32],
}

impl Drop for KeyBundle {
    fn drop(&mut self) {
        zeroize_bytes(&mut self.enc_key);
        zeroize_bytes(&mut self.hmac_key);
    }
}

impl std::fmt::Debug for KeyBundle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyBundle")
            .field("enc_key", &"[REDACTED]")
            .field("hmac_key", &"[REDACTED]")
            .finish()
    }
}

impl KeyBundle {
    /// Builds `kSync` directly from the 64-byte URL-safe base64 scoped key `k`
    /// (`enc = k[0..32]`, `hmac = k[32..64]`, matching `mozilla/application-services`).
    pub fn from_scoped_key_b64(k_b64: &str) -> Result<Self, IntegrationError> {
        let mut raw = B64_URL
            .decode(k_b64.trim())
            .or_else(|_| B64_STD.decode(k_b64.trim()))
            .map_err(|e| IntegrationError::Crypto(format!("invalid scoped key base64: {e}")))?;
        if raw.len() != 64 {
            let len = raw.len();
            zeroize_bytes(&mut raw);
            return Err(IntegrationError::Crypto(format!(
                "expected 64-byte kSync scoped key, got {len} bytes"
            )));
        }
        let mut enc_key = [0u8; 32];
        let mut hmac_key = [0u8; 32];
        enc_key.copy_from_slice(&raw[0..32]);
        hmac_key.copy_from_slice(&raw[32..64]);
        zeroize_bytes(&mut raw);
        Ok(Self { enc_key, hmac_key })
    }

    /// Builds a bulk collection `KeyBundle` from `[enc_b64_std, hmac_b64_std]` in `/storage/crypto/keys`.
    pub fn from_bulk_pair(enc_b64: &str, hmac_b64: &str) -> Result<Self, IntegrationError> {
        let mut enc = B64_STD
            .decode(enc_b64.trim())
            .map_err(|e| IntegrationError::Crypto(format!("invalid bulk enc key base64: {e}")))?;
        let mut mac = match B64_STD.decode(hmac_b64.trim()) {
            Ok(m) => m,
            Err(e) => {
                zeroize_bytes(&mut enc);
                return Err(IntegrationError::Crypto(format!(
                    "invalid bulk hmac key base64: {e}"
                )));
            }
        };
        if enc.len() != 32 || mac.len() != 32 {
            let (el, ml) = (enc.len(), mac.len());
            zeroize_bytes(&mut enc);
            zeroize_bytes(&mut mac);
            return Err(IntegrationError::Crypto(format!(
                "expected 32-byte bulk keys, got ({el}, {ml})"
            )));
        }
        let mut enc_key = [0u8; 32];
        let mut hmac_key = [0u8; 32];
        enc_key.copy_from_slice(&enc);
        hmac_key.copy_from_slice(&mac);
        zeroize_bytes(&mut enc);
        zeroize_bytes(&mut mac);
        Ok(Self { enc_key, hmac_key })
    }

    /// Verifies `HMAC-SHA256(hmac_key, ciphertext_b64_utf8)` in constant time and decrypts
    /// AES-256-CBC + PKCS7 payload JSON `{ ciphertext, IV, hmac }`.
    #[cfg(target_arch = "wasm32")]
    pub fn decrypt_bso_payload(&self, _payload_json: &str) -> Result<Vec<u8>, IntegrationError> {
        Err(IntegrationError::UnsupportedPlatform(
            "Firefox Sync BSO encryption is only supported on desktop".into(),
        ))
    }

    /// Verifies `HMAC-SHA256(hmac_key, ciphertext_b64_utf8)` in constant time and decrypts
    /// AES-256-CBC + PKCS7 payload JSON `{ ciphertext, IV, hmac }`.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn decrypt_bso_payload(&self, payload_json: &str) -> Result<Vec<u8>, IntegrationError> {
        #[derive(Deserialize)]
        struct EncryptedPayload {
            ciphertext: String,
            #[serde(rename = "IV")]
            iv: String,
            hmac: String,
        }

        let env: EncryptedPayload = serde_json::from_str(payload_json).map_err(|e| {
            IntegrationError::Crypto(format!("invalid encrypted BSO payload JSON: {e}"))
        })?;

        let expected_mac = hex::decode(env.hmac.trim())
            .map_err(|e| IntegrationError::Crypto(format!("invalid BSO hmac hex: {e}")))?;
        let signing_key = hmac::Key::new(hmac::HMAC_SHA256, &self.hmac_key);
        let computed = hmac::sign(&signing_key, env.ciphertext.as_bytes());
        if expected_mac.len() != computed.as_ref().len()
            || !bool::from(expected_mac.as_slice().ct_eq(computed.as_ref()))
        {
            return Err(IntegrationError::Crypto(
                "BSO HMAC-SHA256 verification failed".into(),
            ));
        }

        let iv_bytes = B64_STD
            .decode(env.iv.trim())
            .map_err(|e| IntegrationError::Crypto(format!("invalid BSO IV base64: {e}")))?;
        if iv_bytes.len() != 16 {
            return Err(IntegrationError::Crypto(format!(
                "expected 16-byte BSO IV, got {}",
                iv_bytes.len()
            )));
        }
        let mut iv_arr = [0u8; 16];
        iv_arr.copy_from_slice(&iv_bytes);

        let mut ct = B64_STD
            .decode(env.ciphertext.trim())
            .map_err(|e| IntegrationError::Crypto(format!("invalid BSO ciphertext base64: {e}")))?;

        let unbound = UnboundCipherKey::new(&AES_256, &self.enc_key)
            .map_err(|_| IntegrationError::Crypto("failed to initialize AES-256 key".into()))?;
        let decryptor = PaddedBlockDecryptingKey::cbc_pkcs7(unbound).map_err(|_| {
            IntegrationError::Crypto("failed to initialize AES-256-CBC decryptor".into())
        })?;
        let ctx = DecryptionContext::Iv128(FixedLength::from(iv_arr));
        let plain = decryptor
            .decrypt(&mut ct, ctx)
            .map_err(|_| IntegrationError::Crypto("AES-256-CBC PKCS7 decryption failed".into()))?;
        Ok(plain.to_vec())
    }

    /// Encrypts plaintext into Sync 1.5 BSO JSON `{ ciphertext, IV, hmac }` (used in tests
    /// and verification harnesses).
    #[cfg(target_arch = "wasm32")]
    pub fn encrypt_bso_payload(&self, _plaintext: &[u8]) -> Result<String, IntegrationError> {
        Err(IntegrationError::UnsupportedPlatform(
            "Firefox Sync BSO encryption is only supported on desktop".into(),
        ))
    }

    /// Encrypts plaintext into Sync 1.5 BSO JSON `{ ciphertext, IV, hmac }` (used in tests
    /// and verification harnesses).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn encrypt_bso_payload(&self, plaintext: &[u8]) -> Result<String, IntegrationError> {
        let rng = SystemRandom::new();
        let mut iv_arr = [0u8; 16];
        rng.fill(&mut iv_arr)
            .map_err(|_| IntegrationError::Crypto("CSPRNG failure generating BSO IV".into()))?;

        let unbound = UnboundCipherKey::new(&AES_256, &self.enc_key)
            .map_err(|_| IntegrationError::Crypto("failed to initialize AES-256 key".into()))?;
        let encryptor = PaddedBlockEncryptingKey::cbc_pkcs7(unbound).map_err(|_| {
            IntegrationError::Crypto("failed to initialize AES-256-CBC encryptor".into())
        })?;
        let mut buf = plaintext.to_vec();
        let _ = encryptor
            .less_safe_encrypt(
                &mut buf,
                EncryptionContext::Iv128(FixedLength::from(iv_arr)),
            )
            .map_err(|_| IntegrationError::Crypto("AES-256-CBC encryption failed".into()))?;

        let ciphertext = B64_STD.encode(&buf);
        let signing_key = hmac::Key::new(hmac::HMAC_SHA256, &self.hmac_key);
        let tag = hmac::sign(&signing_key, ciphertext.as_bytes());
        let env = serde_json::json!({
            "ciphertext": ciphertext,
            "IV": B64_STD.encode(iv_arr),
            "hmac": hex::encode(tag.as_ref()),
        });
        Ok(env.to_string())
    }
}

/// RFC 7518 §4.6.2 Concat KDF (NIST SP 800-56A, SHA-256) deriving a 256-bit `A256GCM` CEK
/// from the P-256 ECDH shared secret `z` and optional `PartyUInfo` (`apu`) / `PartyVInfo` (`apv`).
#[cfg(not(target_arch = "wasm32"))]
fn concat_kdf_a256gcm(z: &[u8], apu: &[u8], apv: &[u8]) -> [u8; 32] {
    let alg = b"A256GCM";
    let mut ctx = digest::Context::new(&SHA256);
    ctx.update(&1u32.to_be_bytes());
    ctx.update(z);
    ctx.update(&(alg.len() as u32).to_be_bytes());
    ctx.update(alg);
    ctx.update(&(apu.len() as u32).to_be_bytes());
    ctx.update(apu);
    ctx.update(&(apv.len() as u32).to_be_bytes());
    ctx.update(apv);
    ctx.update(&256u32.to_be_bytes());
    let d = ctx.finish();
    let mut cek = [0u8; 32];
    cek.copy_from_slice(d.as_ref());
    cek
}

#[cfg(not(target_arch = "wasm32"))]
fn decode_optional_jwe_party_info(
    raw: Option<&str>,
    field: &str,
) -> Result<Vec<u8>, IntegrationError> {
    let Some(val) = raw else {
        return Ok(Vec::new());
    };
    let decoded = B64_URL
        .decode(val)
        .map_err(|e| IntegrationError::Crypto(format!("invalid JWE `{field}` base64: {e}")))?;
    if u32::try_from(decoded.len()).is_err() {
        return Err(IntegrationError::Crypto(format!(
            "JWE `{field}` exceeds maximum length"
        )));
    }
    Ok(decoded)
}

/// Decrypts Mozilla Accounts `keys_jwe` (`ECDH-ES` + `A256GCM`) and extracts the `oldsync` scoped key.
#[cfg(not(target_arch = "wasm32"))]
pub fn decrypt_keys_jwe(
    jwe: &str,
    private_key: EphemeralPrivateKey,
) -> Result<ScopedSyncKey, IntegrationError> {
    let parts: Vec<&str> = jwe.trim().split('.').collect();
    if parts.len() != 5 {
        return Err(IntegrationError::Crypto(format!(
            "invalid compact JWE: expected 5 dot-separated parts, got {}",
            parts.len()
        )));
    }
    let (protected_b64, enc_key_b64, iv_b64, ct_b64, tag_b64) =
        (parts[0], parts[1], parts[2], parts[3], parts[4]);
    if !enc_key_b64.is_empty() {
        return Err(IntegrationError::Crypto(
            "JWE encrypted key must be empty for ECDH-ES".into(),
        ));
    }

    #[derive(Deserialize)]
    struct JweHeader {
        alg: String,
        enc: String,
        epk: P256PublicJwk,
        #[serde(default)]
        apu: Option<String>,
        #[serde(default)]
        apv: Option<String>,
    }

    let header_bytes = B64_URL.decode(protected_b64).map_err(|e| {
        IntegrationError::Crypto(format!("invalid JWE protected header base64: {e}"))
    })?;
    let header: JweHeader = serde_json::from_slice(&header_bytes)
        .map_err(|e| IntegrationError::Crypto(format!("invalid JWE header JSON: {e}")))?;
    if header.alg != "ECDH-ES" || header.enc != "A256GCM" {
        return Err(IntegrationError::Crypto(format!(
            "unsupported JWE alg/enc: {}/{}",
            header.alg, header.enc
        )));
    }
    let apu = decode_optional_jwe_party_info(header.apu.as_deref(), "apu")?;
    let apv = decode_optional_jwe_party_info(header.apv.as_deref(), "apv")?;
    let peer_uncompressed = header.epk.to_uncompressed_sec1()?;
    let peer_pub = UnparsedPublicKey::new(&ECDH_P256, peer_uncompressed);
    let mut cek = agreement::agree_ephemeral(
        private_key,
        peer_pub,
        IntegrationError::Crypto("ECDH failed".into()),
        |z| Ok(concat_kdf_a256gcm(z, &apu, &apv)),
    )?;

    let iv = B64_URL
        .decode(iv_b64)
        .map_err(|e| IntegrationError::Crypto(format!("invalid JWE IV base64: {e}")))?;
    let mut ct_and_tag = B64_URL
        .decode(ct_b64)
        .map_err(|e| IntegrationError::Crypto(format!("invalid JWE ciphertext base64: {e}")))?;
    let mut tag = B64_URL
        .decode(tag_b64)
        .map_err(|e| IntegrationError::Crypto(format!("invalid JWE tag base64: {e}")))?;
    if tag.len() != AES_256_GCM.tag_len() {
        let got = tag.len();
        zeroize_bytes(&mut cek);
        zeroize_bytes(&mut ct_and_tag);
        zeroize_bytes(&mut tag);
        return Err(IntegrationError::Crypto(format!(
            "expected {}-byte JWE GCM tag, got {got}",
            AES_256_GCM.tag_len()
        )));
    }
    ct_and_tag.extend_from_slice(&tag);
    zeroize_bytes(&mut tag);

    let parse_res = (|| -> Result<ScopedSyncKey, IntegrationError> {
        let nonce = Nonce::try_assume_unique_for_key(&iv)
            .map_err(|_| IntegrationError::Crypto("invalid 96-bit AES-GCM nonce".into()))?;
        let aead_key = LessSafeKey::new(
            UnboundKey::new(&AES_256_GCM, &cek)
                .map_err(|_| IntegrationError::Crypto("failed to bind AES-256-GCM key".into()))?,
        );
        let plaintext = aead_key
            .open_in_place(nonce, Aad::from(protected_b64.as_bytes()), &mut ct_and_tag)
            .map_err(|_| {
                IntegrationError::Crypto("keys_jwe AES-256-GCM decryption failed".into())
            })?;

        let bundle: HashMap<String, serde_json::Value> = serde_json::from_slice(plaintext)
            .map_err(|e| {
                IntegrationError::Crypto(format_redacted_json_error(
                    "invalid decrypted keys_jwe JSON",
                    &e,
                ))
            })?;
        let oldsync = bundle.get(OLDSYNC_SCOPE).ok_or_else(|| {
            IntegrationError::Crypto(format!("keys_jwe missing `{OLDSYNC_SCOPE}` entry"))
        })?;
        let kid = oldsync
            .get("kid")
            .and_then(|v| v.as_str())
            .ok_or_else(|| IntegrationError::Crypto("oldsync key missing `kid`".into()))?
            .to_owned();
        let k_b64 = oldsync
            .get("k")
            .and_then(|v| v.as_str())
            .ok_or_else(|| IntegrationError::Crypto("oldsync key missing `k`".into()))?
            .to_owned();

        let _ = KeyBundle::from_scoped_key_b64(&k_b64)?;
        Ok(ScopedSyncKey { kid, k_b64 })
    })();

    zeroize_bytes(&mut cek);
    zeroize_bytes(&mut ct_and_tag);
    parse_res
}

/// Encrypts a scoped-key JSON payload into a valid compact `ECDH-ES` + `A256GCM` JWE
/// targeting `recipient_jwk_b64url` (for deterministic end-to-end crypto tests).
#[cfg(not(target_arch = "wasm32"))]
pub fn encrypt_keys_jwe_for_test(
    recipient_jwk_b64url: &str,
    kid: &str,
    k_b64: &str,
) -> Result<String, IntegrationError> {
    let rng = SystemRandom::new();
    let jwk_bytes = B64_URL
        .decode(recipient_jwk_b64url)
        .map_err(|e| IntegrationError::Crypto(format!("invalid recipient keys_jwk: {e}")))?;
    let recipient_jwk: P256PublicJwk = serde_json::from_slice(&jwk_bytes)
        .map_err(|e| IntegrationError::Crypto(format!("invalid recipient JWK JSON: {e}")))?;
    let rec_pub = recipient_jwk.to_uncompressed_sec1()?;

    let ephem_priv = EphemeralPrivateKey::generate(&ECDH_P256, &rng)
        .map_err(|_| IntegrationError::Crypto("ephemeral keygen failed".into()))?;
    let ephem_pub = ephem_priv
        .compute_public_key()
        .map_err(|_| IntegrationError::Crypto("ephemeral pubkey failed".into()))?;
    let ephem_jwk = P256PublicJwk::from_uncompressed_sec1(ephem_pub.as_ref())?;

    let header_json = serde_json::json!({
        "alg": "ECDH-ES",
        "enc": "A256GCM",
        "epk": ephem_jwk,
    })
    .to_string();
    let protected_b64 = B64_URL.encode(header_json.as_bytes());

    let cek = agreement::agree_ephemeral(
        ephem_priv,
        UnparsedPublicKey::new(&ECDH_P256, rec_pub),
        IntegrationError::Crypto("test ECDH failed".into()),
        |z| Ok(concat_kdf_a256gcm(z, &[], &[])),
    )?;

    let mut iv = [0u8; 12];
    rng.fill(&mut iv)
        .map_err(|_| IntegrationError::Crypto("test IV gen failed".into()))?;
    let payload = serde_json::json!({
        OLDSYNC_SCOPE: {
            "kty": "oct",
            "scope": OLDSYNC_SCOPE,
            "k": k_b64,
            "kid": kid,
        }
    })
    .to_string();

    let mut in_out = payload.into_bytes();
    let aead_key = LessSafeKey::new(
        UnboundKey::new(&AES_256_GCM, &cek)
            .map_err(|_| IntegrationError::Crypto("bind test GCM key failed".into()))?,
    );
    let tag = aead_key
        .seal_in_place_separate_tag(
            Nonce::assume_unique_for_key(iv),
            Aad::from(protected_b64.as_bytes()),
            &mut in_out,
        )
        .map_err(|_| IntegrationError::Crypto("test GCM seal failed".into()))?;

    Ok(format!(
        "{protected_b64}..{}.{}.{}",
        B64_URL.encode(iv),
        B64_URL.encode(&in_out),
        B64_URL.encode(tag.as_ref())
    ))
}

/// Hawk v1 credentials (`id` and shared HMAC `key`) for Firefox Sync 1.5 requests.
#[derive(Clone, Copy)]
pub struct HawkCredentials<'a> {
    pub id: &'a str,
    pub key: &'a str,
}

impl std::fmt::Debug for HawkCredentials<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HawkCredentials")
            .field("id", &self.id)
            .field("key", &"[REDACTED]")
            .finish()
    }
}

/// Builds a Hawk v1 SHA-256 `Authorization` header for Firefox Sync 1.5 requests.
#[cfg(target_arch = "wasm32")]
pub fn build_hawk_header(
    _method: &str,
    _url: &Url,
    _creds: HawkCredentials<'_>,
    _ts_secs: u64,
    _nonce: &str,
) -> Result<String, IntegrationError> {
    Err(IntegrationError::UnsupportedPlatform(
        "Firefox Sync HAWK signing is only supported on desktop".into(),
    ))
}

/// Builds a Hawk v1 SHA-256 `Authorization` header for Firefox Sync 1.5 requests.
#[cfg(not(target_arch = "wasm32"))]
pub fn build_hawk_header(
    method: &str,
    url: &Url,
    creds: HawkCredentials<'_>,
    ts_secs: u64,
    nonce: &str,
) -> Result<String, IntegrationError> {
    if creds.id.is_empty()
        || creds
            .id
            .bytes()
            .any(|b| b == b'"' || b == b'\\' || b < 0x20 || b == 0x7F)
    {
        return Err(IntegrationError::Auth(
            "Sync HAWK credential id contains invalid characters".into(),
        ));
    }
    let host = url
        .host_str()
        .ok_or_else(|| IntegrationError::Http("Sync URL missing host".into()))?;
    let port = url
        .port_or_known_default()
        .ok_or_else(|| IntegrationError::Http("Sync URL missing port".into()))?;
    let mut resource = url.path().to_owned();
    if let Some(q) = url.query() {
        resource.push('?');
        resource.push_str(q);
    }
    let normalized = format!(
        "hawk.1.header\n{ts_secs}\n{nonce}\n{}\n{resource}\n{host}\n{port}\n\n\n",
        method.to_ascii_uppercase()
    );
    let key = hmac::Key::new(hmac::HMAC_SHA256, creds.key.as_bytes());
    let sig = hmac::sign(&key, normalized.as_bytes());
    let mac = B64_STD.encode(sig.as_ref());
    Ok(format!(
        "Hawk id=\"{}\", ts=\"{ts_secs}\", nonce=\"{nonce}\", mac=\"{mac}\"",
        creds.id
    ))
}

/// Decrypted batch returned by one cloud sync pass over `/storage/bookmarks` and `/storage/history`.
#[derive(Debug, Clone, Default)]
pub struct CloudSyncBatch {
    pub bookmarks: Vec<RawFirefoxBookmark>,
    pub history: Vec<RawHistoryEntry>,
}

/// Exchanges the OAuth authorization code + PKCE verifier for a persistent `FirefoxSyncCredentials`.
#[cfg(target_arch = "wasm32")]
pub async fn exchange_code_for_credentials(
    _client: &reqwest::Client,
    _pending: &PendingFxAuth,
    _redirect_or_code: &str,
) -> Result<FirefoxSyncCredentials, IntegrationError> {
    Err(IntegrationError::UnsupportedPlatform(
        "Firefox Sync cloud sync is only supported on desktop".into(),
    ))
}

/// Exchanges the OAuth authorization code + PKCE verifier for a persistent `FirefoxSyncCredentials`.
#[cfg(not(target_arch = "wasm32"))]
pub async fn exchange_code_for_credentials(
    client: &reqwest::Client,
    pending: &PendingFxAuth,
    redirect_or_code: &str,
) -> Result<FirefoxSyncCredentials, IntegrationError> {
    pending.endpoints.validate()?;
    if !pending.has_private_key() {
        return Err(IntegrationError::Auth(
            "this sign-in session was already used; start a new sign-in".into(),
        ));
    }
    let code = match parse_oauth_redirect(redirect_or_code)? {
        OAuthRedirectInput::RedirectUrl { url, code, state } => {
            if !ct_eq_str(&state, &pending.state) {
                return Err(IntegrationError::Auth(
                    "OAuth state mismatch; start sign-in again".into(),
                ));
            }
            let expected_redirect = Url::parse(&pending.endpoints.redirect_uri)
                .map_err(|e| IntegrationError::Protocol(format!("invalid redirect_uri: {e}")))?;
            if url.origin() != expected_redirect.origin()
                || url.path().trim_end_matches('/')
                    != expected_redirect.path().trim_end_matches('/')
            {
                return Err(IntegrationError::Auth(
                    "redirect URL origin or path did not match expected FxA redirect URI".into(),
                ));
            }
            code
        }
        OAuthRedirectInput::BareCode(code) => code,
    };

    let mut body = serde_json::json!({
        "client_id": pending.endpoints.client_id,
        "grant_type": "authorization_code",
        "code": code,
        "code_verifier": pending.code_verifier,
    })
    .to_string();

    let send_res = client
        .post(&pending.endpoints.token_url)
        .header(CONTENT_TYPE, "application/json")
        .body(body.clone())
        .send()
        .await;
    zeroize_string(&mut body);
    let resp = send_res
        .map_err(|e| IntegrationError::Http(format!("FxA token exchange failed: {e}")))?;

    let status = resp.status();
    if status.is_redirection() {
        return Err(IntegrationError::Protocol(format!(
            "FxA token exchange returned forbidden redirect (HTTP {status})"
        )));
    }
    let mut text = read_bounded_text(
        resp,
        MAX_METADATA_AND_TOKEN_BYTES,
        "FxA token response",
    )
    .await?;
    if !status.is_success() {
        let msg = format_http_error("Mozilla Accounts rejected code", status, text.as_bytes());
        zeroize_string(&mut text);
        return Err(IntegrationError::Auth(msg));
    }

    #[derive(Deserialize)]
    struct TokenResp {
        access_token: String,
        refresh_token: Option<String>,
        keys_jwe: Option<String>,
    }

    let tok_res = serde_json::from_str::<TokenResp>(&text).map_err(|e| {
        IntegrationError::Auth(format_redacted_json_error("invalid FxA token JSON", &e))
    });
    zeroize_string(&mut text);
    let mut tok = tok_res?;
    let refresh_token = tok.refresh_token.take().ok_or_else(|| {
        IntegrationError::Auth("FxA response did not include a refresh_token".into())
    })?;
    let keys_jwe = tok
        .keys_jwe
        .take()
        .ok_or_else(|| IntegrationError::Auth("FxA response did not include `keys_jwe`".into()))?;

    let private_key = pending.take_private_key()?;
    let scoped = decrypt_keys_jwe(&keys_jwe, private_key)?;
    let email = fetch_fxa_email(client, &pending.endpoints.profile_url, &tok.access_token).await;
    zeroize_string(&mut tok.access_token);

    Ok(FirefoxSyncCredentials {
        email,
        refresh_token,
        kid: scoped.kid.clone(),
        k_b64: scoped.k_b64.clone(),
        last_history_modified: None,
        last_bookmarks_modified: None,
        endpoints: pending.endpoints.clone(),
    })
}

#[cfg(not(target_arch = "wasm32"))]
async fn fetch_fxa_email(
    client: &reqwest::Client,
    profile_url: &str,
    access_token: &str,
) -> Option<String> {
    let resp = client
        .get(profile_url)
        .bearer_auth(access_token)
        .send()
        .await
        .ok()?;
    if resp.status().is_redirection() || !resp.status().is_success() {
        return None;
    }
    let body = read_bounded_text(resp, MAX_METADATA_AND_TOKEN_BYTES, "FxA profile")
        .await
        .ok()?;
    let v: serde_json::Value = serde_json::from_str(&body).ok()?;
    v.get("email").and_then(|e| e.as_str()).map(str::to_owned)
}

/// Revokes a stored FxA refresh token on disconnect (best-effort).
pub async fn revoke_refresh_token(
    client: &reqwest::Client,
    creds: &FirefoxSyncCredentials,
) -> Result<(), IntegrationError> {
    creds.endpoints.validate()?;
    let mut body = serde_json::json!({
        "client_id": creds.endpoints.client_id,
        "refresh_token": creds.refresh_token,
    })
    .to_string();
    let _ = client
        .post(&creds.endpoints.revocation_url)
        .header(CONTENT_TYPE, "application/json")
        .body(body.clone())
        .send()
        .await;
    zeroize_string(&mut body);
    Ok(())
}

/// Performs one full or incremental Sync 1.5 pull of `/storage/bookmarks` and `/storage/history`.
#[cfg(target_arch = "wasm32")]
pub async fn sync_cloud_collections(
    _client: &reqwest::Client,
    _creds: &mut FirefoxSyncCredentials,
) -> Result<CloudSyncBatch, IntegrationError> {
    Err(IntegrationError::UnsupportedPlatform(
        "Firefox Sync cloud sync is only supported on desktop".into(),
    ))
}

/// Performs one full or incremental Sync 1.5 pull of `/storage/bookmarks` and `/storage/history`.
#[cfg(not(target_arch = "wasm32"))]
pub async fn sync_cloud_collections(
    client: &reqwest::Client,
    creds: &mut FirefoxSyncCredentials,
) -> Result<CloudSyncBatch, IntegrationError> {
    creds.endpoints.validate()?;
    let mut access_token = refresh_fxa_access_token(client, creds).await?;
    let sync_tok_res = fetch_sync_token(client, creds, &access_token).await;
    zeroize_string(&mut access_token);
    let sync_tok = sync_tok_res?;

    let _ = validate_endpoint_url(
        &sync_tok.api_endpoint,
        "Sync Token Server api_endpoint",
        creds.endpoints.endpoint_policy,
        false,
    )?;
    let api_base = sync_tok.api_endpoint.trim().trim_end_matches('/');

    let hawk_creds = HawkCredentials {
        id: &sync_tok.id,
        key: &sync_tok.key,
    };
    let (bookmarks_bundle, history_bundle) =
        fetch_collection_key_bundles(client, api_base, &creds.k_b64, hawk_creds).await?;

    let (bm_bsos, bm_ts) = fetch_collection_bsos(
        client,
        api_base,
        "bookmarks",
        creds.last_bookmarks_modified,
        hawk_creds,
    )
    .await?;
    let bookmarks = decrypt_bookmarks_collection(&bm_bsos, &bookmarks_bundle);
    if let Some(ts) = bm_ts {
        creds.last_bookmarks_modified = Some(ts);
    }

    let (hist_bsos, hist_ts) = fetch_collection_bsos(
        client,
        api_base,
        "history",
        creds.last_history_modified,
        hawk_creds,
    )
    .await?;
    let history = decrypt_history_collection(&hist_bsos, &history_bundle);
    if let Some(ts) = hist_ts {
        creds.last_history_modified = Some(ts);
    }

    Ok(CloudSyncBatch { bookmarks, history })
}

#[cfg(not(target_arch = "wasm32"))]
mod cloud_sync_impl {
    use super::*;

#[derive(Deserialize)]
pub(super) struct SyncToken {
    pub(super) id: String,
    pub(super) key: String,
    pub(super) api_endpoint: String,
}

impl Drop for SyncToken {
    fn drop(&mut self) {
        zeroize_string(&mut self.id);
        zeroize_string(&mut self.key);
    }
}

pub(super) async fn refresh_fxa_access_token(
    client: &reqwest::Client,
    creds: &FirefoxSyncCredentials,
) -> Result<String, IntegrationError> {
    let mut refresh_body = serde_json::json!({
        "client_id": creds.endpoints.client_id,
        "grant_type": "refresh_token",
        "refresh_token": creds.refresh_token,
        "scope": FULL_OAUTH_SCOPE,
    })
    .to_string();
    let send_res = client
        .post(&creds.endpoints.token_url)
        .header(CONTENT_TYPE, "application/json")
        .body(refresh_body.clone())
        .send()
        .await;
    zeroize_string(&mut refresh_body);
    let tok_resp = send_res
        .map_err(|e| IntegrationError::Http(format!("FxA token refresh failed: {e}")))?;
    let tok_status = tok_resp.status();
    if tok_status.is_redirection() {
        return Err(IntegrationError::Protocol(format!(
            "FxA token refresh returned forbidden redirect (HTTP {tok_status})"
        )));
    }
    let mut tok_text = read_bounded_text(
        tok_resp,
        MAX_METADATA_AND_TOKEN_BYTES,
        "FxA refresh response",
    )
    .await?;
    if !tok_status.is_success() {
        let msg = format_http_error("FxA refresh failed", tok_status, tok_text.as_bytes());
        zeroize_string(&mut tok_text);
        return Err(IntegrationError::Auth(msg));
    }
    let tok_json_res = serde_json::from_str::<serde_json::Value>(&tok_text).map_err(|e| {
        IntegrationError::Auth(format_redacted_json_error("invalid refresh JSON", &e))
    });
    zeroize_string(&mut tok_text);
    let tok_json = tok_json_res?;
    tok_json
        .get("access_token")
        .and_then(|v| v.as_str())
        .map(str::to_owned)
        .ok_or_else(|| IntegrationError::Auth("refresh response missing access_token".into()))
}

pub(super) async fn fetch_sync_token(
    client: &reqwest::Client,
    creds: &FirefoxSyncCredentials,
    access_token: &str,
) -> Result<SyncToken, IntegrationError> {
    let ts_resp = client
        .get(&creds.endpoints.tokenserver_url)
        .bearer_auth(access_token)
        .header("X-KeyID", &creds.kid)
        .send()
        .await
        .map_err(|e| IntegrationError::Http(format!("Token Server request failed: {e}")))?;
    let ts_status = ts_resp.status();
    if ts_status.is_redirection() {
        return Err(IntegrationError::Protocol(format!(
            "Sync Token Server returned forbidden redirect (HTTP {ts_status})"
        )));
    }
    let mut ts_text = read_bounded_text(
        ts_resp,
        MAX_METADATA_AND_TOKEN_BYTES,
        "Token Server response",
    )
    .await?;
    if !ts_status.is_success() {
        let msg = format_http_error("Sync Token Server error", ts_status, ts_text.as_bytes());
        zeroize_string(&mut ts_text);
        return Err(IntegrationError::Auth(msg));
    }
    let parsed = serde_json::from_str::<SyncToken>(&ts_text).map_err(|e| {
        IntegrationError::Auth(format_redacted_json_error("invalid Token Server JSON", &e))
    });
    zeroize_string(&mut ts_text);
    parsed
}

pub(super) async fn fetch_collection_key_bundles(
    client: &reqwest::Client,
    api_base: &str,
    k_b64: &str,
    hawk_creds: HawkCredentials<'_>,
) -> Result<(KeyBundle, KeyBundle), IntegrationError> {
    let k_sync = KeyBundle::from_scoped_key_b64(k_b64)?;
    let crypto_keys_url = Url::parse(&format!("{api_base}/storage/crypto/keys"))
        .map_err(|e| IntegrationError::Http(format!("invalid crypto/keys URL: {e}")))?;
    let (keys_body, _) = match hawk_get(
        client,
        &crypto_keys_url,
        hawk_creds,
        None,
        MAX_METADATA_AND_TOKEN_BYTES,
    )
    .await?
    {
        HawkGetOutcome::Ok(body, headers) => (body, headers),
        HawkGetOutcome::NotFound => {
            return Err(IntegrationError::Auth(
                "Firefox Sync account has no initialized crypto/keys record yet; open Firefox Sync on a signed-in browser first".into(),
            ));
        }
    };

    #[derive(Deserialize)]
    struct RawBso {
        payload: String,
    }
    let keys_bso: RawBso = serde_json::from_str(&keys_body)
        .map_err(|e| IntegrationError::Crypto(format!("invalid crypto/keys BSO JSON: {e}")))?;
    let mut keys_plain = k_sync.decrypt_bso_payload(&keys_bso.payload)?;

    #[derive(Deserialize)]
    struct CryptoKeysRecord {
        default: [String; 2],
        #[serde(default)]
        collections: HashMap<String, [String; 2]>,
    }
    let ck_res = serde_json::from_slice::<CryptoKeysRecord>(&keys_plain).map_err(|e| {
        IntegrationError::Crypto(format_redacted_json_error(
            "invalid decrypted crypto/keys JSON",
            &e,
        ))
    });
    zeroize_bytes(&mut keys_plain);
    let mut ck = ck_res?;

    let default_bundle = KeyBundle::from_bulk_pair(&ck.default[0], &ck.default[1]);
    let bundles_res = (|| -> Result<(KeyBundle, KeyBundle), IntegrationError> {
        let def = default_bundle?;
        let history_bundle = match ck.collections.get("history") {
            Some([e, h]) => KeyBundle::from_bulk_pair(e, h)?,
            None => def.clone(),
        };
        let bookmarks_bundle = match ck.collections.get("bookmarks") {
            Some([e, h]) => KeyBundle::from_bulk_pair(e, h)?,
            None => def,
        };
        Ok((bookmarks_bundle, history_bundle))
    })();
    for key_str in &mut ck.default {
        zeroize_string(key_str);
    }
    for pair in ck.collections.values_mut() {
        zeroize_string(&mut pair[0]);
        zeroize_string(&mut pair[1]);
    }
    bundles_res
}

#[derive(Deserialize)]
pub(super) struct CollectionBso {
    payload: String,
}

enum HawkGetOutcome {
    Ok(String, reqwest::header::HeaderMap),
    NotFound,
}

async fn send_hawk_get_once(
    client: &reqwest::Client,
    url: &Url,
    creds: HawkCredentials<'_>,
    if_unmodified_since: Option<&str>,
    ts: u64,
) -> Result<(reqwest::StatusCode, reqwest::header::HeaderMap, reqwest::Response), IntegrationError> {
    let rng = SystemRandom::new();
    let mut nonce_bytes = [0u8; 6];
    rng.fill(&mut nonce_bytes)
        .map_err(|_| IntegrationError::Crypto("CSPRNG failure for HAWK nonce".into()))?;
    let nonce = hex::encode(nonce_bytes);
    let auth = build_hawk_header("GET", url, creds, ts, &nonce)?;

    let mut req = client
        .get(url.as_str())
        .header("Authorization", auth)
        .header("Accept", "application/json");
    if let Some(unmod) = if_unmodified_since {
        req = req.header("X-If-Unmodified-Since", unmod);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| IntegrationError::Http(format!("Sync storage GET failed: {e}")))?;

    let status = resp.status();
    if status.is_redirection() {
        return Err(IntegrationError::Protocol(format!(
            "Sync storage GET returned forbidden redirect (HTTP {status})"
        )));
    }
    let headers = resp.headers().clone();
    Ok((status, headers, resp))
}

async fn hawk_get(
    client: &reqwest::Client,
    url: &Url,
    creds: HawkCredentials<'_>,
    if_unmodified_since: Option<&str>,
    max_bytes: usize,
) -> Result<HawkGetOutcome, IntegrationError> {
    let local_ts = Utc::now().timestamp().max(0) as u64;
    let (mut status, mut headers, mut resp) =
        send_hawk_get_once(client, url, creds, if_unmodified_since, local_ts).await?;

    // Single clock-skew retry if server returned 401 with an x-weave-timestamp differing by >30s.
    if status == reqwest::StatusCode::UNAUTHORIZED
        && let Some(server_ts) = headers
            .get("x-weave-timestamp")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<f64>().ok())
            .filter(|&t| t.is_finite() && t > 0.0)
            .map(|t| t.round() as u64)
        && server_ts.abs_diff(local_ts) > 30
    {
        (status, headers, resp) =
            send_hawk_get_once(client, url, creds, if_unmodified_since, server_ts).await?;
    }

    let body = read_bounded_text(resp, max_bytes, "Sync storage response").await?;
    if status == reqwest::StatusCode::NOT_FOUND {
        return Ok(HawkGetOutcome::NotFound);
    }
    if !status.is_success() {
        return Err(IntegrationError::Http(format_http_error(
            "Sync storage error",
            status,
            body.as_bytes(),
        )));
    }
    Ok(HawkGetOutcome::Ok(body, headers))
}

pub(super) async fn fetch_collection_bsos(
    client: &reqwest::Client,
    api_base: &str,
    collection: &str,
    newer: Option<f64>,
    creds: HawkCredentials<'_>,
) -> Result<(Vec<CollectionBso>, Option<f64>), IntegrationError> {
    const MAX_PAGES: usize = 50;
    let mut all = Vec::new();
    let mut next_offset: Option<String> = None;
    let mut seen_offsets = std::collections::HashSet::new();
    let mut latest_ts: Option<f64> = newer;
    let mut page1_ts_header: Option<String> = None;
    let mut completed_naturally = false;

    for _ in 0..MAX_PAGES {
        let mut url = Url::parse(&format!("{api_base}/storage/{collection}"))
            .map_err(|e| IntegrationError::Http(format!("invalid collection URL: {e}")))?;
        {
            let mut qp = url.query_pairs_mut();
            qp.append_pair("full", "1");
            qp.append_pair("limit", "1000");
            if let Some(n) = newer {
                qp.append_pair("newer", &format!("{n:.2}"));
            }
            if let Some(ref off) = next_offset {
                qp.append_pair("offset", off);
            }
        }

        let (body, headers) = match hawk_get(
            client,
            &url,
            creds,
            page1_ts_header.as_deref(),
            MAX_SYNC_STORAGE_PAGE_BYTES,
        )
        .await?
        {
            HawkGetOutcome::Ok(body, headers) => (body, headers),
            HawkGetOutcome::NotFound => {
                completed_naturally = true;
                break;
            }
        };
        if let Some(raw_ts) = headers.get("x-weave-timestamp").and_then(|v| v.to_str().ok()) {
            let trimmed_ts = raw_ts.trim();
            if page1_ts_header.is_none() && !trimmed_ts.is_empty() {
                page1_ts_header = Some(trimmed_ts.to_owned());
            }
            if let Ok(ts_val) = trimmed_ts.parse::<f64>() {
                latest_ts = Some(latest_ts.map_or(ts_val, |prev| prev.max(ts_val)));
            }
        }

        let page: Vec<CollectionBso> = serde_json::from_str(&body).map_err(|e| {
            IntegrationError::Crypto(format!("invalid {collection} BSO list JSON: {e}"))
        })?;
        all.extend(page);

        next_offset = headers
            .get("x-weave-next-offset")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        match next_offset {
            None => {
                completed_naturally = true;
                break;
            }
            Some(ref off) if !seen_offsets.insert(off.clone()) => {
                // Server repeated an offset token; abort pagination without advancing cursor.
                break;
            }
            Some(_) => {}
        }
    }

    // Only advance `last_*_modified` when pagination drained all pages naturally.
    let next_cursor = if completed_naturally { latest_ts } else { newer };
    Ok((all, next_cursor))
}

pub(super) fn decrypt_history_collection(bsos: &[CollectionBso], bundle: &KeyBundle) -> Vec<RawHistoryEntry> {
    #[derive(Deserialize)]
    struct SyncVisit {
        #[serde(default)]
        date: i64,
        #[serde(rename = "type", default)]
        kind: u8,
    }
    #[derive(Deserialize)]
    struct SyncHistoryPayload {
        #[serde(default)]
        deleted: bool,
        #[serde(rename = "histUri", default)]
        hist_uri: String,
        #[serde(default)]
        title: String,
        #[serde(default)]
        visits: Vec<SyncVisit>,
    }

    let now_secs = Utc::now().timestamp();
    let mut out = Vec::new();
    for bso in bsos {
        let Ok(plain) = bundle.decrypt_bso_payload(&bso.payload) else {
            continue;
        };
        let Ok(rec) = serde_json::from_slice::<SyncHistoryPayload>(&plain) else {
            continue;
        };
        if rec.deleted || rec.hist_uri.is_empty() {
            continue;
        }
        let visit_count = rec.visits.len().max(1) as u32;
        let last_visit_secs = rec
            .visits
            .iter()
            .map(|v| v.date / 1_000_000)
            .max()
            .unwrap_or(now_secs);
        let visit_types: Vec<u8> = rec.visits.iter().map(|v| v.kind).collect();
        let frecency = compute_frecency(visit_count, last_visit_secs, now_secs, false);

        out.push(RawHistoryEntry {
            url: rec.hist_uri,
            title: rec.title,
            visit_count,
            last_visit_secs,
            frecency,
            hidden: false,
            visit_types,
        });
    }
    out
}

pub(super) fn decrypt_bookmarks_collection(
    bsos: &[CollectionBso],
    bundle: &KeyBundle,
) -> Vec<RawFirefoxBookmark> {
    #[derive(Deserialize)]
    struct SyncBookmarkPayload {
        #[serde(default)]
        deleted: bool,
        #[serde(rename = "type", default)]
        kind: String,
        #[serde(default)]
        title: String,
        #[serde(rename = "bmkUri", default)]
        bmk_uri: String,
        #[serde(rename = "parentName", default)]
        parent_name: String,
        #[serde(default)]
        tags: Vec<String>,
        #[serde(rename = "dateAdded", default)]
        date_added: i64,
    }

    let mut out = Vec::new();
    for bso in bsos {
        let Ok(plain) = bundle.decrypt_bso_payload(&bso.payload) else {
            continue;
        };
        let Ok(rec) = serde_json::from_slice::<SyncBookmarkPayload>(&plain) else {
            continue;
        };
        if rec.deleted || rec.kind != "bookmark" || rec.bmk_uri.is_empty() {
            continue;
        }
        if !rec.bmk_uri.starts_with("http://") && !rec.bmk_uri.starts_with("https://") {
            continue;
        }
        let title = if rec.title.trim().is_empty() {
            rec.bmk_uri.clone()
        } else {
            rec.title.trim().to_owned()
        };
        let folder = match rec.parent_name.trim() {
            "" | "Bookmarks Menu" | "Other Bookmarks" | "menu" | "unfiled" => String::new(),
            other => other.to_owned(),
        };
        let date_added_secs = if rec.date_added > 1_000_000_000_000 {
            rec.date_added / 1_000
        } else {
            rec.date_added
        };

        out.push(RawFirefoxBookmark {
            title,
            url: rec.bmk_uri,
            folder,
            tags: rec.tags,
            date_added_secs,
        });
    }
    out
}
}
#[cfg(not(target_arch = "wasm32"))]
use cloud_sync_impl::{
    decrypt_bookmarks_collection, decrypt_history_collection, fetch_collection_bsos,
    fetch_collection_key_bundles, fetch_sync_token, refresh_fxa_access_token,
};
