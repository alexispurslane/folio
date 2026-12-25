//! Document transclusion Markdown syntax (`![[path/to/doc.md]]`) and single-level expansion
//! helpers for `BlockData::Transclusion`.
//!
//! Only one level of transclusion is permitted: any target document that itself contains a
//! `BlockData::Transclusion` is rejected in O(1) via `DocumentSnapshot::transclusion_count()`,
//! which eliminates self-transclusion, mutual cycles, and multi-level nesting by construction.

use super::block::{Block, BlockData, HeightState};
use super::block_text::BlockText;
use super::md_escape::collapse_line_breaks_to_space;
use super::{ComposedBlockDelta, DocumentBuffer, DocumentSnapshot, alloc_block_generation};
use crate::doc_hub::{TreePatch, TreeWriteback};
use crate::sum_tree::{BlockSumTree, TreeRootPin};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

/// Default maximum number of expanded child blocks produced from one transclusion block so
/// huge target documents stay bounded on the UI thread.
pub const DEFAULT_MAX_TRANSCLUSION_BLOCKS: usize = 512;

/// Non-resolved state of a `BlockData::Transclusion` block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransclusionStatus {
    Unconfigured,
    Missing { target: String },
    /// Target document itself contains at least one transclusion block (including self-reference).
    NestedTransclusion { target: String },
}

/// Complete single-level expansion result for one `BlockData::Transclusion` block.
#[derive(Debug, Clone, PartialEq)]
pub enum TransclusionExpansion {
    Resolved {
        blocks: Vec<Block>,
        truncated_blocks: usize,
    },
    Status(TransclusionStatus),
}

/// Resolution state stored on one parent-document `TransclusionSlot`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransclusionSlotState {
    Pending,
    Resolved {
        truncated_blocks: usize,
    },
    Status(TransclusionStatus),
}

/// Governs how a `TreePatch::SyncTransclusion` interacts with `TransclusionSlot::dirty_from_parent`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransclusionSyncPolicy {
    /// Disk-side refresh: skip any slot holding unsaved parent-side edits.
    SkipParentDirty,
    /// Live in-memory target edit: update materialized blocks even when `dirty_from_parent` is
    /// `true`, preserving the slot's existing `dirty_from_parent` flag.
    LiveInMemoryPreserveDirty,
    /// Authoritative target save or external disk reload: overwrite and clear `dirty_from_parent`.
    ForceClearDirty,
}

/// Metadata for one transclusion slot owned by a parent `DocumentBuffer`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransclusionSlot {
    pub id: u64,
    pub target: String,
    pub state: TransclusionSlotState,
    /// True when the transclusion was modified through the parent document since last save or sync.
    pub dirty_from_parent: bool,
}

/// Builds tagged `Arc<Block>` nodes for one transclusion slot `tid`, preserving existing
/// `Block::id`, `generation`, and measured `height_state` where `existing` matches `data` and
/// `omitted` 1:1. When `bump_placeholder_gen` is `true`, forces a fresh `generation` on a
/// placeholder node so status transitions (`Pending -> Missing/Nested`) invalidate layout caches.
pub(crate) fn materialize_transclusion_nodes(
    tid: u64,
    existing: &[Block],
    desired: &[Block],
    next_id: &mut u64,
    bump_placeholder_gen: bool,
) -> Vec<Arc<Block>> {
    let mut out = Vec::with_capacity(desired.len().max(1));
    for (idx, src) in desired.iter().enumerate() {
        let mut data = src.data.clone();
        data.canonicalize();
        let force_bump =
            bump_placeholder_gen && matches!(data, BlockData::Transclusion { .. });
        if !force_bump
            && let Some(prev) = existing.get(idx)
            && prev.transclusion_id == Some(tid)
            && prev.data == data
            && prev.omitted == src.omitted
            && (idx > 0 || prev.id == tid)
        {
            out.push(Arc::new(prev.clone()));
            continue;
        }
        let id = if idx == 0 {
            tid
        } else if let Some(prev) = existing.get(idx)
            && prev.transclusion_id == Some(tid)
            && prev.id != tid
        {
            prev.id
        } else {
            let allocated = *next_id;
            *next_id += 1;
            allocated
        };
        let word_count = data.count_words();
        let est = data.estimate_height_px();
        out.push(Arc::new(Block {
            id,
            data,
            word_count,
            height_state: HeightState::Estimated(est),
            generation: alloc_block_generation(),
            omitted: src.omitted,
            transclusion_id: Some(tid),
        }));
    }
    if out.is_empty() {
        let data = BlockData::Text {
            text: BlockText::new(),
        };
        let est = data.estimate_height_px();
        out.push(Arc::new(Block {
            id: tid,
            data,
            word_count: 0,
            height_state: HeightState::Estimated(est),
            generation: alloc_block_generation(),
            omitted: false,
            transclusion_id: Some(tid),
        }));
    }
    out
}

