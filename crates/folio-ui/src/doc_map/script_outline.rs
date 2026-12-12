//! Screenplay Outline scene cards (`SceneHeading`), `O(log B)` eighths-of-a-page timing,
//! Synopsis comment previews, and distinct miniature block silhouettes for `UnifiedDocumentMap`.

use super::draw_blocks::{fill_bordered_quad, fill_simple_quad};
use super::widget::{
    CollapsedDotLayout, DrawPalette, ItemHighlight, compute_collapsed_dot_layout,
    draw_chevron_quads, draw_collapsed_heading_dots, draw_landmark_highlight_rect,
};
use super::{
    CHEVRON_W, CollapsedMatchSummary, DocumentMapBlockKind, DocumentMapItem,
    DocumentMapItemVisual, HEADING_GAP, LandmarkItemBase, PAD_X, RIGHT_PAD_X,
    assemble_landmark_item, ellipsize_heading_for_width, section_child_x,
};
use folio_core::{BlockFlags, DocumentSnapshot, ScriptElementKind};
use folio_typo::{
    TypographyConfig, dual_dialogue_pair_at, format_eighths_of_page, screenplay_page_body_height_px,
};
use iced::advanced::text::{self as adv_text, Renderer as TextRenderer};
use iced::{Color, Font, Pixels, Point, Rectangle, Size};

/// Structural outline rank for `SceneHeading` (strictly below Markdown `#`..`######` levels `1..=6`).
pub(super) const SCENE_HEADING_RANK: u8 = 7;

/// Default screenplay page body height in logical pixels when no custom `TypographyConfig` is supplied.
pub(super) fn default_script_page_body_height_px() -> f64 {
    f64::from(screenplay_page_body_height_px(&TypographyConfig::default()))
}

/// Computes the exclusive upper block index of the scene starting at `scene_idx` in `O(log B)`.
///
/// A scene extends up to the next `SceneHeading` or any Markdown heading (`#`..`######`),
/// whichever comes first.
pub(super) fn scene_section_end_index(snapshot: &DocumentSnapshot, scene_idx: usize) -> usize {
    let n = snapshot.block_count();
    let next_scene = snapshot.next_scene_heading_after(scene_idx).unwrap_or(n);
    let next_md = snapshot.section_end_index(scene_idx, 6);
    next_scene.min(next_md)
}

/// Computes the exclusive upper block index of any outline landmark (`rank 1..=6` Markdown heading
/// or `rank 7` `SceneHeading`) in `O(log B)`.
pub(super) fn landmark_section_end_index(
    snapshot: &DocumentSnapshot,
    idx: usize,
    rank: u8,
) -> usize {
    if rank >= SCENE_HEADING_RANK {
        scene_section_end_index(snapshot, idx)
    } else {
        snapshot.section_end_index(idx, rank)
    }
}

/// Extracts the first non-empty line of the first `BlockFlags::SYNOPSIS` comment on `block_id`.
pub(super) fn extract_scene_synopsis(snapshot: &DocumentSnapshot, block_id: u64) -> Option<String> {
    let ann = snapshot.block_annotations(block_id)?;
    for comment in ann.comments() {
        if !comment.flags.contains(BlockFlags::SYNOPSIS) {
            continue;
        }
        let raw = comment.text.as_cow();
        if let Some(first_line) = raw.lines().map(str::trim).find(|l| !l.is_empty()) {
            return Some(first_line.to_owned());
        }
    }
    None
}

