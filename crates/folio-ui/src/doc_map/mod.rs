//! Unified interactive meta document map shared across Outline, Search, and Spelling.
//!
//! Renders hierarchical readable headings interleaved with miniature geometric silhouettes
//! of every Folio block type (prose word pills, blockquotes, lists, code, LaTeX math,
//! tables, images, dividers, and bibliography entries), collapsible heading subtrees,
//! a live viewport reading bracket, and optional Search/Spelling match highlights.

mod draw_blocks;
mod script_outline;
mod virtual_map;
mod widget;
mod widget_touch;

pub use virtual_map::{
    DocumentMapBacking, DocumentMapCamera, DocumentMapFrame, DocumentMapMatches, DocumentMapSource,
    DocumentMapViewport, VIEWPORT_HANDLE_HIT_W, VIRTUAL_WINDOW_BLOCK_THRESHOLD, WordPillLru,
    compute_viewport_camera_frame, viewport_handle_drag_to_fraction, viewport_handle_hit_rect,
};
pub use widget::{UnifiedDocumentMap, UnifiedDocumentMapHandlers, UnifiedDocumentMapView};
pub use widget_touch::{DocumentMapTouchPanMode, classify_document_map_touch_pan};

use crate::match_review::{MatchAnchor, MatchMinimapWord};
use folio_core::{BlockData, BlockFlags, CalloutKind, DocumentBuffer, DocumentSnapshot};
use script_outline::{
    SceneHeadingItemSpec, ScriptRowRect, build_scene_heading_item, classify_dual_dialogue_side,
    classify_script_block_kind, default_script_page_body_height_px,
    layout_eager_dual_dialogue_run, layout_script_body_pills, scene_child_x,
};
use std::collections::{BTreeSet, HashMap};
use std::ops::Range;

pub(super) const PAD_X: f32 = 13.0;
pub(super) const RIGHT_PAD_X: f32 = 10.0;
pub(super) const PAD_Y: f32 = 10.0;
pub(super) const CHEVRON_W: f32 = 13.0;
const PILL_H: f32 = 3.5;
const PILL_LINE_STEP: f32 = 6.5;
const PILL_WORD_GAP: f32 = 2.5;
pub(super) const BLOCK_GAP: f32 = 5.5;
pub(super) const HEADING_GAP: f32 = 3.5;

pub(super) fn heading_top_margin(level: u8, has_prev_item: bool) -> f32 {
    if !has_prev_item {
        0.0
    } else if level <= 2 {
        5.0
    } else {
        3.0
    }
}

/// Column side of a screenplay block inside a paired Dual Dialogue turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DualDialogueSide {
    Left,
    Right,
}

/// Typed miniature visual representation of one block inside the unified document map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocumentMapBlockKind {
    Heading { level: u8, title: String },
    SceneHeading {
        title: String,
        timing_label: String,
        synopsis: Option<String>,
    },
    ScriptAction,
    ScriptCharacter,
    ScriptParenthetical,
    ScriptDialogue,
    ScriptTransition,
    ScriptShot,
    Paragraph,
    Quote,
    Callout { kind: CalloutKind },
    BulletItem,
    NumberedItem,
    Code { line_count: u8 },
    Latex,
    Table { rows: u8, cols: u8 },
    Image { aspect_x100: u16 },
    Video { aspect_x100: u16 },
    Transclusion,
    Divider,
    DocumentMetadata,
    BibliographyEntry,
}

pub(super) fn block_kind_uses_word_pills(kind: &DocumentMapBlockKind) -> bool {
    matches!(
        kind,
        DocumentMapBlockKind::Paragraph
            | DocumentMapBlockKind::Quote
            | DocumentMapBlockKind::Callout { .. }
            | DocumentMapBlockKind::BulletItem
            | DocumentMapBlockKind::NumberedItem
            | DocumentMapBlockKind::BibliographyEntry
            | DocumentMapBlockKind::ScriptAction
            | DocumentMapBlockKind::ScriptCharacter
            | DocumentMapBlockKind::ScriptParenthetical
            | DocumentMapBlockKind::ScriptDialogue
            | DocumentMapBlockKind::ScriptTransition
            | DocumentMapBlockKind::ScriptShot
    )
}

/// One document block captured in `DocumentMapData`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentMapBlock {
    pub block_idx: usize,
    pub block_id: u64,
    pub kind: DocumentMapBlockKind,
    /// Present when this block belongs to the left or right column of a paired Dual Dialogue turn.
    pub dual_side: Option<DualDialogueSide>,
    pub words: Vec<MatchMinimapWord>,
    /// Ordered match indices occurring inside this block (including matches in headings,
    /// code, math, or tables that do not render as prose word pills).
    pub block_matches: Vec<usize>,
    /// True when a secondary highlight channel (e.g. spellcheck) marks this block.
    pub has_secondary_match: bool,
    /// Per-block flags (such as `Todo` or `Critique`) rendered as left-edge margin accents.
    pub flags: BlockFlags,
}

/// Feature-agnostic document map snapshot covering every block in a `DocumentBuffer`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DocumentMapData {
    pub blocks: Vec<DocumentMapBlock>,
}

/// One laid-out miniature word pill inside a prose/quote/list/bibliography block.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DocumentMapPill {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub match_idx: Option<usize>,
    pub secondary_hit: bool,
}