fn sync_placeholder_omitted(blocks: &mut [Block], slot_omitted: bool) {
    for b in blocks {
        if matches!(b.data, BlockData::Transclusion { .. }) {
            b.omitted = slot_omitted;
        }
    }
}

/// Builds a persistent off-thread `TreeWriteback` that splices `expansion` into `tid`'s
/// contiguous span in `snap`. Returns `None` when the slot is absent, has a different target,
/// holds unsaved parent edits while `force_if_dirty` is `false`, or already matches `expansion`.
pub fn build_transclusion_writeback(
    doc_id: u64,
    snap: &DocumentSnapshot,
    slot_target: (u64, String),
    expansion: TransclusionExpansion,
    force_if_dirty: bool,
) -> Option<TreeWriteback> {
    let policy = if force_if_dirty {
        TransclusionSyncPolicy::ForceClearDirty
    } else {
        TransclusionSyncPolicy::SkipParentDirty
    };
    build_transclusion_writeback_with_policy(doc_id, snap, slot_target, expansion, policy)
}

fn desired_transclusion_state_and_blocks(
    snap: &DocumentSnapshot,
    tid: u64,
    target: &str,
    expansion: TransclusionExpansion,
) -> (TransclusionSlotState, Vec<Block>) {
    match expansion {
        TransclusionExpansion::Resolved {
            mut blocks,
            truncated_blocks,
        } => {
            if blocks.is_empty() {
                blocks.push(Block {
                    id: tid,
                    data: BlockData::Text {
                        text: BlockText::new(),
                    },
                    word_count: 0,
                    height_state: HeightState::Estimated(28.0),
                    generation: 0,
                    omitted: false,
                    transclusion_id: Some(tid),
                });
            }
            (
                TransclusionSlotState::Resolved { truncated_blocks },
                blocks,
            )
        }
        TransclusionExpansion::Status(status) => {
            let slot_omitted = snap
                .block_annotations_or_empty(tid)
                .flags()
                .contains(super::BlockFlags::OMITTED);
            let placeholder = Block {
                id: tid,
                data: BlockData::transclusion(target.to_owned()),
                word_count: 0,
                height_state: HeightState::Estimated(64.0),
                generation: 0,
                omitted: slot_omitted,
                transclusion_id: Some(tid),
            };
            (TransclusionSlotState::Status(status), vec![placeholder])
        }
    }
}

struct PreparedTransclusionPatch {
    span: std::ops::Range<usize>,
    slot_state_changed: bool,
    slot_dirty: bool,
    patch: TreePatch,
}

fn prepare_transclusion_patch(
    snap: &DocumentSnapshot,
    slot_target: (u64, String),
    expansion: TransclusionExpansion,
    policy: TransclusionSyncPolicy,
) -> Option<PreparedTransclusionPatch> {
    let (tid, target) = slot_target;
    let slot = snap.transclusion_slot(tid)?;
    if slot.target != target {
        return None;
    }
    if slot.dirty_from_parent && policy == TransclusionSyncPolicy::SkipParentDirty {
        return None;
    }
    let span = snap.transclusion_span(tid)?;
    let (new_state, desired_blocks) =
        desired_transclusion_state_and_blocks(snap, tid, &target, expansion);
    let slot_state_changed = slot.state != new_state;
    Some(PreparedTransclusionPatch {
        span,
        slot_state_changed,
        slot_dirty: slot.dirty_from_parent,
        patch: TreePatch::SyncTransclusion {
            transclusion_id: tid,
            target,
            state: new_state,
            blocks: desired_blocks,
            policy,
        },
    })
}

