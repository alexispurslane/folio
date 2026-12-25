//! Substack browser companion extension bundling, Mozilla XPI signature detection, and persistent
//! user-data materialization so Chrome `Load unpacked` and Firefox `.xpi` installs survive
//! AppImage exits and Nix store upgrades.

#[cfg(not(target_arch = "wasm32"))]
use aws_lc_rs::digest::{self, SHA256};
#[cfg(not(target_arch = "wasm32"))]
use std::fs;
use std::path::{Path, PathBuf};
#[cfg(not(target_arch = "wasm32"))]
use subtle::ConstantTimeEq;

/// Subdirectory name under `share/folio/extensions`, `Resources/extensions`, and user data.
pub const SUBSTACK_EXTENSION_DIR_NAME: &str = "folio-substack-bridge";

/// Filename of the Gecko (Zen Browser / Firefox) `.xpi` package.
pub const SUBSTACK_EXTENSION_XPI_NAME: &str = "folio-substack-bridge.xpi";

/// Compiled-in extension sources (`~34 KB` total) used as a zero-failure fallback when running
/// outside a packaged Nix/AppImage/macOS bundle, and for building the unpacked Chrome folder.
#[cfg(not(target_arch = "wasm32"))]
const EMBEDDED_MANIFEST_JSON: &str =
    include_str!("../../../../extensions/folio-substack-bridge/manifest.json");
#[cfg(not(target_arch = "wasm32"))]
const EMBEDDED_SHARED_ASSETS: &[(&str, &[u8])] = &[
    (
        "bridge_core.js",
        include_bytes!("../../../../extensions/folio-substack-bridge/bridge_core.js"),
    ),
    (
        "background.js",
        include_bytes!("../../../../extensions/folio-substack-bridge/background.js"),
    ),
    (
        "content.js",
        include_bytes!("../../../../extensions/folio-substack-bridge/content.js"),
    ),
    (
        "popup.html",
        include_bytes!("../../../../extensions/folio-substack-bridge/popup.html"),
    ),
    (
        "popup.js",
        include_bytes!("../../../../extensions/folio-substack-bridge/popup.js"),
    ),
    (
        "icons/icon-48.png",
        include_bytes!("../../../../extensions/folio-substack-bridge/icons/icon-48.png"),
    ),
    (
        "icons/icon-128.png",
        include_bytes!("../../../../extensions/folio-substack-bridge/icons/icon-128.png"),
    ),
];

/// Materialized local paths for the Folio Substack Bridge browser extension.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaterializedSubstackExtension {
    pub root_dir: PathBuf,
    pub xpi_path: PathBuf,
    pub chrome_dir: PathBuf,
    pub xpi_signed: bool,
}

/// Returns portable bundled extension directories relative to an executable path
/// (`../share/folio/extensions/folio-substack-bridge` for Nix/AppImage,
/// `../Resources/extensions/folio-substack-bridge` for macOS `.app`, and flat sibling fallback).
#[must_use]
pub fn candidate_bundle_dirs_for_exe(exe_path: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(exe_dir) = exe_path.parent() {
        if let Some(prefix) = exe_dir.parent() {
            dirs.push(
                prefix
                    .join("share")
                    .join("folio")
                    .join("extensions")
                    .join(SUBSTACK_EXTENSION_DIR_NAME),
            );
            dirs.push(
                prefix
                    .join("Resources")
                    .join("extensions")
                    .join(SUBSTACK_EXTENSION_DIR_NAME),
            );
        }
        dirs.push(exe_dir.join("extensions").join(SUBSTACK_EXTENSION_DIR_NAME));
    }
    dirs
}

