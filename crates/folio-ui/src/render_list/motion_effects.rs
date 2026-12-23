//! Optical motion rendering helpers for `CanvasRangeFlash` highlights, LCD-safe background
//! blending, and drag-and-drop block ghosts.

use super::frame_types::{CanvasRangeFlash, FlashKind, FlashScope};
use crate::motion::lerp_rgba;
use crate::theme::ThemePalette;
use folio_core::DisplayProjection;
use std::ops::Range;

/// Theme-adaptive warm yellow highlight token meeting WCAG contrast on all four themes.
#[inline]
pub fn flash_yellow_color(palette: &ThemePalette) -> [f32; 4] {
    palette.search_focus_match
}

/// Blends an active [`CanvasRangeFlash`] onto `base_bg` (or `palette.selection` when
/// `in_selection` is true), returning the exact opaque background color shared by highlight
/// quads and LCD subpixel glyph compositing (`resolve_glyph_bg`).
#[inline]
pub fn resolve_flash_bg(
    base_bg: [f32; 4],
    in_selection: bool,
    kind: FlashKind,
    progress: f32,
    palette: &ThemePalette,
) -> [f32; 4] {
    let p = progress.clamp(0.0, 1.0);
    let yellow = flash_yellow_color(palette);
    match kind {
        FlashKind::MotionDelta => lerp_rgba(base_bg, yellow, 0.22 * p),
        FlashKind::SelectionDeltaCrossfade => lerp_rgba(palette.selection, yellow, 0.82 * p),
        FlashKind::ActionChange => {
            let rest = if in_selection {
                palette.selection
            } else {
                base_bg
            };
            lerp_rgba(rest, yellow, 0.52 * p)
        }
    }
}

/// Returns the active whole-block flash covering `block_idx`, preferring the most recent slot.
pub fn active_whole_block_flash(
    flashes: &[Option<CanvasRangeFlash>],
    block_idx: usize,
) -> Option<CanvasRangeFlash> {
    flashes.iter().rev().flatten().copied().find(|f| {
        f.progress > 0.005
            && matches!(
                f.scope,
                FlashScope::WholeBlocks {
                    first_block,
                    last_block,
                } if block_idx >= first_block && block_idx <= last_block
            )
    })
}

/// Returns `true` when any active inline or whole-block flash touches `block_idx`.
pub fn block_has_active_flash(flashes: &[Option<CanvasRangeFlash>], block_idx: usize) -> bool {
    flashes.iter().flatten().any(|f| {
        f.progress > 0.005
            && match f.scope {
                FlashScope::InlineRange {
                    block_idx: b,
                    start_byte,
                    end_byte,
                } => b == block_idx && start_byte < end_byte,
                FlashScope::WholeBlocks {
                    first_block,
                    last_block,
                } => block_idx >= first_block && block_idx <= last_block,
            }
    })
}

/// Projected display-byte inline flash slice inside one block.
#[derive(Debug, Clone, PartialEq)]
pub struct DisplayInlineFlash {
    pub display_range: Range<usize>,
    pub kind: FlashKind,
    pub progress: f32,
}

/// Projects all active [`FlashScope::InlineRange`] flashes targeting `block_idx` into display
/// byte ranges using `proj`.
pub fn inline_flashes_for_block(
    flashes: &[Option<CanvasRangeFlash>],
    block_idx: usize,
    raw_len: usize,
    proj: &DisplayProjection,
) -> Vec<DisplayInlineFlash> {
    let mut out = Vec::new();
    for f in flashes.iter().flatten() {
        if f.progress <= 0.005 {
            continue;
        }
        let FlashScope::InlineRange {
            block_idx: b,
            start_byte,
            end_byte,
        } = f.scope
        else {
            continue;
        };
        if b != block_idx || start_byte >= end_byte {
            continue;
        }
        let lo = start_byte.min(raw_len);
        let hi = end_byte.min(raw_len);
        if lo >= hi {
            continue;
        }
        let d0 = proj.raw_to_display(lo);
        let d1 = proj.raw_to_display(hi);
        if d0 < d1 {
            out.push(DisplayInlineFlash {
                display_range: d0..d1,
                kind: f.kind,
                progress: f.progress,
            });
        }
    }
    out
}

/// Renders translucent full-height ghost preview(s) of all dragged blocks directly below the
/// blue `drop_indicator` line inside the opened drag pocket, strictly culled to `O(viewport)`.
pub(super) fn emit_drag_ghost<F>(
    ctx: &mut super::FrameContext<'_, F>,
    doc: &folio_core::DocumentSnapshot,
) where
    F: Fn(&[folio_core::CitationToken]) -> Option<String>,
{
    let Some(ghost) = ctx.params.motion.drag_ghost else {
        return;
    };
    let Some(ind) = ctx.params.drop_indicator else {
        return;
    };
    if ind.invalid || ghost.opacity <= 0.01 {
        return;
    }
    let Some(drag_from) = ctx.params.dragging_block else {
        return;
    };
    let dragged_indices: Vec<usize> = if ctx.params.selected_blocks.len() > 1
        && ctx.params.selected_blocks.contains(&drag_from)
    {
        ctx.params.selected_blocks.iter().copied().collect()
    } else {
        vec![drag_from]
    };

    let card_top = ghost.drop_y + 4.0;
    let card_h = ghost.total_height_px.max(16.0);
    if card_top > ctx.params.viewport_height + 24.0 || card_top + card_h < -24.0 {
        return;
    }
    let alpha = ghost.opacity.clamp(0.05, 0.95);
    let card_rect = folio_typo::Rect {
        x: ctx.margin_x - 8.0,
        y: card_top - 2.0,
        width: ctx.frame_typo.measure_px + 16.0,
        height: card_h + 4.0,
    };
    let mut card_bg = ctx.palette.paper;
    card_bg[3] = 0.88 * alpha;
    ctx.sink.push_rect(card_rect, card_bg, ctx.scale);
    let mut border_col = ctx.palette.accent;
    border_col[3] = 0.42 * alpha;
    ctx.sink
        .push_frame_border(card_rect, border_col, ctx.scale);

    let mut ghost_y = card_top;
    let total_blocks = doc.block_count();
    for src_idx in dragged_indices {
        if src_idx >= total_blocks || ghost_y > ctx.params.viewport_height + 24.0 {
            break;
        }
        let block_arc = doc.block(src_idx).clone();
        let est_h = block_arc.height().max(16.0);
        if ghost_y + est_h < -24.0 {
            ghost_y += est_h;
            continue;
        }
        let (indent_x, _) = match &block_arc.data {
            folio_core::BlockData::Script { kind, .. } => {
                super::screenplay::script_block_insets(&ctx.frame_typo, *kind)
            }
            data => super::block_content_insets(data, false),
        };
        let state = super::BlockPassState {
            block_idx: src_idx,
            block_id: block_arc.id,
            block_y: ghost_y,
            indent_x,
            cursor_in_block: None,
            is_active: false,
            is_dimmed: false,
            is_selected: false,
        };
        let quad_start = ctx.sink.quads.len();
        let measured_h = ctx.render_block_by_type(doc, &block_arc, &state);
        for q in &mut ctx.sink.quads[quad_start..] {
            q.fg_color[3] = (q.fg_color[3] * alpha).clamp(0.0, 1.0);
        }
        ghost_y += measured_h.max(16.0);
    }
}