/// Classifies one screenplay block into its `DocumentMapBlockKind` in `O(log B)` (for `SceneHeading`)
/// or `O(1)` (for screenplay body elements, including Dual Dialogue pair detection).
pub(super) fn classify_script_block_kind(
    snapshot: &DocumentSnapshot,
    block_idx: usize,
    kind: ScriptElementKind,
    page_body_height_px: f64,
) -> DocumentMapBlockKind {
    match kind {
        ScriptElementKind::SceneHeading => {
            let block = snapshot.block(block_idx);
            let raw = block.data.editable_text();
            let trimmed = raw.trim();
            let title = if trimmed.is_empty() {
                "UNTITLED SCENE".to_owned()
            } else {
                trimmed.to_uppercase()
            };
            let end_idx = scene_section_end_index(snapshot, block_idx);
            let height_px = snapshot.non_omitted_height_between(block_idx, end_idx);
            let timing_label = format_eighths_of_page(height_px, page_body_height_px);
            let synopsis = extract_scene_synopsis(snapshot, block.id);
            DocumentMapBlockKind::SceneHeading {
                title,
                timing_label,
                synopsis,
            }
        }
        ScriptElementKind::Action => DocumentMapBlockKind::ScriptAction,
        ScriptElementKind::Character => {
            if dual_dialogue_pair_at(snapshot, block_idx).is_some() {
                DocumentMapBlockKind::ScriptDualDialogue
            } else {
                DocumentMapBlockKind::ScriptCharacter
            }
        }
        ScriptElementKind::Parenthetical => {
            if dual_dialogue_pair_at(snapshot, block_idx).is_some() {
                DocumentMapBlockKind::ScriptDualDialogue
            } else {
                DocumentMapBlockKind::ScriptParenthetical
            }
        }
        ScriptElementKind::Dialogue => {
            if dual_dialogue_pair_at(snapshot, block_idx).is_some() {
                DocumentMapBlockKind::ScriptDualDialogue
            } else {
                DocumentMapBlockKind::ScriptDialogue
            }
        }
        ScriptElementKind::Transition => DocumentMapBlockKind::ScriptTransition,
        ScriptElementKind::Shot => DocumentMapBlockKind::ScriptShot,
    }
}

pub(super) fn scene_heading_indent_px(parent_md_level: u8) -> f32 {
    if parent_md_level == 0 {
        0.0
    } else {
        f32::from(parent_md_level.min(3)) * 8.0
    }
}

pub(super) fn scene_child_x(parent_md_level: u8) -> f32 {
    PAD_X + scene_heading_indent_px(parent_md_level) + CHEVRON_W
}

/// Computes the left X coordinate for a body block at `block_idx` in `O(log B)` taking both
/// Markdown headings and `SceneHeading` landmarks into account.
pub(super) fn body_child_x_for_block(snapshot: &DocumentSnapshot, block_idx: usize) -> f32 {
    let prev_md = snapshot.prev_heading_before(block_idx);
    let prev_scene = snapshot.prev_scene_heading_before(block_idx);
    match (prev_md, prev_scene) {
        (Some((md_idx, md_lvl)), Some(sc_idx)) if sc_idx > md_idx => scene_child_x(md_lvl),
        (None, Some(_)) => scene_child_x(0),
        (Some((_, md_lvl)), _) => section_child_x(md_lvl),
        (None, None) => PAD_X,
    }
}

pub(super) struct SceneHeadingItemSpec<'a> {
    pub block_idx: usize,
    pub block_id: u64,
    pub parent_md_level: u8,
    pub title: &'a str,
    pub timing_label: &'a str,
    pub synopsis: Option<&'a str>,
    pub end_idx: usize,
    pub is_collapsed: bool,
    pub collapsed_matches: CollapsedMatchSummary,
    pub block_matches: Vec<usize>,
    pub has_secondary_match: bool,
    pub flags: BlockFlags,
    pub has_prev_item: bool,
    pub y: f32,
    pub pill_pos: usize,
}

pub(super) fn scene_heading_top_margin(has_prev_item: bool) -> f32 {
    if has_prev_item { 4.0 } else { 0.0 }
}

