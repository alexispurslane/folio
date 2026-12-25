//! WAL/journal-safe local Chromium-family (Chrome, Chromium, Brave, Vivaldi, Edge, Arc, Opera,
//! Thorium, Helium) profile discovery and `History`, `Bookmarks`, and `Favicons` snapshot readers.

#[cfg(not(target_arch = "wasm32"))]
use crate::favicon::collect_favicons_from_query;
use crate::model::{CiteError, RawFirefoxBookmark, RawHistoryEntry};
#[cfg(not(target_arch = "wasm32"))]
use crate::sqlite_snapshot::{
    MAX_BROWSER_HISTORY_ROWS, MAX_CHROMIUM_BOOKMARKS_BYTES, build_history_where_clause,
    open_sqlite_snapshot, read_regular_file_to_string_capped, table_columns,
};
use serde_json::Value;
#[cfg(not(target_arch = "wasm32"))]
use std::collections::HashMap;
use std::collections::HashSet;
#[cfg(not(target_arch = "wasm32"))]
use std::fs;
use std::path::{Path, PathBuf};

/// Seconds between Windows/WebKit epoch (`1601-01-01 00:00:00 UTC`) and Unix epoch (`1970-01-01`).
const CHROME_EPOCH_OFFSET_SECS: i64 = 11_644_473_600;

/// Discovers local Chromium-family profile directories under `home`.
///
/// Covers Google Chrome (stable/beta/unstable), Chromium, Brave, Vivaldi, Microsoft Edge,
/// Arc (macOS), Opera, Thorium, and Helium across Linux XDG, Flatpak, Snap, and macOS paths.
#[cfg(target_arch = "wasm32")]
pub fn discover_chromium_profiles_in_home(_home: &Path) -> Vec<PathBuf> {
    Vec::new()
}

#[cfg(not(target_arch = "wasm32"))]
pub fn discover_chromium_profiles_in_home(home: &Path) -> Vec<PathBuf> {
    let roots = [
        // Linux native XDG configs
        home.join(".config").join("google-chrome"),
        home.join(".config").join("google-chrome-beta"),
        home.join(".config").join("google-chrome-unstable"),
        home.join(".config").join("chromium"),
        home.join(".config").join("BraveSoftware").join("Brave-Browser"),
        home.join(".config").join("vivaldi"),
        home.join(".config").join("microsoft-edge"),
        home.join(".config").join("opera"),
        home.join(".config").join("thorium"),
        home.join(".config").join("net.imput.helium"),
        // Linux Flatpak & Snap
        home.join(".var")
            .join("app")
            .join("com.google.Chrome")
            .join("config")
            .join("google-chrome"),
        home.join(".var")
            .join("app")
            .join("org.chromium.Chromium")
            .join("config")
            .join("chromium"),
        home.join(".var")
            .join("app")
            .join("com.brave.Browser")
            .join("config")
            .join("BraveSoftware")
            .join("Brave-Browser"),
        home.join(".var")
            .join("app")
            .join("com.vivaldi.Vivaldi")
            .join("config")
            .join("vivaldi"),
        home.join(".var")
            .join("app")
            .join("com.microsoft.Edge")
            .join("config")
            .join("microsoft-edge"),
        home.join("snap")
            .join("chromium")
            .join("common")
            .join("chromium"),
        // macOS Application Support
        home.join("Library")
            .join("Application Support")
            .join("Google")
            .join("Chrome"),
        home.join("Library")
            .join("Application Support")
            .join("Chromium"),
        home.join("Library")
            .join("Application Support")
            .join("BraveSoftware")
            .join("Brave-Browser"),
        home.join("Library")
            .join("Application Support")
            .join("Vivaldi"),
        home.join("Library")
            .join("Application Support")
            .join("Microsoft Edge"),
        home.join("Library")
            .join("Application Support")
            .join("Arc")
            .join("User Data"),
        home.join("Library")
            .join("Application Support")
            .join("com.operasoftware.Opera"),
        home.join("Library")
            .join("Application Support")
            .join("net.imput.helium"),
    ];

    let mut raw = Vec::new();
    for root in roots {
        collect_chromium_profiles_under_root(&root, &mut raw);
    }
    let mut found = Vec::new();
    let mut seen_canonical = std::collections::HashSet::new();
    for path in raw {
        let canon = fs::canonicalize(&path).unwrap_or(path);
        if seen_canonical.insert(canon.clone()) {
            found.push(canon);
        }
    }
    found.sort();
    found
}

