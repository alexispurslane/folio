//! Prose block rendering (cached static fast path and live cursor/selection overlay path),
//! inline code pills, and pixel-accurate range highlights.

use crate::theme::ThemePalette;
use folio_core::{
    BlockData, CalloutKind, CitationToken, DisplayProjection, project_block_data_with_offsets,
    resolve_citation_label_at,
};
use folio_spell::{GhostKind, SpellSpan};
use folio_typo::{
    BULLET_INDENT_PX, BlockCacheKey, BlockCacheLookup, CALLOUT_HEADER_H_PX, CALLOUT_PAD_X_PX,
    FullBlockPayload, GlyphAtlas, MathLayoutEngine, NUMBERED_INDENT_PX, PositionedLine,
    PositionedParagraph, RasterMode, Rect, TypographyConfig, effective_quote_indent_px,
};
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::sync::Arc;

use super::decorations::{
    CachedQuadShift, GlyphDrawStyle, QuadSink, SpellUnderlineParams, WordGhostParams,
    append_shifted_cached_quads, choose_glyph_color, emit_active_word_ghost,
    emit_entity_tag_underlines, emit_spell_underlines, hash_spell_spans, sentence_range_around,
};
use super::motion_effects::{
    DisplayInlineFlash, active_whole_block_flash, block_has_active_flash, inline_flashes_for_block,
    resolve_flash_bg,
};
use super::screenplay::right_align_paragraph;
use super::{
    BlockQuadStyleKey, CachedBlockQuads, CanvasRangeFlash, FocusDimmingMode, FrameContext,
    LocalCitationRect, LocalLinkRect, VisibleCitationRect, VisibleLinkKind, VisibleLinkRect,
};

/// Returns the horizontal text indent and vertical top pad for a given `BlockData`
/// at `measure_px` (shrinking blockquote indentation gracefully on narrow mobile screens).
pub(crate) fn block_content_insets_for_measure(
    data: &BlockData,
    focused: bool,
    measure_px: f32,
) -> (f32, f32) {
    match data {
        BlockData::BulletItem { .. } => (BULLET_INDENT_PX, 0.0),
        BlockData::NumberedItem { .. } => (NUMBERED_INDENT_PX, 0.0),
        BlockData::Quote { .. } => (effective_quote_indent_px(measure_px), 0.0),
        BlockData::Callout { .. } => (CALLOUT_PAD_X_PX, CALLOUT_HEADER_H_PX),
        BlockData::Code { .. } => (14.0, 14.0),
        BlockData::Latex { .. } if focused => (14.0, 14.0),
        BlockData::Table { .. } if focused => (14.0, 14.0),
        _ => (0.0, 0.0),
    }
}

/// Per-block metadata passed into prose rendering.
pub(super) struct ProseBlockSpec<'a> {
    pub(super) data: &'a BlockData,
    pub(super) generation: u64,
    pub(super) effective_labels_epoch: u64,
    pub(super) block_idx: usize,
    /// Stable identity `(doc_id, Block::id)` for edit-stable reflow while the caret is in the block.
    pub(super) lineage: (u64, u64),
    pub(super) cursor_in_block: Option<usize>,
    pub(super) origin: (f32, f32),
    pub(super) is_dimmed: bool,
    pub(super) is_selected: bool,
    pub(super) bg_override: Option<[f32; 4]>,
    pub(super) right_align_width: Option<f32>,
    pub(super) typo: &'a TypographyConfig,
}

fn focus_lamp_dim_blend(
    params: &super::DocumentFrameParams,
    block_idx: usize,
) -> Option<f32> {
    if params.focus_dimming == FocusDimmingMode::Off || !params.focus_filter.is_none() {
        return None;
    }
    let (outgoing, incoming, progress) = params.motion.focus_lamp?;
    if outgoing == incoming {
        return None;
    }
    if block_idx == outgoing {
        Some(progress.clamp(0.0, 1.0))
    } else if block_idx == incoming {
        Some((1.0 - progress).clamp(0.0, 1.0))
    } else {
        None
    }
}

fn block_measured_height(
    data: &BlockData,
    laid: &PositionedParagraph,
    font_size_px: f32,
) -> f32 {
    match data {
        BlockData::Script { kind, .. } => folio_typo::script_block_height(*kind, laid, font_size_px),
        _ => laid.total_height,
    }
}

struct LiveLineHighlights<'a> {
    active_sentence_disp: &'a Option<Range<usize>>,
    sel_disp: &'a Option<Range<usize>>,
    search_disp: &'a Option<Range<usize>>,
    panel_search_disp: &'a [(Range<usize>, bool)],
    spell_focus_disp: &'a Option<Range<usize>>,
    inline_flashes: &'a [DisplayInlineFlash],
    whole_block_flash: Option<CanvasRangeFlash>,
    sel_covers_whole_empty: bool,
}

struct StaticEmitParams<'a> {
    proj: &'a DisplayProjection,
    laid: &'a PositionedParagraph,
    local_origin_x: f32,
    base_bg: [f32; 4],
    is_dimmed_block: bool,
    is_selected_block: bool,
    tone: super::BlockRenderTone,
    spell_spans: &'a [SpellSpan],
    palette: &'a ThemePalette,
    typo: &'a TypographyConfig,
    scale: f32,
    raster_mode: RasterMode,
    math_engine: Option<&'a MathLayoutEngine>,
}

struct InlineBoxStyle<'a> {
    origin: (f32, f32),
    base_bg: [f32; 4],
    is_dimmed: bool,
    is_quote: bool,
    font_size_px: f32,
    scale: f32,
    raster_mode: RasterMode,
    palette: &'a ThemePalette,
}

