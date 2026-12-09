//! Direct Mozilla Firefox Sync 1.5 cloud client (Mozilla Accounts OAuth 2.0 PKCE +
//! `keys_jwk`/`keys_jwe` ECDH-ES A256GCM + Token Server `X-KeyID` + Sync Storage 1.5
//! HAWK + AES-256-CBC/HMAC-SHA256 BSO decryption of `/storage/history` and `/storage/bookmarks`).
//!
//! Works completely standalone without requiring a local Firefox or Zen installation.

use crate::filter::compute_frecency;
use crate::model::{CiteError, RawFirefoxBookmark, RawHistoryEntry};
use aws_lc_rs::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use aws_lc_rs::agreement::{self, ECDH_P256, EphemeralPrivateKey, UnparsedPublicKey};
use aws_lc_rs::cipher::{
    AES_256, DecryptionContext, EncryptionContext, PaddedBlockDecryptingKey,
    PaddedBlockEncryptingKey, UnboundCipherKey,
};
use aws_lc_rs::digest::{self, SHA256};
use aws_lc_rs::hmac;
use aws_lc_rs::iv::FixedLength;
use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD as B64_STD, URL_SAFE_NO_PAD as B64_URL};
use chrono::Utc;
use reqwest::header::CONTENT_TYPE;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use subtle::ConstantTimeEq;
use url::Url;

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
        }
    }
}

/// Persisted Mozilla Accounts + Sync 1.5 credentials stored on disk with `0600` permissions.
#[derive(Debug, Clone, Serialize, Deserialize)]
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

impl FirefoxSyncCredentials {
    /// Default persistent credential path inside the user's local data directory.
    pub fn default_path() -> Option<PathBuf> {
        dirs::data_local_dir().map(|d| d.join("folio").join("firefox_sync_account.json"))
    }

    pub fn load(path: &Path) -> Result<Option<Self>, CiteError> {
        if !path.is_file() {
            return Ok(None);
        }
        let raw = fs::read_to_string(path)?;
        let creds: Self = serde_json::from_str(&raw)
            .map_err(|e| CiteError::Auth(format!("corrupt saved Firefox Sync credentials: {e}")))?;
        Ok(Some(creds))
    }

    pub fn save(&self, path: &Path) -> Result<(), CiteError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let payload = serde_json::to_string_pretty(self)
            .map_err(|e| CiteError::Auth(format!("failed to serialize credentials: {e}")))?;
        fs::write(path, payload)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }

    pub fn delete(path: &Path) -> Result<(), CiteError> {
        if path.is_file() {
            fs::remove_file(path)?;
        }
        Ok(())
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
    private_key: Arc<Mutex<Option<EphemeralPrivateKey>>>,
}

impl std::fmt::Debug for PendingFxAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingFxAuth")
            .field("state", &self.state)
            .field("auth_url", &self.auth_url)
            .finish()
    }
}

