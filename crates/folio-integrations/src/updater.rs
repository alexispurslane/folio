//! Self-contained Linux AppImage auto-updater watching GitHub Releases with `ETag` caching,
//! HTTPS host allowlisting across initial requests and redirects, DNS public-IP enforcement,
//! direct hybrid classical + post-quantum (`Ed25519` + FIPS 204 `ML-DSA-65`) artifact signature
//! verification over `Folio-<tag>-<arch>.AppImage.sig`, ELF header validation, `fchmod`
//! permission preservation, and atomic same-directory replacement.

use crate::release_sig::HybridReleasePublicKey;
#[cfg(not(target_arch = "wasm32"))]
use crate::release_sig::{
    HybridArtifactSignature, SHA512_DIGEST_LEN, verify_artifact_digest,
    verify_artifact_signature_header,
};
#[cfg(not(target_arch = "wasm32"))]
use aws_lc_rs::digest::{Context, SHA512};
#[cfg(not(target_arch = "wasm32"))]
use aws_lc_rs::rand::{SecureRandom, SystemRandom};
#[cfg(not(target_arch = "wasm32"))]
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
#[cfg(not(target_arch = "wasm32"))]
use reqwest::redirect::Policy;
use serde::Deserialize;
use std::cmp::Ordering;
use std::ffi::OsString;
use std::fmt;
#[cfg(not(target_arch = "wasm32"))]
use std::fs::{self, File, OpenOptions};
#[cfg(not(target_arch = "wasm32"))]
use std::io::{self, Write};
use std::net::Ipv4Addr;
#[cfg(not(target_arch = "wasm32"))]
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
#[cfg(not(target_arch = "wasm32"))]
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::atomic::Ordering as AtomicOrdering;
use std::time::Duration;
use url::{Host, Url};

/// Default GitHub Releases API endpoint for Folio.
pub const DEFAULT_GITHUB_RELEASES_API_URL: &str =
    "https://api.github.com/repos/alexispurslane/folio/releases/latest";

/// Default GitHub Releases web page opened as fallback when the AppImage directory is read-only.
pub const DEFAULT_GITHUB_RELEASES_HTML_URL: &str =
    "https://github.com/alexispurslane/folio/releases/latest";

/// Hard upper bound on downloaded AppImage size (512 MiB) preventing runaway disk fills.
#[cfg(not(target_arch = "wasm32"))]
const MAX_APPIMAGE_BYTES: u64 = 512 * 1024 * 1024;
/// Hard upper bound on GitHub Releases API JSON payload (1 MiB).
#[cfg(not(target_arch = "wasm32"))]
const MAX_RELEASE_JSON_BYTES: usize = 1024 * 1024;
/// Hard upper bound on direct hybrid `Ed25519` + `ML-DSA-65` `.AppImage.sig` sidecar (16 KiB).
#[cfg(not(target_arch = "wasm32"))]
const MAX_SIGNATURE_BYTES: usize = 16 * 1024;
/// Checked-in pinned release hybrid public key (`Ed25519` + `ML-DSA-65`).
const PINNED_RELEASE_PUBKEY_TEXT: &str = include_str!("../release-signing.pub");
/// Maximum HTTP redirect hops followed by the updater client.
#[cfg(not(target_arch = "wasm32"))]
const MAX_UPDATER_REDIRECTS: usize = 5;
/// ELF file header magic shared by every Linux AppImage Type 2 runtime.
#[cfg(not(target_arch = "wasm32"))]
const ELF_MAGIC: [u8; 4] = [0x7f, b'E', b'L', b'F'];
/// Allowlisted GitHub hosts for release asset and checksum downloads.
const ALLOWED_DOWNLOAD_HOSTS: [&str; 4] = [
    "api.github.com",
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];

/// Parsed semantic version supporting optional pre-release ordering (`0.5.0-rc.1 < 0.5.0`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub prerelease: Option<String>,
}

impl fmt::Display for SemVer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.prerelease {
            Some(pre) => write!(f, "{}.{}.{}-{pre}", self.major, self.minor, self.patch),
            None => write!(f, "{}.{}.{}", self.major, self.minor, self.patch),
        }
    }
}

fn cmp_prerelease_id(a: &str, b: &str) -> Ordering {
    match (a.parse::<u64>(), b.parse::<u64>()) {
        (Ok(na), Ok(nb)) => na.cmp(&nb),
        (Ok(_), Err(_)) => Ordering::Less,
        (Err(_), Ok(_)) => Ordering::Greater,
        (Err(_), Err(_)) => a.cmp(b),
    }
}

