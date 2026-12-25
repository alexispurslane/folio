//! Inline edit, formatting, drag-and-drop, IME, context-command, and chronological
//! Undo/Redo routing for resolved document transclusions.

use super::selection_toolbar::SelectionFormatAction;
use super::transclusion_ops::{
    TransclusionEditTarget, TransclusionRouteOutcome, TransclusionSelectionScope,
    classify_transclusion_selection,
};
use super::{FolioApp, Message};
use crate::workspace::{DocId, PaneId, TabId};
use folio_core::{
    DEFAULT_MAX_TRANSCLUSION_BLOCKS, DocPos, DocumentBuffer, EditOrigin, EditorCommand, KeyOutcome,
    KeyStroke, SharedDocument, TransclusionExpansion, TransclusionSlotState,
    resolve_transclusion_snapshot,
};
use iced::Task;
use std::ops::Range;

const CROSS_BOUNDARY_TOAST: &str = "Cannot edit across a transclusion boundary";

enum InlineEditScope {
    Parent,
    InsideSpan(Range<usize>),
    CrossBoundary,
}

fn resolved_transclusion_at(buf: &DocumentBuffer, block_idx: usize) -> Option<(u64, Range<usize>)> {
    let (tid, span) = buf.transclusion_span_at(block_idx)?;
    let slot = buf.transclusion_slot(tid)?;
    matches!(slot.state, TransclusionSlotState::Resolved { .. }).then_some((tid, span))
}

fn classify_inline_edit_scope(
    buf: &DocumentBuffer,
    cursor: DocPos,
    sel: Option<Range<DocPos>>,
) -> InlineEditScope {
    if let Some(r) = sel
        && r.start < r.end
    {
        let start_res = resolved_transclusion_at(buf, r.start.block);
        let end_res = resolved_transclusion_at(buf, r.end.block);
        return match (start_res, end_res) {
            (Some((s_tid, span)), Some((e_tid, _))) if s_tid == e_tid => {
                InlineEditScope::InsideSpan(span)
            }
            (None, None) => InlineEditScope::Parent,
            _ => InlineEditScope::CrossBoundary,
        };
    }
    match resolved_transclusion_at(buf, cursor.block) {
        Some((_, span)) => InlineEditScope::InsideSpan(span),
        None => InlineEditScope::Parent,
    }
}

fn map_parent_range_to_target(
    tbuf: &DocumentBuffer,
    span: &Range<usize>,
    sel: Option<&Range<DocPos>>,
) -> Option<Range<DocPos>> {
    let r = sel?;
    if r.start.block < span.start || r.end.block >= span.end {
        return None;
    }
    let meta_off = usize::from(tbuf.has_metadata_block());
    let s = tbuf.clamp_pos(DocPos::new(
        meta_off + (r.start.block - span.start),
        r.start.offset,
    ));
    let e = tbuf.clamp_pos(DocPos::new(
        meta_off + (r.end.block - span.start),
        r.end.offset,
    ));
    Some(s..e)
}

impl FolioApp {
    /// Executes `edit_fn` on the owning target document when `block_idx` sits inside a resolved
    /// transclusion span, mirrors updated blocks back into the parent's `BlockSumTree`, and marks
    /// both target and parent dirty while keeping undo/redo exclusively on the target.
    pub(super) fn route_transclusion_edit_at<F>(
        &mut self,
        pane_id: PaneId,
        block_idx: usize,
        byte_offset: usize,
        edit_fn: F,
    ) -> TransclusionRouteOutcome
    where
        F: FnOnce(&mut DocumentBuffer, DocPos) -> Option<(DocPos, Option<String>)>,
    {
        let target = match self.resolve_transclusion_edit_target(pane_id, block_idx) {
            Ok(Some(t)) => t,
            Ok(None) => return TransclusionRouteOutcome::NotTranscluded,
            Err(toast) => {
                self.status_toast = toast;
                return TransclusionRouteOutcome::Handled {
                    clipboard_write: None,
                };
            }
        };

        let cursor_before = self
            .workspace
            .active_tab_of(pane_id)
            .and_then(|t| self.tab_models.get(&t.tab_id))
            .map_or(DocPos::new(block_idx, byte_offset), |t| t.session.cursor);
        let rel_block = block_idx.saturating_sub(target.span.start);

        let mut rejected_nested = false;
        let mut clipboard_write = None;
        let mut live_meta_off = 0usize;
        let (mutated, new_target_cursor) =
            target.target_handle.doc.edit(EditOrigin::User, |tbuf| {
                let prev_ver = tbuf.version();
                let meta_off = usize::from(tbuf.has_metadata_block());
                let clamped = tbuf.clamp_pos(DocPos::new(meta_off + rel_block, byte_offset));
                let res = edit_fn(tbuf, clamped);
                if tbuf.transclusion_count() > 0 {
                    let _ = tbuf.undo();
                    rejected_nested = true;
                    return (false, None);
                }
                live_meta_off = usize::from(tbuf.has_metadata_block());
                let changed = tbuf.version() != prev_ver;
                let next_pos = res.map(|(p, clip)| {
                    clipboard_write = clip;
                    p
                });
                (changed, next_pos)
            });

        if rejected_nested {
            self.status_toast = "Nested transclusions are not allowed".into();
            return TransclusionRouteOutcome::Handled {
                clipboard_write: None,
            };
        }

        if mutated {
            self.mirror_transclusion_target_to_parent(
                pane_id,
                &target,
                new_target_cursor,
                Some(cursor_before),
            );
        } else if let Some(p) = new_target_cursor {
            let rel_b = p.block.saturating_sub(live_meta_off);
            self.set_pane_cursor_after_transclusion_op(
                pane_id,
                DocPos::new(target.span.start + rel_b, p.offset),
            );
        }

        TransclusionRouteOutcome::Handled { clipboard_write }
    }

