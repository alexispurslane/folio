//! Screenplay Outline scene cards (`SceneHeading`), `O(log B)` eighths-of-a-page timing,
//! Synopsis comment previews, and real per-word pill & Dual Dialogue layout for `UnifiedDocumentMap`.

use super::widget::{
    CollapsedDotLayout, DrawPalette, ItemHighlight, compute_collapsed_dot_layout,
    draw_chevron_quads, draw_collapsed_heading_dots, draw_landmark_highlight_rect,
};
use super::{
    BLOCK_GAP, CHEVRON_W, CollapsedMatchSummary, DocumentMapBlock, DocumentMapBlockKind,
    DocumentMapItem, DocumentMapItemVisual, DocumentMapPill, DualDialogueSide, HEADING_GAP,
    LandmarkItemBase, PAD_X, PillWrapSpec, RIGHT_PAD_X, assemble_landmark_item,
    ellipsize_heading_for_width, layout_word_pills, section_child_x,
};
use crate::match_review::MatchMinimapWord;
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
/// or `O(1)` (for screenplay body elements).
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
        ScriptElementKind::Character => DocumentMapBlockKind::ScriptCharacter,
        ScriptElementKind::Parenthetical => DocumentMapBlockKind::ScriptParenthetical,
        ScriptElementKind::Dialogue => DocumentMapBlockKind::ScriptDialogue,
        ScriptElementKind::Transition => DocumentMapBlockKind::ScriptTransition,
        ScriptElementKind::Shot => DocumentMapBlockKind::ScriptShot,
    }
}

