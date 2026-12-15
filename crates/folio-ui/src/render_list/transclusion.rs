//! Inline single-level document transclusion framing and status placeholder rendering.
//!
//! Resolved transcluded blocks live directly inside `BlockSumTree` (tagged with
//! `Block::transclusion_id = Some(tid)`) and render through the normal block pipeline with
//! `ThemePalette::transcluded_palette()` for very faint dimming. `TransclusionSpanTracker`
//! wraps each visible contiguous transclusion span in one restrained rounded box on hover,
//! focus, or selection and records its bounding rect for the upper-right document chooser button.

use super::decorations::GlyphDrawStyle;
use super::{BlockPassState, FrameContext, VisibleTransclusionRect};
use folio_core::{
    BlockData, CitationToken, DocumentSnapshot, TransclusionSlotState, TransclusionStatus,
};
use folio_typo::{AlignmentMode, Rect};

const TRANSCLUSION_CORNER_RADIUS_PX: f32 = 8.0;
const TRANSCLUSION_BOX_OUTSET_X_PX: f32 = 10.0;
const TRANSCLUSION_PLACEHOLDER_HEIGHT_PX: f32 = 64.0;

struct ActiveSpanFrame {
    tid: u64,
    first_block_idx: usize,
    span_end: usize,
    target: String,
    start_y: f32,
    end_y: f32,
    show_box: bool,
    focused: bool,
    fill_slot: Option<usize>,
}

/// Tracks contiguous materialized transclusion spans during `render_visible_blocks`.
#[derive(Default)]
pub(super) struct TransclusionSpanTracker {
    active: Option<ActiveSpanFrame>,
}

impl TransclusionSpanTracker {
    pub(super) fn before_block<F>(
        &mut self,
        ctx: &mut FrameContext<'_, F>,
        doc: &DocumentSnapshot,
        pos: (usize, f32, usize),
    ) where
        F: Fn(&[CitationToken]) -> Option<String>,
    {
        let (block_idx, block_y, active_block) = pos;
        let block = doc.block(block_idx);
        let next_tid = if matches!(block.data, BlockData::Transclusion { .. }) {
            None
        } else {
            block.transclusion_id
        };
        if self.active.as_ref().map(|a| a.tid) == next_tid {
            return;
        }
        self.finish(ctx);
        let Some(tid) = next_tid else {
            return;
        };
        let Some(slot) = doc.transclusion_slot(tid) else {
            return;
        };
        let span = doc
            .transclusion_span_at(block_idx)
            .map_or(block_idx..block_idx + 1, |(_, r)| r);
        let in_span = |idx: usize| idx >= span.start && idx < span.end;
        let is_hovered = ctx.params.transclusion.hovered_block.is_some_and(in_span);
        let is_active = in_span(active_block);
        let is_selected = ctx.params.selected_blocks.iter().copied().any(in_span);
        let focused = is_active || is_selected;
        let show_box = is_hovered || focused;
        let fill_slot = show_box.then(|| {
            let (_, fill_col) = ctx.palette.transclusion_box_colors(focused, false);
            ctx.sink.push_rounded_rect(
                Rect {
                    x: ctx.margin_x - TRANSCLUSION_BOX_OUTSET_X_PX,
                    y: block_y - 4.0,
                    width: ctx.frame_typo.measure_px + TRANSCLUSION_BOX_OUTSET_X_PX * 2.0,
                    height: 32.0,
                },
                (TRANSCLUSION_CORNER_RADIUS_PX, 0.0),
                fill_col,
                ctx.scale,
            )
        });
        self.active = Some(ActiveSpanFrame {
            tid,
            first_block_idx: span.start,
            span_end: span.end,
            target: slot.target.clone(),
            start_y: block_y,
            end_y: block_y,
            show_box,
            focused,
            fill_slot,
        });
    }

    pub(super) fn after_block(&mut self, block_y: f32, height: f32) {
        if let Some(ref mut active) = self.active {
            active.end_y = active.end_y.max(block_y + height);
        }
    }

