//! Unified background watcher for local Firefox-family and Chromium-family browser profiles.
//!
//! Runs a single background thread with one `notify` watcher, mtime fallback polling, and a
//! 30-second resync cooldown so enabling both Firefox and Chrome archives never spawns parallel
//! watcher threads or locks running browser databases.

use crate::chromium::read_chromium_profile_wal_safe;
use crate::favicon::read_firefox_favicons_wal_safe;
use crate::firefox::read_firefox_places_wal_safe;
use crate::model::{RawFirefoxBookmark, RawHistoryEntry};
use crate::sqlite_snapshot::sqlite_mtime;
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

/// One local browser profile directory watched by [`LocalBrowserWatcher`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum LocalBrowserProfile {
    Firefox(PathBuf),
    Chromium(PathBuf),
}

impl LocalBrowserProfile {
    pub fn dir(&self) -> &Path {
        match self {
            Self::Firefox(p) | Self::Chromium(p) => p.as_path(),
        }
    }
}

/// Single background watcher thread monitoring both Firefox-family and Chromium-family profiles.
pub struct LocalBrowserWatcher {
    stop_tx: mpsc::Sender<()>,
    _handle: Option<JoinHandle<()>>,
}

impl LocalBrowserWatcher {
    /// Spawns one background watcher thread emitting merged bookmarks, history, and favicons.
    pub fn spawn_full<F>(profiles: Vec<LocalBrowserProfile>, mut on_snapshot: F) -> Self
    where
        F: FnMut(Vec<RawFirefoxBookmark>, Vec<RawHistoryEntry>, Vec<(String, Vec<u8>)>)
            + Send
            + 'static,
    {
        let (stop_tx, stop_rx) = mpsc::channel::<()>();

        let handle = thread::Builder::new()
            .name("folio-browser-sync".into())
            .spawn(move || {
                let (bm, hist, favs) = read_all_profiles(&profiles, true);
                on_snapshot(bm, hist, favs);

                let (fs_tx, fs_rx) = mpsc::channel::<notify::Result<Event>>();
                let mut watcher: Option<RecommendedWatcher> =
                    notify::recommended_watcher(move |res| {
                        let _ = fs_tx.send(res);
                    })
                    .ok();

                if let Some(ref mut w) = watcher {
                    for profile in &profiles {
                        let _ = w.watch(profile.dir(), RecursiveMode::NonRecursive);
                    }
                }

                let mut last_data_mtimes: HashMap<PathBuf, Option<SystemTime>> = profiles
                    .iter()
                    .map(|p| (p.dir().to_path_buf(), profile_data_mtime(p)))
                    .collect();
                let mut last_fav_mtimes: HashMap<PathBuf, Option<SystemTime>> = profiles
                    .iter()
                    .map(|p| (p.dir().to_path_buf(), profile_favicon_mtime(p)))
                    .collect();
                let mut last_sync = Instant::now();
                let mut pending_data = false;
                let mut pending_favs = false;
                const RESYNC_COOLDOWN: Duration = Duration::from_secs(30);

                loop {
                    if stop_rx.try_recv().is_ok() {
                        break;
                    }
                    drain_fs_events(&fs_rx, &mut pending_data, &mut pending_favs);
                    for profile in &profiles {
                        pending_data |= poll_mtime(
                            profile.dir(),
                            profile_data_mtime(profile),
                            &mut last_data_mtimes,
                        );
                        pending_favs |= poll_mtime(
                            profile.dir(),
                            profile_favicon_mtime(profile),
                            &mut last_fav_mtimes,
                        );
                    }
                    if (pending_data || pending_favs) && last_sync.elapsed() >= RESYNC_COOLDOWN {
                        let (bm, hist, favs) = read_all_profiles(&profiles, pending_favs);
                        on_snapshot(bm, hist, favs);
                        pending_data = false;
                        pending_favs = false;
                        last_sync = Instant::now();
                    }
                    thread::sleep(Duration::from_secs(2));
                }
            })
            .expect("failed to spawn local browser sync watcher");

        Self {
            stop_tx,
            _handle: Some(handle),
        }
    }
}

impl Drop for LocalBrowserWatcher {
    fn drop(&mut self) {
        let _ = self.stop_tx.send(());
    }
}

type BrowserSnapshot = (
    Vec<RawFirefoxBookmark>,
    Vec<RawHistoryEntry>,
    Vec<(String, Vec<u8>)>,
);

fn read_all_profiles(profiles: &[LocalBrowserProfile], include_favicons: bool) -> BrowserSnapshot {
    let mut all_bm = Vec::new();
    let mut all_hist = Vec::new();
    let mut all_favs = Vec::new();
    for profile in profiles {
        match profile {
            LocalBrowserProfile::Firefox(dir) => {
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
            LocalBrowserProfile::Chromium(dir) => {
                let (mut bm, mut hist, mut favs) =
                    read_chromium_profile_wal_safe(dir, include_favicons);
                all_bm.append(&mut bm);
                all_hist.append(&mut hist);
                all_favs.append(&mut favs);
            }
        }
    }
    (all_bm, all_hist, all_favs)
}

fn drain_fs_events(
    fs_rx: &mpsc::Receiver<notify::Result<Event>>,
    pending_data: &mut bool,
    pending_favs: &mut bool,
) {
    while let Ok(Ok(ev)) = fs_rx.try_recv() {
        for p in &ev.paths {
            let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if name.starts_with("places.sqlite")
                || name.starts_with("History")
                || name == "Bookmarks"
            {
                *pending_data = true;
            } else if name.starts_with("favicons.sqlite") || name.starts_with("Favicons") {
                *pending_favs = true;
            }
        }
    }
}

fn profile_data_mtime(profile: &LocalBrowserProfile) -> Option<SystemTime> {
    match profile {
        LocalBrowserProfile::Firefox(dir) => sqlite_mtime(dir, "places.sqlite"),
        LocalBrowserProfile::Chromium(dir) => {
            let hist_t = sqlite_mtime(dir, "History");
            let bm_t = fs::metadata(dir.join("Bookmarks"))
                .ok()
                .and_then(|m| m.modified().ok());
            match (hist_t, bm_t) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (a, b) => a.or(b),
            }
        }
    }
}

fn profile_favicon_mtime(profile: &LocalBrowserProfile) -> Option<SystemTime> {
    match profile {
        LocalBrowserProfile::Firefox(dir) => sqlite_mtime(dir, "favicons.sqlite"),
        LocalBrowserProfile::Chromium(dir) => sqlite_mtime(dir, "Favicons"),
    }
}

fn poll_mtime(
    dir: &Path,
    cur: Option<SystemTime>,
    last_mtimes: &mut HashMap<PathBuf, Option<SystemTime>>,
) -> bool {
    if last_mtimes.get(dir).copied().flatten() == cur {
        return false;
    }
    last_mtimes.insert(dir.to_path_buf(), cur);
    true
}