#[cfg(not(target_arch = "wasm32"))]
fn is_chromium_profile_dir(dir: &Path) -> bool {
    dir.is_dir() && (dir.join("History").is_file() || dir.join("Bookmarks").is_file())
}

#[cfg(not(target_arch = "wasm32"))]
fn is_skipped_chromium_subdir(name: &str) -> bool {
    name.eq_ignore_ascii_case("System Profile") || name.eq_ignore_ascii_case("Guest Profile")
}

#[cfg(not(target_arch = "wasm32"))]
fn collect_chromium_profiles_under_root(root: &Path, out: &mut Vec<PathBuf>) {
    if !root.is_dir() {
        return;
    }
    // Opera stores `History` and `Bookmarks` directly inside its user-data root.
    if is_chromium_profile_dir(root) {
        out.push(root.to_path_buf());
    }
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if is_skipped_chromium_subdir(name) {
            continue;
        }
        if is_chromium_profile_dir(&path) {
            out.push(path);
        }
    }
}

/// Discovers local Chromium-family profile directories on Linux and macOS.
pub fn discover_chromium_profiles() -> Vec<PathBuf> {
    #[cfg(target_arch = "wasm32")]
    {
        Vec::new()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let Some(home) = dirs::home_dir() else {
            return Vec::new();
        };
        discover_chromium_profiles_in_home(&home)
    }
}

/// Converts a Chromium WebKit timestamp (microseconds since 1601-01-01 UTC) to Unix seconds,
/// clamping timestamps at or before 1970-01-01 UTC to `0`.
#[must_use]
pub fn chromium_time_to_unix_secs(chrome_us: i64) -> i64 {
    if chrome_us <= 0 {
        return 0;
    }
    let secs = chrome_us / 1_000_000;
    secs.saturating_sub(CHROME_EPOCH_OFFSET_SECS).max(0)
}

/// Reads local browser history from a Chromium `History` SQLite database without locking the
/// running browser.
#[cfg(target_arch = "wasm32")]
pub fn read_chromium_history_wal_safe(
    _history_sqlite: &Path,
) -> Result<Vec<RawHistoryEntry>, CiteError> {
    Err(CiteError::Storage(
        "local Chromium History databases are only available on desktop".to_owned(),
    ))
}

/// Reads local browser history from a Chromium `History` SQLite database without locking the
/// running browser.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_chromium_history_wal_safe(
    history_sqlite: &Path,
) -> Result<Vec<RawHistoryEntry>, CiteError> {
    let (_tmp, conn) = open_sqlite_snapshot(history_sqlite, "History")?;
    let cols = table_columns(&conn, "urls")?;
    if !cols.contains("url") {
        return Ok(Vec::new());
    }

    let visit_col = if cols.contains("visit_count") {
        "COALESCE(visit_count, 0)"
    } else {
        "0"
    };
    let typed_col = if cols.contains("typed_count") {
        "COALESCE(typed_count, 0)"
    } else {
        "0"
    };
    let last_col = if cols.contains("last_visit_time") {
        "COALESCE(last_visit_time, 0)"
    } else {
        "0"
    };
    let hidden_col = if cols.contains("hidden") {
        "COALESCE(hidden, 0)"
    } else {
        "0"
    };
    let where_clause = build_history_where_clause(&cols);

    let sql = format!(
        "SELECT url, COALESCE(title, ''), {visit_col}, {typed_col}, {last_col}, {hidden_col}
         FROM urls
         WHERE {where_clause}
         ORDER BY {last_col} DESC
         LIMIT {MAX_BROWSER_HISTORY_ROWS}"
    );

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |r| {
        let visits = r.get::<_, i64>(2)?.max(0);
        let typed = r.get::<_, i64>(3)?.max(0);
        let chrome_us = r.get::<_, i64>(4)?;
        let frecency = visits
            .saturating_mul(100)
            .saturating_add(typed.saturating_mul(500));
        Ok(RawHistoryEntry {
            url: r.get(0)?,
            title: r.get(1)?,
            visit_count: visits.min(u32::MAX as i64) as u32,
            last_visit_secs: chromium_time_to_unix_secs(chrome_us),
            frecency,
            hidden: r.get::<_, i64>(5)? != 0,
            visit_types: Vec::new(),
        })
    })?;

    Ok(rows.flatten().collect())
}

