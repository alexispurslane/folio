//! Hybrid classical + post-quantum (`Ed25519` + FIPS 204 `ML-DSA-65`) direct release artifact
//! signing and verification.
//!
//! Every signed release artifact carries a detached `.sig` sidecar (`folio-hybrid-sig-v1`) that
//! binds the exact release filename (`Folio-<tag>-<arch>.AppImage`, etc.) and `SHA-512` digest of
//! the artifact bytes under both `Ed25519` and NIST FIPS 204 `ML-DSA-65`. Verification succeeds
//! only when BOTH signatures verify and the streamed artifact's `SHA-512` digest matches in
//! constant time.

#[cfg(not(target_arch = "wasm32"))]
use aws_lc_rs::digest::{Context, SHA256, SHA512};
#[cfg(not(target_arch = "wasm32"))]
use aws_lc_rs::rand::SystemRandom;
#[cfg(not(target_arch = "wasm32"))]
use aws_lc_rs::signature::{
    ED25519, Ed25519KeyPair, KeyPair, ML_DSA_65, ML_DSA_65_SIGNING, PqdsaKeyPair,
    UnparsedPublicKey,
};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64_STD;
#[cfg(target_arch = "wasm32")]
use sha2::{Digest as _, Sha256, Sha512};
use std::fmt;
#[cfg(not(target_arch = "wasm32"))]
use std::fs::File;
#[cfg(not(target_arch = "wasm32"))]
use std::io::{BufReader, Read};
use std::path::Path;
use subtle::ConstantTimeEq;

/// Byte length of a raw Ed25519 public key.
pub const ED25519_PUBLIC_KEY_LEN: usize = 32;
/// Byte length of a raw Ed25519 signature.
pub const ED25519_SIGNATURE_LEN: usize = 64;
/// Byte length of a raw FIPS 204 ML-DSA-65 public key.
pub const ML_DSA_65_PUBLIC_KEY_LEN: usize = 1952;
/// Byte length of a raw FIPS 204 ML-DSA-65 signature.
pub const ML_DSA_65_SIGNATURE_LEN: usize = 3309;
/// Byte length of a SHA-512 artifact digest (256-bit classical / 170+ bit quantum collision resistance).
pub const SHA512_DIGEST_LEN: usize = 64;

/// Versioned header for pinned hybrid public key files (`release-signing.pub`).
pub const HYBRID_PUBKEY_HEADER: &str = "folio-hybrid-pubkey-v1";
/// Versioned header for private hybrid signing key files (`release-signing.key`, mode `0600`).
pub const HYBRID_SECKEY_HEADER: &str = "folio-hybrid-seckey-v1";
/// Versioned header for detached direct artifact signatures (`<artifact>.sig`).
pub const HYBRID_SIG_HEADER: &str = "folio-hybrid-sig-v1";

const SIGNING_DOMAIN_PREFIX: &[u8] = b"folio-release-artifact-v1\0";
#[cfg(not(target_arch = "wasm32"))]
const STREAM_CHUNK_BYTES: usize = 64 * 1024;

/// Pinned hybrid release public key (`Ed25519` + FIPS 204 `ML-DSA-65`).
#[derive(Clone, PartialEq, Eq)]
pub struct HybridReleasePublicKey {
    ed25519: [u8; ED25519_PUBLIC_KEY_LEN],
    ml_dsa_65: Box<[u8]>,
}

impl fmt::Debug for HybridReleasePublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HybridReleasePublicKey")
            .field("fingerprint", &self.fingerprint_hex())
            .finish()
    }
}

impl HybridReleasePublicKey {
    /// Builds a validated hybrid public key from raw Ed25519 (32 B) and ML-DSA-65 (1,952 B) keys.
    pub fn from_parts(
        ed25519: [u8; ED25519_PUBLIC_KEY_LEN],
        ml_dsa_65: Vec<u8>,
    ) -> Result<Self, String> {
        if ml_dsa_65.len() != ML_DSA_65_PUBLIC_KEY_LEN {
            return Err(format!(
                "invalid ML-DSA-65 public key length: expected {ML_DSA_65_PUBLIC_KEY_LEN} bytes, got {}",
                ml_dsa_65.len()
            ));
        }
        Ok(Self {
            ed25519,
            ml_dsa_65: ml_dsa_65.into_boxed_slice(),
        })
    }

