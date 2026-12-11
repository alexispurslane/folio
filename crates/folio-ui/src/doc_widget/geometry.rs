//! Geometry, hit-testing, visual vertical navigation, and document query helpers for `DocumentWidget`.

use super::{DocumentWidget, LiveTabModel};
use crate::render_list::{
    VisibleBlockRect, VisibleCitationRect, VisibleLinkRect, block_content_insets,
    citation_popup_rect,
};
use folio_core::{
    BlockData, CitationTrigger, DocPos, DocumentBuffer, EditorCommand,
    detect_active_citation_trigger, project_block_data, resolve_citation_label,
};
use folio_typo::{
    AlignmentMode, ArticleFont, BlockCacheKey, TypographyConfig, effective_block_typography,
};
use iced::Rectangle;
use std::sync::Arc;

#[derive(Debug, Clone, Copy)]
pub(super) struct HitTestPoint {
    pub(super) local_x: f32,
    pub(super) local_y: f32,
    pub(super) viewport_width: f32,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct VerticalMove {
    pub(super) delta: isize,
    pub(super) extend_selection: bool,
    pub(super) viewport_width: f32,
}

impl<Message> DocumentWidget<Message> {
    pub(super) fn hit_test_pos(
        &self,
        doc: &DocumentBuffer,
        tab: &LiveTabModel,
        point: HitTestPoint,
    ) -> DocPos {
        let Ok(mut layout_engine) = self.services.layout.lock() else {
            return tab.session.cursor;
        };
        let labels = self.services.citation_labels_for_doc(tab.doc_id);

        // Prefer the exact rendered geometry from `tab.visible_blocks` so hit-testing on wrapped
        // lines 2, 3, 4+ always matches the pixels drawn on screen regardless of HiDPI scale.
        let total_blocks = doc.block_count();
        let (block_idx, block_origin_x, block_origin_y, measure) = if let Some(br) = tab
            .visible_blocks
            .iter()
            .find(|br| {
                br.block_idx < total_blocks
                    && point.local_y >= br.y
                    && point.local_y < br.y + br.height
            })
            .or_else(|| {
                if let Some(first) = tab.visible_blocks.first()
                    && first.block_idx == 0
                    && point.local_y < first.y
                {
                    Some(first)
                } else if let Some(last) = tab.visible_blocks.last()
                    && last.block_idx + 1 == total_blocks
                    && point.local_y >= last.y + last.height
                {
                    Some(last)
                } else {
                    None
                }
            }) {
            (br.block_idx, br.x, br.y, br.width)
        } else {
            let top_pad = f64::from(crate::render_list::DOCUMENT_TOP_PADDING_PX);
            let doc_y = (tab.scroll_y + f64::from(point.local_y) - top_pad).max(0.0);
            let idx = doc.block_at_y(doc_y).min(total_blocks.saturating_sub(1));
            let top = (doc.block_y_offset(idx) + top_pad - tab.scroll_y) as f32;
            let m = self
                .typo
                .measure_px
                .min((point.viewport_width - 96.0).max(240.0));
            let mx = ((point.viewport_width - m) * 0.5).max(48.0);
            (idx, mx, top, m)
        };

        let block = doc.block(block_idx);
        let data = &block.data;
        if matches!(
            data,
            BlockData::Divider
                | BlockData::DocumentMetadata(_)
                | BlockData::Image { .. }
                | BlockData::Video { .. }
                | BlockData::BibliographyEntry { .. }
        ) {
            return DocPos::new(block_idx, 0);
        }

        let is_active = block_idx == tab.session.cursor.block;
        if !is_active && matches!(data, BlockData::Latex { .. } | BlockData::Table { .. }) {
            return DocPos::new(block_idx, 0);
        }

        let (indent_x, top_inner_y) = block_content_insets(data, is_active);
        let rel_x = (point.local_x - (block_origin_x + indent_x)).max(0.0);
        let rel_y = (point.local_y - (block_origin_y + top_inner_y)).max(0.0);

        let cursor_in_block = is_active.then_some(tab.session.cursor.offset);
        let typo = block_typography_for_hit_test(data, &self.typo, measure, indent_x, is_active);
        let (proj, laid) = if cursor_in_block.is_none() {
            let block_ref = doc.block(block_idx);
            let has_cites = self.services.citation_cache.block_has_citations(
                block_ref.generation,
                tab.doc_id,
                doc.version(),
                || block_ref.data.contains_citation_start(),
            );
            let eff_epoch = if has_cites {
                self.services.citation_cache.labels_epoch()
            } else {
                0
            };
            let key = BlockCacheKey::new(block_ref.generation, eff_epoch, &typo);
            if let Some(hit) = self.services.block_cache.lookup_shaped(key) {
                hit
            } else {
                let p = Arc::new(project_block_data(data, None, |items| {
                    resolve_citation_label(items, &labels)
                }));
                let l = layout_engine.layout_projection_cached(&p, &typo);
                (p, l)
            }
        } else {
            let p = Arc::new(project_block_data(data, cursor_in_block, |items| {
                resolve_citation_label(items, &labels)
            }));
            let l = layout_engine.layout_projection_cached(&p, &typo);
            (p, l)
        };
        let disp_byte = laid.display_byte_at_point(rel_x, rel_y);
        let raw_in_block = proj.display_to_raw(disp_byte);
        doc.clamp_pos(DocPos::new(block_idx, raw_in_block))
    }