pub(super) fn render_prose_block<F>(ctx: &mut FrameContext<'_, F>, spec: &ProseBlockSpec<'_>) -> f32
where
    F: Fn(&[CitationToken]) -> Option<String>,
{
    let cache_key = BlockCacheKey::new(spec.generation, spec.effective_labels_epoch, spec.typo);
    let has_selection_overlap = ctx
        .selection
        .as_ref()
        .is_some_and(|r| r.start.block <= spec.block_idx && spec.block_idx <= r.end.block);
    let has_search_overlap = !ctx.in_transclusion
        && (ctx
            .search_match
            .as_ref()
            .is_some_and(|r| r.start.block <= spec.block_idx && spec.block_idx <= r.end.block)
            || ctx.has_panel_search_spans(spec.block_idx));
    let focused_spell_range = (!ctx.in_transclusion)
        .then(|| {
            ctx.params
                .spell
                .focused_issue
                .as_ref()
                .and_then(|(b, r)| (*b == spec.block_idx).then_some(r.clone()))
        })
        .flatten();
    let spell_spans: Option<Arc<[SpellSpan]>> = if !ctx.in_transclusion && ctx.params.spell.enabled
    {
        ctx.params
            .spell
            .cache
            .as_ref()
            .and_then(|c| c.block_spans(spec.generation, ctx.params.spell.dict_epoch))
    } else {
        None
    };
    let spell_slice: &[SpellSpan] = spell_spans.as_deref().unwrap_or(&[]);

    let lamp_dim_blend = (!ctx.in_transclusion)
        .then(|| focus_lamp_dim_blend(ctx.params, spec.block_idx))
        .flatten();

    let has_flash_overlap = !ctx.in_transclusion
        && block_has_active_flash(&ctx.params.motion.range_flashes, spec.block_idx);

    let is_selected_block_handle_endpoint = ctx.show_touch_handles
        && !ctx.params.selected_blocks.is_empty()
        && (ctx.params.selected_blocks.iter().next() == Some(&spec.block_idx)
            || ctx.params.selected_blocks.iter().next_back() == Some(&spec.block_idx));

    if (spec.bg_override.is_none() || matches!(spec.data, BlockData::Callout { .. }))
        && spec.cursor_in_block.is_none()
        && !has_selection_overlap
        && !is_selected_block_handle_endpoint
        && !has_search_overlap
        && !has_flash_overlap
        && focused_spell_range.is_none()
        && lamp_dim_blend.is_none()
        && ctx.params.motion.surface_bg_override.is_none()
    {
        return render_cached_static_prose(ctx, spec, cache_key, spell_slice);
    }

    render_live_prose(
        ctx,
        spec,
        cache_key,
        spell_slice,
        focused_spell_range.as_ref(),
    )
}

fn render_cached_static_prose<F>(
    ctx: &mut FrameContext<'_, F>,
    spec: &ProseBlockSpec<'_>,
    cache_key: BlockCacheKey,
    spell_slice: &[SpellSpan],
) -> f32
where
    F: Fn(&[CitationToken]) -> Option<String>,
{
    let ox_phys = spec.origin.0 * ctx.scale;
    let ox_floor = ox_phys.floor();
    let ox_frac = ox_phys - ox_floor;
    let oy_round = (spec.origin.1 * ctx.scale).round();
    let callout_kind = match spec.data {
        BlockData::Callout { kind, .. } => Some(*kind),
        _ => None,
    };
    let tone = super::BlockRenderTone::from_flags(
        ctx.in_transclusion,
        matches!(spec.data, BlockData::Quote { .. }),
    );
    let mut style_key = BlockQuadStyleKey {
        theme: ctx.params.theme,
        surface: ctx.params.surface,
        scale_bits: ctx.scale.to_bits(),
        raster_mode: ctx.params.raster_mode,
        atlas_epoch: ctx.atlas.epoch(),
        is_dimmed_block: spec.is_dimmed,
        is_selected_block: spec.is_selected,
        origin_x_frac_bits: ox_frac.to_bits(),
        has_math_engine: ctx.math_engine.is_some(),
        spell_state_hash: hash_spell_spans(spell_slice),
        callout_kind,
        tone,
    };

    let (laid, full) = match ctx.block_cache.lookup(cache_key, style_key) {
        BlockCacheLookup::Full { layout, full, .. } => (layout, full),
        other => {
            let (projection, layout) = match other {
                BlockCacheLookup::Shaped { projection, layout } => (projection, layout),
                _ => {
                    let projection = project_prose_block(ctx, spec, None);
                    let layout = ctx
                        .layout_engine
                        .layout_projection_cached(&projection, spec.typo);
                    (projection, layout)
                }
            };
            let aligned_laid = spec
                .right_align_width
                .map(|w| right_align_paragraph(&layout, w));
            let static_params = StaticEmitParams {
                proj: &projection,
                laid: aligned_laid.as_ref().unwrap_or(&layout),
                local_origin_x: ox_frac / ctx.scale,
                base_bg: spec.bg_override.unwrap_or(ctx.palette.paper),
                is_dimmed_block: spec.is_dimmed,
                is_selected_block: spec.is_selected,
                tone,
                spell_spans: spell_slice,
                palette: &ctx.palette,
                typo: spec.typo,
                scale: ctx.scale,
                raster_mode: ctx.params.raster_mode,
                math_engine: ctx.math_engine,
            };
            let (final_epoch, built) = emit_static_block_quads(&static_params, ctx.atlas);
            style_key.atlas_epoch = final_epoch;
            ctx.block_cache.promote_full(
                cache_key,
                FullBlockPayload {
                    style_key,
                    projection,
                    layout: Arc::clone(&layout),
                    full: Arc::clone(&built),
                },
            );
            (layout, built)
        }
    };

    append_shifted_cached_quads(
        &full,
        CachedQuadShift {
            shift_x_phys: ox_floor,
            shift_y_phys: oy_round,
            origin_x_logical: spec.origin.0,
            origin_y_logical: spec.origin.1,
            block_idx: spec.block_idx,
        },
        &mut ctx.sink,
        &mut ctx.citation_rects,
        &mut ctx.link_rects,
    );
    block_measured_height(spec.data, &laid, spec.typo.font_size_px)
}