    #[must_use]
    pub fn ed25519_bytes(&self) -> &[u8; ED25519_PUBLIC_KEY_LEN] {
        &self.ed25519
    }

    #[must_use]
    pub fn ml_dsa_65_bytes(&self) -> &[u8] {
        &self.ml_dsa_65
    }

    /// Serializes this hybrid public key to `folio-hybrid-pubkey-v1` text format.
    #[must_use]
    pub fn to_text(&self) -> String {
        format!(
            "{HYBRID_PUBKEY_HEADER}\ned25519:{}\nml-dsa-65:{}\n",
            hex::encode(self.ed25519),
            B64_STD.encode(&self.ml_dsa_65),
        )
    }

    /// Parses a `folio-hybrid-pubkey-v1` text payload, ignoring blank and `#` comment lines.
    pub fn from_text(raw: &str) -> Result<Self, String> {
        let mut lines = non_comment_lines(raw);
        let header = lines
            .next()
            .ok_or_else(|| "empty hybrid release public key".to_owned())?;
        if header != HYBRID_PUBKEY_HEADER {
            return Err(format!(
                "unexpected hybrid public key header `{header}` (expected `{HYBRID_PUBKEY_HEADER}`)"
            ));
        }
        let mut ed25519: Option<[u8; ED25519_PUBLIC_KEY_LEN]> = None;
        let mut ml_dsa_65: Option<Vec<u8>> = None;
        for line in lines {
            let (key, val) = line
                .split_once(':')
                .ok_or_else(|| format!("malformed hybrid public key line `{line}`"))?;
            match key.trim() {
                "ed25519" => {
                    if ed25519.is_some() {
                        return Err("duplicate ed25519 field in hybrid public key".into());
                    }
                    ed25519 = Some(decode_fixed_hex(val.trim(), "ed25519 public key")?);
                }
                "ml-dsa-65" => {
                    if ml_dsa_65.is_some() {
                        return Err("duplicate ml-dsa-65 field in hybrid public key".into());
                    }
                    let bytes = B64_STD
                        .decode(val.trim())
                        .map_err(|e| format!("invalid base64 ml-dsa-65 public key: {e}"))?;
                    ml_dsa_65 = Some(bytes);
                }
                other => {
                    return Err(format!("unknown field `{other}` in hybrid public key"));
                }
            }
        }
        let ed = ed25519.ok_or_else(|| "missing ed25519 field in hybrid public key".to_owned())?;
        let pq =
            ml_dsa_65.ok_or_else(|| "missing ml-dsa-65 field in hybrid public key".to_owned())?;
        Self::from_parts(ed, pq)
    }

    /// Short SHA-256 fingerprint over both public key components for human auditing.
    #[must_use]
    pub fn fingerprint_hex(&self) -> String {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let mut ctx = Context::new(&SHA256);
            ctx.update(HYBRID_PUBKEY_HEADER.as_bytes());
            ctx.update(&self.ed25519);
            ctx.update(&self.ml_dsa_65);
            hex::encode(&ctx.finish().as_ref()[..16])
        }
        #[cfg(target_arch = "wasm32")]
        {
            let mut hasher = Sha256::new();
            hasher.update(HYBRID_PUBKEY_HEADER.as_bytes());
            hasher.update(self.ed25519);
            hasher.update(&self.ml_dsa_65);
            hex::encode(&hasher.finalize()[..16])
        }
    }
}

/// Hybrid classical + post-quantum release signing keypair (`Ed25519` + FIPS 204 `ML-DSA-65`).
pub struct HybridReleaseKeyPair {
    #[cfg(not(target_arch = "wasm32"))]
    ed25519: Ed25519KeyPair,
    #[cfg(not(target_arch = "wasm32"))]
    ml_dsa_65: PqdsaKeyPair,
    #[cfg(target_arch = "wasm32")]
    _unsupported: (),
}