    fn set_pane_cursor_after_transclusion_op(&mut self, pane_id: PaneId, cur: DocPos) {
        if let Some(tab_id) = self.workspace.active_tab_of(pane_id).map(|t| t.tab_id)
            && let Some(tab) = self.tab_models.get_mut(&tab_id)
        {
            let doc_handle = tab.doc.clone();
            doc_handle.read(|b| {
                tab.session.cursor = b.clamp_pos(cur);
                tab.scroll_caret_into_view(b);
            });
            tab.session.clear_selection();
            tab.selected_blocks.clear();
            tab.images_layout_epoch = tab.images_layout_epoch.wrapping_add(1);
        }
    }

    fn mirror_transclusion_target_to_parent(
        &mut self,
        pane_id: PaneId,
        target: &TransclusionEditTarget,
        new_target_cursor: Option<DocPos>,
        record_undo_cursor_before: Option<DocPos>,
    ) {
        let tsnap = target.target_handle.doc.snapshot();
        let has_meta = tsnap.has_metadata_block();
        let (blocks, truncated) = match resolve_transclusion_snapshot(
            &target.target_str,
            &tsnap,
            DEFAULT_MAX_TRANSCLUSION_BLOCKS,
        ) {
            TransclusionExpansion::Resolved {
                blocks,
                truncated_blocks,
            } => (blocks, truncated_blocks),
            TransclusionExpansion::Status(_) => (Vec::new(), 0),
        };
        let next_parent_cur = new_target_cursor.map(|p| {
            let rel_b = p.block.saturating_sub(usize::from(has_meta));
            DocPos::new(target.span.start + rel_b, p.offset)
        });
        target.parent_doc.edit(EditOrigin::User, |pbuf| {
            pbuf.replace_transclusion_span_from_parent_edit(
                target.tid,
                blocks,
                TransclusionSlotState::Resolved {
                    truncated_blocks: truncated,
                },
                true,
            );
            if let Some(cursor_before) = record_undo_cursor_before {
                pbuf.record_transclusion_edit_undo(
                    target.tid,
                    target.target_str.clone(),
                    cursor_before,
                    next_parent_cur.unwrap_or(cursor_before),
                );
            }
        });
        if let Some(open_tid) = target.target_handle.open_doc_id {
            self.clamp_tabs_for_doc(open_tid);
            self.mark_document_dirty(open_tid);
        } else if let Some(bg) = self
            .transclusion_targets
            .get_mut(&target.target_handle.canon_path)
        {
            bg.dirty = true;
        }
        self.mark_document_dirty(target.parent_doc_id);
        if let Some(cur) = next_parent_cur {
            self.set_pane_cursor_after_transclusion_op(pane_id, cur);
        }
    }

    fn clamp_tabs_for_doc(&mut self, doc_id: DocId) {
        for tab in self.tab_models.values_mut() {
            if tab.doc_id != doc_id.0 {
                continue;
            }
            let (clamped, count) = tab
                .doc
                .read(|b| (b.clamp_pos(tab.session.cursor), b.block_count()));
            tab.session.cursor = clamped;
            tab.session.clear_selection();
            tab.selected_blocks.retain(|&idx| idx < count);
            tab.images_layout_epoch = tab.images_layout_epoch.wrapping_add(1);
        }
    }

    fn push_text_to_pane_kill_ring(&mut self, pane_id: PaneId, text: &str) {
        if text.is_empty() {
            return;
        }
        if let Some(tab_id) = self.workspace.active_tab_of(pane_id).map(|t| t.tab_id)
            && let Some(tab) = self.tab_models.get_mut(&tab_id)
        {
            tab.session.kill_ring.push(text.to_owned(), false, false);
        }
    }