/// Parses bookmarks from a Chromium `Bookmarks` JSON file (rejecting symlinks and oversized files).
#[cfg(target_arch = "wasm32")]
pub fn read_chromium_bookmarks(_bookmarks_json: &Path) -> Result<Vec<RawFirefoxBookmark>, CiteError> {
    Err(CiteError::Storage(
        "local Chromium Bookmarks files are only available on desktop".to_owned(),
    ))
}

/// Parses bookmarks from a Chromium `Bookmarks` JSON file (rejecting symlinks and oversized files).
#[cfg(not(target_arch = "wasm32"))]
pub fn read_chromium_bookmarks(bookmarks_json: &Path) -> Result<Vec<RawFirefoxBookmark>, CiteError> {
    let raw = read_regular_file_to_string_capped(bookmarks_json, MAX_CHROMIUM_BOOKMARKS_BYTES)?;
    parse_chromium_bookmarks_json(&raw)
}

/// Parses bookmarks from raw Chromium `Bookmarks` JSON text, preserving folder hierarchy and
/// keeping only unique `http://` and `https://` URLs.
pub fn parse_chromium_bookmarks_json(raw_json: &str) -> Result<Vec<RawFirefoxBookmark>, CiteError> {
    let root: Value = serde_json::from_str(raw_json)
        .map_err(|e| CiteError::Format(format!("invalid Chromium bookmarks JSON: {e}")))?;
    let Some(roots) = root.get("roots").and_then(Value::as_object) else {
        return Ok(Vec::new());
    };

    let mut keys: Vec<&String> = roots.keys().collect();
    keys.sort();

    let mut out = Vec::new();
    let mut seen_urls = HashSet::new();
    let mut path_stack: Vec<String> = Vec::new();
    for key in keys {
        if let Some(node) = roots.get(key) {
            visit_bookmark_node(node, &mut path_stack, &mut seen_urls, &mut out, 0);
        }
    }
    Ok(out)
}

fn is_chrome_root_folder_label(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "" | "bookmarks bar"
            | "bookmark bar"
            | "other bookmarks"
            | "mobile bookmarks"
            | "synced bookmarks"
    )
}

fn parse_chrome_date_added(val: Option<&Value>) -> i64 {
    let Some(v) = val else {
        return 0;
    };
    if let Some(n) = v.as_i64() {
        return chromium_time_to_unix_secs(n);
    }
    v.as_str()
        .and_then(|s| s.trim().parse::<i64>().ok())
        .map(chromium_time_to_unix_secs)
        .unwrap_or(0)
}

