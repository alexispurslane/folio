//! Unified document identity (`DocumentKey`) and durable per-document metadata sidecar
//! (`DocumentSidecar`), sharing canonical path hashing, untitled-slot tracking, and atomic
//! persistence with `crate::autosave`.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::io;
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
    pub fn for_path(_path: &Path) -> Self {
        todo!("DocumentKey::for_path")
    }

    /// Builds an untitled-slot `DocumentKey`.
    #[must_use]
    pub fn untitled(_slot: impl Into<String>) -> Self {
        todo!("DocumentKey::untitled")
    }

    /// Returns the deterministic filename stem shared by autosave (`.md`) and sidecar (`.json`).
    #[must_use]
    pub fn stem(&self) -> String {
        todo!("DocumentKey::stem")
    }

    /// Returns the autosave Markdown filename (`<stem>.md`).
    #[must_use]
    pub fn autosave_filename(&self) -> String {
        todo!("DocumentKey::autosave_filename")
    }

    /// Returns the durable sidecar JSON filename (`<stem>.json`).
    #[must_use]
    pub fn sidecar_filename(&self) -> String {
        todo!("DocumentKey::sidecar_filename")
    }
}

/// Normalizes a filesystem path into its canonical document key form so symlinks and
/// lexical `.`/`..` variants hash identically across autosaves and durable sidecars.
#[must_use]
pub fn normalize_path_for_document_key(_path: &Path) -> PathBuf {
    todo!("normalize_path_for_document_key")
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
}

impl Default for DocumentSidecar {
    fn default() -> Self {
        Self {
            version: DOCUMENT_SIDECAR_SCHEMA_VERSION,
            published_posts: BTreeMap::new(),
        }
    }
}

impl DocumentSidecar {
    /// Returns `true` when no durable metadata entries are attached to this document.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.published_posts.is_empty()
    }
}

/// Returns the on-disk path of the durable sidecar JSON file for `key` inside `sidecar_dir`.
#[must_use]
pub fn sidecar_path(_sidecar_dir: &Path, _key: &DocumentKey) -> PathBuf {
    todo!("sidecar_path")
}

/// Loads `DocumentSidecar` for `key`, returning an empty default if absent or unreadable.
#[must_use]
pub fn load_document_sidecar(_sidecar_dir: &Path, _key: &DocumentKey) -> DocumentSidecar {
    todo!("load_document_sidecar")
}

/// Atomically persists `sidecar` for `key`, deleting the file when `sidecar.is_empty()`.
pub fn save_document_sidecar(
    _sidecar_dir: &Path,
    _key: &DocumentKey,
    _sidecar: &DocumentSidecar,
) -> io::Result<()> {
    todo!("save_document_sidecar")
}

/// Best-effort deletion of the durable sidecar file for `key`.
pub fn delete_document_sidecar_if_exists(_sidecar_dir: &Path, _key: &DocumentKey) {
    todo!("delete_document_sidecar_if_exists")
}

/// Atomically migrates a sidecar from `from` to `to` (such as on `Save As` or tab detach).
pub fn migrate_document_sidecar(
    _sidecar_dir: &Path,
    _from: &DocumentKey,
    _to: &DocumentKey,
) -> io::Result<()> {
    todo!("migrate_document_sidecar")
}

/// Lists untitled slot IDs (`untitled-<slot>.json`) present in `sidecar_dir`.
#[must_use]
pub fn list_untitled_sidecar_slots(_sidecar_dir: &Path) -> Vec<String> {
    todo!("list_untitled_sidecar_slots")
}

/// Picks the next unused numeric untitled slot ID across live open docs, `autosave_dir`,
/// and `sidecar_dir`.
#[must_use]
pub fn next_free_untitled_slot_across(
    _autosave_dir: &Path,
    _sidecar_dir: &Path,
    _in_use: &HashSet<String>,
) -> String {
    todo!("next_free_untitled_slot_across")
}
