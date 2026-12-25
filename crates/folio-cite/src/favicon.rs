//! Privacy-preserving domain favicon extraction from local Firefox/Zen `favicons.sqlite`
//! (WAL-safe snapshot) and direct on-demand site fetches (`https://<domain>/favicon.ico`),
//! normalized into compact 32x32 PNG bytes cached in SQLite.

use crate::filter::normalize_domain;
use crate::model::CiteError;
use crate::net_guard::{
    apply_request_timeout, read_response_bytes_capped, resolve_and_verify_public_host,
    validate_public_http_url,
};
#[cfg(not(target_arch = "wasm32"))]
use crate::sqlite_snapshot::open_sqlite_snapshot;
use image::imageops::FilterType;
use image::{ImageFormat, ImageReader, Limits};
#[cfg(not(target_arch = "wasm32"))]
use rusqlite::Connection;
#[cfg(not(target_arch = "wasm32"))]
use std::collections::HashMap;
use std::io::Cursor;
use std::net::IpAddr;
use std::path::Path;
use std::time::Duration;

const MAX_FAVICON_RAW_BYTES: usize = 512 * 1024;
const MAX_FAVICON_DIMENSION_PX: u32 = 1024;
const MAX_FAVICON_DECODE_ALLOC_BYTES: u64 = 8 * 1024 * 1024;
const TARGET_FAVICON_PX: u32 = 32;

/// Decodes raw ICO, PNG, JPEG, WebP, or BMP favicon bytes with strict dimension and allocation
/// limits (`<= 1024x1024`, `<= 8 MiB` decode buffer) and normalizes them into a compact PNG
/// (scaled down to at most 32x32) suitable for SQLite caching and GPU rendering.
pub fn normalize_favicon_to_png(raw: &[u8]) -> Option<Vec<u8>> {
    if raw.is_empty() || raw.len() > MAX_FAVICON_RAW_BYTES {
        return None;
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_FAVICON_DIMENSION_PX);
    limits.max_image_height = Some(MAX_FAVICON_DIMENSION_PX);
    limits.max_alloc = Some(MAX_FAVICON_DECODE_ALLOC_BYTES);

    let mut dim_reader = ImageReader::new(Cursor::new(raw)).with_guessed_format().ok()?;
    dim_reader.limits(limits.clone());
    let (w, h) = dim_reader.into_dimensions().ok()?;
    if w == 0 || h == 0 || w > MAX_FAVICON_DIMENSION_PX || h > MAX_FAVICON_DIMENSION_PX {
        return None;
    }

    let mut reader = ImageReader::new(Cursor::new(raw)).with_guessed_format().ok()?;
    reader.limits(limits);
    let decoded = reader.decode().ok()?;
    let resized = if w > TARGET_FAVICON_PX || h > TARGET_FAVICON_PX {
        decoded.resize(TARGET_FAVICON_PX, TARGET_FAVICON_PX, FilterType::Lanczos3)
    } else {
        decoded
    };
    let mut out = Cursor::new(Vec::with_capacity(1024));
    resized.write_to(&mut out, ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

/// Runs a two-column `(url, image_blob)` SQLite query and inserts the first valid normalized
/// 32x32 PNG favicon seen per domain into `by_domain`.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn collect_favicons_from_query(
    conn: &Connection,
    sql: &str,
    by_domain: &mut HashMap<String, Vec<u8>>,
) {
    if let Ok(mut stmt) = conn.prepare(sql)
        && let Ok(rows) = stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
        })
    {
        for (url, blob) in rows.flatten() {
            let dom = normalize_domain(&url);
            if dom.is_empty() || by_domain.contains_key(&dom) {
                continue;
            }
            if let Some(png) = normalize_favicon_to_png(&blob) {
                by_domain.insert(dom, png);
            }
        }
    }
}