impl fmt::Debug for HybridReleaseKeyPair {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("HybridReleaseKeyPair(<redacted>)")
    }
}

#[cfg(target_arch = "wasm32")]
impl HybridReleaseKeyPair {
    pub fn generate_with_secret_text() -> Result<(Self, String), String> {
        Err("hybrid Ed25519 + ML-DSA-65 release signing is only supported on desktop".into())
    }

    pub fn from_secret_text(_raw: &str) -> Result<Self, String> {
        Err("hybrid Ed25519 + ML-DSA-65 release signing is only supported on desktop".into())
    }

    pub fn public_key(&self) -> Result<HybridReleasePublicKey, String> {
        Err("hybrid Ed25519 + ML-DSA-65 release signing is only supported on desktop".into())
    }

    pub fn sign_artifact_digest(
        &self,
        _asset_name: &str,
        _sha512: [u8; SHA512_DIGEST_LEN],
    ) -> Result<HybridArtifactSignature, String> {
        Err("hybrid Ed25519 + ML-DSA-65 release signing is only supported on desktop".into())
    }

    pub fn sign_artifact_bytes(
        &self,
        _asset_name: &str,
        _bytes: &[u8],
    ) -> Result<HybridArtifactSignature, String> {
        Err("hybrid Ed25519 + ML-DSA-65 release signing is only supported on desktop".into())
    }

