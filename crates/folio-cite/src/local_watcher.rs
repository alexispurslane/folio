//! Unified background watcher for local Firefox-family and Chromium-family browser profiles.
//!
//! Runs a single background thread with one `notify` watcher, long-interval mtime fallback,
//! per-profile/per-kind dirty tracking, and a 30-second resync cooldown so enabling both Firefox
//! and Chrome archives never spawns parallel watcher threads, wakes idle CPUs every 2 seconds, or
//! stalls shutdown.

use crate::chromium::read_chromium_profile_wal_safe;
use crate::favicon::read_firefox_favicons_wal_safe;
use crate::firefox::read_firefox_places_wal_safe;
use crate::model::{RawFirefoxBookmark, RawHistoryEntry};
use crate::sqlite_snapshot::sqlite_mtime;
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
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

enum WatcherMsg {
    Stop,
    FsEvent(Event),
}

/// Single background watcher thread monitoring both Firefox-family and Chromium-family profiles.
pub struct LocalBrowserWatcher {
    tx: mpsc::Sender<WatcherMsg>,
    handle: Option<JoinHandle<()>>,
}

impl LocalBrowserWatcher {
    /// Spawns one background watcher thread emitting merged bookmarks, history, and favicons.
    /// Degrades gracefully without panicking if OS thread spawning fails.
    pub fn spawn_full<F>(profiles: Vec<LocalBrowserProfile>, mut on_snapshot: F) -> Self
    where
        F: FnMut(Vec<RawFirefoxBookmark>, Vec<RawHistoryEntry>, Vec<(String, Vec<u8>)>)
            + Send
            + 'static,
    {
        let (tx, rx) = mpsc::channel::<WatcherMsg>();
        let fs_tx = tx.clone();

        let handle = match thread::Builder::new()
            .name("folio-browser-sync".into())
            .spawn(move || {
                run_watcher_loop(&profiles, &rx, fs_tx, &mut on_snapshot);
            }) {
            Ok(h) => Some(h),
            Err(err) => {
                eprintln!("folio-cite: failed to spawn local browser sync watcher: {err}");
                None
            }
        };

        Self { tx, handle }
    }
}

