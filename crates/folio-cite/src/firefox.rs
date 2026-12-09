//! WAL-safe Firefox `places.sqlite` bookmark and history discovery, snapshot reader,
//! and background watcher.

use crate::favicon::read_firefox_favicons_wal_safe;
use crate::model::{CiteError, RawFirefoxBookmark, RawHistoryEntry};
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use rusqlite::{Connection, OpenFlags};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};
use tempfile::TempDir;

/// Discovers local Firefox and Zen Browser profile directories containing `places.sqlite`
/// under `home`.
pub fn discover_firefox_profiles_in_home(home: &Path) -> Vec<PathBuf> {
    let roots = [
        home.join(".mozilla").join("firefox"),
        home.join(".config").join("mozilla").join("firefox"),
        home.join(".zen"),
        home.join(".config").join("zen"),
        home.join(".var")
            .join("app")
            .join("app.zen_browser.zen")
            .join(".zen"),
        home.join("Library")
            .join("Application Support")
            .join("Firefox")
            .join("Profiles"),
        home.join("Library")
            .join("Application Support")
            .join("zen")
            .join("Profiles"),
    ];

    let mut found = Vec::new();
    for root in roots {
        let Ok(entries) = fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() && path.join("places.sqlite").is_file() {
                found.push(path);
            }
        }
    }
    found.sort();
    found.dedup();
    found
}

/// Discovers local Firefox and Zen Browser profile directories containing `places.sqlite`
/// on Linux and macOS.
pub fn discover_firefox_profiles() -> Vec<PathBuf> {
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };
    discover_firefox_profiles_in_home(&home)
}

fn copy_places_snapshot(places_sqlite: &Path) -> Result<(TempDir, PathBuf), CiteError> {
    let tmp = TempDir::new()?;
    let dst_db = tmp.path().join("places.sqlite");
    fs::copy(places_sqlite, &dst_db)?;

    // Copy companion WAL and SHM files when present so recent uncommitted Firefox writes appear.
    for suffix in ["-wal", "-shm"] {
        let mut src_os = places_sqlite.as_os_str().to_os_string();
        src_os.push(suffix);
        let src_aux = PathBuf::from(src_os);
        if src_aux.is_file() {
            let mut dst_os = dst_db.as_os_str().to_os_string();
            dst_os.push(suffix);
            let _ = fs::copy(&src_aux, PathBuf::from(dst_os));
        }
    }
    Ok((tmp, dst_db))
}