    pub fn sign_file(&self, _path: &Path) -> Result<HybridArtifactSignature, String> {
        Err("hybrid Ed25519 + ML-DSA-65 release signing is only supported on desktop".into())
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl HybridReleaseKeyPair {
    /// Generates a fresh hybrid `Ed25519` + `ML-DSA-65` keypair and returns `(keypair, secret_text)`.
    pub fn generate_with_secret_text() -> Result<(Self, String), String> {
        let rng = SystemRandom::new();
        let ed_pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng)
            .map_err(|_| "failed to generate Ed25519 signing key".to_owned())?;
        let ed25519 = Ed25519KeyPair::from_pkcs8(ed_pkcs8.as_ref())
            .map_err(|e| format!("failed to load generated Ed25519 key: {e}"))?;
        let ml_dsa_65 = PqdsaKeyPair::generate(&ML_DSA_65_SIGNING)
            .map_err(|_| "failed to generate ML-DSA-65 signing key".to_owned())?;
        let pq_pkcs8 = ml_dsa_65
            .to_pkcs8v1()
            .map_err(|_| "failed to serialize ML-DSA-65 key to PKCS#8".to_owned())?;

        let secret_text = format!(
            "{HYBRID_SECKEY_HEADER}\ned25519-pkcs8:{}\nml-dsa-65-pkcs8:{}\n",
            B64_STD.encode(ed_pkcs8.as_ref()),
            B64_STD.encode(pq_pkcs8.as_ref()),
        );
        Ok((Self { ed25519, ml_dsa_65 }, secret_text))
    }

    /// Loads a hybrid signing keypair from `folio-hybrid-seckey-v1` secret key text.
    pub fn from_secret_text(raw: &str) -> Result<Self, String> {
        let mut lines = non_comment_lines(raw);
        let header = lines
            .next()
            .ok_or_else(|| "empty hybrid release secret key".to_owned())?;
        if header != HYBRID_SECKEY_HEADER {
            return Err(format!(
                "unexpected hybrid secret key header `{header}` (expected `{HYBRID_SECKEY_HEADER}`)"
            ));
        }
        let mut ed_der: Option<Vec<u8>> = None;
        let mut pq_der: Option<Vec<u8>> = None;
        for line in lines {
            let (key, val) = line
                .split_once(':')
                .ok_or_else(|| format!("malformed hybrid secret key line `{line}`"))?;
            match key.trim() {
                "ed25519-pkcs8" => {
                    if ed_der.is_some() {
                        return Err("duplicate ed25519-pkcs8 field in hybrid secret key".into());
                    }
                    ed_der = Some(
                        B64_STD
                            .decode(val.trim())
                            .map_err(|e| format!("invalid base64 ed25519-pkcs8: {e}"))?,
                    );
                }
                "ml-dsa-65-pkcs8" => {
                    if pq_der.is_some() {
                        return Err("duplicate ml-dsa-65-pkcs8 field in hybrid secret key".into());
                    }
                    pq_der = Some(
                        B64_STD
                            .decode(val.trim())
                            .map_err(|e| format!("invalid base64 ml-dsa-65-pkcs8: {e}"))?,
                    );
                }
                other => {
                    return Err(format!("unknown field `{other}` in hybrid secret key"));
                }
            }
        }
        let ed_bytes =
            ed_der.ok_or_else(|| "missing ed25519-pkcs8 field in hybrid secret key".to_owned())?;
        let pq_bytes =
            pq_der.ok_or_else(|| "missing ml-dsa-65-pkcs8 field in hybrid secret key".to_owned())?;
        let ed25519 = Ed25519KeyPair::from_pkcs8(&ed_bytes)
            .map_err(|e| format!("invalid Ed25519 PKCS#8 secret key: {e}"))?;
        let ml_dsa_65 = PqdsaKeyPair::from_pkcs8(&ML_DSA_65_SIGNING, &pq_bytes)
            .map_err(|e| format!("invalid ML-DSA-65 PKCS#8 secret key: {e}"))?;
        Ok(Self { ed25519, ml_dsa_65 })
    }

    /// Extracts the matching pinned hybrid public key (`Ed25519` + `ML-DSA-65`).
    pub fn public_key(&self) -> Result<HybridReleasePublicKey, String> {
        let ed25519: [u8; ED25519_PUBLIC_KEY_LEN] = self
            .ed25519
            .public_key()
            .as_ref()
            .try_into()
            .map_err(|_| "unexpected Ed25519 public key length".to_owned())?;
        let ml_dsa_65 = self.ml_dsa_65.public_key().as_ref().to_vec();
        HybridReleasePublicKey::from_parts(ed25519, ml_dsa_65)
    }

    /// Signs `(asset_name, sha512)` with BOTH `Ed25519` and `ML-DSA-65`.
    pub fn sign_artifact_digest(
        &self,
        asset_name: &str,
        sha512: [u8; SHA512_DIGEST_LEN],
    ) -> Result<HybridArtifactSignature, String> {
        validate_asset_name(asset_name)?;
        let msg = build_artifact_signing_message(asset_name, &sha512);
        let ed_sig_raw = self.ed25519.sign(&msg);
        let ed25519_sig: [u8; ED25519_SIGNATURE_LEN] = ed_sig_raw
            .as_ref()
            .try_into()
            .map_err(|_| "unexpected Ed25519 signature length".to_owned())?;

        let mut pq_sig = vec![0u8; ML_DSA_65_SIGNING.signature_len()];
        let pq_len = self
            .ml_dsa_65
            .sign(&msg, &mut pq_sig)
            .map_err(|_| "ML-DSA-65 signing failed".to_owned())?;
        pq_sig.truncate(pq_len);
        if pq_sig.len() != ML_DSA_65_SIGNATURE_LEN {
            return Err(format!(
                "unexpected ML-DSA-65 signature length: expected {ML_DSA_65_SIGNATURE_LEN}, got {}",
                pq_sig.len()
            ));
        }

        Ok(HybridArtifactSignature {
            asset_name: asset_name.to_owned(),
            sha512,
            ed25519_sig,
            ml_dsa_65_sig: pq_sig.into_boxed_slice(),
        })
    }

    /// Computes `SHA-512` over `bytes` and produces a detached hybrid artifact signature.
    pub fn sign_artifact_bytes(
        &self,
        asset_name: &str,
        bytes: &[u8],
    ) -> Result<HybridArtifactSignature, String> {
        self.sign_artifact_digest(asset_name, sha512_bytes(bytes))
    }

    /// Streams `path` through `SHA-512` and signs `(file_name, sha512)` directly.
    pub fn sign_file(&self, path: &Path) -> Result<HybridArtifactSignature, String> {
        let asset_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| format!("artifact path `{}` has no valid UTF-8 filename", path.display()))?;
        let digest = sha512_file(path)?;
        self.sign_artifact_digest(asset_name, digest)
    }
}

