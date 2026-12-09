//! Unified Document Match Review panel shell and zoomed-out word-pill minimap widget.
//!
//! Both the Spelling drawer and the Search & Replace drawer render through this single
//! architecture: a pluggable header, a shared status and Prev/Next navigation bar with optional
//! bulk actions, an optional focused-match action card slot, and a virtually clipped miniature
//! document map highlighting every match pill across the manuscript.

use crate::kit;
use crate::theme::ThemePalette;
use folio_core::{BlockData, DocumentBuffer};
use folio_spell::{DocSpellIssue, DocumentMinimap};
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Quad};
use iced::advanced::widget::tree::{self, Tree};
use iced::advanced::{Clipboard, Shell, Widget};
use iced::mouse;
use iced::widget::{Id, column, container, row, scrollable, space, text};
use iced::{Alignment, Background, Border, Color, Element, Event, Length, Rectangle, Shadow, Size};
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
    /// Global index into the feature's match list when this word belongs to a highlighted match.
    pub match_idx: Option<usize>,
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
    let mut match_cursor = 0usize;

    for (block_idx, block) in doc.iter_blocks(0..doc.block_count()).enumerate() {
        while match_cursor < matches.len() && matches[match_cursor].block_idx < block_idx {
            match_cursor += 1;
        }
        let block_match_start = match_cursor;
        while match_cursor < matches.len() && matches[match_cursor].block_idx == block_idx {
            match_cursor += 1;
        }
        let block_matches = &matches[block_match_start..match_cursor];
        let is_heading = matches!(block.data, BlockData::Heading { .. });
        let words = build_block_minimap_words(&block.data, block_matches, block_match_start);
        blocks.push(MatchMinimapBlock {
            block_idx,
            is_heading,
            words,
        });
    }

    MatchMinimapData { blocks }
}

struct BlockPillBuilder<'a> {
    text: &'a str,
    block_matches: &'a [MatchAnchor],
    base_match_idx: usize,
    matched_flags: Vec<bool>,
    words: Vec<MatchMinimapWord>,
}

impl<'a> BlockPillBuilder<'a> {
    fn new(text: &'a str, block_matches: &'a [MatchAnchor], base_match_idx: usize) -> Self {
        Self {
            text,
            block_matches,
            base_match_idx,
            matched_flags: vec![false; block_matches.len()],
            words: Vec::new(),
        }
    }

    fn push_word(&mut self, range: Range<usize>) {
        let mut hit: Option<usize> = None;
        for (rel_idx, m) in self.block_matches.iter().enumerate() {
            let overlaps = if m.raw_range.is_empty() {
                m.raw_range.start >= range.start && m.raw_range.start <= range.end
            } else {
                m.raw_range.start < range.end && m.raw_range.end > range.start
            };
            if overlaps {
                self.matched_flags[rel_idx] = true;
                if hit.is_none() {
                    hit = Some(self.base_match_idx + rel_idx);
                }
            }
        }
        let char_len = self.text[range].chars().count().clamp(1, 255) as u8;
        self.words.push(MatchMinimapWord {
            len: char_len,
            match_idx: hit,
        });
    }

    fn finish(mut self) -> Vec<MatchMinimapWord> {
        for (rel_idx, covered) in self.matched_flags.iter().enumerate() {
            if !covered {
                self.words.push(MatchMinimapWord {
                    len: 3,
                    match_idx: Some(self.base_match_idx + rel_idx),
                });
            }
        }
        self.words
    }
}

fn build_block_minimap_words(
    data: &BlockData,
    block_matches: &[MatchAnchor],
    base_match_idx: usize,
) -> Vec<MatchMinimapWord> {
    if matches!(
        data,
        BlockData::Divider | BlockData::Image { .. } | BlockData::BibliographyEntry { .. }
    ) {
        return Vec::new();
    }
    let text = data.editable_text();
    let mut builder = BlockPillBuilder::new(&text, block_matches, base_match_idx);

    let mut word_start: Option<usize> = None;
    for (byte_idx, ch) in text.char_indices() {
        if ch.is_whitespace() {
            if let Some(start) = word_start.take() {
                builder.push_word(start..byte_idx);
            }
        } else if word_start.is_none() {
            word_start = Some(byte_idx);
        }
    }
    if let Some(start) = word_start {
        builder.push_word(start..text.len());
    }
    builder.finish()
}