impl PendingFxAuth {
    /// Generates fresh PKCE verifier/challenge, random OAuth state, and ephemeral P-256 JWK.
    pub fn begin(endpoints: SyncEndpoints) -> Result<Self, CiteError> {
        let rng = SystemRandom::new();

        let mut verifier_bytes = [0u8; 32];
        rng.fill(&mut verifier_bytes)
            .map_err(|_| CiteError::Crypto("CSPRNG failure generating PKCE verifier".into()))?;
        let code_verifier = B64_URL.encode(verifier_bytes);
        let challenge_hash = digest::digest(&SHA256, code_verifier.as_bytes());
        let code_challenge = B64_URL.encode(challenge_hash.as_ref());

        let mut state_bytes = [0u8; 16];
        rng.fill(&mut state_bytes)
            .map_err(|_| CiteError::Crypto("CSPRNG failure generating OAuth state".into()))?;
        let state = B64_URL.encode(state_bytes);

        let priv_key = EphemeralPrivateKey::generate(&ECDH_P256, &rng)
            .map_err(|_| CiteError::Crypto("failed to generate ephemeral P-256 keypair".into()))?;
        let pub_key = priv_key
            .compute_public_key()
            .map_err(|_| CiteError::Crypto("failed to compute P-256 public key".into()))?;
        let pub_bytes = pub_key.as_ref();
        if pub_bytes.len() != 65 || pub_bytes[0] != 0x04 {
            return Err(CiteError::Crypto(
                "unexpected P-256 public key encoding".into(),
            ));
        }
        let x_b64 = B64_URL.encode(&pub_bytes[1..33]);
        let y_b64 = B64_URL.encode(&pub_bytes[33..65]);
        let jwk_json = serde_json::json!({
            "kty": "EC",
            "crv": "P-256",
            "x": x_b64,
            "y": y_b64,
        })
        .to_string();
        let keys_jwk = B64_URL.encode(jwk_json.as_bytes());

        let mut url = Url::parse(&endpoints.authorization_url)
            .map_err(|e| CiteError::Auth(format!("invalid authorization URL: {e}")))?;
        url.query_pairs_mut()
            .append_pair("client_id", &endpoints.client_id)
            .append_pair("redirect_uri", &endpoints.redirect_uri)
            .append_pair("scope", FULL_OAUTH_SCOPE)
            .append_pair("access_type", "offline")
            .append_pair("action", "signin")
            .append_pair("state", &state)
            .append_pair("code_challenge", &code_challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("keys_jwk", &keys_jwk);

        Ok(Self {
            endpoints,
            state,
            code_verifier,
            auth_url: url.into(),
            private_key: Arc::new(Mutex::new(Some(priv_key))),
        })
    }

    pub fn take_private_key(&self) -> Result<EphemeralPrivateKey, CiteError> {
        self.private_key
            .lock()
            .map_err(|_| CiteError::Crypto("ephemeral key lock poisoned".into()))?
            .take()
            .ok_or_else(|| {
                CiteError::Auth("this sign-in session was already used; start a new sign-in".into())
            })
    }
}

/// Parses either a pasted Mozilla OAuth redirect URL (`...?code=...&state=...`) or a bare code.
pub fn parse_oauth_redirect_input(input: &str) -> Result<(String, Option<String>), CiteError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(CiteError::Auth(
            "paste the redirect URL or authorization code".into(),
        ));
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        let parsed = Url::parse(trimmed)
            .map_err(|e| CiteError::Auth(format!("could not parse redirect URL: {e}")))?;
        let mut code = None;
        let mut state = None;
        for (k, v) in parsed.query_pairs() {
            if k == "code" {
                code = Some(v.into_owned());
            } else if k == "state" {
                state = Some(v.into_owned());
            }
        }
        let code = code.ok_or_else(|| {
            CiteError::Auth("redirect URL does not contain a `code` query parameter".into())
        })?;
        return Ok((code, state));
    }
    Ok((trimmed.to_owned(), None))
}

/// Decrypted `oldsync` scoped key unwrapped from FxA's `keys_jwe`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopedSyncKey {
    pub kid: String,
    pub k_b64: String,
}

/// Sync 1.5 AES-256-CBC + HMAC-SHA256 encryption key pair (`kSync` or collection bulk key).
#[derive(Clone)]
pub struct KeyBundle {
    pub enc_key: [u8; 32],
    pub hmac_key: [u8; 32],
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
    pub fn from_scoped_key_b64(k_b64: &str) -> Result<Self, CiteError> {
        let raw = B64_URL
            .decode(k_b64.trim())
            .or_else(|_| B64_STD.decode(k_b64.trim()))
            .map_err(|e| CiteError::Crypto(format!("invalid scoped key base64: {e}")))?;
        if raw.len() != 64 {
            return Err(CiteError::Crypto(format!(
                "expected 64-byte kSync scoped key, got {} bytes",
                raw.len()
            )));
        }
        let mut enc_key = [0u8; 32];
        let mut hmac_key = [0u8; 32];
        enc_key.copy_from_slice(&raw[0..32]);
        hmac_key.copy_from_slice(&raw[32..64]);
        Ok(Self { enc_key, hmac_key })
    }

