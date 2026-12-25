//! Bounded 1-second crash-loss atomic autosave state machine, deterministic path hashing,
//! atomic file persistence (with parent-directory `sync_all`), and content-hash recovery decisions.

use crate::time::SystemTime;
use crate::vfs::ByteStore;
use std::collections::HashSet;
#[cfg(not(target_arch = "wasm32"))]
use std::fs::{self, OpenOptions};
use std::io;
#[cfg(not(target_arch = "wasm32"))]
use std::io::Write;
use std::path::{Path, PathBuf};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::atomic::{AtomicU64, Ordering};

/// Maximum crash-loss window (in milliseconds) guaranteed while autosave is enabled.
pub const CRASH_LOSS_BOUND_MS: u64 = 1_000;

/// Reserved I/O and timer-wakeup headroom (in milliseconds) so flushes finish before
/// `oldest_unautosaved_ms + CRASH_LOSS_BOUND_MS`.
pub const AUTOSAVE_IO_BUDGET_MS: u64 = 200;

/// Delay (in milliseconds) from `oldest_unautosaved_ms` until an autosave flush starts.
///
/// Invariant: `AUTOSAVE_IO_BUDGET_MS <= AUTOSAVE_FLUSH_DELAY_MS` and
/// `AUTOSAVE_FLUSH_DELAY_MS + AUTOSAVE_IO_BUDGET_MS == CRASH_LOSS_BOUND_MS`.
pub const AUTOSAVE_FLUSH_DELAY_MS: u64 = CRASH_LOSS_BOUND_MS - AUTOSAVE_IO_BUDGET_MS;

/// Initial retry backoff (in milliseconds) after a failed autosave flush.
pub const AUTOSAVE_RETRY_BASE_MS: u64 = AUTOSAVE_IO_BUDGET_MS;

/// Maximum exponential retry backoff (in milliseconds) after repeated autosave flush failures.
pub const AUTOSAVE_RETRY_MAX_MS: u64 = 30_000;

const _: () = assert!(AUTOSAVE_IO_BUDGET_MS <= AUTOSAVE_FLUSH_DELAY_MS);
const _: () = assert!(AUTOSAVE_FLUSH_DELAY_MS + AUTOSAVE_IO_BUDGET_MS == CRASH_LOSS_BOUND_MS);
const _: () = assert!(AUTOSAVE_RETRY_BASE_MS > 0 && AUTOSAVE_RETRY_BASE_MS <= AUTOSAVE_RETRY_MAX_MS);

/// Computes the exponential retry backoff delay in milliseconds for `consecutive_failures`.
#[must_use]
pub fn autosave_retry_backoff_ms(consecutive_failures: u32) -> u64 {
    if consecutive_failures == 0 {
        return 0;
    }
    let shift = consecutive_failures.saturating_sub(1).min(30);
    AUTOSAVE_RETRY_BASE_MS
        .saturating_mul(1u64 << shift)
        .min(AUTOSAVE_RETRY_MAX_MS)
}

#[cfg(not(target_arch = "wasm32"))]
static NEXT_ATOMIC_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Visual save state reflected in each workspace tab's status dot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TabSaveState {
    /// Matches the saved target file on disk (no dot).
    #[default]
    Clean,
    /// Modified with edits not yet written to the autosave cache (primary accent dot).
    Dirty,
    /// Modified relative to the target file, with latest edits safely in the autosave cache (gray dot).
    Autosaved,
}

/// Per-document bounded-window autosave durability state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AutosaveState {
    #[default]
    Clean,
    DirtyPending {
        oldest_unautosaved_ms: u64,
        dirty_version: u64,
        retry_after_ms: Option<u64>,
        consecutive_failures: u32,
    },
    Autosaving {
        oldest_unautosaved_ms: u64,
        target_version: u64,
        next_oldest_unautosaved_ms: Option<u64>,
        consecutive_failures: u32,
    },
    Autosaved {
        saved_version: u64,
        saved_at_ms: u64,
    },
}

