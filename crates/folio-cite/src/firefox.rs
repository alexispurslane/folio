//! WAL-safe Firefox-family (`places.sqlite`) bookmark and history discovery and snapshot reader
//! covering Firefox, Zen, Waterfox, LibreWolf, Floorp, Mullvad Browser, and GNU IceCat.

use crate::local_watcher::{LocalBrowserProfile, LocalBrowserWatcher};
use crate::model::{CiteError, RawFirefoxBookmark, RawHistoryEntry};
#[cfg(not(target_arch = "wasm32"))]
use crate::sqlite_snapshot::{
    MAX_BROWSER_HISTORY_ROWS, build_history_where_clause, open_sqlite_snapshot, table_columns,
};
#[cfg(not(target_arch = "wasm32"))]
use rusqlite::Connection;
#[cfg(not(target_arch = "wasm32"))]
use std::collections::{HashMap, HashSet};
#[cfg(not(target_arch = "wasm32"))]
use std::fs;
use std::path::{Path, PathBuf};

/// Discovers local Firefox-family profile directories containing `places.sqlite` under `home`.
///
/// Covers Firefox, Zen, Waterfox, LibreWolf, Floorp, Mullvad Browser, and GNU IceCat across
/// Linux native, XDG, Flatpak, Snap, and macOS Application Support paths.
#[cfg(target_arch = "wasm32")]
pub fn discover_firefox_profiles_in_home(_home: &Path) -> Vec<PathBuf> {
    Vec::new()
}

#[cfg(not(target_arch = "wasm32"))]
pub fn discover_firefox_profiles_in_home(home: &Path) -> Vec<PathBuf> {
    let roots = [
        // Firefox (Linux native, XDG, Flatpak, Snap, macOS)
        home.join(".mozilla").join("firefox"),
        home.join(".config").join("mozilla").join("firefox"),
        home.join(".var")
            .join("app")
            .join("org.mozilla.firefox")
            .join(".mozilla")
            .join("firefox"),
        home.join("snap")
            .join("firefox")
            .join("common")
            .join(".mozilla")
            .join("firefox"),
        home.join("Library")
            .join("Application Support")
            .join("Firefox")
            .join("Profiles"),
        // Zen Browser
        home.join(".zen"),
        home.join(".config").join("zen"),
        home.join(".var")
            .join("app")
            .join("app.zen_browser.zen")
            .join(".zen"),
        home.join("Library")
            .join("Application Support")
            .join("zen")
            .join("Profiles"),
        // Waterfox
        home.join(".waterfox"),
        home.join(".config").join("waterfox"),
        home.join(".var")
            .join("app")
            .join("net.waterfox.waterfox")
            .join(".waterfox"),
        home.join("Library")
            .join("Application Support")
            .join("Waterfox")
            .join("Profiles"),
        // LibreWolf
        home.join(".librewolf"),
        home.join(".config").join("librewolf"),
        home.join(".var")
            .join("app")
            .join("io.gitlab.librewolf-community")
            .join(".librewolf"),
        home.join("Library")
            .join("Application Support")
            .join("LibreWolf")
            .join("Profiles"),
        // Floorp
        home.join(".floorp"),
        home.join(".config").join("floorp"),
        home.join(".var")
            .join("app")
            .join("one.ablaze.floorp")
            .join(".floorp"),
        home.join("Library")
            .join("Application Support")
            .join("Floorp")
            .join("Profiles"),
        // Mullvad Browser
        home.join(".mullvad").join("mullvadbrowser"),
        home.join(".config").join("mullvad").join("mullvadbrowser"),
        home.join("Library")
            .join("Application Support")
            .join("MullvadBrowser")
            .join("Profiles"),
        // GNU IceCat
        home.join(".mozilla").join("icecat"),
        home.join(".config").join("mozilla").join("icecat"),
    ];

    let mut found = Vec::new();
    let mut seen_canonical = std::collections::HashSet::new();
    for root in roots {
        let Ok(entries) = fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() && path.join("places.sqlite").is_file() {
                let canon = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
                if seen_canonical.insert(canon.clone()) {
                    found.push(canon);
                }
            }
        }
    }
    found.sort();
    found
}

/// Discovers local Firefox-family profile directories containing `places.sqlite` on Linux and macOS.
pub fn discover_firefox_profiles() -> Vec<PathBuf> {
    #[cfg(target_arch = "wasm32")]
    {
        Vec::new()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let Some(home) = dirs::home_dir() else {
            return Vec::new();
        };
        discover_firefox_profiles_in_home(&home)
    }
}

/// Reads both bookmarks and browser history from one WAL-safe snapshot of Firefox's `places.sqlite`.
#[cfg(target_arch = "wasm32")]
pub fn read_firefox_places_wal_safe(
    _places_sqlite: &Path,
) -> Result<(Vec<RawFirefoxBookmark>, Vec<RawHistoryEntry>), CiteError> {
    Err(CiteError::Storage(
        "local Firefox places.sqlite databases are only available on desktop".to_owned(),
    ))
}

