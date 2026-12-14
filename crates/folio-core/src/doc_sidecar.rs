//! Unified document identity (`DocumentKey`) and durable per-document metadata sidecar
//! (`DocumentSidecar`), sharing canonical path hashing, untitled-slot tracking, and atomic
//! persistence with `crate::autosave`.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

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

    /// Builds an untitled-slot `DocumentKey`.
    #[must_use]
    pub fn untitled(slot: impl Into<String>) -> Self {
        Self::Untitled(slot.into())
    }

    /// Returns the deterministic filename stem shared by autosave (`.md`) and sidecar (`.json`).
    #[must_use]
    pub fn stem(&self) -> String {
        match self {
            Self::Path(path) => {
                let normalized = normalize_path_for_document_key(path);
                crate::autosave::sha256_hex(normalized.as_os_str().as_encoded_bytes())
            }
            Self::Untitled(slot) => format!("untitled-{slot}"),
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

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => {
                    let _ = out.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => {}
                _ => out.push(comp.as_os_str()),
            },
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Normalizes a filesystem path into its canonical document key form so symlinks and
/// lexical `.`/`..` variants hash identically across autosaves and durable sidecars.
#[must_use]
pub fn normalize_path_for_document_key(path: &Path) -> PathBuf {
    if let Ok(canon) = fs::canonicalize(path) {
        return canon;
    }
    let lexical = normalize_lexical(path);
    let mut tail = Vec::new();
    let mut cur = lexical.as_path();
    while let Some(parent) = cur.parent() {
        if let Some(name) = cur.file_name() {
            tail.push(name.to_os_string());
        }
        let probe = if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        };
        if let Ok(canon_parent) = fs::canonicalize(probe) {
            let mut full = canon_parent;
            for seg in tail.into_iter().rev() {
                full.push(seg);
            }
            return full;
        }
        if parent.as_os_str().is_empty() {
            break;
        }
        cur = parent;
    }
    lexical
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

/// Loads `DocumentSidecar` for `key`, returning an empty default if absent or unreadable.
#[must_use]
pub fn load_document_sidecar(sidecar_dir: &Path, key: &DocumentKey) -> DocumentSidecar {
    let path = sidecar_path(sidecar_dir, key);
    let Ok(bytes) = fs::read(&path) else {
        return DocumentSidecar::default();
    };
    serde_json::from_slice(&bytes).unwrap_or_default()
}

/// Atomically persists `sidecar` for `key`, deleting the file when `sidecar.is_empty()`.
pub fn save_document_sidecar(
    sidecar_dir: &Path,
    key: &DocumentKey,
    sidecar: &DocumentSidecar,
) -> io::Result<()> {
    if sidecar.is_empty() {
        delete_document_sidecar_if_exists(sidecar_dir, key);
        return Ok(());
    }
    let path = sidecar_path(sidecar_dir, key);
    let bytes = serde_json::to_vec_pretty(sidecar).map_err(io::Error::other)?;
    crate::autosave::atomic_write_bytes(&path, &bytes, None)
}

/// Best-effort deletion of the durable sidecar file for `key`.
pub fn delete_document_sidecar_if_exists(sidecar_dir: &Path, key: &DocumentKey) {
    let path = sidecar_path(sidecar_dir, key);
    let _ = fs::remove_file(&path);
    if let Some(parent) = path.parent() {
        let _ = crate::autosave::sync_parent_dir(parent);
    }
}

/// Atomically migrates a sidecar from `from` to `to` (such as on `Save As` or tab detach).
pub fn migrate_document_sidecar(
    sidecar_dir: &Path,
    from: &DocumentKey,
    to: &DocumentKey,
) -> io::Result<()> {
    if from == to || from.stem() == to.stem() {
        return Ok(());
    }
    let sidecar = load_document_sidecar(sidecar_dir, from);
    if !sidecar.is_empty() {
        save_document_sidecar(sidecar_dir, to, &sidecar)?;
    }
    delete_document_sidecar_if_exists(sidecar_dir, from);
    Ok(())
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