impl AutosaveState {
    /// Records a committed user edit at `now_ms` producing buffer `doc_version`.
    ///
    /// Preserves `oldest_unautosaved_ms` (and any active retry backoff) when already
    /// `DirtyPending`, and keeps `next_oldest_unautosaved_ms` sticky when edits arrive
    /// mid-flush (`Autosaving`), so continuous typing can never starve the bounded flush
    /// deadline or reset failure backoff into a retry storm.
    #[must_use]
    pub fn on_edit(self, now_ms: u64, doc_version: u64) -> Self {
        match self {
            Self::Clean | Self::Autosaved { .. } => Self::DirtyPending {
                oldest_unautosaved_ms: now_ms,
                dirty_version: doc_version,
                retry_after_ms: None,
                consecutive_failures: 0,
            },
            Self::DirtyPending {
                oldest_unautosaved_ms,
                retry_after_ms,
                consecutive_failures,
                ..
            } => Self::DirtyPending {
                oldest_unautosaved_ms,
                dirty_version: doc_version,
                retry_after_ms,
                consecutive_failures,
            },
            Self::Autosaving {
                oldest_unautosaved_ms,
                target_version,
                next_oldest_unautosaved_ms,
                consecutive_failures,
            } => Self::Autosaving {
                oldest_unautosaved_ms,
                target_version,
                next_oldest_unautosaved_ms: next_oldest_unautosaved_ms.or(Some(now_ms)),
                consecutive_failures,
            },
        }
    }

    /// Returns `true` when `autosave_enabled` is on and `now_ms` has reached
    /// `deadline_ms()` (`max(oldest_unautosaved_ms + AUTOSAVE_FLUSH_DELAY_MS, retry_after_ms)`).
    #[must_use]
    pub fn is_flush_due(self, now_ms: u64, autosave_enabled: bool) -> bool {
        if !autosave_enabled {
            return false;
        }
        self.deadline_ms().is_some_and(|deadline| now_ms >= deadline)
    }

    /// Returns the flush start deadline (`oldest_unautosaved_ms + AUTOSAVE_FLUSH_DELAY_MS`,
    /// bounded below by any active exponential retry backoff after I/O failures).
    #[must_use]
    pub fn deadline_ms(self) -> Option<u64> {
        match self {
            Self::DirtyPending {
                oldest_unautosaved_ms,
                retry_after_ms,
                ..
            } => {
                let base_deadline = oldest_unautosaved_ms.saturating_add(AUTOSAVE_FLUSH_DELAY_MS);
                Some(match retry_after_ms {
                    Some(retry_ms) => base_deadline.max(retry_ms),
                    None => base_deadline,
                })
            }
            Self::Clean | Self::Autosaving { .. } | Self::Autosaved { .. } => None,
        }
    }

    /// Transitions `DirtyPending` to `Autosaving` for `snapshot_version`.
    #[must_use]
    pub fn begin_flush(self, snapshot_version: u64) -> Self {
        match self {
            Self::DirtyPending {
                oldest_unautosaved_ms,
                consecutive_failures,
                ..
            } => Self::Autosaving {
                oldest_unautosaved_ms,
                target_version: snapshot_version,
                next_oldest_unautosaved_ms: None,
                consecutive_failures,
            },
            other => other,
        }
    }

