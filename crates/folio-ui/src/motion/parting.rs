//! Drag-and-drop and WordStar command-rail block parting plus cursor-paced HUD frame gliding.

use super::{DRAG_GHOST_OPACITY, Tween, ease_out_expo};
use crate::render_list::{
    BlockPartingMotion, DragGhostFrameParams, EasingBlockGap, MAX_PARTING_GAPS,
};

#[derive(Debug, Clone)]
pub(super) struct ActiveDragParting {
    pub(super) pane_id: u64,
    /// Merged source block runs `(run_end_plus_one, run_height_px)` collapsed during drag.
    pub(super) source_spans: Vec<(usize, f32)>,
    pub(super) source_collapse: Tween,
    /// Easing insertion pocket(s) `(drop_idx, open_tween)` (at most 2: opening + closing).
    pub(super) target_gaps: Vec<(usize, Tween)>,
    /// Currently hovered valid `(drop_idx, rest_drop_y)`.
    pub(super) active_drop: Option<(usize, f32)>,
    pub(super) total_ghost_height_px: f32,
}

impl ActiveDragParting {
    pub(super) fn is_animating(&self) -> bool {
        self.source_collapse.is_active() || self.target_gaps.iter().any(|(_, tw)| tw.is_active())
    }

    pub(super) fn advance_ms(&mut self, step: f32) {
        self.source_collapse.advance_ms(step);
        for (_, tw) in &mut self.target_gaps {
            tw.advance_ms(step);
        }
        self.target_gaps
            .retain(|(_, tw)| tw.is_active() || tw.value() > 0.005);
    }

    pub(super) fn snap_spatial(&mut self) {
        self.source_collapse.snap(self.source_collapse.target());
        for (_, tw) in &mut self.target_gaps {
            tw.snap(tw.target());
        }
        self.target_gaps.retain(|(_, tw)| tw.value() > 0.005);
    }

    pub(super) fn to_block_parting(&self) -> BlockPartingMotion {
        let mut gaps = [None; MAX_PARTING_GAPS];
        let mut slot = 0usize;
        let c = self.source_collapse.value().clamp(0.0, 1.0);
        if c > 0.005 {
            for &(before_block, height_px) in &self.source_spans {
                if slot >= MAX_PARTING_GAPS {
                    break;
                }
                gaps[slot] = Some(EasingBlockGap {
                    before_block,
                    delta_px: -(height_px * c),
                });
                slot += 1;
            }
        }
        for &(drop_idx, tw) in &self.target_gaps {
            if slot >= MAX_PARTING_GAPS {
                break;
            }
            let open = tw.value().clamp(0.0, 1.0);
            if open > 0.005 {
                gaps[slot] = Some(EasingBlockGap {
                    before_block: drop_idx,
                    delta_px: self.total_ghost_height_px * open,
                });
                slot += 1;
            }
        }
        BlockPartingMotion {
            gaps,
            drag_source_collapse: c,
            ..BlockPartingMotion::default()
        }
    }

    pub(super) fn to_drag_ghost(&self, parting: &BlockPartingMotion) -> Option<DragGhostFrameParams> {
        let (drop_idx, rest_drop_y) = self.active_drop?;
        let open_progress = self
            .target_gaps
            .iter()
            .find_map(|&(idx, tw)| (idx == drop_idx).then_some(tw.value().clamp(0.0, 1.0)))
            .unwrap_or(1.0);
        Some(DragGhostFrameParams {
            drop_idx,
            drop_y: rest_drop_y + parting.y_offset_for_gap_top(drop_idx),
            total_height_px: self.total_ghost_height_px,
            opacity: DRAG_GHOST_OPACITY,
            open_progress,
        })
    }

    pub(super) fn check_invariants(&self) {
        self.source_collapse.check_invariants();
        assert!(self.total_ghost_height_px.is_finite() && self.total_ghost_height_px >= 0.0);
        for (_, tw) in &self.target_gaps {
            tw.check_invariants();
            assert!((0.0..=1.0).contains(&tw.value()));
        }
    }
}

/// Input for synchronizing WordStar command-rail parting and smooth block-to-block frame glides.
#[derive(Debug, Clone, Copy)]
pub struct WordStarRailSync {
    pub pane_id: u64,
    pub full_visible: bool,
    pub sel_visible: bool,
    pub deck_visible: bool,
    pub frame_range: (usize, usize),
    /// Current visual HUD frame in scroll-invariant pane-local document coordinates
    /// `(pane_local_x, pane_local_y + scroll_y, width, height)` before switching `frame_range`.
    pub from_doc_frame: Option<(f32, f32, f32, f32)>,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct ActiveWordStarFrameGlide {
    pub(super) prev_range: (usize, usize),
    pub(super) from_doc_frame: (f32, f32, f32, f32),
    pub(super) elapsed_ms: f32,
    pub(super) duration_ms: f32,
}

impl ActiveWordStarFrameGlide {
    pub(super) fn progress(&self) -> f32 {
        if self.duration_ms <= 0.0 || self.elapsed_ms >= self.duration_ms {
            return 1.0;
        }
        ease_out_expo(self.elapsed_ms / self.duration_ms)
    }