/// Builds a persistent off-thread `TreeWriteback` using an explicit [`TransclusionSyncPolicy`].
pub fn build_transclusion_writeback_with_policy(
    doc_id: u64,
    snap: &DocumentSnapshot,
    slot_target: (u64, String),
    expansion: TransclusionExpansion,
    policy: TransclusionSyncPolicy,
) -> Option<TreeWriteback> {
    let tid = slot_target.0;
    let prep = prepare_transclusion_patch(snap, slot_target, expansion, policy)?;
    let TreePatch::SyncTransclusion { ref blocks, .. } = prep.patch else {
        return None;
    };
    let existing: Vec<Block> = snap.iter_blocks(prep.span.clone()).cloned().collect();
    let dirty_needs_clear = prep.slot_dirty && policy == TransclusionSyncPolicy::ForceClearDirty;
    let unchanged = !dirty_needs_clear
        && !prep.slot_state_changed
        && existing.len() == blocks.len()
        && existing
            .iter()
            .zip(blocks.iter())
            .all(|(a, b)| a.data == b.data && a.omitted == b.omitted);
    if unchanged {
        return None;
    }

    let mut next_id = snap.next_id();
    let new_nodes = materialize_transclusion_nodes(
        tid,
        &existing,
        blocks,
        &mut next_id,
        prep.slot_state_changed,
    );
    let old_len = prep.span.len();
    let new_len = new_nodes.len();
    let mut candidate = snap.tree().clone();
    candidate.splice(prep.span.clone(), new_nodes);

    Some(TreeWriteback {
        doc_id,
        base_buffer_id: snap.buffer_id(),
        base_root: snap.root_pin(),
        base_version: snap.version,
        candidate_tree: Some(candidate),
        candidate_delta: Some(ComposedBlockDelta {
            start_block: prep.span.start,
            old_len,
            new_len,
        }),
        candidate_next_id: next_id,
        patch: prep.patch,
    })
}

/// Builds a rebase-only `SyncTransclusion` writeback (`candidate_tree: None`) without
/// short-circuiting when `snap` matches `expansion`, so an `A -> B -> A` target reversion
/// queued behind an unapplied `[A -> B]` writeback still reconciles against the live buffer.
pub fn build_transclusion_rebase_writeback_with_policy(
    doc_id: u64,
    snap: &DocumentSnapshot,
    slot_target: (u64, String),
    expansion: TransclusionExpansion,
    policy: TransclusionSyncPolicy,
) -> Option<TreeWriteback> {
    let prep = prepare_transclusion_patch(snap, slot_target, expansion, policy)?;
    Some(TreeWriteback {
        doc_id,
        base_buffer_id: snap.buffer_id(),
        base_root: snap.root_pin(),
        base_version: snap.version,
        candidate_tree: None,
        candidate_delta: None,
        candidate_next_id: snap.next_id(),
        patch: prep.patch,
    })
}

/// Tracks the `TreeRootPin` against which a worker most recently emitted an unapplied
/// `SyncTransclusion` writeback per `(parent_doc_id, slot_id)`, preventing `A -> B -> A`
/// writeback drops when a target reverts before the UI thread drains `WritebackReady`.
#[derive(Debug, Default)]
pub struct TransclusionWritebackTracker {
    in_flight_roots: HashMap<(u64, u64), TreeRootPin>,
}

impl TransclusionWritebackTracker {
    /// Builds a `TreeWriteback` for `(doc_id, slot_target.0)`, falling back to a rebase-only
    /// patch when `snap` still holds the exact `TreeRootPin` of an unapplied writeback.
    pub fn build_writeback(
        &mut self,
        doc_snap: (u64, &DocumentSnapshot),
        slot_target: (u64, String),
        expansion: TransclusionExpansion,
        policy: TransclusionSyncPolicy,
    ) -> Option<TreeWriteback> {
        let (doc_id, snap) = doc_snap;
        let key = (doc_id, slot_target.0);
        if let Some(wb) = build_transclusion_writeback_with_policy(
            doc_id,
            snap,
            slot_target.clone(),
            expansion.clone(),
            policy,
        ) {
            self.in_flight_roots.insert(key, snap.root_pin());
            return Some(wb);
        }
        let same_unapplied_root = self
            .in_flight_roots
            .get(&key)
            .is_some_and(|pin| snap.tree().matches_root_pin(pin));
        if same_unapplied_root {
            return build_transclusion_rebase_writeback_with_policy(
                doc_id,
                snap,
                slot_target,
                expansion,
                policy,
            );
        }
        self.in_flight_roots.remove(&key);
        None
    }