    /// Routes a block drag-and-drop move to the target document when dragging a strict subset of
    /// blocks inside one resolved transclusion span. Returns `None` when the parent handles it.
    pub(super) fn try_route_block_drag_to_transclusion(
        &mut self,
        pane_id: PaneId,
        drag_indices: &[usize],
        drop_gap: usize,
    ) -> Option<bool> {
        let tab_id = self.workspace.active_tab_of(pane_id)?.tab_id;
        let span = self.tab_models.get(&tab_id)?.doc.read(|buf| {
            match classify_transclusion_selection(buf, drag_indices, true) {
                TransclusionSelectionScope::InsideTarget { span } => Some(span),
                TransclusionSelectionScope::Parent => None,
            }
        })?;
        if drop_gap < span.start || drop_gap > span.end {
            return Some(false);
        }
        let mut sorted: Vec<usize> = drag_indices.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        let first = *sorted.first()?;
        let outcome = self.route_transclusion_edit_at(pane_id, first, 0, |tbuf, tpos| {
            let meta_off = usize::from(tbuf.has_metadata_block());
            let t_gap = meta_off + (drop_gap - span.start);
            if sorted.len() == 1 {
                let t_from = meta_off + (first - span.start);
                if t_gap == t_from || t_gap == t_from + 1 {
                    return None;
                }
                let to = t_gap.saturating_sub(usize::from(t_gap > t_from + 1));
                let out = tbuf.move_block(t_from, to, tpos);
                return Some((out.new_cursor, None));
            }
            let t_indices: Vec<usize> = sorted
                .iter()
                .map(|&i| meta_off + (i - span.start))
                .collect();
            let out = tbuf.move_blocks(&t_indices, t_gap, tpos);
            Some((out.new_cursor, None))
        });
        match outcome {
            TransclusionRouteOutcome::NotTranscluded => None,
            TransclusionRouteOutcome::Handled { .. } => Some(true),
        }
    }

    /// Routes a Block Menu or multi-block action (Delete, Duplicate, Convert) to the target
    /// document when `targets` belong inside one resolved transclusion span.
    pub(super) fn try_route_block_menu_op_to_transclusion<F>(
        &mut self,
        pane_id: PaneId,
        targets: &[usize],
        allow_full_span_parent: bool,
        op: F,
    ) -> bool
    where
        F: FnOnce(&mut DocumentBuffer, &[usize], DocPos) -> DocPos,
    {
        let Some(tab_id) = self.workspace.active_tab_of(pane_id).map(|t| t.tab_id) else {
            return false;
        };
        let Some(span) = self.tab_models.get(&tab_id).and_then(|tab| {
            tab.doc.read(|buf| {
                match classify_transclusion_selection(buf, targets, allow_full_span_parent) {
                    TransclusionSelectionScope::InsideTarget { span } => Some(span),
                    TransclusionSelectionScope::Parent => None,
                }
            })
        }) else {
            return false;
        };
        let mut sorted: Vec<usize> = targets.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        let Some(&first) = sorted.first() else {
            return false;
        };
        let outcome = self.route_transclusion_edit_at(pane_id, first, 0, |tbuf, tpos| {
            let meta_off = usize::from(tbuf.has_metadata_block());
            let t_indices: Vec<usize> = sorted
                .iter()
                .map(|&i| meta_off + (i - span.start))
                .collect();
            let next = op(tbuf, &t_indices, tpos);
            Some((next, None))
        });
        matches!(outcome, TransclusionRouteOutcome::Handled { .. })
    }

    fn capture_transcluded_blocks_for_clipboard(
        &mut self,
        tab_id: TabId,
        indices: &[usize],
    ) -> Option<String> {
        let (blocks, md) = self.tab_models.get(&tab_id)?.doc.read(|doc| {
            let captured: Vec<_> = indices
                .iter()
                .copied()
                .filter(|&i| i < doc.block_count())
                .map(|i| &doc.block(i).data)
                .filter(|data| {
                    !matches!(
                        data,
                        folio_core::BlockData::DocumentMetadata(_)
                            | folio_core::BlockData::BibliographyEntry { .. }
                            | folio_core::BlockData::Transclusion { .. }
                    )
                })
                .cloned()
                .collect();
            (captured, blocks_indices_to_markdown(doc, indices))
        });
        if !blocks.is_empty() {
            self.clipboard.record_blocks_copy(blocks, md.clone());
        }
        Some(md)
    }