    /// Completes an in-flight autosave write for `flushed_version`.
    #[must_use]
    pub fn complete_flush(
        self,
        flushed_version: u64,
        current_doc_version: u64,
        completed_at_ms: u64,
        ok: bool,
    ) -> Self {
        let Self::Autosaving {
            oldest_unautosaved_ms,
            target_version,
            next_oldest_unautosaved_ms,
            consecutive_failures,
        } = self
        else {
            return self;
        };
        if target_version != flushed_version {
            return self;
        }
        if !ok {
            let failures = consecutive_failures.saturating_add(1);
            let backoff = autosave_retry_backoff_ms(failures);
            return Self::DirtyPending {
                oldest_unautosaved_ms,
                dirty_version: current_doc_version,
                retry_after_ms: Some(completed_at_ms.saturating_add(backoff)),
                consecutive_failures: failures,
            };
        }
        if current_doc_version == flushed_version && next_oldest_unautosaved_ms.is_none() {
            Self::Autosaved {
                saved_version: flushed_version,
                saved_at_ms: completed_at_ms,
            }
        } else {
            Self::DirtyPending {
                oldest_unautosaved_ms: next_oldest_unautosaved_ms.unwrap_or(completed_at_ms),
                dirty_version: current_doc_version,
                retry_after_ms: None,
                consecutive_failures: 0,
            }
        }
    }

    /// Maps the durability state to the 3-state tab dot indicator.
    #[must_use]
    pub fn tab_save_state(self) -> TabSaveState {
        match self {
            Self::Clean => TabSaveState::Clean,
            Self::DirtyPending { .. } | Self::Autosaving { .. } => TabSaveState::Dirty,
            Self::Autosaved { .. } => TabSaveState::Autosaved,
        }
    }

    /// Returns `true` whenever the document differs from its saved target file on disk.
    #[must_use]
    pub fn is_dirty(self) -> bool {
        !matches!(self, Self::Clean)
    }

    /// Returns `true` when the autosave timer must be armed to flush pending edits.
    #[must_use]
    pub fn needs_autosave_timer(self) -> bool {
        matches!(self, Self::DirtyPending { .. })
    }

    /// Quiet bottom status bar label for the active document.
    #[must_use]
    pub fn status_bar_label(self) -> Option<&'static str> {
        match self {
            Self::Autosaving { .. } => Some("Autosaving…"),
            Self::Autosaved { .. } => Some("Autosaved"),
            Self::Clean | Self::DirtyPending { .. } => None,
        }
    }
}

/// Outcome of inspecting an autosave cache file when opening a path-backed target file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutosaveOpenDecision {
    UseTarget,
    RestoreAutosave(PathBuf),
    DiscardStaleAutosave(PathBuf),
}

const SHA256_K: [u32; 64] = [
    0x428a_2f98, 0x7137_4491, 0xb5c0_fbcf, 0xe9b5_dba5, 0x3956_c25b, 0x59f1_11f1, 0x923f_82a4,
    0xab1c_5ed5, 0xd807_aa98, 0x1283_5b01, 0x2431_85be, 0x550c_7dc3, 0x72be_5d74, 0x80de_b1fe,
    0x9bdc_06a7, 0xc19b_f174, 0xe49b_69c1, 0xefbe_4786, 0x0fc1_9dc6, 0x240c_a1cc, 0x2de9_2c6f,
    0x4a74_84aa, 0x5cb0_a9dc, 0x76f9_88da, 0x983e_5152, 0xa831_c66d, 0xb003_27c8, 0xbf59_7fc7,
    0xc6e0_0bf3, 0xd5a7_9147, 0x06ca_6351, 0x1429_2967, 0x27b7_0a85, 0x2e1b_2138, 0x4d2c_6dfc,
    0x5338_0d13, 0x650a_7354, 0x766a_0abb, 0x81c2_c92e, 0x9272_2c85, 0xa2bf_e8a1, 0xa81a_664b,
    0xc24b_8b70, 0xc76c_51a3, 0xd192_e819, 0xd699_0624, 0xf40e_3585, 0x106a_a070, 0x19a4_c116,
    0x1e37_6c08, 0x2748_774c, 0x34b0_bcb5, 0x391c_0cb3, 0x4ed8_aa4a, 0x5b9c_ca4f, 0x682e_6ff3,
    0x748f_82ee, 0x78a5_636f, 0x84c8_7814, 0x8cc7_0208, 0x90be_fffa, 0xa450_6ceb, 0xbef9_a3f7,
    0xc671_78f2,
];