/// Visual kind and geometry for one laid-out item inside `DocumentMapLayout`.
#[derive(Debug, Clone, PartialEq)]
pub enum DocumentMapItemVisual {
    Heading {
        level: u8,
        title: String,
        has_children: bool,
        collapsed: bool,
        chevron_x: f32,
        text_x: f32,
        collapsed_match_count: usize,
        collapsed_first_match: Option<usize>,
        collapsed_match_range: Range<usize>,
        collapsed_secondary_hit: bool,
    },
    SceneHeading {
        title: String,
        timing_label: String,
        synopsis: Option<String>,
        has_children: bool,
        collapsed: bool,
        chevron_x: f32,
        text_x: f32,
        collapsed_match_count: usize,
        collapsed_first_match: Option<usize>,
        collapsed_match_range: Range<usize>,
        collapsed_secondary_hit: bool,
    },
    ScriptAction {
        x: f32,
        width: f32,
    },
    ScriptCharacter {
        x: f32,
        width: f32,
        dual: Option<DualDialogueSide>,
    },
    ScriptParenthetical {
        x: f32,
        width: f32,
        dual: Option<DualDialogueSide>,
    },
    ScriptDialogue {
        x: f32,
        width: f32,
        dual: Option<DualDialogueSide>,
    },
    ScriptTransition {
        x: f32,
        width: f32,
    },
    ScriptShot {
        x: f32,
        width: f32,
    },
    Paragraph,
    Quote,
    Callout {
        kind: CalloutKind,
        x: f32,
        width: f32,
    },
    BulletItem {
        marker_x: f32,
    },
    NumberedItem {
        marker_x: f32,
    },
    Code {
        x: f32,
        width: f32,
        line_count: u8,
    },
    Latex {
        x: f32,
        width: f32,
    },
    Table {
        x: f32,
        width: f32,
        rows: u8,
        cols: u8,
    },
    Image {
        x: f32,
        width: f32,
        height: f32,
    },
    Video {
        x: f32,
        width: f32,
        height: f32,
    },
    Transclusion {
        x: f32,
        width: f32,
        height: f32,
    },
    Divider {
        x: f32,
        width: f32,
    },
    DocumentMetadata {
        x: f32,
        width: f32,
        height: f32,
    },
    BibliographyEntry,
}

impl DocumentMapItemVisual {
    /// Returns horizontal column bounds `(x_min, x_max)` for side-by-side Dual Dialogue items.
    pub(super) fn dual_column_bounds(&self) -> Option<(f32, f32)> {
        match *self {
            Self::ScriptCharacter {
                x,
                width,
                dual: Some(_),
            }
            | Self::ScriptParenthetical {
                x,
                width,
                dual: Some(_),
            }
            | Self::ScriptDialogue {
                x,
                width,
                dual: Some(_),
            } => Some((x, x + width)),
            _ => None,
        }
    }
}

/// One visible laid-out block row inside `DocumentMapLayout`.
#[derive(Debug, Clone, PartialEq)]
pub struct DocumentMapItem {
    pub block_idx: usize,
    pub block_id: u64,
    /// Exclusive upper block index owned by this visible row (greater than `block_idx + 1`
    /// for collapsed headings that absorb descendant blocks).
    pub covered_block_end: usize,
    /// Exclusive upper block index owned by this block's logical subtree when dragged
    /// (`block_idx + 1` for body blocks, or full heading section end for headings regardless
    /// of whether they are currently collapsed or expanded).
    pub subtree_block_end: usize,
    pub y_top: f32,
    pub y_bot: f32,
    pub pill_start: usize,
    pub pill_end: usize,
    pub first_match: Option<usize>,
    pub has_match_indices: Vec<usize>,
    pub has_secondary_match: bool,
    pub flags: BlockFlags,
    pub visual: DocumentMapItemVisual,
}

/// Cached layout geometry for `UnifiedDocumentMap` at one panel width and collapse set.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DocumentMapLayout {
    pub total_height: f32,
    pub items: Vec<DocumentMapItem>,
    pub pills: Vec<DocumentMapPill>,
}

/// Outcome when clicking a point inside `UnifiedDocumentMap`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentMapHit {
    ToggleCollapse(u64),
    Match(usize),
    Block(usize),
}

/// Resolved insertion gap when dragging a block or heading subtree inside `UnifiedDocumentMap`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DocumentMapDropTarget {
    /// Target gap index (`0..=block_count`) where the dragged block range will be inserted.
    pub target_gap: usize,
    /// Local Y coordinate inside the document map where the horizontal drop bar renders.
    pub line_y: f32,
}

fn anchor_overlaps_range(anchor: &MatchAnchor, range: &Range<usize>) -> bool {
    if anchor.raw_range.is_empty() {
        anchor.raw_range.start >= range.start && anchor.raw_range.start <= range.end
    } else {
        anchor.raw_range.start < range.end && anchor.raw_range.end > range.start
    }
}

pub(crate) fn tokenize_words_for_block_with_secondary(
    text: &str,
    block_matches: &[MatchAnchor],
    base_match_idx: usize,
    secondary_matches: &[MatchAnchor],
) -> Vec<MatchMinimapWord> {
    let mut matched = vec![false; block_matches.len()];
    let mut words = Vec::new();
    let mut word_start: Option<usize> = None;

    let mut push_word = |range: Range<usize>| {
        let mut hit = None;
        for (rel_idx, anchor) in block_matches.iter().enumerate() {
            if anchor_overlaps_range(anchor, &range) {
                matched[rel_idx] = true;
                if hit.is_none() {
                    hit = Some(base_match_idx + rel_idx);
                }
            }
        }
        let secondary_hit = secondary_matches
            .iter()
            .any(|anchor| anchor_overlaps_range(anchor, &range));
        let char_len = text[range].chars().count().clamp(1, 255) as u8;
        words.push(MatchMinimapWord {
            len: char_len,
            match_idx: hit,
            secondary_hit,
        });
    };

    for (byte_idx, ch) in text.char_indices() {
        if ch.is_whitespace() {
            if let Some(start) = word_start.take() {
                push_word(start..byte_idx);
            }
        } else if word_start.is_none() {
            word_start = Some(byte_idx);
        }
    }
    if let Some(start) = word_start {
        push_word(start..text.len());
    }
    for (rel_idx, covered) in matched.into_iter().enumerate() {
        if !covered {
            words.push(MatchMinimapWord {
                len: 3,
                match_idx: Some(base_match_idx + rel_idx),
                secondary_hit: false,
            });
        }
    }
    words
}