fn cmp_prerelease(a: &str, b: &str) -> Ordering {
    let mut it_a = a.split('.');
    let mut it_b = b.split('.');
    loop {
        match (it_a.next(), it_b.next()) {
            (Some(sa), Some(sb)) => {
                let ord = cmp_prerelease_id(sa, sb);
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
        }
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.prerelease, &other.prerelease) {
                (None, None) => Ordering::Equal,
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (Some(a), Some(b)) => cmp_prerelease(a, b),
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// GitHub Release asset subset parsed from the Releases API response.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GitHubReleaseAsset {
    pub name: String,
    pub browser_download_url: String,
    #[serde(default)]
    pub size: Option<u64>,
}

/// GitHub Release payload subset parsed from `/repos/<owner>/<repo>/releases/latest`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GitHubRelease {
    pub tag_name: String,
    #[serde(default)]
    pub html_url: String,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub assets: Vec<GitHubReleaseAsset>,
}

/// Network origin allowlist enforced on every updater URL and HTTP redirect hop.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum UpdaterOriginPolicy {
    /// Production policy: HTTPS-only, allowlisted GitHub hosts (`api.github.com`, `github.com`,
    /// `objects.githubusercontent.com`, `release-assets.githubusercontent.com`), no embedded
    /// credentials, and public-IP DNS resolution only.
    #[default]
    GitHubReleases,
    /// Test-only policy restricting requests and redirects strictly to one bound loopback HTTP
    /// port (`http://127.0.0.1:<port>`). Never produced by `UpdaterConfig::from_current_env` in
    /// release builds.
    LoopbackMock { port: u16 },
}

/// Cryptographic authenticity policy for verifying `<asset>.sig` directly against the AppImage
/// binary before replacing the installed file.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum SignaturePolicy {
    /// Fail-closed default when no pinned hybrid release signing key was embedded at compile time.
    #[default]
    UnconfiguredFailClosed,
    /// Require a detached hybrid `Ed25519` + FIPS 204 `ML-DSA-65` signature
    /// (`Folio-<tag>-<arch>.AppImage.sig`) directly binding the asset filename and `SHA-512`
    /// digest of the AppImage binary against this pinned public key.
    RequireHybridPq(Box<HybridReleasePublicKey>),
}

/// Metadata for a newer AppImage release available for download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseUpdateInfo {
    pub tag_name: String,
    pub version: SemVer,
    pub html_url: String,
    pub body: String,
    pub asset_name: String,
    pub asset_url: String,
    pub asset_size: Option<u64>,
    pub checksums_url: Option<String>,
    pub signature_url: Option<String>,
}

/// Result of one GitHub Releases update check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateCheckOutcome {
    UpToDate {
        etag: Option<String>,
    },
    UpdateAvailable {
        info: Box<ReleaseUpdateInfo>,
        etag: Option<String>,
    },
}

/// Runtime configuration identifying the running AppImage and GitHub Releases endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdaterConfig {
    pub releases_api_url: String,
    pub current_version: SemVer,
    pub target_arch: String,
    pub appimage_path: PathBuf,
    pub origin_policy: UpdaterOriginPolicy,
    pub signature_policy: SignaturePolicy,
}

/// Loads the compile-time pinned hybrid `Ed25519` + `ML-DSA-65` release public key from
/// `FOLIO_RELEASE_HYBRID_PUBKEY` (if overridden at build time) or the checked-in
/// `crates/folio-integrations/release-signing.pub`. Returns `None` when unconfigured.
#[must_use]
pub fn compile_time_release_pubkey() -> Option<HybridReleasePublicKey> {
    let raw = option_env!("FOLIO_RELEASE_HYBRID_PUBKEY").unwrap_or(PINNED_RELEASE_PUBKEY_TEXT);
    let has_content = raw
        .lines()
        .map(str::trim)
        .any(|line| !line.is_empty() && !line.starts_with('#'));
    if !has_content {
        return None;
    }
    HybridReleasePublicKey::from_text(raw).ok()
}

/// Resolves the updater API URL and origin policy from an optional `FOLIO_UPDATE_API_URL` value.
///
/// When `allow_debug_override` is `false` (all release builds), `env_override` is ignored and the
/// canonical GitHub Releases API URL + [`UpdaterOriginPolicy::GitHubReleases`] is always returned.
/// When `allow_debug_override` is `true` (debug/test builds), an override is accepted only if it is
/// an allowlisted GitHub HTTPS API URL or an explicit `http://127.0.0.1:<port>/...` loopback URL.
pub fn resolve_env_api_url(
    env_override: Option<&str>,
    allow_debug_override: bool,
) -> Result<(String, UpdaterOriginPolicy), String> {
    if !allow_debug_override {
        return Ok((
            DEFAULT_GITHUB_RELEASES_API_URL.to_owned(),
            UpdaterOriginPolicy::GitHubReleases,
        ));
    }
    let Some(trimmed) = env_override.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok((
            DEFAULT_GITHUB_RELEASES_API_URL.to_owned(),
            UpdaterOriginPolicy::GitHubReleases,
        ));
    };
    if validate_updater_api_url(trimmed, &UpdaterOriginPolicy::GitHubReleases).is_ok() {
        return Ok((trimmed.to_owned(), UpdaterOriginPolicy::GitHubReleases));
    }
    let parsed = Url::parse(trimmed)
        .map_err(|e| format!("invalid FOLIO_UPDATE_API_URL `{trimmed}`: {e}"))?;
    if parsed.scheme() == "http"
        && parsed.username().is_empty()
        && parsed.password().is_none()
        && matches!(parsed.host(), Some(Host::Ipv4(ip)) if ip == Ipv4Addr::LOCALHOST)
        && let Some(port) = parsed.port()
    {
        return Ok((
            parsed.into(),
            UpdaterOriginPolicy::LoopbackMock { port },
        ));
    }
    Err(format!(
        "FOLIO_UPDATE_API_URL `{trimmed}` is not an allowlisted GitHub HTTPS or loopback URL"
    ))
}