fn sha256_compress(state: &mut [u32; 8], block: &[u8; 64]) {
    let mut w = [0u32; 64];
    for (i, chunk) in block.as_chunks::<4>().0.iter().enumerate() {
        w[i] = u32::from_be_bytes(*chunk);
    }
    for i in 16..64 {
        let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
        let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16]
            .wrapping_add(s0)
            .wrapping_add(w[i - 7])
            .wrapping_add(s1);
    }
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
    for i in 0..64 {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let ch = (e & f) ^ ((!e) & g);
        let temp1 = h
            .wrapping_add(s1)
            .wrapping_add(ch)
            .wrapping_add(SHA256_K[i])
            .wrapping_add(w[i]);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let maj = (a & b) ^ (a & c) ^ (b & c);
        let temp2 = s0.wrapping_add(maj);

        h = g;
        g = f;
        f = e;
        e = d.wrapping_add(temp1);
        d = c;
        c = b;
        b = a;
        a = temp1.wrapping_add(temp2);
    }
    let next = [a, b, c, d, e, f, g, h];
    for (slot, add) in state.iter_mut().zip(next) {
        *slot = slot.wrapping_add(add);
    }
}

/// Computes the 64-character lowercase hexadecimal FIPS 180-4 SHA-256 digest of `data`.
#[must_use]
pub fn sha256_hex(data: &[u8]) -> String {
    let mut state: [u32; 8] = [
        0x6a09_e667, 0xbb67_ae85, 0x3c6e_f372, 0xa54f_f53a, 0x510e_527f, 0x9b05_688c, 0x1f83_d9ab,
        0x5be0_cd19,
    ];
    let (blocks, rem) = data.as_chunks::<64>();
    for block in blocks {
        sha256_compress(&mut state, block);
    }
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut pad = [0u8; 128];
    pad[..rem.len()].copy_from_slice(rem);
    pad[rem.len()] = 0x80;
    let total_pad_len = if rem.len() < 56 { 64 } else { 128 };
    pad[total_pad_len - 8..total_pad_len].copy_from_slice(&bit_len.to_be_bytes());
    for block in pad[..total_pad_len].as_chunks::<64>().0 {
        sha256_compress(&mut state, block);
    }

    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for word in state {
        for byte in word.to_be_bytes() {
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0f) as usize] as char);
        }
    }
    out
}

/// Normalizes `path` (canonicalizing when present, otherwise canonicalizing the deepest existing
/// ancestor plus remaining lexical components) so equivalent paths hash identically.
#[must_use]
pub fn normalize_path_for_autosave_key(path: &Path) -> PathBuf {
    crate::doc_sidecar::normalize_path_for_document_key(path)
}

/// Returns `<sha256_hex(normalized_path)>.md` for a path-backed document.
#[must_use]
pub fn autosave_filename_for_path(path: &Path) -> String {
    crate::doc_sidecar::DocumentKey::for_path(path).autosave_filename()
}

/// Returns the companion metadata sidecar path (`<stem>.meta`) for an autosave `.md` file.
#[must_use]
pub fn autosave_meta_path(autosave_md_path: &Path) -> PathBuf {
    autosave_md_path.with_extension("meta")
}

/// Returns `untitled-<slot_id>.md` for a pathless draft.
#[must_use]
pub fn untitled_autosave_filename(slot_id: &str) -> String {
    crate::doc_sidecar::DocumentKey::untitled(slot_id).autosave_filename()
}

pub(crate) fn is_valid_untitled_slot(slot: &str) -> bool {
    !slot.is_empty()
        && !slot.contains(['.', '/', '\\'])
        && !slot.chars().any(char::is_control)
}

pub(crate) fn parse_untitled_slot_with_suffix<'a>(name: &'a str, suffix: &str) -> Option<&'a str> {
    let slot = name.strip_prefix("untitled-")?.strip_suffix(suffix)?;
    is_valid_untitled_slot(slot).then_some(slot)
}

