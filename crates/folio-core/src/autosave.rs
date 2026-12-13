//! Bounded 1-second crash-loss atomic autosave state machine, deterministic path hashing,
//! atomic file persistence (with parent-directory `sync_all`), and content-hash recovery decisions.

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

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

/// Polling cadence (in milliseconds) for the active autosave timer while any document has
/// un-autosaved edits (unarmed when clean, autosaved, or disabled for 0% idle CPU).
pub const AUTOSAVE_TICK_POLL_MS: u64 = 100;

const _: () = assert!(AUTOSAVE_IO_BUDGET_MS <= AUTOSAVE_FLUSH_DELAY_MS);
const _: () = assert!(AUTOSAVE_FLUSH_DELAY_MS + AUTOSAVE_IO_BUDGET_MS == CRASH_LOSS_BOUND_MS);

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
    },
    Autosaving {
        oldest_unautosaved_ms: u64,
        target_version: u64,
        next_oldest_unautosaved_ms: Option<u64>,
    },
    Autosaved {
        saved_version: u64,
        saved_at_ms: u64,
    },
}

impl AutosaveState {
    /// Records a committed user edit at `now_ms` producing buffer `doc_version`.
    ///
    /// Preserves `oldest_unautosaved_ms` when already `DirtyPending`, and keeps
    /// `next_oldest_unautosaved_ms` sticky when edits arrive mid-flush (`Autosaving`),
    /// so continuous typing can never starve the bounded flush deadline.
    #[must_use]
    pub fn on_edit(self, now_ms: u64, doc_version: u64) -> Self {
        match self {
            Self::Clean | Self::Autosaved { .. } => Self::DirtyPending {
                oldest_unautosaved_ms: now_ms,
                dirty_version: doc_version,
            },
            Self::DirtyPending {
                oldest_unautosaved_ms,
                ..
            } => Self::DirtyPending {
                oldest_unautosaved_ms,
                dirty_version: doc_version,
            },
            Self::Autosaving {
                oldest_unautosaved_ms,
                target_version,
                next_oldest_unautosaved_ms,
            } => Self::Autosaving {
                oldest_unautosaved_ms,
                target_version,
                next_oldest_unautosaved_ms: next_oldest_unautosaved_ms.or(Some(now_ms)),
            },
        }
    }

    /// Returns `true` when `autosave_enabled` is on and `now_ms` has reached
    /// `oldest_unautosaved_ms + AUTOSAVE_FLUSH_DELAY_MS`.
    #[must_use]
    pub fn is_flush_due(self, now_ms: u64, autosave_enabled: bool) -> bool {
        if !autosave_enabled {
            return false;
        }
        self.deadline_ms().is_some_and(|deadline| now_ms >= deadline)
    }

    /// Returns the flush start deadline (`oldest_unautosaved_ms + AUTOSAVE_FLUSH_DELAY_MS`).
    #[must_use]
    pub fn deadline_ms(self) -> Option<u64> {
        match self {
            Self::DirtyPending {
                oldest_unautosaved_ms,
                ..
            } => Some(oldest_unautosaved_ms.saturating_add(AUTOSAVE_FLUSH_DELAY_MS)),
            Self::Clean | Self::Autosaving { .. } | Self::Autosaved { .. } => None,
        }
    }