pub(super) fn build_scene_heading_item(spec: SceneHeadingItemSpec<'_>) -> (DocumentMapItem, f32) {
    let y = spec.y + scene_heading_top_margin(spec.has_prev_item);
    let has_children = spec.end_idx > spec.block_idx + 1;
    let is_collapsed = has_children && spec.is_collapsed;
    let collapsed_summary = if is_collapsed {
        spec.collapsed_matches
    } else {
        CollapsedMatchSummary::default()
    };

    let chevron_x = PAD_X + scene_heading_indent_px(spec.parent_md_level);
    let text_x = chevron_x + CHEVRON_W;
    let row_h = if spec.synopsis.is_some() { 29.0 } else { 17.5 };
    let y_top = y;
    let y_bot = y_top + row_h;

    let item = assemble_landmark_item(
        LandmarkItemBase {
            block_idx: spec.block_idx,
            block_id: spec.block_id,
            end_idx: spec.end_idx,
            is_collapsed,
            y_top,
            y_bot,
            pill_pos: spec.pill_pos,
            block_matches: spec.block_matches,
            has_secondary_match: spec.has_secondary_match,
            flags: spec.flags,
        },
        DocumentMapItemVisual::SceneHeading {
            title: spec.title.to_owned(),
            timing_label: spec.timing_label.to_owned(),
            synopsis: spec.synopsis.map(str::to_owned),
            has_children,
            collapsed: is_collapsed,
            chevron_x,
            text_x,
            collapsed_match_count: collapsed_summary.count,
            collapsed_first_match: collapsed_summary.first,
            collapsed_match_range: collapsed_summary.range,
            collapsed_secondary_hit: collapsed_summary.has_secondary,
        },
    );
    (item, y_bot + HEADING_GAP)
}

/// Computes compact silhouette dimensions for one screenplay body block.
pub(super) fn layout_script_silhouette(
    kind: &DocumentMapBlockKind,
    block_x: f32,
    avail_w: f32,
    y_top: f32,
) -> Option<(f32, DocumentMapItemVisual)> {
    match kind {
        DocumentMapBlockKind::ScriptAction => Some((
            y_top + 9.0,
            DocumentMapItemVisual::ScriptAction {
                x: block_x,
                width: avail_w,
            },
        )),
        DocumentMapBlockKind::ScriptCharacter => Some((
            y_top + 4.5,
            DocumentMapItemVisual::ScriptCharacter {
                x: block_x,
                width: avail_w,
            },
        )),
        DocumentMapBlockKind::ScriptParenthetical => Some((
            y_top + 3.5,
            DocumentMapItemVisual::ScriptParenthetical {
                x: block_x,
                width: avail_w,
            },
        )),
        DocumentMapBlockKind::ScriptDialogue => Some((
            y_top + 9.5,
            DocumentMapItemVisual::ScriptDialogue {
                x: block_x,
                width: avail_w,
            },
        )),
        DocumentMapBlockKind::ScriptDualDialogue => Some((
            y_top + 10.5,
            DocumentMapItemVisual::ScriptDualDialogue {
                x: block_x,
                width: avail_w,
            },
        )),
        DocumentMapBlockKind::ScriptTransition => Some((
            y_top + 4.5,
            DocumentMapItemVisual::ScriptTransition {
                x: block_x,
                width: avail_w,
            },
        )),
        DocumentMapBlockKind::ScriptShot => Some((
            y_top + 5.0,
            DocumentMapItemVisual::ScriptShot {
                x: block_x,
                width: avail_w,
            },
        )),
        _ => None,
    }
}

fn fill_silhouette_bar<Renderer: iced::advanced::graphics::core::Renderer>(
    renderer: &mut Renderer,
    rect: Rectangle,
    hit: ItemHighlight,
    base_color: Color,
    dp: &DrawPalette,
) {
    let color = hit.color.unwrap_or(base_color);
    if hit.is_focus {
        fill_bordered_quad(
            renderer,
            Rectangle::new(
                Point::new(rect.x - 1.5, rect.y - 1.5),
                Size::new(rect.width + 3.0, rect.height + 3.0),
            ),
            dp.focus_bg,
            dp.accent,
            2.5,
        );
    }
    fill_simple_quad(renderer, rect, color, rect.height * 0.5);
}