/// Detached hybrid `Ed25519` + `ML-DSA-65` signature sidecar (`<artifact>.sig`).
#[derive(Clone, PartialEq, Eq)]
pub struct HybridArtifactSignature {
    pub asset_name: String,
    pub sha512: [u8; SHA512_DIGEST_LEN],
    pub ed25519_sig: [u8; ED25519_SIGNATURE_LEN],
    pub ml_dsa_65_sig: Box<[u8]>,
}

impl fmt::Debug for HybridArtifactSignature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HybridArtifactSignature")
            .field("asset_name", &self.asset_name)
            .field("sha512_prefix", &hex::encode(&self.sha512[..8]))
            .field("ml_dsa_65_sig_len", &self.ml_dsa_65_sig.len())
            .finish()
    }
}

impl HybridArtifactSignature {
    /// Serializes this detached artifact signature to `folio-hybrid-sig-v1` text format.
    #[must_use]
    pub fn to_text(&self) -> String {
        format!(
            "{HYBRID_SIG_HEADER}\nasset:{}\nsha512:{}\ned25519:{}\nml-dsa-65:{}\n",
            self.asset_name,
            hex::encode(self.sha512),
            B64_STD.encode(self.ed25519_sig),
            B64_STD.encode(&self.ml_dsa_65_sig),
        )
    }

    /// Parses a `folio-hybrid-sig-v1` text sidecar strictly.
    pub fn from_text(raw: &str) -> Result<Self, String> {
        let mut lines = non_comment_lines(raw);
        let header = lines
            .next()
            .ok_or_else(|| "empty hybrid artifact signature".to_owned())?;
        if header != HYBRID_SIG_HEADER {
            return Err(format!(
                "unexpected hybrid signature header `{header}` (expected `{HYBRID_SIG_HEADER}`)"
            ));
        }
        let mut asset_name: Option<String> = None;
        let mut sha512: Option<[u8; SHA512_DIGEST_LEN]> = None;
        let mut ed25519_sig: Option<[u8; ED25519_SIGNATURE_LEN]> = None;
        let mut ml_dsa_65_sig: Option<Vec<u8>> = None;

        for line in lines {
            let (key, val) = line
                .split_once(':')
                .ok_or_else(|| format!("malformed hybrid signature line `{line}`"))?;
            let val = val.trim();
            match key.trim() {
                "asset" => {
                    if asset_name.is_some() {
                        return Err("duplicate asset field in hybrid signature".into());
                    }
                    validate_asset_name(val)?;
                    asset_name = Some(val.to_owned());
                }
                "sha512" => {
                    if sha512.is_some() {
                        return Err("duplicate sha512 field in hybrid signature".into());
                    }
                    sha512 = Some(decode_fixed_hex(val, "sha512 digest")?);
                }
                "ed25519" => {
                    if ed25519_sig.is_some() {
                        return Err("duplicate ed25519 field in hybrid signature".into());
                    }
                    let decoded = B64_STD
                        .decode(val)
                        .map_err(|e| format!("invalid base64 ed25519 signature: {e}"))?;
                    let arr: [u8; ED25519_SIGNATURE_LEN] = decoded.try_into().map_err(|_| {
                        format!("ed25519 signature must be exactly {ED25519_SIGNATURE_LEN} bytes")
                    })?;
                    ed25519_sig = Some(arr);
                }
                "ml-dsa-65" => {
                    if ml_dsa_65_sig.is_some() {
                        return Err("duplicate ml-dsa-65 field in hybrid signature".into());
                    }
                    let decoded = B64_STD
                        .decode(val)
                        .map_err(|e| format!("invalid base64 ml-dsa-65 signature: {e}"))?;
                    if decoded.len() != ML_DSA_65_SIGNATURE_LEN {
                        return Err(format!(
                            "ml-dsa-65 signature must be exactly {ML_DSA_65_SIGNATURE_LEN} bytes, got {}",
                            decoded.len()
                        ));
                    }
                    ml_dsa_65_sig = Some(decoded);
                }
                other => {
                    return Err(format!("unknown field `{other}` in hybrid signature"));
                }
            }
        }

        Ok(Self {
            asset_name: asset_name
                .ok_or_else(|| "missing asset field in hybrid signature".to_owned())?,
            sha512: sha512.ok_or_else(|| "missing sha512 field in hybrid signature".to_owned())?,
            ed25519_sig: ed25519_sig
                .ok_or_else(|| "missing ed25519 field in hybrid signature".to_owned())?,
            ml_dsa_65_sig: ml_dsa_65_sig
                .ok_or_else(|| "missing ml-dsa-65 field in hybrid signature".to_owned())?
                .into_boxed_slice(),
        })
    }

