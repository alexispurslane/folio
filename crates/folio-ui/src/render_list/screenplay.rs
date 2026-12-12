//! Screenplay per-block `Courier Prime` rendering, Dual Dialogue two-column layout,
//! right-aligned `Transition` layout adjustment, soft page-break hairlines, and
//! ephemeral `FocusFilter` matching.

use super::decorations::GlyphDrawStyle;
use super::{BlockPassState, FocusFilter, FrameContext, ProsePlacement, VisibleBlockRect};
use folio_core::{
    Block, BlockData, BlockFlags, CitationToken, DocPos, DocumentSnapshot, MeasuredHeightEntry,
    ScriptElementKind, canonical_character_name,
};
use folio_typo::{
    AlignmentMode, DualDialoguePair, PositionedParagraph, Rect, TypographyConfig,
    dual_dialogue_block_tree_height, dual_dialogue_column_typography,
    screenplay_page_body_height_px, script_block_typography,
};
use std::ops::Range;

/// Returns `true` when `doc.block(block_idx)` matches `filter` and should render at full contrast.
///
/// Runs in `O(1)` local scan back at most through the current dialogue turn.
pub fn block_matches_focus_filter(
    doc: &DocumentSnapshot,
    block_idx: usize,
    filter: &FocusFilter,
) -> bool {
    if block_idx >= doc.block_count() {
        return false;
    }
    match filter {
        FocusFilter::None => true,
        FocusFilter::Flags(mask) => {
            let blk = doc.block(block_idx);
            let mut flags = doc.block_flags(blk.id);
            if blk.omitted {
                flags = flags.with(BlockFlags::OMITTED);
            }
            flags.intersects(*mask)
        }
        FocusFilter::Speaker { canonical_name } => {
            let (target, _) = canonical_character_name(canonical_name);
            if target.is_empty() {
                return false;
            }
            speaker_turn_canonical_name(doc, block_idx).is_some_and(|name| name == target)
        }
    }
}

/// Returns the canonical uppercase speaker name for the dialogue turn containing `block_idx`
/// (`Character`, `Parenthetical`, or `Dialogue`), or `None` outside a dialogue turn.
pub(crate) fn speaker_turn_canonical_name(doc: &DocumentSnapshot, block_idx: usize) -> Option<String> {
    if block_idx >= doc.block_count() {
        return None;
    }
    let data = &doc.block(block_idx).data;
    match data {
        BlockData::Script {
            kind: ScriptElementKind::Character,
            ..
        } => {
            let raw = data.editable_text();
            let (canon, _) = canonical_character_name(&raw);
            (!canon.is_empty()).then_some(canon)
        }
        BlockData::Script {
            kind: ScriptElementKind::Parenthetical | ScriptElementKind::Dialogue,
            ..
        } => {
            let mut cur = block_idx;
            while cur > 0 {
                cur -= 1;
                match &doc.block(cur).data {
                    BlockData::Script {
                        kind: ScriptElementKind::Character,
                        ..
                    } => {
                        let raw = doc.block(cur).data.editable_text();
                        let (canon, _) = canonical_character_name(&raw);
                        return (!canon.is_empty()).then_some(canon);
                    }
                    BlockData::Script {
                        kind: ScriptElementKind::Parenthetical | ScriptElementKind::Dialogue,
                        ..
                    } => continue,
                    _ => return None,
                }
            }
            None
        }
        _ => None,
    }
}

/// Shifts every visual line of `laid` flush to the right edge of `measure_px`, keeping glyphs,
/// inline boxes, caret spans, selection highlights, wavy underlines, and hit-testing aligned.
pub(crate) fn right_align_paragraph(
    laid: &PositionedParagraph,
    measure_px: f32,
) -> PositionedParagraph {
    let mut out = laid.clone();
    for line in &mut out.lines {
        let shift = if line.width > 0.0 {
            (measure_px - line.width).max(0.0)
        } else {
            (measure_px - 2.0).max(0.0)
        };
        if shift <= 0.0 {
            continue;
        }
        line.x_origin += shift;
        for g in &mut line.glyphs {
            g.x += shift;
        }
        for ib in &mut line.inline_boxes {
            ib.rect.x += shift;
        }
        for cs in &mut line.caret_spans {
            cs.x_start += shift;
            cs.x_end += shift;
        }
    }
    out
}