    fn delete_or_cut_selected_blocks_in_transclusion(
        &mut self,
        pane_id: PaneId,
        tab_id: TabId,
        is_cut: bool,
    ) -> Option<Task<Message>> {
        let (indices, span) = {
            let tab = self.tab_models.get(&tab_id)?;
            if tab.selected_blocks.is_empty() {
                return None;
            }
            let indices: Vec<usize> = tab.selected_blocks.iter().copied().collect();
            let span = tab.doc.read(|buf| {
                match classify_transclusion_selection(buf, &indices, true) {
                    TransclusionSelectionScope::InsideTarget { span } => Some(span),
                    TransclusionSelectionScope::Parent => None,
                }
            })?;
            (indices, span)
        };
        let cut_md = is_cut
            .then(|| self.capture_transcluded_blocks_for_clipboard(tab_id, &indices))
            .flatten();
        let first = *indices.first()?;
        let route = self.route_transclusion_edit_at(pane_id, first, 0, |tbuf, tpos| {
            let meta_off = usize::from(tbuf.has_metadata_block());
            let t_indices: Vec<usize> = indices
                .iter()
                .map(|&i| meta_off + (i - span.start))
                .collect();
            let out = tbuf.delete_blocks(&t_indices, tpos);
            Some((out.new_cursor, cut_md))
        });
        match route {
            TransclusionRouteOutcome::NotTranscluded => None,
            TransclusionRouteOutcome::Handled { clipboard_write } => {
                self.input.active_prefix = None;
                Some(clipboard_write.map_or_else(Task::none, iced::clipboard::write))
            }
        }
    }

    fn try_route_selected_blocks_keystroke_to_transclusion(
        &mut self,
        pane_id: PaneId,
        tab_id: TabId,
        stroke: KeyStroke,
    ) -> Option<Task<Message>> {
        let outcome = {
            let tab = self.tab_models.get(&tab_id)?;
            let mut probe = tab.keymap.clone();
            probe.dispatch(stroke)
        };
        let is_cut = matches!(outcome, KeyOutcome::Command(EditorCommand::KillRegion));
        let is_delete = matches!(
            outcome,
            KeyOutcome::Command(
                EditorCommand::DeleteBackwardChar | EditorCommand::DeleteForwardChar
            )
        );
        if !is_delete && !is_cut {
            return None;
        }
        let task = self.delete_or_cut_selected_blocks_in_transclusion(pane_id, tab_id, is_cut)?;
        if let Some(tab) = self.tab_models.get_mut(&tab_id) {
            let _ = tab.keymap.dispatch(stroke);
        }
        Some(task)
    }

    /// Executes any pending delegated transclusion Undo/Redo step at the head of `pane_id`'s
    /// parent undo timeline so parent Undo/Redo interleaves chronologically with child edits.
    /// Returns `true` when handled (or blocked by unsaved external target edits), or `false`
    /// when the next step is a native parent edit that should run through normal Undo/Redo.
    pub(super) fn execute_transclusion_undo_or_redo(
        &mut self,
        pane_id: PaneId,
        is_redo: bool,
    ) -> bool {
        let Some((_, tab_id)) = self.active_tab_ids(pane_id) else {
            return false;
        };
        let Some(parent_doc) = self.tab_models.get(&tab_id).map(|t| t.doc.clone()) else {
            return false;
        };

        loop {
            let Some(step) = peek_transclusion_undo_step(&parent_doc, is_redo) else {
                return false;
            };
            let span_start = parent_doc.read(|pbuf| {
                let slot = pbuf.transclusion_slot(step.tid)?;
                (slot.target == step.target)
                    .then(|| pbuf.transclusion_span(step.tid).map(|r| r.start))
                    .flatten()
            });
            let Some(span_start) = span_start else {
                advance_doc_undo_step(&parent_doc, is_redo);
                continue;
            };
            let target = match self.resolve_transclusion_edit_target(pane_id, span_start) {
                Ok(Some(t)) => t,
                Ok(None) => {
                    advance_doc_undo_step(&parent_doc, is_redo);
                    continue;
                }
                Err(toast) => {
                    self.status_toast = toast;
                    return true;
                }
            };
            let target_out = advance_doc_undo_step(&target.target_handle.doc, !step.run_target_undo);
            advance_doc_undo_step(&parent_doc, is_redo);
            let Some(out) = target_out else {
                continue;
            };
            self.mirror_transclusion_target_to_parent(pane_id, &target, Some(out.new_cursor), None);
            return true;
        }
    }

