//! Synchronous path-keyed byte storage boundary (`ByteStore`) and in-memory `WasmVfs`
//! used for IndexedDB-backed persistence on `wasm32` and testable on every target.

use crate::document::normalize_lexical_path;
use crate::time::SystemTime;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock};

/// Observable mutation emitted to a registered persistence flush hook after a `WasmVfs` write or delete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VfsMutation {
    Put { path: PathBuf, bytes: Vec<u8> },
    Remove { path: PathBuf },
}

/// Callback invoked outside `WasmVfs` locks whenever a file is written or removed so the web host
/// can mirror mutations asynchronously to IndexedDB (`folio_vfs_v1`).
pub type VfsFlushHook = Arc<dyn Fn(VfsMutation) + Send + Sync>;

/// Authoritative synchronous byte-storage boundary shared by native atomic disk persistence and
/// `WasmVfs` so autosave and sidecar business logic run through one implementation.
pub trait ByteStore {
    fn read(&self, path: &Path) -> io::Result<Vec<u8>>;

    fn read_to_string(&self, path: &Path) -> io::Result<String> {
        let bytes = self.read(path)?;
        String::from_utf8(bytes).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
    }

    fn atomic_write_bytes(
        &self,
        path: &Path,
        bytes: &[u8],
        mtime: Option<SystemTime>,
    ) -> io::Result<()>;

    fn remove_file(&self, path: &Path) -> io::Result<()>;
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()>;
    fn exists(&self, path: &Path) -> bool;
    fn is_file(&self, path: &Path) -> bool;

    /// Returns `true` when any filesystem entry (including a dangling symlink on native) exists
    /// at `path`, preventing quarantine operations from clobbering existing paths.
    fn entry_exists(&self, path: &Path) -> bool {
        self.exists(path)
    }

    fn modified(&self, path: &Path) -> io::Result<SystemTime>;
    fn list_dir_files(&self, dir: &Path) -> io::Result<Vec<PathBuf>>;

    /// Durable parent-directory barrier after delete or rename (Unix `fsync`; no-op on `WasmVfs`).
    fn sync_parent_dir(&self, _dir: &Path) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Clone)]
struct VfsEntry {
    bytes: Vec<u8>,
    mtime: SystemTime,
}

#[derive(Default)]
struct WasmVfsInner {
    files: RwLock<BTreeMap<PathBuf, VfsEntry>>,
    flush_hook: RwLock<Option<VfsFlushHook>>,
}

/// In-memory virtual path byte store for `wasm32` (hydrated from IndexedDB at boot and mirrored
/// asynchronously via [`Self::set_flush_hook`]). Cloning a `WasmVfs` produces a cheap handle to
/// the same underlying store.
#[derive(Clone, Default)]
pub struct WasmVfs {
    inner: Arc<WasmVfsInner>,
}

impl WasmVfs {
    /// Creates an empty in-memory virtual filesystem.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers or clears the callback notified on every `write_bytes`, `remove`, or `rename`.
    pub fn set_flush_hook(&self, hook: Option<VfsFlushHook>) {
        if let Ok(mut guard) = self.inner.flush_hook.write() {
            *guard = hook;
        }
    }

    fn emit_mutation(&self, mutation: VfsMutation) {
        let hook = self
            .inner
            .flush_hook
            .read()
            .ok()
            .and_then(|guard| guard.clone());
        if let Some(cb) = hook {
            cb(mutation);
        }
    }

