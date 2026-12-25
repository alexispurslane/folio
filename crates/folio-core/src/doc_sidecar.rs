//! Unified document identity (`DocumentKey`) and durable per-document metadata sidecar
//! (`DocumentSidecar`), sharing canonical path hashing, untitled-slot tracking, and atomic
//! persistence with `crate::autosave`.

use crate::vfs::ByteStore;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
#[cfg(not(target_arch = "wasm32"))]
use std::ffi::OsString;
#[cfg(not(target_arch = "wasm32"))]
use std::fs;
use std::io;
#[cfg(not(target_arch = "wasm32"))]
use std::path::Component;
use std::path::{Path, PathBuf};

/// Current JSON schema version for durable per-document sidecar files.
pub const DOCUMENT_SIDECAR_SCHEMA_VERSION: u32 = 1;

fn default_sidecar_version() -> u32 {
    DOCUMENT_SIDECAR_SCHEMA_VERSION
}

/// Canonical identity for a document across ephemeral autosaves and durable sidecars.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DocumentKey {
    /// Path-backed document keyed by its normalized filesystem path.
    Path(PathBuf),
    /// Pathless draft keyed by its unique numeric untitled slot ID.
    Untitled(String),
}

impl DocumentKey {
    /// Builds a normalized path-backed `DocumentKey`.
    #[must_use]
    pub fn for_path(path: &Path) -> Self {
        Self::Path(normalize_path_for_document_key(path))
    }

    /// Builds an untitled-slot `DocumentKey`, deterministically sanitizing invalid slot names
    /// so generated filenames can never escape their storage directory.
    #[must_use]
    pub fn untitled(slot: impl Into<String>) -> Self {
        let slot = slot.into();
        if crate::autosave::is_valid_untitled_slot(&slot) {
            Self::Untitled(slot)
        } else {
            Self::Untitled(format!(
                "sanitized-{}",
                crate::autosave::sha256_hex(slot.as_bytes())
            ))
        }
    }

    /// Validates `slot` and builds an untitled-slot `DocumentKey`, returning `None` if invalid.
    #[must_use]
    pub fn try_untitled(slot: impl Into<String>) -> Option<Self> {
        let slot = slot.into();
        crate::autosave::is_valid_untitled_slot(&slot).then_some(Self::Untitled(slot))
    }

    /// Returns the deterministic filename stem shared by autosave (`.md`) and sidecar (`.json`).
    #[must_use]
    pub fn stem(&self) -> String {
        match self {
            Self::Path(path) => {
                let normalized = normalize_path_for_document_key(path);
                crate::autosave::sha256_hex(normalized.as_os_str().as_encoded_bytes())
            }
            Self::Untitled(slot) => {
                if crate::autosave::is_valid_untitled_slot(slot) {
                    format!("untitled-{slot}")
                } else {
                    format!(
                        "untitled-sanitized-{}",
                        crate::autosave::sha256_hex(slot.as_bytes())
                    )
                }
            }
        }
    }

    /// Returns the autosave Markdown filename (`<stem>.md`).
    #[must_use]
    pub fn autosave_filename(&self) -> String {
        format!("{}.md", self.stem())
    }

    /// Returns the durable sidecar JSON filename (`<stem>.json`).
    #[must_use]
    pub fn sidecar_filename(&self) -> String {
        format!("{}.json", self.stem())
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn resolve_components_into(
    path: &Path,
    acc: &mut PathBuf,
    tail: &mut Vec<OsString>,
    symlink_depth: &mut usize,
) {
    const MAX_SYMLINK_DEPTH: usize = 40;
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::Prefix(_) | Component::RootDir => {
                acc.push(comp.as_os_str());
                tail.clear();
            }
            Component::ParentDir => {
                if tail.pop().is_some() {
                    continue;
                }
                let candidate = acc.join("..");
                if let Ok(canon) = fs::canonicalize(&candidate) {
                    *acc = canon;
                } else if !acc.pop() && !acc.is_absolute() {
                    acc.push("..");
                }
            }
            Component::Normal(seg) => {
                if !tail.is_empty() {
                    tail.push(seg.to_os_string());
                    continue;
                }
                let candidate = if acc.as_os_str().is_empty() {
                    PathBuf::from(seg)
                } else {
                    acc.join(seg)
                };
                if let Ok(canon) = fs::canonicalize(&candidate) {
                    *acc = canon;
                } else if *symlink_depth < MAX_SYMLINK_DEPTH
                    && fs::symlink_metadata(&candidate)
                        .is_ok_and(|meta| meta.file_type().is_symlink())
                    && let Ok(link_target) = fs::read_link(&candidate)
                {
                    *symlink_depth += 1;
                    if link_target.is_absolute() {
                        acc.clear();
                    }
                    resolve_components_into(&link_target, acc, tail, symlink_depth);
                } else {
                    tail.push(seg.to_os_string());
                }
            }
        }
    }
}

