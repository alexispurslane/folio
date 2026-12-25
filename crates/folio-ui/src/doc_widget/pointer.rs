//! Pointer, wheel-scroll, and IME mutation helpers executed exclusively from `FolioApp::update`.

use super::geometry::{
    HitTestPoint, check_trigger, compute_selection_handle_endpoints_in_tab, find_hovered_link,
    hit_test_pos_in_tab, hit_test_word_ghost,
};
use super::keystroke::DocumentMutationInfo;
use super::touch::SelectionHandleKind;
use super::{
    DocumentImeEvent, LiveTabModel, PendingCanvasClick, SelectionDragMode, SharedRenderServices,
};
use crate::app::AutocompleteTrigger;
use folio_core::{BlockData, DocPos, DocumentBuffer, EditOrigin, word_range_at};
use folio_typo::{Rect, TypographyConfig};
use iced::mouse;
use std::ops::Range;
use crate::platform::{Duration, Instant};

/// Read-only application context passed when applying pointer or IME events to a `LiveTabModel`.
pub(crate) struct PointerEnv<'a> {
    pub(crate) services: &'a SharedRenderServices,
    pub(crate) typo: &'a TypographyConfig,
    pub(crate) spellcheck_enabled: bool,
    pub(crate) autocomplete_open: bool,
    pub(crate) typewriter_scroll: bool,
}

/// Controls whether a single-block full-text selection promotes to whole-block mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockPromotionScope {
    /// Desktop mouse drag, desktop Shift+click, and mobile touch handles: promotes only when
    /// two or more blocks intersect the selection and every intersecting block has all of its
    /// text selected.
    MultiBlockOnly,
    /// WordStar keyboard selection: promotes whenever one or more intersecting blocks all have
    /// all of their text selected.
    SingleOrMultiBlock,
}

/// Unified classification of a character selection span `(anchor, target)` across desktop and mobile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectionRangeOutcome {
    /// Collapsed cursor (`anchor == target`).
    Collapsed(DocPos),
    /// Inline character range (single-block or cross-block) where at least one intersecting block
    /// has only partial text selected, or only one block is selected under `MultiBlockOnly`.
    Inline {
        anchor: DocPos,
        cursor: DocPos,
        range: Range<DocPos>,
    },
    /// Whole-block selection covering `first..=last` (inclusive) because every block intersecting
    /// the selection has all of its text selected.
    WholeBlocks {
        first: usize,
        last: usize,
        anchor: DocPos,
        cursor: DocPos,
    },
}

/// Outcome of lifting a touch selection handle drag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TouchHandleDragEndOutcome {
    /// Selection collapsed to a caret (no active range or block selection).
    Collapsed,
    /// Selection remains an inline text range (single-block or partial cross-block).
    InlineSelection,
    /// Selection promoted to whole blocks (`selected_blocks` non-empty, handles stay live).
    WholeBlocksSelected,
}

/// Classifies `(anchor, target)` using one shared rule across desktop and mobile:
/// a selection turns into whole-block selection (`WholeBlocks`) if and only if every block
/// intersecting `lo..hi` has all of its text selected (`lo.offset == 0` and
/// `hi.offset >= block_text_len(hi.block)`), subject to `scope` (`MultiBlockOnly` requires
/// `lo.block < hi.block`). If any intersecting block has only partial text selected, even when
/// other covered blocks are completely selected, the selection stays `Inline`.
#[must_use]
pub fn classify_selection_range(
    anchor: DocPos,
    target: DocPos,
    scope: BlockPromotionScope,
    block_text_len: impl Fn(usize) -> usize,
) -> SelectionRangeOutcome {
    if anchor == target {
        return SelectionRangeOutcome::Collapsed(anchor);
    }
    let (lo, hi) = if anchor <= target {
        (anchor, target)
    } else {
        (target, anchor)
    };
    let meets_block_count = match scope {
        BlockPromotionScope::MultiBlockOnly => lo.block < hi.block,
        BlockPromotionScope::SingleOrMultiBlock => true,
    };
    let all_intersecting_full = lo.offset == 0 && hi.offset >= block_text_len(hi.block);
    if meets_block_count && all_intersecting_full {
        SelectionRangeOutcome::WholeBlocks {
            first: lo.block,
            last: hi.block,
            anchor,
            cursor: target,
        }
    } else {
        SelectionRangeOutcome::Inline {
            anchor,
            cursor: target,
            range: lo..hi,
        }
    }
}