    /// Routes mutating keyboard input inside a resolved transclusion through the target document.
    /// Navigation and non-mutating commands return `None` and run normally on the parent surface.
    pub(super) fn try_route_keystroke_to_transclusion(
        &mut self,
        pane_id: PaneId,
        stroke: KeyStroke,
        external_clipboard: Option<String>,
    ) -> Option<Task<Message>> {
        let tab_id = self.workspace.active_tab_of(pane_id)?.tab_id;
        let (cursor, sel, scope, has_block_sel, fallback_yank, outcome) = {
            let tab = self.tab_models.get(&tab_id)?;
            if tab.session.isearch.is_some() {
                return None;
            }
            let mut probe = tab.keymap.clone();
            let outcome = probe.dispatch(stroke);
            let cur = tab.session.cursor;
            let sel = tab.session.selection();
            let scope = tab
                .doc
                .read(|buf| classify_inline_edit_scope(buf, cur, sel.clone()));
            (
                cur,
                sel,
                scope,
                !tab.selected_blocks.is_empty(),
                tab.session.kill_ring.current().map(str::to_owned),
                outcome,
            )
        };
        if matches!(
            outcome,
            KeyOutcome::Command(EditorCommand::Undo | EditorCommand::Redo)
        ) {
            let is_redo = matches!(outcome, KeyOutcome::Command(EditorCommand::Redo));
            if self.execute_transclusion_undo_or_redo(pane_id, is_redo) {
                if let Some(tab) = self.tab_models.get_mut(&tab_id) {
                    let _ = tab.keymap.dispatch(stroke);
                }
                self.input.active_prefix = None;
                return Some(Task::none());
            }
            return None;
        }
        if has_block_sel {
            return self.try_route_selected_blocks_keystroke_to_transclusion(pane_id, tab_id, stroke);
        }
        if !is_transclusion_mutating_outcome(&outcome) {
            return None;
        }
        let span = match scope {
            InlineEditScope::Parent => return None,
            InlineEditScope::CrossBoundary => {
                if let Some(tab) = self.tab_models.get_mut(&tab_id) {
                    let _ = tab.keymap.dispatch(stroke);
                }
                self.input.active_prefix = None;
                self.status_toast = CROSS_BOUNDARY_TOAST.into();
                return Some(Task::none());
            }
            InlineEditScope::InsideSpan(span) => span,
        };
        if let Some(tab) = self.tab_models.get_mut(&tab_id) {
            let _ = tab.keymap.dispatch(stroke);
        }
        let smart_quotes = self.settings.writing.smart_quotes;
        let yank_text = external_clipboard.or(fallback_yank);
        let anchor = sel.as_ref().map_or(cursor, |r| r.end);
        let route =
            self.route_transclusion_edit_at(pane_id, anchor.block, anchor.offset, |tbuf, tpos| {
                let tsel = map_parent_range_to_target(tbuf, &span, sel.as_ref());
                apply_outcome_to_target_doc(tbuf, (tpos, tsel), &outcome, smart_quotes, yank_text)
            });

        match route {
            TransclusionRouteOutcome::NotTranscluded => None,
            TransclusionRouteOutcome::Handled { clipboard_write } => {
                self.input.active_prefix = None;
                self.arm_focus_veil_if_eligible();
                if let Some(text) = clipboard_write {
                    self.push_text_to_pane_kill_ring(pane_id, &text);
                    self.clipboard.record_text_copy(&text);
                    Some(iced::clipboard::write(text))
                } else {
                    Some(Task::none())
                }
            }
        }
    }

    fn active_inline_edit_scope(
        &self,
        pane_id: PaneId,
    ) -> Option<(TabId, DocPos, Option<Range<DocPos>>, InlineEditScope)> {
        let tab_id = self.workspace.active_tab_of(pane_id)?.tab_id;
        let tab = self.tab_models.get(&tab_id)?;
        let cur = tab.session.cursor;
        let sel = tab.session.selection();
        let scope = tab
            .doc
            .read(|buf| classify_inline_edit_scope(buf, cur, sel.clone()));
        Some((tab_id, cur, sel, scope))
    }

    /// Routes Undo, Redo, and Cut context commands into transcluded targets when applicable.
    pub(super) fn try_route_context_command_to_transclusion(
        &mut self,
        cmd: EditorCommand,
    ) -> Option<Task<Message>> {
        let pane_id = self.workspace.focused_pane;
        match cmd {
            EditorCommand::Undo | EditorCommand::Redo => {
                let is_redo = matches!(cmd, EditorCommand::Redo);
                if self.execute_transclusion_undo_or_redo(pane_id, is_redo) {
                    self.dismiss_pane_popups();
                    self.mark_editor_focused();
                    return Some(Task::none());
                }
                None
            }
            EditorCommand::KillRegion => {
                let (tab_id, cursor, sel, scope) = self.active_inline_edit_scope(pane_id)?;
                if let Some(task) =
                    self.delete_or_cut_selected_blocks_in_transclusion(pane_id, tab_id, true)
                {
                    self.dismiss_pane_popups();
                    self.mark_editor_focused();
                    return Some(task);
                }
                let span = match scope {
                    InlineEditScope::Parent => return None,
                    InlineEditScope::CrossBoundary => {
                        self.dismiss_pane_popups();
                        self.mark_editor_focused();
                        self.status_toast = CROSS_BOUNDARY_TOAST.into();
                        return Some(Task::none());
                    }
                    InlineEditScope::InsideSpan(span) => span,
                };
                self.dismiss_pane_popups();
                self.mark_editor_focused();
                let anchor = sel.as_ref().map_or(cursor, |r| r.end);
                let route = self.route_transclusion_edit_at(
                    pane_id,
                    anchor.block,
                    anchor.offset,
                    |tbuf, tpos| {
                        let tsel = map_parent_range_to_target(tbuf, &span, sel.as_ref());
                        apply_outcome_to_target_doc(
                            tbuf,
                            (tpos, tsel),
                            &KeyOutcome::Command(EditorCommand::KillRegion),
                            false,
                            None,
                        )
                    },
                );
                match route {
                    TransclusionRouteOutcome::NotTranscluded => None,
                    TransclusionRouteOutcome::Handled { clipboard_write } => {
                        if let Some(text) = clipboard_write {
                            self.push_text_to_pane_kill_ring(pane_id, &text);
                            self.clipboard.record_text_copy(&text);
                            Some(iced::clipboard::write(text))
                        } else {
                            Some(Task::none())
                        }
                    }
                }
            }
            _ => None,
        }
    }

