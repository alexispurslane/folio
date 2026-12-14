//! Zero-dependency packager for `extensions/folio-substack-bridge/` emitting deterministic
//! `.xpi` (Zen/Firefox) and `.zip` (Chrome/Chromium) archives under `target/extensions/`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const SHARED_EXTENSION_FILES: &[&str] = &[
    "bridge_core.js",
    "background.js",
    "content.js",
    "popup.html",
    "popup.js",
    "icons/icon-48.png",
    "icons/icon-128.png",
];

fn build_gecko_manifest(raw_manifest: &str) -> Result<Vec<u8>, String> {
    let needle = "    \"service_worker\": \"background.js\",\n";
    if !raw_manifest.contains(needle) {
        return Err("manifest.json missing expected background.service_worker entry".to_owned());
    }
    Ok(raw_manifest.replacen(needle, "", 1).into_bytes())
}

fn build_chrome_manifest(raw_manifest: &str) -> Result<Vec<u8>, String> {
    let gecko_block = "  \"browser_specific_settings\": {\n    \"gecko\": {\n      \"id\": \"folio-substack-bridge@alexispurslane.github.io\",\n      \"strict_min_version\": \"121.0\"\n    }\n  },\n";
    let scripts_block = ",\n    \"scripts\": [\n      \"bridge_core.js\",\n      \"background.js\"\n    ]";
    if !raw_manifest.contains(gecko_block) {
        return Err("manifest.json missing expected browser_specific_settings block".to_owned());
    }
    if !raw_manifest.contains(scripts_block) {
        return Err("manifest.json missing expected background.scripts block".to_owned());
    }
    let without_gecko = raw_manifest.replacen(gecko_block, "", 1);
    Ok(without_gecko.replacen(scripts_block, "", 1).into_bytes())
}

pub fn run(args: &[String]) -> Result<ExitCode, String> {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!(
            "\
Build Folio Substack Bridge browser extension packages (.xpi, unpacked chrome/, and .zip)

Usage:
  cargo xtask build-extension [--out-dir <DIR>]
  cargo xtask build-extension --sign    Sign Gecko package via AMO unlisted (web-ext) into
                                        extensions/folio-substack-bridge/signed/folio-substack-bridge.xpi"
        );
        return Ok(ExitCode::SUCCESS);
    }

    let mut out_dir: Option<PathBuf> = None;
    let mut sign_amo = false;
    let mut i = 0usize;
    while i < args.len() {
        if args[i] == "--out-dir" {
            let val = args
                .get(i + 1)
                .ok_or_else(|| "missing directory after --out-dir".to_owned())?;
            out_dir = Some(PathBuf::from(val));
            i += 2;
        } else if args[i] == "--sign" {
            sign_amo = true;
            i += 1;
        } else {
            return Err(format!("unexpected argument `{}`", args[i]));
        }
    }

    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .ok_or_else(|| "could not resolve workspace root".to_owned())?
        .to_path_buf();
    let src_dir = root.join("extensions").join("folio-substack-bridge");

    if sign_amo {
        return sign_gecko_extension(&src_dir);
    }

    let dest_dir = out_dir.unwrap_or_else(|| root.join("target").join("extensions"));
    fs::create_dir_all(&dest_dir)
        .map_err(|e| format!("failed to create {}: {e}", dest_dir.display()))?;

    let raw_manifest = fs::read_to_string(src_dir.join("manifest.json"))
        .map_err(|e| format!("failed to read extension manifest.json: {e}"))?;
    let gecko_manifest = build_gecko_manifest(&raw_manifest)?;
    let chrome_manifest = build_chrome_manifest(&raw_manifest)?;

    let mut shared_entries = Vec::with_capacity(SHARED_EXTENSION_FILES.len());
    for &rel in SHARED_EXTENSION_FILES {
        let full = src_dir.join(rel);
        let bytes = fs::read(&full)
            .map_err(|e| format!("failed to read extension asset {}: {e}", full.display()))?;
        shared_entries.push((rel, bytes));
    }

    let mut gecko_entries = Vec::with_capacity(shared_entries.len() + 1);
    gecko_entries.push(("manifest.json", gecko_manifest));
    gecko_entries.extend(shared_entries.iter().cloned());

    let mut chrome_entries = Vec::with_capacity(shared_entries.len() + 1);
    chrome_entries.push(("manifest.json", chrome_manifest));
    chrome_entries.extend(shared_entries);

    let xpi_path = dest_dir.join("folio-substack-bridge.xpi");
    let signed_src = src_dir.join("signed").join("folio-substack-bridge.xpi");
    if signed_src.is_file() {
        let signed_bytes = fs::read(&signed_src)
            .map_err(|e| format!("failed to read {}: {e}", signed_src.display()))?;
        write_archive(&xpi_path, &signed_bytes)?;
        println!("Copied AMO-signed {}", xpi_path.display());
    } else {
        write_archive(&xpi_path, &build_stored_zip(&gecko_entries))?;
        println!("Built unsigned {}", xpi_path.display());
    }

    let chrome_dir = dest_dir.join("chrome");
    for (rel, bytes) in &chrome_entries {
        let out_file = chrome_dir.join(rel);
        if let Some(parent) = out_file.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
        }
        write_archive(&out_file, bytes)?;
    }

    let zip_path = dest_dir.join("folio-substack-bridge-chrome.zip");
    write_archive(&zip_path, &build_stored_zip(&chrome_entries))?;

    println!("Built {}", chrome_dir.display());
    println!("Built {}", zip_path.display());
    Ok(ExitCode::SUCCESS)
}