/// Side-effect summary from applying a left mouse press inside the document canvas.
pub(crate) struct LeftPressOutcome {
    pub(crate) cleared_citation_hover: bool,
    pub(crate) cleared_blocks: bool,
}

/// Outcome from completing a left mouse release on the document canvas.
pub(crate) enum LeftReleaseOutcome {
    LinkActivated(String),
    EntityActivated(String),
    WordGhostAccepted,
    SelectionChanged,
    None,
}

/// Pointer drag geometry passed from `DocumentSignal::PointerDragged`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PointerDragEvent {
    pub(crate) local: iced::Point,
    pub(crate) viewport: iced::Size,
    pub(crate) window_pos: iced::Point,
}

/// Hover targets cleared when a wheel scroll invalidates hover positions.
pub(crate) struct ClearedHovers {
    pub(crate) block: bool,
    pub(crate) citation: bool,
    pub(crate) link: bool,
}

/// Side-effect summary from applying a mouse wheel scroll delta.
pub(crate) struct WheelScrollOutcome {
    pub(crate) cleared: ClearedHovers,
    pub(crate) scrolled: bool,
}

/// Result produced when an IME commit inserts text into the document.
pub(crate) struct ImeCommitOutcome {
    pub(crate) trigger: Option<AutocompleteTrigger>,
    pub(crate) mutation: DocumentMutationInfo,
    pub(crate) caret_rect: Rect,
}

pub(crate) fn apply_left_press(
    tab: &mut LiveTabModel,
    local_x: f32,
    local_y: f32,
    viewport_width: f32,
    env: &PointerEnv<'_>,
) -> LeftPressOutcome {
    tab.touch_selection_active = false;
    tab.touch_handle_anchor = None;
    let pos = iced::Point::new(local_x, local_y);
    let cleared_citation_hover = tab.hovered_citation.take().is_some();
    if !tab.current_modifiers.shift()
        && tab.active_word_ghost.is_some()
        && tab
            .word_ghost_rect
            .is_some_and(|r| hit_test_word_ghost(r, pos, false))
    {
        tab.pending_canvas_click = Some((PendingCanvasClick::WordGhost, pos));
        tab.drag_selection = None;
        let cleared_blocks = !tab.selected_blocks.is_empty();
        tab.selected_blocks.clear();
        tab.block_selection_anchor = None;
        return LeftPressOutcome {
            cleared_citation_hover,
            cleared_blocks,
        };
    }
    let link_hit = (!tab.current_modifiers.shift())
        .then(|| find_hovered_link(&tab.visible_links, pos))
        .flatten();
    if let Some(rect) = link_hit {
        tab.pending_canvas_click = Some((PendingCanvasClick::Link(rect), pos));
        tab.drag_selection = None;
        let cleared_blocks = !tab.selected_blocks.is_empty();
        tab.selected_blocks.clear();
        tab.block_selection_anchor = None;
        return LeftPressOutcome {
            cleared_citation_hover,
            cleared_blocks,
        };
    }
    tab.pending_canvas_click = None;
    let cleared_blocks = apply_left_press_hit(tab, local_x, local_y, viewport_width, env);
    LeftPressOutcome {
        cleared_citation_hover,
        cleared_blocks,
    }
}