    /// Routes literal text insertion (Paste, IME commit, Unicode picker, Kill-ring pick) into the
    /// owning target when the cursor or selection sits inside a resolved transclusion.
    pub(super) fn try_route_literal_insert_to_transclusion(
        &mut self,
        pane_id: PaneId,
        text: &str,
    ) -> Option<Task<Message>> {
        let (_, cursor, sel, scope) = self.active_inline_edit_scope(pane_id)?;
        let span = match scope {
            InlineEditScope::Parent => return None,
            InlineEditScope::CrossBoundary => {
                self.status_toast = CROSS_BOUNDARY_TOAST.into();
                return Some(Task::none());
            }
            InlineEditScope::InsideSpan(span) => span,
        };
        if text.is_empty() {
            return Some(Task::none());
        }
        let anchor = sel.as_ref().map_or(cursor, |r| r.end);
        let route =
            self.route_transclusion_edit_at(pane_id, anchor.block, anchor.offset, |tbuf, tpos| {
                let range =
                    map_parent_range_to_target(tbuf, &span, sel.as_ref()).unwrap_or(tpos..tpos);
                let out = tbuf.replace_range(range, text, tpos);
                Some((out.new_cursor, None))
            });
        match route {
            TransclusionRouteOutcome::NotTranscluded => None,
            TransclusionRouteOutcome::Handled { .. } => {
                self.arm_focus_veil_if_eligible();
                Some(Task::none())
            }
        }
    }

    /// Routes clipboard paste into the owning target when the cursor sits inside a resolved
    /// transclusion (falling back to the tab's kill ring when the OS clipboard is empty).
    pub(super) fn try_route_paste_to_transclusion(
        &mut self,
        clip: Option<String>,
    ) -> Option<Task<Message>> {
        let pane_id = self.workspace.focused_pane;
        let tab_id = self.workspace.active_tab_of(pane_id)?.tab_id;
        let text = clip.filter(|s| !s.is_empty()).or_else(|| {
            self.tab_models
                .get(&tab_id)?
                .session
                .kill_ring
                .current()
                .map(str::to_owned)
        })?;
        self.try_route_literal_insert_to_transclusion(pane_id, &text)
    }

    /// Routes IME surrounding-text replacement into the owning target when the cursor or
    /// intra-block selection sits inside a resolved transclusion.
    pub(super) fn try_route_ime_replace_surrounding_to_transclusion(
        &mut self,
        pane_id: PaneId,
        delete_before_chars: usize,
        delete_after_chars: usize,
        text: &str,
    ) -> Option<Task<Message>> {
        let (tab_id, cur, sel, scope) = self.active_inline_edit_scope(pane_id)?;
        let span = match scope {
            InlineEditScope::Parent => return None,
            InlineEditScope::CrossBoundary => {
                self.status_toast = CROSS_BOUNDARY_TOAST.into();
                return Some(Task::none());
            }
            InlineEditScope::InsideSpan(span) => span,
        };
        if let Some(tab) = self.tab_models.get_mut(&tab_id) {
            tab.ime_preedit = None;
            tab.touch_selection_active = false;
        }
        let route = self.route_transclusion_edit_at(pane_id, cur.block, cur.offset, |tbuf, tpos| {
            let block_range = map_parent_range_to_target(tbuf, &span, sel.as_ref())
                .unwrap_or(tpos..tpos);
            let del_range = crate::doc_widget::compute_surrounding_delete_range(
                tbuf,
                block_range,
                delete_before_chars,
                delete_after_chars,
            )?;
            if del_range.start == del_range.end && text.is_empty() {
                return Some((tpos, None));
            }
            let out = tbuf.replace_range(del_range, text, tpos);
            Some((out.new_cursor, None))
        });
        match route {
            TransclusionRouteOutcome::NotTranscluded => None,
            TransclusionRouteOutcome::Handled { .. } => Some(Task::none()),
        }
    }