    /// Builds a bulk collection `KeyBundle` from `[enc_b64_std, hmac_b64_std]` in `/storage/crypto/keys`.
    pub fn from_bulk_pair(enc_b64: &str, hmac_b64: &str) -> Result<Self, CiteError> {
        let enc = B64_STD
            .decode(enc_b64.trim())
            .map_err(|e| CiteError::Crypto(format!("invalid bulk enc key base64: {e}")))?;
        let mac = B64_STD
            .decode(hmac_b64.trim())
            .map_err(|e| CiteError::Crypto(format!("invalid bulk hmac key base64: {e}")))?;
        if enc.len() != 32 || mac.len() != 32 {
            return Err(CiteError::Crypto(format!(
                "expected 32-byte bulk keys, got ({}, {})",
                enc.len(),
                mac.len()
            )));
        }
        let mut enc_key = [0u8; 32];
        let mut hmac_key = [0u8; 32];
        enc_key.copy_from_slice(&enc);
        hmac_key.copy_from_slice(&mac);
        Ok(Self { enc_key, hmac_key })
    }

    /// Verifies `HMAC-SHA256(hmac_key, ciphertext_b64_utf8)` in constant time and decrypts
    /// AES-256-CBC + PKCS7 payload JSON `{ ciphertext, IV, hmac }`.
    pub fn decrypt_bso_payload(&self, payload_json: &str) -> Result<Vec<u8>, CiteError> {
        #[derive(Deserialize)]
        struct EncryptedPayload {
            ciphertext: String,
            #[serde(rename = "IV")]
            iv: String,
            hmac: String,
        }

        let env: EncryptedPayload = serde_json::from_str(payload_json)
            .map_err(|e| CiteError::Crypto(format!("invalid encrypted BSO payload JSON: {e}")))?;

        let expected_mac = hex::decode(env.hmac.trim())
            .map_err(|e| CiteError::Crypto(format!("invalid BSO hmac hex: {e}")))?;
        let signing_key = hmac::Key::new(hmac::HMAC_SHA256, &self.hmac_key);
        let computed = hmac::sign(&signing_key, env.ciphertext.as_bytes());
        if expected_mac.len() != computed.as_ref().len()
            || !bool::from(expected_mac.as_slice().ct_eq(computed.as_ref()))
        {
            return Err(CiteError::Crypto(
                "BSO HMAC-SHA256 verification failed".into(),
            ));
        }

        let iv_bytes = B64_STD
            .decode(env.iv.trim())
            .map_err(|e| CiteError::Crypto(format!("invalid BSO IV base64: {e}")))?;
        if iv_bytes.len() != 16 {
            return Err(CiteError::Crypto(format!(
                "expected 16-byte BSO IV, got {}",
                iv_bytes.len()
            )));
        }
        let mut iv_arr = [0u8; 16];
        iv_arr.copy_from_slice(&iv_bytes);

        let mut ct = B64_STD
            .decode(env.ciphertext.trim())
            .map_err(|e| CiteError::Crypto(format!("invalid BSO ciphertext base64: {e}")))?;

        let unbound = UnboundCipherKey::new(&AES_256, &self.enc_key)
            .map_err(|_| CiteError::Crypto("failed to initialize AES-256 key".into()))?;
        let decryptor = PaddedBlockDecryptingKey::cbc_pkcs7(unbound)
            .map_err(|_| CiteError::Crypto("failed to initialize AES-256-CBC decryptor".into()))?;
        let ctx = DecryptionContext::Iv128(FixedLength::from(iv_arr));
        let plain = decryptor
            .decrypt(&mut ct, ctx)
            .map_err(|_| CiteError::Crypto("AES-256-CBC PKCS7 decryption failed".into()))?;
        Ok(plain.to_vec())
    }