fn apply_left_press_hit(
    tab: &mut LiveTabModel,
    local_x: f32,
    local_y: f32,
    viewport_width: f32,
    env: &PointerEnv<'_>,
) -> bool {
    let doc_handle = tab.doc.clone();
    doc_handle.edit(EditOrigin::User, |doc| {
        let had_block_sel = !tab.selected_blocks.is_empty();
        tab.selected_blocks.clear();

        let prev_block = tab.session.cursor.block;
        tab.session.reset_kill_yank_chain();
        let pos = hit_test_pos_in_tab(
            env.services,
            env.typo,
            doc,
            tab,
            HitTestPoint {
                local_x,
                local_y,
                viewport_width,
            },
        );
        tab.preferred_visual_x = None;

        // Detect double-click (word) and triple-click (whole block).
        let now = Instant::now();
        let is_multi = tab.last_click_time.is_some_and(|t| {
            now.duration_since(t) <= Duration::from_millis(500)
                && (local_x - tab.last_click_pos.0).hypot(local_y - tab.last_click_pos.1) <= 6.0
        });
        tab.click_streak = if is_multi {
            (tab.click_streak % 3) + 1
        } else {
            1
        };
        tab.last_click_time = Some(now);
        tab.last_click_pos = (local_x, local_y);

        if tab.current_modifiers.shift() {
            let anchor = if let Some(anchor_block) = tab.block_selection_anchor {
                let clamped = anchor_block.min(doc.block_count().saturating_sub(1));
                if pos.block < clamped {
                    DocPos::new(clamped, doc.block_text_len(clamped))
                } else {
                    DocPos::new(clamped, 0)
                }
            } else {
                tab.session.ensure_shift_mark();
                tab.session.mark.unwrap_or(tab.session.cursor)
            };
            let _ = apply_classified_selection_in_tab(tab, doc, anchor, pos);
            tab.drag_selection = Some(SelectionDragMode::Char(anchor));
        } else {
            tab.block_selection_anchor = None;
            match tab.click_streak {
                2 => {
                    let text = doc.block_text(pos.block).into_owned();
                    let wr = word_range_at(&text, pos.offset);
                    tab.session.mark = Some(DocPos::new(pos.block, wr.start));
                    tab.session.mark_from_shift = true;
                    tab.session.cursor = DocPos::new(pos.block, wr.end);
                    tab.drag_selection = Some(SelectionDragMode::Word {
                        block: pos.block,
                        anchor: wr,
                    });
                }
                3 => {
                    let len = doc.block_text_len(pos.block);
                    tab.session.mark = Some(DocPos::new(pos.block, 0));
                    tab.session.mark_from_shift = true;
                    tab.session.cursor = DocPos::new(pos.block, len);
                    tab.drag_selection = Some(SelectionDragMode::Block {
                        anchor_block: pos.block,
                    });
                }
                _ => {
                    tab.session.cursor = pos;
                    tab.session.clear_selection();
                    tab.drag_selection = Some(SelectionDragMode::Char(pos));
                }
            }
        }

        if tab.session.cursor.block != prev_block && prev_block < doc.block_count() {
            doc.commit_transient_edit(prev_block);
        }
        tab.active_word_ghost = env.services.predict_active_ghost(
            doc,
            &tab.session,
            env.spellcheck_enabled && !env.autocomplete_open,
        );
        had_block_sel && tab.selected_blocks.is_empty()
    })
}

pub(crate) fn apply_drag_move(
    tab: &mut LiveTabModel,
    drag: PointerDragEvent,
    env: &PointerEnv<'_>,
) -> bool {
    let local_x = drag.local.x;
    let local_y = drag.local.y;
    let viewport_width = drag.viewport.width;
    let viewport_height = drag.viewport.height;
    tab.last_pointer_window_y = drag.window_pos.y;

    if let Some((_, press_pos)) = tab.pending_canvas_click {
        if (local_x - press_pos.x).hypot(local_y - press_pos.y) <= 4.0 {
            return false;
        }
        tab.pending_canvas_click = None;
        let _ = apply_left_press_hit(tab, press_pos.x, press_pos.y, viewport_width, env);
    }

    let Some(mode) = tab.drag_selection.clone() else {
        return false;
    };
    let mut scrolled = false;
    let doc_handle = tab.doc.clone();
    doc_handle.read(|doc| {
        // Gentle edge auto-scroll when dragging past top/bottom of viewport.
        let scroll_dy = if local_y < 16.0 {
            -24.0
        } else if local_y > viewport_height - 16.0 {
            24.0
        } else {
            0.0
        };
        if scroll_dy != 0.0 {
            scrolled = tab.apply_scroll_delta(doc, scroll_dy, viewport_height);
        }

        let pos = hit_test_pos_in_tab(
            env.services,
            env.typo,
            doc,
            tab,
            HitTestPoint {
                local_x,
                local_y: local_y.clamp(0.0, viewport_height),
                viewport_width,
            },
        );
        apply_selection_drag_mode(tab, doc, mode, pos);
    });
    scrolled
}

pub(crate) fn finish_drag_selection(tab: &mut LiveTabModel) -> LeftReleaseOutcome {
    if let Some((click, _)) = tab.pending_canvas_click.take() {
        return match click {
            PendingCanvasClick::WordGhost => LeftReleaseOutcome::WordGhostAccepted,
            PendingCanvasClick::Link(link_rect) => match link_rect.kind {
                crate::render_list::VisibleLinkKind::Link => {
                    LeftReleaseOutcome::LinkActivated(link_rect.target)
                }
                crate::render_list::VisibleLinkKind::Entity => {
                    LeftReleaseOutcome::EntityActivated(link_rect.target)
                }
            },
        };
    }
    if tab.drag_selection.take().is_none() {
        return LeftReleaseOutcome::None;
    }
    if !tab.selected_blocks.is_empty() {
        return LeftReleaseOutcome::SelectionChanged;
    }
    if tab.session.mark == Some(tab.session.cursor) {
        tab.session.clear_selection();
    }
    LeftReleaseOutcome::SelectionChanged
}