/// Reads both bookmarks and browser history from one WAL-safe snapshot of Firefox's `places.sqlite`.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_firefox_places_wal_safe(
    places_sqlite: &Path,
) -> Result<(Vec<RawFirefoxBookmark>, Vec<RawHistoryEntry>), CiteError> {
    let (_tmp, conn) = open_sqlite_snapshot(places_sqlite, "places.sqlite")?;
    let bookmarks = query_bookmarks(&conn)?;
    let history = query_history(&conn).unwrap_or_default();
    Ok((bookmarks, history))
}

/// Reads bookmarks from Firefox's `places.sqlite` by copying `places.sqlite` and its
/// `-wal`/`-journal` companions to an isolated temporary directory first so a running Firefox
/// instance is never locked.
#[cfg(target_arch = "wasm32")]
pub fn read_firefox_bookmarks_wal_safe(
    _places_sqlite: &Path,
) -> Result<Vec<RawFirefoxBookmark>, CiteError> {
    Err(CiteError::Storage(
        "local Firefox places.sqlite databases are only available on desktop".to_owned(),
    ))
}

/// Reads bookmarks from Firefox's `places.sqlite` by copying `places.sqlite` and its
/// `-wal`/`-journal` companions to an isolated temporary directory first so a running Firefox
/// instance is never locked.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_firefox_bookmarks_wal_safe(
    places_sqlite: &Path,
) -> Result<Vec<RawFirefoxBookmark>, CiteError> {
    let (_tmp, conn) = open_sqlite_snapshot(places_sqlite, "places.sqlite")?;
    query_bookmarks(&conn)
}

/// Reads local browser history from Firefox's `places.sqlite` safely without locking Firefox.
#[cfg(target_arch = "wasm32")]
pub fn read_firefox_history_wal_safe(
    _places_sqlite: &Path,
) -> Result<Vec<RawHistoryEntry>, CiteError> {
    Err(CiteError::Storage(
        "local Firefox places.sqlite databases are only available on desktop".to_owned(),
    ))
}

/// Reads local browser history from Firefox's `places.sqlite` safely without locking Firefox.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_firefox_history_wal_safe(
    places_sqlite: &Path,
) -> Result<Vec<RawHistoryEntry>, CiteError> {
    let (_tmp, conn) = open_sqlite_snapshot(places_sqlite, "places.sqlite")?;
    query_history(&conn)
}

#[cfg(not(target_arch = "wasm32"))]
fn query_bookmarks(conn: &Connection) -> Result<Vec<RawFirefoxBookmark>, CiteError> {
    // 1. Load all folder nodes (`type = 2`) to resolve folder paths and identify Firefox's `tags` root.
    let mut folders: HashMap<i64, (i64, String)> = HashMap::new();
    let mut tags_root_id: Option<i64> = None;
    {
        let mut stmt = conn
            .prepare("SELECT id, parent, COALESCE(title, '') FROM moz_bookmarks WHERE type = 2")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        for row in rows.flatten() {
            let (id, parent, title) = row;
            if parent == 1 && title.eq_ignore_ascii_case("tags") {
                tags_root_id = Some(id);
            }
            folders.insert(id, (parent, title));
        }
    }

    // 2. Identify tag folder IDs (direct children of `tags_root_id`) and collect URL -> tag names.
    let mut tag_folders: HashMap<i64, String> = HashMap::new();
    if let Some(root_id) = tags_root_id {
        for (&id, (parent, title)) in &folders {
            if *parent == root_id && !title.is_empty() {
                tag_folders.insert(id, title.clone());
            }
        }
    }

    let mut url_tags: HashMap<i64, Vec<String>> = HashMap::new();
    if !tag_folders.is_empty() {
        let mut stmt =
            conn.prepare("SELECT fk, parent FROM moz_bookmarks WHERE type = 1 AND fk IS NOT NULL")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?;
        for row in rows.flatten() {
            let (fk, parent) = row;
            if let Some(tag_name) = tag_folders.get(&parent) {
                let entry = url_tags.entry(fk).or_default();
                if !entry.contains(tag_name) {
                    entry.push(tag_name.clone());
                }
            }
        }
    }

    // 3. Query real bookmarks (`type = 1` outside tag folders) joined with `moz_places`.
    let mut out = Vec::new();
    let mut seen_urls: HashSet<String> = HashSet::new();
    {
        let mut stmt = conn.prepare(
            "
            SELECT b.fk, b.parent, COALESCE(b.title, ''), COALESCE(b.dateAdded, 0),
                   p.url, COALESCE(p.title, '')
            FROM moz_bookmarks b
            JOIN moz_places p ON p.id = b.fk
            WHERE b.type = 1 AND p.url IS NOT NULL
            ORDER BY b.dateAdded DESC
            ",
        )?;

        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
            ))
        })?;

        for row in rows.flatten() {
            let (fk, parent, b_title, date_added_us, url, p_title) = row;
            if tag_folders.contains_key(&parent) {
                continue;
            }
            if !url.starts_with("http://") && !url.starts_with("https://") {
                continue;
            }
            if !seen_urls.insert(url.clone()) {
                continue;
            }

            let title = if !b_title.trim().is_empty() {
                b_title.trim().to_owned()
            } else if !p_title.trim().is_empty() {
                p_title.trim().to_owned()
            } else {
                url.clone()
            };

            let folder = build_folder_path(parent, &folders);
            let mut tags = url_tags.get(&fk).cloned().unwrap_or_default();
            tags.sort();

            out.push(RawFirefoxBookmark {
                title,
                url,
                folder,
                tags,
                date_added_secs: date_added_us / 1_000_000,
            });
        }
    }

    Ok(out)
}

