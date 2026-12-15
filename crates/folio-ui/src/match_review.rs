//! Unified Document Match Review panel shell and zoomed-out word-pill minimap widget.
//!
//! Both the Spelling drawer and the Search & Replace drawer render through this single
//! architecture: a pluggable header, a shared status and Prev/Next navigation bar with optional
//! bulk actions, an optional focused-match action card slot, and a virtually clipped miniature
//! document map highlighting every match pill across the manuscript.

use crate::doc_map::{
    DocumentMapBacking, DocumentMapBlock, DocumentMapBlockKind, DocumentMapCamera, DocumentMapData,
    UnifiedDocumentMap, UnifiedDocumentMapHandlers, UnifiedDocumentMapView,
    tokenize_words_for_block,
};
use crate::kit;
use crate::theme::ThemePalette;
use folio_core::{BlockData, DocumentBuffer};
use folio_spell::{DocSpellIssue, DocumentMinimap};
use iced::widget::{column, container, row, space, text};
use iced::{Alignment, Element, Font, Length};
use std::collections::{BTreeSet, HashMap};
use std::ops::Range;
use std::sync::Arc;

/// One document match span used to highlight words inside `MatchMinimapData`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchAnchor {
    pub block_idx: usize,
    pub raw_range: Range<usize>,
}

/// One miniature word pill inside a `MatchMinimapBlock`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MatchMinimapWord {
    pub len: u8,
    /// Global index into the feature's primary match list when this word belongs to a highlighted match.
    pub match_idx: Option<usize>,
    /// True when this word also belongs to a secondary highlight channel (such as spellcheck
    /// errors layered inside the main Outline map alongside active search highlights).
    pub secondary_hit: bool,
}

/// One document block represented in the zoomed-out match minimap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchMinimapBlock {
    pub block_idx: usize,
    pub is_heading: bool,
    pub words: Vec<MatchMinimapWord>,
}

/// Feature-agnostic zoomed-out document map consumed by `DocumentMatchMinimap`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MatchMinimapData {
    pub blocks: Vec<MatchMinimapBlock>,
}

/// Builds `MatchMinimapData` directly from a `DocumentBuffer` and sorted `MatchAnchor` spans
/// (so Search & Replace renders a live zoomed-out minimap even when Spellcheck is paused).
pub fn build_match_minimap_from_doc(
    doc: &DocumentBuffer,
    matches: &[MatchAnchor],
) -> MatchMinimapData {
    let mut blocks = Vec::with_capacity(doc.block_count());
    let mut cur = 0usize;

    for (block_idx, block) in doc.iter_blocks(0..doc.block_count()).enumerate() {
        let start = cur + matches[cur..].partition_point(|m| m.block_idx < block_idx);
        let end = start + matches[start..].partition_point(|m| m.block_idx == block_idx);
        cur = end;
        let is_heading = matches!(block.data, BlockData::Heading { .. });
        let words = if matches!(
            block.data,
            BlockData::Divider
                | BlockData::DocumentMetadata(_)
                | BlockData::Image { .. }
                | BlockData::Video { .. }
                | BlockData::BibliographyEntry { .. }
        ) {
            Vec::new()
        } else {
            let text = block.data.editable_text();
            tokenize_words_for_block(&text, &matches[start..end], start)
        };
        blocks.push(MatchMinimapBlock {
            block_idx,
            is_heading,
            words,
        });
    }

    MatchMinimapData { blocks }
}

/// Converts a background-computed `folio_spell::DocumentMinimap` + `DocSpellIssue` slice into
/// `MatchMinimapData` without re-scanning document text on the UI thread.
pub fn build_match_minimap_from_spell(
    minimap: &DocumentMinimap,
    issues: &[DocSpellIssue],
) -> MatchMinimapData {
    let mut block_first_issue: HashMap<usize, usize> = HashMap::new();
    for (global_idx, issue) in issues.iter().enumerate() {
        block_first_issue.entry(issue.block).or_insert(global_idx);
    }

    let blocks = minimap
        .blocks
        .iter()
        .map(|mb| {
            let base = block_first_issue.get(&mb.block_idx).copied();
            let words = mb
                .words
                .iter()
                .map(|w| {
                    let match_idx = if w.is_error {
                        base.and_then(|b| {
                            let cand = b + usize::from(w.error_idx);
                            (cand < issues.len() && issues[cand].block == mb.block_idx)
                                .then_some(cand)
                        })
                    } else {
                        None
                    };
                    MatchMinimapWord {
                        len: w.len,
                        match_idx,
                        secondary_hit: false,
                    }
                })
                .collect();
            MatchMinimapBlock {
                block_idx: mb.block_idx,
                is_heading: mb.is_heading,
                words,
            }
        })
        .collect();

    MatchMinimapData { blocks }
}