fn render_live_prose<F>(
    ctx: &mut FrameContext<'_, F>,
    spec: &ProseBlockSpec<'_>,
    cache_key: BlockCacheKey,
    spell_slice: &[SpellSpan],
    focused_spell_range: Option<&Range<usize>>,
) -> f32
where
    F: Fn(&[CitationToken]) -> Option<String>,
{
    let (proj, raw_laid) = resolve_live_layout(ctx, spec, cache_key);
    let laid = match spec.right_align_width {
        Some(w) => Arc::new(right_align_paragraph(&raw_laid, w)),
        None => raw_laid,
    };

    let active_sentence_disp: Option<Range<usize>> = if ctx.params.focus_dimming
        == FocusDimmingMode::Sentence
        && ctx.params.focus_filter.is_none()
        && let Some(raw_c) = spec.cursor_in_block
    {
        let disp_c = proj.raw_to_display(raw_c);
        Some(sentence_range_around(&proj.display_text, disp_c))
    } else {
        None
    };

    let raw_len = spec.data.editable_len();
    let block_hl = ctx.block_selection_and_search_ranges(spec.block_idx, raw_len, &proj);
    let sel_disp = block_hl.sel;
    let search_disp = block_hl.isearch;
    let panel_search_disp = block_hl.panel_search;
    let active_autocorrect_range = ctx.params.spell.active_ghost.as_ref().and_then(|g| {
        (g.block == spec.block_idx && g.kind == GhostKind::Autocorrect)
            .then(|| g.word_raw_range.clone())
    });
    let highlight_spell_range = focused_spell_range.or(active_autocorrect_range.as_ref());
    let spell_focus_disp = highlight_spell_range
        .map(|r| proj.raw_range_to_display_range(r.start.min(raw_len)..r.end.min(raw_len)));
    let sel_covers_whole_empty = ctx.selection.as_ref().is_some_and(|r| {
        raw_len == 0 && r.start.block <= spec.block_idx && r.end.block > spec.block_idx
    });

    let inline_flashes = if ctx.in_transclusion {
        Vec::new()
    } else {
        inline_flashes_for_block(
            &ctx.params.motion.range_flashes,
            spec.block_idx,
            raw_len,
            &proj,
        )
    };
    let whole_block_flash = if ctx.in_transclusion {
        None
    } else {
        active_whole_block_flash(&ctx.params.motion.range_flashes, spec.block_idx)
    };

    let highlights = LiveLineHighlights {
        active_sentence_disp: &active_sentence_disp,
        sel_disp: &sel_disp,
        search_disp: &search_disp,
        panel_search_disp: &panel_search_disp,
        spell_focus_disp: &spell_focus_disp,
        inline_flashes: &inline_flashes,
        whole_block_flash,
        sel_covers_whole_empty,
    };

    ctx.record_selection_endpoint_carets((spec.block_idx, raw_len), &proj, &laid, spec.origin);
    for line in &laid.lines {
        emit_live_prose_line(ctx, spec, line, &highlights);
    }

    for (mr, is_focused) in &panel_search_disp {
        if mr.start == mr.end {
            let local = laid.caret_rect_for_display_byte(mr.start);
            let col = if *is_focused {
                ctx.palette.search_focus_match
            } else {
                ctx.palette.search_match
            };
            ctx.sink.push_rect(
                Rect {
                    x: spec.origin.0 + local.x,
                    y: spec.origin.1 + local.y,
                    width: 2.5,
                    height: local.height.max(12.0),
                },
                col,
                ctx.scale,
            );
        }
    }

    collect_visible_citations(
        &proj,
        &laid,
        spec.block_idx,
        spec.origin,
        &mut ctx.citation_rects,
    );
    collect_visible_links(&proj, &laid, spec.block_idx, spec.origin, &mut ctx.link_rects);
    let link_underline_col = if spec.is_dimmed {
        ctx.palette.dimmed_ink
    } else {
        ctx.palette.accent
    };
    emit_continuous_link_underlines(
        &proj,
        &laid,
        spec.origin,
        (link_underline_col, ctx.scale),
        &mut ctx.sink,
    );
    let (_, entity_underline_col) = ctx.palette.entity_tag_colors(spec.is_dimmed);
    emit_entity_tag_underlines(
        &proj,
        &laid,
        spec.origin,
        (entity_underline_col, ctx.scale),
        &mut ctx.sink,
    );

    if !spell_slice.is_empty() || active_autocorrect_range.is_some() {
        let spell_params = SpellUnderlineParams {
            proj: &proj,
            laid: &laid,
            spans: spell_slice,
            cursor_in_block: spec.cursor_in_block,
            focused_range: focused_spell_range,
            autocorrect_range: active_autocorrect_range.as_ref(),
            origin: spec.origin,
            color: ctx.palette.spell_error,
            warning_color: ctx.palette.callout_colors(CalloutKind::Warning).accent,
            scale: ctx.scale,
        };
        emit_spell_underlines(&spell_params, &mut ctx.sink);
    }

    if let Some(raw_c) = spec.cursor_in_block {
        update_caret_and_ghost(ctx, spec, &proj, &laid, raw_c);
    }

    block_measured_height(spec.data, &laid, spec.typo.font_size_px)
}

