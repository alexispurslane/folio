//! Off-UI-thread document transclusion scheduling, OS file-manager selection,
//! target lifecycle/saving, and hover geometry.

use super::app_state::BackgroundTransclusionTarget;
use super::{FolioApp, Message};
use crate::render_list::{
    BlockInsertEdge, DOCUMENT_TOP_PADDING_PX, HoveredBlock, VisibleBlockRect,
    VisibleTransclusionRect,
};
use crate::transclusion_worker::{
    MAX_TRANSCLUSION_FILE_BYTES, TransclusionJob, TransclusionParentJob,
};
use crate::workspace::{DocId, PaneId};
use folio_core::{
    DocumentBuffer, EditOrigin, SharedDocument, TransclusionSlotState, canonical_transclusion_key,
    normalize_lexical_path, relative_or_absolute_transclusion_target, resolve_transclusion_path,
};
use iced::Task;
use std::collections::HashSet;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Stable Iced widget ID for the upper-right "Change…" / "Choose document…" button on a transclusion.
pub fn transclusion_change_button_id(block_idx: usize) -> String {
    format!("transclusion-change-btn-{block_idx}")
}

/// Injectable override for the OS file dialog used when choosing a transclusion target in tests.
pub type TransclusionPickerOverride = Arc<dyn Fn() -> Option<PathBuf> + Send + Sync>;

/// Classifies how a structural block operation on a set of parent block indices relates to
/// resolved transclusions.
pub(super) enum TransclusionSelectionScope {
    /// Operation applies to the parent document directly.
    Parent,
    /// All target indices lie inside one resolved transclusion span and should execute on the
    /// target document's corresponding blocks.
    InsideTarget { span: Range<usize> },
}

/// Classifies `targets` against `buf`'s resolved transclusion spans.
///
/// When `allow_full_span_parent` is `true`, selecting every block of a transclusion span
/// (`targets.len() == span.len()`) stays at the `Parent` level so users can still move or delete
/// the transclusion as a unit in the parent document. Selecting a strict subset of a multi-block
/// transclusion always returns `InsideTarget`.
pub(super) fn classify_transclusion_selection(
    buf: &DocumentBuffer,
    targets: &[usize],
    allow_full_span_parent: bool,
) -> TransclusionSelectionScope {
    let mut sorted: Vec<usize> = targets
        .iter()
        .copied()
        .filter(|&i| i < buf.block_count())
        .collect();
    sorted.sort_unstable();
    sorted.dedup();
    let Some(&first) = sorted.first() else {
        return TransclusionSelectionScope::Parent;
    };
    let Some((tid, span)) = buf.transclusion_span_at(first) else {
        return TransclusionSelectionScope::Parent;
    };
    let is_resolved = buf
        .transclusion_slot(tid)
        .is_some_and(|s| matches!(s.state, TransclusionSlotState::Resolved { .. }));
    if !is_resolved {
        return TransclusionSelectionScope::Parent;
    }
    if !sorted.iter().all(|&i| i >= span.start && i < span.end) {
        return TransclusionSelectionScope::Parent;
    }
    if allow_full_span_parent && sorted.len() >= span.len() {
        return TransclusionSelectionScope::Parent;
    }
    TransclusionSelectionScope::InsideTarget { span }
}

/// Returns `true` when dropping `drag_indices` at `drop_gap` (`0..=block_count`) is disallowed:
/// - Dragging a subset of blocks inside a resolved transclusion cannot drop outside `span.start..=span.end`.
/// - Dragging parent blocks (or an entire transclusion) cannot drop strictly inside any transclusion span.
pub(super) fn is_drop_gap_invalid_for_drag(
    buf: &DocumentBuffer,
    drag_indices: &[usize],
    drop_gap: usize,
) -> bool {
    match classify_transclusion_selection(buf, drag_indices, true) {
        TransclusionSelectionScope::InsideTarget { span } => {
            drop_gap < span.start || drop_gap > span.end
        }
        TransclusionSelectionScope::Parent => {
            drop_gap > 0
                && drop_gap < buf.block_count()
                && buf.block(drop_gap - 1).transclusion_id.is_some()
                && buf.block(drop_gap - 1).transclusion_id == buf.block(drop_gap).transclusion_id
        }
    }
}