    pub(super) fn move_visual_vertical(
        &self,
        doc: &mut DocumentBuffer,
        tab: &mut LiveTabModel,
        mv: VerticalMove,
    ) {
        let Ok(mut layout_engine) = self.services.layout.lock() else {
            return;
        };
        let labels = self.services.citation_labels_for_doc(tab.doc_id);

        if mv.extend_selection {
            tab.session.ensure_shift_mark();
        } else if tab.session.mark_from_shift {
            tab.session.clear_selection();
        }

        let cur = doc.clamp_pos(tab.session.cursor);
        let prev_block = cur.block;
        let measure = self
            .typo
            .measure_px
            .min((mv.viewport_width - 96.0).max(240.0));
        let cur_data = &doc.block(cur.block).data;
        let (indent_x, _) = block_content_insets(cur_data, true);
        let proj = project_block_data(cur_data, Some(cur.offset), |items| {
            resolve_citation_label(items, &labels)
        });
        let typo = block_typography_for_hit_test(cur_data, &self.typo, measure, indent_x, true);
        let laid = layout_engine.layout_projection_cached(&proj, &typo);
        let disp_cur = proj.raw_to_display(cur.offset);
        let caret_local = laid.caret_rect_for_display_byte(disp_cur);
        let pref_x = *tab.preferred_visual_x.get_or_insert(caret_local.x);

        if let Some(next_disp) = laid.move_vertical_visual(disp_cur, mv.delta, pref_x) {
            let next_raw = proj.display_to_raw(next_disp);
            tab.session.cursor = doc.clamp_pos(DocPos::new(cur.block, next_raw));
            return;
        }

        // Cross into the previous or next block preserving horizontal visual X.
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

        let next_data = &doc.block(next_block).data;
        let (next_indent, _) = block_content_insets(next_data, true);
        let next_proj = project_block_data(next_data, Some(0), |items| {
            resolve_citation_label(items, &labels)
        });
        let next_typo =
            block_typography_for_hit_test(next_data, &self.typo, measure, next_indent, true);
        let next_laid = layout_engine.layout_projection_cached(&next_proj, &next_typo);
        let from_top = mv.delta > 0;
        let disp_target = next_laid.display_byte_on_edge_line(from_top, pref_x);
        let raw_target = next_proj.display_to_raw(disp_target);
        tab.session.cursor = doc.clamp_pos(DocPos::new(next_block, raw_target));
        if prev_block != next_block && prev_block < doc.block_count() {
            doc.commit_transient_edit(prev_block);
        }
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

pub(super) fn selected_blocks_to_markdown(doc: &DocumentBuffer, indices: &[usize]) -> String {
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

pub(crate) fn check_trigger(doc: &DocumentBuffer, cursor: DocPos) -> Option<CitationTrigger> {
    let pos = doc.clamp_pos(cursor);
    if !doc.block(pos.block).data.supports_inline_markdown() {
        return None;
    }
    let slice = doc.block_text(pos.block);
    let mut trig = detect_active_citation_trigger(&slice, pos.offset)?;
    trig.block_idx = pos.block;
    Some(trig)
}

pub(super) struct HoverUpdate {
    pub(super) block: Option<Option<VisibleBlockRect>>,
    pub(super) citation: Option<Option<VisibleCitationRect>>,
    pub(super) link: Option<Option<String>>,
}

pub(super) fn update_hover_state(
    tab: &mut LiveTabModel,
    pos: iced::Point,
    bounds: Rectangle,
) -> HoverUpdate {
    let mut block = None;
    let found = find_hovered_block(tab, pos);
    let new_idx = found.map(|b| b.block_idx);
    if new_idx != tab.hovered_block {
        tab.hovered_block = new_idx;
        block = Some(found);
    }

    let mut citation = None;
    let next_cit = find_hovered_citation(tab, pos, bounds);
    let cit_changed = match (&next_cit, &tab.hovered_citation) {
        (None, None) => false,
        (Some(a), Some(b)) => a.block_idx != b.block_idx || a.keys != b.keys,
        _ => true,
    };
    if cit_changed {
        tab.hovered_citation = next_cit.clone();
        citation = Some(next_cit);
    }

    let mut link = None;
    let next_link = find_hovered_link(tab, pos);
    let link_changed = match (&next_link, &tab.hovered_link) {
        (None, None) => false,
        (Some(a), Some(b)) => {
            a.block_idx != b.block_idx || a.raw_range != b.raw_range || a.target != b.target
        }
        _ => true,
    };
    if link_changed {
        let next_target = next_link.as_ref().map(|l| l.target.clone());
        tab.hovered_link = next_link;
        link = Some(next_target);
    }

    HoverUpdate {
        block,
        citation,
        link,
    }
}

pub(super) fn find_hovered_link(tab: &LiveTabModel, pos: iced::Point) -> Option<VisibleLinkRect> {
    tab.visible_links
        .iter()
        .find(|l| {
            pos.x >= l.x - 1.0
                && pos.x <= l.x + l.width + 1.0
                && pos.y >= l.y - 1.0
                && pos.y <= l.y + l.height + 1.0
        })
        .cloned()
}

fn find_hovered_block(tab: &LiveTabModel, pos: iced::Point) -> Option<VisibleBlockRect> {
    // Sticky control apron: keep the currently hovered block active while
    // the pointer is moving onto its left drag gripper OR its bottom `+` bar
    // so moving down to click `+` never flips hover to the next block early.
    let sticky_current = tab.hovered_block.and_then(|cur_idx| {
        tab.visible_blocks
            .iter()
            .copied()
            .find(|br| br.block_idx == cur_idx)
            .filter(|br| {
                let on_left_grip = pos.x >= (br.x - 52.0).max(0.0)
                    && pos.x <= br.x + 8.0
                    && pos.y >= br.y - 4.0
                    && pos.y <= br.y + br.height + 4.0;
                let on_bottom_plus = pos.x >= br.x
                    && pos.x <= br.x + br.width
                    && pos.y >= br.y + br.height - 16.0
                    && pos.y <= br.y + br.height + 12.0;
                on_left_grip || on_bottom_plus
            })
    });
    if sticky_current.is_some() {
        return sticky_current;
    }
    let last_idx = tab.visible_blocks.len().saturating_sub(1);
    tab.visible_blocks.iter().enumerate().find_map(|(i, &br)| {
        let extra_bot = if i == last_idx { 16.0 } else { 0.0 };
        let in_x = pos.x >= (br.x - 52.0).max(0.0) && pos.x <= br.x + br.width + 20.0;
        let in_y = pos.y >= br.y && pos.y < br.y + br.height + extra_bot;
        (in_x && in_y).then_some(br)
    })
}

fn find_hovered_citation(
    tab: &LiveTabModel,
    pos: iced::Point,
    bounds: Rectangle,
) -> Option<VisibleCitationRect> {
    // Wikipedia-style inline citation hover card hit-testing with sticky
    // bridge apron so moving the pointer onto the card keeps it open.
    let direct_cit = tab
        .visible_citations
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
    tab.hovered_citation.as_ref().and_then(|cur| {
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