/// Returns `(left_indent_px, top_spacing_px)` for a single-column screenplay element.
pub(super) fn script_block_insets(
    frame_typo: &TypographyConfig,
    kind: ScriptElementKind,
) -> (f32, f32) {
    let (_, metrics) = script_block_typography(frame_typo, kind);
    (metrics.left_indent_px, metrics.top_spacing_px)
}

/// Renders one single-column `BlockData::Script` block using `Courier Prime` metrics.
pub(super) fn render_script_block<F>(
    ctx: &mut FrameContext<'_, F>,
    block: &Block,
    kind: ScriptElementKind,
    state: &BlockPassState,
) -> f32
where
    F: Fn(&[CitationToken]) -> Option<String>,
{
    let (typo, metrics) = script_block_typography(&ctx.frame_typo, kind);
    let right_align_width = metrics.right_align.then_some(ctx.frame_typo.measure_px);
    ctx.render_standard_prose(
        block,
        state,
        ProsePlacement {
            origin: (
                ctx.margin_x + metrics.left_indent_px,
                state.block_y + metrics.top_spacing_px,
            ),
            cursor_in_block: state.cursor_in_block,
            bg_override: None,
            right_align_width,
        },
        &typo,
    )
}

/// Inputs for rendering one paired Dual Dialogue turn group side by side.
pub(super) struct DualDialoguePassArgs<'a> {
    pub(super) doc: &'a DocumentSnapshot,
    pub(super) pair: &'a DualDialoguePair,
    pub(super) active_pos: DocPos,
    pub(super) pair_top_y: f32,
    pub(super) dragging_multi: bool,
}

/// Outcome returned after rendering one paired Dual Dialogue turn group.
pub(super) struct DualDialoguePassOutput {
    pub(super) pair_height: f32,
    pub(super) top_gap_px: f32,
    pub(super) non_omitted_height: f64,
    pub(super) caret_visible: bool,
    pub(super) next_block_idx: usize,
}

/// Renders both turns of `args.pair` side by side in two half-measure `Courier Prime` columns,
/// pushing one `VisibleBlockRect` per block and emitting `BlockSumTree`-consistent `measured_heights`.
pub(super) fn render_dual_dialogue_pair<F>(
    ctx: &mut FrameContext<'_, F>,
    args: &DualDialoguePassArgs<'_>,
    block_rects: &mut Vec<VisibleBlockRect>,
    measured_heights: &mut Vec<MeasuredHeightEntry>,
) -> DualDialoguePassOutput
where
    F: Fn(&[CitationToken]) -> Option<String>,
{
    let (left_heights, left_caret) = render_dual_column(
        ctx,
        args,
        args.pair.left_range.clone(),
        false,
        block_rects,
    );
    let (right_heights, right_caret) = render_dual_column(
        ctx,
        args,
        args.pair.right_range.clone(),
        true,
        block_rects,
    );

    let mut non_omitted_height = 0.0_f64;
    for idx in args.pair.full_range() {
        let tree_h =
            dual_dialogue_block_tree_height(args.pair, idx, &left_heights, &right_heights);
        let blk = args.doc.block(idx);
        let is_omitted = blk.omitted || args.doc.block_flags(blk.id).contains(BlockFlags::OMITTED);
        if !is_omitted {
            non_omitted_height += f64::from(tree_h);
        }
        if tree_h.is_finite()
            && tree_h >= 0.0
            && (!blk.height_state.is_measured() || (blk.height() - tree_h).abs() >= 0.01)
        {
            measured_heights.push(MeasuredHeightEntry {
                block_idx: idx,
                generation: blk.generation,
                height_px: tree_h,
            });
        }
    }

    let left_total: f32 = left_heights.iter().copied().sum();
    let right_total: f32 = right_heights.iter().copied().sum();
    let (_, char_metrics) =
        dual_dialogue_column_typography(&ctx.frame_typo, ScriptElementKind::Character);
    DualDialoguePassOutput {
        pair_height: left_total.max(right_total),
        top_gap_px: char_metrics.top_spacing_px,
        non_omitted_height,
        caret_visible: left_caret || right_caret,
        next_block_idx: args.pair.right_range.end,
    }
}