/// Computes a per-block citation cache epoch incorporating both global `labels_epoch`
/// and this block's resolved occurrence labels so reordering blocks with duplicate
/// footnote citations invalidates stale `UiBlockCache` entries without churning uncited blocks.
pub(crate) fn block_citation_cache_epoch(
    labels_epoch: u64,
    doc_out: Option<&folio_cite::CitationDocOutput>,
    block_idx: usize,
) -> u64 {
    let Some(out) = doc_out else {
        return labels_epoch;
    };
    let mut h = std::collections::hash_map::DefaultHasher::new();
    labels_epoch.hash(&mut h);
    let start = out.occurrences.partition_point(|o| o.block_idx < block_idx);
    let mut idx = start;
    let mut found = false;
    while let Some(occ) = out.occurrences.get(idx) {
        if occ.block_idx != block_idx {
            break;
        }
        found = true;
        occ.byte_range.start.hash(&mut h);
        for tok in &occ.items {
            tok.key.hash(&mut h);
            tok.locator.hash(&mut h);
        }
        out.formatted.inline_labels.get(idx).hash(&mut h);
        idx += 1;
    }
    found.hash(&mut h);
    let fp = h.finish();
    if fp == 0 { 1 } else { fp }
}

fn project_prose_block<F>(
    ctx: &FrameContext<'_, F>,
    spec: &ProseBlockSpec<'_>,
    cursor_in_block: Option<usize>,
) -> Arc<DisplayProjection>
where
    F: Fn(&[CitationToken]) -> Option<String>,
{
    Arc::new(project_block_data_with_offsets(
        spec.data,
        cursor_in_block,
        |byte_start, items| {
            if let Some(ref out) = ctx.citation_output {
                resolve_citation_label_at(spec.block_idx, byte_start, items, &out.inline_labels)
            } else {
                (ctx.resolve_citation)(items)
            }
        },
    ))
}

fn resolve_live_layout<F>(
    ctx: &mut FrameContext<'_, F>,
    spec: &ProseBlockSpec<'_>,
    cache_key: BlockCacheKey,
) -> (Arc<DisplayProjection>, Arc<PositionedParagraph>)
where
    F: Fn(&[CitationToken]) -> Option<String>,
{
    if spec.cursor_in_block.is_none() {
        if let Some(hit) = ctx.block_cache.lookup_shaped(cache_key) {
            return hit;
        }
        let p = project_prose_block(ctx, spec, None);
        let l = ctx.layout_engine.layout_projection_cached(&p, spec.typo);
        ctx.block_cache
            .promote_shaped(cache_key, Arc::clone(&p), Arc::clone(&l));
        (p, l)
    } else {
        let p = project_prose_block(ctx, spec, spec.cursor_in_block);
        let l = ctx
            .layout_engine
            .layout_projection_edit_stable(&p, spec.typo, spec.lineage);
        (p, l)
    }
}

/// Inputs for resolving the exact opaque background behind one rasterized glyph so
/// subpixel/grayscale glyph compositing never overwrites search, selection, or spell highlights.
pub(super) struct GlyphBgInputs<'a> {
    pub(super) glyph_range: &'a Range<usize>,
    pub(super) panel_search: &'a [(Range<usize>, bool)],
    pub(super) isearch: Option<&'a Range<usize>>,
    pub(super) selection: Option<&'a Range<usize>>,
    pub(super) spell_focus: Option<&'a Range<usize>>,
    pub(super) whole_block_selected: bool,
    pub(super) inline_flashes: &'a [DisplayInlineFlash],
    pub(super) whole_block_flash: Option<CanvasRangeFlash>,
    pub(super) base_bg: [f32; 4],
}

/// Resolves glyph background color in exact top-to-bottom paint priority:
/// focused panel search -> normal panel search -> incremental search -> inline flash ->
/// selection -> whole-block flash -> focused spell highlight -> base background.
pub(super) fn resolve_glyph_bg(inputs: &GlyphBgInputs<'_>, palette: &ThemePalette) -> [f32; 4] {
    let overlaps = |r: &Range<usize>| {
        r.start < r.end && inputs.glyph_range.start < r.end && inputs.glyph_range.end > r.start
    };
    let mut in_panel_search = false;
    for (mr, is_focused) in inputs.panel_search {
        if overlaps(mr) {
            if *is_focused {
                return palette.search_focus_match;
            }
            in_panel_search = true;
        }
    }
    if in_panel_search || inputs.isearch.is_some_and(overlaps) {
        return palette.search_match;
    }
    let in_selection = inputs.whole_block_selected || inputs.selection.is_some_and(overlaps);
    if let Some(fl) = inputs
        .inline_flashes
        .iter()
        .rev()
        .find(|f| overlaps(&f.display_range))
    {
        return resolve_flash_bg(inputs.base_bg, in_selection, fl.kind, fl.progress, palette);
    }
    if let Some(wf) = inputs.whole_block_flash {
        return resolve_flash_bg(inputs.base_bg, in_selection, wf.kind, wf.progress, palette);
    }
    if in_selection {
        return palette.selection;
    }
    if inputs.spell_focus.is_some_and(overlaps) {
        return palette.spell_focus_bg;
    }
    inputs.base_bg
}