/// Converts a background-computed `folio_spell::DocumentMinimap` + `DocSpellIssue` slice into
/// `MatchMinimapData` without re-scanning document text on the UI thread.
pub fn build_match_minimap_from_spell(
    minimap: &DocumentMinimap,
    issues: &[DocSpellIssue],
) -> MatchMinimapData {
    let mut block_first_issue: Vec<Option<usize>> = vec![None; minimap.blocks.len()];
    for (global_idx, issue) in issues.iter().enumerate() {
        if let Some(slot) = block_first_issue.get_mut(issue.block)
            && slot.is_none()
        {
            *slot = Some(global_idx);
        }
    }

    let blocks = minimap
        .blocks
        .iter()
        .map(|mb| {
            let base = block_first_issue.get(mb.block_idx).copied().flatten();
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

/// Returns the hit-tested match (preferring highlighted pills with a 3 px forgiving apron)
/// or fallback block index at `(local_x, local_y)`.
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
    let hi = (idx + 1).min(layout.blocks.len());

    for b in &layout.blocks[lo..hi] {
        for pill in &layout.pills[b.pill_start..b.pill_end] {
            if let Some(match_idx) = pill.match_idx
                && local_x >= pill.x - 3.0
                && local_x <= pill.x + pill.width + 3.0
                && local_y >= pill.y - 3.0
                && local_y <= pill.y + pill.height + 3.0
            {
                return Some(MatchMinimapHit::Match(match_idx));
            }
        }
    }

    for b in &layout.blocks[lo..hi] {
        if local_y >= b.y_top - 3.0 && local_y <= b.y_bot + 3.0 {
            return Some(MatchMinimapHit::Block(b.block_idx));
        }
    }
    None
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

#[derive(Default)]
struct MinimapWidgetState {
    cached_data: Option<Arc<MatchMinimapData>>,
    cached_width_q: u32,
    layout: MatchMinimapLayout,
}

impl MinimapWidgetState {
    fn ensure_layout(&mut self, data: &Arc<MatchMinimapData>, width: f32) -> &MatchMinimapLayout {
        let w_q = (width.max(80.0) * 2.0).round() as u32;
        let data_same = self
            .cached_data
            .as_ref()
            .is_some_and(|prev| Arc::ptr_eq(prev, data));
        if !data_same || self.cached_width_q != w_q {
            self.layout = compute_match_minimap_layout(data, width);
            self.cached_data = Some(Arc::clone(data));
            self.cached_width_q = w_q;
        }
        &self.layout
    }
}

/// Immutable presentation parameters for `DocumentMatchMinimap`.
#[derive(Debug, Clone)]
pub struct MatchMinimapView {
    pub data: Arc<MatchMinimapData>,
    pub focused_match_idx: Option<usize>,
    pub colors: MatchReviewColors,
    pub palette: ThemePalette,
}

/// Generalized zoomed-out miniature word-pill document map widget shared by Spelling and Search.
pub struct DocumentMatchMinimap<Message> {
    data: Arc<MatchMinimapData>,
    focused_match_idx: Option<usize>,
    colors: MatchReviewColors,
    palette: ThemePalette,
    on_select_match: Box<dyn Fn(usize) -> Message>,
    on_select_block: Box<dyn Fn(usize) -> Message>,
}

impl<Message> DocumentMatchMinimap<Message> {
    pub fn new(
        view: MatchMinimapView,
        on_select_match: impl Fn(usize) -> Message + 'static,
        on_select_block: impl Fn(usize) -> Message + 'static,
    ) -> Self {
        Self {
            data: view.data,
            focused_match_idx: view.focused_match_idx,
            colors: view.colors,
            palette: view.palette,
            on_select_match: Box::new(on_select_match),
            on_select_block: Box::new(on_select_block),
        }
    }
}

struct MinimapDrawColors {
    normal: Color,
    heading: Color,
    highlight: Color,
    focus_bg: Color,
    focus_ring: Color,
}

fn draw_minimap_pill<Renderer>(
    renderer: &mut Renderer,
    pill: &MatchMinimapPill,
    origin: (f32, f32),
    is_focused: bool,
    colors: &MinimapDrawColors,
) where
    Renderer: iced::advanced::graphics::core::Renderer,
{
    let rect = Rectangle {
        x: origin.0 + pill.x,
        y: origin.1 + pill.y,
        width: pill.width,
        height: pill.height,
    };

    if is_focused {
        renderer.fill_quad(
            Quad {
                bounds: Rectangle {
                    x: rect.x - 2.5,
                    y: rect.y - 2.5,
                    width: rect.width + 5.0,
                    height: rect.height + 5.0,
                },
                border: Border {
                    color: colors.focus_ring,
                    width: 1.5,
                    radius: 4.0.into(),
                },
                shadow: Shadow::default(),
                snap: true,
            },
            Background::Color(colors.focus_bg),
        );
    }

    let fill = if pill.match_idx.is_some() {
        colors.highlight
    } else if pill.is_heading {
        colors.heading
    } else {
        colors.normal
    };

    renderer.fill_quad(
        Quad {
            bounds: rect,
            border: Border {
                radius: (pill.height * 0.5).into(),
                ..Border::default()
            },
            shadow: Shadow::default(),
            snap: true,
        },
        Background::Color(fill),
    );
}

impl<Message, Theme, Renderer> Widget<Message, Theme, Renderer> for DocumentMatchMinimap<Message>
where
    Renderer: iced::advanced::graphics::core::Renderer,
{
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<MinimapWidgetState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(MinimapWidgetState::default())
    }

    fn size(&self) -> Size<Length> {
        Size {
            width: Length::Fill,
            height: Length::Shrink,
        }
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        _renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let state = tree.state.downcast_mut::<MinimapWidgetState>();
        let w = limits.max().width.clamp(120.0, 600.0);
        let computed = state.ensure_layout(&self.data, w);
        let h = computed.total_height;
        layout::Node::new(limits.resolve(Length::Fill, Length::Fixed(h), Size::new(w, h)))
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _viewport: &Rectangle,
    ) {
        if let Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) = event {
            let bounds = layout.bounds();
            if let Some(pos) = cursor.position_in(bounds) {
                let state = tree.state.downcast_mut::<MinimapWidgetState>();
                let computed = state.ensure_layout(&self.data, bounds.width);
                if let Some(hit) = hit_test_match_minimap(computed, pos.x, pos.y) {
                    match hit {
                        MatchMinimapHit::Match(idx) => shell.publish((self.on_select_match)(idx)),
                        MatchMinimapHit::Block(blk) => shell.publish((self.on_select_block)(blk)),
                    }
                    shell.capture_event();
                }
            }
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &Renderer,
    ) -> mouse::Interaction {
        let bounds = layout.bounds();
        if let Some(pos) = cursor.position_in(bounds) {
            let state = tree.state.downcast_ref::<MinimapWidgetState>();
            if hit_test_match_minimap(&state.layout, pos.x, pos.y).is_some() {
                return mouse::Interaction::Pointer;
            }
        }
        mouse::Interaction::default()
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        _theme: &Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let Some(visible) = bounds.intersection(viewport) else {
            return;
        };

        let p = self.palette;
        let to_color = |c: [f32; 4], alpha: f32| Color::from_rgba(c[0], c[1], c[2], c[3] * alpha);

        renderer.fill_quad(
            Quad {
                bounds,
                border: Border {
                    color: to_color(p.border, 1.0),
                    width: 1.0,
                    radius: 6.0.into(),
                },
                shadow: Shadow::default(),
                snap: true,
            },
            Background::Color(to_color(p.paper, 1.0)),
        );

        let state = tree.state.downcast_ref::<MinimapWidgetState>();
        let computed = &state.layout;
        if computed.blocks.is_empty() {
            return;
        }

        let vis_top = (visible.y - bounds.y - 12.0).max(0.0);
        let vis_bot = (visible.y + visible.height - bounds.y + 12.0).max(vis_top);

        let start_block = computed.blocks.partition_point(|b| b.y_bot < vis_top);
        let colors = MinimapDrawColors {
            normal: to_color(p.muted_ink, 0.28),
            heading: to_color(p.muted_ink, 0.50),
            highlight: to_color(self.colors.highlight, 0.96),
            focus_bg: to_color(self.colors.focus_bg, 1.0),
            focus_ring: to_color(p.accent, 1.0),
        };
        let origin = (bounds.x, bounds.y);

        renderer.with_layer(visible, |renderer| {
            for b in &computed.blocks[start_block..] {
                if b.y_top > vis_bot {
                    break;
                }
                for pill in &computed.pills[b.pill_start..b.pill_end] {
                    let is_focused = self.focused_match_idx.is_some()
                        && pill.match_idx == self.focused_match_idx;
                    draw_minimap_pill(renderer, pill, origin, is_focused, &colors);
                }
            }
        });
    }
}

impl<'a, Message: 'a, Theme: 'a, Renderer> From<DocumentMatchMinimap<Message>>
    for Element<'a, Message, Theme, Renderer>
where
    Renderer: iced::advanced::graphics::core::Renderer + 'a,
{
    fn from(w: DocumentMatchMinimap<Message>) -> Self {
        Self::new(w)
    }
}

/// Pluggable specification for the shared flat-hairline Match Review inspector panel
/// (used by both Spelling and Search & Replace).
pub struct MatchReviewPanelSpec<'a, Message> {
    /// Top feature header zone (Search mode/inputs or Spelling live-check bar).
    pub header: Element<'a, Message>,
    /// Number of active matches or issues available to step through.
    pub total_matches: usize,
    /// Zero-based index of the currently focused match/issue (if any).
    pub focused_match_idx: Option<usize>,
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
    pub minimap_data: Arc<MatchMinimapData>,
    pub colors: MatchReviewColors,
    pub minimap_scroll_id: &'static str,
    pub palette: ThemePalette,
    pub on_select_match: Box<dyn Fn(usize) -> Message>,
    pub on_select_block: Box<dyn Fn(usize) -> Message>,
}

/// Renders the shared flat-hairline Match Review panel layout: top feature header,
/// dedicated slim stepper + bulk toolbar, optional focused-match band above the map,
/// and the framed scrollable `DocumentMatchMinimap`.
pub fn view_match_review_panel<'a, Message: Clone + 'a>(
    spec: MatchReviewPanelSpec<'a, Message>,
) -> Element<'a, Message> {
    let p = spec.palette;
    let mut col = column![
        container(spec.header).padding([10, 14]).width(Length::Fill),
        kit::hairline_h(p.border),
    ];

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

    let mut toolbar_row = row![leading, space::horizontal()]
        .align_y(Alignment::Center)
        .spacing(6);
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
        col = col.push(kit::hairline_h(p.border));
        col = col.push(
            container(section)
                .padding([10, 14])
                .width(Length::Fill)
                .style(move |_| kit::tinted_band_surface(p)),
        );
    }

    col = col.push(kit::hairline_h(p.border));

    let map_header = row![
        text("Document map")
            .size(10.5)
            .color(kit::rgba(p.muted_ink)),
        space::horizontal(),
        text(spec.map_hint).size(10.5).color(kit::rgba(p.muted_ink)),
    ]
    .align_y(Alignment::Center)
    .spacing(6);

    let map_widget: Element<'a, Message> = DocumentMatchMinimap {
        data: spec.minimap_data,
        focused_match_idx: spec.focused_match_idx,
        colors: spec.colors,
        palette: p,
        on_select_match: spec.on_select_match,
        on_select_block: spec.on_select_block,
    }
    .into();

    let map_zone = container(
        column![
            map_header,
            scrollable(map_widget)
                .id(Id::new(spec.minimap_scroll_id))
                .height(Length::Fill)
                .width(Length::Fill),
        ]
        .spacing(6)
        .height(Length::Fill),
    )
    .padding([10, 14])
    .width(Length::Fill)
    .height(Length::Fill);

    col.push(map_zone).height(Length::Fill).into()
}