pub(super) fn classify_block_kind(
    snapshot: &DocumentSnapshot,
    block_idx: usize,
    image_aspects: &HashMap<String, u16>,
    script_page_body_height_px: f64,
) -> DocumentMapBlockKind {
    let data = &snapshot.block(block_idx).data;
    match data {
        BlockData::Heading { level, text } => {
            let raw = text.to_string();
            let trimmed = raw.trim();
            let title = if trimmed.is_empty() {
                "Untitled heading".to_owned()
            } else {
                trimmed.to_owned()
            };
            DocumentMapBlockKind::Heading {
                level: (*level).clamp(1, 6),
                title,
            }
        }
        BlockData::Text { .. } => DocumentMapBlockKind::Paragraph,
        BlockData::Script { kind, .. } => {
            classify_script_block_kind(snapshot, block_idx, *kind, script_page_body_height_px)
        }
        BlockData::Quote { .. } => DocumentMapBlockKind::Quote,
        BlockData::Callout { kind, .. } => DocumentMapBlockKind::Callout { kind: *kind },
        BlockData::BulletItem { .. } => DocumentMapBlockKind::BulletItem,
        BlockData::NumberedItem { .. } => DocumentMapBlockKind::NumberedItem,
        BlockData::Code { code, .. } => {
            let lines = code.len_lines().clamp(1, 255) as u8;
            DocumentMapBlockKind::Code { line_count: lines }
        }
        BlockData::Latex { .. } => DocumentMapBlockKind::Latex,
        BlockData::Table { headers, rows, .. } => {
            let col_count = headers
                .len()
                .max(rows.first().map_or(2, Vec::len))
                .clamp(1, 255) as u8;
            let row_count = rows.len().clamp(1, 255) as u8;
            DocumentMapBlockKind::Table {
                rows: row_count,
                cols: col_count,
            }
        }
        BlockData::Image { path, .. } => {
            let aspect = image_aspects
                .get(path)
                .copied()
                .unwrap_or(160)
                .clamp(50, 300);
            DocumentMapBlockKind::Image {
                aspect_x100: aspect,
            }
        }
        BlockData::Video { path, .. } => {
            let aspect = image_aspects
                .get(path)
                .copied()
                .unwrap_or(178)
                .clamp(50, 300);
            DocumentMapBlockKind::Video {
                aspect_x100: aspect,
            }
        }
        BlockData::Transclusion { .. } => DocumentMapBlockKind::Transclusion,
        BlockData::Divider => DocumentMapBlockKind::Divider,
        BlockData::DocumentMetadata(_) => DocumentMapBlockKind::DocumentMetadata,
        BlockData::BibliographyEntry { .. } => DocumentMapBlockKind::BibliographyEntry,
    }
}

fn next_block_anchors<'a>(
    anchors: &'a [MatchAnchor],
    cursor: &mut usize,
    block_idx: usize,
) -> (usize, &'a [MatchAnchor]) {
    let start = *cursor;
    while *cursor < anchors.len() && anchors[*cursor].block_idx == block_idx {
        *cursor += 1;
    }
    (start, &anchors[start..*cursor])
}

/// Builds a `DocumentMapData` snapshot carrying both primary (`matches`) and secondary
/// (`secondary_matches`, e.g. spellcheck word rectangles in the main Outline) highlight anchors.
pub fn build_document_map_with_secondary(
    doc: &DocumentBuffer,
    matches: &[MatchAnchor],
    secondary_matches: &[MatchAnchor],
    image_aspects: &HashMap<String, u16>,
) -> DocumentMapData {
    let snapshot = doc.snapshot();
    let page_body_h = default_script_page_body_height_px();
    let mut blocks = Vec::with_capacity(doc.block_count());
    let mut match_cursor = 0usize;
    let mut sec_cursor = 0usize;

    for (block_idx, block) in doc.iter_blocks(0..doc.block_count()).enumerate() {
        let (block_match_start, block_matches_slice) =
            next_block_anchors(matches, &mut match_cursor, block_idx);
        let (_, sec_slice) = next_block_anchors(secondary_matches, &mut sec_cursor, block_idx);
        let block_matches: Vec<usize> = (block_match_start..match_cursor).collect();
        let has_secondary_match = !sec_slice.is_empty();
        let kind = classify_block_kind(&snapshot, block_idx, image_aspects, page_body_h);
        let dual_side = match kind {
            DocumentMapBlockKind::ScriptCharacter
            | DocumentMapBlockKind::ScriptParenthetical
            | DocumentMapBlockKind::ScriptDialogue => {
                classify_dual_dialogue_side(&snapshot, block_idx)
            }
            _ => None,
        };
        let words = if block_kind_uses_word_pills(&kind) {
            let text = block.data.editable_text();
            tokenize_words_for_block_with_secondary(
                &text,
                block_matches_slice,
                block_match_start,
                sec_slice,
            )
        } else {
            Vec::new()
        };
        blocks.push(DocumentMapBlock {
            block_idx,
            block_id: block.id,
            kind,
            dual_side,
            words,
            block_matches,
            has_secondary_match,
            flags: doc.block_flags(block.id),
        });
    }

    DocumentMapData { blocks }
}

/// Builds a `DocumentMapData` snapshot from a `DocumentBuffer`, sorted `MatchAnchor`s,
/// and optional cached image aspect ratios (`width * 100 / height`, keyed by image path).
pub fn build_document_map(
    doc: &DocumentBuffer,
    matches: &[MatchAnchor],
    image_aspects: &HashMap<String, u16>,
) -> DocumentMapData {
    build_document_map_with_secondary(doc, matches, &[], image_aspects)
}