fn render_dual_column<F>(
    ctx: &mut FrameContext<'_, F>,
    args: &DualDialoguePassArgs<'_>,
    range: Range<usize>,
    is_right_column: bool,
    block_rects: &mut Vec<VisibleBlockRect>,
) -> (Vec<f32>, bool)
where
    F: Fn(&[CitationToken]) -> Option<String>,
{
    let mut heights = Vec::with_capacity(range.len());
    let mut col_y = args.pair_top_y;
    let mut caret_visible = false;

    for idx in range {
        let block_arc = args.doc.block(idx).clone();
        let kind = block_arc
            .data
            .script_kind()
            .unwrap_or(ScriptElementKind::Dialogue);
        let (col_typo, col_metrics) = dual_dialogue_column_typography(&ctx.frame_typo, kind);
        let col_x = if is_right_column {
            ctx.margin_x + col_metrics.right_column_offset_px
        } else {
            ctx.margin_x
        };

        let is_active = idx == args.active_pos.block;
        let is_selected = ctx.params.selected_blocks.contains(&idx);
        let is_dragged =
            ctx.params.dragging_block == Some(idx) || (args.dragging_multi && is_selected);
        let mut block_flags = args.doc.block_flags(block_arc.id);
        if block_arc.omitted {
            block_flags = block_flags.with(BlockFlags::OMITTED);
        }
        let is_omitted = block_flags.contains(BlockFlags::OMITTED);
        let is_dimmed = ctx.compute_block_dimmed(args.doc, idx, is_active, is_dragged || is_omitted);

        let sel_slot = ctx.push_selected_bg_rect(is_selected, col_x, col_y, col_metrics.column_width_px);
        if is_active {
            caret_visible = true;
        }

        let state = BlockPassState {
            block_idx: idx,
            block_y: col_y,
            indent_x: col_metrics.inner_left_px,
            cursor_in_block: is_active.then_some(args.active_pos.offset),
            is_active,
            is_dimmed,
            is_selected,
        };
        let col_h = ctx.render_standard_prose(
            &block_arc,
            &state,
            ProsePlacement {
                origin: (
                    col_x + col_metrics.inner_left_px,
                    col_y + col_metrics.top_spacing_px,
                ),
                cursor_in_block: state.cursor_in_block,
                bg_override: None,
                right_align_width: None,
            },
            &col_typo,
        );
        ctx.finalize_selected_bg_rect(
            sel_slot,
            Rect {
                x: col_x,
                y: col_y,
                width: col_metrics.column_width_px,
                height: col_h,
            },
        );

        if !block_flags.is_empty() {
            let flag_col = ctx.palette.primary_flag_accent(block_flags);
            let bar_x = if is_right_column {
                (col_x - 8.0).max(4.0)
            } else {
                (col_x - 10.0).max(4.0)
            };
            let bar_y = col_y + col_metrics.top_spacing_px + 1.0;
            let bar_h = (col_h - col_metrics.top_spacing_px - col_metrics.bottom_spacing_px - 2.0)
                .max(14.0);
            ctx.sink.push_rect(
                Rect {
                    x: bar_x,
                    y: bar_y,
                    width: 3.0,
                    height: bar_h,
                },
                flag_col,
                ctx.scale,
            );
        }

        block_rects.push(VisibleBlockRect {
            block_idx: idx,
            block_type: block_arc.data.block_type(),
            x: col_x,
            y: col_y,
            width: col_metrics.column_width_px,
            height: col_h,
            content_indent_x: col_metrics.inner_left_px,
            content_top_pad_y: col_metrics.top_spacing_px,
            grip_y: col_y + col_metrics.top_spacing_px + 2.0,
        });
        heights.push(col_h);
        col_y += col_h;
    }

    (heights, caret_visible)
}

/// Viewport-only `O(log B + viewport_blocks)` soft page-break hairline tracker.
///
/// Seeds cumulative non-omitted height before `visible_start` via `BlockSumTree`, then emits
/// subtle horizontal hairlines and `"Page N"` labels whenever visible non-omitted blocks cross
/// integer multiples of `page_body_h`. Omitted blocks never advance the page counter.
pub(super) struct SoftPageBreakTracker {
    page_body_h: f64,
    cum_non_omitted: f64,
}

/// One visible block or Dual Dialogue pair step fed into [`SoftPageBreakTracker`].
pub(super) struct PageBreakStep {
    pub(super) block_y: f32,
    pub(super) top_gap_px: f32,
    pub(super) rendered_height: f64,
    pub(super) non_omitted_height: f64,
    pub(super) emit: bool,
}

fn block_top_hairline_y(block_y: f32, top_gap_px: f32) -> f32 {
    if top_gap_px > 4.0 {
        block_y + top_gap_px * 0.5
    } else {
        block_y - 3.0
    }
}