fn emit_live_prose_line<F>(
    ctx: &mut FrameContext<'_, F>,
    spec: &ProseBlockSpec<'_>,
    line: &PositionedLine,
    highlights: &LiveLineHighlights<'_>,
) where
    F: Fn(&[CitationToken]) -> Option<String>,
{
    emit_inline_code_pills(
        line,
        spec.origin,
        (ctx.palette.code_bg, ctx.scale),
        &mut ctx.sink,
    );

    if let Some(sfr) = highlights.spell_focus_disp {
        emit_range_highlight(
            line,
            sfr,
            spec.origin,
            (ctx.palette.spell_focus_bg, ctx.scale),
            &mut ctx.sink,
        );
    }
    if let Some(sr) = highlights.sel_disp {
        if let Some(rect) = emit_range_highlight(
            line,
            sr,
            spec.origin,
            (ctx.palette.selection, ctx.scale),
            &mut ctx.sink,
        ) {
            ctx.record_selection_rect(rect);
        }
    } else if highlights.sel_covers_whole_empty {
        let rect = Rect {
            x: spec.origin.0 + line.x_origin,
            y: spec.origin.1 + line.y_top,
            width: 10.0,
            height: line.line_height,
        };
        ctx.sink.push_rect(rect, ctx.palette.selection, ctx.scale);
        ctx.record_selection_rect(rect);
    }
    let block_base_bg = spec.bg_override.unwrap_or(ctx.palette.paper);
    for fl in highlights.inline_flashes {
        let in_sel = spec.is_selected
            || highlights.sel_disp.as_ref().is_some_and(|sr| {
                fl.display_range.start < sr.end && fl.display_range.end > sr.start
            });
        let col = resolve_flash_bg(block_base_bg, in_sel, fl.kind, fl.progress, &ctx.palette);
        emit_range_highlight(
            line,
            &fl.display_range,
            spec.origin,
            (col, ctx.scale),
            &mut ctx.sink,
        );
    }
    if let Some(mr) = highlights.search_disp {
        emit_range_highlight(
            line,
            mr,
            spec.origin,
            (ctx.palette.search_match, ctx.scale),
            &mut ctx.sink,
        );
    }
    for (mr, is_focused) in highlights.panel_search_disp {
        if mr.start < mr.end {
            let col = if *is_focused {
                ctx.palette.search_focus_match
            } else {
                ctx.palette.search_match
            };
            emit_range_highlight(line, mr, spec.origin, (col, ctx.scale), &mut ctx.sink);
        }
    }

    for g in &line.glyphs {
        let dimmed_sentence = highlights.active_sentence_disp.as_ref().is_some_and(|sr| {
            g.display_byte_range.end <= sr.start || g.display_byte_range.start >= sr.end
        });
        let base_bg = if g.style.is_code() {
            ctx.palette.code_bg
        } else {
            spec.bg_override.unwrap_or(ctx.palette.paper)
        };
        let bg = resolve_glyph_bg(
            &GlyphBgInputs {
                glyph_range: &g.display_byte_range,
                panel_search: highlights.panel_search_disp,
                isearch: highlights.search_disp.as_ref(),
                selection: highlights.sel_disp.as_ref(),
                spell_focus: highlights.spell_focus_disp.as_ref(),
                whole_block_selected: spec.is_selected,
                inline_flashes: highlights.inline_flashes,
                whole_block_flash: highlights.whole_block_flash,
                base_bg,
            },
            &ctx.palette,
        );
        let is_quote = matches!(spec.data, BlockData::Quote { .. });
        let (fg, dim_factor) = if let Some(blend) = focus_lamp_dim_blend(ctx.params, spec.block_idx)
            && !dimmed_sentence
        {
            let bright = choose_glyph_color(g.style, false, is_quote, &ctx.palette);
            let dim = choose_glyph_color(g.style, true, is_quote, &ctx.palette);
            (crate::motion::lerp_rgba(bright, dim, blend), blend)
        } else {
            let dimmed = spec.is_dimmed || dimmed_sentence;
            (
                choose_glyph_color(g.style, dimmed, is_quote, &ctx.palette),
                if dimmed { 1.0 } else { 0.0 },
            )
        };
        let draw_style =
            GlyphDrawStyle::new(fg, bg, ctx.scale, ctx.params.raster_mode).with_dim(dim_factor);
        ctx.sink
            .emit_positioned_glyph(g, spec.origin, draw_style, ctx.atlas);
        emit_glyph_decorations(
            g,
            spec.origin,
            line.baseline_y,
            (fg, ctx.palette.accent, ctx.scale),
            &mut ctx.sink,
        );
    }

    let box_style = InlineBoxStyle {
        origin: spec.origin,
        base_bg: spec.bg_override.unwrap_or(ctx.palette.paper),
        is_dimmed: spec.is_dimmed,
        is_quote: matches!(spec.data, BlockData::Quote { .. }),
        font_size_px: spec.typo.font_size_px,
        scale: ctx.scale,
        raster_mode: ctx.params.raster_mode,
        palette: &ctx.palette,
    };
    emit_inline_boxes(line, &box_style, ctx.math_engine, ctx.atlas, &mut ctx.sink);
}