    /// Drops any tracked root pins belonging to a closed parent document.
    pub fn forget_doc(&mut self, doc_id: u64) {
        self.in_flight_roots.retain(|&(pid, _), _| pid != doc_id);
    }
}

/// Formats `target` as standalone transclusion Markdown (`![[path/to/doc.md]]` or `![[]]`).
pub fn format_transclusion_markdown(target: &str) -> String {
    format!("![[{}]]", target.trim())
}

/// Parses a standalone transclusion Markdown line (`![[path/to/doc.md]]` or `![[]]`).
pub fn parse_transclusion_markdown(trimmed: &str) -> Option<String> {
    let inner = trimmed.strip_prefix("![[")?.strip_suffix("]]")?;
    if inner.contains("]]") || inner.contains('\n') || inner.contains('\r') {
        return None;
    }
    Some(inner.trim().to_owned())
}

/// Canonicalizes a transclusion target string (single-line, trimmed, no closing `]]`).
pub(crate) fn canonicalize_transclusion_target(target: &mut String) {
    let single = collapse_line_breaks_to_space(target);
    let cleaned = if single.contains("]]") {
        Cow::Owned(single.replace("]]", ""))
    } else {
        single
    };
    let trimmed = cleaned.trim();
    if trimmed != target.as_str() {
        *target = trimmed.to_owned();
    }
}

/// Lexically collapses `.` and `..` components without touching the filesystem.
pub fn normalize_lexical_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    let mut has_root = false;
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => {
                has_root = true;
                out.push(comp.as_os_str());
            }
            Component::CurDir => {}
            Component::ParentDir => {
                let can_pop = matches!(out.components().next_back(), Some(Component::Normal(_)));
                if can_pop {
                    let _ = out.pop();
                } else if !has_root {
                    out.push("..");
                }
            }
            Component::Normal(part) => out.push(part),
        }
    }
    out
}

/// Resolves a transclusion `target` path relative to `base_dir` (or as an absolute path).
pub fn resolve_transclusion_path(target: &str, base_dir: Option<&Path>) -> Option<PathBuf> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return None;
    }
    let candidate = Path::new(trimmed);
    let joined = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else if let Some(dir) = base_dir {
        dir.join(candidate)
    } else {
        candidate.to_path_buf()
    };
    Some(normalize_lexical_path(&joined))
}

/// Returns a canonical path identity suitable for matching relative paths and symlinks.
pub fn canonical_transclusion_key(path: &Path) -> PathBuf {
    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Ok(canon) = std::fs::canonicalize(path) {
            return canon;
        }
        if let (Some(parent), Some(name)) = (path.parent(), path.file_name())
            && let Ok(canon_parent) = std::fs::canonicalize(parent)
        {
            return canon_parent.join(name);
        }
    }
    normalize_lexical_path(path)
}

/// Computes a clean relative path from `parent_path`'s directory when `target_path` lives nearby,
/// falling back to `target_path` verbatim.
pub fn relative_or_absolute_transclusion_target(
    target_path: &Path,
    parent_path: Option<&Path>,
) -> String {
    let Some(base_dir) = parent_path.and_then(Path::parent) else {
        return target_path.to_string_lossy().into_owned();
    };
    let norm_base = canonical_transclusion_key(base_dir);
    let norm_target = canonical_transclusion_key(target_path);
    let base_comps: Vec<_> = norm_base.components().collect();
    let target_comps: Vec<_> = norm_target.components().collect();

    let mut common = 0usize;
    while common < base_comps.len()
        && common < target_comps.len()
        && base_comps[common] == target_comps[common]
    {
        common += 1;
    }
    if common == 0 {
        return target_path.to_string_lossy().into_owned();
    }

    let mut rel = PathBuf::new();
    for comp in &base_comps[common..] {
        if matches!(comp, Component::Normal(_)) {
            rel.push("..");
        }
    }
    for comp in &target_comps[common..] {
        rel.push(comp.as_os_str());
    }
    if rel.as_os_str().is_empty() {
        return target_path.file_name().map_or_else(
            || target_path.to_string_lossy().into_owned(),
            |n| n.to_string_lossy().into_owned(),
        );
    }
    rel.to_string_lossy().replace('\\', "/")
}