/// Resolves an on-disk bundled extension directory from `FOLIO_EXTENSIONS_DIR` (when
/// `allow_env_override` is `true`) or executable paths.
#[must_use]
pub fn resolve_bundled_extension_dir_with_policy(
    env_override: Option<&Path>,
    exe_path: Option<&Path>,
    allow_env_override: bool,
) -> Option<PathBuf> {
    if allow_env_override
        && let Some(dir) = env_override
        && let Some(found) = resolve_bundle_in_dir(dir)
    {
        return Some(found);
    }
    if let Some(exe) = exe_path {
        for cand in candidate_bundle_dirs_for_exe(exe) {
            if let Some(found) = resolve_bundle_in_dir(&cand) {
                return Some(found);
            }
        }
    }
    None
}

/// Resolves an on-disk bundled extension directory from `FOLIO_EXTENSIONS_DIR` (in debug/test
/// builds only) or executable paths.
#[must_use]
pub fn resolve_bundled_extension_dir(
    env_override: Option<&Path>,
    exe_path: Option<&Path>,
) -> Option<PathBuf> {
    resolve_bundled_extension_dir_with_policy(
        env_override,
        exe_path,
        cfg!(any(test, debug_assertions)),
    )
}

fn resolve_bundle_in_dir(dir: &Path) -> Option<PathBuf> {
    if looks_like_extension_bundle(dir) {
        return Some(dir.to_path_buf());
    }
    let nested = dir.join(SUBSTACK_EXTENSION_DIR_NAME);
    looks_like_extension_bundle(&nested).then_some(nested)
}

fn looks_like_extension_bundle(dir: &Path) -> bool {
    dir.join(SUBSTACK_EXTENSION_XPI_NAME).is_file()
        || dir.join("chrome").join("manifest.json").is_file()
}

/// Returns `true` when `bytes` is a ZIP archive containing a Mozilla AMO signature entry
/// (`META-INF/mozilla.rsa` or `META-INF/cose.sig`). Never panics on malformed or truncated input.
#[must_use]
pub fn is_mozilla_signed_xpi(bytes: &[u8]) -> bool {
    let Some(eocd) = find_zip_eocd(bytes) else {
        return false;
    };
    let entry_count = usize::from(read_u16_le(bytes, eocd + 10).unwrap_or(0));
    let cd_size = read_u32_le(bytes, eocd + 12).unwrap_or(0) as usize;
    let cd_offset = read_u32_le(bytes, eocd + 16).unwrap_or(0) as usize;
    let Some(cd_end) = cd_offset.checked_add(cd_size) else {
        return false;
    };
    if cd_end > bytes.len() || cd_offset > eocd {
        return false;
    }

    let mut pos = cd_offset;
    for _ in 0..entry_count {
        if pos.checked_add(46).is_none_or(|end| end > cd_end) {
            break;
        }
        if read_u32_le(bytes, pos) != Some(0x0201_4b50) {
            break;
        }
        let name_len = usize::from(read_u16_le(bytes, pos + 28).unwrap_or(0));
        let extra_len = usize::from(read_u16_le(bytes, pos + 30).unwrap_or(0));
        let comment_len = usize::from(read_u16_le(bytes, pos + 32).unwrap_or(0));
        let name_start = pos + 46;
        let Some(name_end) = name_start.checked_add(name_len) else {
            break;
        };
        if name_end > cd_end {
            break;
        }
        if let Ok(name) = std::str::from_utf8(&bytes[name_start..name_end])
            && (name.eq_ignore_ascii_case("META-INF/mozilla.rsa")
                || name.eq_ignore_ascii_case("META-INF/cose.sig"))
        {
            return true;
        }
        let Some(next) = name_end
            .checked_add(extra_len)
            .and_then(|v| v.checked_add(comment_len))
        else {
            break;
        };
        pos = next;
    }
    false
}

/// Materializes or updates `folio-substack-bridge.xpi` and the unpacked `chrome/` extension folder
/// inside `target_root`, preferring an on-disk `bundled_dir` (preserving any AMO-signed `.xpi`)
/// and falling back to the compiled-in extension sources.
#[cfg(target_arch = "wasm32")]
pub fn materialize_substack_extension(
    _bundled_dir: Option<&Path>,
    _target_root: &Path,
) -> Result<MaterializedSubstackExtension, String> {
    Err("Substack browser extension is only supported on desktop".into())
}