fn update_caret_and_ghost<F>(
    ctx: &mut FrameContext<'_, F>,
    spec: &ProseBlockSpec<'_>,
    proj: &DisplayProjection,
    laid: &PositionedParagraph,
    raw_c: usize,
) where
    F: Fn(&[CitationToken]) -> Option<String>,
{
    let disp_c = proj.raw_to_display(raw_c);
    let local = laid.caret_rect_for_display_byte(disp_c);
    ctx.caret_viewport_rect = Rect {
        x: spec.origin.0 + local.x,
        y: spec.origin.1 + local.y,
        width: local.width,
        height: local.height,
    };

    if let Some(ref ghost) = ctx.params.spell.active_ghost
        && ghost.block == spec.block_idx
        && ghost.word_raw_range.end == raw_c
    {
        let ghost_params = WordGhostParams {
            ghost,
            laid,
            local_caret: local,
            origin: spec.origin,
            typo: spec.typo,
            palette: &ctx.palette,
            scale: ctx.scale,
            raster_mode: ctx.params.raster_mode,
        };
        ctx.word_ghost_viewport_rect =
            emit_active_word_ghost(&ghost_params, ctx.layout_engine, ctx.atlas, &mut ctx.sink);
    }
}

/// Emits block-local GPU quads and inline citation rects for an inactive prose block, retrying
/// once if `GlyphAtlas::clear()` fires mid-block so no `Full` cache entry ever holds mixed-epoch UVs.
fn emit_static_block_quads(
    params: &StaticEmitParams<'_>,
    atlas: &mut GlyphAtlas,
) -> (u64, Arc<CachedBlockQuads>) {
    for _attempt in 0..2 {
        let epoch_before = atlas.epoch();
        let built = emit_static_block_quads_once(params, atlas);
        if atlas.epoch() == epoch_before {
            return (epoch_before, Arc::new(built));
        }
    }
    let final_epoch = atlas.epoch();
    let built = emit_static_block_quads_once(params, atlas);
    (final_epoch, Arc::new(built))
}

fn emit_static_block_quads_once(
    params: &StaticEmitParams<'_>,
    atlas: &mut GlyphAtlas,
) -> CachedBlockQuads {
    let est_glyphs: usize = params.laid.lines.iter().map(|l| l.glyphs.len()).sum();
    let mut sink = QuadSink::with_capacity(est_glyphs + 8);
    let mut citation_rects = Vec::new();
    let mut link_rects = Vec::new();
    let origin = (params.local_origin_x, 0.0);

    for line in &params.laid.lines {
        emit_inline_code_pills(
            line,
            origin,
            (params.palette.code_bg, params.scale),
            &mut sink,
        );

        for g in &line.glyphs {
            let bg = if params.is_selected_block {
                params.palette.selection
            } else if g.style.is_code() {
                params.palette.code_bg
            } else {
                params.base_bg
            };
            let fg = choose_glyph_color(
                g.style,
                params.is_dimmed_block,
                params.tone.is_quote(),
                params.palette,
            );
            let draw_style = GlyphDrawStyle::new(fg, bg, params.scale, params.raster_mode)
                .with_dim(if params.is_dimmed_block { 1.0 } else { 0.0 });
            sink.emit_positioned_glyph(g, origin, draw_style, atlas);
            emit_glyph_decorations(
                g,
                origin,
                line.baseline_y,
                (fg, params.palette.accent, params.scale),
                &mut sink,
            );
        }

        let box_style = InlineBoxStyle {
            origin,
            base_bg: params.base_bg,
            is_dimmed: params.is_dimmed_block,
            is_quote: params.tone.is_quote(),
            font_size_px: params.typo.font_size_px,
            scale: params.scale,
            raster_mode: params.raster_mode,
            palette: params.palette,
        };
        emit_inline_boxes(line, &box_style, params.math_engine, atlas, &mut sink);
    }

    collect_local_citations(params.proj, params.laid, &mut citation_rects);
    collect_local_links(params.proj, params.laid, &mut link_rects);
    let link_underline_col = if params.is_dimmed_block {
        params.palette.dimmed_ink
    } else {
        params.palette.accent
    };
    emit_continuous_link_underlines(
        params.proj,
        params.laid,
        origin,
        (link_underline_col, params.scale),
        &mut sink,
    );
    let (_, entity_underline_col) = params.palette.entity_tag_colors(params.is_dimmed_block);
    emit_entity_tag_underlines(
        params.proj,
        params.laid,
        origin,
        (entity_underline_col, params.scale),
        &mut sink,
    );

    if !params.spell_spans.is_empty() {
        let spell_params = SpellUnderlineParams {
            proj: params.proj,
            laid: params.laid,
            spans: params.spell_spans,
            cursor_in_block: None,
            focused_range: None,
            autocorrect_range: None,
            origin,
            color: params.palette.spell_error,
            warning_color: params.palette.callout_colors(CalloutKind::Warning).accent,
            scale: params.scale,
        };
        emit_spell_underlines(&spell_params, &mut sink);
    }

    CachedBlockQuads {
        quads: sink.quads,
        glyph_count: sink.glyph_count,
        rect_count: sink.rect_count,
        citation_rects,
        link_rects,
    }
}

fn emit_glyph_decorations(
    g: &folio_typo::PositionedGlyph,
    origin: (f32, f32),
    baseline_y: f32,
    colors_scale: ([f32; 4], [f32; 4], f32),
    sink: &mut QuadSink,
) {
    let (fg, _accent, scale) = colors_scale;
    if g.style.is_strikethrough() {
        sink.push_rect(
            Rect {
                x: origin.0 + g.x,
                y: origin.1 + baseline_y - g.font_size * 0.28,
                width: g.advance,
                height: 1.2,
            },
            fg,
            scale,
        );
    }
    if g.style.is_underline() && !g.style.is_link() {
        sink.push_rect(
            Rect {
                x: origin.0 + g.x,
                y: origin.1 + baseline_y + 2.5,
                width: g.advance,
                height: 1.0,
            },
            fg,
            scale,
        );
    }
}