/// Evaluates a loaded `DocumentSnapshot` for single-level transclusion.
///
/// Rejects any target document whose `transclusion_count() > 0` in O(1), otherwise collects
/// up to `max_blocks` content blocks (skipping document-level `DocumentMetadata` frontmatter
/// and derived managed bibliography blocks).
pub fn resolve_transclusion_snapshot(
    target: &str,
    snap: &DocumentSnapshot,
    max_blocks: usize,
) -> TransclusionExpansion {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return TransclusionExpansion::Status(TransclusionStatus::Unconfigured);
    }
    if snap.transclusion_count() > 0 {
        return TransclusionExpansion::Status(TransclusionStatus::NestedTransclusion {
            target: trimmed.to_owned(),
        });
    }
    let cap = max_blocks.max(1);
    let total = snap.block_count();
    let meta_count = snap.tree().metadata_block_count();
    let bib_count = snap.bibliography_entry_count();
    let bib_heading_idx = if bib_count > 0 {
        snap.tree()
            .bibliography_entry_indices()
            .first()
            .copied()
            .filter(|&first_entry| {
                first_entry > 0
                    && crate::markdown::is_standard_bib_heading_block(
                        &snap.block(first_entry - 1).data,
                    )
            })
            .map(|first_entry| first_entry - 1)
    } else {
        None
    };
    let skipped_total = meta_count + bib_count + usize::from(bib_heading_idx.is_some());
    let scan_end = cap.saturating_add(skipped_total).min(total);
    let mut blocks = Vec::with_capacity(scan_end.min(cap));
    for (idx, block) in snap.iter_blocks(0..scan_end).enumerate() {
        if matches!(
            block.data,
            BlockData::DocumentMetadata(_) | BlockData::BibliographyEntry { .. }
        ) || bib_heading_idx == Some(idx)
        {
            continue;
        }
        if blocks.len() < cap {
            blocks.push(block.clone());
        }
    }
    let content_total = total.saturating_sub(skipped_total);
    let truncated_blocks = content_total.saturating_sub(blocks.len());
    TransclusionExpansion::Resolved {
        blocks,
        truncated_blocks,
    }
}

/// Resolves a single-level transclusion `target` via `load_doc`, capping at
/// `DEFAULT_MAX_TRANSCLUSION_BLOCKS`.
pub fn expand_single_level_transclusion<F>(
    target: &str,
    parent_dir: Option<&Path>,
    load_doc: &mut F,
) -> TransclusionExpansion
where
    F: FnMut(&str, Option<&Path>) -> Option<DocumentSnapshot>,
{
    expand_single_level_transclusion_with_limit(
        target,
        parent_dir,
        DEFAULT_MAX_TRANSCLUSION_BLOCKS,
        load_doc,
    )
}

/// Resolves a single-level transclusion `target` via `load_doc` with an explicit block cap.
pub fn expand_single_level_transclusion_with_limit<F>(
    target: &str,
    parent_dir: Option<&Path>,
    max_blocks: usize,
    load_doc: &mut F,
) -> TransclusionExpansion
where
    F: FnMut(&str, Option<&Path>) -> Option<DocumentSnapshot>,
{
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return TransclusionExpansion::Status(TransclusionStatus::Unconfigured);
    }
    let Some(snap) = load_doc(trimmed, parent_dir) else {
        return TransclusionExpansion::Status(TransclusionStatus::Missing {
            target: trimmed.to_owned(),
        });
    };
    resolve_transclusion_snapshot(trimmed, &snap, max_blocks)
}