fn section_end_index(blocks: &[DocumentMapBlock], heading_idx: usize, level: u8) -> usize {
    let mut j = heading_idx + 1;
    while j < blocks.len() {
        match blocks[j].kind {
            DocumentMapBlockKind::Heading { level: next_l, .. } if next_l <= level => break,
            DocumentMapBlockKind::SceneHeading { .. } if level >= script_outline::SCENE_HEADING_RANK => {
                break;
            }
            _ => {}
        }
        j += 1;
    }
    j
}

fn heading_indent_px(level: u8) -> f32 {
    f32::from(level.saturating_sub(1).min(3)) * 8.0
}

pub(super) fn section_child_x(current_section_level: u8) -> f32 {
    if current_section_level == 0 {
        PAD_X
    } else {
        PAD_X + heading_indent_px(current_section_level) + CHEVRON_W
    }
}

#[derive(Debug, Clone, Default)]
pub(super) struct CollapsedMatchSummary {
    pub count: usize,
    pub first: Option<usize>,
    pub range: Range<usize>,
    pub has_secondary: bool,
}

fn summarize_collapsed_matches(
    blocks: &[DocumentMapBlock],
    start: usize,
    end: usize,
) -> CollapsedMatchSummary {
    let mut count = 0usize;
    let mut first = None;
    let mut last_end = 0usize;
    let mut has_secondary = false;
    for b in &blocks[start..end] {
        if b.has_secondary_match {
            has_secondary = true;
        }
        if let Some(&m_first) = b.block_matches.first() {
            if first.is_none() {
                first = Some(m_first);
            }
            count += b.block_matches.len();
            if let Some(&m_last) = b.block_matches.last() {
                last_end = m_last + 1;
            }
        }
    }
    let range = first.map_or(0..0, |s| s..last_end.max(s));
    CollapsedMatchSummary {
        count,
        first,
        range,
        has_secondary,
    }
}

pub(super) struct PillWrapSpec {
    pub start_x: f32,
    pub wrap_x: f32,
    pub max_x: f32,
    pub right_align: bool,
}

fn right_align_pill_line(pills: &mut [DocumentMapPill], max_x: f32) {
    let Some(last) = pills.last() else {
        return;
    };
    let dx = (max_x - (last.x + last.width)).max(0.0);
    if dx > 0.0 {
        for p in pills {
            p.x += dx;
        }
    }
}

pub(super) fn layout_word_pills(
    words: &[MatchMinimapWord],
    spec: PillWrapSpec,
    y_top: f32,
    pills: &mut Vec<DocumentMapPill>,
) -> f32 {
    if words.is_empty() {
        return y_top + PILL_H;
    }
    let avail = (spec.max_x - spec.start_x).max(20.0);
    let max_pill_w = (avail * 0.42).clamp(10.0, 40.0).min(avail);
    let mut x = spec.start_x;
    let mut y = y_top;
    let mut line_pill_start = pills.len();

    for w in words {
        let pw = (f32::from(w.len) * 2.1).clamp(5.0, max_pill_w);
        let line_start = if y == y_top {
            spec.start_x
        } else {
            spec.wrap_x
        };
        if x > line_start && x + pw > spec.max_x {
            if spec.right_align {
                right_align_pill_line(&mut pills[line_pill_start..], spec.max_x);
            }
            line_pill_start = pills.len();
            x = spec.wrap_x;
            y += PILL_LINE_STEP;
        }
        pills.push(DocumentMapPill {
            x,
            y,
            width: pw,
            height: PILL_H,
            match_idx: w.match_idx,
            secondary_hit: w.secondary_hit,
        });
        x += pw + PILL_WORD_GAP;
    }

    if spec.right_align {
        right_align_pill_line(&mut pills[line_pill_start..], spec.max_x);
    }

    y + PILL_H
}

pub(super) struct HeadingItemSpec<'a> {
    pub block_idx: usize,
    pub block_id: u64,
    pub level: u8,
    pub title: &'a str,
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

pub(super) struct LandmarkItemBase {
    pub block_idx: usize,
    pub block_id: u64,
    pub end_idx: usize,
    pub is_collapsed: bool,
    pub y_top: f32,
    pub y_bot: f32,
    pub pill_pos: usize,
    pub block_matches: Vec<usize>,
    pub has_secondary_match: bool,
    pub flags: BlockFlags,
}

pub(super) fn assemble_landmark_item(
    base: LandmarkItemBase,
    visual: DocumentMapItemVisual,
) -> DocumentMapItem {
    DocumentMapItem {
        block_idx: base.block_idx,
        block_id: base.block_id,
        covered_block_end: if base.is_collapsed {
            base.end_idx
        } else {
            base.block_idx + 1
        },
        subtree_block_end: base.end_idx,
        y_top: base.y_top,
        y_bot: base.y_bot,
        pill_start: base.pill_pos,
        pill_end: base.pill_pos,
        first_match: base.block_matches.first().copied(),
        has_match_indices: base.block_matches,
        has_secondary_match: base.has_secondary_match,
        flags: base.flags,
        visual,
    }
}