fn sign_gecko_extension(src_dir: &Path) -> Result<ExitCode, String> {
    let issuer = std::env::var("AMO_JWT_ISSUER")
        .map_err(|_| "AMO_JWT_ISSUER env var is required for --sign".to_owned())?;
    let secret = std::env::var("AMO_JWT_SECRET")
        .map_err(|_| "AMO_JWT_SECRET env var is required for --sign".to_owned())?;

    let stage = std::env::temp_dir().join("folio-substack-gecko-stage");
    let artifacts = std::env::temp_dir().join("folio-substack-gecko-signed");
    let _ = fs::remove_dir_all(&stage);
    let _ = fs::remove_dir_all(&artifacts);
    fs::create_dir_all(stage.join("icons"))
        .map_err(|e| format!("failed to create stage dir: {e}"))?;
    fs::create_dir_all(&artifacts)
        .map_err(|e| format!("failed to create artifacts dir: {e}"))?;

    let raw_manifest = fs::read_to_string(src_dir.join("manifest.json"))
        .map_err(|e| format!("failed to read extension manifest.json: {e}"))?;
    write_archive(&stage.join("manifest.json"), &build_gecko_manifest(&raw_manifest)?)?;
    for &rel in SHARED_EXTENSION_FILES {
        let bytes = fs::read(src_dir.join(rel))
            .map_err(|e| format!("failed to read {rel}: {e}"))?;
        write_archive(&stage.join(rel), &bytes)?;
    }

    let status = std::process::Command::new("web-ext")
        .arg("sign")
        .arg("--channel=unlisted")
        .arg("--source-dir")
        .arg(&stage)
        .arg("--artifacts-dir")
        .arg(&artifacts)
        .arg("--api-key")
        .arg(&issuer)
        .arg("--api-secret")
        .arg(&secret)
        .status()
        .map_err(|e| format!("failed to launch web-ext (install via npm i -g web-ext): {e}"))?;
    if !status.success() {
        return Err(format!("web-ext sign exited with {status}"));
    }

    let signed_xpi = fs::read_dir(&artifacts)
        .map_err(|e| format!("failed to read {}: {e}", artifacts.display()))?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .find(|p| p.extension().and_then(|e| e.to_str()) == Some("xpi"))
        .ok_or_else(|| "web-ext sign completed without producing an .xpi artifact".to_owned())?;

    let dest = src_dir.join("signed").join("folio-substack-bridge.xpi");
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }
    fs::copy(&signed_xpi, &dest)
        .map_err(|e| format!("failed to copy signed xpi to {}: {e}", dest.display()))?;
    let _ = fs::remove_dir_all(&stage);
    let _ = fs::remove_dir_all(&artifacts);
    println!("Saved AMO unlisted-signed XPI to {}", dest.display());
    Ok(ExitCode::SUCCESS)
}

fn write_archive(path: &Path, bytes: &[u8]) -> Result<(), String> {
    fs::write(path, bytes).map_err(|e| format!("failed to write {}: {e}", path.display()))
}

struct CentralEntry<'a> {
    name: &'a [u8],
    crc: u32,
    size: u32,
    offset: u32,
}

fn build_stored_zip(entries: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::with_capacity(entries.len());

    for (name_str, data) in entries {
        let name = name_str.as_bytes();
        let crc = crc32_ieee(data);
        let size = data.len() as u32;
        let offset = out.len() as u32;

        // Local file header (method 0 = stored, fixed DOS timestamp for determinism)
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0x5921u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name);
        out.extend_from_slice(data);

        central.push(CentralEntry {
            name,
            crc,
            size,
            offset,
        });
    }

    let cd_offset = out.len() as u32;
    for entry in &central {
        out.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0x5921u16.to_le_bytes());
        out.extend_from_slice(&entry.crc.to_le_bytes());
        out.extend_from_slice(&entry.size.to_le_bytes());
        out.extend_from_slice(&entry.size.to_le_bytes());
        out.extend_from_slice(&(entry.name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&entry.offset.to_le_bytes());
        out.extend_from_slice(entry.name);
    }

    let cd_size = (out.len() as u32) - cd_offset;
    let count = central.len() as u16;
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());

    out
}

fn crc32_ieee(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320u32 & mask);
        }
    }
    !crc
}
