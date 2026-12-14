//! Shared WAL/journal-safe SQLite snapshot copy, connection opener, schema inspection, and mtime
//! helpers used by Firefox-family and Chromium-family local browser archive readers.

use crate::model::CiteError;
use rusqlite::{Connection, OpenFlags};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use tempfile::TempDir;

/// Copies a live browser SQLite file plus any `-wal`, `-shm`, and `-journal` companions into an
/// isolated temporary directory so running browsers never experience database lock errors.
pub(crate) fn copy_sqlite_snapshot(
    db_path: &Path,
    filename: &str,
) -> Result<(TempDir, PathBuf), CiteError> {
    let tmp = TempDir::new()?;
    let dst_db = tmp.path().join(filename);
    fs::copy(db_path, &dst_db)?;

    for suffix in ["-wal", "-shm", "-journal"] {
        let mut src_os = db_path.as_os_str().to_os_string();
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

/// Copies a live browser SQLite database to a temporary directory and opens a connection to the
/// isolated snapshot.
pub(crate) fn open_sqlite_snapshot(
    db_path: &Path,
    filename: &str,
) -> Result<(TempDir, Connection), CiteError> {
    let (tmp, dst_db) = copy_sqlite_snapshot(db_path, filename)?;
    let conn = Connection::open_with_flags(
        &dst_db,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    Ok((tmp, conn))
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