    fn normalize_key(path: &Path) -> io::Result<PathBuf> {
        if path.as_os_str().is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "virtual path cannot be empty",
            ));
        }
        Ok(normalize_lexical_path(path))
    }

    /// Atomically writes `bytes` at normalized `path` using the current wall clock as mtime.
    pub fn write_bytes(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        self.write_bytes_with_mtime(path, bytes, None)
    }

    /// Atomically writes `bytes` at normalized `path` with an explicit or current `mtime`.
    pub fn write_bytes_with_mtime(
        &self,
        path: &Path,
        bytes: &[u8],
        mtime: Option<SystemTime>,
    ) -> io::Result<()> {
        let key = Self::normalize_key(path)?;
        let entry = VfsEntry {
            bytes: bytes.to_vec(),
            mtime: mtime.unwrap_or_else(SystemTime::now),
        };
        {
            let mut files = self
                .inner
                .files
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            files.insert(key.clone(), entry);
        }
        self.emit_mutation(VfsMutation::Put {
            path: key,
            bytes: bytes.to_vec(),
        });
        Ok(())
    }

    /// Reads the raw bytes stored at normalized `path`, returning `ErrorKind::NotFound` if absent.
    pub fn read_bytes(&self, path: &Path) -> io::Result<Vec<u8>> {
        let key = Self::normalize_key(path)?;
        let files = self
            .inner
            .files
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        files.get(&key).map(|e| e.bytes.clone()).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("virtual file not found: {}", key.display()),
            )
        })
    }

    /// Reads UTF-8 text stored at normalized `path`.
    pub fn read_to_string(&self, path: &Path) -> io::Result<String> {
        let bytes = self.read_bytes(path)?;
        String::from_utf8(bytes).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
    }

    /// Removes normalized `path`, returning `ErrorKind::NotFound` if absent.
    pub fn remove(&self, path: &Path) -> io::Result<()> {
        let key = Self::normalize_key(path)?;
        let removed = {
            let mut files = self
                .inner
                .files
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            files.remove(&key).is_some()
        };
        if !removed {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("virtual file not found: {}", key.display()),
            ));
        }
        self.emit_mutation(VfsMutation::Remove { path: key });
        Ok(())
    }

    /// Atomically renames `from` to `to`, replacing any existing file at `to`.
    pub fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        let from_key = Self::normalize_key(from)?;
        let to_key = Self::normalize_key(to)?;
        let moved_bytes = {
            let mut files = self
                .inner
                .files
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if from_key == to_key {
                if files.contains_key(&from_key) {
                    return Ok(());
                }
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("virtual file not found: {}", from_key.display()),
                ));
            }
            let Some(entry) = files.remove(&from_key) else {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("virtual file not found: {}", from_key.display()),
                ));
            };
            let bytes = entry.bytes.clone();
            files.insert(to_key.clone(), entry);
            bytes
        };
        self.emit_mutation(VfsMutation::Remove { path: from_key });
        self.emit_mutation(VfsMutation::Put {
            path: to_key,
            bytes: moved_bytes,
        });
        Ok(())
    }

    /// Returns `true` when a file exists at normalized `path`.
    #[must_use]
    pub fn exists(&self, path: &Path) -> bool {
        let Ok(key) = Self::normalize_key(path) else {
            return false;
        };
        let files = self
            .inner
            .files
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        files.contains_key(&key)
    }

    /// Returns `true` when normalized `path` names a stored virtual file.
    #[must_use]
    pub fn is_file(&self, path: &Path) -> bool {
        self.exists(path)
    }

    /// Returns the stored modification timestamp for normalized `path`.
    pub fn modified(&self, path: &Path) -> io::Result<SystemTime> {
        let key = Self::normalize_key(path)?;
        let files = self
            .inner
            .files
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        files.get(&key).map(|e| e.mtime).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("virtual file not found: {}", key.display()),
            )
        })
    }

    /// Lists direct child file paths under normalized `dir` in deterministic sorted order.
    #[must_use]
    pub fn list_dir(&self, dir: &Path) -> Vec<PathBuf> {
        let norm_dir = normalize_lexical_path(dir);
        let files = self
            .inner
            .files
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        files
            .keys()
            .filter(|path| path.parent() == Some(norm_dir.as_path()))
            .cloned()
            .collect()
    }

    /// Exports every stored `(normalized_path, bytes)` pair in deterministic sorted order for
    /// snapshot persistence or IndexedDB synchronization.
    #[must_use]
    pub fn export_snapshot(&self) -> Vec<(String, Vec<u8>)> {
        let files = self
            .inner
            .files
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        files
            .iter()
            .map(|(path, entry)| (path.to_string_lossy().into_owned(), entry.bytes.clone()))
            .collect()
    }

    /// Replaces the in-memory store with `entries` hydrated from persistent storage without
    /// firing the flush hook.
    pub fn hydrate_snapshot<I, P>(&self, entries: I)
    where
        I: IntoIterator<Item = (P, Vec<u8>)>,
        P: Into<PathBuf>,
    {
        let now = SystemTime::now();
        let mut fresh = BTreeMap::new();
        for (raw_path, bytes) in entries {
            let path = raw_path.into();
            if let Ok(key) = Self::normalize_key(&path) {
                fresh.insert(key, VfsEntry { bytes, mtime: now });
            }
        }
        let mut files = self
            .inner
            .files
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *files = fresh;
    }
}

