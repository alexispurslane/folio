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