impl DocumentBuffer {
    fn splice_materialized_transclusion_slot(
        &mut self,
        slot_span: (u64, std::ops::Range<usize>),
        existing: &[Block],
        blocks: &[Block],
        meta: (TransclusionSlotState, bool, bool),
    ) {
        let (tid, span) = slot_span;
        let (state, dirty_from_parent, bump_placeholder_gen) = meta;
        let mut next_id = self.next_id;
        let new_nodes = materialize_transclusion_nodes(
            tid,
            existing,
            blocks,
            &mut next_id,
            bump_placeholder_gen,
        );
        let old_len = span.len();
        let new_len = new_nodes.len();
        self.next_id = next_id;
        self.tree.splice(span.clone(), new_nodes);
        if let Some(slot_mut) = Arc::make_mut(&mut self.transclusions).get_mut(&tid) {
            slot_mut.state = state;
            slot_mut.dirty_from_parent = dirty_from_parent;
        }
        if old_len != new_len {
            self.rebase_undo_log_for_derived_splice(span.start, old_len, new_len);
        }
        self.record_mutation(span.start, old_len, new_len);
    }

    fn prepare_transclusion_span_sync(
        &self,
        tid: u64,
        mut blocks: Vec<Block>,
    ) -> Option<(std::ops::Range<usize>, Vec<Block>, Vec<Block>)> {
        let span = self.transclusion_span(tid)?;
        let slot_omitted = self
            .block_annotations_or_empty(tid)
            .flags()
            .contains(super::BlockFlags::OMITTED);
        sync_placeholder_omitted(&mut blocks, slot_omitted);
        let existing: Vec<Block> = self.iter_blocks(span.clone()).cloned().collect();
        Some((span, existing, blocks))
    }

    /// Mirrors updated target blocks back into `tid`'s contiguous span after an inline edit
    /// executed on the target document, without pushing onto this parent document's undo stack.
    pub fn replace_transclusion_span_from_parent_edit(
        &mut self,
        tid: u64,
        blocks: Vec<Block>,
        state: TransclusionSlotState,
        dirty_from_parent: bool,
    ) -> bool {
        let Some((span, existing, blocks)) = self.prepare_transclusion_span_sync(tid, blocks)
        else {
            return false;
        };
        self.splice_materialized_transclusion_slot(
            (tid, span),
            &existing,
            &blocks,
            (state, dirty_from_parent, false),
        );
        true
    }

    /// Clears `dirty_from_parent` on `tid` after the target document has been saved.
    pub fn clear_transclusion_dirty_from_parent(&mut self, tid: u64) -> bool {
        if let Some(slot) = Arc::make_mut(&mut self.transclusions).get_mut(&tid)
            && slot.dirty_from_parent
        {
            slot.dirty_from_parent = false;
            return true;
        }
        false
    }

    pub(super) fn apply_transclusion_fast_swap(
        &mut self,
        candidate: BlockSumTree,
        delta: Option<ComposedBlockDelta>,
        candidate_next_id: u64,
        patch_meta: (u64, &str, &TransclusionSlotState, TransclusionSyncPolicy),
    ) -> bool {
        let (tid, target, state, policy) = patch_meta;
        let Some(slot) = self.transclusions.get(&tid) else {
            return false;
        };
        if slot.target != target
            || (slot.dirty_from_parent && policy == TransclusionSyncPolicy::SkipParentDirty)
        {
            return false;
        }
        let next_dirty = match policy {
            TransclusionSyncPolicy::LiveInMemoryPreserveDirty => slot.dirty_from_parent,
            TransclusionSyncPolicy::SkipParentDirty | TransclusionSyncPolicy::ForceClearDirty => {
                false
            }
        };
        self.tree = candidate;
        self.next_id = self.next_id.max(candidate_next_id);
        if let Some(slot) = Arc::make_mut(&mut self.transclusions).get_mut(&tid) {
            slot.state = state.clone();
            slot.dirty_from_parent = next_dirty;
        }
        if let Some(d) = delta {
            if d.old_len != d.new_len {
                self.rebase_undo_log_for_derived_splice(d.start_block, d.old_len, d.new_len);
            }
            self.record_mutation(d.start_block, d.old_len, d.new_len);
        }
        true
    }