impl UpdaterConfig {
    /// Detects a running Linux AppImage via `APPIMAGE` and builds an updater config.
    /// Returns `None` on non-Linux hosts or when Folio is not launched from an AppImage.
    pub fn from_current_env(current_version_str: &str) -> Option<Self> {
        #[cfg(not(target_os = "linux"))]
        {
            let _ = current_version_str;
            None
        }
        #[cfg(target_os = "linux")]
        {
            let raw_appimage = std::env::var_os("APPIMAGE")?;
            let appimage_path = resolve_appimage_target(Path::new(&raw_appimage)).ok()?;
            let current_version = parse_semver(current_version_str)?;
            let env_override = std::env::var("FOLIO_UPDATE_API_URL").ok();
            let allow_debug_override = cfg!(any(test, debug_assertions));
            let (releases_api_url, origin_policy) =
                resolve_env_api_url(env_override.as_deref(), allow_debug_override).ok()?;
            let signature_policy = match compile_time_release_pubkey() {
                Some(pubkey) => SignaturePolicy::RequireHybridPq(Box::new(pubkey)),
                None => SignaturePolicy::UnconfiguredFailClosed,
            };
            let target_arch = match std::env::consts::ARCH {
                "x86_64" => "x86_64",
                "aarch64" => "aarch64",
                other => other,
            }
            .to_owned();
            Some(Self {
                releases_api_url,
                current_version,
                target_arch,
                appimage_path,
                origin_policy,
                signature_policy,
            })
        }
    }
}

/// Parses a version string such as `v0.5.0`, `0.5.0`, or `v0.5.0-rc.1`.
#[must_use]
pub fn parse_semver(raw: &str) -> Option<SemVer> {
    let trimmed = raw.trim();
    let without_v = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    let without_build = without_v.split('+').next()?;
    let (core, prerelease) = match without_build.split_once('-') {
        Some((c, pre)) if !pre.is_empty() => (c, Some(pre.to_owned())),
        Some(_) => return None,
        None => (without_build, None),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(SemVer {
        major,
        minor,
        patch,
        prerelease,
    })
}

/// Returns the expected AppImage release asset filename for `tag_name` and CPU `arch`.
#[must_use]
pub fn expected_appimage_asset_name(tag_name: &str, arch: &str) -> String {
    format!("Folio-{tag_name}-{arch}.AppImage")
}

/// Returns the expected detached hybrid PQ signature sidecar filename for `tag_name` and CPU `arch`.
#[must_use]
pub fn expected_appimage_sig_name(tag_name: &str, arch: &str) -> String {
    format!("{}.sig", expected_appimage_asset_name(tag_name, arch))
}

/// Extracts the expected 64-character lowercase SHA-256 hex digest for `expected_filename`
/// from a GNU `SHA256SUMS.txt` file.
#[must_use]
pub fn parse_sha256sums(contents: &str, expected_filename: &str) -> Option<String> {
    let want = expected_filename.trim();
    if want.is_empty() {
        return None;
    }
    for raw_line in contents.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((digest_raw, rest)) = line.split_once(char::is_whitespace) else {
            continue;
        };
        if digest_raw.len() != 64 || !digest_raw.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let file_part = rest.trim_start();
        let file_part = file_part.strip_prefix('*').unwrap_or(file_part).trim();
        let normalized_name = file_part.strip_prefix("./").unwrap_or(file_part);
        if normalized_name == want {
            return Some(digest_raw.to_ascii_lowercase());
        }
    }
    None
}

fn validate_url_against_hosts(
    raw: &str,
    policy: &UpdaterOriginPolicy,
    allowed_github_hosts: &[&str],
    allow_github_in_mock: bool,
) -> Result<Url, String> {
    let parsed = Url::parse(raw.trim()).map_err(|e| format!("invalid updater URL `{raw}`: {e}"))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("updater URL must not contain embedded credentials".into());
    }
    match policy {
        UpdaterOriginPolicy::GitHubReleases => {
            check_github_https_host(&parsed, allowed_github_hosts)?;
            Ok(parsed)
        }
        UpdaterOriginPolicy::LoopbackMock { port } => {
            if parsed.scheme() == "http"
                && matches!(parsed.host(), Some(Host::Ipv4(ip)) if ip == Ipv4Addr::LOCALHOST)
                && parsed.port() == Some(*port)
            {
                return Ok(parsed);
            }
            if allow_github_in_mock && check_github_https_host(&parsed, allowed_github_hosts).is_ok()
            {
                return Ok(parsed);
            }
            Err(format!(
                "updater URL `{raw}` violates loopback mock origin policy (expected http://127.0.0.1:{port})"
            ))
        }
    }
}