    /// Transitions `DirtyPending` to `Autosaving` for `snapshot_version`.
    #[must_use]
    pub fn begin_flush(self, snapshot_version: u64) -> Self {
        match self {
            Self::DirtyPending {
                oldest_unautosaved_ms,
                ..
            } => Self::Autosaving {
                oldest_unautosaved_ms,
                target_version: snapshot_version,
                next_oldest_unautosaved_ms: None,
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
        } = self
        else {
            return self;
        };
        if target_version != flushed_version {
            return self;
        }
        if !ok {
            return Self::DirtyPending {
                oldest_unautosaved_ms,
                dirty_version: current_doc_version,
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

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(comp.as_os_str());
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Normalizes `path` (canonicalizing when present, otherwise canonicalizing the deepest existing
/// ancestor plus remaining lexical components) so equivalent paths hash identically.
#[must_use]
pub fn normalize_path_for_autosave_key(path: &Path) -> PathBuf {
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
        if let Ok(canon_parent) = fs::canonicalize(parent) {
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

/// Returns `<sha256_hex(normalized_path)>.md` for a path-backed document.
#[must_use]
pub fn autosave_filename_for_path(path: &Path) -> String {
    let normalized = normalize_path_for_autosave_key(path);
    format!("{}.md", sha256_hex(normalized.as_os_str().as_encoded_bytes()))
}

/// Returns the companion metadata sidecar path (`<stem>.meta`) for an autosave `.md` file.
#[must_use]
pub fn autosave_meta_path(autosave_md_path: &Path) -> PathBuf {
    autosave_md_path.with_extension("meta")
}

/// Returns `untitled-<slot_id>.md` for a pathless draft.
#[must_use]
pub fn untitled_autosave_filename(slot_id: &str) -> String {
    format!("untitled-{slot_id}.md")
}

/// Extracts `<slot_id>` from `untitled-<slot_id>.md`, returning `None` for non-matching names.
#[must_use]
pub fn parse_untitled_slot_from_filename(name: &str) -> Option<&str> {
    let slot = name.strip_prefix("untitled-")?.strip_suffix(".md")?;
    if slot.is_empty() || slot.contains(['.', '/', '\\']) {
        return None;
    }
    Some(slot)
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

/// Lists surviving `untitled-<slot>.md` autosaves inside `autosave_dir` in deterministic order.
#[must_use]
pub fn list_untitled_autosaves(autosave_dir: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = fs::read_dir(autosave_dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        if let Some(name) = entry.file_name().to_str()
            && let Some(slot) = parse_untitled_slot_from_filename(name)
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

fn sync_parent_dir(dir: &Path) -> io::Result<()> {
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

/// Atomically writes `bytes` to `target` via a same-directory temporary file, optional mtime
/// stamp, `sync_all()`, `fs::rename`, and parent-directory `sync_all()`.
pub fn atomic_write_bytes(
    target: &Path,
    bytes: &[u8],
    mtime: Option<SystemTime>,
) -> io::Result<()> {
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    if !parent.as_os_str().is_empty() {
        fs::create_dir_all(parent)?;
    }
    let seq = NEXT_ATOMIC_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".folio-autosave-{}-{seq}.tmp", std::process::id()));

    let write_res = (|| -> io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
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

/// Atomically writes a path-backed or untitled autosave file and, when `base_sha256` is
/// supplied, its companion `.meta` base-hash sidecar (writing `.meta` before `.md` so a crash
/// never leaves a new `.md` without its base digest).
pub fn atomic_write_autosave(
    autosave_md_path: &Path,
    markdown_bytes: &[u8],
    base_sha256: Option<&str>,
    mtime: Option<SystemTime>,
) -> io::Result<()> {
    if let Some(hash) = base_sha256 {
        let meta_path = autosave_meta_path(autosave_md_path);
        let meta_body = format!("base_sha256={hash}\n");
        atomic_write_bytes(&meta_path, meta_body.as_bytes(), mtime)?;
    }
    atomic_write_bytes(autosave_md_path, markdown_bytes, mtime)
}

fn read_meta_base_sha256(meta_path: &Path) -> Option<String> {
    let text = fs::read_to_string(meta_path).ok()?;
    for line in text.lines() {
        if let Some(val) = line.strip_prefix("base_sha256=") {
            return Some(val.trim().to_owned());
        }
    }
    None
}

/// Decides whether to restore or discard `autosave_path` when opening `target_path`.
///
/// Prefers the companion `.meta` base-file SHA-256 comparison (immune to 1-second filesystem
/// mtime granularity and backward NTP clock skew), falling back to `autosave_mtime > file_mtime`
/// when no `.meta` sidecar is present.
#[must_use]
pub fn decide_autosave_on_open(
    target_path: &Path,
    autosave_path: &Path,
) -> AutosaveOpenDecision {
    if !autosave_path.is_file() {
        return AutosaveOpenDecision::UseTarget;
    }
    let meta_path = autosave_meta_path(autosave_path);
    if let Some(base_hash) = read_meta_base_sha256(&meta_path) {
        return match fs::read(target_path) {
            Ok(target_bytes) => {
                if !base_hash.is_empty() && sha256_hex(&target_bytes) == base_hash {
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

    let auto_mtime = fs::metadata(autosave_path).and_then(|m| m.modified());
    let target_mtime = fs::metadata(target_path).and_then(|m| m.modified());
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

/// Best-effort deletion of an autosave `.md` file and its companion `.meta` sidecar if present.
pub fn delete_autosave_if_exists(path: &Path) {
    let _ = fs::remove_file(path);
    let meta = autosave_meta_path(path);
    let _ = fs::remove_file(&meta);
    if let Some(parent) = path.parent() {
        let _ = sync_parent_dir(parent);
    }
}