pub(crate) fn apply_right_press(
    tab: &mut LiveTabModel,
    local_x: f32,
    local_y: f32,
    viewport_width: f32,
    env: &PointerEnv<'_>,
) -> (bool, DocPos) {
    tab.touch_selection_active = false;
    tab.touch_handle_anchor = None;
    let doc_handle = tab.doc.clone();
    doc_handle.read(|doc| {
        let pos = hit_test_pos_in_tab(
            env.services,
            env.typo,
            doc,
            tab,
            HitTestPoint {
                local_x,
                local_y,
                viewport_width,
            },
        );
        let inside_existing = tab
            .session
            .selection()
            .is_some_and(|sel| pos >= sel.start && pos <= sel.end);
        if !inside_existing {
            tab.session.cursor = pos;
            tab.session.clear_selection();
            tab.block_selection_anchor = None;
        }
        (tab.session.selection().is_some(), pos)
    })
}

pub(crate) fn apply_wheel_scroll(
    tab: &mut LiveTabModel,
    delta: mouse::ScrollDelta,
    viewport_height: f32,
    services: &SharedRenderServices,
) -> WheelScrollOutcome {
    let dy = match delta {
        mouse::ScrollDelta::Lines { y, .. } => -f64::from(y) * 54.0,
        mouse::ScrollDelta::Pixels { y, .. } => -f64::from(y),
    };
    let doc_handle = tab.doc.clone();
    let scrolled = doc_handle.read(|doc| {
        let moved = tab.apply_scroll_delta(doc, dy, viewport_height);
        let vis = tab.visible_block_range(doc);
        if services.index_hub.active_doc_id() == tab.doc_id {
            services.index_hub.set_active_viewport(vis.clone());
            let center = vis.start + vis.len() / 2;
            services.height_worker.recenter_viewport(tab.doc_id, center);
        }
        moved
    });
    tab.pending_canvas_click = None;
    WheelScrollOutcome {
        cleared: ClearedHovers {
            block: tab.hovered_block.take().is_some(),
            citation: tab.hovered_citation.take().is_some(),
            link: tab.hovered_link.take().is_some(),
        },
        scrolled,
    }
}

/// Computes the exact UTF-8 byte range deleted by deleting `delete_before_chars` Unicode scalars
/// before `base.start` and `delete_after_chars` Unicode scalars after `base.end` within the
/// owning editable block(s). Returns `None` when the base block is not text-editable.
pub(crate) fn compute_surrounding_delete_range(
    doc: &DocumentBuffer,
    base: Range<DocPos>,
    delete_before_chars: usize,
    delete_after_chars: usize,
) -> Option<Range<DocPos>> {
    let start_pos = doc.clamp_pos(base.start);
    let end_pos = doc.clamp_pos(base.end);
    let (start_pos, end_pos) = if start_pos <= end_pos {
        (start_pos, end_pos)
    } else {
        (end_pos, start_pos)
    };
    let is_non_editable = |block: usize| {
        matches!(
            doc.block(block).data,
            BlockData::BibliographyEntry { .. }
                | BlockData::Divider
                | BlockData::DocumentMetadata(_)
                | BlockData::Image { .. }
                | BlockData::Video { .. }
                | BlockData::Transclusion { .. }
                | BlockData::Table { .. }
        )
    };
    if is_non_editable(start_pos.block) || is_non_editable(end_pos.block) {
        return None;
    }

    let start_text = doc.block_text(start_pos.block);
    let start_base = start_pos.offset.min(start_text.len());
    let del_start_off = if delete_before_chars == 0 {
        start_base
    } else {
        start_text[..start_base]
            .char_indices()
            .rev()
            .nth(delete_before_chars - 1)
            .map_or(0, |(i, _)| i)
    };

    let end_text = doc.block_text(end_pos.block);
    let end_base = end_pos.offset.min(end_text.len());
    let del_end_off = if delete_after_chars == 0 {
        end_base
    } else {
        end_text[end_base..]
            .char_indices()
            .nth(delete_after_chars)
            .map_or(end_text.len(), |(rel, _)| end_base + rel)
    };

    Some(DocPos::new(start_pos.block, del_start_off)..DocPos::new(end_pos.block, del_end_off))
}