/// Emits one continuous 1 px underline per visual line across each contiguous link run,
/// bridging word spaces inside multi-word link labels (`[Chapter Two](./ch2.md)`).
fn emit_continuous_link_underlines(
    proj: &DisplayProjection,
    laid: &PositionedParagraph,
    origin: (f32, f32),
    color_scale: ([f32; 4], f32),
    sink: &mut QuadSink,
) {
    let (color, scale) = color_scale;
    let mut ranges: Vec<Range<usize>> = Vec::new();
    for run in &proj.runs {
        if !run.style.is_link() || run.display_range.is_empty() {
            continue;
        }
        if let Some(prev) = ranges.last_mut()
            && prev.end == run.display_range.start
        {
            prev.end = run.display_range.end;
        } else {
            ranges.push(run.display_range.clone());
        }
    }
    for range in ranges {
        for line in &laid.lines {
            let mut min_x = f32::INFINITY;
            let mut max_x = f32::NEG_INFINITY;
            for g in &line.glyphs {
                if g.display_byte_range.start < range.end && g.display_byte_range.end > range.start
                {
                    min_x = min_x.min(g.x);
                    max_x = max_x.max(g.x + g.advance);
                }
            }
            if min_x.is_finite() && max_x > min_x {
                sink.push_rect(
                    Rect {
                        x: origin.0 + min_x,
                        y: origin.1 + line.baseline_y + 2.5,
                        width: max_x - min_x,
                        height: 1.0,
                    },
                    color,
                    scale,
                );
            }
        }
    }
}

fn emit_inline_boxes(
    line: &PositionedLine,
    style: &InlineBoxStyle<'_>,
    math_engine: Option<&MathLayoutEngine>,
    atlas: &mut GlyphAtlas,
    sink: &mut QuadSink,
) {
    let math_fg = if style.is_dimmed {
        style.palette.dimmed_ink
    } else if style.is_quote {
        style.palette.quote_ink()
    } else {
        style.palette.ink
    };
    let draw_style = GlyphDrawStyle::new(math_fg, style.base_bg, style.scale, style.raster_mode)
        .with_dim(if style.is_dimmed { 1.0 } else { 0.0 });

    for ib in &line.inline_boxes {
        match &ib.object {
            folio_core::InlineObject::Math { tex } => {
                let Some(math_eng) = math_engine else {
                    continue;
                };
                let ml = math_eng.layout_cached(tex, style.font_size_px, false);
                sink.emit_math_layout(
                    &ml,
                    (style.origin.0 + ib.rect.x, style.origin.1 + ib.baseline_y),
                    draw_style,
                    atlas,
                );
            }
            folio_core::InlineObject::Image { .. } => {
                sink.push_rect(
                    Rect {
                        x: style.origin.0 + ib.rect.x,
                        y: style.origin.1 + ib.rect.y,
                        width: ib.rect.width,
                        height: ib.rect.height,
                    },
                    style.palette.code_bg,
                    style.scale,
                );
            }
        }
    }
}

fn line_range_x_bounds(line: &PositionedLine, display_range: &Range<usize>) -> Option<(f32, f32)> {
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    for g in &line.glyphs {
        if g.display_byte_range.start < display_range.end
            && g.display_byte_range.end > display_range.start
        {
            min_x = min_x.min(g.x);
            max_x = max_x.max(g.x + g.advance);
        }
    }
    (min_x.is_finite() && max_x > min_x).then_some((min_x, max_x))
}

fn collect_visible_citations(
    proj: &DisplayProjection,
    laid: &PositionedParagraph,
    block_idx: usize,
    origin: (f32, f32),
    out: &mut Vec<VisibleCitationRect>,
) {
    for cspan in &proj.citations {
        for line in &laid.lines {
            let Some((min_x, max_x)) = line_range_x_bounds(line, &cspan.display_range) else {
                continue;
            };
            out.push(VisibleCitationRect {
                block_idx,
                keys: cspan.keys.clone(),
                x: origin.0 + min_x,
                y: origin.1 + line.y_top,
                width: (max_x - min_x).max(8.0),
                height: line.line_height.max(16.0),
            });
        }
    }
}

fn collect_local_citations(
    proj: &DisplayProjection,
    laid: &PositionedParagraph,
    out: &mut Vec<LocalCitationRect>,
) {
    for cspan in &proj.citations {
        for line in &laid.lines {
            let Some((min_x, max_x)) = line_range_x_bounds(line, &cspan.display_range) else {
                continue;
            };
            out.push(LocalCitationRect {
                keys: cspan.keys.clone(),
                x: min_x,
                y: line.y_top,
                width: (max_x - min_x).max(8.0),
                height: line.line_height.max(16.0),
            });
        }
    }
}