    pub(super) fn finish<F>(&mut self, ctx: &mut FrameContext<'_, F>)
    where
        F: Fn(&[CitationToken]) -> Option<String>,
    {
        let Some(active) = self.active.take() else {
            return;
        };
        let total_h = (active.end_y - active.start_y).max(28.0);
        let box_rect = Rect {
            x: ctx.margin_x - TRANSCLUSION_BOX_OUTSET_X_PX,
            y: active.start_y - 4.0,
            width: ctx.frame_typo.measure_px + TRANSCLUSION_BOX_OUTSET_X_PX * 2.0,
            height: total_h + 6.0,
        };
        if let Some(slot_idx) = active.fill_slot {
            ctx.sink.update_rounded_rect_bounds(
                slot_idx,
                box_rect,
                (TRANSCLUSION_CORNER_RADIUS_PX, 0.0),
                ctx.scale,
            );
        }
        if active.show_box {
            let (border_col, _) = ctx.palette.transclusion_box_colors(active.focused, false);
            ctx.sink.push_rounded_rect(
                box_rect,
                (TRANSCLUSION_CORNER_RADIUS_PX, 1.0),
                border_col,
                ctx.scale,
            );
        }
        ctx.transclusion_rects.push(VisibleTransclusionRect {
            block_idx: active.first_block_idx,
            span_end: active.span_end,
            target: active.target,
            needs_attention: false,
            x: box_rect.x,
            y: box_rect.y,
            width: box_rect.width,
            height: box_rect.height,
        });
    }
}

/// Renders a placeholder `BlockData::Transclusion` block (pending, unconfigured, missing, or
/// rejected nested target) as a quiet rounded status box.
pub(super) fn render_transclusion_block<F>(
    ctx: &mut FrameContext<'_, F>,
    doc: &DocumentSnapshot,
    block_id: u64,
    target: &str,
    state: &BlockPassState,
) -> f32
where
    F: Fn(&[CitationToken]) -> Option<String>,
{
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return render_placeholder_box(ctx, target, &TransclusionStatus::Unconfigured, state);
    }
    match doc.transclusion_slot(block_id).map(|s| &s.state) {
        Some(TransclusionSlotState::Status(status)) => {
            render_placeholder_box(ctx, target, status, state)
        }
        _ => render_loading_box(ctx, trimmed, state),
    }
}

fn render_loading_box<F>(
    ctx: &mut FrameContext<'_, F>,
    target: &str,
    state: &BlockPassState,
) -> f32
where
    F: Fn(&[CitationToken]) -> Option<String>,
{
    let label = format!("Loading transcluded document: {target}");
    render_status_box(ctx, target, &label, false, state)
}

fn render_placeholder_box<F>(
    ctx: &mut FrameContext<'_, F>,
    target: &str,
    status: &TransclusionStatus,
    state: &BlockPassState,
) -> f32
where
    F: Fn(&[CitationToken]) -> Option<String>,
{
    let is_error = !matches!(status, TransclusionStatus::Unconfigured);
    let msg = match status {
        TransclusionStatus::Unconfigured => "Transclude a document…".to_owned(),
        TransclusionStatus::Missing { target: t } => format!("Document not found: {t}"),
        TransclusionStatus::NestedTransclusion { target: t } => {
            format!("Cannot transclude {t}: target document contains transclusions")
        }
    };
    render_status_box(ctx, target, &msg, is_error, state)
}

fn render_status_box<F>(
    ctx: &mut FrameContext<'_, F>,
    target: &str,
    msg: &str,
    is_error: bool,
    state: &BlockPassState,
) -> f32
where
    F: Fn(&[CitationToken]) -> Option<String>,
{
    let measure = ctx.frame_typo.measure_px;
    let h = TRANSCLUSION_PLACEHOLDER_HEIGHT_PX;
    let box_rect = Rect {
        x: ctx.margin_x - TRANSCLUSION_BOX_OUTSET_X_PX,
        y: state.block_y + 2.0,
        width: measure + TRANSCLUSION_BOX_OUTSET_X_PX * 2.0,
        height: h - 6.0,
    };
    let (border_col, fill_col) = ctx
        .palette
        .transclusion_box_colors(state.is_active || state.is_selected, is_error);
    ctx.sink.push_rounded_rect(
        box_rect,
        (TRANSCLUSION_CORNER_RADIUS_PX, 0.0),
        fill_col,
        ctx.scale,
    );
    ctx.sink.push_rounded_rect(
        box_rect,
        (TRANSCLUSION_CORNER_RADIUS_PX, 1.0),
        border_col,
        ctx.scale,
    );
    let ink = if is_error {
        ctx.palette.ink
    } else {
        ctx.palette.muted_ink
    };
    draw_status_text(ctx, msg, box_rect, ink);
    ctx.transclusion_rects.push(VisibleTransclusionRect {
        block_idx: state.block_idx,
        span_end: state.block_idx + 1,
        target: target.to_owned(),
        needs_attention: true,
        x: box_rect.x,
        y: box_rect.y,
        width: box_rect.width,
        height: box_rect.height,
    });
    h
}

fn draw_status_text<F>(
    ctx: &mut FrameContext<'_, F>,
    label: &str,
    box_rect: Rect,
    color: [f32; 4],
) where
    F: Fn(&[CitationToken]) -> Option<String>,
{
    let mut cfg = ctx.frame_typo.clone();
    cfg.font_size_px = (ctx.frame_typo.font_size_px * 0.78).clamp(11.5, 13.5);
    cfg.alignment = AlignmentMode::RaggedRight;
    cfg.measure_px = (box_rect.width - 156.0).max(120.0);
    let layout = ctx.layout_engine.layout_plain(label, &cfg);
    let text_x = box_rect.x + 14.0;
    let text_y = box_rect.y + ((box_rect.height - layout.total_height) * 0.5).max(8.0);
    let style = GlyphDrawStyle::new(color, ctx.palette.paper, ctx.scale, ctx.params.raster_mode);
    for line in &layout.lines {
        let base_y = text_y + line.baseline_y;
        for g in &line.glyphs {
            ctx.sink
                .emit_positioned_glyph(g, (text_x, base_y), style, ctx.atlas);
        }
    }
}