fn finish_ime_mutation(
    doc: &mut DocumentBuffer,
    tab: &mut LiveTabModel,
    env: &PointerEnv<'_>,
) -> ImeCommitOutcome {
    if !env.typewriter_scroll {
        tab.scroll_caret_into_view(doc);
    }
    let trigger = check_trigger(doc, tab.session.cursor);
    tab.active_word_ghost = env.services.predict_active_ghost(
        doc,
        &tab.session,
        env.spellcheck_enabled && trigger.is_none(),
    );
    let vis = tab.visible_block_range(doc);
    env.services.index_hub.set_active_viewport(vis);
    ImeCommitOutcome {
        trigger,
        mutation: DocumentMutationInfo::from_edit(tab, doc),
        caret_rect: tab.current_caret_rect(),
    }
}

pub(crate) fn apply_ime_event(
    tab: &mut LiveTabModel,
    event: DocumentImeEvent,
    env: &PointerEnv<'_>,
) -> Option<ImeCommitOutcome> {
    match event {
        DocumentImeEvent::Preedit(text) => {
            tab.ime_preedit = text;
            None
        }
        DocumentImeEvent::Closed => {
            tab.ime_preedit = None;
            None
        }
        DocumentImeEvent::ReplaceSurrounding {
            delete_before_chars,
            delete_after_chars,
            text,
        } => {
            tab.ime_preedit = None;
            tab.preferred_visual_x = None;
            tab.block_selection_anchor = None;
            tab.selected_blocks.clear();
            tab.touch_selection_active = false;
            tab.touch_handle_anchor = None;
            tab.session.isearch = None;
            tab.session.reset_kill_yank_chain();
            let doc_handle = tab.doc.clone();
            doc_handle.edit(EditOrigin::User, |doc| {
                let cur = doc.clamp_pos(tab.session.cursor);
                let base = tab.session.selection().unwrap_or(cur..cur);
                let del_range = compute_surrounding_delete_range(
                    doc,
                    base,
                    delete_before_chars,
                    delete_after_chars,
                )?;
                if del_range.start == del_range.end && text.is_empty() {
                    return None;
                }
                let out = doc.replace_range(del_range, &text, cur);
                tab.session.cursor = out.new_cursor;
                tab.session.clear_selection();
                Some(finish_ime_mutation(doc, tab, env))
            })
        }
        DocumentImeEvent::Commit(text) => {
            if text.is_empty() {
                return None;
            }
            tab.ime_preedit = None;
            tab.preferred_visual_x = None;
            tab.block_selection_anchor = None;
            tab.touch_selection_active = false;
            tab.touch_handle_anchor = None;
            let doc_handle = tab.doc.clone();
            doc_handle.edit(EditOrigin::User, |doc| {
                let cur = doc.clamp_pos(tab.session.cursor);
                if matches!(
                    doc.block(cur.block).data,
                    BlockData::BibliographyEntry { .. }
                ) {
                    return None;
                }
                super::keystroke::insert_text_at_cursor(doc, tab, &text);
                Some(finish_ime_mutation(doc, tab, env))
            })
        }
    }
}