    pub(super) fn advance_ms(&mut self, step: f32) -> bool {
        self.elapsed_ms = (self.elapsed_ms + step.max(0.0)).min(self.duration_ms);
        self.elapsed_ms < self.duration_ms
    }

    pub(super) fn check_invariants(&self) {
        assert!(self.duration_ms.is_finite() && self.duration_ms > 0.0);
        assert!(self.elapsed_ms.is_finite() && self.elapsed_ms >= 0.0);
        let (x, y, w, h) = self.from_doc_frame;
        assert!(x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite());
    }
}

#[derive(Debug, Clone)]
pub(super) struct ActiveRailParting {
    pub(super) pane_id: u64,
    pub(super) frame_range: (usize, usize),
    pub(super) reveal: Tween,
    pub(super) sel_row: Tween,
    pub(super) deck_row: Tween,
    pub(super) block_slide: Tween,
    pub(super) frame_glide: Option<ActiveWordStarFrameGlide>,
}

impl ActiveRailParting {
    pub(super) fn is_animating(&self) -> bool {
        self.reveal.is_active()
            || self.sel_row.is_active()
            || self.deck_row.is_active()
            || self.block_slide.is_active()
            || self.frame_glide.is_some()
    }

    pub(super) fn is_visible(&self) -> bool {
        self.reveal.value() > 0.005
            || self.sel_row.value() > 0.005
            || self.deck_row.value() > 0.005
            || self.block_slide.value().abs() > 0.2
    }

    pub(super) fn advance_ms(&mut self, step: f32) {
        self.reveal.advance_ms(step);
        self.sel_row.advance_ms(step);
        self.deck_row.advance_ms(step);
        self.block_slide.advance_ms(step);
        if let Some(ref mut fg) = self.frame_glide
            && !fg.advance_ms(step)
        {
            self.frame_glide = None;
        }
    }

    pub(super) fn snap_spatial(&mut self) {
        self.reveal.snap(self.reveal.target());
        self.sel_row.snap(self.sel_row.target());
        self.deck_row.snap(self.deck_row.target());
        self.block_slide.snap(0.0);
        self.frame_glide = None;
    }

    pub(super) fn to_block_parting(&self) -> BlockPartingMotion {
        let rev = self.reveal.value().clamp(0.0, 1.0);
        let sel = self.sel_row.value().clamp(0.0, 1.0);
        let deck = self.deck_row.value().clamp(0.0, 1.0);
        let above_px = crate::wordstar_grammar::WORDSTAR_PARTING_ABOVE_PX * rev;
        let single_row_px = crate::wordstar_grammar::WORDSTAR_PARTING_BELOW_SEL_ONLY_PX;
        let deck_extra_px =
            (crate::wordstar_grammar::WORDSTAR_PARTING_BELOW_BASE_PX - single_row_px).max(0.0);
        let below_sel_only = single_row_px * sel;
        let below_with_motion = single_row_px
            + deck_extra_px * deck
            + crate::wordstar_grammar::WORDSTAR_PARTING_BELOW_SEL_EXTRA_PX * sel;
        let below_px = below_sel_only + (below_with_motion - below_sel_only) * rev;
        let (prev_frame_range, frame_blend) = match self.frame_glide {
            Some(fg) => (Some(fg.prev_range), fg.progress()),
            None => (None, 1.0),
        };
        BlockPartingMotion {
            frame_first_block: self.frame_range.0,
            frame_last_block: self.frame_range.1,
            prev_frame_range,
            frame_blend,
            above_px,
            below_px,
            focus_offset_y: self.block_slide.value(),
            ..BlockPartingMotion::default()
        }
    }

    pub(super) fn check_invariants(&self) {
        self.reveal.check_invariants();
        self.sel_row.check_invariants();
        self.deck_row.check_invariants();
        self.block_slide.check_invariants();
        if let Some(ref fg) = self.frame_glide {
            fg.check_invariants();
        }
        assert!((0.0..=1.0).contains(&self.reveal.value()));
        assert!((0.0..=1.0).contains(&self.sel_row.value()));
        assert!((0.0..=1.0).contains(&self.deck_row.value()));
    }
}