/// One laid-out miniature word pill inside the zoomed-out document map.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MatchMinimapPill {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub is_heading: bool,
    /// Global index into the feature's match list when highlighted.
    pub match_idx: Option<usize>,
}

/// Vertical span and pill slice for one document block inside `MatchMinimapLayout`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MatchMinimapBlockSpan {
    pub block_idx: usize,
    pub y_top: f32,
    pub y_bot: f32,
    pub pill_start: usize,
    pub pill_end: usize,
}

/// Cached geometry for the miniature word-pill map at one drawer width.
#[derive(Debug, Clone, Default)]
pub struct MatchMinimapLayout {
    pub total_height: f32,
    pub blocks: Vec<MatchMinimapBlockSpan>,
    pub pills: Vec<MatchMinimapPill>,
}

/// Hit-test outcome when clicking inside `DocumentMatchMinimap`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchMinimapHit {
    Match(usize),
    Block(usize),
}

/// Pure layout function mapping `MatchMinimapData` into wrapped rounded-pill coordinates
/// inside `[0, width]`.
pub fn compute_match_minimap_layout(data: &MatchMinimapData, width: f32) -> MatchMinimapLayout {
    let pad_x = 10.0_f32;
    let pad_y = 10.0_f32;
    let inner_w = (width - pad_x * 2.0).max(80.0);

    let mut blocks = Vec::with_capacity(data.blocks.len());
    let mut pills = Vec::new();
    let mut y = pad_y;

    for mb in &data.blocks {
        if mb.words.is_empty() {
            continue;
        }
        if mb.is_heading && !blocks.is_empty() {
            y += 4.0;
        }
        let y_top = y;
        let pill_start = pills.len();
        let pill_h = if mb.is_heading { 6.0 } else { 4.5 };
        let line_step = if mb.is_heading { 9.5 } else { 7.5 };
        let word_gap = if mb.is_heading { 3.0 } else { 2.5 };
        let max_pill_w = (inner_w * 0.45).clamp(16.0, 44.0);

        let mut x = pad_x;
        for w in &mb.words {
            let pw = (f32::from(w.len) * 2.2).clamp(5.5, max_pill_w);
            if x > pad_x && x + pw > pad_x + inner_w {
                x = pad_x;
                y += line_step;
            }
            pills.push(MatchMinimapPill {
                x,
                y,
                width: pw,
                height: pill_h,
                is_heading: mb.is_heading,
                match_idx: w.match_idx,
            });
            x += pw + word_gap;
        }

        y += pill_h;
        let y_bot = y;
        blocks.push(MatchMinimapBlockSpan {
            block_idx: mb.block_idx,
            y_top,
            y_bot,
            pill_start,
            pill_end: pills.len(),
        });
        y += 6.5;
    }

    MatchMinimapLayout {
        total_height: (y + pad_y).max(96.0),
        blocks,
        pills,
    }
}

/// Squared Euclidean distance from `(px, py)` to the axis-aligned rect `[x, x+w] x [y, y+h]`
/// when the point lies inside its `±apron` neighborhood; returns `Some(0.0)` for exact interior hits.
pub(crate) fn rect_apron_dist_sq(
    rect: (f32, f32, f32, f32),
    px: f32,
    py: f32,
    apron: f32,
) -> Option<f32> {
    let (x, y, w, h) = rect;
    if px < x - apron || px > x + w + apron || py < y - apron || py > y + h + apron {
        return None;
    }
    let dx = if px < x {
        x - px
    } else if px > x + w {
        px - (x + w)
    } else {
        0.0
    };
    let dy = if py < y {
        y - py
    } else if py > y + h {
        py - (y + h)
    } else {
        0.0
    };
    Some(dx * dx + dy * dy)
}