pub(crate) fn apply_touch_tap(
    tab: &mut LiveTabModel,
    point: HitTestPoint,
    tap_streak: u8,
    env: &PointerEnv<'_>,
) -> LeftReleaseOutcome {
    let pos = iced::Point::new(point.local_x, point.local_y);
    if tap_streak == 1
        && tab.active_word_ghost.is_some()
        && tab
            .word_ghost_rect
            .is_some_and(|r| hit_test_word_ghost(r, pos, true))
    {
        tab.selected_blocks.clear();
        tab.block_selection_anchor = None;
        tab.touch_selection_active = false;
        return LeftReleaseOutcome::WordGhostAccepted;
    }
    if tap_streak == 1
        && let Some(rect) = find_hovered_link(&tab.visible_links, pos)
    {
        tab.selected_blocks.clear();
        tab.block_selection_anchor = None;
        tab.touch_selection_active = false;
        return match rect.kind {
            crate::render_list::VisibleLinkKind::Link => {
                LeftReleaseOutcome::LinkActivated(rect.target)
            }
            crate::render_list::VisibleLinkKind::Entity => {
                LeftReleaseOutcome::EntityActivated(rect.target)
            }
        };
    }

    let doc_handle = tab.doc.clone();
    doc_handle.edit(EditOrigin::User, |doc| {
        tab.selected_blocks.clear();
        tab.block_selection_anchor = None;
        tab.touch_handle_anchor = None;
        let prev_block = tab.session.cursor.block;
        tab.session.reset_kill_yank_chain();
        let doc_pos = hit_test_pos_in_tab(env.services, env.typo, doc, tab, point);
        tab.preferred_visual_x = None;

        match tap_streak {
            2 => {
                let text = doc.block_text(doc_pos.block).into_owned();
                let wr = word_range_at(&text, doc_pos.offset);
                tab.session.mark = Some(DocPos::new(doc_pos.block, wr.start));
                tab.session.mark_from_shift = true;
                tab.session.cursor = DocPos::new(doc_pos.block, wr.end);
                tab.touch_selection_active = wr.start < wr.end;
            }
            3 => {
                let len = doc.block_text_len(doc_pos.block);
                tab.session.mark = Some(DocPos::new(doc_pos.block, 0));
                tab.session.mark_from_shift = true;
                tab.session.cursor = DocPos::new(doc_pos.block, len);
                tab.touch_selection_active = len > 0;
            }
            _ => {
                tab.session.cursor = doc_pos;
                tab.session.clear_selection();
                tab.touch_selection_active = false;
            }
        }
        if tab.session.cursor.block != prev_block && prev_block < doc.block_count() {
            doc.commit_transient_edit(prev_block);
        }
        tab.last_selection_handles =
            tab.touch_selection_active.then(|| {
                compute_selection_handle_endpoints_in_tab(
                    env.services,
                    env.typo,
                    doc,
                    tab,
                    point.viewport_width,
                )
            }).flatten();
        tab.active_word_ghost = env.services.predict_active_ghost(
            doc,
            &tab.session,
            env.spellcheck_enabled && !env.autocomplete_open,
        );
    });
    LeftReleaseOutcome::SelectionChanged
}

pub(crate) fn apply_touch_long_press(
    tab: &mut LiveTabModel,
    point: HitTestPoint,
    seq: u64,
    env: &PointerEnv<'_>,
) -> Option<(bool, DocPos)> {
    tab.touch_long_press_fired_seq = Some(seq);
    let doc_handle = tab.doc.clone();
    doc_handle.read(|doc| {
        let pos = hit_test_pos_in_tab(env.services, env.typo, doc, tab, point);
        let is_non_prose = matches!(
            doc.block(pos.block).data,
            BlockData::Divider
                | BlockData::DocumentMetadata(_)
                | BlockData::Image { .. }
                | BlockData::Video { .. }
                | BlockData::Transclusion { .. }
                | BlockData::BibliographyEntry { .. }
        );
        let on_misspelled = env.spellcheck_enabled
            && env
                .services
                .spell_cache
                .block_spans(doc.block(pos.block).generation, env.services.spell_worker.dict_epoch())
                .is_some_and(|spans| {
                    spans
                        .iter()
                        .any(|s| s.raw_range.start <= pos.offset && pos.offset <= s.raw_range.end)
                });
        tab.selected_blocks.clear();
        tab.block_selection_anchor = None;
        tab.preferred_visual_x = None;
        if is_non_prose || on_misspelled {
            tab.session.cursor = pos;
            tab.session.clear_selection();
            tab.touch_selection_active = false;
            tab.last_selection_handles = None;
            return Some((false, pos));
        }
        let text = doc.block_text(pos.block).into_owned();
        let wr = word_range_at(&text, pos.offset);
        if wr.start < wr.end {
            tab.session.mark = Some(DocPos::new(pos.block, wr.start));
            tab.session.mark_from_shift = true;
            tab.session.cursor = DocPos::new(pos.block, wr.end);
            tab.touch_selection_active = true;
            tab.last_selection_handles = compute_selection_handle_endpoints_in_tab(
                env.services,
                env.typo,
                doc,
                tab,
                point.viewport_width,
            );
            None
        } else {
            tab.session.cursor = pos;
            tab.session.clear_selection();
            tab.touch_selection_active = false;
            tab.last_selection_handles = None;
            Some((false, pos))
        }
    })
}

/// Single authority for the active selection's document span `(start..end)`, covering both an
/// inline text selection (`tab.session.selection()`) and a promoted whole-block selection
/// (`tab.selected_blocks`).
pub(super) fn active_selection_span(
    tab: &LiveTabModel,
    doc: &DocumentBuffer,
) -> Option<Range<DocPos>> {
    if let (Some(&first), Some(&last)) = (
        tab.selected_blocks.iter().next(),
        tab.selected_blocks.iter().next_back(),
    ) {
        let max_idx = doc.block_count().saturating_sub(1);
        let start_b = first.min(max_idx);
        let end_b = last.min(max_idx);
        return Some(
            DocPos::new(start_b, 0)..DocPos::new(end_b, doc.block_text_len(end_b)),
        );
    }
    tab.session.selection().filter(|sel| sel.start < sel.end)
}