    pub(super) fn rebase_transclusion_sync(
        &mut self,
        slot_ref: (u64, &str),
        state: TransclusionSlotState,
        blocks: Vec<Block>,
        policy: TransclusionSyncPolicy,
    ) -> bool {
        let (tid, target) = slot_ref;
        let Some(slot) = self.transclusions.get(&tid) else {
            return false;
        };
        if slot.target != target
            || (slot.dirty_from_parent && policy == TransclusionSyncPolicy::SkipParentDirty)
        {
            return false;
        }
        let state_changed = slot.state != state;
        let dirty_before = slot.dirty_from_parent;
        let dirty_needs_clear =
            dirty_before && policy == TransclusionSyncPolicy::ForceClearDirty;
        let next_dirty = match policy {
            TransclusionSyncPolicy::LiveInMemoryPreserveDirty => dirty_before,
            TransclusionSyncPolicy::SkipParentDirty | TransclusionSyncPolicy::ForceClearDirty => {
                false
            }
        };
        let Some((span, existing, blocks)) = self.prepare_transclusion_span_sync(tid, blocks)
        else {
            return false;
        };
        let unchanged = !dirty_needs_clear
            && !state_changed
            && existing.len() == blocks.len()
            && existing
                .iter()
                .zip(blocks.iter())
                .all(|(a, b)| a.data == b.data && a.omitted == b.omitted);
        if unchanged {
            return false;
        }
        self.splice_materialized_transclusion_slot(
            (tid, span),
            &existing,
            &blocks,
            (state, next_dirty, state_changed),
        );
        true
    }

    pub(super) fn verify_transclusion_invariants(&self) {
        let mut closed_tids: HashSet<u64> = HashSet::new();
        let mut current_tid: Option<u64> = None;
        let mut counts: BTreeMap<u64, usize> = BTreeMap::new();
        for (i, b) in self.iter_blocks(0..self.block_count()).enumerate() {
            if b.transclusion_id != current_tid {
                if let Some(prev) = current_tid {
                    closed_tids.insert(prev);
                }
                if let Some(next) = b.transclusion_id {
                    assert!(
                        !closed_tids.contains(&next),
                        "transclusion {next} is non-contiguous at block {i}"
                    );
                    assert!(
                        self.transclusions.contains_key(&next),
                        "block {i} references unregistered transclusion {next}"
                    );
                }
                current_tid = b.transclusion_id;
            }
            if let Some(tid) = b.transclusion_id {
                let entry = counts.entry(tid).or_insert(0);
                if *entry == 0 {
                    assert_eq!(
                        b.id, tid,
                        "first block of transclusion {tid} at index {i} must carry id == tid (got {})",
                        b.id
                    );
                }
                *entry += 1;
                let slot = &self.transclusions[&tid];
                match &slot.state {
                    TransclusionSlotState::Resolved { .. } => {
                        assert!(
                            !matches!(
                                b.data,
                                BlockData::Transclusion { .. } | BlockData::DocumentMetadata(_)
                            ),
                            "resolved transclusion {tid} must not contain nested transclusion or metadata at block {i}"
                        );
                    }
                    TransclusionSlotState::Pending | TransclusionSlotState::Status(_) => {
                        assert!(
                            matches!(&b.data, BlockData::Transclusion { target } if target == &slot.target),
                            "non-resolved transclusion {tid} at block {i} must hold matching placeholder"
                        );
                    }
                }
            } else {
                assert!(
                    !matches!(b.data, BlockData::Transclusion { .. }),
                    "untagged BlockData::Transclusion at block {i}"
                );
            }
        }
        assert_eq!(
            counts.len(),
            self.transclusions.len(),
            "registered transclusion slots must match non-empty spans in BlockSumTree"
        );
        assert_eq!(
            self.tree.transclusion_count(),
            self.transclusions.len(),
            "BlockSumTree::transclusion_count() must match registered transclusion slot count"
        );
        for (&tid, slot) in self.transclusions.iter() {
            assert_eq!(slot.id, tid);
            if !matches!(slot.state, TransclusionSlotState::Resolved { .. }) {
                assert_eq!(
                    counts.get(&tid).copied().unwrap_or(0),
                    1,
                    "non-resolved transclusion {tid} must occupy exactly 1 placeholder block"
                );
            }
        }
    }
}