/// Returns the hit-tested match (preferring exact pill interiors, then the closest highlighted
/// pill within a 3 px forgiving apron) or fallback block index at `(local_x, local_y)`.
pub fn hit_test_match_minimap(
    layout: &MatchMinimapLayout,
    local_x: f32,
    local_y: f32,
) -> Option<MatchMinimapHit> {
    if layout.blocks.is_empty() {
        return None;
    }
    let idx = layout.blocks.partition_point(|b| b.y_bot + 4.0 < local_y);
    let lo = idx.saturating_sub(1);
    let hi = (idx + 2).min(layout.blocks.len());

    let mut best_pill: Option<(f32, usize)> = None;
    for b in &layout.blocks[lo..hi] {
        for pill in &layout.pills[b.pill_start..b.pill_end] {
            if let Some(match_idx) = pill.match_idx
                && let Some(dist_sq) =
                    rect_apron_dist_sq((pill.x, pill.y, pill.width, pill.height), local_x, local_y, 3.0)
            {
                if dist_sq == 0.0 {
                    return Some(MatchMinimapHit::Match(match_idx));
                }
                if best_pill.is_none_or(|(best_d, _)| dist_sq < best_d) {
                    best_pill = Some((dist_sq, match_idx));
                }
            }
        }
    }
    if let Some((_, match_idx)) = best_pill {
        return Some(MatchMinimapHit::Match(match_idx));
    }

    let mut best_block: Option<(f32, usize)> = None;
    for b in &layout.blocks[lo..hi] {
        if local_y >= b.y_top - 3.0 && local_y <= b.y_bot + 3.0 {
            let dy = if local_y < b.y_top {
                b.y_top - local_y
            } else if local_y > b.y_bot {
                local_y - b.y_bot
            } else {
                0.0
            };
            if dy == 0.0 {
                return Some(MatchMinimapHit::Block(b.block_idx));
            }
            if best_block.is_none_or(|(best_d, _)| dy < best_d) {
                best_block = Some((dy, b.block_idx));
            }
        }
    }
    best_block.map(|(_, idx)| MatchMinimapHit::Block(idx))
}

/// Computes the Y position of `focused_match_idx` inside the minimap for scroll-into-view.
pub fn focused_match_minimap_y(
    data: &MatchMinimapData,
    focused_match_idx: usize,
    width: f32,
) -> Option<f32> {
    let layout = compute_match_minimap_layout(data, width);
    layout
        .pills
        .iter()
        .find(|p| p.match_idx == Some(focused_match_idx))
        .map(|p| p.y)
}

/// Highlight and focus colors passed to `DocumentMatchMinimap` and `view_match_review_panel`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MatchReviewColors {
    pub highlight: [f32; 4],
    pub focus_bg: [f32; 4],
}

/// Immutable presentation parameters for `DocumentMatchMinimap`.
#[derive(Debug, Clone)]
pub struct MatchMinimapView {
    pub data: Arc<MatchMinimapData>,
    pub focused_match_idx: Option<usize>,
    pub colors: MatchReviewColors,
    pub palette: ThemePalette,
}

fn convert_minimap_to_doc_map(data: &MatchMinimapData) -> DocumentMapData {
    let blocks = data
        .blocks
        .iter()
        .map(|mb| {
            let block_matches: Vec<usize> = mb.words.iter().filter_map(|w| w.match_idx).collect();
            let has_secondary_match = mb.words.iter().any(|w| w.secondary_hit);
            DocumentMapBlock {
                block_idx: mb.block_idx,
                block_id: mb.block_idx as u64,
                kind: DocumentMapBlockKind::Paragraph,
                dual_side: None,
                words: mb.words.clone(),
                block_matches,
                has_secondary_match,
                flags: folio_core::BlockFlags::EMPTY,
            }
        })
        .collect();
    DocumentMapData { blocks }
}

/// Backwards-compatible wrapper rendering a `MatchMinimapView` through [`UnifiedDocumentMap`].
pub struct DocumentMatchMinimap<Message>(UnifiedDocumentMap<Message>);

impl<Message> DocumentMatchMinimap<Message> {
    pub fn new(
        view: MatchMinimapView,
        on_select_match: impl Fn(usize) -> Message + 'static,
        on_select_block: impl Fn(usize) -> Message + 'static,
    ) -> Self {
        Self(UnifiedDocumentMap::new(
            UnifiedDocumentMapView {
                backing: DocumentMapBacking::Materialized(Arc::new(convert_minimap_to_doc_map(
                    &view.data,
                ))),
                collapsed_headings: Arc::new(BTreeSet::new()),
                camera: DocumentMapCamera::default(),
                show_highlights: true,
                focused_match_idx: view.focused_match_idx,
                colors: view.colors,
                secondary_highlight: None,
                palette: view.palette,
            },
            UnifiedDocumentMapHandlers {
                on_toggle_collapse: None,
                on_select_match: Box::new(on_select_match),
                on_select_block: Box::new(on_select_block),
                on_move_blocks: None,
                on_scroll_viewport: None,
                on_scrub_fraction: None,
            },
        ))
    }
}