    /// Encrypts plaintext into Sync 1.5 BSO JSON `{ ciphertext, IV, hmac }` (used in tests
    /// and verification harnesses).
    pub fn encrypt_bso_payload(&self, plaintext: &[u8]) -> Result<String, CiteError> {
        let rng = SystemRandom::new();
        let mut iv_arr = [0u8; 16];
        rng.fill(&mut iv_arr)
            .map_err(|_| CiteError::Crypto("CSPRNG failure generating BSO IV".into()))?;

        let unbound = UnboundCipherKey::new(&AES_256, &self.enc_key)
            .map_err(|_| CiteError::Crypto("failed to initialize AES-256 key".into()))?;
        let encryptor = PaddedBlockEncryptingKey::cbc_pkcs7(unbound)
            .map_err(|_| CiteError::Crypto("failed to initialize AES-256-CBC encryptor".into()))?;
        let mut buf = plaintext.to_vec();
        let _ = encryptor
            .less_safe_encrypt(
                &mut buf,
                EncryptionContext::Iv128(FixedLength::from(iv_arr)),
            )
            .map_err(|_| CiteError::Crypto("AES-256-CBC encryption failed".into()))?;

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
/// from the P-256 ECDH shared secret `z`.
fn concat_kdf_a256gcm(z: &[u8]) -> [u8; 32] {
    let alg = b"A256GCM";
    let mut ctx = digest::Context::new(&SHA256);
    ctx.update(&1u32.to_be_bytes()); // round 1
    ctx.update(z);
    ctx.update(&(alg.len() as u32).to_be_bytes());
    ctx.update(alg);
    ctx.update(&0u32.to_be_bytes()); // empty PartyUInfo
    ctx.update(&0u32.to_be_bytes()); // empty PartyVInfo
    ctx.update(&256u32.to_be_bytes()); // keydatalen in bits
    let d = ctx.finish();
    let mut cek = [0u8; 32];
    cek.copy_from_slice(d.as_ref());
    cek
}

/// Decrypts Mozilla Accounts `keys_jwe` (`ECDH-ES` + `A256GCM`) and extracts the `oldsync` scoped key.
pub fn decrypt_keys_jwe(
    jwe: &str,
    private_key: EphemeralPrivateKey,
) -> Result<ScopedSyncKey, CiteError> {
    let parts: Vec<&str> = jwe.trim().split('.').collect();
    if parts.len() != 5 {
        return Err(CiteError::Crypto(format!(
            "invalid compact JWE: expected 5 dot-separated parts, got {}",
            parts.len()
        )));
    }
    let (protected_b64, _enc_key_b64, iv_b64, ct_b64, tag_b64) =
        (parts[0], parts[1], parts[2], parts[3], parts[4]);

    #[derive(Deserialize)]
    struct JweEpk {
        kty: String,
        crv: String,
        x: String,
        y: String,
    }
    #[derive(Deserialize)]
    struct JweHeader {
        alg: String,
        enc: String,
        epk: JweEpk,
    }

    let header_bytes = B64_URL
        .decode(protected_b64)
        .map_err(|e| CiteError::Crypto(format!("invalid JWE protected header base64: {e}")))?;
    let header: JweHeader = serde_json::from_slice(&header_bytes)
        .map_err(|e| CiteError::Crypto(format!("invalid JWE header JSON: {e}")))?;
    if header.alg != "ECDH-ES" || header.enc != "A256GCM" {
        return Err(CiteError::Crypto(format!(
            "unsupported JWE alg/enc: {}/{}",
            header.alg, header.enc
        )));
    }
    if header.epk.kty != "EC" || header.epk.crv != "P-256" {
        return Err(CiteError::Crypto(format!(
            "unsupported JWE epk curve: {}/{}",
            header.epk.kty, header.epk.crv
        )));
    }

    let x = B64_URL
        .decode(&header.epk.x)
        .map_err(|e| CiteError::Crypto(format!("invalid epk.x base64: {e}")))?;
    let y = B64_URL
        .decode(&header.epk.y)
        .map_err(|e| CiteError::Crypto(format!("invalid epk.y base64: {e}")))?;
    if x.len() != 32 || y.len() != 32 {
        return Err(CiteError::Crypto(
            "P-256 epk coordinates must be 32 bytes each".into(),
        ));
    }
    let mut peer_uncompressed = Vec::with_capacity(65);
    peer_uncompressed.push(0x04);
    peer_uncompressed.extend_from_slice(&x);
    peer_uncompressed.extend_from_slice(&y);

    let peer_pub = UnparsedPublicKey::new(&ECDH_P256, peer_uncompressed);
    let cek = agreement::agree_ephemeral(
        private_key,
        peer_pub,
        CiteError::Crypto("ECDH failed".into()),
        |z| Ok(concat_kdf_a256gcm(z)),
    )?;

    let iv = B64_URL
        .decode(iv_b64)
        .map_err(|e| CiteError::Crypto(format!("invalid JWE IV base64: {e}")))?;
    let mut ct_and_tag = B64_URL
        .decode(ct_b64)
        .map_err(|e| CiteError::Crypto(format!("invalid JWE ciphertext base64: {e}")))?;
    let tag = B64_URL
        .decode(tag_b64)
        .map_err(|e| CiteError::Crypto(format!("invalid JWE tag base64: {e}")))?;
    ct_and_tag.extend_from_slice(&tag);

    let nonce = Nonce::try_assume_unique_for_key(&iv)
        .map_err(|_| CiteError::Crypto("invalid 96-bit AES-GCM nonce".into()))?;
    let aead_key = LessSafeKey::new(
        UnboundKey::new(&AES_256_GCM, &cek)
            .map_err(|_| CiteError::Crypto("failed to bind AES-256-GCM key".into()))?,
    );
    let plaintext = aead_key
        .open_in_place(nonce, Aad::from(protected_b64.as_bytes()), &mut ct_and_tag)
        .map_err(|_| CiteError::Crypto("keys_jwe AES-256-GCM decryption failed".into()))?;

    let bundle: HashMap<String, serde_json::Value> = serde_json::from_slice(plaintext)
        .map_err(|e| CiteError::Crypto(format!("invalid decrypted keys_jwe JSON: {e}")))?;
    let oldsync = bundle
        .get(OLDSYNC_SCOPE)
        .ok_or_else(|| CiteError::Crypto(format!("keys_jwe missing `{OLDSYNC_SCOPE}` entry")))?;
    let kid = oldsync
        .get("kid")
        .and_then(|v| v.as_str())
        .ok_or_else(|| CiteError::Crypto("oldsync key missing `kid`".into()))?
        .to_owned();
    let k_b64 = oldsync
        .get("k")
        .and_then(|v| v.as_str())
        .ok_or_else(|| CiteError::Crypto("oldsync key missing `k`".into()))?
        .to_owned();

    // Validate kSync length immediately so corrupt keys fail fast.
    let _ = KeyBundle::from_scoped_key_b64(&k_b64)?;
    Ok(ScopedSyncKey { kid, k_b64 })
}

/// Encrypts a scoped-key JSON payload into a valid compact `ECDH-ES` + `A256GCM` JWE
/// targeting `recipient_jwk_b64url` (for deterministic end-to-end crypto tests).
pub fn encrypt_keys_jwe_for_test(
    recipient_jwk_b64url: &str,
    kid: &str,
    k_b64: &str,
) -> Result<String, CiteError> {
    let rng = SystemRandom::new();
    let jwk_bytes = B64_URL
        .decode(recipient_jwk_b64url)
        .map_err(|e| CiteError::Crypto(format!("invalid recipient keys_jwk: {e}")))?;
    let jwk: serde_json::Value = serde_json::from_slice(&jwk_bytes)
        .map_err(|e| CiteError::Crypto(format!("invalid recipient JWK JSON: {e}")))?;
    let rx = B64_URL
        .decode(jwk["x"].as_str().unwrap_or_default())
        .map_err(|e| CiteError::Crypto(e.to_string()))?;
    let ry = B64_URL
        .decode(jwk["y"].as_str().unwrap_or_default())
        .map_err(|e| CiteError::Crypto(e.to_string()))?;
    let mut rec_pub = Vec::with_capacity(65);
    rec_pub.push(0x04);
    rec_pub.extend_from_slice(&rx);
    rec_pub.extend_from_slice(&ry);

    let ephem_priv = EphemeralPrivateKey::generate(&ECDH_P256, &rng)
        .map_err(|_| CiteError::Crypto("ephemeral keygen failed".into()))?;
    let ephem_pub = ephem_priv
        .compute_public_key()
        .map_err(|_| CiteError::Crypto("ephemeral pubkey failed".into()))?;
    let ep = ephem_pub.as_ref();

    let header_json = serde_json::json!({
        "alg": "ECDH-ES",
        "enc": "A256GCM",
        "epk": {
            "kty": "EC",
            "crv": "P-256",
            "x": B64_URL.encode(&ep[1..33]),
            "y": B64_URL.encode(&ep[33..65]),
        }
    })
    .to_string();
    let protected_b64 = B64_URL.encode(header_json.as_bytes());

    let cek = agreement::agree_ephemeral(
        ephem_priv,
        UnparsedPublicKey::new(&ECDH_P256, rec_pub),
        CiteError::Crypto("test ECDH failed".into()),
        |z| Ok(concat_kdf_a256gcm(z)),
    )?;

    let mut iv = [0u8; 12];
    rng.fill(&mut iv)
        .map_err(|_| CiteError::Crypto("test IV gen failed".into()))?;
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
            .map_err(|_| CiteError::Crypto("bind test GCM key failed".into()))?,
    );
    let tag = aead_key
        .seal_in_place_separate_tag(
            Nonce::assume_unique_for_key(iv),
            Aad::from(protected_b64.as_bytes()),
            &mut in_out,
        )
        .map_err(|_| CiteError::Crypto("test GCM seal failed".into()))?;

    Ok(format!(
        "{protected_b64}..{}.{}.{}",
        B64_URL.encode(iv),
        B64_URL.encode(&in_out),
        B64_URL.encode(tag.as_ref())
    ))
}

/// Hawk v1 credentials (`id` and shared HMAC `key`) for Firefox Sync 1.5 requests.
#[derive(Debug, Clone, Copy)]
pub struct HawkCredentials<'a> {
    pub id: &'a str,
    pub key: &'a str,
}

