//! Pointer, wheel-scroll, and IME mutation helpers executed exclusively from `FolioApp::update`.

use super::geometry::{HitTestPoint, check_trigger, find_hovered_link, hit_test_pos_in_tab};
use super::keystroke::DocumentMutationInfo;
use super::{DocumentImeEvent, LiveTabModel, SelectionDragMode, SharedRenderServices};
use crate::app::AutocompleteTrigger;
use folio_core::{BlockData, DocPos, DocumentBuffer, EditOrigin, word_range_at};
use folio_typo::{Rect, TypographyConfig};
use iced::mouse;
use std::time::{Duration, Instant};

/// Read-only application context passed when applying pointer or IME events to a `LiveTabModel`.
pub(crate) struct PointerEnv<'a> {
    pub(crate) services: &'a SharedRenderServices,
    pub(crate) typo: &'a TypographyConfig,
    pub(crate) spellcheck_enabled: bool,
    pub(crate) autocomplete_open: bool,
    pub(crate) typewriter_scroll: bool,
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
    BlockSelectionMenu(usize),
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
    let pos = iced::Point::new(local_x, local_y);
    let cleared_citation_hover = tab.hovered_citation.take().is_some();
    let link_hit = (!tab.current_modifiers.shift())
        .then(|| find_hovered_link(&tab.visible_links, pos))
        .flatten();
    if let Some(rect) = link_hit {
        tab.pending_link_click = Some((rect, pos));
        tab.drag_selection = None;
        let cleared_blocks = !tab.selected_blocks.is_empty();
        tab.selected_blocks.clear();
        tab.block_selection_anchor = None;
        return LeftPressOutcome {
            cleared_citation_hover,
            cleared_blocks,
        };
    }
    tab.pending_link_click = None;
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
                DocPos::new(anchor_block.min(doc.block_count().saturating_sub(1)), 0)
            } else {
                tab.session.ensure_shift_mark();
                tab.session.mark.unwrap_or(tab.session.cursor)
            };
            if pos.block != anchor.block {
                tab.block_selection_anchor = Some(anchor.block);
                select_block_range(tab, anchor.block, pos.block);
            } else {
                tab.block_selection_anchor = None;
                tab.session.cursor = pos;
            }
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

    if let Some((_, press_pos)) = tab.pending_link_click {
        if (local_x - press_pos.x).hypot(local_y - press_pos.y) <= 4.0 {
            return false;
        }
        tab.pending_link_click = None;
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
    if let Some((link_rect, _)) = tab.pending_link_click.take() {
        return match link_rect.kind {
            crate::render_list::VisibleLinkKind::Link => {
                LeftReleaseOutcome::LinkActivated(link_rect.target)
            }
            crate::render_list::VisibleLinkKind::Entity => {
                LeftReleaseOutcome::EntityActivated(link_rect.target)
            }
        };
    }
    if tab.drag_selection.take().is_none() {
        return LeftReleaseOutcome::None;
    }
    if !tab.selected_blocks.is_empty() {
        let anchor = tab.selected_blocks.iter().next_back().copied();
        if let Some(a) = anchor {
            tab.hovered_block = Some((a, crate::render_list::BlockInsertEdge::Bottom));
            return LeftReleaseOutcome::BlockSelectionMenu(a);
        }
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
    tab.pending_link_click = None;
    WheelScrollOutcome {
        cleared: ClearedHovers {
            block: tab.hovered_block.take().is_some(),
            citation: tab.hovered_citation.take().is_some(),
            link: tab.hovered_link.take().is_some(),
        },
        scrolled,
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
        DocumentImeEvent::Commit(text) => {
            if text.is_empty() {
                return None;
            }
            tab.ime_preedit = None;
            tab.preferred_visual_x = None;
            tab.block_selection_anchor = None;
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
                Some(ImeCommitOutcome {
                    trigger,
                    mutation: DocumentMutationInfo::from_edit(tab, doc),
                    caret_rect: tab.current_caret_rect(),
                })
            })
        }
    }
}

impl LiveTabModel {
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

fn select_block_range(tab: &mut LiveTabModel, anchor_block: usize, target_block: usize) {
    let lo = anchor_block.min(target_block);
    let hi = anchor_block.max(target_block);
    tab.selected_blocks = (lo..=hi).collect();
    tab.session.clear_selection();
    tab.session.cursor = DocPos::new(target_block, 0);
}

fn apply_selection_drag_mode(
    tab: &mut LiveTabModel,
    doc: &DocumentBuffer,
    mode: SelectionDragMode,
    pos: DocPos,
) {
    match mode {
        SelectionDragMode::Char(anchor) => {
            if pos.block != anchor.block {
                // Dragging across block boundaries promotes cleanly to whole-block selection
                // so releasing opens the Block Action Menu just like Shift-clicking handles.
                tab.block_selection_anchor = Some(anchor.block);
                select_block_range(tab, anchor.block, pos.block);
                return;
            }
            tab.selected_blocks.clear();
            tab.block_selection_anchor = None;
            if pos != anchor {
                tab.session.mark = Some(anchor);
                tab.session.mark_from_shift = true;
                tab.session.cursor = pos;
            } else {
                tab.session.cursor = pos;
                tab.session.clear_selection();
            }
        }
        SelectionDragMode::Word { block, anchor } => {
            if pos.block != block {
                tab.block_selection_anchor = Some(block);
                select_block_range(tab, block, pos.block);
                return;
            }
            tab.selected_blocks.clear();
            tab.block_selection_anchor = None;
            let text = doc.block_text(pos.block).into_owned();
            let cur_wr = word_range_at(&text, pos.offset);
            let anchor_start = DocPos::new(block, anchor.start);
            let anchor_end = DocPos::new(block, anchor.end);
            let cur_start = DocPos::new(pos.block, cur_wr.start);
            let cur_end = DocPos::new(pos.block, cur_wr.end);
            if cur_end >= anchor_end {
                tab.session.mark = Some(anchor_start);
                tab.session.cursor = cur_end;
            } else {
                tab.session.mark = Some(anchor_end);
                tab.session.cursor = cur_start;
            }
            tab.session.mark_from_shift = true;
        }
        SelectionDragMode::Block { anchor_block } => {
            if pos.block != anchor_block {
                tab.block_selection_anchor = Some(anchor_block);
                select_block_range(tab, anchor_block, pos.block);
                return;
            }
            tab.selected_blocks.clear();
            tab.block_selection_anchor = None;
            let hi_len = doc.block_text_len(anchor_block);
            tab.session.mark = Some(DocPos::new(anchor_block, 0));
            tab.session.cursor = DocPos::new(anchor_block, hi_len);
            tab.session.mark_from_shift = true;
        }
    }
}
