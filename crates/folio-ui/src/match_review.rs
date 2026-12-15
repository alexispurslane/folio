//! Unified Document Match Review panel shell shared by Spelling and Search & Replace.
//!
//! Both drawers render through this single architecture over [`UnifiedDocumentMap`]:
//! a pluggable header, a shared status and Prev/Next navigation bar with optional
//! bulk actions, an optional focused-match action card slot, and the virtually clipped
//! [`UnifiedDocumentMap`] highlighting every match pill across the manuscript.

use crate::doc_map::{UnifiedDocumentMap, UnifiedDocumentMapHandlers, UnifiedDocumentMapView};
use crate::kit;
use crate::theme::ThemePalette;
use iced::widget::{column, container, row, space, text};
use iced::{Alignment, Element, Length};
use std::ops::Range;

/// One document match span used to highlight words inside the Document Map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchAnchor {
    pub block_idx: usize,
    pub raw_range: Range<usize>,
}

/// One miniature word pill inside a Document Map block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MatchMinimapWord {
    pub len: u8,
    /// Global index into the feature's primary match list when this word belongs to a highlighted match.
    pub match_idx: Option<usize>,
    /// True when this word also belongs to a secondary highlight channel (such as spellcheck
    /// errors layered inside the main Outline map alongside active search highlights).
    pub secondary_hit: bool,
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

/// Highlight and focus colors passed to [`UnifiedDocumentMap`] and [`view_match_review_panel`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MatchReviewColors {
    pub highlight: [f32; 4],
    pub focus_bg: [f32; 4],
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