/// Builds a Hawk v1 SHA-256 `Authorization` header for Firefox Sync 1.5 requests.
pub fn build_hawk_header(
    method: &str,
    url: &Url,
    creds: HawkCredentials<'_>,
    ts_secs: u64,
    nonce: &str,
) -> Result<String, CiteError> {
    let host = url
        .host_str()
        .ok_or_else(|| CiteError::Http("Sync URL missing host".into()))?;
    let port = url
        .port_or_known_default()
        .ok_or_else(|| CiteError::Http("Sync URL missing port".into()))?;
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
pub async fn exchange_code_for_credentials(
    client: &reqwest::Client,
    pending: &PendingFxAuth,
    redirect_or_code: &str,
) -> Result<FirefoxSyncCredentials, CiteError> {
    let (code, returned_state) = parse_oauth_redirect_input(redirect_or_code)?;
    if let Some(ref st) = returned_state
        && st != &pending.state
    {
        return Err(CiteError::Auth(
            "OAuth state mismatch; start sign-in again".into(),
        ));
    }
    let private_key = pending.take_private_key()?;

    let body = serde_json::json!({
        "client_id": pending.endpoints.client_id,
        "grant_type": "authorization_code",
        "code": code,
        "code_verifier": pending.code_verifier,
    })
    .to_string();

    let resp = client
        .post(&pending.endpoints.token_url)
        .header(CONTENT_TYPE, "application/json")
        .body(body)
        .send()
        .await
        .map_err(|e| CiteError::Http(format!("FxA token exchange failed: {e}")))?;

    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| CiteError::Http(format!("reading FxA token response failed: {e}")))?;
    if !status.is_success() {
        return Err(CiteError::Auth(format!(
            "Mozilla Accounts rejected code ({status}): {text}"
        )));
    }

    #[derive(Deserialize)]
    struct TokenResp {
        access_token: String,
        refresh_token: Option<String>,
        keys_jwe: Option<String>,
    }

    let tok: TokenResp = serde_json::from_str(&text)
        .map_err(|e| CiteError::Auth(format!("invalid FxA token JSON: {e}")))?;
    let refresh_token = tok
        .refresh_token
        .ok_or_else(|| CiteError::Auth("FxA response did not include a refresh_token".into()))?;
    let keys_jwe = tok
        .keys_jwe
        .ok_or_else(|| CiteError::Auth("FxA response did not include `keys_jwe`".into()))?;

    let scoped = decrypt_keys_jwe(&keys_jwe, private_key)?;

    // Best-effort profile email lookup so the UI shows which Mozilla Account is connected.
    let email = fetch_fxa_email(client, &pending.endpoints.profile_url, &tok.access_token).await;

    Ok(FirefoxSyncCredentials {
        email,
        refresh_token,
        kid: scoped.kid,
        k_b64: scoped.k_b64,
        last_history_modified: None,
        last_bookmarks_modified: None,
        endpoints: pending.endpoints.clone(),
    })
}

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
    if !resp.status().is_success() {
        return None;
    }
    let body = resp.text().await.ok()?;
    let v: serde_json::Value = serde_json::from_str(&body).ok()?;
    v.get("email").and_then(|e| e.as_str()).map(str::to_owned)
}