    /// Routes IME commit text into the owning target when the cursor sits inside a resolved
    /// transclusion, clearing any active preedit string on the parent tab.
    pub(super) fn try_route_ime_commit_to_transclusion(
        &mut self,
        pane_id: PaneId,
        text: &str,
    ) -> Option<Task<Message>> {
        let task = self.try_route_literal_insert_to_transclusion(pane_id, text)?;
        if let Some(tab_id) = self.workspace.active_tab_of(pane_id).map(|t| t.tab_id)
            && let Some(tab) = self.tab_models.get_mut(&tab_id)
        {
            tab.ime_preedit = None;
        }
        Some(task)
    }

    /// Routes Kill-Ring picker selection into the owning target when the cursor sits inside a
    /// resolved transclusion.
    pub(super) fn try_route_kill_ring_pick_to_transclusion(
        &mut self,
        pane_id: PaneId,
        ring_index: usize,
    ) -> Option<Task<Message>> {
        let (tab_id, _, _, scope) = self.active_inline_edit_scope(pane_id)?;
        match scope {
            InlineEditScope::Parent => None,
            InlineEditScope::CrossBoundary => {
                self.status_toast = CROSS_BOUNDARY_TOAST.into();
                Some(Task::none())
            }
            InlineEditScope::InsideSpan(_) => {
                let text = self
                    .tab_models
                    .get_mut(&tab_id)?
                    .session
                    .kill_ring
                    .promote_to_front(ring_index)
                    .map(str::to_owned)?;
                self.try_route_literal_insert_to_transclusion(pane_id, &text)
            }
        }
    }

    /// Routes Tab word-ghost acceptance into the owning target when the active prediction sits
    /// inside a resolved transclusion.
    pub(super) fn try_route_word_ghost_to_transclusion(
        &mut self,
        pane_id: PaneId,
    ) -> Option<Task<Message>> {
        let tab_id = self.workspace.active_tab_of(pane_id)?.tab_id;
        let (ghost, span) = {
            let tab = self.tab_models.get(&tab_id)?;
            let ghost = tab.active_word_ghost.clone()?;
            if tab.session.selection().is_some()
                || tab.session.cursor != DocPos::new(ghost.block, ghost.word_raw_range.end)
            {
                return None;
            }
            let (_, span) = tab
                .doc
                .read(|buf| resolved_transclusion_at(buf, ghost.block))?;
            (ghost, span)
        };
        if let Some(tab) = self.tab_models.get_mut(&tab_id) {
            tab.active_word_ghost = None;
        }
        let parent_range = DocPos::new(ghost.block, ghost.word_raw_range.start)
            ..DocPos::new(ghost.block, ghost.word_raw_range.end);
        let route = self.route_transclusion_edit_at(
            pane_id,
            ghost.block,
            ghost.word_raw_range.end,
            |tbuf, tpos| {
                let range = map_parent_range_to_target(tbuf, &span, Some(&parent_range))?;
                if tbuf
                    .block_text(range.start.block)
                    .get(range.start.offset..range.end.offset)
                    != Some(ghost.typed.as_str())
                {
                    return None;
                }
                let out = tbuf.replace_range(range, &ghost.replacement, tpos);
                Some((out.new_cursor, None))
            },
        );
        match route {
            TransclusionRouteOutcome::NotTranscluded => None,
            TransclusionRouteOutcome::Handled { .. } => Some(Task::none()),
        }
    }

