//! Self-contained Linux AppImage auto-updater watching GitHub Releases with `ETag` caching,
//! `SHA256SUMS.txt` verification, ELF header validation, and atomic same-directory replacement.

use aws_lc_rs::digest::{Context, SHA256};
use serde::Deserialize;
use std::cmp::Ordering;
use std::ffi::OsString;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering as AtomicOrdering};
use subtle::ConstantTimeEq;

/// Default GitHub Releases API endpoint for Folio.
pub const DEFAULT_GITHUB_RELEASES_API_URL: &str =
    "https://api.github.com/repos/alexispurslane/folio/releases/latest";

/// Default GitHub Releases web page opened as fallback when the AppImage directory is read-only.
pub const DEFAULT_GITHUB_RELEASES_HTML_URL: &str =
    "https://github.com/alexispurslane/folio/releases/latest";

/// Hard upper bound on downloaded AppImage size (512 MiB) preventing runaway disk fills.
const MAX_APPIMAGE_BYTES: u64 = 512 * 1024 * 1024;
/// Hard upper bound on `SHA256SUMS.txt` response size (256 KiB).
const MAX_CHECKSUMS_BYTES: usize = 256 * 1024;
/// ELF file header magic shared by every Linux AppImage Type 2 runtime.
const ELF_MAGIC: [u8; 4] = [0x7f, b'E', b'L', b'F'];

static TEMP_NONCE: AtomicU64 = AtomicU64::new(1);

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
            let appimage_path = PathBuf::from(raw_appimage);
            if !appimage_path.is_file() {
                return None;
            }
            let current_version = parse_semver(current_version_str)?;
            let releases_api_url = std::env::var("FOLIO_UPDATE_API_URL")
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| DEFAULT_GITHUB_RELEASES_API_URL.to_owned());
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

/// Selects an applicable newer AppImage update from a parsed GitHub Release payload.
pub fn select_release_update(
    release: &GitHubRelease,
    current: &SemVer,
    arch: &str,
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
    if version <= *current {
        return Ok(None);
    }

    let exact_name = expected_appimage_asset_name(&release.tag_name, arch);
    let suffix = format!("-{arch}.AppImage");
    let asset = release
        .assets
        .iter()
        .find(|a| a.name == exact_name)
        .or_else(|| {
            release
                .assets
                .iter()
                .find(|a| a.name.starts_with("Folio-") && a.name.ends_with(&suffix))
        });
    let Some(asset) = asset else {
        return Ok(None);
    };

    let checksums_url = release
        .assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case("SHA256SUMS.txt"))
        .map(|a| a.browser_download_url.clone());

    let html_url = if release.html_url.trim().is_empty() {
        DEFAULT_GITHUB_RELEASES_HTML_URL.to_owned()
    } else {
        release.html_url.clone()
    };

    Ok(Some(ReleaseUpdateInfo {
        tag_name: release.tag_name.clone(),
        version,
        html_url,
        body: release.body.clone().unwrap_or_default(),
        asset_name: asset.name.clone(),
        asset_url: asset.browser_download_url.clone(),
        asset_size: asset.size,
        checksums_url,
    }))
}

/// Returns `true` when Folio can create a sibling staging file next to `appimage_path`.
#[must_use]
pub fn is_appimage_dir_writable(appimage_path: &Path) -> bool {
    let Some(parent) = appimage_path.parent() else {
        return false;
    };
    if !parent.is_dir() {
        return false;
    }
    let nonce = TEMP_NONCE.fetch_add(1, AtomicOrdering::Relaxed);
    let probe = parent.join(format!(".folio-update-probe-{}-{nonce}", std::process::id()));
    match OpenOptions::new().write(true).create_new(true).open(&probe) {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// Queries GitHub Releases (sending `If-None-Match` when `etag` is present) and returns whether
/// a newer AppImage release is available.
pub async fn check_for_appimage_update(
    client: &reqwest::Client,
    cfg: &UpdaterConfig,
    etag: Option<&str>,
) -> Result<UpdateCheckOutcome, String> {
    let mut req = client
        .get(&cfg.releases_api_url)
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

    let body_bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("failed to read GitHub Releases response: {e}"))?;
    let release: GitHubRelease = serde_json::from_slice(&body_bytes)
        .map_err(|e| format!("failed to parse GitHub Releases JSON: {e}"))?;
    match select_release_update(&release, &cfg.current_version, &cfg.target_arch)? {
        Some(info) => Ok(UpdateCheckOutcome::UpdateAvailable {
            info: Box::new(info),
            etag: resp_etag,
        }),
        None => Ok(UpdateCheckOutcome::UpToDate { etag: resp_etag }),
    }
}

struct TempFileGuard {
    path: Option<PathBuf>,
}

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if let Some(ref p) = self.path {
            let _ = fs::remove_file(p);
        }
    }
}