/// Normalizes a filesystem path into its canonical document key form so symlinks and
/// lexical `.`/`..` variants hash identically across autosaves and durable sidecars.
///
/// Resolves existing prefixes and symlinks component-by-component *before* collapsing `..`
/// on non-existent tails, so paths like `/tmp/link/../new.md` stay identical before and
/// after file creation.
#[must_use]
pub fn normalize_path_for_document_key(path: &Path) -> PathBuf {
    if path.as_os_str().is_empty() {
        return PathBuf::new();
    }
    #[cfg(target_arch = "wasm32")]
    {
        crate::document::normalize_lexical_path(path)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Ok(canon) = fs::canonicalize(path) {
            return canon;
        }
        let mut acc = if path.is_relative() {
            fs::canonicalize(".").unwrap_or_default()
        } else {
            PathBuf::new()
        };
        let mut tail = Vec::new();
        let mut symlink_depth = 0usize;
        resolve_components_into(path, &mut acc, &mut tail, &mut symlink_depth);
        for seg in tail {
            acc.push(seg);
        }
        acc
    }
}

/// Persisted link between one local Folio document and its published ATProto record inside a
/// specific `site.standard.publication`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishedPostLink {
    pub publication_uri: String,
    pub document_uri: String,
    pub rkey: String,
    pub path: String,
    pub format: String,
    pub published_at: String,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub greengale_uri: Option<String>,
}

/// Persisted link between one local Folio document and its Substack draft or published post
/// inside a specific Substack publication.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubstackDraftLink {
    pub publication_url: String,
    pub draft_id: String,
    pub draft_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_url: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// Durable per-document metadata stored separately from the user's `.md` file and separate
/// from ephemeral autosave crash backups (survives `Ctrl+S` and cache clears).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DocumentSidecar {
    #[serde(default = "default_sidecar_version")]
    pub version: u32,
    /// Map from `publication_uri` -> published record metadata on the user's PDS.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub published_posts: BTreeMap<String, PublishedPostLink>,
    /// Map from normalized Substack publication origin URL -> Substack draft/post link.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub substack_drafts: BTreeMap<String, SubstackDraftLink>,
}

impl Default for DocumentSidecar {
    fn default() -> Self {
        Self {
            version: DOCUMENT_SIDECAR_SCHEMA_VERSION,
            published_posts: BTreeMap::new(),
            substack_drafts: BTreeMap::new(),
        }
    }
}

impl DocumentSidecar {
    /// Returns `true` when no durable metadata entries are attached to this document.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.published_posts.is_empty() && self.substack_drafts.is_empty()
    }
}

/// Returns the on-disk path of the durable sidecar JSON file for `key` inside `sidecar_dir`.
#[must_use]
pub fn sidecar_path(sidecar_dir: &Path, key: &DocumentKey) -> PathBuf {
    sidecar_dir.join(key.sidecar_filename())
}

/// Error returned when reading or parsing an existing durable sidecar file fails.
#[derive(Debug)]
pub enum SidecarLoadError {
    /// Underlying filesystem read failure (other than `io::ErrorKind::NotFound`).
    Io(io::Error),
    /// The sidecar file exists and was read, but its JSON payload failed to parse.
    CorruptJson(serde_json::Error),
}

impl std::fmt::Display for SidecarLoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(err) => write!(f, "failed to read document sidecar: {err}"),
            Self::CorruptJson(err) => write!(f, "corrupt document sidecar JSON: {err}"),
        }
    }
}

impl std::error::Error for SidecarLoadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            Self::CorruptJson(err) => Some(err),
        }
    }
}

fn sidecar_load_error_to_io(err: SidecarLoadError) -> io::Error {
    match err {
        SidecarLoadError::Io(io_err) => io_err,
        SidecarLoadError::CorruptJson(json_err) => {
            io::Error::new(io::ErrorKind::InvalidData, json_err)
        }
    }
}