/// Outcome returned when routing an edit at a block through a resolved transclusion target.
pub(super) enum TransclusionRouteOutcome {
    /// Block does not belong to a resolved transclusion; edit the parent document directly.
    NotTranscluded,
    /// Block belongs to a resolved transclusion and the edit was handled (or cleanly blocked).
    Handled { clipboard_write: Option<String> },
}

pub(super) struct TargetEditHandle {
    pub(super) doc: SharedDocument,
    pub(super) open_doc_id: Option<DocId>,
    pub(super) canon_path: PathBuf,
}

pub(super) struct TransclusionEditTarget {
    pub(super) parent_doc_id: DocId,
    pub(super) parent_doc: SharedDocument,
    pub(super) tid: u64,
    pub(super) span: Range<usize>,
    pub(super) target_str: String,
    pub(super) target_handle: TargetEditHandle,
}

impl FolioApp {
    /// Opens the OS file manager (or test hook) and returns a path target relative to the active
    /// document in `pane_id` when possible.
    pub(super) fn pick_transclusion_target(
        &self,
        pane_id: PaneId,
        dialog_title: &str,
    ) -> Option<String> {
        let picked = if let Some(ref hook) = self.test_hooks.transclusion_picker {
            hook()
        } else {
            rfd::FileDialog::new()
                .set_title(dialog_title)
                .add_filter("Markdown documents", &["md", "markdown", "txt"])
                .pick_file()
        }?;
        let parent_path = self.pane_active_doc_path(pane_id);
        Some(relative_or_absolute_transclusion_target(
            &picked,
            parent_path.as_deref(),
        ))
    }

    fn pane_active_doc_path(&self, pane_id: PaneId) -> Option<PathBuf> {
        let doc_id = self.workspace.active_tab_of(pane_id)?.doc_id;
        self.documents.get(&doc_id)?.path.clone()
    }

    /// Replaces `block_idx`'s transclusion target via the OS file manager, preserving `BlockId`
    /// and block annotations.
    pub(super) fn replace_transclusion_block(
        &mut self,
        pane_id: PaneId,
        block_idx: usize,
    ) -> Task<Message> {
        self.dismiss_pane_popups();
        let focus_task = self.focus_editor();
        let Some(target) = self.pick_transclusion_target(pane_id, "Change transcluded document")
        else {
            return focus_task;
        };
        let Some((doc_id, tab_id)) = self.active_tab_ids(pane_id) else {
            return focus_task;
        };
        let mut updated = false;
        if let Some(tab) = self.tab_models.get_mut(&tab_id) {
            let doc_handle = tab.doc.clone();
            let cur = tab.session.cursor;
            updated = doc_handle.edit(EditOrigin::User, |doc| {
                if block_idx >= doc.block_count() {
                    return false;
                }
                let out = doc.set_transclusion_block(block_idx, target.clone(), cur);
                tab.session.cursor = out.new_cursor;
                tab.session.clear_selection();
                true
            });
            if updated {
                tab.images_layout_epoch = tab.images_layout_epoch.wrapping_add(1);
            }
        }
        if updated {
            self.mark_document_dirty(doc_id);
            self.schedule_transclusion_sync_for_doc(doc_id);
        }
        focus_task
    }