fn check_github_https_host(parsed: &Url, allowed_hosts: &[&str]) -> Result<(), String> {
    if parsed.scheme() != "https" {
        return Err(format!(
            "updater URL scheme `{}` is forbidden; HTTPS is required",
            parsed.scheme()
        ));
    }
    let Some(Host::Domain(domain)) = parsed.host() else {
        return Err("updater URL must use an allowlisted GitHub domain, not an IP literal".into());
    };
    let lower = domain.trim_end_matches('.').to_ascii_lowercase();
    if allowed_hosts.iter().any(|h| *h == lower) {
        Ok(())
    } else {
        Err(format!(
            "updater URL host `{domain}` is not in the GitHub release allowlist"
        ))
    }
}

/// Validates a GitHub Releases metadata API URL against `policy`.
pub fn validate_updater_api_url(raw: &str, policy: &UpdaterOriginPolicy) -> Result<Url, String> {
    validate_url_against_hosts(raw, policy, &["api.github.com"], false)
}

/// Validates an AppImage, `SHA256SUMS.txt`, or `SHA256SUMS.txt.sig` download URL against `policy`.
pub fn validate_updater_download_url(
    raw: &str,
    policy: &UpdaterOriginPolicy,
) -> Result<Url, String> {
    validate_url_against_hosts(raw, policy, &ALLOWED_DOWNLOAD_HOSTS, false)
}

/// Validates a release page `html_url` before displaying or opening it in the OS browser.
pub fn validate_release_html_url(raw: &str, policy: &UpdaterOriginPolicy) -> Result<Url, String> {
    validate_url_against_hosts(raw, policy, &["github.com"], true)
}

#[cfg(not(target_arch = "wasm32"))]
struct UpdaterPublicDnsResolver;

#[cfg(not(target_arch = "wasm32"))]
impl Resolve for UpdaterPublicDnsResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_owned();
        Box::pin(async move {
            let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 0))
                .await
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>)?
                .collect();
            if addrs.is_empty() || addrs.iter().any(|a| !folio_cite::is_public_ip(a.ip())) {
                return Err(Box::new(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("updater blocked non-public IP resolution for `{host}`"),
                )) as Box<dyn std::error::Error + Send + Sync>);
            }
            let iter: Addrs = Box::new(addrs.into_iter());
            Ok(iter)
        })
    }
}

/// Builds a hardened `reqwest::Client` for AppImage update checks and downloads.
///
/// Every redirect hop (capped at 5) is validated against `policy`, and production builds enforce
/// public-IP-only DNS resolution via `folio_cite::is_public_ip`.
#[must_use]
pub fn build_updater_http_client(timeout: Duration, policy: UpdaterOriginPolicy) -> reqwest::Client {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (timeout, policy);
        reqwest::Client::new()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let redirect_policy = policy.clone();
        let redirect = Policy::custom(move |attempt| {
            if attempt.previous().len() >= MAX_UPDATER_REDIRECTS {
                return attempt.error("updater exceeded maximum redirect hops");
            }
            if let Err(err) =
                validate_updater_download_url(attempt.url().as_str(), &redirect_policy)
            {
                return attempt.error(io::Error::new(io::ErrorKind::PermissionDenied, err));
            }
            attempt.follow()
        });
        let mut builder = reqwest::Client::builder()
            .timeout(timeout)
            .redirect(redirect);
        if matches!(policy, UpdaterOriginPolicy::GitHubReleases) {
            builder = builder.dns_resolver(Arc::new(UpdaterPublicDnsResolver));
        }
        folio_cite::apply_platform_tls_roots(builder)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    }
}

/// Selects an applicable newer AppImage update from a parsed GitHub Release payload under the
/// production [`UpdaterOriginPolicy::GitHubReleases`] policy.
pub fn select_release_update(
    release: &GitHubRelease,
    current: &SemVer,
    arch: &str,
) -> Result<Option<ReleaseUpdateInfo>, String> {
    select_release_update_with_policy(release, current, arch, &UpdaterOriginPolicy::GitHubReleases)
}