pub(super) fn build_heading_item(spec: HeadingItemSpec<'_>) -> (DocumentMapItem, f32) {
    let y = spec.y + heading_top_margin(spec.level, spec.has_prev_item);
    let has_children = spec.end_idx > spec.block_idx + 1;
    let is_collapsed = has_children && spec.is_collapsed;
    let collapsed_summary = if is_collapsed {
        spec.collapsed_matches
    } else {
        CollapsedMatchSummary::default()
    };

    let chevron_x = PAD_X + heading_indent_px(spec.level);
    let text_x = chevron_x + CHEVRON_W;
    let row_h = match spec.level {
        1 => 20.0,
        2 => 18.0,
        _ => 16.0,
    };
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
        DocumentMapItemVisual::Heading {
            level: spec.level,
            title: spec.title.to_owned(),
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

pub(super) struct BodyItemSpec<'a> {
    pub block_idx: usize,
    pub block_id: u64,
    pub kind: &'a DocumentMapBlockKind,
    pub words: &'a [MatchMinimapWord],
    pub block_matches: Vec<usize>,
    pub has_secondary_match: bool,
    pub flags: BlockFlags,
    pub block_x: f32,
    pub max_x: f32,
    pub y_top: f32,
}

pub(super) fn build_body_item(
    spec: BodyItemSpec<'_>,
    pills: &mut Vec<DocumentMapPill>,
) -> Option<(DocumentMapItem, f32)> {
    let avail_w = (spec.max_x - spec.block_x).max(40.0);
    let y_top = spec.y_top;
    let pill_start = pills.len();

    let (y_bot, visual) = match spec.kind {
        DocumentMapBlockKind::Paragraph => {
            let bot = layout_word_pills(
                spec.words,
                PillWrapSpec {
                    start_x: spec.block_x,
                    wrap_x: spec.block_x,
                    max_x: spec.max_x,
                    right_align: false,
                },
                y_top,
                pills,
            );
            (bot, DocumentMapItemVisual::Paragraph)
        }
        DocumentMapBlockKind::Quote => {
            let inset = 8.0_f32;
            let pills_x = spec.block_x + inset;
            let pills_max = (spec.max_x - inset).max(pills_x + 20.0);
            let bot = layout_word_pills(
                spec.words,
                PillWrapSpec {
                    start_x: pills_x,
                    wrap_x: pills_x,
                    max_x: pills_max,
                    right_align: false,
                },
                y_top,
                pills,
            );
            (bot, DocumentMapItemVisual::Quote)
        }
        DocumentMapBlockKind::Callout { kind } => {
            let inner_x = spec.block_x + 6.0;
            let inner_max = (spec.max_x - 6.0).max(inner_x + 20.0);
            let pills_top = y_top + 6.0;
            let pills_bot = layout_word_pills(
                spec.words,
                PillWrapSpec {
                    start_x: inner_x,
                    wrap_x: inner_x,
                    max_x: inner_max,
                    right_align: false,
                },
                pills_top,
                pills,
            );
            let bot = (pills_bot + 5.0).max(y_top + 16.0);
            (
                bot,
                DocumentMapItemVisual::Callout {
                    kind: *kind,
                    x: spec.block_x,
                    width: avail_w,
                },
            )
        }
        DocumentMapBlockKind::BulletItem => {
            let marker_x = spec.block_x + 1.0;
            let pills_x = spec.block_x + 8.0;
            let bot = layout_word_pills(
                spec.words,
                PillWrapSpec {
                    start_x: pills_x,
                    wrap_x: pills_x,
                    max_x: spec.max_x,
                    right_align: false,
                },
                y_top,
                pills,
            );
            (bot, DocumentMapItemVisual::BulletItem { marker_x })
        }
        DocumentMapBlockKind::NumberedItem => {
            let marker_x = spec.block_x;
            let pills_x = spec.block_x + 8.5;
            let bot = layout_word_pills(
                spec.words,
                PillWrapSpec {
                    start_x: pills_x,
                    wrap_x: pills_x,
                    max_x: spec.max_x,
                    right_align: false,
                },
                y_top,
                pills,
            );
            (bot, DocumentMapItemVisual::NumberedItem { marker_x })
        }
        DocumentMapBlockKind::BibliographyEntry => {
            let bot = layout_word_pills(
                spec.words,
                PillWrapSpec {
                    start_x: spec.block_x,
                    wrap_x: spec.block_x + 7.0,
                    max_x: spec.max_x,
                    right_align: false,
                },
                y_top,
                pills,
            );
            (bot, DocumentMapItemVisual::BibliographyEntry)
        }
        other => layout_script_body_pills(
            other,
            spec.words,
            ScriptRowRect {
                x: spec.block_x,
                width: avail_w,
                y_top,
            },
            pills,
        )
        .or_else(|| layout_non_prose_map_item(other, spec.block_x, avail_w, y_top))?,
    };

    let item = DocumentMapItem {
        block_idx: spec.block_idx,
        block_id: spec.block_id,
        covered_block_end: spec.block_idx + 1,
        subtree_block_end: spec.block_idx + 1,
        y_top,
        y_bot,
        pill_start,
        pill_end: pills.len(),
        first_match: spec.block_matches.first().copied(),
        has_match_indices: spec.block_matches,
        has_secondary_match: spec.has_secondary_match,
        flags: spec.flags,
        visual,
    };
    Some((item, y_bot + BLOCK_GAP))
}

fn layout_non_prose_map_item(
    kind: &DocumentMapBlockKind,
    block_x: f32,
    avail_w: f32,
    y_top: f32,
) -> Option<(f32, DocumentMapItemVisual)> {
    match kind {
        DocumentMapBlockKind::Code { line_count } => {
            let vis_lines = (*line_count).clamp(2, 5);
            let h = 8.0 + f32::from(vis_lines) * 4.5;
            Some((
                y_top + h,
                DocumentMapItemVisual::Code {
                    x: block_x,
                    width: avail_w,
                    line_count: *line_count,
                },
            ))
        }
        DocumentMapBlockKind::Latex => Some((
            y_top + 16.0,
            DocumentMapItemVisual::Latex {
                x: block_x,
                width: avail_w,
            },
        )),
        DocumentMapBlockKind::Table { rows, cols } => {
            let vis_rows = (*rows).clamp(1, 4);
            let h = 2.0 + f32::from(vis_rows + 1) * 5.5;
            Some((
                y_top + h,
                DocumentMapItemVisual::Table {
                    x: block_x,
                    width: avail_w,
                    rows: *rows,
                    cols: *cols,
                },
            ))
        }
        DocumentMapBlockKind::Image { aspect_x100 } => {
            let w = (avail_w * 0.68).clamp(48.0, 140.0);
            let h = (w * 100.0 / f32::from(*aspect_x100)).clamp(18.0, 38.0);
            Some((
                y_top + h,
                DocumentMapItemVisual::Image {
                    x: block_x,
                    width: w,
                    height: h,
                },
            ))
        }
        DocumentMapBlockKind::Video { aspect_x100 } => {
            let w = (avail_w * 0.72).clamp(52.0, 148.0);
            let h = (w * 100.0 / f32::from(*aspect_x100)).clamp(20.0, 40.0);
            Some((
                y_top + h,
                DocumentMapItemVisual::Video {
                    x: block_x,
                    width: w,
                    height: h,
                },
            ))
        }
        DocumentMapBlockKind::Transclusion => {
            let w = (avail_w * 0.84).clamp(52.0, 160.0);
            let h = 22.0;
            Some((
                y_top + h,
                DocumentMapItemVisual::Transclusion {
                    x: block_x,
                    width: w,
                    height: h,
                },
            ))
        }
        DocumentMapBlockKind::Divider => {
            let w = (avail_w * 0.45).max(32.0);
            let x = block_x + (avail_w - w) * 0.5;
            Some((y_top + 9.0, DocumentMapItemVisual::Divider { x, width: w }))
        }
        DocumentMapBlockKind::DocumentMetadata => {
            let w = (avail_w * 0.86).clamp(56.0, 168.0);
            let h = 24.0;
            Some((
                y_top + h,
                DocumentMapItemVisual::DocumentMetadata {
                    x: block_x,
                    width: w,
                    height: h,
                },
            ))
        }
        _ => None,
    }
}

struct LayoutCursor<'a> {
    max_x: f32,
    y: f32,
    items: Vec<DocumentMapItem>,
    pills: Vec<DocumentMapPill>,
    blocks: &'a [DocumentMapBlock],
    collapsed: &'a BTreeSet<u64>,
}