/// Materializes or updates `folio-substack-bridge.xpi` and the unpacked `chrome/` extension folder
/// inside `target_root`, preferring an on-disk `bundled_dir` (preserving any AMO-signed `.xpi`)
/// and falling back to the compiled-in extension sources.
#[cfg(not(target_arch = "wasm32"))]
pub fn materialize_substack_extension(
    bundled_dir: Option<&Path>,
    target_root: &Path,
) -> Result<MaterializedSubstackExtension, String> {
    let chrome_dir = target_root.join("chrome");
    fs::create_dir_all(chrome_dir.join("icons"))
        .map_err(|e| format!("failed to create extension directory {}: {e}", chrome_dir.display()))?;

    let xpi_bytes = match bundled_dir
        .map(|d| d.join(SUBSTACK_EXTENSION_XPI_NAME))
        .filter(|p| p.is_file())
    {
        Some(bundled_xpi) => fs::read(&bundled_xpi)
            .map_err(|e| format!("failed to read bundled {}: {e}", bundled_xpi.display()))?,
        None => build_embedded_gecko_xpi()?,
    };
    let xpi_signed = is_mozilla_signed_xpi(&xpi_bytes);
    let xpi_path = target_root.join(SUBSTACK_EXTENSION_XPI_NAME);
    write_if_changed(&xpi_path, &xpi_bytes)?;

    let bundled_chrome = bundled_dir
        .map(|d| d.join("chrome"))
        .filter(|p| p.join("manifest.json").is_file());
    if let Some(src_chrome) = bundled_chrome {
        sync_chrome_from_dir(&src_chrome, &chrome_dir)?;
    } else {
        sync_chrome_from_embedded(&chrome_dir)?;
    }

    Ok(MaterializedSubstackExtension {
        root_dir: target_root.to_path_buf(),
        xpi_path,
        chrome_dir,
        xpi_signed,
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn verify_asset_sha256(rel: &str, actual: &[u8], expected: &[u8]) -> Result<(), String> {
    let actual_hash = digest::digest(&SHA256, actual);
    let expected_hash = digest::digest(&SHA256, expected);
    if bool::from(actual_hash.as_ref().ct_eq(expected_hash.as_ref())) {
        Ok(())
    } else {
        Err(format!(
            "bundled extension asset `{rel}` failed SHA-256 integrity check"
        ))
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn sync_chrome_from_dir(src_chrome: &Path, dest_chrome: &Path) -> Result<(), String> {
    let expected_manifest = build_chrome_manifest(EMBEDDED_MANIFEST_JSON)?;
    let manifest = fs::read(src_chrome.join("manifest.json"))
        .map_err(|e| format!("failed to read bundled chrome manifest: {e}"))?;
    verify_asset_sha256("manifest.json", &manifest, &expected_manifest)?;
    write_if_changed(&dest_chrome.join("manifest.json"), &manifest)?;
    for &(rel, expected) in EMBEDDED_SHARED_ASSETS {
        let src = src_chrome.join(rel);
        let bytes = if src.is_file() {
            let disk = fs::read(&src)
                .map_err(|e| format!("failed to read bundled {}: {e}", src.display()))?;
            verify_asset_sha256(rel, &disk, expected)?;
            disk
        } else {
            expected.to_vec()
        };
        write_if_changed(&dest_chrome.join(rel), &bytes)?;
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn sync_chrome_from_embedded(dest_chrome: &Path) -> Result<(), String> {
    let manifest = build_chrome_manifest(EMBEDDED_MANIFEST_JSON)?;
    write_if_changed(&dest_chrome.join("manifest.json"), &manifest)?;
    for &(rel, bytes) in EMBEDDED_SHARED_ASSETS {
        write_if_changed(&dest_chrome.join(rel), bytes)?;
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn write_if_changed(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Ok(existing) = fs::read(path)
        && existing == bytes
    {
        return Ok(());
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("asset");
    let tmp = parent.join(format!(".{file_name}.{}.{seq}.tmp", std::process::id()));
    let write_res = (|| -> std::io::Result<()> {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        std::io::Write::write_all(&mut f, bytes)?;
        f.sync_all()?;
        fs::rename(&tmp, path)
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(format!("failed to write {}: {err}", path.display()));
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn build_embedded_gecko_xpi() -> Result<Vec<u8>, String> {
    let manifest = build_gecko_manifest(EMBEDDED_MANIFEST_JSON)?;
    let mut entries: Vec<(&str, &[u8])> = Vec::with_capacity(EMBEDDED_SHARED_ASSETS.len() + 1);
    entries.push(("manifest.json", &manifest));
    entries.extend_from_slice(EMBEDDED_SHARED_ASSETS);
    Ok(folio_core::build_zip_archive(&entries))
}

#[cfg(not(target_arch = "wasm32"))]
fn build_gecko_manifest(raw: &str) -> Result<Vec<u8>, String> {
    let mut root: serde_json::Value =
        serde_json::from_str(raw).map_err(|e| format!("invalid extension manifest JSON: {e}"))?;
    let bg = root
        .get_mut("background")
        .and_then(serde_json::Value::as_object_mut)
        .ok_or_else(|| "extension manifest missing background object".to_owned())?;
    if bg.remove("service_worker").is_none() {
        return Err("extension manifest missing background.service_worker entry".to_owned());
    }
    let mut out = serde_json::to_string_pretty(&root)
        .map_err(|e| format!("serialize gecko manifest failed: {e}"))?;
    out.push('\n');
    Ok(out.into_bytes())
}

#[cfg(not(target_arch = "wasm32"))]
fn build_chrome_manifest(raw: &str) -> Result<Vec<u8>, String> {
    let mut root: serde_json::Value =
        serde_json::from_str(raw).map_err(|e| format!("invalid extension manifest JSON: {e}"))?;
    let obj = root
        .as_object_mut()
        .ok_or_else(|| "extension manifest root is not a JSON object".to_owned())?;
    if obj.remove("browser_specific_settings").is_none() {
        return Err("extension manifest missing browser_specific_settings block".to_owned());
    }
    let bg = obj
        .get_mut("background")
        .and_then(serde_json::Value::as_object_mut)
        .ok_or_else(|| "extension manifest missing background object".to_owned())?;
    if bg.remove("scripts").is_none() {
        return Err("extension manifest missing background.scripts block".to_owned());
    }
    let mut out = serde_json::to_string_pretty(&root)
        .map_err(|e| format!("serialize chrome manifest failed: {e}"))?;
    out.push('\n');
    Ok(out.into_bytes())
}

fn find_zip_eocd(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 22 {
        return None;
    }
    let min_pos = bytes.len().saturating_sub(22 + u16::MAX as usize);
    let mut pos = bytes.len() - 22;
    loop {
        if read_u32_le(bytes, pos) == Some(0x0605_4b50) {
            let comment_len = usize::from(read_u16_le(bytes, pos + 20).unwrap_or(0));
            if pos + 22 + comment_len == bytes.len() {
                return Some(pos);
            }
        }
        if pos == min_pos {
            return None;
        }
        pos -= 1;
    }
}

fn read_u16_le(bytes: &[u8], off: usize) -> Option<u16> {
    let slice: [u8; 2] = bytes.get(off..off + 2)?.try_into().ok()?;
    Some(u16::from_le_bytes(slice))
}

fn read_u32_le(bytes: &[u8], off: usize) -> Option<u32> {
    let slice: [u8; 4] = bytes.get(off..off + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(slice))
}
