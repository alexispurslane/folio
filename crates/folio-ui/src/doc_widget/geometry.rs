//! Geometry, hit-testing, visual vertical navigation, and document query helpers for `DocumentWidget`.

use super::{DocumentViewSnapshot, LiveTabModel, SharedRenderServices};
use crate::app::AutocompleteTrigger;
use crate::render_list::{
    VisibleBlockRect, VisibleCitationRect, VisibleLinkRect, block_content_insets_for_measure,
    citation_popup_rect, right_align_paragraph,
};
use folio_core::{
    BlockData, DocPos, DocumentBuffer, DocumentSnapshot, EditorCommand,
    project_block_data_with_offsets, resolve_citation_label_at,
};
use folio_typo::{
    AlignmentMode, ArticleFont, BlockCacheKey, TypographyConfig, clamped_frame_typography,
    dual_dialogue_column_typography, dual_dialogue_pair_at, effective_block_typography,
    responsive_centered_margin_x, script_block_typography,
};
use iced::Rectangle;
use std::sync::Arc;

#[derive(Debug, Clone, Copy)]
pub(crate) struct HitTestPoint {
    pub(crate) local_x: f32,
    pub(crate) local_y: f32,
    pub(crate) viewport_width: f32,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct VerticalMove {
    pub(super) delta: isize,
    pub(super) extend_selection: bool,
    pub(super) viewport_width: f32,
}

fn dist_to_interval(x: f32, lo: f32, hi: f32) -> f32 {
    if x < lo {
        lo - x
    } else if x > hi {
        x - hi
    } else {
        0.0
    }
}

fn find_visible_block_for_point(
    visible_blocks: &[VisibleBlockRect],
    total_blocks: usize,
    point: HitTestPoint,
) -> Option<VisibleBlockRect> {
    if let Some(br) = visible_blocks.iter().copied().find(|br| {
        br.block_idx < total_blocks
            && point.local_x >= br.x
            && point.local_x < br.x + br.width
            && point.local_y >= br.y
            && point.local_y < br.y + br.height
    }) {
        return Some(br);
    }
    if let Some(br) = visible_blocks
        .iter()
        .copied()
        .filter(|br| {
            br.block_idx < total_blocks && point.local_y >= br.y && point.local_y < br.y + br.height
        })
        .min_by(|a, b| {
            let da = dist_to_interval(point.local_x, a.x, a.x + a.width);
            let db = dist_to_interval(point.local_x, b.x, b.x + b.width);
            da.total_cmp(&db)
        })
    {
        return Some(br);
    }
    if let Some(first) = visible_blocks.first().copied()
        && first.block_idx == 0
        && point.local_y < first.y
    {
        return Some(first);
    }
    if let Some(last) = visible_blocks.last().copied()
        && last.block_idx + 1 == total_blocks
        && point.local_y >= last.y + last.height
    {
        return Some(last);
    }
    None
}

struct HitTestBlockGeom {
    typo: TypographyConfig,
    indent_x: f32,
    top_inner_y: f32,
    right_align_width: Option<f32>,
}

fn resolve_hit_test_block_geom(
    snap: &DocumentSnapshot,
    block_idx: usize,
    frame_typo: &TypographyConfig,
    is_active: bool,
) -> HitTestBlockGeom {
    let data = &snap.block(block_idx).data;
    if let BlockData::Script { kind, .. } = data {
        if dual_dialogue_pair_at(snap, block_idx).is_some() {
            let (typo, metrics) = dual_dialogue_column_typography(frame_typo, *kind);
            return HitTestBlockGeom {
                typo,
                indent_x: metrics.inner_left_px,
                top_inner_y: metrics.top_spacing_px,
                right_align_width: None,
            };
        }
        let (typo, metrics) = script_block_typography(frame_typo, *kind);
        return HitTestBlockGeom {
            typo,
            indent_x: metrics.left_indent_px,
            top_inner_y: metrics.top_spacing_px,
            right_align_width: metrics.right_align.then_some(frame_typo.measure_px),
        };
    }
    let (indent_x, top_inner_y) =
        block_content_insets_for_measure(data, is_active, frame_typo.measure_px);
    let typo = block_typography_for_hit_test(data, frame_typo, frame_typo.measure_px, indent_x, is_active);
    HitTestBlockGeom {
        typo,
        indent_x,
        top_inner_y,
        right_align_width: None,
    }
}

pub(super) fn hit_test_pos_in_tab(
    services: &SharedRenderServices,
    base_typo: &TypographyConfig,
    doc: &DocumentBuffer,
    tab: &LiveTabModel,
    point: HitTestPoint,
) -> DocPos {
    let Ok(mut layout_engine) = services.layout.lock() else {
        return tab.session.cursor;
    };
    let doc_out = services.citation_cache.doc_output(tab.doc_id);
    let labels = &doc_out.inline_labels;
    let frame_typo = clamped_frame_typography(base_typo, point.viewport_width);
    let total_blocks = doc.block_count();

    let (block_idx, block_origin_x, block_origin_y, rect_insets) =
        if let Some(br) = find_visible_block_for_point(&tab.visible_blocks, total_blocks, point) {
            (
                br.block_idx,
                br.x,
                br.y,
                Some((br.content_indent_x, br.content_top_pad_y)),
            )
        } else {
            let top_pad = f64::from(crate::render_list::DOCUMENT_TOP_PADDING_PX);
            let doc_y = (tab.scroll_y + f64::from(point.local_y) - top_pad).max(0.0);
            let idx = doc.block_at_y(doc_y).min(total_blocks.saturating_sub(1));
            let top = (doc.block_y_offset(idx) + top_pad - tab.scroll_y) as f32;
            let mx = responsive_centered_margin_x(point.viewport_width, frame_typo.measure_px);
            (idx, mx, top, None)
        };

    let block = doc.block(block_idx);
    let data = &block.data;
    if matches!(
        data,
        BlockData::Divider
            | BlockData::DocumentMetadata(_)
            | BlockData::Image { .. }
            | BlockData::Video { .. }
            | BlockData::Transclusion { .. }
            | BlockData::BibliographyEntry { .. }
    ) {
        return DocPos::new(block_idx, 0);
    }

    let is_active = block_idx == tab.session.cursor.block;
    if !is_active && matches!(data, BlockData::Latex { .. } | BlockData::Table { .. }) {
        return DocPos::new(block_idx, 0);
    }

    let snap = doc.snapshot();
    let geom = resolve_hit_test_block_geom(&snap, block_idx, &frame_typo, is_active);
    let (indent_x, top_inner_y) = rect_insets.unwrap_or((geom.indent_x, geom.top_inner_y));
    let rel_x = (point.local_x - (block_origin_x + indent_x)).max(0.0);
    let rel_y = (point.local_y - (block_origin_y + top_inner_y)).max(0.0);

    let cursor_in_block = is_active.then_some(tab.session.cursor.offset);
    let (proj, raw_laid) = if cursor_in_block.is_none() {
        let block_ref = doc.block(block_idx);
        let has_cites = services.citation_cache.block_has_citations(
            block_ref.generation,
            tab.doc_id,
            doc.version(),
            || block_ref.data.contains_citation_start(),
        );
        let eff_epoch = if has_cites {
            crate::render_list::prose::block_citation_cache_epoch(
                services.citation_cache.labels_epoch(),
                Some(&doc_out),
                block_idx,
            )
        } else {
            0
        };
        let key = BlockCacheKey::new(block_ref.generation, eff_epoch, &geom.typo);
        if let Some(hit) = services.block_cache.lookup_shaped(key) {
            hit
        } else {
            let p = Arc::new(project_block_data_with_offsets(
                data,
                None,
                |byte_start, items| resolve_citation_label_at(block_idx, byte_start, items, labels),
            ));
            let l = layout_engine.layout_projection_cached(&p, &geom.typo);
            (p, l)
        }
    } else {
        let p = Arc::new(project_block_data_with_offsets(
            data,
            cursor_in_block,
            |byte_start, items| resolve_citation_label_at(block_idx, byte_start, items, labels),
        ));
        let l = layout_engine.layout_projection_edit_stable(
            &p,
            &geom.typo,
            (tab.doc_id, doc.block(block_idx).id),
        );
        (p, l)
    };
    let laid = match geom.right_align_width {
        Some(w) => Arc::new(right_align_paragraph(&raw_laid, w)),
        None => raw_laid,
    };
    let disp_byte = laid.display_byte_at_point(rel_x, rel_y);
    let raw_in_block = proj.display_to_raw(disp_byte);
    doc.clamp_pos(DocPos::new(block_idx, raw_in_block))
}

/// Resolves the viewport-local caret rectangle for `pos` using the exact same layout path as
/// hit-testing, falling back to block bounds for non-textual blocks (`Divider`, `Image`, `Video`,
/// `Transclusion`, `DocumentMetadata`, `BibliographyEntry`).
fn caret_rect_for_pos_in_tab(
    services: &SharedRenderServices,
    base_typo: &TypographyConfig,
    doc: &DocumentBuffer,
    tab: &LiveTabModel,
    target: (DocPos, f32, bool),
) -> Option<folio_typo::Rect> {
    let (pos, viewport_width, is_end) = target;
    let clamped = doc.clamp_pos(pos);
    let data = &doc.block(clamped.block).data;
    let frame_typo = clamped_frame_typography(base_typo, viewport_width);
    let top_pad = f64::from(crate::render_list::DOCUMENT_TOP_PADDING_PX);
    let line_h = frame_typo.font_size_px * frame_typo.line_height_mult;
    if matches!(
        data,
        BlockData::Divider
            | BlockData::DocumentMetadata(_)
            | BlockData::Image { .. }
            | BlockData::Video { .. }
            | BlockData::Transclusion { .. }
            | BlockData::BibliographyEntry { .. }
    ) {
        let (bx, by, bw, bh) = tab
            .visible_blocks
            .iter()
            .find(|br| br.block_idx == clamped.block)
            .map_or_else(
                || {
                    let top = (doc.block_y_offset(clamped.block) + top_pad - tab.scroll_y) as f32;
                    let mx = responsive_centered_margin_x(viewport_width, frame_typo.measure_px);
                    let h = doc.block(clamped.block).height().max(line_h);
                    (mx, top, frame_typo.measure_px, h)
                },
                |br| (br.x, br.y, br.width, br.height),
            );
        let h = line_h.min(bh).max(14.0);
        return Some(folio_typo::Rect {
            x: if is_end { bx + bw } else { bx },
            y: if is_end { by + (bh - h).max(0.0) } else { by },
            width: 2.0,
            height: h,
        });
    }
    let Ok(mut layout_engine) = services.layout.lock() else {
        return None;
    };
    let doc_out = services.citation_cache.doc_output(tab.doc_id);
    let labels = &doc_out.inline_labels;
    let (block_origin_x, block_origin_y, rect_insets) = tab
        .visible_blocks
        .iter()
        .find(|br| br.block_idx == clamped.block)
        .map_or_else(
            || {
                let top = (doc.block_y_offset(clamped.block) + top_pad - tab.scroll_y) as f32;
                let mx = responsive_centered_margin_x(viewport_width, frame_typo.measure_px);
                (mx, top, None)
            },
            |br| (br.x, br.y, Some((br.content_indent_x, br.content_top_pad_y))),
        );
    let is_active = clamped.block == tab.session.cursor.block;
    let snap = doc.snapshot();
    let geom = resolve_hit_test_block_geom(&snap, clamped.block, &frame_typo, is_active);
    let (indent_x, top_inner_y) = rect_insets.unwrap_or((geom.indent_x, geom.top_inner_y));
    let proj = Arc::new(project_block_data_with_offsets(
        data,
        is_active.then_some(tab.session.cursor.offset),
        |byte_start, items| resolve_citation_label_at(clamped.block, byte_start, items, labels),
    ));
    let raw_laid = if is_active {
        layout_engine.layout_projection_edit_stable(
            &proj,
            &geom.typo,
            (tab.doc_id, doc.block(clamped.block).id),
        )
    } else {
        layout_engine.layout_projection_cached(&proj, &geom.typo)
    };
    let laid = match geom.right_align_width {
        Some(w) => Arc::new(right_align_paragraph(&raw_laid, w)),
        None => raw_laid,
    };
    let local = laid.caret_rect_for_display_byte(proj.raw_to_display(clamped.offset));
    Some(folio_typo::Rect {
        x: block_origin_x + indent_x + local.x,
        y: block_origin_y + top_inner_y + local.y,
        width: local.width,
        height: local.height,
    })
}

/// Computes fresh viewport-local start/end caret rects for an active selection (inline or
/// promoted whole-block) immediately after a touch gesture updates selection without waiting for
/// a draw round-trip.
pub(super) fn compute_selection_handle_endpoints_in_tab(
    services: &SharedRenderServices,
    base_typo: &TypographyConfig,
    doc: &DocumentBuffer,
    tab: &LiveTabModel,
    viewport_width: f32,
) -> Option<crate::render_list::SelectionHandleEndpoints> {
    let sel = super::pointer::active_selection_span(tab, doc)?;
    let start_caret =
        caret_rect_for_pos_in_tab(services, base_typo, doc, tab, (sel.start, viewport_width, false))?;
    let end_caret =
        caret_rect_for_pos_in_tab(services, base_typo, doc, tab, (sel.end, viewport_width, true))?;
    Some(crate::render_list::SelectionHandleEndpoints {
        start_caret,
        end_caret,
    })
}

pub(super) fn move_visual_vertical_in_tab(
    services: &super::SharedRenderServices,
    base_typo: &TypographyConfig,
    doc: &mut DocumentBuffer,
    tab: &mut LiveTabModel,
    mv: VerticalMove,
) {
    let Ok(mut layout_engine) = services.layout.lock() else {
        return;
    };
    let doc_out = services.citation_cache.doc_output(tab.doc_id);
    let labels = &doc_out.inline_labels;

    if mv.extend_selection {
        tab.session.ensure_shift_mark();
    } else if tab.session.mark_from_shift {
        tab.session.clear_selection();
    }

    let cur = doc.clamp_pos(tab.session.cursor);
    let prev_block = cur.block;
    let frame_typo = clamped_frame_typography(base_typo, mv.viewport_width);
    let margin_x = responsive_centered_margin_x(mv.viewport_width, frame_typo.measure_px);
    let snap = doc.snapshot();
    let cur_geom = resolve_hit_test_block_geom(&snap, cur.block, &frame_typo, true);
    let cur_origin_x = block_text_origin_x(&snap, cur.block, &frame_typo, margin_x, &cur_geom);
    let cur_data = &snap.block(cur.block).data;
    let proj = project_block_data_with_offsets(cur_data, Some(cur.offset), |byte_start, items| {
        resolve_citation_label_at(cur.block, byte_start, items, labels)
    });
    let raw_laid = layout_engine.layout_projection_edit_stable(
        &proj,
        &cur_geom.typo,
        (tab.doc_id, snap.block(cur.block).id),
    );
    let laid = match cur_geom.right_align_width {
        Some(w) => Arc::new(right_align_paragraph(&raw_laid, w)),
        None => raw_laid,
    };
    let disp_cur = proj.raw_to_display(cur.offset);
    let caret_local = laid.caret_rect_for_display_byte(disp_cur);
    let pref_viewport_x = *tab
        .preferred_visual_x
        .get_or_insert(cur_origin_x + caret_local.x);
    let cur_local_pref_x = (pref_viewport_x - cur_origin_x).max(0.0);

    if let Some(next_disp) = laid.move_vertical_visual(disp_cur, mv.delta, cur_local_pref_x) {
        let next_raw = proj.display_to_raw(next_disp);
        tab.session.cursor = doc.clamp_pos(DocPos::new(cur.block, next_raw));
        return;
    }

    // Cross into the previous or next block preserving horizontal viewport visual X.
    let next_block = if mv.delta < 0 {
        if cur.block == 0 {
            return;
        }
        cur.block - 1
    } else {
        if cur.block + 1 >= doc.block_count() {
            return;
        }
        cur.block + 1
    };

    let next_geom = resolve_hit_test_block_geom(&snap, next_block, &frame_typo, true);
    let next_origin_x = block_text_origin_x(&snap, next_block, &frame_typo, margin_x, &next_geom);
    let next_data = &snap.block(next_block).data;
    let next_proj = project_block_data_with_offsets(next_data, Some(0), |byte_start, items| {
        resolve_citation_label_at(next_block, byte_start, items, labels)
    });
    let next_raw_laid = layout_engine.layout_projection_cached(&next_proj, &next_geom.typo);
    let next_laid = match next_geom.right_align_width {
        Some(w) => Arc::new(right_align_paragraph(&next_raw_laid, w)),
        None => next_raw_laid,
    };
    let from_top = mv.delta > 0;
    let next_local_pref_x = (pref_viewport_x - next_origin_x).max(0.0);
    let disp_target = next_laid.display_byte_on_edge_line(from_top, next_local_pref_x);
    let raw_target = next_proj.display_to_raw(disp_target);
    tab.session.cursor = doc.clamp_pos(DocPos::new(next_block, raw_target));
    if prev_block != next_block && prev_block < doc.block_count() {
        doc.commit_transient_edit(prev_block);
    }
}

fn block_text_origin_x(
    snap: &DocumentSnapshot,
    block_idx: usize,
    frame_typo: &TypographyConfig,
    margin_x: f32,
    geom: &HitTestBlockGeom,
) -> f32 {
    if let BlockData::Script { kind, .. } = &snap.block(block_idx).data
        && let Some(pair) = dual_dialogue_pair_at(snap, block_idx)
        && pair.right_range.contains(&block_idx)
    {
        let (_, metrics) = dual_dialogue_column_typography(frame_typo, *kind);
        return margin_x + metrics.right_column_offset_px + metrics.inner_left_px;
    }
    margin_x + geom.indent_x
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct EntityFocusCacheKey {
    buffer_id: u64,
    doc_id: u64,
    metadata_generation: Option<u64>,
    canonical_name: String,
}

impl SharedRenderServices {
    /// Returns a cached `Arc<EntityFocusMatcher>` keyed by `(doc_id, metadata_generation, canonical_name)`
    /// so active Entity Focus Pass does not rebuild Aho-Corasick on every draw frame.
    pub fn cached_entity_focus_matcher(
        &self,
        doc_id: u64,
        doc: &DocumentSnapshot,
        canonical_name: &str,
    ) -> Arc<folio_core::EntityFocusMatcher> {
        use std::collections::HashMap;
        use std::sync::{Mutex, OnceLock};

        const MAX_CACHED_MATCHERS: usize = 32;
        static CACHE: OnceLock<
            Mutex<HashMap<EntityFocusCacheKey, Arc<folio_core::EntityFocusMatcher>>>,
        > = OnceLock::new();

        let metadata_generation = (doc.block_count() > 0)
            .then(|| doc.block(0))
            .filter(|b| matches!(b.data, BlockData::DocumentMetadata(_)))
            .map(|b| b.generation);
        let key = EntityFocusCacheKey {
            buffer_id: doc.buffer_id,
            doc_id,
            metadata_generation,
            canonical_name: canonical_name.to_owned(),
        };
        let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
        if let Ok(guard) = cache.lock()
            && let Some(hit) = guard.get(&key)
        {
            return Arc::clone(hit);
        }
        let built = Arc::new(folio_core::EntityFocusMatcher::from_snapshot(
            doc,
            canonical_name,
        ));
        if let Ok(mut guard) = cache.lock() {
            if guard.len() >= MAX_CACHED_MATCHERS {
                guard.clear();
            }
            guard.insert(key, Arc::clone(&built));
        }
        built
    }
}

pub(super) fn block_typography_for_hit_test(
    data: &BlockData,
    base: &TypographyConfig,
    measure: f32,
    indent_x: f32,
    is_active: bool,
) -> TypographyConfig {
    let mut frame_typo = base.clone();
    frame_typo.measure_px = measure;
    frame_typo.display_scale = 1.0;
    if let Some(prose_typo) = effective_block_typography(data, &frame_typo) {
        return prose_typo;
    }
    let mut t = frame_typo;
    match data {
        BlockData::Code { .. } => {
            t.article_font = ArticleFont::IaWriterMono;
            t.font_size_px = (base.font_size_px * 0.86).max(12.0);
            t.alignment = AlignmentMode::RaggedRight;
            t.enable_hyphenation = false;
            t.enable_ligatures = false;
            t.measure_px = (measure - 28.0).max(160.0);
        }
        BlockData::Latex { .. } if is_active => {
            t.article_font = ArticleFont::IaWriterMono;
            t.font_size_px = (base.font_size_px * 0.88).max(12.0);
            t.alignment = AlignmentMode::RaggedRight;
            t.enable_hyphenation = false;
            t.enable_ligatures = false;
            t.measure_px = (measure - 28.0).max(160.0);
        }
        BlockData::Table { .. } if is_active => {
            t.article_font = ArticleFont::IaWriterMono;
            t.font_size_px = (base.font_size_px * 0.84).max(12.0);
            t.alignment = AlignmentMode::RaggedRight;
            t.enable_hyphenation = false;
            t.enable_ligatures = false;
            t.measure_px = (measure - 28.0).max(160.0);
        }
        _ => {
            t.measure_px = (measure - indent_x).max(160.0);
        }
    }
    t
}

pub(crate) fn selected_blocks_to_markdown(doc: &DocumentBuffer, indices: &[usize]) -> String {
    let mut parts = Vec::with_capacity(indices.len());
    for &idx in indices {
        if idx < doc.block_count() {
            let b = doc.block(idx);
            let ord = doc.numbered_ordinal(idx);
            let mut part = String::new();
            folio_core::write_block_annotations_markdown(
                doc.block_annotations_or_empty(b.id),
                &mut part,
            );
            part.push_str(&b.data.to_markdown(ord));
            parts.push(part);
        }
    }
    parts.join("\n\n")
}

pub(crate) fn check_trigger(doc: &DocumentBuffer, cursor: DocPos) -> Option<AutocompleteTrigger> {
    crate::app::detect_active_autocomplete_trigger(doc, cursor)
}

pub(super) struct HoverUpdate {
    pub(super) block: Option<Option<crate::render_list::HoveredBlock>>,
    pub(super) citation: Option<Option<VisibleCitationRect>>,
    pub(super) link: Option<Option<String>>,
}

fn resolve_block_insert_edge(br: VisibleBlockRect, pos: iced::Point) -> crate::render_list::BlockInsertEdge {
    if crate::render_list::HoveredBlock::allows_top_insert(br)
        && br.y >= 0.0
        && pos.y < br.y + br.height * 0.5
    {
        crate::render_list::BlockInsertEdge::Top
    } else {
        crate::render_list::BlockInsertEdge::Bottom
    }
}

pub(super) fn compute_hover_update(
    view: &DocumentViewSnapshot,
    pos: iced::Point,
    bounds: Rectangle,
) -> HoverUpdate {
    let found = find_hovered_block(view, pos)
        .map(|br| crate::render_list::HoveredBlock::new(br, resolve_block_insert_edge(br, pos)));
    let new_key = found.map(|hb| (hb.rect.block_idx, hb.insert_edge));
    let block = (new_key != view.hover.block).then_some(found);

    let next_cit = find_hovered_citation(view, pos, bounds);
    let cit_changed = match (&next_cit, &view.hover.citation) {
        (None, None) => false,
        (Some(a), Some(b)) => a.block_idx != b.block_idx || a.keys != b.keys,
        _ => true,
    };
    let citation = cit_changed.then_some(next_cit);

    let visible_links = view.latest_visible_links();
    let next_target = find_hovered_link(&visible_links, pos).map(|l| match l.kind {
        crate::render_list::VisibleLinkKind::Link => l.target,
        crate::render_list::VisibleLinkKind::Entity => format!("Entity: {}", l.target),
    });
    let link = (next_target != view.hover.link).then_some(next_target);

    HoverUpdate {
        block,
        citation,
        link,
    }
}

pub(super) fn find_hovered_link(
    visible_links: &[VisibleLinkRect],
    pos: iced::Point,
) -> Option<VisibleLinkRect> {
    visible_links
        .iter()
        .find(|l| {
            pos.x >= l.x - 1.0
                && pos.x <= l.x + l.width + 1.0
                && pos.y >= l.y - 1.0
                && pos.y <= l.y + l.height + 1.0
        })
        .cloned()
}

fn find_hovered_block(
    view: &DocumentViewSnapshot,
    pos: iced::Point,
) -> Option<VisibleBlockRect> {
    // Sticky control apron: keep the currently hovered block active while
    // the pointer is moving onto its left drag gripper, its bottom `+` bar,
    // or block 0's top `+` bar so moving to click `+` never drops hover early.
    let visible_blocks = view.latest_visible_blocks();
    let sticky_current = view.hover.block.and_then(|(cur_idx, cur_edge)| {
        visible_blocks
            .iter()
            .copied()
            .find(|br| br.block_idx == cur_idx)
            .filter(|br| {
                let on_left_grip = pos.x >= (br.x - 52.0).max(0.0)
                    && pos.x <= br.x + 8.0
                    && pos.y >= br.y - 4.0
                    && pos.y <= br.y + br.height + 4.0;
                let on_bottom_plus = cur_edge == crate::render_list::BlockInsertEdge::Bottom
                    && pos.x >= br.x
                    && pos.x <= br.x + br.width
                    && pos.y >= br.y + br.height - 16.0
                    && pos.y <= br.y + br.height + 12.0;
                let on_top_plus = cur_edge == crate::render_list::BlockInsertEdge::Top
                    && br.block_idx == 0
                    && br.y >= 0.0
                    && pos.x >= br.x
                    && pos.x <= br.x + br.width
                    && pos.y >= (br.y - 24.0).max(0.0)
                    && pos.y <= br.y + 12.0;
                on_left_grip || on_bottom_plus || on_top_plus
            })
    });
    if sticky_current.is_some() {
        return sticky_current;
    }
    let last_idx = visible_blocks.len().saturating_sub(1);
    if let Some(exact) = visible_blocks.iter().enumerate().find_map(|(i, &br)| {
        let extra_top = if br.block_idx == 0 { 24.0 } else { 0.0 };
        let extra_bot = if i == last_idx { 16.0 } else { 0.0 };
        let in_x = pos.x >= br.x && pos.x <= br.x + br.width;
        let in_y = pos.y >= (br.y - extra_top).max(0.0) && pos.y < br.y + br.height + extra_bot;
        (in_x && in_y).then_some(br)
    }) {
        return Some(exact);
    }
    visible_blocks.iter().enumerate().find_map(|(i, &br)| {
        let extra_top = if br.block_idx == 0 { 24.0 } else { 0.0 };
        let extra_bot = if i == last_idx { 16.0 } else { 0.0 };
        let in_x = pos.x >= (br.x - 52.0).max(0.0) && pos.x <= br.x + br.width + 20.0;
        let in_y = pos.y >= (br.y - extra_top).max(0.0) && pos.y < br.y + br.height + extra_bot;
        (in_x && in_y).then_some(br)
    })
}

fn find_hovered_citation(
    view: &DocumentViewSnapshot,
    pos: iced::Point,
    bounds: Rectangle,
) -> Option<VisibleCitationRect> {
    // Wikipedia-style inline citation hover card hit-testing with sticky
    // bridge apron so moving the pointer onto the card keeps it open.
    let visible_citations = view.latest_visible_citations();
    let direct_cit = visible_citations
        .iter()
        .find(|c| {
            pos.x >= c.x - 2.0
                && pos.x <= c.x + c.width + 2.0
                && pos.y >= c.y - 2.0
                && pos.y <= c.y + c.height + 2.0
        })
        .cloned();
    if direct_cit.is_some() {
        return direct_cit;
    }
    view.hover.citation.as_ref().and_then(|cur| {
        let (cx, cy, cw, ch) = citation_popup_rect(cur, bounds.width, bounds.height);
        let in_card = pos.x >= cx - 6.0
            && pos.x <= cx + cw + 6.0
            && pos.y >= cy - 10.0
            && pos.y <= cy + ch + 10.0;
        let min_y = cy.min(cur.y);
        let max_y = (cy + ch).max(cur.y + cur.height);
        let in_bridge = pos.x >= cur.x.min(cx) - 4.0
            && pos.x <= (cur.x + cur.width).max(cx + cw) + 4.0
            && pos.y >= min_y - 4.0
            && pos.y <= max_y + 4.0;
        (in_card || in_bridge).then(|| cur.clone())
    })
}

pub(crate) fn is_buffer_mutating_command(cmd: EditorCommand) -> bool {
    matches!(
        cmd,
        EditorCommand::InsertNewline
            | EditorCommand::ExitBlockNewline
            | EditorCommand::InsertTab
            | EditorCommand::ConvertScriptKind(_)
            | EditorCommand::ToggleDualDialogue
            | EditorCommand::DeleteBackwardChar
            | EditorCommand::DeleteForwardChar
            | EditorCommand::KillLine
            | EditorCommand::KillRegion
            | EditorCommand::KillForwardWord
            | EditorCommand::KillBackwardWord
            | EditorCommand::Yank
            | EditorCommand::YankPop
    )
}

/// Returns `true` when pane-local `pos` hits an active inline word-ghost rect (`→ correction`
/// or completion suffix).
///
/// Keeps the left boundary tight at `ghost_rect.x - 2 px` (right at the caret) so tapping back
/// into the typed word moves the caret instead of accepting the ghost, while giving touch taps
/// generous rightward (`min 44 px` width + `10 px` slop) and vertical (`±8 px`) reach so short
/// completions are effortless to tap on phones.
#[must_use]
pub fn hit_test_word_ghost(
    ghost_rect: folio_typo::Rect,
    pos: iced::Point,
    is_touch: bool,
) -> bool {
    if !ghost_rect.x.is_finite()
        || !ghost_rect.y.is_finite()
        || !ghost_rect.width.is_finite()
        || !ghost_rect.height.is_finite()
        || !pos.x.is_finite()
        || !pos.y.is_finite()
        || ghost_rect.width <= 0.0
        || ghost_rect.height <= 0.0
    {
        return false;
    }
    let (min_w, pad_right, pad_y) = if is_touch {
        (44.0, 10.0, 8.0)
    } else {
        (0.0, 4.0, 2.0)
    };
    let left = ghost_rect.x - 2.0;
    let right = ghost_rect.x + ghost_rect.width.max(min_w) + pad_right;
    let top = ghost_rect.y - pad_y;
    let bottom = ghost_rect.y + ghost_rect.height + pad_y;
    pos.x >= left && pos.x <= right && pos.y >= top && pos.y <= bottom
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc_widget::snapshot::{
        HoverViewSnapshot, ViewportViewSnapshot, VisibleMediaSnapshot,
    };
    use crate::render_list::{
        BlockInsertEdge, FocusFilter, FrameCursorState, VisibleBlockRect, VisibleLinkKind,
    };
    use folio_core::{BlockType, DocPos, DocumentBuffer, DocumentIndexHub, SharedDocument};
    use iced::{Point, Rectangle, keyboard};
    use std::collections::BTreeSet;
    use std::sync::Arc;

    fn make_view(
        blocks: Vec<VisibleBlockRect>,
        hover_block: Option<(usize, BlockInsertEdge)>,
    ) -> DocumentViewSnapshot {
        let doc = SharedDocument::new(
            1,
            DocumentBuffer::from_markdown("One\n\nTwo"),
            DocumentIndexHub::new(),
        );
        DocumentViewSnapshot {
            tab_id: 1,
            doc_id: 1,
            doc,
            cursor_state: FrameCursorState {
                cursor: DocPos::ZERO,
                selection: None,
                isearch_match: None,
                show_touch_handles: false,
            },
            viewport: ViewportViewSnapshot {
                scroll_y: 0.0,
                last_drawn_scroll_y: 0.0,
                width: 900.0,
                height: 700.0,
                origin_x: 0.0,
                origin_y: 0.0,
                images_layout_epoch: 0,
                last_synced_images_epoch: 0,
                comment_anchors_sig: 0,
            },
            hover: HoverViewSnapshot {
                block: hover_block,
                citation: None,
                link: None,
            },
            media: VisibleMediaSnapshot {
                images: Arc::from([]),
                videos: Arc::from([]),
                transclusions: Arc::from([]),
                metadata: None,
            },
            ime_preedit: None,
            shared_caret_rect: Arc::new(std::sync::Mutex::new(folio_typo::Rect {
                x: 0.0,
                y: 0.0,
                width: 2.0,
                height: 18.0,
            })),
            shared_drawn_geometry: Arc::new(std::sync::Mutex::new(None)),
            last_selection_rect: None,
            last_selection_handles: None,
            word_ghost_rect: None,
            visible_blocks: Arc::from(blocks),
            visible_citations: Arc::from([]),
            visible_links: Arc::from([VisibleLinkRect {
                block_idx: 0,
                raw_range: 0..16,
                x: 100.0,
                y: 50.0,
                width: 60.0,
                height: 16.0,
                target: "Captain Mara".into(),
                kind: VisibleLinkKind::Entity,
            }]),
            selected_blocks: BTreeSet::new(),
            active_word_ghost: None,
            focus_filter: FocusFilter::default(),
            is_drag_selecting: false,
            touch_selection_active: false,
            touch_long_press_fired_seq: None,
            pending_link_press_pos: None,
            current_modifiers: keyboard::Modifiers::empty(),
            has_pending_prefix: false,
        }
    }

    fn rect(block_idx: usize, y: f32) -> VisibleBlockRect {
        VisibleBlockRect {
            block_idx,
            block_type: BlockType::Text,
            x: 120.0,
            y,
            width: 500.0,
            height: 40.0,
            content_indent_x: 0.0,
            content_top_pad_y: 0.0,
            grip_y: y,
        }
    }

    #[test]
    fn resolve_block_insert_edge_and_hover_update_enforce_top_edge_rules() {
        let b0 = rect(0, 40.0);
        let b0_scrolled = rect(0, -10.0);
        let b1 = rect(1, 100.0);

        // Top half of visible block 0 -> Top; midpoint and below -> Bottom.
        assert_eq!(resolve_block_insert_edge(b0, Point::new(200.0, 40.0)), BlockInsertEdge::Top);
        assert_eq!(resolve_block_insert_edge(b0, Point::new(200.0, 59.9)), BlockInsertEdge::Top);
        assert_eq!(resolve_block_insert_edge(b0, Point::new(200.0, 60.0)), BlockInsertEdge::Bottom);
        assert_eq!(resolve_block_insert_edge(b0, Point::new(200.0, 75.0)), BlockInsertEdge::Bottom);
        // Scrolled-off block 0, DocumentMetadata at block 0, and non-zero blocks always resolve to Bottom.
        let mut b0_meta = rect(0, 40.0);
        b0_meta.block_type = folio_core::BlockType::DocumentMetadata;
        assert_eq!(
            resolve_block_insert_edge(b0_meta, Point::new(200.0, 45.0)),
            BlockInsertEdge::Bottom
        );
        assert_eq!(
            resolve_block_insert_edge(b0_scrolled, Point::new(200.0, 5.0)),
            BlockInsertEdge::Bottom
        );
        assert_eq!(
            resolve_block_insert_edge(b1, Point::new(200.0, 105.0)),
            BlockInsertEdge::Bottom
        );

        let bounds = Rectangle::new(Point::ORIGIN, iced::Size::new(900.0, 700.0));
        let view_same = make_view(vec![b0, b1], Some((0, BlockInsertEdge::Top)));
        let upd_same = compute_hover_update(&view_same, Point::new(150.0, 50.0), bounds);
        assert!(upd_same.block.is_none(), "unchanged hover key emits None");
        assert_eq!(upd_same.link, Some(Some("Entity: Captain Mara".into())));

        let upd_flip = compute_hover_update(&view_same, Point::new(200.0, 75.0), bounds);
        assert_eq!(
            upd_flip.block.flatten().map(|h| (h.rect.block_idx, h.insert_edge)),
            Some((0, BlockInsertEdge::Bottom))
        );
    }

    #[test]
    fn find_hovered_block_handles_margins_sticky_aprons_and_edge_exclusivity() {
        let b0 = rect(0, 40.0);
        let b1 = rect(1, 110.0);
        let view_none = make_view(vec![b0, b1], None);

        // Top 24px margin above block 0 hits block 0; above that misses.
        assert_eq!(find_hovered_block(&view_none, Point::new(200.0, 16.0)), Some(b0));
        assert_eq!(find_hovered_block(&view_none, Point::new(200.0, 15.0)), None);
        // Gap between block 0 (ends 80) and block 1 (starts 110): no extra top margin for block 1.
        assert_eq!(find_hovered_block(&view_none, Point::new(200.0, 95.0)), None);
        // Last block gets 16px bottom apron (110 + 40 = 150 -> up to < 166).
        assert_eq!(find_hovered_block(&view_none, Point::new(200.0, 165.0)), Some(b1));
        assert_eq!(find_hovered_block(&view_none, Point::new(200.0, 166.0)), None);
        // Fallback left/right grip margin (`x - 52`..`x + width + 20`).
        assert_eq!(find_hovered_block(&view_none, Point::new(70.0, 120.0)), Some(b1));
        assert_eq!(find_hovered_block(&view_none, Point::new(635.0, 120.0)), Some(b1));
        assert_eq!(find_hovered_block(&view_none, Point::new(65.0, 120.0)), None);
        assert_eq!(find_hovered_block(&view_none, Point::new(645.0, 120.0)), None);

        // Sticky bottom `+` apron holds block 0 when Bottom edge is active, not when Top is active.
        let view_b0_bot = make_view(vec![b0, b1], Some((0, BlockInsertEdge::Bottom)));
        assert_eq!(find_hovered_block(&view_b0_bot, Point::new(200.0, 90.0)), Some(b0));
        assert_eq!(find_hovered_block(&view_b0_bot, Point::new(200.0, 93.0)), None);
        // Sticky left grip apron holds block 0 at `x - 52..=x + 8`, `y - 4..=y + h + 4`.
        assert_eq!(find_hovered_block(&view_b0_bot, Point::new(72.0, 83.0)), Some(b0));
        assert_eq!(find_hovered_block(&view_b0_bot, Point::new(72.0, 85.0)), None);

        let view_b0_top = make_view(vec![b0, b1], Some((0, BlockInsertEdge::Top)));
        assert_eq!(find_hovered_block(&view_b0_top, Point::new(200.0, 90.0)), None);
        assert_eq!(find_hovered_block(&view_b0_top, Point::new(200.0, 20.0)), Some(b0));
    }
}