impl ByteStore for WasmVfs {
    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        self.read_bytes(path)
    }

    fn atomic_write_bytes(
        &self,
        path: &Path,
        bytes: &[u8],
        mtime: Option<SystemTime>,
    ) -> io::Result<()> {
        self.write_bytes_with_mtime(path, bytes, mtime)
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        self.remove(path)
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        WasmVfs::rename(self, from, to)
    }

    fn exists(&self, path: &Path) -> bool {
        WasmVfs::exists(self, path)
    }

    fn is_file(&self, path: &Path) -> bool {
        WasmVfs::is_file(self, path)
    }

    fn modified(&self, path: &Path) -> io::Result<SystemTime> {
        WasmVfs::modified(self, path)
    }

    fn list_dir_files(&self, dir: &Path) -> io::Result<Vec<PathBuf>> {
        Ok(self.list_dir(dir))
    }
}

/// Native host filesystem implementation of [`ByteStore`] preserving atomic `0o600` temp-file
/// writes, `sync_all`, `fs::rename`, and parent-directory `sync_all`.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Clone, Copy, Default)]
pub struct NativeFs;

#[cfg(not(target_arch = "wasm32"))]
impl ByteStore for NativeFs {
    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        std::fs::read(path)
    }

    fn atomic_write_bytes(
        &self,
        path: &Path,
        bytes: &[u8],
        mtime: Option<SystemTime>,
    ) -> io::Result<()> {
        crate::autosave::native_atomic_write_bytes(path, bytes, mtime)
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        std::fs::remove_file(path)
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        std::fs::rename(from, to)
    }

    fn exists(&self, path: &Path) -> bool {
        path.exists()
    }

    fn is_file(&self, path: &Path) -> bool {
        path.is_file()
    }

    fn entry_exists(&self, path: &Path) -> bool {
        std::fs::symlink_metadata(path).is_ok()
    }

    fn modified(&self, path: &Path) -> io::Result<SystemTime> {
        std::fs::metadata(path).and_then(|m| m.modified())
    }

    fn list_dir_files(&self, dir: &Path) -> io::Result<Vec<PathBuf>> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(dir)?.flatten() {
            let path = entry.path();
            if path.is_file() {
                out.push(path);
            }
        }
        out.sort();
        Ok(out)
    }

    fn sync_parent_dir(&self, dir: &Path) -> io::Result<()> {
        crate::autosave::sync_parent_dir(dir)
    }
}

/// Process-wide `WasmVfs` instance backing all file operations on `wasm32`.
#[must_use]
pub fn global_wasm_vfs() -> &'static WasmVfs {
    static GLOBAL_VFS: OnceLock<WasmVfs> = OnceLock::new();
    GLOBAL_VFS.get_or_init(WasmVfs::new)
}

/// Registers or clears the global flush hook on [`global_wasm_vfs`] so a `wasm32` host can
/// mirror mutations asynchronously to IndexedDB.
pub fn set_vfs_flush_hook(hook: Option<VfsFlushHook>) {
    global_wasm_vfs().set_flush_hook(hook);
}

/// Platform-dispatched byte read (`std::fs::read` on native, `global_wasm_vfs` on `wasm32`).
pub fn read(path: &Path) -> io::Result<Vec<u8>> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::fs::read(path)
    }
    #[cfg(target_arch = "wasm32")]
    {
        global_wasm_vfs().read_bytes(path)
    }
}

/// Platform-dispatched UTF-8 file read (`std::fs::read_to_string` on native, `global_wasm_vfs` on `wasm32`).
pub fn read_to_string(path: &Path) -> io::Result<String> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::fs::read_to_string(path)
    }
    #[cfg(target_arch = "wasm32")]
    {
        global_wasm_vfs().read_to_string(path)
    }
}

/// Platform-dispatched atomic file write (`NativeFs` on native, `global_wasm_vfs` on `wasm32`).
pub fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        NativeFs.atomic_write_bytes(path, bytes, None)
    }
    #[cfg(target_arch = "wasm32")]
    {
        global_wasm_vfs().write_bytes(path, bytes)
    }
}

/// Platform-dispatched file removal (`std::fs::remove_file` on native, `global_wasm_vfs` on `wasm32`).
pub fn remove_file(path: &Path) -> io::Result<()> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::fs::remove_file(path)
    }
    #[cfg(target_arch = "wasm32")]
    {
        global_wasm_vfs().remove(path)
    }
}

/// Platform-dispatched existence check (`Path::exists` on native, `global_wasm_vfs` on `wasm32`).
#[must_use]
pub fn exists(path: &Path) -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    {
        path.exists()
    }
    #[cfg(target_arch = "wasm32")]
    {
        global_wasm_vfs().exists(path)
    }
}