fn quarantine_corrupt_sidecar_in<S: ByteStore>(store: &S, path: &Path) {
    let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
        return;
    };
    let parent = crate::autosave::normalized_parent_dir(path);
    let mut candidate = parent.join(format!("{file_name}.corrupt"));
    let mut suffix = 1u64;
    while store.entry_exists(&candidate) {
        candidate = parent.join(format!("{file_name}.corrupt.{suffix}"));
        suffix = suffix.saturating_add(1);
    }
    if store.rename(path, &candidate).is_ok() {
        let _ = store.sync_parent_dir(parent);
    }
}

/// Loads `DocumentSidecar` for `key` from `store`, returning `Ok(None)` when absent and preserving errors.
pub fn try_load_document_sidecar_in<S: ByteStore>(
    store: &S,
    sidecar_dir: &Path,
    key: &DocumentKey,
) -> Result<Option<DocumentSidecar>, SidecarLoadError> {
    let path = sidecar_path(sidecar_dir, key);
    let bytes = match store.read(&path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(SidecarLoadError::Io(err)),
    };
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(SidecarLoadError::CorruptJson)
}

/// Loads `DocumentSidecar` for `key`, returning `Ok(None)` when absent and preserving errors.
pub fn try_load_document_sidecar(
    sidecar_dir: &Path,
    key: &DocumentKey,
) -> Result<Option<DocumentSidecar>, SidecarLoadError> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        try_load_document_sidecar_in(&crate::vfs::NativeFs, sidecar_dir, key)
    }
    #[cfg(target_arch = "wasm32")]
    {
        try_load_document_sidecar_in(crate::vfs::global_wasm_vfs(), sidecar_dir, key)
    }
}

/// Loads `DocumentSidecar` for `key` from `store`, quarantining corrupt JSON to
/// `<stem>.json.corrupt` before returning an empty default, and leaving unreadable files untouched.
#[must_use]
pub fn load_document_sidecar_in<S: ByteStore>(
    store: &S,
    sidecar_dir: &Path,
    key: &DocumentKey,
) -> DocumentSidecar {
    match try_load_document_sidecar_in(store, sidecar_dir, key) {
        Ok(Some(sidecar)) => sidecar,
        Ok(None) | Err(SidecarLoadError::Io(_)) => DocumentSidecar::default(),
        Err(SidecarLoadError::CorruptJson(_)) => {
            quarantine_corrupt_sidecar_in(store, &sidecar_path(sidecar_dir, key));
            DocumentSidecar::default()
        }
    }
}

/// Loads `DocumentSidecar` for `key`, quarantining corrupt JSON to `<stem>.json.corrupt`
/// before returning an empty default, and leaving unreadable files untouched.
#[must_use]
pub fn load_document_sidecar(sidecar_dir: &Path, key: &DocumentKey) -> DocumentSidecar {
    #[cfg(not(target_arch = "wasm32"))]
    {
        load_document_sidecar_in(&crate::vfs::NativeFs, sidecar_dir, key)
    }
    #[cfg(target_arch = "wasm32")]
    {
        load_document_sidecar_in(crate::vfs::global_wasm_vfs(), sidecar_dir, key)
    }
}

/// Atomically persists `sidecar` for `key` in `store`, deleting the file when `sidecar.is_empty()`.
///
/// Refuses to overwrite or delete an existing sidecar file that is unreadable or contains
/// corrupt JSON.
pub fn save_document_sidecar_in<S: ByteStore>(
    store: &S,
    sidecar_dir: &Path,
    key: &DocumentKey,
    sidecar: &DocumentSidecar,
) -> io::Result<()> {
    let _existing =
        try_load_document_sidecar_in(store, sidecar_dir, key).map_err(sidecar_load_error_to_io)?;
    if sidecar.is_empty() {
        delete_document_sidecar_if_exists_in(store, sidecar_dir, key);
        return Ok(());
    }
    let path = sidecar_path(sidecar_dir, key);
    let bytes = serde_json::to_vec_pretty(sidecar).map_err(io::Error::other)?;
    store.atomic_write_bytes(&path, &bytes, None)
}