async fn fetch_expected_sha256(
    client: &reqwest::Client,
    cfg: &UpdaterConfig,
    info: &ReleaseUpdateInfo,
) -> Result<String, String> {
    let Some(ref sums_url) = info.checksums_url else {
        return Err("release is missing SHA256SUMS.txt; refusing unverified AppImage install".into());
    };
    let resp = client
        .get(sums_url)
        .header("User-Agent", format!("Folio/{}", cfg.current_version))
        .send()
        .await
        .map_err(|e| format!("failed to download SHA256SUMS.txt: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!(
            "SHA256SUMS.txt download returned HTTP {}",
            resp.status().as_u16()
        ));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("failed to read SHA256SUMS.txt: {e}"))?;
    if bytes.len() > MAX_CHECKSUMS_BYTES {
        return Err("SHA256SUMS.txt exceeds maximum allowed size".into());
    }
    let text = String::from_utf8_lossy(&bytes);
    parse_sha256sums(&text, &info.asset_name).ok_or_else(|| {
        format!(
            "SHA256SUMS.txt does not contain a checksum for {}",
            info.asset_name
        )
    })
}

fn create_staging_path(appimage_path: &Path, tag_name: &str) -> Result<PathBuf, String> {
    let parent = appimage_path
        .parent()
        .ok_or_else(|| "AppImage path has no parent directory".to_owned())?;
    let safe_tag: String = tag_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let nonce = TEMP_NONCE.fetch_add(1, AtomicOrdering::Relaxed);
    Ok(parent.join(format!(
        ".folio-update-{safe_tag}-{}-{nonce}.tmp",
        std::process::id()
    )))
}

async fn stream_and_hash_appimage<F>(
    mut resp: reqwest::Response,
    file: &mut File,
    total_hint: Option<u64>,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> Result<(String, [u8; 4], u64), String>
where
    F: FnMut(u64, Option<u64>) + Send,
{
    let total = resp.content_length().or(total_hint);
    let mut hasher = Context::new(&SHA256);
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
    let digest_hex = hex::encode(hasher.finish().as_ref());
    Ok((digest_hex, magic, downloaded))
}

/// Downloads the target AppImage into a hidden sibling temp file, verifies its SHA-256 digest
/// against `SHA256SUMS.txt` and ELF header, sets mode `0755`, and atomically replaces
/// `cfg.appimage_path`.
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

    let expected_sha256 = fetch_expected_sha256(client, cfg, info).await?;
    if cancel.load(AtomicOrdering::Acquire) {
        return Err("Update download canceled".into());
    }

    let tmp_path = create_staging_path(&cfg.appimage_path, &info.tag_name)?;
    let mut guard = TempFileGuard::new(tmp_path.clone());
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp_path)
        .map_err(|e| format!("cannot write update next to AppImage: {e}"))?;

    let resp = client
        .get(&info.asset_url)
        .header("User-Agent", format!("Folio/{}", cfg.current_version))
        .send()
        .await
        .map_err(|e| format!("failed to download AppImage: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!(
            "AppImage download returned HTTP {}",
            resp.status().as_u16()
        ));
    }

    let (actual_sha256, magic, _bytes) =
        stream_and_hash_appimage(resp, &mut file, info.asset_size, &cancel, on_progress).await?;

    if magic != ELF_MAGIC {
        return Err("downloaded file is not a valid Linux ELF AppImage".into());
    }
    if !bool::from(actual_sha256.as_bytes().ct_eq(expected_sha256.as_bytes())) {
        return Err(format!(
            "SHA-256 checksum mismatch for {} (expected {expected_sha256}, got {actual_sha256})",
            info.asset_name
        ));
    }

    file.sync_all()
        .map_err(|e| format!("failed to sync staged AppImage: {e}"))?;
    drop(file);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("failed to mark AppImage executable: {e}"))?;
    }

    fs::rename(&tmp_path, &cfg.appimage_path)
        .map_err(|e| format!("failed to replace AppImage atomically: {e}"))?;
    guard.disarm();

    if let Some(parent) = cfg.appimage_path.parent()
        && let Ok(dir) = File::open(parent)
    {
        let _ = dir.sync_all();
    }

    Ok(cfg.appimage_path.clone())
}

/// Launches the newly replaced AppImage binary detached so the current process can exit cleanly.
pub fn relaunch_appimage(appimage_path: &Path, args: &[OsString]) -> Result<(), String> {
    Command::new(appimage_path)
        .args(args)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("failed to relaunch {}: {e}", appimage_path.display()))
}