pub(crate) fn apply_touch_handle_drag_start(
    tab: &mut LiveTabModel,
    which: SelectionHandleKind,
) {
    let span = tab.doc.read(|doc| active_selection_span(tab, doc));
    let Some(sel) = span else {
        tab.touch_handle_anchor = None;
        return;
    };
    tab.touch_handle_anchor = Some(match which {
        SelectionHandleKind::Start => sel.end,
        SelectionHandleKind::End => sel.start,
    });
    tab.touch_selection_active = true;
}

pub(crate) fn apply_touch_handle_drag_move(
    tab: &mut LiveTabModel,
    which: SelectionHandleKind,
    point: HitTestPoint,
    viewport_height: f32,
    env: &PointerEnv<'_>,
) -> bool {
    let mut scrolled = false;
    let doc_handle = tab.doc.clone();
    doc_handle.read(|doc| {
        let anchor = tab.touch_handle_anchor.or_else(|| {
            active_selection_span(tab, doc).map(|sel| match which {
                SelectionHandleKind::Start => sel.end,
                SelectionHandleKind::End => sel.start,
            })
        });
        let Some(anchor) = anchor else {
            return;
        };
        tab.touch_handle_anchor = Some(anchor);
        let scroll_dy = if point.local_y < 16.0 {
            -24.0
        } else if point.local_y > viewport_height - 16.0 {
            24.0
        } else {
            0.0
        };
        if scroll_dy != 0.0 {
            scrolled = tab.apply_scroll_delta(doc, scroll_dy, viewport_height);
        }
        let target = hit_test_pos_in_tab(
            env.services,
            env.typo,
            doc,
            tab,
            HitTestPoint {
                local_x: point.local_x,
                local_y: point.local_y.clamp(0.0, viewport_height),
                viewport_width: point.viewport_width,
            },
        );
        match apply_classified_selection_in_tab(tab, doc, anchor, target) {
            SelectionRangeOutcome::Collapsed(_) => {
                tab.touch_selection_active = false;
                tab.last_selection_handles = None;
            }
            SelectionRangeOutcome::Inline { .. } | SelectionRangeOutcome::WholeBlocks { .. } => {
                tab.touch_selection_active = true;
                tab.last_selection_handles = compute_selection_handle_endpoints_in_tab(
                    env.services,
                    env.typo,
                    doc,
                    tab,
                    point.viewport_width,
                );
            }
        }
    });
    scrolled
}

pub(crate) fn finish_touch_handle_drag(tab: &mut LiveTabModel) -> TouchHandleDragEndOutcome {
    tab.touch_handle_anchor = None;
    tab.touch_long_press_fired_seq = None;
    if !tab.selected_blocks.is_empty() {
        tab.touch_selection_active = true;
        return TouchHandleDragEndOutcome::WholeBlocksSelected;
    }
    if tab.session.mark == Some(tab.session.cursor) || tab.session.selection().is_none() {
        tab.session.clear_selection();
        tab.touch_selection_active = false;
        tab.last_selection_handles = None;
        return TouchHandleDragEndOutcome::Collapsed;
    }
    TouchHandleDragEndOutcome::InlineSelection
}

impl LiveTabModel {
    /// Clears whole-block selection state together with any orphaned touch handle state.
    pub(crate) fn clear_block_selection(&mut self) {
        self.selected_blocks.clear();
        self.block_selection_anchor = None;
        if self.session.selection().is_none() {
            self.touch_selection_active = false;
            self.last_selection_handles = None;
        }
    }