/// Selects an applicable newer AppImage update from a parsed GitHub Release payload, enforcing
/// prerelease filtering, exact tag+architecture filename matching, and URL allowlist validation.
pub fn select_release_update_with_policy(
    release: &GitHubRelease,
    current: &SemVer,
    arch: &str,
    policy: &UpdaterOriginPolicy,
) -> Result<Option<ReleaseUpdateInfo>, String> {
    if release.draft || release.prerelease {
        return Ok(None);
    }
    let Some(version) = parse_semver(&release.tag_name) else {
        return Err(format!(
            "unrecognized release tag version `{}`",
            release.tag_name
        ));
    };
    if version.prerelease.is_some() && current.prerelease.is_none() {
        return Ok(None);
    }
    if version <= *current {
        return Ok(None);
    }

    let exact_name = expected_appimage_asset_name(&release.tag_name, arch);
    let Some(asset) = release.assets.iter().find(|a| a.name == exact_name) else {
        return Ok(None);
    };
    let asset_url = validate_updater_download_url(&asset.browser_download_url, policy)?.into();

    let checksums_url = match release
        .assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case("SHA256SUMS.txt"))
    {
        Some(a) => Some(validate_updater_download_url(&a.browser_download_url, policy)?.into()),
        None => None,
    };

    let exact_sig_name = expected_appimage_sig_name(&release.tag_name, arch);
    let signature_url = match release.assets.iter().find(|a| a.name == exact_sig_name) {
        Some(a) => Some(validate_updater_download_url(&a.browser_download_url, policy)?.into()),
        None => None,
    };

    let html_url = if release.html_url.trim().is_empty() {
        DEFAULT_GITHUB_RELEASES_HTML_URL.to_owned()
    } else {
        validate_release_html_url(&release.html_url, policy)?.into()
    };

    Ok(Some(ReleaseUpdateInfo {
        tag_name: release.tag_name.clone(),
        version,
        html_url,
        body: release.body.clone().unwrap_or_default(),
        asset_name: asset.name.clone(),
        asset_url,
        asset_size: asset.size,
        checksums_url,
        signature_url,
    }))
}

#[cfg(not(target_arch = "wasm32"))]
fn random_hex_16() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| "system CSPRNG failed while generating temporary filename".to_owned())?;
    Ok(hex::encode(bytes))
}

/// Resolves an `APPIMAGE` path against `base_dir`, canonicalizing relative paths and symlinks
/// while refusing symlinks that cross Unix file-owner boundaries.
#[cfg(target_arch = "wasm32")]
pub fn resolve_appimage_target_with_base(
    _appimage_path: &Path,
    _base_dir: &Path,
) -> Result<PathBuf, String> {
    Err("AppImage updater is only supported on Linux desktop".into())
}

/// Resolves an `APPIMAGE` path against `base_dir`, canonicalizing relative paths and symlinks
/// while refusing symlinks that cross Unix file-owner boundaries.
#[cfg(not(target_arch = "wasm32"))]
pub fn resolve_appimage_target_with_base(
    appimage_path: &Path,
    base_dir: &Path,
) -> Result<PathBuf, String> {
    let candidate = if appimage_path.is_absolute() {
        appimage_path.to_path_buf()
    } else {
        base_dir.join(appimage_path)
    };
    let link_meta = fs::symlink_metadata(&candidate)
        .map_err(|e| format!("cannot inspect AppImage path `{}`: {e}", candidate.display()))?;
    let canonical = fs::canonicalize(&candidate)
        .map_err(|e| format!("cannot resolve AppImage path `{}`: {e}", candidate.display()))?;
    let target_meta = fs::metadata(&canonical)
        .map_err(|e| format!("cannot inspect resolved AppImage `{}`: {e}", canonical.display()))?;
    if !target_meta.is_file() {
        return Err(format!(
            "resolved AppImage path `{}` is not a regular file",
            canonical.display()
        ));
    }
    #[cfg(unix)]
    if link_meta.file_type().is_symlink() {
        use std::os::unix::fs::MetadataExt;
        if link_meta.uid() != target_meta.uid() {
            return Err("refusing to follow AppImage symlink across different file owners".into());
        }
    }
    Ok(canonical)
}

#[cfg(not(target_arch = "wasm32"))]
fn resolve_appimage_target(appimage_path: &Path) -> Result<PathBuf, String> {
    let cwd = std::env::current_dir()
        .map_err(|e| format!("cannot determine current working directory: {e}"))?;
    resolve_appimage_target_with_base(appimage_path, &cwd)
}

#[cfg(not(target_arch = "wasm32"))]
fn open_private_new_file(path: &Path) -> io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)
}