    /// Routes floating selection-toolbar formatting (`Toggle`, `ApplyLink`, `RemoveLink`) into the
    /// owning target when the selected text sits inside a resolved transclusion, preserving the
    /// formatted selection range on the parent tab.
    pub(super) fn try_route_selection_format_to_transclusion(
        &mut self,
        pane_id: PaneId,
        action: &SelectionFormatAction,
        link_url: Option<&str>,
    ) -> Option<Task<Message>> {
        let tab_id = self.workspace.active_tab_of(pane_id)?.tab_id;
        let (sel, span) = {
            let tab = self.tab_models.get(&tab_id)?;
            let sel = tab.session.selection()?;
            match tab
                .doc
                .read(|buf| classify_inline_edit_scope(buf, tab.session.cursor, Some(sel.clone())))
            {
                InlineEditScope::InsideSpan(span) => (sel, span),
                InlineEditScope::CrossBoundary => {
                    self.status_toast = CROSS_BOUNDARY_TOAST.into();
                    return Some(Task::none());
                }
                InlineEditScope::Parent => return None,
            }
        };
        let mut updated_parent_sel: Option<Range<DocPos>> = None;
        let route = self.route_transclusion_edit_at(
            pane_id,
            sel.end.block,
            sel.end.offset,
            |tbuf, tpos| {
                let tsel = map_parent_range_to_target(tbuf, &span, Some(&sel))?;
                let meta_off = usize::from(tbuf.has_metadata_block());
                let new_tsel = match action {
                    SelectionFormatAction::Toggle(kind) => {
                        tbuf.toggle_inline_format(tsel, *kind, tpos).1
                    }
                    SelectionFormatAction::ApplyLink => {
                        tbuf.apply_inline_link(tsel, link_url.unwrap_or(""), tpos).1
                    }
                    SelectionFormatAction::RemoveLink => {
                        tbuf.apply_inline_link(tsel, "", tpos).1
                    }
                    _ => return None,
                };
                let p_start = DocPos::new(
                    span.start + new_tsel.start.block.saturating_sub(meta_off),
                    new_tsel.start.offset,
                );
                let p_end = DocPos::new(
                    span.start + new_tsel.end.block.saturating_sub(meta_off),
                    new_tsel.end.offset,
                );
                updated_parent_sel = Some(p_start..p_end);
                Some((new_tsel.end, None))
            },
        );
        match route {
            TransclusionRouteOutcome::NotTranscluded => None,
            TransclusionRouteOutcome::Handled { .. } => {
                if let Some(new_sel) = updated_parent_sel
                    && let Some(tab) = self.tab_models.get_mut(&tab_id)
                {
                    let (s, e) = tab
                        .doc
                        .read(|b| (b.clamp_pos(new_sel.start), b.clamp_pos(new_sel.end)));
                    tab.session.mark = Some(s);
                    tab.session.cursor = e;
                    tab.session.reset_kill_yank_chain();
                }
                Some(Task::none())
            }
        }
    }
}

fn peek_transclusion_undo_step(
    doc: &SharedDocument,
    is_redo: bool,
) -> Option<folio_core::TransclusionUndoStep> {
    doc.read(|pbuf| {
        if is_redo {
            pbuf.peek_next_redo_transclusion()
        } else {
            pbuf.peek_next_undo_transclusion()
        }
    })
}

fn advance_doc_undo_step(doc: &SharedDocument, is_redo: bool) -> Option<folio_core::EditOutcome> {
    doc.edit(EditOrigin::User, |buf| {
        if is_redo { buf.redo() } else { buf.undo() }
    })
}

fn blocks_indices_to_markdown(doc: &DocumentBuffer, indices: &[usize]) -> String {
    indices
        .iter()
        .filter(|&&i| i < doc.block_count())
        .map(|&i| doc.block(i).data.to_markdown(doc.numbered_ordinal(i)))
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn is_transclusion_mutating_outcome(outcome: &KeyOutcome) -> bool {
    match outcome {
        KeyOutcome::InsertText(_) => true,
        KeyOutcome::Command(EditorCommand::Undo | EditorCommand::Redo) => false,
        KeyOutcome::Command(cmd) => crate::doc_widget::is_buffer_mutating_command(*cmd),
        _ => false,
    }
}

fn apply_outcome_to_target_doc(
    doc: &mut DocumentBuffer,
    pos_and_sel: (DocPos, Option<Range<DocPos>>),
    outcome: &KeyOutcome,
    smart_quotes: bool,
    external_clipboard: Option<String>,
) -> Option<(DocPos, Option<String>)> {
    let (pos, sel) = pos_and_sel;
    let mut session = folio_core::EditorSession::new();
    session.cursor = pos;
    if let Some(ref r) = sel {
        session.mark = Some(r.start);
        session.cursor = r.end;
    }
    match outcome {
        KeyOutcome::InsertText(s) => {
            session.insert_typed_text(doc, s, smart_quotes);
            Some((session.cursor, None))
        }
        KeyOutcome::Command(EditorCommand::Undo) => {
            let out = doc.undo()?;
            Some((out.new_cursor, None))
        }
        KeyOutcome::Command(EditorCommand::Redo) => {
            let out = doc.redo()?;
            Some((out.new_cursor, None))
        }
        KeyOutcome::Command(EditorCommand::Yank) => {
            let text = external_clipboard?;
            let range = sel.unwrap_or(pos..pos);
            let out = doc.replace_range(range, &text, pos);
            Some((out.new_cursor, None))
        }
        KeyOutcome::Command(cmd) => {
            if *cmd == EditorCommand::DeleteForwardChar
                && sel.is_none()
                && pos.offset >= doc.block_text_len(pos.block)
                && pos.block + 1 < doc.block_count()
                && (matches!(
                    doc.block(pos.block + 1).data,
                    folio_core::BlockData::BibliographyEntry { .. }
                ) || folio_core::is_managed_bibliography_heading(doc, pos.block + 1))
            {
                return Some((pos, None));
            }
            let eff = session.execute(doc, *cmd);
            let clip = match eff {
                folio_core::CommandEffect::CopiedToClipboard(s) => Some(s),
                _ => None,
            };
            Some((session.cursor, clip))
        }
        _ => None,
    }
}