/// Reads per-domain favicons from a running Firefox or Zen profile's `favicons.sqlite`
/// without ever locking the live browser database.
#[cfg(target_arch = "wasm32")]
pub fn read_firefox_favicons_wal_safe(
    _favicons_sqlite: &Path,
) -> Result<Vec<(String, Vec<u8>)>, CiteError> {
    Err(CiteError::Storage(
        "local browser favicon databases are only available on desktop".to_owned(),
    ))
}

/// Reads per-domain favicons from a running Firefox or Zen profile's `favicons.sqlite`
/// without ever locking the live browser database.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_firefox_favicons_wal_safe(
    favicons_sqlite: &Path,
) -> Result<Vec<(String, Vec<u8>)>, CiteError> {
    if matches!(std::fs::symlink_metadata(favicons_sqlite), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
    {
        return Ok(Vec::new());
    }
    let (_tmp, conn) = open_sqlite_snapshot(favicons_sqlite, "favicons.sqlite")?;
    let mut by_domain: HashMap<String, Vec<u8>> = HashMap::new();

    // Primary Firefox `favicons.sqlite` join: `moz_pages_w_icons` -> `moz_icons_to_pages` -> `moz_icons`.
    collect_favicons_from_query(
        &conn,
        "SELECT p.page_url, i.data
         FROM moz_pages_w_icons p
         JOIN moz_icons_to_pages m ON m.page_id = p.id
         JOIN moz_icons i ON i.id = m.icon_id
         WHERE i.data IS NOT NULL AND length(i.data) > 0 AND length(i.data) <= 524288
         ORDER BY ABS(COALESCE(i.width, 32) - 32) ASC",
        &mut by_domain,
    );

    // Fallback: direct `moz_icons.icon_url` host mapping for root favicons not linked via pages table.
    collect_favicons_from_query(
        &conn,
        "SELECT icon_url, data
         FROM moz_icons
         WHERE data IS NOT NULL AND length(data) > 0 AND length(data) <= 524288
         ORDER BY ABS(COALESCE(width, 32) - 32) ASC",
        &mut by_domain,
    );

    Ok(by_domain.into_iter().collect())
}

/// Fetches a domain's favicon directly from the site itself (no third-party proxy) and
/// normalizes it to compact 32x32 PNG bytes. Rejects IP literals and non-public hosts.
pub async fn fetch_domain_favicon(
    client: &reqwest::Client,
    domain: &str,
) -> Result<Option<Vec<u8>>, CiteError> {
    let dom = normalize_domain(domain);
    if dom.is_empty() || dom.parse::<IpAddr>().is_ok() {
        return Ok(None);
    }
    let probe_url = format!("https://{dom}/favicon.ico");
    if validate_public_http_url(&probe_url).is_err() {
        return Ok(None);
    }
    let candidates = [
        probe_url,
        format!("https://{dom}/favicon.png"),
        format!("https://{dom}/apple-touch-icon.png"),
    ];
    fetch_favicon_from_urls(client, &candidates).await
}

/// Tries each candidate URL in order (after SSRF public-IP validation and bounded streaming)
/// and returns the first valid normalized 32x32 PNG.
pub async fn fetch_favicon_from_urls(
    client: &reqwest::Client,
    urls: &[String],
) -> Result<Option<Vec<u8>>, CiteError> {
    for url in urls {
        let Ok(validated) = validate_public_http_url(url) else {
            continue;
        };
        if resolve_and_verify_public_host(&validated).await.is_err() {
            continue;
        }
        let Ok(resp) = apply_request_timeout(
            client
                .get(validated.as_str())
                .header("User-Agent", "Folio/0.1 (+https://folio.local)"),
            Duration::from_secs(4),
        )
        .send()
        .await
        else {
            continue;
        };
        if !resp.status().is_success() {
            continue;
        }
        let Ok(bytes) = read_response_bytes_capped(resp, MAX_FAVICON_RAW_BYTES).await else {
            continue;
        };
        if let Some(png) = normalize_favicon_to_png(&bytes) {
            return Ok(Some(png));
        }
    }
    Ok(None)
}