/// Atomically persists `sidecar` for `key`, deleting the file when `sidecar.is_empty()`.
///
/// Refuses to overwrite or delete an existing sidecar file that is unreadable or contains
/// corrupt JSON.
pub fn save_document_sidecar(
    sidecar_dir: &Path,
    key: &DocumentKey,
    sidecar: &DocumentSidecar,
) -> io::Result<()> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        save_document_sidecar_in(&crate::vfs::NativeFs, sidecar_dir, key, sidecar)
    }
    #[cfg(target_arch = "wasm32")]
    {
        save_document_sidecar_in(crate::vfs::global_wasm_vfs(), sidecar_dir, key, sidecar)
    }
}

/// Best-effort deletion of the durable sidecar file for `key` in `store`.
pub fn delete_document_sidecar_if_exists_in<S: ByteStore>(
    store: &S,
    sidecar_dir: &Path,
    key: &DocumentKey,
) {
    let path = sidecar_path(sidecar_dir, key);
    let _ = store.remove_file(&path);
    let _ = store.sync_parent_dir(crate::autosave::normalized_parent_dir(&path));
}

/// Best-effort deletion of the durable sidecar file for `key`.
pub fn delete_document_sidecar_if_exists(sidecar_dir: &Path, key: &DocumentKey) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        delete_document_sidecar_if_exists_in(&crate::vfs::NativeFs, sidecar_dir, key);
    }
    #[cfg(target_arch = "wasm32")]
    {
        delete_document_sidecar_if_exists_in(crate::vfs::global_wasm_vfs(), sidecar_dir, key);
    }
}

/// Atomically migrates a sidecar from `from` to `to` in `store`.
pub fn migrate_document_sidecar_in<S: ByteStore>(
    store: &S,
    sidecar_dir: &Path,
    from: &DocumentKey,
    to: &DocumentKey,
) -> io::Result<()> {
    if from == to || from.stem() == to.stem() {
        return Ok(());
    }
    let loaded =
        try_load_document_sidecar_in(store, sidecar_dir, from).map_err(sidecar_load_error_to_io)?;
    let dest_sidecar = loaded.as_ref().cloned().unwrap_or_default();
    save_document_sidecar_in(store, sidecar_dir, to, &dest_sidecar)?;
    if loaded.is_some() {
        delete_document_sidecar_if_exists_in(store, sidecar_dir, from);
    }
    Ok(())
}

/// Atomically migrates a sidecar from `from` to `to` (such as on `Save As` or tab detach).
///
/// Preserves corrupt or unreadable source/destination sidecars by returning an error instead
/// of silently deleting them, and clears `to` when `from` is genuinely absent or empty.
pub fn migrate_document_sidecar(
    sidecar_dir: &Path,
    from: &DocumentKey,
    to: &DocumentKey,
) -> io::Result<()> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        migrate_document_sidecar_in(&crate::vfs::NativeFs, sidecar_dir, from, to)
    }
    #[cfg(target_arch = "wasm32")]
    {
        migrate_document_sidecar_in(crate::vfs::global_wasm_vfs(), sidecar_dir, from, to)
    }
}

/// Lists untitled slot IDs (`untitled-<slot>.json`) present in `sidecar_dir` inside `store`.
#[must_use]
pub fn list_untitled_sidecar_slots_in<S: ByteStore>(store: &S, sidecar_dir: &Path) -> Vec<String> {
    crate::autosave::list_untitled_entries_with_suffix_in(store, sidecar_dir, ".json")
        .into_iter()
        .map(|(slot, _)| slot)
        .collect()
}

/// Lists untitled slot IDs (`untitled-<slot>.json`) present in `sidecar_dir`.
#[must_use]
pub fn list_untitled_sidecar_slots(sidecar_dir: &Path) -> Vec<String> {
    crate::autosave::list_untitled_entries_with_suffix(sidecar_dir, ".json")
        .into_iter()
        .map(|(slot, _)| slot)
        .collect()
}

/// Picks the next unused numeric untitled slot ID across live open docs, `autosave_dir`,
/// and `sidecar_dir`.
#[must_use]
pub fn next_free_untitled_slot_across(
    autosave_dir: &Path,
    sidecar_dir: &Path,
    in_use: &HashSet<String>,
) -> String {
    let mut combined = in_use.clone();
    combined.extend(list_untitled_sidecar_slots(sidecar_dir));
    crate::autosave::next_free_untitled_slot(autosave_dir, &combined)
}