/// Extracts `<slot_id>` from `untitled-<slot_id>.md`, returning `None` for non-matching names.
#[must_use]
pub fn parse_untitled_slot_from_filename(name: &str) -> Option<&str> {
    parse_untitled_slot_with_suffix(name, ".md")
}

/// Picks the next unused numeric untitled slot ID across `in_use` and `autosave_dir`.
#[must_use]
pub fn next_free_untitled_slot(autosave_dir: &Path, in_use: &HashSet<String>) -> String {
    let mut max_n = 0u64;
    for slot in in_use {
        if let Ok(n) = slot.parse::<u64>() {
            max_n = max_n.max(n);
        }
    }
    for (slot, _) in list_untitled_autosaves(autosave_dir) {
        if let Ok(n) = slot.parse::<u64>() {
            max_n = max_n.max(n);
        }
    }
    (max_n + 1).to_string()
}

pub(crate) fn list_untitled_entries_with_suffix_in<S: ByteStore>(
    store: &S,
    dir: &Path,
    suffix: &str,
) -> Vec<(String, PathBuf)> {
    let Ok(paths) = store.list_dir_files(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for path in paths {
        if let Some(name) = path.file_name().and_then(|n| n.to_str())
            && let Some(slot) = parse_untitled_slot_with_suffix(name, suffix)
        {
            out.push((slot.to_owned(), path));
        }
    }
    out.sort_by(|a, b| {
        let na = a.0.parse::<u64>().ok();
        let nb = b.0.parse::<u64>().ok();
        na.cmp(&nb).then_with(|| a.0.cmp(&b.0))
    });
    out
}

pub(crate) fn list_untitled_entries_with_suffix(dir: &Path, suffix: &str) -> Vec<(String, PathBuf)> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        list_untitled_entries_with_suffix_in(&crate::vfs::NativeFs, dir, suffix)
    }
    #[cfg(target_arch = "wasm32")]
    {
        list_untitled_entries_with_suffix_in(crate::vfs::global_wasm_vfs(), dir, suffix)
    }
}

/// Lists surviving `untitled-<slot>.md` autosaves inside `autosave_dir` in deterministic order.
#[must_use]
pub fn list_untitled_autosaves(autosave_dir: &Path) -> Vec<(String, PathBuf)> {
    list_untitled_entries_with_suffix(autosave_dir, ".md")
}

/// Lists surviving `untitled-<slot>.md` autosaves inside `autosave_dir` using `store`.
#[must_use]
pub fn list_untitled_autosaves_in<S: ByteStore>(
    store: &S,
    autosave_dir: &Path,
) -> Vec<(String, PathBuf)> {
    list_untitled_entries_with_suffix_in(store, autosave_dir, ".md")
}

pub(crate) fn normalized_parent_dir(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn sync_parent_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        let f = fs::File::open(dir)?;
        if let Err(err) = f.sync_all()
            && !matches!(
                err.kind(),
                io::ErrorKind::InvalidInput | io::ErrorKind::Unsupported
            )
        {
            return Err(err);
        }
    }
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn native_atomic_write_bytes(
    target: &Path,
    bytes: &[u8],
    mtime: Option<SystemTime>,
) -> io::Result<()> {
    let parent = normalized_parent_dir(target);
    fs::create_dir_all(parent)?;
    let seq = NEXT_ATOMIC_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".folio-autosave-{}-{seq}.tmp", std::process::id()));

    let write_res = (|| -> io::Result<()> {
        let mut open_opts = OpenOptions::new();
        open_opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            open_opts.mode(0o600);
        }
        let mut file = open_opts.open(&tmp_path)?;
        file.write_all(bytes)?;
        if let Some(stamp) = mtime {
            file.set_modified(stamp)?;
        }
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp_path, target)?;
        sync_parent_dir(parent)?;
        Ok(())
    })();

    if write_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    write_res
}