impl Drop for LocalBrowserWatcher {
    fn drop(&mut self) {
        let _ = self.tx.send(WatcherMsg::Stop);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

type BrowserSnapshot = (
    Vec<RawFirefoxBookmark>,
    Vec<RawHistoryEntry>,
    Vec<(String, Vec<u8>)>,
);

struct WatcherTrackState {
    last_data_mtimes: Vec<Option<SystemTime>>,
    last_fav_mtimes: Vec<Option<SystemTime>>,
    dirty_data: HashSet<usize>,
    dirty_favs: HashSet<usize>,
    last_sync: Instant,
}

impl WatcherTrackState {
    fn new(profiles: &[LocalBrowserProfile]) -> Self {
        Self {
            last_data_mtimes: profiles.iter().map(profile_data_mtime).collect(),
            last_fav_mtimes: profiles.iter().map(profile_favicon_mtime).collect(),
            dirty_data: HashSet::new(),
            dirty_favs: HashSet::new(),
            last_sync: Instant::now(),
        }
    }

    fn has_pending(&self) -> bool {
        !self.dirty_data.is_empty() || !self.dirty_favs.is_empty()
    }

    fn mark_fs_event(&mut self, profiles: &[LocalBrowserProfile], ev: &Event) {
        for p in &ev.paths {
            let Some(kind) = classify_db_path(p) else {
                continue;
            };
            let Some(parent) = p.parent() else {
                continue;
            };
            for (idx, profile) in profiles.iter().enumerate() {
                if profile.dir() != parent {
                    continue;
                }
                match kind {
                    DbEventKind::Data => {
                        self.dirty_data.insert(idx);
                    }
                    DbEventKind::Favicons => {
                        self.dirty_favs.insert(idx);
                    }
                }
            }
        }
    }

    fn poll_mtimes(&mut self, profiles: &[LocalBrowserProfile]) {
        for (idx, profile) in profiles.iter().enumerate() {
            let cur_data = profile_data_mtime(profile);
            if cur_data.is_some() && self.last_data_mtimes[idx] != cur_data {
                self.last_data_mtimes[idx] = cur_data;
                self.dirty_data.insert(idx);
            }
            let cur_fav = profile_favicon_mtime(profile);
            if cur_fav.is_some() && self.last_fav_mtimes[idx] != cur_fav {
                self.last_fav_mtimes[idx] = cur_fav;
                self.dirty_favs.insert(idx);
            }
        }
    }
}

fn run_watcher_loop<F>(
    profiles: &[LocalBrowserProfile],
    rx: &mpsc::Receiver<WatcherMsg>,
    fs_tx: mpsc::Sender<WatcherMsg>,
    on_snapshot: &mut F,
) where
    F: FnMut(Vec<RawFirefoxBookmark>, Vec<RawHistoryEntry>, Vec<(String, Vec<u8>)>),
{
    const RESYNC_COOLDOWN: Duration = Duration::from_secs(30);
    const IDLE_FALLBACK_POLL: Duration = Duration::from_secs(30);

    let all_indices: HashSet<usize> = (0..profiles.len()).collect();
    let (bm, hist, favs) = read_dirty_profiles(profiles, &all_indices, &all_indices);
    on_snapshot(bm, hist, favs);

    let mut watcher: Option<RecommendedWatcher> = notify::recommended_watcher(move |res| {
        if let Ok(ev) = res {
            let _ = fs_tx.send(WatcherMsg::FsEvent(ev));
        }
    })
    .ok();
    if let Some(ref mut w) = watcher {
        for profile in profiles {
            let _ = w.watch(profile.dir(), RecursiveMode::NonRecursive);
        }
    }

    let mut state = WatcherTrackState::new(profiles);

    loop {
        let wait = if state.has_pending() {
            RESYNC_COOLDOWN.saturating_sub(state.last_sync.elapsed())
        } else {
            IDLE_FALLBACK_POLL
        };

        match rx.recv_timeout(wait) {
            Ok(WatcherMsg::Stop) | Err(RecvTimeoutError::Disconnected) => break,
            Ok(WatcherMsg::FsEvent(ev)) => {
                state.mark_fs_event(profiles, &ev);
                // Drain any queued burst events before checking cooldown.
                while let Ok(msg) = rx.try_recv() {
                    match msg {
                        WatcherMsg::Stop => return,
                        WatcherMsg::FsEvent(more) => state.mark_fs_event(profiles, &more),
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                state.poll_mtimes(profiles);
            }
        }

        if state.has_pending() && state.last_sync.elapsed() >= RESYNC_COOLDOWN {
            let (bm, hist, favs) =
                read_dirty_profiles(profiles, &state.dirty_data, &state.dirty_favs);
            on_snapshot(bm, hist, favs);
            state.dirty_data.clear();
            state.dirty_favs.clear();
            state.last_sync = Instant::now();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DbEventKind {
    Data,
    Favicons,
}

fn classify_db_path(path: &Path) -> Option<DbEventKind> {
    let name = path.file_name().and_then(|n| n.to_str())?;
    match name {
        "places.sqlite"
        | "places.sqlite-wal"
        | "places.sqlite-journal"
        | "History"
        | "History-wal"
        | "History-journal"
        | "Bookmarks" => Some(DbEventKind::Data),
        "favicons.sqlite"
        | "favicons.sqlite-wal"
        | "favicons.sqlite-journal"
        | "Favicons"
        | "Favicons-wal"
        | "Favicons-journal" => Some(DbEventKind::Favicons),
        _ => None,
    }
}

fn read_dirty_profiles(
    profiles: &[LocalBrowserProfile],
    dirty_data: &HashSet<usize>,
    dirty_favs: &HashSet<usize>,
) -> BrowserSnapshot {
    let mut all_bm = Vec::new();
    let mut all_hist = Vec::new();
    let mut all_favs = Vec::new();
    for (idx, profile) in profiles.iter().enumerate() {
        let read_data = dirty_data.contains(&idx);
        let read_favs = dirty_favs.contains(&idx);
        if !read_data && !read_favs {
            continue;
        }
        match profile {
            LocalBrowserProfile::Firefox(dir) => {
                if read_data {
                    let db = dir.join("places.sqlite");
                    if db.is_file()
                        && let Ok((mut bm, mut hist)) = read_firefox_places_wal_safe(&db)
                    {
                        all_bm.append(&mut bm);
                        all_hist.append(&mut hist);
                    }
                }
                if read_favs {
                    let fav_db = dir.join("favicons.sqlite");
                    if fav_db.is_file()
                        && let Ok(mut favs) = read_firefox_favicons_wal_safe(&fav_db)
                    {
                        all_favs.append(&mut favs);
                    }
                }
            }
            LocalBrowserProfile::Chromium(dir) => {
                if read_data {
                    let (mut bm, mut hist, mut favs) =
                        read_chromium_profile_wal_safe(dir, read_favs);
                    all_bm.append(&mut bm);
                    all_hist.append(&mut hist);
                    all_favs.append(&mut favs);
                } else if read_favs {
                    let fav_db = dir.join("Favicons");
                    if fav_db.is_file()
                        && let Ok(mut favs) =
                            crate::chromium::read_chromium_favicons_wal_safe(&fav_db)
                    {
                        all_favs.append(&mut favs);
                    }
                }
            }
        }
    }
    (all_bm, all_hist, all_favs)
}

fn profile_data_mtime(profile: &LocalBrowserProfile) -> Option<SystemTime> {
    match profile {
        LocalBrowserProfile::Firefox(dir) => sqlite_mtime(dir, "places.sqlite"),
        LocalBrowserProfile::Chromium(dir) => {
            let hist = sqlite_mtime(dir, "History");
            let bm = fs::metadata(dir.join("Bookmarks"))
                .ok()
                .and_then(|m| m.modified().ok());
            match (hist, bm) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_db_path_ignores_chromium_history_provider_cache() {
        assert_eq!(
            classify_db_path(Path::new("/p/History Provider Cache")),
            None
        );
        assert_eq!(
            classify_db_path(Path::new("/p/History")),
            Some(DbEventKind::Data)
        );
        assert_eq!(
            classify_db_path(Path::new("/p/History-wal")),
            Some(DbEventKind::Data)
        );
        assert_eq!(
            classify_db_path(Path::new("/p/Bookmarks")),
            Some(DbEventKind::Data)
        );
        assert_eq!(
            classify_db_path(Path::new("/p/Favicons-wal")),
            Some(DbEventKind::Favicons)
        );
    }
}