impl SoftPageBreakTracker {
    pub(super) fn new(
        doc: &DocumentSnapshot,
        frame_typo: &TypographyConfig,
        visible_start: usize,
    ) -> Self {
        let page_body_h = if doc.script_block_count() > 0 {
            f64::from(screenplay_page_body_height_px(frame_typo))
        } else {
            f64::from(frame_typo.font_size_px * frame_typo.line_height_mult * 42.0)
        }
        .max(64.0);
        let cum_non_omitted = doc.non_omitted_height_between(0, visible_start);
        Self {
            page_body_h,
            cum_non_omitted,
        }
    }

    pub(super) fn advance_and_emit<F>(&mut self, ctx: &mut FrameContext<'_, F>, step: PageBreakStep)
    where
        F: Fn(&[CitationToken]) -> Option<String>,
    {
        if step.non_omitted_height <= 0.0 || !step.non_omitted_height.is_finite() {
            return;
        }
        let prev = self.cum_non_omitted;
        let next = prev + step.non_omitted_height;
        self.cum_non_omitted = next;
        if !step.emit {
            return;
        }
        let mut k = ((prev / self.page_body_h).ceil() as usize).max(1);
        let mut first_in_block = true;

        while (k as f64) * self.page_body_h < next {
            let line_y = if first_in_block {
                block_top_hairline_y(step.block_y, step.top_gap_px)
            } else {
                let target = (k as f64) * self.page_body_h;
                let frac = ((target - prev) / step.non_omitted_height).clamp(0.0, 1.0);
                step.block_y + (frac * step.rendered_height) as f32
            };
            let page_num = k + 1;
            emit_page_break_hairline(ctx, page_num, line_y);
            first_in_block = false;
            k += 1;
        }
    }
}

/// Vertical layout span of one visible block or Dual Dialogue pair for anchor placement.
pub(super) struct AnchorBlockSpan {
    pub(super) block_y: f32,
    pub(super) top_gap_px: f32,
    pub(super) block_height: f32,
}

/// Binary-searches `map` in `O(log P + visible_breaks)` for export-accurate PDF page-break
/// anchors landing within `block_range` and emits each hairline and `"Page N"` label.
pub(super) fn emit_screenplay_anchors_in_range<F>(
    ctx: &mut FrameContext<'_, F>,
    map: &folio_typo::ScreenplayPageBreakMap,
    block_range: std::ops::Range<usize>,
    span: AnchorBlockSpan,
) where
    F: Fn(&[CitationToken]) -> Option<String>,
{
    for anchor in map.anchors_in_range(block_range) {
        let line_y = if anchor.line_fraction <= 0.0 {
            block_top_hairline_y(span.block_y, span.top_gap_px)
        } else {
            let content_h = (span.block_height - span.top_gap_px).max(1.0);
            span.block_y + span.top_gap_px + anchor.line_fraction.clamp(0.0, 1.0) * content_h
        };
        emit_page_break_hairline(ctx, anchor.page_num, line_y);
    }
}

fn emit_page_break_hairline<F>(ctx: &mut FrameContext<'_, F>, page_num: usize, line_y: f32)
where
    F: Fn(&[CitationToken]) -> Option<String>,
{
    ctx.page_breaks.push((page_num, line_y));
    let measure = ctx.frame_typo.measure_px;
    ctx.sink.push_rect(
        Rect {
            x: ctx.margin_x,
            y: line_y,
            width: measure,
            height: 1.0,
        },
        ctx.palette.border,
        ctx.scale,
    );

    let label = format!("Page {page_num}");
    let mut label_typo = ctx.frame_typo.clone();
    label_typo.font_size_px = 10.5;
    label_typo.line_height_mult = 1.2;
    label_typo.alignment = AlignmentMode::RaggedRight;
    label_typo.enable_hyphenation = false;
    label_typo.enable_ligatures = false;
    label_typo.measure_px = 140.0;
    let laid = ctx.layout_engine.layout_plain(&label, &label_typo);
    let Some(first_line) = laid.lines.first() else {
        return;
    };
    let lx = (ctx.margin_x + measure - first_line.width).max(ctx.margin_x);
    let draw_style = GlyphDrawStyle {
        fg: ctx.palette.muted_ink,
        bg: ctx.palette.paper,
        scale: ctx.scale,
        raster_mode: ctx.params.raster_mode,
    };
    for g in &first_line.glyphs {
        ctx.sink
            .emit_positioned_glyph(g, (lx, line_y + 2.0), draw_style, ctx.atlas);
    }
}