/// Draws miniature screenplay element silhouettes inside `UnifiedDocumentMap`.
pub(super) fn draw_script_silhouette<Renderer: iced::advanced::graphics::core::Renderer>(
    renderer: &mut Renderer,
    item: &DocumentMapItem,
    bounds: Rectangle,
    hit: ItemHighlight,
    dp: &DrawPalette,
) {
    let y = bounds.y + item.y_top;
    let strong = Color::from_rgba(dp.muted_ink.r, dp.muted_ink.g, dp.muted_ink.b, 0.56);
    let soft = dp.pill_normal;

    match item.visual {
        DocumentMapItemVisual::ScriptAction { x, width } => {
            let bx = bounds.x + x;
            fill_silhouette_bar(
                renderer,
                Rectangle::new(Point::new(bx, y), Size::new(width * 0.94, 3.0)),
                hit,
                soft,
                dp,
            );
            fill_silhouette_bar(
                renderer,
                Rectangle::new(Point::new(bx, y + 5.5), Size::new(width * 0.72, 3.0)),
                hit,
                soft,
                dp,
            );
        }
        DocumentMapItemVisual::ScriptCharacter { x, width } => {
            let cw = (width * 0.30).clamp(18.0, 56.0);
            let cx = bounds.x + x + width * 0.35;
            fill_silhouette_bar(
                renderer,
                Rectangle::new(Point::new(cx, y + 0.5), Size::new(cw, 3.2)),
                hit,
                strong,
                dp,
            );
        }
        DocumentMapItemVisual::ScriptParenthetical { x, width } => {
            let pw = (width * 0.26).clamp(16.0, 48.0);
            let px = bounds.x + x + width * 0.31;
            fill_silhouette_bar(
                renderer,
                Rectangle::new(Point::new(px, y + 0.5), Size::new(pw, 2.2)),
                hit,
                soft,
                dp,
            );
        }
        DocumentMapItemVisual::ScriptDialogue { x, width } => {
            let dx = bounds.x + x + width * 0.18;
            let dw = (width * 0.58).max(24.0);
            fill_silhouette_bar(
                renderer,
                Rectangle::new(Point::new(dx, y + 0.5), Size::new(dw, 3.0)),
                hit,
                soft,
                dp,
            );
            fill_silhouette_bar(
                renderer,
                Rectangle::new(Point::new(dx, y + 5.5), Size::new(dw * 0.82, 3.0)),
                hit,
                soft,
                dp,
            );
        }
        DocumentMapItemVisual::ScriptDualDialogue { x, width } => {
            let gap = 6.0;
            let col_w = ((width - gap) * 0.46).max(16.0);
            let left_x = bounds.x + x + (width - (col_w * 2.0 + gap)) * 0.5;
            let right_x = left_x + col_w + gap;
            for col_x in [left_x, right_x] {
                fill_silhouette_bar(
                    renderer,
                    Rectangle::new(Point::new(col_x, y + 0.5), Size::new(col_w * 0.65, 2.5)),
                    hit,
                    strong,
                    dp,
                );
                fill_silhouette_bar(
                    renderer,
                    Rectangle::new(Point::new(col_x, y + 5.0), Size::new(col_w, 2.5)),
                    hit,
                    soft,
                    dp,
                );
                fill_silhouette_bar(
                    renderer,
                    Rectangle::new(Point::new(col_x, y + 8.5), Size::new(col_w * 0.8, 2.2)),
                    hit,
                    soft,
                    dp,
                );
            }
        }
        DocumentMapItemVisual::ScriptTransition { x, width } => {
            let tw = (width * 0.28).clamp(18.0, 52.0);
            let tx = bounds.x + x + (width - tw).max(0.0);
            fill_silhouette_bar(
                renderer,
                Rectangle::new(Point::new(tx, y + 0.5), Size::new(tw, 3.0)),
                hit,
                strong,
                dp,
            );
        }
        DocumentMapItemVisual::ScriptShot { x, width } => {
            let bx = bounds.x + x;
            let pip_col = hit.color.unwrap_or(dp.accent);
            fill_simple_quad(
                renderer,
                Rectangle::new(Point::new(bx, y + 0.5), Size::new(3.0, 3.5)),
                pip_col,
                1.0,
            );
            fill_silhouette_bar(
                renderer,
                Rectangle::new(
                    Point::new(bx + 5.5, y + 0.8),
                    Size::new((width - 5.5).max(14.0) * 0.86, 3.0),
                ),
                hit,
                strong,
                dp,
            );
        }
        _ => {}
    }
}

