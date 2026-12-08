//! WAL-safe Firefox `places.sqlite` bookmark discovery, snapshot reader, and background watcher.

use crate::model::{CiteError, RawFirefoxBookmark};
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use rusqlite::{Connection, OpenFlags};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime};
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

/// Reads bookmarks from Firefox's `places.sqlite` by copying `places.sqlite`, `-wal`, and `-shm`
/// to an isolated temporary directory first so a running Firefox instance is never locked.
pub fn read_firefox_bookmarks_wal_safe(
    places_sqlite: &Path,
) -> Result<Vec<RawFirefoxBookmark>, CiteError> {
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

    let conn = Connection::open_with_flags(
        &dst_db,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;

    // 1. Load all folder nodes (`type = 2`) to resolve folder paths and identify Firefox's `tags` root.
    let mut folders: HashMap<i64, (i64, String)> = HashMap::new();
    let mut tags_root_id: Option<i64> = None;
    {
        let mut stmt =
            conn.prepare("SELECT id, parent, COALESCE(title, '') FROM moz_bookmarks WHERE type = 2")?;
        let rows = stmt.query_map([], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?))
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
        let mut stmt = conn.prepare(
            "SELECT fk, parent FROM moz_bookmarks WHERE type = 1 AND fk IS NOT NULL",
        )?;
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

fn build_folder_path(mut folder_id: i64, folders: &HashMap<i64, (i64, String)>) -> String {
    let mut parts = Vec::new();
    let mut visited = HashSet::new();
    while let Some((parent, name)) = folders.get(&folder_id) {
        if !visited.insert(folder_id) {
            break;
        }
        let trimmed = name.trim();
        if !trimmed.is_empty() && !matches!(trimmed, "root" | "Bookmarks Menu" | "menu" | "unfiled") {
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
/// and emits fresh bookmark snapshots over a channel with zero UI-thread locks.
pub struct FirefoxSyncWatcher {
    stop_tx: mpsc::Sender<()>,
    _handle: Option<JoinHandle<()>>,
}

impl FirefoxSyncWatcher {
    /// Spawns a background watcher thread for `profile_dirs`, invoking `on_snapshot` on initial
    /// load and whenever `places.sqlite` or `places.sqlite-wal` changes.
    pub fn spawn<F>(profile_dirs: Vec<PathBuf>, mut on_snapshot: F) -> Self
    where
        F: FnMut(Vec<RawFirefoxBookmark>) + Send + 'static,
    {
        let (stop_tx, stop_rx) = mpsc::channel::<()>();

        let handle = thread::Builder::new()
            .name("folio-firefox-sync".into())
            .spawn(move || {
                let read_all = |dirs: &[PathBuf]| -> Vec<RawFirefoxBookmark> {
                    let mut all = Vec::new();
                    for dir in dirs {
                        let db = dir.join("places.sqlite");
                        if db.is_file()
                            && let Ok(mut items) = read_firefox_bookmarks_wal_safe(&db)
                        {
                            all.append(&mut items);
                        }
                    }
                    all
                };

                // Initial immediate read.
                on_snapshot(read_all(&profile_dirs));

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

                let mut last_mtimes: HashMap<PathBuf, Option<SystemTime>> = profile_dirs
                    .iter()
                    .map(|d| (d.clone(), wal_mtime(d)))
                    .collect();

                loop {
                    if stop_rx.try_recv().is_ok() {
                        break;
                    }
                    let mut dirty = false;
                    while let Ok(Ok(ev)) = fs_rx.try_recv() {
                        if ev.paths.iter().any(|p| {
                            p.file_name()
                                .and_then(|n| n.to_str())
                                .is_some_and(|n| n.starts_with("places.sqlite"))
                        }) {
                            dirty = true;
                        }
                    }
                    for dir in &profile_dirs {
                        let cur = wal_mtime(dir);
                        if last_mtimes.get(dir).copied().flatten() != cur {
                            last_mtimes.insert(dir.clone(), cur);
                            dirty = true;
                        }
                    }
                    if dirty {
                        on_snapshot(read_all(&profile_dirs));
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

fn wal_mtime(profile_dir: &Path) -> Option<SystemTime> {
    let wal = profile_dir.join("places.sqlite-wal");
    if let Ok(meta) = fs::metadata(&wal) {
        return meta.modified().ok();
    }
    fs::metadata(profile_dir.join("places.sqlite"))
        .ok()
        .and_then(|m| m.modified().ok())
}