    /// Schedules an off-UI-thread sync for all transclusion slots in `doc_id`.
    pub(super) fn schedule_transclusion_sync_for_doc(&self, doc_id: DocId) {
        let Some(open) = self.documents.get(&doc_id) else {
            return;
        };
        let snap = open.doc.snapshot();
        if snap.transclusions().is_empty() {
            return;
        }
        let base_dir = open
            .path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf);
        let _ = self.services.transclusion_worker.submit(TransclusionJob {
            parents: vec![TransclusionParentJob {
                doc_id: doc_id.0,
                snapshot: snap,
                base_dir,
                slot_ids: Vec::new(),
                only_target_path: None,
            }],
        });
    }

    /// Schedules an off-UI-thread sync for only `Pending` slots in `doc_id` (e.g. newly inserted
    /// transclusions), without touching other open parent documents.
    pub(super) fn schedule_pending_transclusions_for_doc(&self, doc_id: DocId) {
        let Some(open) = self.documents.get(&doc_id) else {
            return;
        };
        let snap = open.doc.snapshot();
        let pending_ids: Vec<u64> = snap
            .transclusions()
            .values()
            .filter(|s| matches!(s.state, TransclusionSlotState::Pending))
            .map(|s| s.id)
            .collect();
        if pending_ids.is_empty() {
            return;
        }
        let base_dir = open
            .path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf);
        let _ = self.services.transclusion_worker.submit(TransclusionJob {
            parents: vec![TransclusionParentJob {
                doc_id: doc_id.0,
                snapshot: snap,
                base_dir,
                slot_ids: pending_ids,
                only_target_path: None,
            }],
        });
    }

    /// Schedules an off-UI-thread `TreeWriteback` sync across all open parent documents that
    /// reference `saved_path`. Called only when `saved_path` is saved to disk.
    pub(super) fn schedule_transclusion_sync_for_saved_target(&self, saved_path: &Path) {
        let parents = self.collect_parent_transclusion_jobs(Some(saved_path.to_path_buf()));
        if !parents.is_empty() {
            let _ = self
                .services
                .transclusion_worker
                .submit(TransclusionJob { parents });
        }
    }

    /// Schedules an off-UI-thread refresh across all open parent documents with transclusions
    /// (skipping slots that hold unsaved parent-side edits).
    pub(super) fn schedule_transclusion_refresh(&self) {
        let parents = self.collect_parent_transclusion_jobs(None);
        if !parents.is_empty() {
            let _ = self
                .services
                .transclusion_worker
                .submit(TransclusionJob { parents });
        }
    }

    fn collect_parent_transclusion_jobs(
        &self,
        only_target_path: Option<PathBuf>,
    ) -> Vec<TransclusionParentJob> {
        let mut live_doc_ids: Vec<DocId> = self
            .tab_models
            .values()
            .map(|t| DocId(t.doc_id))
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        live_doc_ids.sort_by_key(|d| d.0);

        let mut parents = Vec::new();
        for doc_id in live_doc_ids {
            let Some(open) = self.documents.get(&doc_id) else {
                continue;
            };
            let snap = open.doc.snapshot();
            if snap.transclusions().is_empty() {
                continue;
            }
            let base_dir = open
                .path
                .as_deref()
                .and_then(Path::parent)
                .map(Path::to_path_buf);
            parents.push(TransclusionParentJob {
                doc_id: doc_id.0,
                snapshot: snap,
                base_dir,
                slot_ids: Vec::new(),
                only_target_path: only_target_path.clone(),
            });
        }
        parents
    }

    /// Schedules sync if `tab_id` has pending transclusions waiting for resolution.
    pub(super) fn refresh_unresolved_visible_transclusions(&self, tab_id: crate::workspace::TabId) {
        if self.services.transclusion_worker.has_pending_work() {
            return;
        }
        if let Some(tab) = self.tab_models.get(&tab_id) {
            self.schedule_pending_transclusions_for_doc(DocId(tab.doc_id));
        }
    }

    /// Saves every transclusion target modified through `parent_doc_id` (`dirty_from_parent`),
    /// routing open targets through `write_document_to_path` and background targets through
    /// atomic disk writes.
    pub(super) fn save_dirty_transclusions_for_parent(&mut self, parent_doc_id: DocId) {
        let Some((parent_doc, base_dir)) = self.documents.get(&parent_doc_id).map(|open| {
            (
                open.doc.clone(),
                open.path
                    .as_deref()
                    .and_then(Path::parent)
                    .map(Path::to_path_buf),
            )
        }) else {
            return;
        };
        let dirty_slots: Vec<(u64, String)> = parent_doc.read(|buf| {
            buf.transclusions()
                .values()
                .filter(|s| s.dirty_from_parent && !s.target.trim().is_empty())
                .map(|s| (s.id, s.target.clone()))
                .collect()
        });
        if dirty_slots.is_empty() {
            return;
        }
        for (tid, target) in dirty_slots {
            let Some(resolved) = resolve_transclusion_path(&target, base_dir.as_deref()) else {
                continue;
            };
            let canon = canonical_transclusion_key(&resolved);
            let open_target_id = self
                .find_open_doc_id_by_canon_path(&canon)
                .filter(|&id| id != parent_doc_id);
            let (saved_ok, needs_manual_sync) = if let Some(target_doc_id) = open_target_id {
                let target_path = self
                    .documents
                    .get(&target_doc_id)
                    .and_then(|d| d.path.clone())
                    .unwrap_or_else(|| canon.clone());
                (
                    self.write_document_to_path(target_doc_id, target_path)
                        .is_ok(),
                    false,
                )
            } else if let Some(bg) = self.transclusion_targets.get(&canon) {
                let md = bg.doc.read(DocumentBuffer::to_markdown);
                let path = bg.path.clone();
                let mtime = self.mtime_override();
                let ok = folio_core::atomic_write_bytes(&path, md.as_bytes(), mtime).is_ok();
                if ok && let Some(bg_mut) = self.transclusion_targets.get_mut(&canon) {
                    bg_mut.dirty = false;
                }
                (ok, true)
            } else {
                (false, false)
            };
            if saved_ok {
                let _ = parent_doc.edit(EditOrigin::User, |buf| {
                    buf.clear_transclusion_dirty_from_parent(tid)
                });
                if needs_manual_sync {
                    self.schedule_transclusion_sync_for_saved_target(&canon);
                }
            }
        }
    }

    /// Drops cached background transclusion targets no longer referenced by any live open document,
    /// preventing discarded inline transclusion edits from resurrecting when the target is opened later.
    pub(super) fn prune_unused_transclusion_targets(&mut self) {
        if self.transclusion_targets.is_empty() {
            return;
        }
        let mut referenced: HashSet<PathBuf> = HashSet::new();
        for open in self.documents.values() {
            collect_referenced_transclusion_paths(open, &mut referenced);
        }
        self.transclusion_targets
            .retain(|canon, _| referenced.contains(canon));
    }

    fn find_open_doc_id_by_canon_path(&self, canon: &Path) -> Option<DocId> {
        let live_docs: HashSet<DocId> = self
            .tab_models
            .values()
            .map(|t| DocId(t.doc_id))
            .collect();
        if let Some(&doc_id) = live_docs.iter().find(|doc_id| {
            self.documents
                .get(doc_id)
                .and_then(|d| d.path.as_deref())
                .is_some_and(|p| normalize_lexical_path(p) == canon)
        }) {
            return Some(doc_id);
        }
        live_docs.into_iter().find(|doc_id| {
            self.documents
                .get(doc_id)
                .and_then(|d| d.path.as_deref())
                .is_some_and(|p| canonical_transclusion_key(p) == canon)
        })
    }

    /// Resolves `(pane_id, block_idx)` into a live target handle when `block_idx` sits inside a
    /// resolved transclusion span. Returns `Ok(None)` if `block_idx` is a normal parent block,
    /// or `Err(toast)` if the target tab has unsaved external edits or cannot be read.
    pub(super) fn resolve_transclusion_edit_target(
        &mut self,
        pane_id: PaneId,
        block_idx: usize,
    ) -> Result<Option<TransclusionEditTarget>, String> {
        let Some((parent_doc_id, tab_id)) = self.active_tab_ids(pane_id) else {
            return Ok(None);
        };
        let Some(parent_doc) = self.tab_models.get(&tab_id).map(|t| t.doc.clone()) else {
            return Ok(None);
        };
        let slot_info = parent_doc.read(|buf| {
            let (tid, span) = buf.transclusion_span_at(block_idx)?;
            let slot = buf.transclusion_slot(tid)?;
            if !matches!(slot.state, TransclusionSlotState::Resolved { .. }) {
                return None;
            }
            Some((tid, span, slot.target.clone(), slot.dirty_from_parent))
        });
        let Some((tid, span, target_str, dirty_from_parent)) = slot_info else {
            return Ok(None);
        };
        let base_dir = self
            .documents
            .get(&parent_doc_id)
            .and_then(|d| d.path.as_deref())
            .and_then(Path::parent)
            .map(Path::to_path_buf);
        let Some(resolved) = resolve_transclusion_path(&target_str, base_dir.as_deref()) else {
            return Err(format!("Cannot edit missing transclusion {target_str}"));
        };
        let canon = canonical_transclusion_key(&resolved);

        if let Some(open_doc_id) = self.find_open_doc_id_by_canon_path(&canon) {
            let Some(open) = self.documents.get(&open_doc_id) else {
                return Ok(None);
            };
            if open.dirty && !dirty_from_parent {
                return Err(format!(
                    "Save {} before editing its transclusion here",
                    open.title
                ));
            }
            return Ok(Some(TransclusionEditTarget {
                parent_doc_id,
                parent_doc,
                tid,
                span,
                target_str,
                target_handle: TargetEditHandle {
                    doc: open.doc.clone(),
                    open_doc_id: Some(open_doc_id),
                    canon_path: canon,
                },
            }));
        }

        if !self.transclusion_targets.contains_key(&canon) {
            let Ok(meta) = std::fs::metadata(&canon) else {
                return Err(format!("Cannot read transcluded file {target_str}"));
            };
            if !meta.is_file() || meta.len() > MAX_TRANSCLUSION_FILE_BYTES {
                return Err(format!("Transcluded file {target_str} is too large to edit inline"));
            }
            let Ok(md) = std::fs::read_to_string(&canon) else {
                return Err(format!("Cannot read transcluded file {target_str}"));
            };
            let buf = DocumentBuffer::from_markdown(&md);
            let bg_id = self.next_doc_id;
            self.next_doc_id += 1;
            let shared = SharedDocument::new(bg_id, buf, Arc::clone(&self.services.index_hub));
            self.transclusion_targets.insert(
                canon.clone(),
                BackgroundTransclusionTarget {
                    path: canon.clone(),
                    doc: shared,
                    dirty: false,
                },
            );
        }
        let bg_doc = self.transclusion_targets[&canon].doc.clone();
        Ok(Some(TransclusionEditTarget {
            parent_doc_id,
            parent_doc,
            tid,
            span,
            target_str,
            target_handle: TargetEditHandle {
                doc: bg_doc,
                open_doc_id: None,
                canon_path: canon,
            },
        }))
    }

    /// Promotes a dirty background transclusion target into a newly opened tab when the user opens
    /// that file directly, preserving unsaved edits and undo history.
    pub(super) fn take_background_transclusion_target(
        &mut self,
        path: &Path,
    ) -> Option<BackgroundTransclusionTarget> {
        let canon = canonical_transclusion_key(path);
        self.transclusion_targets.remove(&canon)
    }

    /// Installs a deterministic OS file dialog override for headless transclusion tests.
    pub fn set_transclusion_picker_override_for_tests(
        &mut self,
        picker: Option<TransclusionPickerOverride>,
    ) {
        self.test_hooks.transclusion_picker = picker;
    }

    /// Sets the hovered block index on `pane_id` for headless rendering tests.
    pub fn set_hovered_block_for_tests(&mut self, pane_id: PaneId, block_idx: Option<usize>) {
        if let Some(entry) = self.workspace.active_tab_of(pane_id)
            && let Some(tab) = self.tab_models.get_mut(&entry.tab_id)
        {
            tab.hovered_block = block_idx.map(|idx| (idx, BlockInsertEdge::Bottom));
            self.hover.block = block_idx.map(|idx| {
                let rect = tab
                    .visible_blocks
                    .iter()
                    .copied()
                    .find(|r| r.block_idx == idx)
                    .unwrap_or(VisibleBlockRect {
                        block_idx: idx,
                        block_type: folio_core::BlockType::Transclusion,
                        x: 48.0,
                        y: DOCUMENT_TOP_PADDING_PX,
                        width: self.typo.measure_px,
                        height: 80.0,
                        content_indent_x: 0.0,
                        content_top_pad_y: 0.0,
                        grip_y: DOCUMENT_TOP_PADDING_PX + 6.0,
                    });
                (pane_id, HoveredBlock::bottom(rect))
            });
        }
    }

    /// Renders `pane_id` and syncs visible block & transclusion geometry for headless tests.
    pub fn render_pane_frame_for_tests(
        &mut self,
        pane_id: PaneId,
        viewport_w: f32,
        viewport_h: f32,
    ) -> Option<crate::render_list::PreparedDocumentFrame> {
        let frame = self.render_pane_frame(pane_id, viewport_w, viewport_h)?;
        if let Some(entry) = self.workspace.active_tab_of(pane_id)
            && let Some(tab) = self.tab_models.get_mut(&entry.tab_id)
        {
            tab.last_viewport_width = viewport_w;
            tab.last_viewport_height = viewport_h;
            tab.visible_blocks = Arc::from(frame.block_rects.clone());
            tab.visible_transclusions = Arc::from(frame.transclusion_rects.clone());
        }
        Some(frame)
    }

    pub(super) fn tab_fallback_column_metrics(
        &self,
        tab: &crate::doc_widget::LiveTabModel,
    ) -> (f32, f32, f64) {
        let vp_w = tab.last_viewport_width.max(320.0);
        let measure = self.typo.measure_px.min((vp_w - 96.0).max(240.0));
        let margin_x = ((vp_w - measure) * 0.5).max(48.0);
        (measure, margin_x, f64::from(DOCUMENT_TOP_PADDING_PX))
    }

    pub(super) fn tab_fallback_visible_range(
        &self,
        doc: &DocumentBuffer,
        tab: &crate::doc_widget::LiveTabModel,
        top_pad: f64,
    ) -> (f64, Range<usize>) {
        let vp_h = tab.last_viewport_height.max(240.0);
        let max_scroll = (doc.total_height() - f64::from(vp_h) + 200.0).max(0.0);
        let scroll_y = tab.scroll_y.clamp(0.0, max_scroll);
        let doc_top = (scroll_y - top_pad).max(0.0);
        let vis = doc.visible_blocks(doc_top, f64::from(vp_h) + 180.0);
        (scroll_y, vis)
    }

    /// Returns visible transclusion rectangles for `tab`, recomputing lightweight fallback geometry
    /// if the tab hasn't completed its first draw yet.
    pub(super) fn visible_transclusions_for_tab(
        &self,
        tab: &crate::doc_widget::LiveTabModel,
    ) -> Vec<VisibleTransclusionRect> {
        if !tab.visible_transclusions.is_empty() {
            return tab.visible_transclusions.to_vec();
        }
        tab.doc.read(|doc| {
            if doc.transclusions().is_empty() {
                return Vec::new();
            }
            let (measure, margin_x, top_pad) = self.tab_fallback_column_metrics(tab);
            let (scroll_y, vis) = self.tab_fallback_visible_range(doc, tab, top_pad);
            let mut out = Vec::new();
            let mut seen_tids: HashSet<u64> = HashSet::new();
            for idx in vis {
                let Some(tid) = doc.block(idx).transclusion_id else {
                    continue;
                };
                if !seen_tids.insert(tid) {
                    continue;
                }
                let Some(slot) = doc.transclusion_slot(tid) else {
                    continue;
                };
                let span = doc
                    .transclusion_span_at(idx)
                    .map_or(idx..idx + 1, |(_, r)| r);
                let top_y = (doc.block_y_offset(span.start) + top_pad - scroll_y) as f32;
                let last_idx = span.end.saturating_sub(1);
                let bot_y = (doc.block_y_offset(last_idx)
                    + f64::from(doc.block(last_idx).height())
                    + top_pad
                    - scroll_y) as f32;
                let needs_attention = !matches!(slot.state, TransclusionSlotState::Resolved { .. });
                out.push(VisibleTransclusionRect {
                    block_idx: span.start,
                    span_end: span.end,
                    target: slot.target.clone(),
                    needs_attention,
                    x: margin_x - 10.0,
                    y: top_y - 4.0,
                    width: measure + 20.0,
                    height: (bot_y - top_y).max(64.0) + 6.0,
                });
            }
            out
        })
    }
}

fn collect_referenced_transclusion_paths(
    open: &super::OpenDocument,
    out: &mut HashSet<PathBuf>,
) {
    let base_dir = open
        .path
        .as_deref()
        .and_then(Path::parent)
        .map(Path::to_path_buf);
    open.doc.read(|buf| {
        for slot in buf.transclusions().values() {
            let trimmed = slot.target.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(resolved) = resolve_transclusion_path(trimmed, base_dir.as_deref()) {
                out.insert(canonical_transclusion_key(&resolved));
            }
        }
    });
}