/// Revokes a stored FxA refresh token on disconnect (best-effort).
pub async fn revoke_refresh_token(
    client: &reqwest::Client,
    creds: &FirefoxSyncCredentials,
) -> Result<(), CiteError> {
    let body = serde_json::json!({
        "client_id": creds.endpoints.client_id,
        "refresh_token": creds.refresh_token,
    })
    .to_string();
    let _ = client
        .post(&creds.endpoints.revocation_url)
        .header(CONTENT_TYPE, "application/json")
        .body(body)
        .send()
        .await;
    Ok(())
}

/// Performs one full or incremental Sync 1.5 pull of `/storage/bookmarks` and `/storage/history`.
pub async fn sync_cloud_collections(
    client: &reqwest::Client,
    creds: &mut FirefoxSyncCredentials,
) -> Result<CloudSyncBatch, CiteError> {
    // 1. Refresh short-lived FxA access token.
    let refresh_body = serde_json::json!({
        "client_id": creds.endpoints.client_id,
        "grant_type": "refresh_token",
        "refresh_token": creds.refresh_token,
        "scope": FULL_OAUTH_SCOPE,
    })
    .to_string();
    let tok_resp = client
        .post(&creds.endpoints.token_url)
        .header(CONTENT_TYPE, "application/json")
        .body(refresh_body)
        .send()
        .await
        .map_err(|e| CiteError::Http(format!("FxA token refresh failed: {e}")))?;
    let tok_status = tok_resp.status();
    let tok_text = tok_resp
        .text()
        .await
        .map_err(|e| CiteError::Http(format!("reading refresh response failed: {e}")))?;
    if !tok_status.is_success() {
        return Err(CiteError::Auth(format!(
            "FxA refresh failed ({tok_status}): {tok_text}"
        )));
    }
    let tok_json: serde_json::Value = serde_json::from_str(&tok_text)
        .map_err(|e| CiteError::Auth(format!("invalid refresh JSON: {e}")))?;
    let access_token = tok_json
        .get("access_token")
        .and_then(|v| v.as_str())
        .ok_or_else(|| CiteError::Auth("refresh response missing access_token".into()))?;

    // 2. Exchange Bearer token + X-KeyID for Sync 1.5 HAWK credentials and storage endpoint.
    let ts_resp = client
        .get(&creds.endpoints.tokenserver_url)
        .bearer_auth(access_token)
        .header("X-KeyID", &creds.kid)
        .send()
        .await
        .map_err(|e| CiteError::Http(format!("Token Server request failed: {e}")))?;
    let ts_status = ts_resp.status();
    let ts_text = ts_resp
        .text()
        .await
        .map_err(|e| CiteError::Http(format!("reading Token Server response failed: {e}")))?;
    if !ts_status.is_success() {
        return Err(CiteError::Auth(format!(
            "Sync Token Server error ({ts_status}): {ts_text}"
        )));
    }

    #[derive(Deserialize)]
    struct SyncToken {
        id: String,
        key: String,
        api_endpoint: String,
    }
    let sync_tok: SyncToken = serde_json::from_str(&ts_text)
        .map_err(|e| CiteError::Auth(format!("invalid Token Server JSON: {e}")))?;
    let api_base = sync_tok.api_endpoint.trim_end_matches('/');

    // 3. Fetch and unwrap `/storage/crypto/keys` with `kSync`.
    let k_sync = KeyBundle::from_scoped_key_b64(&creds.k_b64)?;
    let crypto_keys_url = Url::parse(&format!("{api_base}/storage/crypto/keys"))
        .map_err(|e| CiteError::Http(format!("invalid crypto/keys URL: {e}")))?;
    let hawk_creds = HawkCredentials {
        id: &sync_tok.id,
        key: &sync_tok.key,
    };
    let (keys_body, _) = hawk_get(client, &crypto_keys_url, hawk_creds).await?;

    #[derive(Deserialize)]
    struct RawBso {
        payload: String,
    }
    let keys_bso: RawBso = serde_json::from_str(&keys_body)
        .map_err(|e| CiteError::Crypto(format!("invalid crypto/keys BSO JSON: {e}")))?;
    let keys_plain = k_sync.decrypt_bso_payload(&keys_bso.payload)?;

    #[derive(Deserialize)]
    struct CryptoKeysRecord {
        default: [String; 2],
        #[serde(default)]
        collections: HashMap<String, [String; 2]>,
    }
    let ck: CryptoKeysRecord = serde_json::from_slice(&keys_plain)
        .map_err(|e| CiteError::Crypto(format!("invalid decrypted crypto/keys JSON: {e}")))?;

    let default_bundle = KeyBundle::from_bulk_pair(&ck.default[0], &ck.default[1])?;
    let history_bundle = match ck.collections.get("history") {
        Some([e, h]) => KeyBundle::from_bulk_pair(e, h)?,
        None => default_bundle.clone(),
    };
    let bookmarks_bundle = match ck.collections.get("bookmarks") {
        Some([e, h]) => KeyBundle::from_bulk_pair(e, h)?,
        None => default_bundle,
    };

    // 4. Paginate & decrypt `/storage/bookmarks` (incremental via `newer`).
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

    // 5. Paginate & decrypt `/storage/history` (incremental via `newer`).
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

#[derive(Deserialize)]
struct CollectionBso {
    payload: String,
}

async fn hawk_get(
    client: &reqwest::Client,
    url: &Url,
    creds: HawkCredentials<'_>,
) -> Result<(String, reqwest::header::HeaderMap), CiteError> {
    let rng = SystemRandom::new();
    let mut nonce_bytes = [0u8; 6];
    rng.fill(&mut nonce_bytes)
        .map_err(|_| CiteError::Crypto("CSPRNG failure for HAWK nonce".into()))?;
    let nonce = hex::encode(nonce_bytes);
    let ts = Utc::now().timestamp().max(0) as u64;
    let auth = build_hawk_header("GET", url, creds, ts, &nonce)?;

    let resp = client
        .get(url.as_str())
        .header("Authorization", auth)
        .header("Accept", "application/json")
        .send()
        .await
        .map_err(|e| CiteError::Http(format!("Sync storage GET failed: {e}")))?;

    let status = resp.status();
    let headers = resp.headers().clone();
    let body = resp
        .text()
        .await
        .map_err(|e| CiteError::Http(format!("reading Sync storage body failed: {e}")))?;

    if status == reqwest::StatusCode::NOT_FOUND {
        return Ok(("[]".to_owned(), headers));
    }
    if !status.is_success() {
        return Err(CiteError::Http(format!(
            "Sync storage error ({status}): {body}"
        )));
    }
    Ok((body, headers))
}

async fn fetch_collection_bsos(
    client: &reqwest::Client,
    api_base: &str,
    collection: &str,
    newer: Option<f64>,
    creds: HawkCredentials<'_>,
) -> Result<(Vec<CollectionBso>, Option<f64>), CiteError> {
    let mut all = Vec::new();
    let mut next_offset: Option<String> = None;
    let mut latest_ts: Option<f64> = newer;

    // Cap at 50 pages (50,000 BSOs per sync pass) so a buggy server cannot loop forever.
    for _ in 0..50 {
        let mut url = Url::parse(&format!("{api_base}/storage/{collection}"))
            .map_err(|e| CiteError::Http(format!("invalid collection URL: {e}")))?;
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

        let (body, headers) = hawk_get(client, &url, creds).await?;
        if let Some(ts_val) = headers
            .get("x-weave-timestamp")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<f64>().ok())
        {
            latest_ts = Some(latest_ts.map_or(ts_val, |prev| prev.max(ts_val)));
        }

        let page: Vec<CollectionBso> = serde_json::from_str(&body)
            .map_err(|e| CiteError::Crypto(format!("invalid {collection} BSO list JSON: {e}")))?;
        all.extend(page);

        next_offset = headers
            .get("x-weave-next-offset")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        if next_offset.is_none() {
            break;
        }
    }

    Ok((all, latest_ts))
}

fn decrypt_history_collection(bsos: &[CollectionBso], bundle: &KeyBundle) -> Vec<RawHistoryEntry> {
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

fn decrypt_bookmarks_collection(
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
