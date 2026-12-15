//! Shared WAL/journal-safe SQLite snapshot copy, connection opener, schema inspection, and mtime
//! helpers used by Firefox-family and Chromium-family local browser archive readers.

use crate::model::CiteError;
use rusqlite::{Connection, OpenFlags};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};
use tempfile::{Builder, TempDir};

/// Dedicated temporary directory prefix so stale snapshots left by an abrupt kill can be swept.
pub(crate) const SNAPSHOT_DIR_PREFIX: &str = "folio-cite-snap-";

/// Maximum combined bytes copied into a temporary SQLite snapshot (main DB + `-wal`/`-journal`).
pub(crate) const MAX_SQLITE_SNAPSHOT_BYTES: u64 = 512 * 1024 * 1024;

/// Maximum bytes read from a Chromium `Bookmarks` JSON file.
pub(crate) const MAX_CHROMIUM_BOOKMARKS_BYTES: u64 = 32 * 1024 * 1024;

/// Maximum rows loaded per browser history query so huge profiles stay bounded in RAM.
pub(crate) const MAX_BROWSER_HISTORY_ROWS: usize = 50_000;

/// Age threshold for sweeping orphaned `folio-cite-snap-*` directories on startup.
const STALE_SNAPSHOT_MAX_AGE: Duration = Duration::from_secs(3600);

static SWEPT_STALE_SNAPSHOTS: OnceLock<()> = OnceLock::new();

fn sweep_stale_snapshot_dirs_once() {
    SWEPT_STALE_SNAPSHOTS.get_or_init(|| {
        sweep_stale_snapshot_dirs_in(&std::env::temp_dir(), STALE_SNAPSHOT_MAX_AGE);
    });
}

/// Removes orphaned `folio-cite-snap-*` directories inside `base_dir` older than `max_age`.
pub(crate) fn sweep_stale_snapshot_dirs_in(base_dir: &Path, max_age: Duration) {
    let Ok(entries) = fs::read_dir(base_dir) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !name_str.starts_with(SNAPSHOT_DIR_PREFIX) {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
            continue;
        }
        let is_stale = meta
            .modified()
            .ok()
            .and_then(|m| now.duration_since(m).ok())
            .is_some_and(|age| age >= max_age);
        if is_stale {
            let _ = fs::remove_dir_all(&path);
        }
    }
}

fn validate_regular_file(path: &Path, max_bytes: u64) -> Result<u64, CiteError> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err(CiteError::Io(io::Error::new(
            ErrorKind::InvalidInput,
            format!("refusing non-regular or symlinked file: {}", path.display()),
        )));
    }
    if meta.len() > max_bytes {
        return Err(CiteError::Io(io::Error::new(
            ErrorKind::InvalidData,
            format!(
                "file exceeds {} byte safety cap: {}",
                max_bytes,
                path.display()
            ),
        )));
    }
    Ok(meta.len())
}

fn copy_regular_file_capped(src: &Path, dst: &Path, max_bytes: u64) -> Result<u64, CiteError> {
    validate_regular_file(src, max_bytes)?;
    let src_file = File::open(src)?;
    let open_meta = src_file.metadata()?;
    if !open_meta.file_type().is_file() || open_meta.len() > max_bytes {
        return Err(CiteError::Io(io::Error::new(
            ErrorKind::InvalidData,
            format!("file failed regular-file size check: {}", src.display()),
        )));
    }
    let mut dst_file = File::create(dst)?;
    let mut limited = src_file.take(max_bytes.saturating_add(1));
    let copied = io::copy(&mut limited, &mut dst_file)?;
    if copied > max_bytes {
        return Err(CiteError::Io(io::Error::new(
            ErrorKind::InvalidData,
            format!("file grew past {} byte safety cap during copy", max_bytes),
        )));
    }
    Ok(copied)
}

/// Reads a regular, non-symlinked UTF-8 file up to `max_bytes`.
pub(crate) fn read_regular_file_to_string_capped(
    path: &Path,
    max_bytes: u64,
) -> Result<String, CiteError> {
    validate_regular_file(path, max_bytes)?;
    let file = File::open(path)?;
    let open_meta = file.metadata()?;
    if !open_meta.file_type().is_file() || open_meta.len() > max_bytes {
        return Err(CiteError::Io(io::Error::new(
            ErrorKind::InvalidData,
            format!("file failed regular-file size check: {}", path.display()),
        )));
    }
    let mut buf = Vec::with_capacity(open_meta.len().min(max_bytes) as usize);
    let read = file.take(max_bytes.saturating_add(1)).read_to_end(&mut buf)?;
    if (read as u64) > max_bytes {
        return Err(CiteError::Io(io::Error::new(
            ErrorKind::InvalidData,
            format!("file grew past {} byte safety cap during read", max_bytes),
        )));
    }
    String::from_utf8(buf).map_err(|e| CiteError::Io(io::Error::new(ErrorKind::InvalidData, e)))
}