fn visit_bookmark_node(
    node: &Value,
    path_stack: &mut Vec<String>,
    seen_urls: &mut HashSet<String>,
    out: &mut Vec<RawFirefoxBookmark>,
    depth: usize,
) {
    if depth > 64 {
        return;
    }
    let Some(obj) = node.as_object() else {
        return;
    };
    let kind = obj.get("type").and_then(Value::as_str).unwrap_or("");
    if kind == "url" {
        let Some(url) = obj.get("url").and_then(Value::as_str) else {
            return;
        };
        if !url.starts_with("http://") && !url.starts_with("https://") {
            return;
        }
        if !seen_urls.insert(url.to_owned()) {
            return;
        }
        let raw_name = obj.get("name").and_then(Value::as_str).unwrap_or("").trim();
        let title = if raw_name.is_empty() {
            url.to_owned()
        } else {
            raw_name.to_owned()
        };
        out.push(RawFirefoxBookmark {
            title,
            url: url.to_owned(),
            folder: path_stack.join("/"),
            tags: Vec::new(),
            date_added_secs: parse_chrome_date_added(obj.get("date_added")),
        });
        return;
    }

    let Some(children) = obj.get("children").and_then(Value::as_array) else {
        return;
    };
    let name = obj.get("name").and_then(Value::as_str).unwrap_or("").trim();
    let pushed = depth > 0 || !is_chrome_root_folder_label(name);
    let pushed = pushed && !name.is_empty();
    if pushed {
        path_stack.push(name.to_owned());
    }
    for child in children {
        visit_bookmark_node(child, path_stack, seen_urls, out, depth + 1);
    }
    if pushed {
        path_stack.pop();
    }
}

/// Reads per-domain favicons from a Chromium `Favicons` SQLite database without locking the
/// running browser.
#[cfg(target_arch = "wasm32")]
pub fn read_chromium_favicons_wal_safe(
    _favicons_sqlite: &Path,
) -> Result<Vec<(String, Vec<u8>)>, CiteError> {
    Err(CiteError::Storage(
        "local Chromium Favicons databases are only available on desktop".to_owned(),
    ))
}

/// Reads per-domain favicons from a Chromium `Favicons` SQLite database without locking the
/// running browser.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_chromium_favicons_wal_safe(
    favicons_sqlite: &Path,
) -> Result<Vec<(String, Vec<u8>)>, CiteError> {
    if matches!(fs::symlink_metadata(favicons_sqlite), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
    {
        return Ok(Vec::new());
    }
    let (_tmp, conn) = open_sqlite_snapshot(favicons_sqlite, "Favicons")?;
    let mut by_domain: HashMap<String, Vec<u8>> = HashMap::new();
    collect_favicons_from_query(
        &conn,
        "SELECT m.page_url, b.image_data
         FROM icon_mapping m
         JOIN favicon_bitmaps b ON b.icon_id = m.icon_id
         WHERE b.image_data IS NOT NULL AND length(b.image_data) > 0 AND length(b.image_data) <= 524288
         ORDER BY ABS(COALESCE(b.width, 32) - 32) ASC",
        &mut by_domain,
    );
    Ok(by_domain.into_iter().collect())
}

/// Merged `(bookmarks, history, domain_favicons)` snapshot read from a browser profile.
pub type BrowserProfileBatch = (
    Vec<RawFirefoxBookmark>,
    Vec<RawHistoryEntry>,
    Vec<(String, Vec<u8>)>,
);

/// Reads bookmarks, history, and optional favicons from one Chromium profile directory.
pub fn read_chromium_profile_wal_safe(
    profile_dir: &Path,
    include_favicons: bool,
) -> BrowserProfileBatch {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (profile_dir, include_favicons);
        (Vec::new(), Vec::new(), Vec::new())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let bookmarks = {
            let bm_path = profile_dir.join("Bookmarks");
            if bm_path.is_file() {
                read_chromium_bookmarks(&bm_path).unwrap_or_default()
            } else {
                Vec::new()
            }
        };
        let history = {
            let hist_path = profile_dir.join("History");
            if hist_path.is_file() {
                read_chromium_history_wal_safe(&hist_path).unwrap_or_default()
            } else {
                Vec::new()
            }
        };
        let favicons = if include_favicons {
            let fav_path = profile_dir.join("Favicons");
            if fav_path.is_file() {
                read_chromium_favicons_wal_safe(&fav_path).unwrap_or_default()
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };
        (bookmarks, history, favicons)
    }
}