#[cfg(not(target_arch = "wasm32"))]
fn query_history(conn: &Connection) -> Result<Vec<RawHistoryEntry>, CiteError> {
    // Gracefully handle minimal test schemas that may omit optional columns like `frecency` or `hidden`.
    let cols = table_columns(conn, "moz_places")?;
    if !cols.contains("url") {
        return Ok(Vec::new());
    }

    let visit_col = if cols.contains("visit_count") {
        "COALESCE(visit_count, 0)"
    } else {
        "0"
    };
    let last_col = if cols.contains("last_visit_date") {
        "COALESCE(last_visit_date, 0)"
    } else {
        "0"
    };
    let frec_col = if cols.contains("frecency") {
        "COALESCE(frecency, 0)"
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
        "SELECT url, COALESCE(title, ''), {visit_col}, {last_col}, {frec_col}, {hidden_col}
         FROM moz_places
         WHERE {where_clause}
         ORDER BY {frec_col} DESC, {last_col} DESC
         LIMIT {MAX_BROWSER_HISTORY_ROWS}"
    );

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |r| {
        Ok(RawHistoryEntry {
            url: r.get(0)?,
            title: r.get(1)?,
            visit_count: r.get::<_, i64>(2)?.max(0) as u32,
            last_visit_secs: r.get::<_, i64>(3)?.max(0) / 1_000_000,
            frecency: r.get::<_, i64>(4)?.max(0),
            hidden: r.get::<_, i64>(5)? != 0,
            visit_types: Vec::new(),
        })
    })?;

    Ok(rows.flatten().collect())
}

#[cfg(not(target_arch = "wasm32"))]
fn build_folder_path(mut folder_id: i64, folders: &HashMap<i64, (i64, String)>) -> String {
    let mut parts = Vec::new();
    let mut visited = HashSet::new();
    while let Some((parent, name)) = folders.get(&folder_id) {
        if !visited.insert(folder_id) {
            break;
        }
        let trimmed = name.trim();
        if !trimmed.is_empty() && !matches!(trimmed, "root" | "Bookmarks Menu" | "menu" | "unfiled")
        {
            parts.push(trimmed.to_owned());
        }
        if *parent <= 1 {
            break;
        }
        folder_id = *parent;
    }
    parts.reverse();
    parts.join("/")
}

/// Backward-compatible wrapper around [`LocalBrowserWatcher`] watching Firefox-family profiles.
pub struct FirefoxSyncWatcher {
    _inner: LocalBrowserWatcher,
}

impl FirefoxSyncWatcher {
    /// Spawns a background watcher thread emitting bookmark snapshots (backward-compatible).
    pub fn spawn<F>(profile_dirs: Vec<PathBuf>, mut on_snapshot: F) -> Self
    where
        F: FnMut(Vec<RawFirefoxBookmark>) + Send + 'static,
    {
        Self::spawn_with_history(profile_dirs, move |bookmarks, _history| {
            on_snapshot(bookmarks);
        })
    }

    /// Spawns a background watcher thread emitting both bookmarks and filtered history snapshots.
    pub fn spawn_with_history<F>(profile_dirs: Vec<PathBuf>, mut on_snapshot: F) -> Self
    where
        F: FnMut(Vec<RawFirefoxBookmark>, Vec<RawHistoryEntry>) + Send + 'static,
    {
        Self::spawn_full(profile_dirs, move |bookmarks, history, _favicons| {
            on_snapshot(bookmarks, history);
        })
    }

    /// Spawns a background watcher thread emitting bookmarks, history, and WAL-safe favicons.
    pub fn spawn_full<F>(profile_dirs: Vec<PathBuf>, on_snapshot: F) -> Self
    where
        F: FnMut(Vec<RawFirefoxBookmark>, Vec<RawHistoryEntry>, Vec<(String, Vec<u8>)>)
            + Send
            + 'static,
    {
        let profiles = profile_dirs
            .into_iter()
            .map(LocalBrowserProfile::Firefox)
            .collect();
        Self {
            _inner: LocalBrowserWatcher::spawn_full(profiles, on_snapshot),
        }
    }
}