/// Returns `true` when Folio can create a sibling staging file next to the resolved `appimage_path`.
#[must_use]
pub fn is_appimage_dir_writable(appimage_path: &Path) -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = appimage_path;
        false
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let Ok(resolved) = resolve_appimage_target(appimage_path) else {
            return false;
        };
        let Some(parent) = resolved.parent() else {
            return false;
        };
        if !parent.is_dir() {
            return false;
        }
        let Ok(rand_hex) = random_hex_16() else {
            return false;
        };
        let probe = parent.join(format!(".folio-update-probe-{rand_hex}"));
        match open_private_new_file(&probe) {
            Ok(_) => {
                let _ = fs::remove_file(&probe);
                true
            }
            Err(_) => false,
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
async fn read_bounded_bytes(
    mut resp: reqwest::Response,
    max_bytes: usize,
    label: &str,
) -> Result<Vec<u8>, String> {
    if let Some(len) = resp.content_length()
        && len > max_bytes as u64
    {
        return Err(format!("{label} exceeds maximum allowed size ({max_bytes} bytes)"));
    }
    let hint = resp
        .content_length()
        .and_then(|l| usize::try_from(l).ok())
        .unwrap_or(4096)
        .min(max_bytes);
    let mut buf = Vec::with_capacity(hint);
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("failed to read {label}: {e}"))?
    {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(format!("{label} exceeds maximum allowed size ({max_bytes} bytes)"));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

/// Queries GitHub Releases (sending `If-None-Match` when `etag` is present) and returns whether
/// a newer AppImage release is available.
#[cfg(target_arch = "wasm32")]
pub async fn check_for_appimage_update(
    _client: &reqwest::Client,
    _cfg: &UpdaterConfig,
    _etag: Option<&str>,
) -> Result<UpdateCheckOutcome, String> {
    Err("AppImage updater is only supported on Linux desktop".into())
}

/// Queries GitHub Releases (sending `If-None-Match` when `etag` is present) and returns whether
/// a newer AppImage release is available.
#[cfg(not(target_arch = "wasm32"))]
pub async fn check_for_appimage_update(
    client: &reqwest::Client,
    cfg: &UpdaterConfig,
    etag: Option<&str>,
) -> Result<UpdateCheckOutcome, String> {
    let api_url = validate_updater_api_url(&cfg.releases_api_url, &cfg.origin_policy)?;
    let mut req = client
        .get(api_url)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .header("User-Agent", format!("Folio/{}", cfg.current_version));
    if let Some(tag) = etag.map(str::trim).filter(|s| !s.is_empty()) {
        req = req.header("If-None-Match", tag);
    }

    let resp = req
        .send()
        .await
        .map_err(|e| format!("failed to reach GitHub Releases: {e}"))?;
    validate_updater_download_url(resp.url().as_str(), &cfg.origin_policy)?;
    let resp_etag = resp
        .headers()
        .get(reqwest::header::ETAG)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);

    if resp.status() == reqwest::StatusCode::NOT_MODIFIED {
        return Ok(UpdateCheckOutcome::UpToDate {
            etag: resp_etag.or_else(|| etag.map(str::to_owned)),
        });
    }
    if !resp.status().is_success() {
        return Err(format!(
            "GitHub Releases check returned HTTP {}",
            resp.status().as_u16()
        ));
    }

    let body_bytes = read_bounded_bytes(resp, MAX_RELEASE_JSON_BYTES, "GitHub Releases JSON").await?;
    let release: GitHubRelease = serde_json::from_slice(&body_bytes)
        .map_err(|e| format!("failed to parse GitHub Releases JSON: {e}"))?;
    match select_release_update_with_policy(
        &release,
        &cfg.current_version,
        &cfg.target_arch,
        &cfg.origin_policy,
    )? {
        Some(info) => Ok(UpdateCheckOutcome::UpdateAvailable {
            info: Box::new(info),
            etag: resp_etag,
        }),
        None => Ok(UpdateCheckOutcome::UpToDate { etag: resp_etag }),
    }
}

#[cfg(not(target_arch = "wasm32"))]
struct TempFileGuard {
    path: Option<PathBuf>,
}

#[cfg(not(target_arch = "wasm32"))]
impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn disarm(&mut self) {
        self.path = None;
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if let Some(ref p) = self.path {
            let _ = fs::remove_file(p);
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
async fn fetch_verified_artifact_signature(
    client: &reqwest::Client,
    cfg: &UpdaterConfig,
    info: &ReleaseUpdateInfo,
    pubkey: &HybridReleasePublicKey,
) -> Result<HybridArtifactSignature, String> {
    let Some(ref sig_raw) = info.signature_url else {
        return Err(format!(
            "release is missing {}.sig; refusing unsigned AppImage install",
            info.asset_name
        ));
    };
    let sig_url = validate_updater_download_url(sig_raw, &cfg.origin_policy)?;

    let sig_resp = client
        .get(sig_url)
        .header("User-Agent", format!("Folio/{}", cfg.current_version))
        .send()
        .await
        .map_err(|e| format!("failed to download {}.sig: {e}", info.asset_name))?;
    validate_updater_download_url(sig_resp.url().as_str(), &cfg.origin_policy)?;
    if !sig_resp.status().is_success() {
        return Err(format!(
            "{}.sig download returned HTTP {}",
            info.asset_name,
            sig_resp.status().as_u16()
        ));
    }
    let sig_label = format!("{}.sig", info.asset_name);
    let sig_bytes = read_bounded_bytes(sig_resp, MAX_SIGNATURE_BYTES, &sig_label).await?;
    let sig = HybridArtifactSignature::from_bytes(&sig_bytes)?;
    verify_artifact_signature_header(&sig, &info.asset_name, pubkey)?;
    Ok(sig)
}

#[cfg(not(target_arch = "wasm32"))]
fn create_staging_path(resolved_target: &Path, tag_name: &str) -> Result<PathBuf, String> {
    let parent = resolved_target
        .parent()
        .ok_or_else(|| "AppImage path has no parent directory".to_owned())?;
    let safe_tag: String = tag_name
        .chars()
        .take(32)
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let rand_hex = random_hex_16()?;
    Ok(parent.join(format!(".folio-update-{safe_tag}-{rand_hex}.tmp")))
}

#[cfg(not(target_arch = "wasm32"))]
async fn stream_and_hash_appimage<F>(
    mut resp: reqwest::Response,
    file: &mut File,
    total_hint: Option<u64>,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> Result<([u8; SHA512_DIGEST_LEN], [u8; 4], u64), String>
where
    F: FnMut(u64, Option<u64>) + Send,
{
    if let Some(len) = resp.content_length()
        && len > MAX_APPIMAGE_BYTES
    {
        return Err("AppImage Content-Length exceeds 512 MiB safety limit".into());
    }
    let total = resp.content_length().or(total_hint);
    let mut hasher = Context::new(&SHA512);
    let mut downloaded = 0u64;
    let mut magic = [0u8; 4];
    let mut magic_len = 0usize;

    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("download stream interrupted: {e}"))?
    {
        if cancel.load(AtomicOrdering::Acquire) {
            return Err("Update download canceled".into());
        }
        downloaded = downloaded.saturating_add(chunk.len() as u64);
        if downloaded > MAX_APPIMAGE_BYTES {
            return Err("AppImage download exceeded 512 MiB safety limit".into());
        }
        if magic_len < 4 {
            let need = (4 - magic_len).min(chunk.len());
            magic[magic_len..magic_len + need].copy_from_slice(&chunk[..need]);
            magic_len += need;
        }
        hasher.update(&chunk);
        file.write_all(&chunk)
            .map_err(|e| format!("failed to write staged AppImage: {e}"))?;
        on_progress(downloaded, total);
    }

    if magic_len < 4 {
        return Err("downloaded AppImage is truncated (missing ELF header)".into());
    }
    let digest = hasher.finish();
    let sha512: [u8; SHA512_DIGEST_LEN] = digest
        .as_ref()
        .try_into()
        .map_err(|_| "unexpected SHA-512 digest length".to_owned())?;
    Ok((sha512, magic, downloaded))
}

#[cfg(not(target_arch = "wasm32"))]
fn validate_upgrade_preconditions<'a>(
    cfg: &'a UpdaterConfig,
    info: &ReleaseUpdateInfo,
) -> Result<&'a HybridReleasePublicKey, String> {
    if parse_semver(&info.tag_name).as_ref() != Some(&info.version) {
        return Err(format!(
            "release tag `{}` does not match version {}",
            info.tag_name, info.version
        ));
    }
    if info.version.prerelease.is_some() && cfg.current_version.prerelease.is_none() {
        return Err(format!(
            "refusing to install prerelease `{}` on stable channel",
            info.version
        ));
    }
    if info.version <= cfg.current_version {
        return Err(format!(
            "refusing AppImage downgrade or reinstall ({} -> {})",
            cfg.current_version, info.version
        ));
    }
    let expected_name = expected_appimage_asset_name(&info.tag_name, &cfg.target_arch);
    if info.asset_name != expected_name {
        return Err(format!(
            "unexpected AppImage asset `{}` (expected `{expected_name}`)",
            info.asset_name
        ));
    }
    match &cfg.signature_policy {
        SignaturePolicy::RequireHybridPq(pubkey) => Ok(pubkey.as_ref()),
        SignaturePolicy::UnconfiguredFailClosed => Err(
            "automatic AppImage install is disabled because no pinned hybrid release signing key is configured; download the update manually from GitHub Releases"
                .into(),
        ),
    }
}

#[cfg(unix)]
fn preserved_executable_mode(resolved_target: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    match fs::metadata(resolved_target) {
        Ok(meta) => {
            let existing = meta.permissions().mode() & 0o755;
            existing | 0o700
        }
        Err(_) => 0o755,
    }
}

/// Downloads the target AppImage into a `0600` CSPRNG sibling temp file next to the resolved
/// AppImage target, verifies its direct hybrid `Ed25519` + FIPS 204 `ML-DSA-65` signature
/// (`<asset>.sig`) and streaming `SHA-512` digest plus ELF header, applies preserved executable
/// permissions via `fchmod` before closing, and atomically replaces the resolved target.
#[cfg(target_arch = "wasm32")]
pub async fn download_verify_and_install_appimage<F>(
    _client: &reqwest::Client,
    _cfg: &UpdaterConfig,
    _info: &ReleaseUpdateInfo,
    _cancel: Arc<AtomicBool>,
    _on_progress: F,
) -> Result<PathBuf, String>
where
    F: FnMut(u64, Option<u64>) + Send,
{
    Err("AppImage updater is only supported on Linux desktop".into())
}

/// Downloads the target AppImage into a `0600` CSPRNG sibling temp file next to the resolved
/// AppImage target, verifies its direct hybrid `Ed25519` + FIPS 204 `ML-DSA-65` signature
/// (`<asset>.sig`) and streaming `SHA-512` digest plus ELF header, applies preserved executable
/// permissions via `fchmod` before closing, and atomically replaces the resolved target.
#[cfg(not(target_arch = "wasm32"))]
pub async fn download_verify_and_install_appimage<F>(
    client: &reqwest::Client,
    cfg: &UpdaterConfig,
    info: &ReleaseUpdateInfo,
    cancel: Arc<AtomicBool>,
    on_progress: F,
) -> Result<PathBuf, String>
where
    F: FnMut(u64, Option<u64>) + Send,
{
    if cancel.load(AtomicOrdering::Acquire) {
        return Err("Update download canceled".into());
    }
    let pubkey = validate_upgrade_preconditions(cfg, info)?;
    let asset_url = validate_updater_download_url(&info.asset_url, &cfg.origin_policy)?;
    let resolved_target = resolve_appimage_target(&cfg.appimage_path)?;

    let verified_sig = fetch_verified_artifact_signature(client, cfg, info, pubkey).await?;
    if cancel.load(AtomicOrdering::Acquire) {
        return Err("Update download canceled".into());
    }

    let tmp_path = create_staging_path(&resolved_target, &info.tag_name)?;
    let mut guard = TempFileGuard::new(tmp_path.clone());
    let mut file = open_private_new_file(&tmp_path)
        .map_err(|e| format!("cannot write update next to AppImage: {e}"))?;

    let resp = client
        .get(asset_url)
        .header("User-Agent", format!("Folio/{}", cfg.current_version))
        .send()
        .await
        .map_err(|e| format!("failed to download AppImage: {e}"))?;
    validate_updater_download_url(resp.url().as_str(), &cfg.origin_policy)?;
    if !resp.status().is_success() {
        return Err(format!(
            "AppImage download returned HTTP {}",
            resp.status().as_u16()
        ));
    }

    let (actual_sha512, magic, _bytes) =
        stream_and_hash_appimage(resp, &mut file, info.asset_size, &cancel, on_progress).await?;

    if magic != ELF_MAGIC {
        return Err("downloaded file is not a valid Linux ELF AppImage".into());
    }
    verify_artifact_digest(&verified_sig, &actual_sha512)?;

    file.sync_all()
        .map_err(|e| format!("failed to sync staged AppImage: {e}"))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = preserved_executable_mode(&resolved_target);
        file.set_permissions(fs::Permissions::from_mode(mode))
            .map_err(|e| format!("failed to mark AppImage executable via fchmod: {e}"))?;
    }
    drop(file);

    if let Err(err) = fs::rename(&tmp_path, &resolved_target) {
        if err.kind() == io::ErrorKind::CrossesDevices || err.raw_os_error() == Some(18) {
            return Err(
                "cannot replace AppImage across different filesystems (EXDEV); download the update manually from GitHub Releases"
                    .into(),
            );
        }
        return Err(format!("failed to replace AppImage atomically: {err}"));
    }
    guard.disarm();

    if let Some(parent) = resolved_target.parent()
        && let Ok(dir) = File::open(parent)
    {
        let _ = dir.sync_all();
    }

    Ok(resolved_target)
}