    /// Parses a UTF-8 `folio-hybrid-sig-v1` byte payload.
    pub fn from_bytes(raw: &[u8]) -> Result<Self, String> {
        let text = std::str::from_utf8(raw)
            .map_err(|_| "hybrid artifact signature is not valid UTF-8".to_owned())?;
        Self::from_text(text)
    }
}

/// Computes `SHA-512` over an in-memory byte slice.
#[must_use]
pub fn sha512_bytes(data: &[u8]) -> [u8; SHA512_DIGEST_LEN] {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let mut ctx = Context::new(&SHA512);
        ctx.update(data);
        let digest = ctx.finish();
        digest
            .as_ref()
            .try_into()
            .expect("aws-lc-rs SHA-512 digest is always 64 bytes")
    }
    #[cfg(target_arch = "wasm32")]
    {
        let digest = Sha512::digest(data);
        digest.into()
    }
}

/// Computes `SHA-512` over `path` using bounded 64 KiB streaming reads.
pub fn sha512_file(path: &Path) -> Result<[u8; SHA512_DIGEST_LEN], String> {
    #[cfg(target_arch = "wasm32")]
    {
        let bytes = folio_core::vfs::read(path)
            .map_err(|e| format!("failed to read `{}`: {e}", path.display()))?;
        Ok(sha512_bytes(&bytes))
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let file =
            File::open(path).map_err(|e| format!("failed to open `{}`: {e}", path.display()))?;
        let mut reader = BufReader::new(file);
        let mut ctx = Context::new(&SHA512);
        let mut buf = vec![0u8; STREAM_CHUNK_BYTES];
        loop {
            let n = reader
                .read(&mut buf)
                .map_err(|e| format!("failed to read `{}`: {e}", path.display()))?;
            if n == 0 {
                break;
            }
            ctx.update(&buf[..n]);
        }
        let digest = ctx.finish();
        digest
            .as_ref()
            .try_into()
            .map_err(|_| "unexpected SHA-512 digest length".to_owned())
    }
}

/// Constructs the domain-separated message signed by BOTH `Ed25519` and `ML-DSA-65`.
///
/// Format: `"folio-release-artifact-v1\0" || be32(asset_name.len()) || asset_name || "\0" || sha512`
#[must_use]
pub fn build_artifact_signing_message(
    asset_name: &str,
    sha512: &[u8; SHA512_DIGEST_LEN],
) -> Vec<u8> {
    let name_bytes = asset_name.as_bytes();
    let mut msg =
        Vec::with_capacity(SIGNING_DOMAIN_PREFIX.len() + 4 + name_bytes.len() + 1 + SHA512_DIGEST_LEN);
    msg.extend_from_slice(SIGNING_DOMAIN_PREFIX);
    msg.extend_from_slice(&(name_bytes.len() as u32).to_be_bytes());
    msg.extend_from_slice(name_bytes);
    msg.push(0);
    msg.extend_from_slice(sha512);
    msg
}