/// Draws a collapsible screenplay `SceneHeading` landmark row with timing badge and optional
/// Synopsis preview line.
pub(super) fn draw_scene_heading_item<Renderer>(
    renderer: &mut Renderer,
    item: &DocumentMapItem,
    bounds: Rectangle,
    hit: ItemHighlight,
    dp: &DrawPalette,
) where
    Renderer: iced::advanced::graphics::core::Renderer + TextRenderer<Font = Font>,
{
    let DocumentMapItemVisual::SceneHeading {
        ref title,
        ref timing_label,
        ref synopsis,
        has_children,
        collapsed,
        chevron_x,
        text_x,
        collapsed_match_count,
        ref collapsed_match_range,
        collapsed_secondary_hit,
        ..
    } = item.visual
    else {
        return;
    };

    let row_y = bounds.y + item.y_top;
    let row_h = item.y_bot - item.y_top;
    let title_h = if synopsis.is_some() { 16.0 } else { row_h };
    let dots: CollapsedDotLayout = compute_collapsed_dot_layout(
        dp,
        collapsed,
        collapsed_match_count,
        collapsed_match_range,
        collapsed_secondary_hit,
    );

    draw_landmark_highlight_rect(renderer, bounds, (text_x, row_y, row_h), hit, dp);

    if has_children {
        draw_chevron_quads(
            renderer,
            bounds.x + chevron_x + 5.0,
            row_y + title_h * 0.5,
            collapsed,
            dp.muted_ink,
        );
    }

    let timing_w = if timing_label.is_empty() {
        0.0
    } else {
        ((timing_label.len() as f32) * 5.6 + 8.0).clamp(32.0, 56.0)
    };
    let text_w = (bounds.width - text_x - RIGHT_PAD_X - dots.reserve_px - timing_w).max(24.0);
    draw_scene_text_line(
        renderer,
        &ellipsize_heading_for_width(title, text_w, 10.2),
        Rectangle::new(Point::new(bounds.x + text_x, row_y), Size::new(text_w, title_h)),
        (10.2, iced::font::Weight::Semibold, adv_text::Alignment::Left),
        dp.ink,
    );

    if !timing_label.is_empty() {
        let timing_x = bounds.x + bounds.width - RIGHT_PAD_X - dots.reserve_px - timing_w;
        draw_scene_text_line(
            renderer,
            timing_label,
            Rectangle::new(Point::new(timing_x, row_y), Size::new(timing_w, title_h)),
            (9.2, iced::font::Weight::Normal, adv_text::Alignment::Right),
            dp.muted_ink,
        );
    }

    if let Some(syn) = synopsis {
        let syn_w = (bounds.width - text_x - RIGHT_PAD_X).max(24.0);
        let syn_y = row_y + title_h;
        let syn_h = (row_h - title_h).max(10.0);
        draw_scene_text_line(
            renderer,
            &ellipsize_heading_for_width(syn, syn_w, 9.5),
            Rectangle::new(Point::new(bounds.x + text_x, syn_y), Size::new(syn_w, syn_h)),
            (9.5, iced::font::Weight::Normal, adv_text::Alignment::Left),
            dp.muted_ink,
        );
    }

    if dots.has_any() {
        draw_collapsed_heading_dots(
            renderer,
            Point::new(bounds.x + bounds.width - RIGHT_PAD_X, row_y + title_h * 0.5),
            dots.primary_focus,
            dots.secondary_color,
            dp,
        );
    }
}

fn draw_scene_text_line<Renderer>(
    renderer: &mut Renderer,
    content: &str,
    clip: Rectangle,
    style: (f32, iced::font::Weight, adv_text::Alignment),
    color: Color,
) where
    Renderer: iced::advanced::graphics::core::Renderer + TextRenderer<Font = Font>,
{
    let (size_px, weight, align_x) = style;
    let anchor_x = match align_x {
        adv_text::Alignment::Right => clip.x + clip.width,
        _ => clip.x,
    };
    renderer.fill_text(
        adv_text::Text {
            content: content.to_owned(),
            bounds: Size::new(f32::INFINITY, clip.height),
            size: Pixels(size_px),
            line_height: adv_text::LineHeight::default(),
            font: Font {
                weight,
                ..Font::DEFAULT
            },
            align_x,
            align_y: iced::alignment::Vertical::Center,
            shaping: adv_text::Shaping::Advanced,
            wrapping: adv_text::Wrapping::None,
        },
        Point::new(anchor_x, clip.y + clip.height * 0.5),
        color,
        clip,
    );
}