impl<'a, Message: 'a, Theme: 'a, Renderer> From<DocumentMatchMinimap<Message>>
    for Element<'a, Message, Theme, Renderer>
where
    Renderer:
        iced::advanced::graphics::core::Renderer + iced::advanced::text::Renderer<Font = Font> + 'a,
{
    fn from(w: DocumentMatchMinimap<Message>) -> Self {
        w.0.into()
    }
}

/// Pluggable specification for the shared flat-hairline Match Review panel shell
/// (used by both Spelling and Search & Replace over [`UnifiedDocumentMap`]).
pub struct MatchReviewPanelSpec<'a, Message> {
    /// Top feature header zone (Search mode/inputs or Spelling live-check bar).
    pub header: Element<'a, Message>,
    /// Number of active matches or issues available to step through.
    pub total_matches: usize,
    /// Zero-based index of the currently focused match/issue (if any).
    pub focused_match_idx: Option<usize>,
    /// True while a background scan is still streaming additional matches.
    pub scanning: bool,
    /// Status text displayed in the toolbar when `total_matches == 0`.
    pub empty_status_label: String,
    pub empty_status_color: [f32; 4],
    /// Optional document-wide secondary action on the right of the toolbar (`Replace All` / `Fix All`).
    pub bulk_action: Option<Element<'a, Message>>,
    pub on_prev: Message,
    pub on_next: Message,
    /// Optional flat focused-match action section rendered above the Document Map.
    pub focused_section: Option<Element<'a, Message>>,
    /// Quiet shortcut cue aligned right in the Document Map header.
    pub map_hint: &'a str,
    pub map_view: UnifiedDocumentMapView,
    pub map_handlers: UnifiedDocumentMapHandlers<Message>,
    pub palette: ThemePalette,
}

/// Renders the shared flat-hairline Match Review panel layout: top feature header,
/// dedicated slim stepper + bulk toolbar, optional focused-match band above the map,
/// and the framed scrollbar-less `UnifiedDocumentMap`.
pub fn view_match_review_panel<'a, Message: Clone + 'a>(
    spec: MatchReviewPanelSpec<'a, Message>,
) -> Element<'a, Message> {
    let p = spec.palette;
    let mut col = column![container(spec.header).padding([8, 14]).width(Length::Fill)];

    let leading: Element<'a, Message> = if spec.total_matches > 0 {
        let display_idx = spec
            .focused_match_idx
            .filter(|&i| i < spec.total_matches)
            .unwrap_or(0);
        kit::match_stepper(
            display_idx + 1,
            spec.total_matches,
            spec.on_prev,
            spec.on_next,
            p,
        )
    } else {
        text(spec.empty_status_label)
            .size(11.5)
            .color(kit::rgba(spec.empty_status_color))
            .into()
    };

    let mut toolbar_row = row![leading].align_y(Alignment::Center).spacing(6);
    if spec.scanning && spec.total_matches > 0 {
        toolbar_row = toolbar_row.push(text("Scanning…").size(10.5).color(kit::rgba(p.muted_ink)));
    }
    toolbar_row = toolbar_row.push(space::horizontal());
    if let Some(bulk) = spec.bulk_action {
        toolbar_row = toolbar_row.push(bulk);
    }
    col = col.push(
        container(toolbar_row)
            .padding([7, 14])
            .width(Length::Fill)
            .align_y(Alignment::Center),
    );

    if let Some(section) = spec.focused_section {
        col = col.push(
            container(section)
                .padding([10, 14])
                .width(Length::Fill)
                .style(move |_| kit::tinted_band_surface(p)),
        );
    }

    let map_header = row![
        text("Document map")
            .size(10.5)
            .color(kit::rgba(p.muted_ink)),
        space::horizontal(),
        text(spec.map_hint).size(10.5).color(kit::rgba(p.muted_ink)),
    ]
    .align_y(Alignment::Center)
    .spacing(6);

    let map_widget: Element<'a, Message> =
        UnifiedDocumentMap::new(spec.map_view, spec.map_handlers).into();

    let map_zone = container(
        column![map_header, map_widget]
            .spacing(6)
            .height(Length::Fill),
    )
    .padding([10, 14])
    .width(Length::Fill)
    .height(Length::Fill);

    col.push(map_zone).height(Length::Fill).into()
}