/// Verifies `sig`'s asset binding and BOTH `Ed25519` and FIPS 204 `ML-DSA-65` signatures against
/// `pubkey`. Does not require the artifact bytes to have been downloaded yet.
pub fn verify_artifact_signature_header(
    sig: &HybridArtifactSignature,
    expected_asset_name: &str,
    pubkey: &HybridReleasePublicKey,
) -> Result<(), String> {
    if sig.asset_name != expected_asset_name {
        return Err(format!(
            "signature asset mismatch: signed for `{}`, expected `{expected_asset_name}`",
            sig.asset_name
        ));
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = pubkey;
        Err("hybrid Ed25519 + ML-DSA-65 signature verification is only supported on desktop".into())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let msg = build_artifact_signing_message(expected_asset_name, &sig.sha512);
        UnparsedPublicKey::new(&ED25519, &pubkey.ed25519)
            .verify(&msg, &sig.ed25519_sig)
            .map_err(|_| {
                format!("Ed25519 signature verification failed for {expected_asset_name}")
            })?;
        UnparsedPublicKey::new(&ML_DSA_65, &pubkey.ml_dsa_65)
            .verify(&msg, &sig.ml_dsa_65_sig)
            .map_err(|_| {
                format!("ML-DSA-65 signature verification failed for {expected_asset_name}")
            })?;
        Ok(())
    }
}

/// Verifies in constant time that a streamed artifact's `SHA-512` digest matches `sig.sha512`.
pub fn verify_artifact_digest(
    sig: &HybridArtifactSignature,
    actual_sha512: &[u8; SHA512_DIGEST_LEN],
) -> Result<(), String> {
    if !bool::from(actual_sha512.ct_eq(&sig.sha512)) {
        return Err(format!(
            "SHA-512 digest mismatch for {} (expected {}, got {})",
            sig.asset_name,
            hex::encode(sig.sha512),
            hex::encode(actual_sha512),
        ));
    }
    Ok(())
}

/// Verifies an in-memory artifact payload directly against its detached hybrid `.sig` bytes.
pub fn verify_artifact_bytes(
    asset_name: &str,
    bytes: &[u8],
    sig_bytes: &[u8],
    pubkey: &HybridReleasePublicKey,
) -> Result<(), String> {
    let sig = HybridArtifactSignature::from_bytes(sig_bytes)?;
    verify_artifact_signature_header(&sig, asset_name, pubkey)?;
    let actual = sha512_bytes(bytes);
    verify_artifact_digest(&sig, &actual)
}

/// Verifies a file on disk directly against its detached hybrid `.sig` bytes using streaming SHA-512.
pub fn verify_artifact_file(
    path: &Path,
    sig_bytes: &[u8],
    pubkey: &HybridReleasePublicKey,
) -> Result<(), String> {
    let asset_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("artifact path `{}` has no valid UTF-8 filename", path.display()))?;
    let sig = HybridArtifactSignature::from_bytes(sig_bytes)?;
    verify_artifact_signature_header(&sig, asset_name, pubkey)?;
    let actual = sha512_file(path)?;
    verify_artifact_digest(&sig, &actual)
}

fn non_comment_lines(raw: &str) -> impl Iterator<Item = &str> {
    raw.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
}

fn validate_asset_name(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name.len() > 256
        || name.contains(['\0', '\r', '\n', '/', '\\'])
    {
        return Err(format!("invalid release artifact filename `{name}`"));
    }
    Ok(())
}

fn decode_fixed_hex<const N: usize>(raw: &str, label: &str) -> Result<[u8; N], String> {
    if raw.len() != N * 2 || !raw.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!(
            "invalid {label}: expected {} hex chars, got {}",
            N * 2,
            raw.len()
        ));
    }
    let decoded = hex::decode(raw).map_err(|e| format!("invalid hex {label}: {e}"))?;
    decoded
        .try_into()
        .map_err(|_| format!("invalid {label} length"))
}
