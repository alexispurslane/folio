//! Spelling-specific adapter over the shared `match_review::DocumentMatchMinimap` widget.

use crate::match_review::{
    DocumentMatchMinimap, MatchMinimapHit, MatchMinimapLayout, MatchMinimapView, MatchReviewColors,
    build_match_minimap_from_spell, compute_match_minimap_layout, focused_match_minimap_y,
    hit_test_match_minimap,
};
use crate::theme::ThemePalette;
use folio_spell::{DocSpellIssue, DocumentMinimap};
use iced::Element;
use std::sync::Arc;

/// One laid-out miniature word pill inside the zoomed-out document map.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MinimapPill {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub is_heading: bool,
    pub is_error: bool,
    pub global_issue_idx: Option<usize>,
}

/// Vertical span and pill slice for one document block inside `MinimapLayout`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MinimapBlockSpan {
    pub block_idx: usize,
    pub y_top: f32,
    pub y_bot: f32,
    pub pill_start: usize,
    pub pill_end: usize,
}

/// Cached geometry for the miniature word-pill map at one drawer width.
#[derive(Debug, Clone, Default)]
pub struct MinimapLayout {
    pub total_height: f32,
    pub blocks: Vec<MinimapBlockSpan>,
    pub pills: Vec<MinimapPill>,
    inner: MatchMinimapLayout,
}

/// Hit-test outcome when clicking inside the zoomed-out Spelling Minimap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MinimapHit {
    Issue(usize),
    Block(usize),
}

/// Pure layout function mapping a `DocumentMinimap` + ordered `DocSpellIssue`s into
/// wrapped rounded-pill coordinates inside `[0, width]`.
pub fn compute_minimap_layout(
    minimap: &DocumentMinimap,
    issues: &[DocSpellIssue],
    width: f32,
) -> MinimapLayout {
    let data = build_match_minimap_from_spell(minimap, issues);
    let inner = compute_match_minimap_layout(&data, width);
    let blocks = inner
        .blocks
        .iter()
        .map(|b| MinimapBlockSpan {
            block_idx: b.block_idx,
            y_top: b.y_top,
            y_bot: b.y_bot,
            pill_start: b.pill_start,
            pill_end: b.pill_end,
        })
        .collect();
    let pills = inner
        .pills
        .iter()
        .map(|p| MinimapPill {
            x: p.x,
            y: p.y,
            width: p.width,
            height: p.height,
            is_heading: p.is_heading,
            is_error: p.match_idx.is_some(),
            global_issue_idx: p.match_idx,
        })
        .collect();
    MinimapLayout {
        total_height: inner.total_height,
        blocks,
        pills,
        inner,
    }
}

/// Returns the hit-tested spelling issue or fallback block index at `(local_x, local_y)`.
pub fn hit_test_minimap(layout: &MinimapLayout, local_x: f32, local_y: f32) -> Option<MinimapHit> {
    hit_test_match_minimap(&layout.inner, local_x, local_y).map(|hit| match hit {
        MatchMinimapHit::Match(idx) => MinimapHit::Issue(idx),
        MatchMinimapHit::Block(blk) => MinimapHit::Block(blk),
    })
}

/// Computes the Y position of `focused_issue_idx` inside the minimap for scroll-into-view.
pub fn focused_issue_minimap_y(
    minimap: &DocumentMinimap,
    issues: &[DocSpellIssue],
    focused_issue_idx: usize,
    width: f32,
) -> Option<f32> {
    let data = build_match_minimap_from_spell(minimap, issues);
    focused_match_minimap_y(&data, focused_issue_idx, width)
}

/// Immutable snapshot of document minimap geometry and spelling issues for `SpellingMinimap`.
#[derive(Debug, Clone)]
pub struct MinimapSnapshot {
    pub minimap: Arc<DocumentMinimap>,
    pub issues: Arc<Vec<DocSpellIssue>>,
    pub focused_issue_idx: Option<usize>,
}

/// Backwards-compatible constructor wrapping `DocumentMatchMinimap` with Spelling palette colors.
pub struct SpellingMinimap<Message>(DocumentMatchMinimap<Message>);

impl<Message> SpellingMinimap<Message> {
    pub fn new(
        snapshot: MinimapSnapshot,
        palette: ThemePalette,
        on_select_issue: impl Fn(usize) -> Message + 'static,
        on_select_block: impl Fn(usize) -> Message + 'static,
    ) -> Self {
        let data = Arc::new(build_match_minimap_from_spell(
            &snapshot.minimap,
            &snapshot.issues,
        ));
        Self(DocumentMatchMinimap::new(
            MatchMinimapView {
                data,
                focused_match_idx: snapshot.focused_issue_idx,
                colors: MatchReviewColors {
                    highlight: palette.spell_error,
                    focus_bg: palette.spell_focus_bg,
                },
                palette,
            },
            on_select_issue,
            on_select_block,
        ))
    }
}

impl<'a, Message: 'a, Theme: 'a, Renderer> From<SpellingMinimap<Message>>
    for Element<'a, Message, Theme, Renderer>
where
    Renderer: iced::advanced::graphics::core::Renderer
        + iced::advanced::text::Renderer<Font = iced::Font>
        + 'a,
{
    fn from(w: SpellingMinimap<Message>) -> Self {
        w.0.into()
    }
}