    /// Applies vertical scroll `dy` clamped to document bounds and shifts cached visible rects.
    /// Returns `true` when `scroll_y` actually moved.
    pub(crate) fn apply_scroll_delta(
        &mut self,
        doc: &DocumentBuffer,
        dy: f64,
        viewport_height: f32,
    ) -> bool {
        let old_scroll = self.scroll_y;
        let max_scroll = (doc.total_height() - f64::from(viewport_height) + 200.0).max(0.0);
        self.scroll_y = (self.scroll_y + dy).clamp(0.0, max_scroll);
        let applied_dy = (self.scroll_y - old_scroll) as f32;
        if applied_dy.abs() <= 0.01 {
            return false;
        }
        self.visible_images = self
            .visible_images
            .iter()
            .map(|img| {
                let mut next = img.clone();
                next.y -= applied_dy;
                next
            })
            .collect();
        self.visible_videos = self
            .visible_videos
            .iter()
            .map(|vid| {
                let mut next = vid.clone();
                next.y -= applied_dy;
                next
            })
            .collect();
        self.visible_transclusions = self
            .visible_transclusions
            .iter()
            .map(|tr| {
                let mut next = tr.clone();
                next.y -= applied_dy;
                next
            })
            .collect();
        if let Some(ref mut meta) = self.visible_metadata {
            meta.y -= applied_dy;
        }
        if let Some(ref mut sel_rect) = self.last_selection_rect {
            sel_rect.y -= applied_dy;
        } else {
            self.last_selection_rect_for = None;
        }
        if let Some(ref mut handles) = self.last_selection_handles {
            handles.start_caret.y -= applied_dy;
            handles.end_caret.y -= applied_dy;
        }
        self.visible_blocks = self
            .visible_blocks
            .iter()
            .map(|&br| {
                let mut next = br;
                next.y -= applied_dy;
                next.grip_y -= applied_dy;
                next
            })
            .collect();
        self.visible_citations = self
            .visible_citations
            .iter()
            .map(|cit| {
                let mut next = cit.clone();
                next.y -= applied_dy;
                next
            })
            .collect();
        self.visible_links = self
            .visible_links
            .iter()
            .map(|link| {
                let mut next = link.clone();
                next.y -= applied_dy;
                next
            })
            .collect();
        true
    }
}

fn apply_classified_selection_in_tab(
    tab: &mut LiveTabModel,
    doc: &DocumentBuffer,
    anchor: DocPos,
    target: DocPos,
) -> SelectionRangeOutcome {
    let outcome = classify_selection_range(
        anchor,
        target,
        BlockPromotionScope::MultiBlockOnly,
        |b| doc.block_text_len(b),
    );
    match outcome {
        SelectionRangeOutcome::Collapsed(pos) => {
            tab.selected_blocks.clear();
            tab.block_selection_anchor = None;
            tab.session.cursor = pos;
            tab.session.clear_selection();
        }
        SelectionRangeOutcome::Inline { anchor, cursor, .. } => {
            tab.selected_blocks.clear();
            tab.block_selection_anchor = None;
            tab.session.mark = Some(anchor);
            tab.session.mark_from_shift = true;
            tab.session.cursor = cursor;
        }
        SelectionRangeOutcome::WholeBlocks {
            first,
            last,
            anchor,
            cursor,
        } => {
            tab.block_selection_anchor = Some(anchor.block);
            tab.selected_blocks = (first..=last).collect();
            tab.session.clear_selection();
            tab.session.cursor = cursor;
        }
    }
    outcome
}

fn apply_selection_drag_mode(
    tab: &mut LiveTabModel,
    doc: &DocumentBuffer,
    mode: SelectionDragMode,
    pos: DocPos,
) {
    match mode {
        SelectionDragMode::Char(anchor) => {
            let _ = apply_classified_selection_in_tab(tab, doc, anchor, pos);
        }
        SelectionDragMode::Word { block, anchor } => {
            let text = doc.block_text(pos.block).into_owned();
            let cur_wr = word_range_at(&text, pos.offset);
            let anchor_start = DocPos::new(block, anchor.start);
            let anchor_end = DocPos::new(block, anchor.end);
            let cur_start = DocPos::new(pos.block, cur_wr.start);
            let cur_end = DocPos::new(pos.block, cur_wr.end);
            let (eff_anchor, eff_target) = if cur_end >= anchor_end {
                (anchor_start, cur_end)
            } else {
                (anchor_end, cur_start)
            };
            let _ = apply_classified_selection_in_tab(tab, doc, eff_anchor, eff_target);
        }
        SelectionDragMode::Block { anchor_block } => {
            let anchor_len = doc.block_text_len(anchor_block);
            let (eff_anchor, eff_target) = if pos.block < anchor_block {
                (DocPos::new(anchor_block, anchor_len), DocPos::new(pos.block, 0))
            } else if pos.block > anchor_block {
                (
                    DocPos::new(anchor_block, 0),
                    DocPos::new(pos.block, doc.block_text_len(pos.block)),
                )
            } else {
                (
                    DocPos::new(anchor_block, 0),
                    DocPos::new(anchor_block, anchor_len),
                )
            };
            let _ = apply_classified_selection_in_tab(tab, doc, eff_anchor, eff_target);
        }
    }
}