/// Launches the newly replaced AppImage binary detached so the current process can exit cleanly,
/// scrubbing stale AppImage mount variables (`APPDIR`, `APPIMAGE`, `ARGV0`, `OWD`, and old
/// `$APPDIR` entries in `LD_LIBRARY_PATH`) so the new runtime loads its own libraries.
#[cfg(target_arch = "wasm32")]
pub fn relaunch_appimage(_appimage_path: &Path, _args: &[OsString]) -> Result<(), String> {
    Err("AppImage updater is only supported on Linux desktop".into())
}

/// Launches the newly replaced AppImage binary detached so the current process can exit cleanly,
/// scrubbing stale AppImage mount variables (`APPDIR`, `APPIMAGE`, `ARGV0`, `OWD`, and old
/// `$APPDIR` entries in `LD_LIBRARY_PATH`) so the new runtime loads its own libraries.
#[cfg(not(target_arch = "wasm32"))]
pub fn relaunch_appimage(appimage_path: &Path, args: &[OsString]) -> Result<(), String> {
    let mut cmd = Command::new(appimage_path);
    cmd.args(args)
        .env_remove("APPDIR")
        .env_remove("APPIMAGE")
        .env_remove("ARGV0")
        .env_remove("OWD");
    if let Some(old_appdir) = std::env::var_os("APPDIR")
        && let Some(ld_path) = std::env::var_os("LD_LIBRARY_PATH")
    {
        let old_dir = PathBuf::from(&old_appdir);
        let filtered: Vec<PathBuf> = std::env::split_paths(&ld_path)
            .filter(|entry| !entry.starts_with(&old_dir))
            .collect();
        if filtered.is_empty() {
            cmd.env_remove("LD_LIBRARY_PATH");
        } else if let Ok(joined) = std::env::join_paths(filtered) {
            cmd.env("LD_LIBRARY_PATH", joined);
        }
    }
    cmd.spawn()
        .map(|_| ())
        .map_err(|e| format!("failed to relaunch {}: {e}", appimage_path.display()))
}