/// Reads both bookmarks and browser history from one WAL-safe snapshot of Firefox's `places.sqlite`.
pub fn read_firefox_places_wal_safe(
    places_sqlite: &Path,
) -> Result<(Vec<RawFirefoxBookmark>, Vec<RawHistoryEntry>), CiteError> {
    let (_tmp, dst_db) = copy_places_snapshot(places_sqlite)?;
    let conn = Connection::open_with_flags(
        &dst_db,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;

    let bookmarks = query_bookmarks(&conn)?;
    let history = query_history(&conn).unwrap_or_default();
    Ok((bookmarks, history))
}

/// Reads bookmarks from Firefox's `places.sqlite` by copying `places.sqlite`, `-wal`, and `-shm`
/// to an isolated temporary directory first so a running Firefox instance is never locked.
pub fn read_firefox_bookmarks_wal_safe(
    places_sqlite: &Path,
) -> Result<Vec<RawFirefoxBookmark>, CiteError> {
    let (_tmp, dst_db) = copy_places_snapshot(places_sqlite)?;
    let conn = Connection::open_with_flags(
        &dst_db,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    query_bookmarks(&conn)
}

/// Reads local browser history from Firefox's `places.sqlite` safely without locking Firefox.
pub fn read_firefox_history_wal_safe(
    places_sqlite: &Path,
) -> Result<Vec<RawHistoryEntry>, CiteError> {
    let (_tmp, dst_db) = copy_places_snapshot(places_sqlite)?;
    let conn = Connection::open_with_flags(
        &dst_db,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    query_history(&conn)
}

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

fn query_history(conn: &Connection) -> Result<Vec<RawHistoryEntry>, CiteError> {
    // Gracefully handle minimal test schemas that may omit optional columns like `frecency` or `hidden`.
    let mut cols: HashSet<String> = HashSet::new();
    {
        let mut stmt = conn.prepare("PRAGMA table_info(moz_places)")?;
        for name in stmt.query_map([], |r| r.get::<_, String>(1))?.flatten() {
            cols.insert(name);
        }
    }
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
    let where_clause = if cols.contains("visit_count") {
        "WHERE url IS NOT NULL AND COALESCE(visit_count, 0) > 0"
    } else {
        "WHERE url IS NOT NULL"
    };

    let sql = format!(
        "SELECT url, COALESCE(title, ''), {visit_col}, {last_col}, {frec_col}, {hidden_col}
         FROM moz_places
         {where_clause}
         ORDER BY {frec_col} DESC, {last_col} DESC"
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

/// Background watcher thread that monitors Firefox profile `places.sqlite` / `-wal` changes
/// and emits fresh bookmark + history snapshots over a callback with zero UI-thread locks.
pub struct FirefoxSyncWatcher {
    stop_tx: mpsc::Sender<()>,
    _handle: Option<JoinHandle<()>>,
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
    pub fn spawn_full<F>(profile_dirs: Vec<PathBuf>, mut on_snapshot: F) -> Self
    where
        F: FnMut(Vec<RawFirefoxBookmark>, Vec<RawHistoryEntry>, Vec<(String, Vec<u8>)>)
            + Send
            + 'static,
    {
        let (stop_tx, stop_rx) = mpsc::channel::<()>();

        let handle = thread::Builder::new()
            .name("folio-firefox-sync".into())
            .spawn(move || {
                type PlacesSnapshot = (
                    Vec<RawFirefoxBookmark>,
                    Vec<RawHistoryEntry>,
                    Vec<(String, Vec<u8>)>,
                );
                let read_places = |dirs: &[PathBuf], include_favicons: bool| -> PlacesSnapshot {
                    let mut all_bm = Vec::new();
                    let mut all_hist = Vec::new();
                    let mut all_favs = Vec::new();
                    for dir in dirs {
                        let db = dir.join("places.sqlite");
                        if db.is_file()
                            && let Ok((mut bm, mut hist)) = read_firefox_places_wal_safe(&db)
                        {
                            all_bm.append(&mut bm);
                            all_hist.append(&mut hist);
                        }
                        if include_favicons {
                            let fav_db = dir.join("favicons.sqlite");
                            if fav_db.is_file()
                                && let Ok(mut favs) = read_firefox_favicons_wal_safe(&fav_db)
                            {
                                all_favs.append(&mut favs);
                            }
                        }
                    }
                    (all_bm, all_hist, all_favs)
                };

                // Initial immediate read on background startup.
                let (bm, hist, favs) = read_places(&profile_dirs, true);
                on_snapshot(bm, hist, favs);

                let (fs_tx, fs_rx) = mpsc::channel::<notify::Result<Event>>();
                let mut watcher: Option<RecommendedWatcher> =
                    notify::recommended_watcher(move |res| {
                        let _ = fs_tx.send(res);
                    })
                    .ok();

                if let Some(ref mut w) = watcher {
                    for dir in &profile_dirs {
                        let _ = w.watch(dir, RecursiveMode::NonRecursive);
                    }
                }

                let mut last_places_mtimes: HashMap<PathBuf, Option<SystemTime>> = profile_dirs
                    .iter()
                    .map(|d| (d.clone(), wal_mtime(d, "places.sqlite")))
                    .collect();
                let mut last_fav_mtimes: HashMap<PathBuf, Option<SystemTime>> = profile_dirs
                    .iter()
                    .map(|d| (d.clone(), wal_mtime(d, "favicons.sqlite")))
                    .collect();
                let mut last_sync = Instant::now();
                let mut pending_places = false;
                let mut pending_favs = false;
                const RESYNC_COOLDOWN: Duration = Duration::from_secs(30);

                loop {
                    if stop_rx.try_recv().is_ok() {
                        break;
                    }
                    while let Ok(Ok(ev)) = fs_rx.try_recv() {
                        for p in &ev.paths {
                            if let Some(n) = p.file_name().and_then(|n| n.to_str()) {
                                if n.starts_with("places.sqlite") {
                                    pending_places = true;
                                } else if n.starts_with("favicons.sqlite") {
                                    pending_favs = true;
                                }
                            }
                        }
                    }
                    for dir in &profile_dirs {
                        let cur_p = wal_mtime(dir, "places.sqlite");
                        if last_places_mtimes.get(dir).copied().flatten() != cur_p {
                            last_places_mtimes.insert(dir.clone(), cur_p);
                            pending_places = true;
                        }
                        let cur_f = wal_mtime(dir, "favicons.sqlite");
                        if last_fav_mtimes.get(dir).copied().flatten() != cur_f {
                            last_fav_mtimes.insert(dir.clone(), cur_f);
                            pending_favs = true;
                        }
                    }
                    if (pending_places || pending_favs) && last_sync.elapsed() >= RESYNC_COOLDOWN {
                        let (bm, hist, favs) = read_places(&profile_dirs, pending_favs);
                        on_snapshot(bm, hist, favs);
                        pending_places = false;
                        pending_favs = false;
                        last_sync = Instant::now();
                    }
                    thread::sleep(Duration::from_secs(2));
                }
            })
            .expect("failed to spawn firefox sync watcher");

        Self {
            stop_tx,
            _handle: Some(handle),
        }
    }
}

impl Drop for FirefoxSyncWatcher {
    fn drop(&mut self) {
        let _ = self.stop_tx.send(());
    }
}

fn wal_mtime(profile_dir: &Path, base_name: &str) -> Option<SystemTime> {
    let wal = profile_dir.join(format!("{base_name}-wal"));
    if let Ok(meta) = fs::metadata(&wal) {
        return meta.modified().ok();
    }
    fs::metadata(profile_dir.join(base_name))
        .ok()
        .and_then(|m| m.modified().ok())
}