impl<'a> LayoutCursor<'a> {
    fn collapsed_info(&self, idx: usize, end_idx: usize) -> (bool, CollapsedMatchSummary) {
        let blk = &self.blocks[idx];
        let is_collapsed = end_idx > idx + 1 && self.collapsed.contains(&blk.block_id);
        let summary = if is_collapsed {
            summarize_collapsed_matches(self.blocks, idx + 1, end_idx)
        } else {
            CollapsedMatchSummary::default()
        };
        (is_collapsed, summary)
    }

    fn push_landmark_item(&mut self, item: DocumentMapItem, next_y: f32) -> usize {
        let next_idx = item.covered_block_end;
        self.items.push(item);
        self.y = next_y;
        next_idx
    }

    fn layout_heading(&mut self, idx: usize, level: u8, title: &str) -> usize {
        let end_idx = section_end_index(self.blocks, idx, level);
        let (is_collapsed, collapsed_matches) = self.collapsed_info(idx, end_idx);
        let blk = &self.blocks[idx];
        let (item, next_y) = build_heading_item(HeadingItemSpec {
            block_idx: blk.block_idx,
            block_id: blk.block_id,
            level,
            title,
            end_idx,
            is_collapsed,
            collapsed_matches,
            block_matches: blk.block_matches.clone(),
            has_secondary_match: blk.has_secondary_match,
            flags: blk.flags,
            has_prev_item: !self.items.is_empty(),
            y: self.y,
            pill_pos: self.pills.len(),
        });
        self.push_landmark_item(item, next_y)
    }

    fn layout_scene_heading(&mut self, idx: usize, parent_md_level: u8) -> usize {
        let end_idx = section_end_index(self.blocks, idx, script_outline::SCENE_HEADING_RANK);
        let (is_collapsed, collapsed_matches) = self.collapsed_info(idx, end_idx);
        let blk = &self.blocks[idx];
        let DocumentMapBlockKind::SceneHeading {
            ref title,
            ref timing_label,
            ref synopsis,
        } = blk.kind
        else {
            return idx + 1;
        };
        let (item, next_y) = build_scene_heading_item(SceneHeadingItemSpec {
            block_idx: blk.block_idx,
            block_id: blk.block_id,
            parent_md_level,
            title,
            timing_label,
            synopsis: synopsis.as_deref(),
            end_idx,
            is_collapsed,
            collapsed_matches,
            block_matches: blk.block_matches.clone(),
            has_secondary_match: blk.has_secondary_match,
            flags: blk.flags,
            has_prev_item: !self.items.is_empty(),
            y: self.y,
            pill_pos: self.pills.len(),
        });
        self.push_landmark_item(item, next_y)
    }

    fn layout_body_block(&mut self, blk: &DocumentMapBlock, block_x: f32) {
        if let Some((item, next_y)) = build_body_item(
            BodyItemSpec {
                block_idx: blk.block_idx,
                block_id: blk.block_id,
                kind: &blk.kind,
                words: &blk.words,
                block_matches: blk.block_matches.clone(),
                has_secondary_match: blk.has_secondary_match,
                flags: blk.flags,
                block_x,
                max_x: self.max_x,
                y_top: self.y,
            },
            &mut self.pills,
        ) {
            self.items.push(item);
            self.y = next_y;
        }
    }

    fn layout_dual_dialogue_run(&mut self, start_idx: usize, block_x: f32) -> Option<usize> {
        let avail_w = (self.max_x - block_x).max(40.0);
        let (right_end, pair_bot) = layout_eager_dual_dialogue_run(
            self.blocks,
            start_idx,
            ScriptRowRect {
                x: block_x,
                width: avail_w,
                y_top: self.y,
            },
            &mut self.items,
            &mut self.pills,
        )?;
        debug_assert!(
            right_end > start_idx,
            "dual dialogue run must advance past start_idx"
        );
        self.y = pair_bot + BLOCK_GAP;
        Some(right_end)
    }
}