/// Copies a live browser SQLite file plus any `-wal` and `-journal` companions into an isolated
/// temporary directory so running browsers never experience database lock errors.
///
/// Never copies `-shm` (SQLite rebuilds a consistent WAL index on open), rejects symlinks and
/// oversized files, and propagates companion copy errors other than `NotFound`.
pub(crate) fn copy_sqlite_snapshot(
    db_path: &Path,
    filename: &str,
) -> Result<(TempDir, PathBuf), CiteError> {
    sweep_stale_snapshot_dirs_once();
    validate_regular_file(db_path, MAX_SQLITE_SNAPSHOT_BYTES)?;

    let tmp = Builder::new().prefix(SNAPSHOT_DIR_PREFIX).tempdir()?;
    let dst_db = tmp.path().join(filename);
    let mut total_copied = copy_regular_file_capped(db_path, &dst_db, MAX_SQLITE_SNAPSHOT_BYTES)?;

    for suffix in ["-wal", "-journal"] {
        let mut src_os = db_path.as_os_str().to_os_string();
        src_os.push(suffix);
        let src_aux = PathBuf::from(src_os);
        match fs::symlink_metadata(&src_aux) {
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(CiteError::Io(e)),
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.file_type().is_file() {
                    return Err(CiteError::Io(io::Error::new(
                        ErrorKind::InvalidInput,
                        format!(
                            "refusing non-regular or symlinked SQLite companion: {}",
                            src_aux.display()
                        ),
                    )));
                }
            }
        }
        let remaining = MAX_SQLITE_SNAPSHOT_BYTES.saturating_sub(total_copied);
        let mut dst_os = dst_db.as_os_str().to_os_string();
        dst_os.push(suffix);
        match copy_regular_file_capped(&src_aux, &PathBuf::from(dst_os), remaining) {
            Ok(copied) => total_copied = total_copied.saturating_add(copied),
            Err(CiteError::Io(e)) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        }
    }
    Ok((tmp, dst_db))
}

/// Copies a live browser SQLite database to a temporary directory and opens a connection to the
/// isolated snapshot with `PRAGMA trusted_schema = OFF`.
pub(crate) fn open_sqlite_snapshot(
    db_path: &Path,
    filename: &str,
) -> Result<(TempDir, Connection), CiteError> {
    let (tmp, dst_db) = copy_sqlite_snapshot(db_path, filename)?;
    let conn = Connection::open_with_flags(
        &dst_db,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.execute_batch("PRAGMA trusted_schema = OFF;")?;
    Ok((tmp, conn))
}

/// Builds the shared SQL `WHERE` predicate filtering browser history rows to visible `http(s)`
/// URLs with non-empty titles and positive visit counts.
pub(crate) fn build_history_where_clause(cols: &HashSet<String>) -> String {
    let mut conditions = vec![
        "url IS NOT NULL",
        "(url LIKE 'http://%' OR url LIKE 'https://%')",
    ];
    if cols.contains("title") {
        conditions.push("title IS NOT NULL AND length(trim(title)) > 0");
    }
    if cols.contains("hidden") {
        conditions.push("COALESCE(hidden, 0) = 0");
    }
    if cols.contains("visit_count") {
        conditions.push("COALESCE(visit_count, 0) > 0");
    }
    conditions.join(" AND ")
}

/// Returns the set of column names present on `table` via `PRAGMA table_info(...)`.
pub(crate) fn table_columns(conn: &Connection, table: &str) -> Result<HashSet<String>, CiteError> {
    let mut cols = HashSet::new();
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    for name in stmt.query_map([], |r| r.get::<_, String>(1))?.flatten() {
        cols.insert(name);
    }
    Ok(cols)
}

/// Returns the latest modification timestamp across `base_name`, `base_name-wal`, and
/// `base_name-journal` inside `profile_dir`.
pub(crate) fn sqlite_mtime(profile_dir: &Path, base_name: &str) -> Option<SystemTime> {
    let candidates = [
        profile_dir.join(format!("{base_name}-wal")),
        profile_dir.join(format!("{base_name}-journal")),
        profile_dir.join(base_name),
    ];
    candidates
        .iter()
        .filter_map(|p| fs::metadata(p).ok()?.modified().ok())
        .max()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_sqlite_snapshot_sets_trusted_schema_off_uses_prefix_and_never_copies_shm() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("places.sqlite");
        let live = Connection::open(&db_path).expect("open live db");
        live.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE t(id INTEGER PRIMARY KEY);
             INSERT INTO t VALUES (1);",
        )
        .expect("seed");

        let (snap_tmp, snap_path) =
            copy_sqlite_snapshot(&db_path, "places.sqlite").expect("copy snapshot");
        let dir_name = snap_tmp
            .path()
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("");
        assert!(
            dir_name.starts_with(SNAPSHOT_DIR_PREFIX),
            "snapshot tempdir must use dedicated prefix, got {dir_name}"
        );
        assert!(
            !snap_tmp.path().join("places.sqlite-shm").exists(),
            "copy_sqlite_snapshot must never copy -shm"
        );
        assert!(snap_path.is_file());
        drop(snap_tmp);

        let (_tmp, conn) =
            open_sqlite_snapshot(&db_path, "places.sqlite").expect("open snapshot");
        let trusted: i64 = conn
            .query_row("PRAGMA trusted_schema", [], |r| r.get(0))
            .expect("query trusted_schema");
        assert_eq!(trusted, 0, "PRAGMA trusted_schema must be OFF (0)");
        drop(live);
    }

    #[test]
    fn sweep_stale_snapshot_dirs_removes_stale_prefixed_dirs_only() {
        let base = tempfile::tempdir().expect("base");
        let stale = base.path().join(format!("{SNAPSHOT_DIR_PREFIX}old"));
        let unrelated = base.path().join("other-dir");
        fs::create_dir(&stale).expect("mkdir stale");
        fs::create_dir(&unrelated).expect("mkdir unrelated");

        sweep_stale_snapshot_dirs_in(base.path(), Duration::ZERO);
        assert!(!stale.exists(), "stale prefixed snapshot dir must be removed");
        assert!(unrelated.exists(), "unrelated dir must never be touched");
    }
}