fn collect_visible_links(
    proj: &DisplayProjection,
    laid: &PositionedParagraph,
    block_idx: usize,
    origin: (f32, f32),
    out: &mut Vec<VisibleLinkRect>,
) {
    for lspan in &proj.links {
        for line in &laid.lines {
            let Some((min_x, max_x)) = line_range_x_bounds(line, &lspan.display_range) else {
                continue;
            };
            out.push(VisibleLinkRect {
                block_idx,
                raw_range: lspan.raw_range.clone(),
                target: lspan.target.clone(),
                kind: VisibleLinkKind::Link,
                x: origin.0 + min_x,
                y: origin.1 + line.y_top,
                width: (max_x - min_x).max(8.0),
                height: line.line_height.max(16.0),
            });
        }
    }
    for tag in &proj.entity_tags {
        for line in &laid.lines {
            let Some((min_x, max_x)) = line_range_x_bounds(line, &tag.display_range) else {
                continue;
            };
            out.push(VisibleLinkRect {
                block_idx,
                raw_range: tag.raw_range.clone(),
                target: tag.target_name.clone(),
                kind: VisibleLinkKind::Entity,
                x: origin.0 + min_x,
                y: origin.1 + line.y_top,
                width: (max_x - min_x).max(8.0),
                height: line.line_height.max(16.0),
            });
        }
    }
}

fn collect_local_links(
    proj: &DisplayProjection,
    laid: &PositionedParagraph,
    out: &mut Vec<LocalLinkRect>,
) {
    for lspan in &proj.links {
        for line in &laid.lines {
            let Some((min_x, max_x)) = line_range_x_bounds(line, &lspan.display_range) else {
                continue;
            };
            out.push(LocalLinkRect {
                raw_range: lspan.raw_range.clone(),
                target: lspan.target.clone(),
                kind: VisibleLinkKind::Link,
                x: min_x,
                y: line.y_top,
                width: (max_x - min_x).max(8.0),
                height: line.line_height.max(16.0),
            });
        }
    }
    for tag in &proj.entity_tags {
        for line in &laid.lines {
            let Some((min_x, max_x)) = line_range_x_bounds(line, &tag.display_range) else {
                continue;
            };
            out.push(LocalLinkRect {
                raw_range: tag.raw_range.clone(),
                target: tag.target_name.clone(),
                kind: VisibleLinkKind::Entity,
                x: min_x,
                y: line.y_top,
                width: (max_x - min_x).max(8.0),
                height: line.line_height.max(16.0),
            });
        }
    }
}

pub(super) fn emit_inline_code_pills(
    line: &PositionedLine,
    origin: (f32, f32),
    color_scale: ([f32; 4], f32),
    sink: &mut QuadSink,
) {
    let (color, scale) = color_scale;
    let mut run_start: Option<f32> = None;
    let mut run_end: f32 = 0.0;
    let pad_x = 3.5_f32;
    let pill_y = origin.1 + line.y_top + 3.0;
    let pill_h = (line.line_height - 6.0).max(14.0);

    for g in &line.glyphs {
        if g.style.is_code() {
            match run_start {
                Some(_) if g.x - run_end <= 10.0 => {
                    run_end = run_end.max(g.x + g.advance);
                }
                Some(s) => {
                    sink.push_rect(
                        Rect {
                            x: origin.0 + s - pad_x,
                            y: pill_y,
                            width: (run_end - s) + pad_x * 2.0,
                            height: pill_h,
                        },
                        color,
                        scale,
                    );
                    run_start = Some(g.x);
                    run_end = g.x + g.advance;
                }
                None => {
                    run_start = Some(g.x);
                    run_end = g.x + g.advance;
                }
            }
        } else if let Some(s) = run_start.take() {
            sink.push_rect(
                Rect {
                    x: origin.0 + s - pad_x,
                    y: pill_y,
                    width: (run_end - s) + pad_x * 2.0,
                    height: pill_h,
                },
                color,
                scale,
            );
        }
    }
    if let Some(s) = run_start {
        sink.push_rect(
            Rect {
                x: origin.0 + s - pad_x,
                y: pill_y,
                width: (run_end - s) + pad_x * 2.0,
                height: pill_h,
            },
            color,
            scale,
        );
    }
}

/// Highlights `range` using `line.caret_spans` so selections advance pixel-by-pixel across
/// every glyph, justified space, trailing space, inline math box, and blank line.
pub(super) fn emit_range_highlight(
    line: &PositionedLine,
    range: &Range<usize>,
    origin: (f32, f32),
    color_scale: ([f32; 4], f32),
    sink: &mut QuadSink,
) -> Option<Rect> {
    let (color, scale) = color_scale;
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    for span in &line.caret_spans {
        let s = span.display_byte_range.start;
        let e = span.display_byte_range.end;
        if s < range.end && e > range.start {
            let total = (e - s).max(1) as f32;
            let f0 = (range.start.saturating_sub(s) as f32 / total).clamp(0.0, 1.0);
            let f1 = (range.end.min(e).saturating_sub(s) as f32 / total).clamp(0.0, 1.0);
            let w = span.x_end - span.x_start;
            let (sx, ex) = if span.is_rtl {
                (span.x_end - w * f1, span.x_end - w * f0)
            } else {
                (span.x_start + w * f0, span.x_start + w * f1)
            };
            min_x = min_x.min(sx);
            max_x = max_x.max(ex);
        }
    }
    if min_x < max_x {
        let rect = Rect {
            x: origin.0 + min_x,
            y: origin.1 + line.y_top,
            width: max_x - min_x,
            height: line.line_height,
        };
        sink.push_rect(rect, color, scale);
        Some(rect)
    } else if line.caret_spans.is_empty()
        && range.start <= line.display_byte_range.start
        && range.end > line.display_byte_range.start
    {
        let rect = Rect {
            x: origin.0,
            y: origin.1 + line.y_top,
            width: 10.0,
            height: line.line_height,
        };
        sink.push_rect(rect, color, scale);
        Some(rect)
    } else {
        None
    }
}