/// Atomically writes `bytes` to `target` using `store`.
pub fn atomic_write_bytes_in<S: ByteStore>(
    store: &S,
    target: &Path,
    bytes: &[u8],
    mtime: Option<SystemTime>,
) -> io::Result<()> {
    store.atomic_write_bytes(target, bytes, mtime)
}

/// Atomically writes `bytes` to `target` via a same-directory temporary file (with owner-only
/// `0o600` permissions on Unix), optional mtime stamp, `sync_all()`, `fs::rename`, and
/// parent-directory `sync_all()` on native platforms, or via `WasmVfs` on `wasm32`.
pub fn atomic_write_bytes(
    target: &Path,
    bytes: &[u8],
    mtime: Option<SystemTime>,
) -> io::Result<()> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        atomic_write_bytes_in(&crate::vfs::NativeFs, target, bytes, mtime)
    }
    #[cfg(target_arch = "wasm32")]
    {
        atomic_write_bytes_in(crate::vfs::global_wasm_vfs(), target, bytes, mtime)
    }
}

fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Atomically writes an autosave `.md` file and companion `.meta` sidecar using `store`.
pub fn atomic_write_autosave_in<S: ByteStore>(
    store: &S,
    autosave_md_path: &Path,
    markdown_bytes: &[u8],
    base_sha256: Option<&str>,
    mtime: Option<SystemTime>,
) -> io::Result<()> {
    store.atomic_write_bytes(autosave_md_path, markdown_bytes, mtime)?;
    let meta_path = autosave_meta_path(autosave_md_path);
    if let Some(hash) = base_sha256
        .map(str::trim)
        .filter(|h| is_valid_sha256_hex(h))
    {
        let autosave_hash = sha256_hex(markdown_bytes);
        let meta_body = format!(
            "base_sha256={}\nautosave_sha256={autosave_hash}\n",
            hash.to_ascii_lowercase()
        );
        store.atomic_write_bytes(&meta_path, meta_body.as_bytes(), mtime)?;
    } else if store.exists(&meta_path) {
        let _ = store.remove_file(&meta_path);
        let _ = store.sync_parent_dir(normalized_parent_dir(&meta_path));
    }
    Ok(())
}

/// Atomically writes a path-backed or untitled autosave file and, when a valid 64-hex
/// `base_sha256` is supplied, writes its companion `.meta` sidecar *after* `.md` with both
/// `base_sha256` and `autosave_sha256` so a mid-flush crash can never pair a new base hash
/// with a stale `.md` draft.
pub fn atomic_write_autosave(
    autosave_md_path: &Path,
    markdown_bytes: &[u8],
    base_sha256: Option<&str>,
    mtime: Option<SystemTime>,
) -> io::Result<()> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        atomic_write_autosave_in(
            &crate::vfs::NativeFs,
            autosave_md_path,
            markdown_bytes,
            base_sha256,
            mtime,
        )
    }
    #[cfg(target_arch = "wasm32")]
    {
        atomic_write_autosave_in(
            crate::vfs::global_wasm_vfs(),
            autosave_md_path,
            markdown_bytes,
            base_sha256,
            mtime,
        )
    }
}

struct AutosaveMeta {
    base_sha256: String,
    autosave_sha256: Option<String>,
}

fn read_autosave_meta<S: ByteStore>(store: &S, meta_path: &Path) -> Option<AutosaveMeta> {
    let text = store.read_to_string(meta_path).ok()?;
    let mut base_sha256 = None;
    let mut autosave_sha256 = None;
    for line in text.lines() {
        if let Some(val) = line.strip_prefix("base_sha256=") {
            let trimmed = val.trim();
            if is_valid_sha256_hex(trimmed) {
                base_sha256 = Some(trimmed.to_ascii_lowercase());
            } else {
                return None;
            }
        } else if let Some(val) = line.strip_prefix("autosave_sha256=") {
            let trimmed = val.trim();
            if is_valid_sha256_hex(trimmed) {
                autosave_sha256 = Some(trimmed.to_ascii_lowercase());
            } else {
                return None;
            }
        }
    }
    Some(AutosaveMeta {
        base_sha256: base_sha256?,
        autosave_sha256,
    })
}

