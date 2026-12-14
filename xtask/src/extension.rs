//! Zero-dependency packager for `extensions/folio-substack-bridge/` emitting deterministic
//! `.xpi` (Zen/Firefox) and `.zip` (Chrome/Chromium) archives under `target/extensions/`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const EXTENSION_FILES: &[&str] = &[
    "manifest.json",
    "bridge_core.js",
    "background.js",
    "content.js",
    "popup.html",
    "popup.js",
    "icons/icon.svg",
];

pub fn run(args: &[String]) -> Result<ExitCode, String> {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!(
            "\
Build Folio Substack Bridge browser extension packages (.xpi and .zip)

Usage:
  cargo xtask build-extension [--out-dir <DIR>]"
        );
        return Ok(ExitCode::SUCCESS);
    }

    let mut out_dir: Option<PathBuf> = None;
    let mut i = 0usize;
    while i < args.len() {
        if args[i] == "--out-dir" {
            let val = args
                .get(i + 1)
                .ok_or_else(|| "missing directory after --out-dir".to_owned())?;
            out_dir = Some(PathBuf::from(val));
            i += 2;
        } else {
            return Err(format!("unexpected argument `{}`", args[i]));
        }
    }

    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .ok_or_else(|| "could not resolve workspace root".to_owned())?
        .to_path_buf();
    let src_dir = root.join("extensions").join("folio-substack-bridge");
    let dest_dir = out_dir.unwrap_or_else(|| root.join("target").join("extensions"));
    fs::create_dir_all(&dest_dir)
        .map_err(|e| format!("failed to create {}: {e}", dest_dir.display()))?;

    let mut entries = Vec::with_capacity(EXTENSION_FILES.len());
    for &rel in EXTENSION_FILES {
        let full = src_dir.join(rel);
        let bytes = fs::read(&full)
            .map_err(|e| format!("failed to read extension asset {}: {e}", full.display()))?;
        entries.push((rel, bytes));
    }

    let zip_bytes = build_stored_zip(&entries);
    let xpi_path = dest_dir.join("folio-substack-bridge.xpi");
    let zip_path = dest_dir.join("folio-substack-bridge-chrome.zip");
    write_archive(&xpi_path, &zip_bytes)?;
    write_archive(&zip_path, &zip_bytes)?;

    println!("Built {}", xpi_path.display());
    println!("Built {}", zip_path.display());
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
