//! Privacy-preserving domain favicon extraction from local Firefox/Zen `favicons.sqlite`
//! (WAL-safe snapshot) and direct on-demand site fetches (`https://<domain>/favicon.ico`),
//! normalized into compact 32x32 PNG bytes cached in SQLite.

use crate::filter::normalize_domain;
use crate::model::CiteError;
use image::ImageFormat;
use image::imageops::FilterType;
use rusqlite::{Connection, OpenFlags};
use std::collections::HashMap;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const MAX_FAVICON_RAW_BYTES: usize = 512 * 1024;
const TARGET_FAVICON_PX: u32 = 32;

/// Decodes raw ICO, PNG, JPEG, WebP, or BMP favicon bytes and normalizes them into a compact
/// PNG (scaled down to at most 32x32) suitable for SQLite caching and GPU rendering.
pub fn normalize_favicon_to_png(raw: &[u8]) -> Option<Vec<u8>> {
    if raw.is_empty() || raw.len() > MAX_FAVICON_RAW_BYTES {
        return None;
    }
    let decoded = image::load_from_memory(raw).ok()?;
    let (w, h) = (decoded.width(), decoded.height());
    if w == 0 || h == 0 {
        return None;
    }
    let resized = if w > TARGET_FAVICON_PX || h > TARGET_FAVICON_PX {
        decoded.resize(TARGET_FAVICON_PX, TARGET_FAVICON_PX, FilterType::Lanczos3)
    } else {
        decoded
    };
    let mut out = Cursor::new(Vec::with_capacity(1024));
    resized.write_to(&mut out, ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

/// Reads per-domain favicons from a running Firefox or Zen profile's `favicons.sqlite`
/// without ever locking the live browser database.
pub fn read_firefox_favicons_wal_safe(
    favicons_sqlite: &Path,
) -> Result<Vec<(String, Vec<u8>)>, CiteError> {
    if !favicons_sqlite.is_file() {
        return Ok(Vec::new());
    }
    let tmp = TempDir::new()?;
    let dst_db = tmp.path().join("favicons.sqlite");
    fs::copy(favicons_sqlite, &dst_db)?;

    for suffix in ["-wal", "-shm"] {
        let mut src_os = favicons_sqlite.as_os_str().to_os_string();
        src_os.push(suffix);
        let src_aux = PathBuf::from(src_os);
        if src_aux.is_file() {
            let mut dst_os = dst_db.as_os_str().to_os_string();
            dst_os.push(suffix);
            let _ = fs::copy(&src_aux, PathBuf::from(dst_os));
        }
    }

    let conn = Connection::open_with_flags(
        &dst_db,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;

    let mut by_domain: HashMap<String, Vec<u8>> = HashMap::new();

    // Primary Firefox `favicons.sqlite` join: `moz_pages_w_icons` -> `moz_icons_to_pages` -> `moz_icons`.
    if let Ok(mut stmt) = conn.prepare(
        "SELECT p.page_url, i.data
         FROM moz_pages_w_icons p
         JOIN moz_icons_to_pages m ON m.page_id = p.id
         JOIN moz_icons i ON i.id = m.icon_id
         WHERE i.data IS NOT NULL AND length(i.data) > 0 AND length(i.data) <= 524288
         ORDER BY ABS(COALESCE(i.width, 32) - 32) ASC",
    ) && let Ok(rows) = stmt.query_map([], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
    }) {
        for (page_url, blob) in rows.flatten() {
            let dom = normalize_domain(&page_url);
            if dom.is_empty() || by_domain.contains_key(&dom) {
                continue;
            }
            if let Some(png) = normalize_favicon_to_png(&blob) {
                by_domain.insert(dom, png);
            }
        }
    }

    // Fallback: direct `moz_icons.icon_url` host mapping for root favicons not linked via pages table.
    if let Ok(mut stmt) = conn.prepare(
        "SELECT icon_url, data
         FROM moz_icons
         WHERE data IS NOT NULL AND length(data) > 0 AND length(data) <= 524288
         ORDER BY ABS(COALESCE(width, 32) - 32) ASC",
    ) && let Ok(rows) = stmt.query_map([], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
    }) {
        for (icon_url, blob) in rows.flatten() {
            let dom = normalize_domain(&icon_url);
            if dom.is_empty() || by_domain.contains_key(&dom) {
                continue;
            }
            if let Some(png) = normalize_favicon_to_png(&blob) {
                by_domain.insert(dom, png);
            }
        }
    }

    Ok(by_domain.into_iter().collect())
}

/// Fetches a domain's favicon directly from the site itself (no third-party proxy) and
/// normalizes it to compact 32x32 PNG bytes.
pub async fn fetch_domain_favicon(
    client: &reqwest::Client,
    domain: &str,
) -> Result<Option<Vec<u8>>, CiteError> {
    let dom = normalize_domain(domain);
    if dom.is_empty() {
        return Ok(None);
    }
    let candidates = [
        format!("https://{dom}/favicon.ico"),
        format!("https://{dom}/favicon.png"),
        format!("https://{dom}/apple-touch-icon.png"),
    ];
    fetch_favicon_from_urls(client, &candidates).await
}

/// Tries each candidate URL in order and returns the first valid normalized 32x32 PNG.
pub async fn fetch_favicon_from_urls(
    client: &reqwest::Client,
    urls: &[String],
) -> Result<Option<Vec<u8>>, CiteError> {
    for url in urls {
        let Ok(resp) = client
            .get(url)
            .header("User-Agent", "Folio/0.1 (+https://folio.local)")
            .send()
            .await
        else {
            continue;
        };
        if !resp.status().is_success() {
            continue;
        }
        if let Some(len) = resp.content_length()
            && len as usize > MAX_FAVICON_RAW_BYTES
        {
            continue;
        }
        let Ok(bytes) = resp.bytes().await else {
            continue;
        };
        if let Some(png) = normalize_favicon_to_png(&bytes) {
            return Ok(Some(png));
        }
    }
    Ok(None)
}