/// Pure layout function mapping `DocumentMapData` and collapsed heading block IDs
/// into positioned items and miniature pills inside `[0, width]`.
pub fn compute_document_map_layout(
    data: &DocumentMapData,
    collapsed_headings: &BTreeSet<u64>,
    width: f32,
) -> DocumentMapLayout {
    let clamped_w = width.max(120.0);
    let mut cursor = LayoutCursor {
        max_x: clamped_w - PAD_X,
        y: PAD_Y,
        items: Vec::with_capacity(data.blocks.len()),
        pills: Vec::new(),
        blocks: &data.blocks,
        collapsed: collapsed_headings,
    };

    let mut idx = 0usize;
    let mut current_section_level = 0u8;
    let mut in_scene = false;
    while idx < data.blocks.len() {
        let blk = &data.blocks[idx];
        match blk.kind {
            DocumentMapBlockKind::Heading { level, ref title } => {
                current_section_level = level;
                in_scene = false;
                idx = cursor.layout_heading(idx, level, title);
            }
            DocumentMapBlockKind::SceneHeading { .. } => {
                in_scene = true;
                idx = cursor.layout_scene_heading(idx, current_section_level);
            }
            _ => {
                let block_x = if in_scene {
                    scene_child_x(current_section_level)
                } else {
                    section_child_x(current_section_level)
                };
                if blk.dual_side == Some(DualDialogueSide::Left)
                    && let Some(next_idx) = cursor.layout_dual_dialogue_run(idx, block_x)
                {
                    idx = next_idx;
                } else {
                    cursor.layout_body_block(blk, block_x);
                    idx += 1;
                }
            }
        }
    }

    DocumentMapLayout {
        total_height: (cursor.y + PAD_Y).max(96.0),
        items: cursor.items,
        pills: cursor.pills,
    }
}

fn best_item_pill_hit(
    pills: &[DocumentMapPill],
    local_x: f32,
    local_y: f32,
) -> Option<(f32, usize)> {
    let mut best: Option<(f32, usize)> = None;
    for pill in pills {
        if let Some(match_idx) = pill.match_idx
            && let Some(dist_sq) = crate::match_review::rect_apron_dist_sq(
                (pill.x, pill.y, pill.width, pill.height),
                local_x,
                local_y,
                3.0,
            )
        {
            if dist_sq == 0.0 {
                return Some((0.0, match_idx));
            }
            if best.is_none_or(|(best_d, _)| dist_sq < best_d) {
                best = Some((dist_sq, match_idx));
            }
        }
    }
    best
}

fn item_contains_point_x(item: &DocumentMapItem, local_x: f32) -> bool {
    match item.visual.dual_column_bounds() {
        Some((x_min, x_max)) => local_x >= x_min - 2.5 && local_x <= x_max + 2.5,
        None => true,
    }
}

/// Hit-tests `(local_x, local_y)` against collapsible headings, highlighted matches, and blocks.
pub fn hit_test_document_map(
    layout: &DocumentMapLayout,
    local_x: f32,
    local_y: f32,
    show_highlights: bool,
) -> Option<DocumentMapHit> {
    if layout.items.is_empty() {
        return None;
    }

    // Priority 1: anywhere across a collapsible heading or scene row toggles collapse/expand.
    for it in &layout.items {
        if local_y >= it.y_top - 2.0
            && local_y <= it.y_bot + 2.0
            && matches!(
                it.visual,
                DocumentMapItemVisual::Heading {
                    has_children: true,
                    ..
                } | DocumentMapItemVisual::SceneHeading {
                    has_children: true,
                    ..
                }
            )
        {
            return Some(DocumentMapHit::ToggleCollapse(it.block_id));
        }
    }

    // Priority 2: highlighted word pills (preferring exact interiors, then nearest 3 px apron).
    if show_highlights {
        let mut best_pill: Option<(f32, usize)> = None;
        for it in &layout.items {
            if local_y >= it.y_top - 3.0
                && local_y <= it.y_bot + 3.0
                && let Some((dist_sq, match_idx)) =
                    best_item_pill_hit(&layout.pills[it.pill_start..it.pill_end], local_x, local_y)
            {
                if dist_sq == 0.0 {
                    return Some(DocumentMapHit::Match(match_idx));
                }
                if best_pill.is_none_or(|(best_d, _)| dist_sq < best_d) {
                    best_pill = Some((dist_sq, match_idx));
                }
            }
        }
        if let Some((_, match_idx)) = best_pill {
            return Some(DocumentMapHit::Match(match_idx));
        }
    }

    // Priority 3: body block row or leaf heading (respecting side-by-side Dual Dialogue columns).
    for it in &layout.items {
        if local_y >= it.y_top - 2.5
            && local_y <= it.y_bot + 2.5
            && item_contains_point_x(it, local_x)
        {
            if show_highlights && let Some(m_idx) = it.first_match {
                return Some(DocumentMapHit::Match(m_idx));
            }
            return Some(DocumentMapHit::Block(it.block_idx));
        }
    }

    None
}

/// Returns the visible item index at `(local_x, local_y)` (used for hover highlights and drag start).
pub(crate) fn hit_test_document_map_item_index(
    layout: &DocumentMapLayout,
    local_x: Option<f32>,
    local_y: f32,
) -> Option<usize> {
    layout.items.iter().position(|it| {
        local_y >= it.y_top - 2.5
            && local_y <= it.y_bot + 2.5
            && local_x.is_none_or(|lx| item_contains_point_x(it, lx))
    })
}

/// Resolves the draggable block range (`block_idx..subtree_block_end`) under `(local_x, local_y)`.
pub(crate) fn hit_test_document_map_drag_source_at(
    layout: &DocumentMapLayout,
    local_x: Option<f32>,
    local_y: f32,
) -> Option<Range<usize>> {
    let idx = hit_test_document_map_item_index(layout, local_x, local_y)?;
    let item = &layout.items[idx];
    if matches!(item.visual, DocumentMapItemVisual::BibliographyEntry) {
        return None;
    }
    Some(item.block_idx..item.subtree_block_end)
}