/// Returns which side of a paired Dual Dialogue run `block_idx` belongs to, if any.
pub(super) fn classify_dual_dialogue_side(
    snapshot: &DocumentSnapshot,
    block_idx: usize,
) -> Option<DualDialogueSide> {
    let pair = dual_dialogue_pair_at(snapshot, block_idx)?;
    if pair.is_left(block_idx) {
        Some(DualDialogueSide::Left)
    } else {
        Some(DualDialogueSide::Right)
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

/// Geometry rectangle for one screenplay body row inside `UnifiedDocumentMap`.
#[derive(Debug, Clone, Copy)]
pub(super) struct ScriptRowRect {
    pub x: f32,
    pub width: f32,
    pub y_top: f32,
}

/// Lays out real per-word `DocumentMapPill`s for one single-column screenplay body block
/// using column proportions matching `folio_typo::script_block_typography`.
pub(super) fn layout_script_body_pills(
    kind: &DocumentMapBlockKind,
    words: &[MatchMinimapWord],
    rect: ScriptRowRect,
    pills: &mut Vec<DocumentMapPill>,
) -> Option<(f32, DocumentMapItemVisual)> {
    let row_right = rect.x + rect.width;
    let (spec, visual) = match kind {
        DocumentMapBlockKind::ScriptAction => (
            PillWrapSpec {
                start_x: rect.x,
                wrap_x: rect.x,
                max_x: row_right,
                right_align: false,
            },
            DocumentMapItemVisual::ScriptAction {
                x: rect.x,
                width: rect.width,
            },
        ),
        DocumentMapBlockKind::ScriptShot => (
            PillWrapSpec {
                start_x: rect.x,
                wrap_x: rect.x,
                max_x: row_right,
                right_align: false,
            },
            DocumentMapItemVisual::ScriptShot {
                x: rect.x,
                width: rect.width,
            },
        ),
        DocumentMapBlockKind::ScriptCharacter => {
            let start_x = rect.x + rect.width * 0.367;
            (
                PillWrapSpec {
                    start_x,
                    wrap_x: start_x,
                    max_x: row_right.max(start_x + 16.0),
                    right_align: false,
                },
                DocumentMapItemVisual::ScriptCharacter {
                    x: rect.x,
                    width: rect.width,
                    dual: None,
                },
            )
        }
        DocumentMapBlockKind::ScriptParenthetical => {
            let start_x = rect.x + rect.width * 0.267;
            let max_x = (rect.x + rect.width * (1.0 - 0.317)).max(start_x + 16.0);
            (
                PillWrapSpec {
                    start_x,
                    wrap_x: start_x,
                    max_x: max_x.min(row_right),
                    right_align: false,
                },
                DocumentMapItemVisual::ScriptParenthetical {
                    x: rect.x,
                    width: rect.width,
                    dual: None,
                },
            )
        }
        DocumentMapBlockKind::ScriptDialogue => {
            let start_x = rect.x + rect.width * 0.167;
            let max_x = (rect.x + rect.width * (1.0 - 0.250)).max(start_x + 20.0);
            (
                PillWrapSpec {
                    start_x,
                    wrap_x: start_x,
                    max_x: max_x.min(row_right),
                    right_align: false,
                },
                DocumentMapItemVisual::ScriptDialogue {
                    x: rect.x,
                    width: rect.width,
                    dual: None,
                },
            )
        }
        DocumentMapBlockKind::ScriptTransition => {
            let start_x = rect.x + rect.width * 0.45;
            (
                PillWrapSpec {
                    start_x,
                    wrap_x: start_x,
                    max_x: row_right.max(start_x + 16.0),
                    right_align: true,
                },
                DocumentMapItemVisual::ScriptTransition {
                    x: rect.x,
                    width: rect.width,
                },
            )
        }
        _ => return None,
    };

    let y_bot = layout_word_pills(words, spec, rect.y_top, pills);
    Some((y_bot, visual))
}

/// One speaker block passed to [`layout_dual_dialogue_pair`].
pub(super) struct DualColumnBlock<'a> {
    pub block_idx: usize,
    pub block_id: u64,
    pub kind: &'a DocumentMapBlockKind,
    pub words: &'a [MatchMinimapWord],
    pub block_matches: Vec<usize>,
    pub has_secondary_match: bool,
    pub flags: BlockFlags,
}

fn layout_one_dual_column(
    blocks: &[DualColumnBlock<'_>],
    side: DualDialogueSide,
    col_rect: ScriptRowRect,
    items: &mut Vec<DocumentMapItem>,
    pills: &mut Vec<DocumentMapPill>,
) -> f32 {
    let mut y = col_rect.y_top;
    let mut end_y = col_rect.y_top;
    let col_right = col_rect.x + col_rect.width;

    for blk in blocks {
        let pill_start = pills.len();
        let (start_x, max_x, visual) = match blk.kind {
            DocumentMapBlockKind::ScriptCharacter => (
                col_rect.x + col_rect.width * 0.22,
                col_right,
                DocumentMapItemVisual::ScriptCharacter {
                    x: col_rect.x,
                    width: col_rect.width,
                    dual: Some(side),
                },
            ),
            DocumentMapBlockKind::ScriptParenthetical => {
                let sx = col_rect.x + col_rect.width * 0.12;
                let mx = (col_rect.x + col_rect.width * 0.88).max(sx + 12.0).min(col_right);
                (
                    sx,
                    mx,
                    DocumentMapItemVisual::ScriptParenthetical {
                        x: col_rect.x,
                        width: col_rect.width,
                        dual: Some(side),
                    },
                )
            }
            _ => (
                col_rect.x,
                col_right,
                DocumentMapItemVisual::ScriptDialogue {
                    x: col_rect.x,
                    width: col_rect.width,
                    dual: Some(side),
                },
            ),
        };
        let y_bot = layout_word_pills(
            blk.words,
            PillWrapSpec {
                start_x,
                wrap_x: start_x,
                max_x,
                right_align: false,
            },
            y,
            pills,
        );
        items.push(DocumentMapItem {
            block_idx: blk.block_idx,
            block_id: blk.block_id,
            covered_block_end: blk.block_idx + 1,
            subtree_block_end: blk.block_idx + 1,
            y_top: y,
            y_bot,
            pill_start,
            pill_end: pills.len(),
            first_match: blk.block_matches.first().copied(),
            has_match_indices: blk.block_matches.clone(),
            has_secondary_match: blk.has_secondary_match,
            flags: blk.flags,
            visual,
        });
        end_y = y_bot;
        y = y_bot + BLOCK_GAP;
    }

    end_y
}

/// Lays out one paired Dual Dialogue turn as two side-by-side real word-pill columns inside
/// `row_rect`, pushing real `DocumentMapItem`s and `DocumentMapPill`s for every block in both
/// `left_blocks` and `right_blocks`. Returns `left_end_y.max(right_end_y)`.
pub(super) fn layout_dual_dialogue_pair(
    left_blocks: &[DualColumnBlock<'_>],
    right_blocks: &[DualColumnBlock<'_>],
    row_rect: ScriptRowRect,
    items: &mut Vec<DocumentMapItem>,
    pills: &mut Vec<DocumentMapPill>,
) -> f32 {
    const COL_GAP: f32 = 6.0;
    let col_w = ((row_rect.width - COL_GAP) * 0.5).max(24.0);
    let left_rect = ScriptRowRect {
        x: row_rect.x,
        width: col_w,
        y_top: row_rect.y_top,
    };
    let right_rect = ScriptRowRect {
        x: row_rect.x + col_w + COL_GAP,
        width: col_w,
        y_top: row_rect.y_top,
    };
    let left_end_y = layout_one_dual_column(left_blocks, DualDialogueSide::Left, left_rect, items, pills);
    let right_end_y = layout_one_dual_column(right_blocks, DualDialogueSide::Right, right_rect, items, pills);
    left_end_y.max(right_end_y)
}

/// Scans a contiguous `Left` + `Right` Dual Dialogue run starting at `start_idx` inside
/// `blocks`, lays out both columns side-by-side inside `row_rect`, and returns
/// `Some((next_idx, pair_bot))` when a complete pair was matched.
pub(super) fn layout_eager_dual_dialogue_run(
    blocks: &[DocumentMapBlock],
    start_idx: usize,
    row_rect: ScriptRowRect,
    items: &mut Vec<DocumentMapItem>,
    pills: &mut Vec<DocumentMapPill>,
) -> Option<(usize, f32)> {
    let mut left_end = start_idx;
    while left_end < blocks.len() && blocks[left_end].dual_side == Some(DualDialogueSide::Left) {
        left_end += 1;
    }
    let mut right_end = left_end;
    while right_end < blocks.len() && blocks[right_end].dual_side == Some(DualDialogueSide::Right) {
        right_end += 1;
    }
    if left_end == start_idx || right_end == left_end {
        return None;
    }
    fn to_dual(b: &DocumentMapBlock) -> DualColumnBlock<'_> {
        DualColumnBlock {
            block_idx: b.block_idx,
            block_id: b.block_id,
            kind: &b.kind,
            words: &b.words,
            block_matches: b.block_matches.clone(),
            has_secondary_match: b.has_secondary_match,
            flags: b.flags,
        }
    }
    let left_blocks: Vec<DualColumnBlock<'_>> = blocks[start_idx..left_end].iter().map(to_dual).collect();
    let right_blocks: Vec<DualColumnBlock<'_>> = blocks[left_end..right_end].iter().map(to_dual).collect();
    let pair_bot = layout_dual_dialogue_pair(&left_blocks, &right_blocks, row_rect, items, pills);
    Some((right_end, pair_bot))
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
                ..renderer.default_font()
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