/// Decides whether to restore or discard `autosave_path` when opening `target_path` using `store`.
#[must_use]
pub fn decide_autosave_on_open_in<S: ByteStore>(
    store: &S,
    target_path: &Path,
    autosave_path: &Path,
) -> AutosaveOpenDecision {
    if !store.is_file(autosave_path) {
        return AutosaveOpenDecision::UseTarget;
    }
    let meta_path = autosave_meta_path(autosave_path);
    if let Some(meta) = read_autosave_meta(store, &meta_path) {
        if let Some(expected_auto_hash) = meta.autosave_sha256 {
            let Ok(auto_bytes) = store.read(autosave_path) else {
                return AutosaveOpenDecision::UseTarget;
            };
            if sha256_hex(&auto_bytes) != expected_auto_hash {
                return AutosaveOpenDecision::DiscardStaleAutosave(autosave_path.to_path_buf());
            }
        }
        return match store.read(target_path) {
            Ok(target_bytes) => {
                if sha256_hex(&target_bytes) == meta.base_sha256 {
                    AutosaveOpenDecision::RestoreAutosave(autosave_path.to_path_buf())
                } else {
                    AutosaveOpenDecision::DiscardStaleAutosave(autosave_path.to_path_buf())
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                AutosaveOpenDecision::RestoreAutosave(autosave_path.to_path_buf())
            }
            Err(_) => AutosaveOpenDecision::UseTarget,
        };
    }

    let auto_mtime = store.modified(autosave_path);
    let target_mtime = store.modified(target_path);
    match (auto_mtime, target_mtime) {
        (Ok(auto_t), Ok(file_t)) if auto_t > file_t => {
            AutosaveOpenDecision::RestoreAutosave(autosave_path.to_path_buf())
        }
        (Ok(_), Ok(_)) => AutosaveOpenDecision::DiscardStaleAutosave(autosave_path.to_path_buf()),
        (Ok(_), Err(err)) if err.kind() == io::ErrorKind::NotFound => {
            AutosaveOpenDecision::RestoreAutosave(autosave_path.to_path_buf())
        }
        _ => AutosaveOpenDecision::UseTarget,
    }
}

/// Decides whether to restore or discard `autosave_path` when opening `target_path`.
///
/// Prefers the companion `.meta` base-file and autosave-file SHA-256 comparison (immune to
/// 1-second filesystem mtime granularity, backward NTP clock skew, and torn two-file crash
/// windows), falling back to `autosave_mtime > file_mtime` when `.meta` is absent or malformed.
#[must_use]
pub fn decide_autosave_on_open(
    target_path: &Path,
    autosave_path: &Path,
) -> AutosaveOpenDecision {
    #[cfg(not(target_arch = "wasm32"))]
    {
        decide_autosave_on_open_in(&crate::vfs::NativeFs, target_path, autosave_path)
    }
    #[cfg(target_arch = "wasm32")]
    {
        decide_autosave_on_open_in(crate::vfs::global_wasm_vfs(), target_path, autosave_path)
    }
}

/// Best-effort deletion of an autosave `.md` file and companion `.meta` sidecar using `store`.
pub fn delete_autosave_if_exists_in<S: ByteStore>(store: &S, path: &Path) {
    let _ = store.remove_file(path);
    let meta = autosave_meta_path(path);
    let _ = store.remove_file(&meta);
    let _ = store.sync_parent_dir(normalized_parent_dir(path));
}

/// Best-effort deletion of an autosave `.md` file and its companion `.meta` sidecar if present.
pub fn delete_autosave_if_exists(path: &Path) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        delete_autosave_if_exists_in(&crate::vfs::NativeFs, path);
    }
    #[cfg(target_arch = "wasm32")]
    {
        delete_autosave_if_exists_in(crate::vfs::global_wasm_vfs(), path);
    }
}