/// Resolves the draggable block range (`block_idx..subtree_block_end`) under `local_y`.
/// Auto-generated `BibliographyEntry` items are read-only and return `None`.
pub fn hit_test_document_map_drag_source(
    layout: &DocumentMapLayout,
    local_y: f32,
) -> Option<Range<usize>> {
    hit_test_document_map_drag_source_at(layout, None, local_y)
}

/// Resolves the drop insertion gap and horizontal bar Y position for dragging `drag_range`
/// to `local_y`. Returns `None` when `local_y` maps to a no-op gap inside `drag_range`.
pub fn compute_document_map_drop_target(
    layout: &DocumentMapLayout,
    drag_range: &Range<usize>,
    local_y: f32,
) -> Option<DocumentMapDropTarget> {
    let movable_len = layout
        .items
        .iter()
        .position(|it| matches!(it.visual, DocumentMapItemVisual::BibliographyEntry))
        .unwrap_or(layout.items.len());
    let movable = &layout.items[..movable_len];
    if movable.is_empty() {
        return None;
    }

    let first_mid = (movable[0].y_top + movable[0].y_bot) * 0.5;
    let (target_gap, line_y) = if local_y < first_mid {
        (movable[0].block_idx, (movable[0].y_top - 2.5).max(3.0))
    } else {
        let mut after_idx = 0usize;
        let mut max_bot_seen = movable[0].y_bot;
        for (i, it) in movable.iter().enumerate() {
            if (it.y_top + it.y_bot) * 0.5 <= local_y {
                after_idx = i;
                max_bot_seen = max_bot_seen.max(it.y_bot);
            }
        }
        let gap = movable[after_idx].covered_block_end;
        let y = if after_idx + 1 < movable.len() {
            (max_bot_seen + movable[after_idx + 1].y_top) * 0.5
        } else {
            max_bot_seen + 3.0
        };
        (gap, y)
    };

    if target_gap >= drag_range.start && target_gap <= drag_range.end {
        return None;
    }
    Some(DocumentMapDropTarget { target_gap, line_y })
}

/// Truncates a heading title with a trailing ellipsis (`…`) so it always fits on one
/// single line inside `max_width_px` without wrapping or vertical clipping.
pub fn ellipsize_heading_for_width(title: &str, max_width_px: f32, font_size_px: f32) -> String {
    let budget = max_width_px.max(16.0);
    let size = font_size_px.max(8.0);
    let total_w: f32 = title.chars().map(|c| heading_char_advance(c, size)).sum();
    if total_w <= budget {
        return title.to_owned();
    }
    let ellipsis_w = size * 0.90;
    let limit = (budget - ellipsis_w).max(0.0);
    let mut used = 0.0_f32;
    let mut out = String::new();
    for ch in title.chars() {
        let adv = heading_char_advance(ch, size);
        if used + adv > limit {
            break;
        }
        used += adv;
        out.push(ch);
    }
    let trimmed = out.trim_end();
    if trimmed.is_empty() {
        "…".to_owned()
    } else {
        format!("{trimmed}…")
    }
}

fn heading_char_advance(ch: char, font_size_px: f32) -> f32 {
    let em = match ch {
        ' ' => 0.28,
        'i' | 'l' | 't' | 'f' | 'j' | 'r' | 'I' | '1' | '|' | '.' | ',' | ':' | ';' | '\''
        | '!' | '(' | ')' | '[' | ']' => 0.36,
        'm' | 'w' | 'M' | 'W' => 0.88,
        c if c.is_uppercase() => 0.70,
        _ => 0.58,
    };
    em * font_size_px
}

/// Computes the vertical `(min_y, max_y)` bounds of the viewport reading bracket for
/// `viewport_blocks` inside `layout`.
pub fn viewport_bracket_y_range(
    layout: &DocumentMapLayout,
    viewport_blocks: &Range<usize>,
) -> Option<(f32, f32)> {
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for it in &layout.items {
        let overlaps =
            it.block_idx < viewport_blocks.end && it.covered_block_end > viewport_blocks.start;
        if overlaps {
            min_y = min_y.min(it.y_top);
            max_y = max_y.max(it.y_bot);
        }
    }
    (min_y.is_finite() && max_y.is_finite()).then_some((min_y, max_y))
}

pub(super) fn find_focused_match_y_in_layout(
    layout: &DocumentMapLayout,
    focused_match_idx: usize,
) -> Option<f32> {
    if let Some(pill) = layout
        .pills
        .iter()
        .find(|p| p.match_idx == Some(focused_match_idx))
    {
        return Some(pill.y);
    }
    for it in &layout.items {
        if it.has_match_indices.contains(&focused_match_idx) {
            return Some(it.y_top);
        }
        if matches!(
            it.visual,
            DocumentMapItemVisual::Heading {
                collapsed: true,
                ref collapsed_match_range,
                ..
            } | DocumentMapItemVisual::SceneHeading {
                collapsed: true,
                ref collapsed_match_range,
                ..
            } if collapsed_match_range.contains(&focused_match_idx)
        ) {
            return Some(it.y_top);
        }
    }
    None
}

/// Computes the Y coordinate of `focused_match_idx` inside the document map (falling back
/// to a collapsed ancestor heading when the match lives inside a folded section).
pub fn focused_document_map_y(
    data: &DocumentMapData,
    collapsed_headings: &BTreeSet<u64>,
    focused_match_idx: usize,
    width: f32,
) -> Option<f32> {
    let layout = compute_document_map_layout(data, collapsed_headings, width);
    find_focused_match_y_in_layout(&layout, focused_match_idx)
}
