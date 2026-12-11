use super::virtual_map::{
    CollapsedIndex, DocumentMapBacking, DocumentMapCamera, DocumentMapFrame, DocumentMapSource,
    DocumentMapViewport, VIEWPORT_HANDLE_HIT_W, WordPillLru,
    compute_viewport_camera_frame_with_index, viewport_handle_drag_to_fraction,
    viewport_handle_hit_rect,
};
use super::{
    DocumentMapData, DocumentMapDropTarget, DocumentMapHit, DocumentMapItem, DocumentMapItemVisual,
    DocumentMapLayout, DocumentMapPill, RIGHT_PAD_X, compute_document_map_drop_target,
    compute_document_map_layout, ellipsize_heading_for_width, hit_test_document_map,
    hit_test_document_map_drag_source, hit_test_document_map_item_index,
};
use crate::match_review::MatchReviewColors;
use crate::theme::ThemePalette;
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Quad};
use iced::advanced::text::{self as adv_text, Renderer as TextRenderer};
use iced::advanced::widget::Operation;
use iced::advanced::widget::tree::{self, Tree};
use iced::advanced::{Clipboard, Shell, Widget};
use iced::{
    Background, Border, Color, Element, Event, Font, Length, Pixels, Point, Rectangle, Shadow,
    Size, keyboard, mouse,
};
use std::collections::BTreeSet;
use std::ops::Range;
use std::sync::{Arc, Mutex};

const DRAG_THRESHOLD_PX: f32 = 5.0;
/// Map-scale wheel multiplier (~4x main editor speed, roughly 1 outline row per wheel notch).
const MAP_WHEEL_SPEED_MULTIPLIER: f64 = 4.0;

struct DocMapPress {
    start_pos: Point,
    hit: Option<DocumentMapHit>,
    drag_range: Option<Range<usize>>,
    dragging: bool,
    drop_target: Option<DocumentMapDropTarget>,
}

#[derive(Debug, Clone, Copy)]
struct ScrubDragState {
    start_y: f32,
    start_fraction: f32,
    handle_h: f32,
}

#[derive(Default)]
struct WidgetLayoutCache {
    cached_virtual: Option<Arc<DocumentMapSource>>,
    cached_materialized: Option<Arc<DocumentMapData>>,
    cached_collapsed: Option<Arc<BTreeSet<u64>>>,
    collapsed_index: CollapsedIndex,
    cached_width_q: u32,
    cached_height_q: u32,
    cached_scroll_q: i64,
    cached_ed_vh_q: u32,
    frame: DocumentMapFrame,
    pill_lru: WordPillLru,
}

impl WidgetLayoutCache {
    fn backing_matches(&self, backing: &DocumentMapBacking) -> bool {
        match backing {
            DocumentMapBacking::Virtual(src) => self
                .cached_virtual
                .as_ref()
                .is_some_and(|prev| Arc::ptr_eq(prev, src)),
            DocumentMapBacking::Materialized(data) => self
                .cached_materialized
                .as_ref()
                .is_some_and(|prev| Arc::ptr_eq(prev, data)),
        }
    }

    fn collapsed_matches(&self, collapsed: &Arc<BTreeSet<u64>>) -> bool {
        self.cached_collapsed
            .as_ref()
            .is_some_and(|prev| Arc::ptr_eq(prev, collapsed))
    }

    fn record_backing_and_collapsed(
        &mut self,
        backing: &DocumentMapBacking,
        collapsed: &Arc<BTreeSet<u64>>,
    ) {
        match backing {
            DocumentMapBacking::Virtual(src) => {
                self.cached_virtual = Some(Arc::clone(src));
                self.cached_materialized = None;
            }
            DocumentMapBacking::Materialized(data) => {
                self.cached_materialized = Some(Arc::clone(data));
                self.cached_virtual = None;
            }
        }
        self.cached_collapsed = Some(Arc::clone(collapsed));
    }

    fn ensure_frame(
        &mut self,
        backing: &DocumentMapBacking,
        collapsed: &Arc<BTreeSet<u64>>,
        viewport: DocumentMapViewport,
    ) {
        let w_q = (viewport.width.max(120.0) * 2.0).round() as u32;
        let h_q = (viewport.height.max(96.0) * 2.0).round() as u32;
        let scroll_q = (viewport.camera.editor_scroll_y * 4.0).round() as i64;
        let ed_vh_q = (viewport.camera.editor_viewport_h.max(120.0) * 2.0).round() as u32;
        let same_source = self.backing_matches(backing) && self.collapsed_matches(collapsed);

        match backing {
            DocumentMapBacking::Virtual(src) => {
                if same_source
                    && self.cached_width_q == w_q
                    && self.cached_height_q == h_q
                    && self.cached_scroll_q == scroll_q
                    && self.cached_ed_vh_q == ed_vh_q
                {
                    return;
                }
                if !same_source {
                    self.collapsed_index = CollapsedIndex::build(&src.snapshot, collapsed);
                    self.record_backing_and_collapsed(backing, collapsed);
                }
                self.frame = compute_viewport_camera_frame_with_index(
                    src,
                    collapsed,
                    &self.collapsed_index,
                    viewport,
                    &mut self.pill_lru,
                );
                self.cached_width_q = w_q;
                self.cached_height_q = h_q;
                self.cached_scroll_q = scroll_q;
                self.cached_ed_vh_q = ed_vh_q;
            }
            DocumentMapBacking::Materialized(data) => {
                if same_source && self.cached_width_q == w_q {
                    return;
                }
                let layout = compute_document_map_layout(data, collapsed, viewport.width);
                self.frame = DocumentMapFrame {
                    layout,
                    viewport_bracket: None,
                    scroll_fraction: 0.0,
                    thumb_fraction: 1.0,
                    scrollable: false,
                };
                self.record_backing_and_collapsed(backing, collapsed);
                self.cached_width_q = w_q;
                self.cached_height_q = h_q;
                self.cached_scroll_q = scroll_q;
                self.cached_ed_vh_q = ed_vh_q;
            }
        }
    }
}

#[derive(Default)]
struct DocMapWidgetState {
    cache: Mutex<WidgetLayoutCache>,
    press: Option<DocMapPress>,
    scrubbing: Option<ScrubDragState>,
    hovered_item: Option<usize>,
    handle_hovered: bool,
}

/// Immutable presentation parameters for [`UnifiedDocumentMap`].
#[derive(Debug, Clone)]
pub struct UnifiedDocumentMapView {
    pub backing: DocumentMapBacking,
    pub collapsed_headings: Arc<BTreeSet<u64>>,
    pub camera: DocumentMapCamera,
    pub show_highlights: bool,
    pub focused_match_idx: Option<usize>,
    pub colors: MatchReviewColors,
    pub palette: ThemePalette,
}

/// Callback invoked when dragging a block or heading subtree to a target block gap.
pub type MoveBlocksHandler<Message> = Box<dyn Fn(Range<usize>, usize) -> Message>;

/// Callback invoked when scrolling the wheel over the document map (`delta_y` in editor pixels).
pub type ScrollViewportHandler<Message> = Box<dyn Fn(f64) -> Message>;

/// Callback invoked when clicking or dragging the global scrub rail (`fraction` in `[0.0, 1.0]`).
pub type ScrubFractionHandler<Message> = Box<dyn Fn(f64) -> Message>;

/// Callbacks dispatched when clicking, dragging, scrubbing, or scrolling inside the document map.
pub struct UnifiedDocumentMapHandlers<Message> {
    pub on_toggle_collapse: Option<Box<dyn Fn(u64) -> Message>>,
    pub on_select_match: Box<dyn Fn(usize) -> Message>,
    pub on_select_block: Box<dyn Fn(usize) -> Message>,
    pub on_move_blocks: Option<MoveBlocksHandler<Message>>,
    pub on_scroll_viewport: Option<ScrollViewportHandler<Message>>,
    pub on_scrub_fraction: Option<ScrubFractionHandler<Message>>,
}

/// Virtualized unified interactive document map widget shared by Outline, Search, and Spelling.
pub struct UnifiedDocumentMap<Message> {
    view: UnifiedDocumentMapView,
    handlers: UnifiedDocumentMapHandlers<Message>,
}

impl<Message> UnifiedDocumentMap<Message> {
    pub fn new(
        view: UnifiedDocumentMapView,
        handlers: UnifiedDocumentMapHandlers<Message>,
    ) -> Self {
        Self { view, handlers }
    }
}

struct DrawPalette {
    palette: ThemePalette,
    ink: Color,
    muted_ink: Color,
    pill_normal: Color,
    border: Color,
    paper: Color,
    code_bg: Color,
    chrome_bg: Color,
    accent: Color,
    highlight: Color,
    focus_bg: Color,
    show_highlights: bool,
    focused_match_idx: Option<usize>,
}

fn fill_simple_quad<Renderer: iced::advanced::graphics::core::Renderer>(
    renderer: &mut Renderer,
    bounds: Rectangle,
    color: Color,
    radius: f32,
) {
    renderer.fill_quad(
        Quad {
            bounds,
            border: Border {
                radius: radius.into(),
                ..Border::default()
            },
            shadow: Shadow::default(),
            snap: true,
        },
        Background::Color(color),
    );
}

fn fill_bordered_quad<Renderer: iced::advanced::graphics::core::Renderer>(
    renderer: &mut Renderer,
    bounds: Rectangle,
    fill: Color,
    border_col: Color,
    radius: f32,
) {
    renderer.fill_quad(
        Quad {
            bounds,
            border: Border {
                color: border_col,
                width: 1.0,
                radius: radius.into(),
            },
            shadow: Shadow::default(),
            snap: true,
        },
        Background::Color(fill),
    );
}

fn draw_chevron_quads<Renderer: iced::advanced::graphics::core::Renderer>(
    renderer: &mut Renderer,
    cx: f32,
    cy: f32,
    collapsed: bool,
    color: Color,
) {
    if collapsed {
        // Right-pointing miniature triangle (▸) built from 3 crisp vertical steps.
        fill_simple_quad(
            renderer,
            Rectangle::new(Point::new(cx - 2.0, cy - 3.0), Size::new(1.5, 6.0)),
            color,
            0.5,
        );
        fill_simple_quad(
            renderer,
            Rectangle::new(Point::new(cx - 0.5, cy - 2.0), Size::new(1.5, 4.0)),
            color,
            0.5,
        );
        fill_simple_quad(
            renderer,
            Rectangle::new(Point::new(cx + 1.0, cy - 1.0), Size::new(1.5, 2.0)),
            color,
            0.5,
        );
    } else {
        // Down-pointing miniature triangle (▾) built from 3 crisp horizontal steps.
        fill_simple_quad(
            renderer,
            Rectangle::new(Point::new(cx - 3.0, cy - 2.0), Size::new(6.0, 1.5)),
            color,
            0.5,
        );
        fill_simple_quad(
            renderer,
            Rectangle::new(Point::new(cx - 2.0, cy - 0.5), Size::new(4.0, 1.5)),
            color,
            0.5,
        );
        fill_simple_quad(
            renderer,
            Rectangle::new(Point::new(cx - 1.0, cy + 1.0), Size::new(2.0, 1.5)),
            color,
            0.5,
        );
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ViewportHandleState {
    Idle,
    Hovered,
    Dragging,
}

fn draw_viewport_bracket<Renderer: iced::advanced::graphics::core::Renderer>(
    renderer: &mut Renderer,
    y_range: (f32, f32),
    bounds: Rectangle,
    accent: [f32; 4],
    handle_state: ViewportHandleState,
) {
    let (min_y, max_y) = y_range;
    let band = Rectangle {
        x: bounds.x + 4.0,
        y: bounds.y + min_y - 3.0,
        width: (bounds.width - 8.0).max(16.0),
        height: (max_y - min_y + 6.0).max(10.0),
    };
    let tint_alpha = match handle_state {
        ViewportHandleState::Dragging => 0.13,
        ViewportHandleState::Hovered => 0.11,
        ViewportHandleState::Idle => 0.09,
    };
    let tint = Color::from_rgba(accent[0], accent[1], accent[2], tint_alpha);
    fill_simple_quad(renderer, band, tint, 5.0);

    // The blue rounded left border itself serves as the draggable viewport scrub handle.
    let active = handle_state != ViewportHandleState::Idle;
    let rail_w = if active { 4.5 } else { 3.0 };
    let rail_alpha = if active { 1.0 } else { 0.88 };
    let rail = Rectangle {
        x: band.x,
        y: band.y + 1.0,
        width: rail_w,
        height: (band.height - 2.0).max(6.0),
    };
    fill_simple_quad(
        renderer,
        rail,
        Color::from_rgba(accent[0], accent[1], accent[2], rail_alpha),
        rail_w * 0.5,
    );
}

fn draw_hover_or_drag_highlights<Renderer: iced::advanced::graphics::core::Renderer>(
    renderer: &mut Renderer,
    state: &DocMapWidgetState,
    layout: &DocumentMapLayout,
    bounds: Rectangle,
    dp: &DrawPalette,
) {
    if let Some(ref press) = state.press
        && press.dragging
        && let Some(ref range) = press.drag_range
    {
        let drag_tint = Color::from_rgba(dp.accent.r, dp.accent.g, dp.accent.b, 0.16);
        for it in &layout.items {
            if it.block_idx >= range.start && it.block_idx < range.end {
                let row_rect = Rectangle {
                    x: bounds.x + 6.0,
                    y: bounds.y + it.y_top - 1.5,
                    width: (bounds.width - 12.0).max(12.0),
                    height: (it.y_bot - it.y_top + 3.0).max(6.0),
                };
                fill_simple_quad(renderer, row_rect, drag_tint, 4.0);
            }
        }
        return;
    }

    if let Some(hover_idx) = state.hovered_item
        && let Some(it) = layout.items.get(hover_idx)
    {
        let hover_tint = Color::from_rgba(dp.muted_ink.r, dp.muted_ink.g, dp.muted_ink.b, 0.09);
        let row_rect = Rectangle {
            x: bounds.x + 6.0,
            y: bounds.y + it.y_top - 1.5,
            width: (bounds.width - 12.0).max(12.0),
            height: (it.y_bot - it.y_top + 3.0).max(6.0),
        };
        fill_simple_quad(renderer, row_rect, hover_tint, 4.0);
    }
}

fn draw_drop_indicator<Renderer: iced::advanced::graphics::core::Renderer>(
    renderer: &mut Renderer,
    state: &DocMapWidgetState,
    bounds: Rectangle,
    accent: Color,
) {
    let Some(ref press) = state.press else {
        return;
    };
    if !press.dragging {
        return;
    }
    let Some(target) = press.drop_target else {
        return;
    };
    let y = bounds.y + target.line_y;
    let bar_x = bounds.x + 8.0;
    let bar_w = (bounds.width - 16.0).max(16.0);
    fill_simple_quad(
        renderer,
        Rectangle::new(Point::new(bar_x, y - 1.0), Size::new(bar_w, 2.0)),
        accent,
        1.0,
    );
    fill_simple_quad(
        renderer,
        Rectangle::new(Point::new(bar_x - 2.5, y - 2.5), Size::new(5.0, 5.0)),
        accent,
        2.5,
    );
    fill_simple_quad(
        renderer,
        Rectangle::new(
            Point::new(bar_x + bar_w - 2.5, y - 2.5),
            Size::new(5.0, 5.0),
        ),
        accent,
        2.5,
    );
}

fn draw_pill<Renderer: iced::advanced::graphics::core::Renderer>(
    renderer: &mut Renderer,
    pill: &DocumentMapPill,
    origin: Point,
    dp: &DrawPalette,
) {
    let rect = Rectangle {
        x: origin.x + pill.x,
        y: origin.y + pill.y,
        width: pill.width,
        height: pill.height,
    };
    let is_hit = dp.show_highlights && pill.match_idx.is_some();
    let is_focused =
        is_hit && dp.focused_match_idx.is_some() && pill.match_idx == dp.focused_match_idx;

    if is_focused {
        renderer.fill_quad(
            Quad {
                bounds: Rectangle {
                    x: rect.x - 2.0,
                    y: rect.y - 2.0,
                    width: rect.width + 4.0,
                    height: rect.height + 4.0,
                },
                border: Border {
                    color: dp.accent,
                    width: 1.5,
                    radius: 3.5.into(),
                },
                shadow: Shadow::default(),
                snap: true,
            },
            Background::Color(dp.focus_bg),
        );
    }

    let fill = if is_hit { dp.highlight } else { dp.pill_normal };
    let draw_rect = if is_hit {
        Rectangle {
            y: rect.y - 0.5,
            height: rect.height + 1.0,
            ..rect
        }
    } else {
        rect
    };
    fill_simple_quad(renderer, draw_rect, fill, draw_rect.height * 0.5);
}

fn item_highlight_state(item: &DocumentMapItem, dp: &DrawPalette) -> (bool, bool) {
    if !dp.show_highlights {
        return (false, false);
    }
    let direct_hit = item.first_match.is_some();
    let direct_focus = dp
        .focused_match_idx
        .is_some_and(|f| item.has_match_indices.contains(&f));
    (direct_hit, direct_focus)
}

fn draw_heading_item<Renderer>(
    renderer: &mut Renderer,
    item: &DocumentMapItem,
    bounds: Rectangle,
    dp: &DrawPalette,
) where
    Renderer: iced::advanced::graphics::core::Renderer + TextRenderer<Font = Font>,
{
    let DocumentMapItemVisual::Heading {
        level,
        ref title,
        has_children,
        collapsed,
        chevron_x,
        text_x,
        collapsed_match_count,
        ref collapsed_match_range,
        ..
    } = item.visual
    else {
        return;
    };

    let row_y = bounds.y + item.y_top;
    let row_h = item.y_bot - item.y_top;
    let (direct_hit, direct_focus) = item_highlight_state(item, dp);
    let collapsed_has_hit = dp.show_highlights && collapsed && collapsed_match_count > 0;
    let collapsed_focus = collapsed_has_hit
        && dp
            .focused_match_idx
            .is_some_and(|f| collapsed_match_range.contains(&f));

    if direct_hit {
        let hi_rect = Rectangle::new(
            Point::new(bounds.x + text_x - 3.0, row_y + 1.0),
            Size::new(
                (bounds.width - text_x - RIGHT_PAD_X + 3.0).max(20.0),
                row_h - 2.0,
            ),
        );
        let bg = if direct_focus {
            dp.focus_bg
        } else {
            Color::from_rgba(dp.highlight.r, dp.highlight.g, dp.highlight.b, 0.16)
        };
        let border = if direct_focus {
            dp.accent
        } else {
            Color::from_rgba(dp.highlight.r, dp.highlight.g, dp.highlight.b, 0.55)
        };
        fill_bordered_quad(renderer, hi_rect, bg, border, 4.0);
    }

    if has_children {
        draw_chevron_quads(
            renderer,
            bounds.x + chevron_x + 5.0,
            row_y + row_h * 0.5,
            collapsed,
            dp.muted_ink,
        );
    }

    let dot_reserve = if collapsed_has_hit { 14.0 } else { 0.0 };
    let text_w = (bounds.width - text_x - RIGHT_PAD_X - dot_reserve).max(24.0);
    let (size_px, weight, color) = match level {
        1 => (11.5, iced::font::Weight::Semibold, dp.ink),
        2 => (11.0, iced::font::Weight::Semibold, dp.ink),
        _ => (10.5, iced::font::Weight::Medium, dp.muted_ink),
    };
    let clip = Rectangle::new(
        Point::new(bounds.x + text_x, row_y),
        Size::new(text_w, row_h),
    );
    let label = ellipsize_heading_for_width(title, text_w, size_px);
    renderer.fill_text(
        adv_text::Text {
            content: label,
            bounds: Size::new(f32::INFINITY, row_h),
            size: Pixels(size_px),
            line_height: adv_text::LineHeight::default(),
            font: Font {
                weight,
                ..Font::DEFAULT
            },
            align_x: adv_text::Alignment::Left,
            align_y: iced::alignment::Vertical::Center,
            shaping: adv_text::Shaping::Advanced,
            wrapping: adv_text::Wrapping::None,
        },
        Point::new(bounds.x + text_x, row_y + row_h * 0.5),
        color,
        clip,
    );

    if collapsed_has_hit {
        let dot_x = bounds.x + bounds.width - RIGHT_PAD_X - 7.0;
        let dot_y = row_y + row_h * 0.5 - 3.5;
        if collapsed_focus {
            fill_bordered_quad(
                renderer,
                Rectangle::new(Point::new(dot_x - 2.0, dot_y - 2.0), Size::new(11.0, 11.0)),
                dp.focus_bg,
                dp.accent,
                5.5,
            );
        }
        fill_simple_quad(
            renderer,
            Rectangle::new(Point::new(dot_x, dot_y), Size::new(7.0, 7.0)),
            dp.highlight,
            3.5,
        );
    }
}

fn draw_code_item<Renderer: iced::advanced::graphics::core::Renderer>(
    renderer: &mut Renderer,
    rect: Rectangle,
    line_count: u8,
    hit: (bool, bool),
    dp: &DrawPalette,
) {
    let (is_hit, is_focus) = hit;
    let fill = if is_focus {
        dp.focus_bg
    } else if is_hit {
        Color::from_rgba(dp.highlight.r, dp.highlight.g, dp.highlight.b, 0.16)
    } else {
        dp.code_bg
    };
    let border = if is_focus {
        dp.accent
    } else if is_hit {
        dp.highlight
    } else {
        dp.border
    };
    fill_bordered_quad(renderer, rect, fill, border, 4.0);

    let vis_lines = line_count.clamp(2, 5);
    let inner_w = (rect.width - 12.0).max(12.0);
    let widths = [0.58_f32, 0.78, 0.44, 0.68, 0.36];
    let indents = [0.0_f32, 8.0, 8.0, 4.0, 0.0];
    let bar_col = if is_hit { dp.highlight } else { dp.pill_normal };
    for i in 0..usize::from(vis_lines) {
        let bw = (inner_w * widths[i % widths.len()]).max(10.0);
        let bx = rect.x + 6.0 + indents[i % indents.len()].min(inner_w * 0.25);
        let by = rect.y + 4.5 + (i as f32) * 4.5;
        fill_simple_quad(
            renderer,
            Rectangle::new(Point::new(bx, by), Size::new(bw, 2.5)),
            bar_col,
            1.25,
        );
    }
}

fn draw_latex_item<Renderer: iced::advanced::graphics::core::Renderer>(
    renderer: &mut Renderer,
    rect: Rectangle,
    hit: (bool, bool),
    dp: &DrawPalette,
) {
    let (is_hit, is_focus) = hit;
    let fill = if is_focus {
        dp.focus_bg
    } else if is_hit {
        Color::from_rgba(dp.highlight.r, dp.highlight.g, dp.highlight.b, 0.16)
    } else {
        dp.chrome_bg
    };
    let border = if is_focus {
        dp.accent
    } else if is_hit {
        dp.highlight
    } else {
        dp.border
    };
    fill_bordered_quad(renderer, rect, fill, border, 4.0);

    let seg_col = if is_hit {
        dp.highlight
    } else {
        Color::from_rgba(dp.muted_ink.r, dp.muted_ink.g, dp.muted_ink.b, 0.55)
    };
    let cy = rect.y + rect.height * 0.5 - 1.5;
    let total_w = (rect.width * 0.46).clamp(32.0, 74.0);
    let start_x = rect.x + (rect.width - total_w) * 0.5;
    let w1 = total_w * 0.28;
    let w2 = total_w * 0.36;
    let w3 = total_w * 0.22;
    fill_simple_quad(
        renderer,
        Rectangle::new(Point::new(start_x, cy), Size::new(w1, 3.0)),
        seg_col,
        1.5,
    );
    fill_simple_quad(
        renderer,
        Rectangle::new(Point::new(start_x + w1 + 4.0, cy), Size::new(w2, 3.0)),
        seg_col,
        1.5,
    );
    fill_simple_quad(
        renderer,
        Rectangle::new(Point::new(start_x + w1 + w2 + 8.0, cy), Size::new(w3, 3.0)),
        seg_col,
        1.5,
    );
}

fn draw_table_item<Renderer: iced::advanced::graphics::core::Renderer>(
    renderer: &mut Renderer,
    rect: Rectangle,
    dims: (u8, u8),
    hit: (bool, bool),
    dp: &DrawPalette,
) {
    let (rows, cols) = dims;
    let (is_hit, is_focus) = hit;
    let border = if is_focus {
        dp.accent
    } else if is_hit {
        dp.highlight
    } else {
        dp.border
    };
    let header_fill = if is_focus {
        dp.focus_bg
    } else if is_hit {
        Color::from_rgba(dp.highlight.r, dp.highlight.g, dp.highlight.b, 0.20)
    } else {
        dp.chrome_bg
    };
    fill_bordered_quad(renderer, rect, dp.paper, border, 3.0);

    let vis_rows = usize::from(rows.clamp(1, 4)) + 1;
    let vis_cols = usize::from(cols.clamp(2, 5));
    let row_h = (rect.height - 2.0) / (vis_rows as f32);
    fill_simple_quad(
        renderer,
        Rectangle::new(
            Point::new(rect.x + 1.0, rect.y + 1.0),
            Size::new((rect.width - 2.0).max(1.0), row_h),
        ),
        header_fill,
        1.5,
    );
    for r in 1..vis_rows {
        let ly = rect.y + 1.0 + (r as f32) * row_h;
        fill_simple_quad(
            renderer,
            Rectangle::new(
                Point::new(rect.x + 1.0, ly),
                Size::new((rect.width - 2.0).max(1.0), 1.0),
            ),
            dp.border,
            0.0,
        );
    }
    let col_w = (rect.width - 2.0) / (vis_cols as f32);
    for c in 1..vis_cols {
        let lx = rect.x + 1.0 + (c as f32) * col_w;
        fill_simple_quad(
            renderer,
            Rectangle::new(
                Point::new(lx, rect.y + 1.0),
                Size::new(1.0, (rect.height - 2.0).max(1.0)),
            ),
            dp.border,
            0.0,
        );
    }
}

fn draw_image_item<Renderer: iced::advanced::graphics::core::Renderer>(
    renderer: &mut Renderer,
    rect: Rectangle,
    hit: (bool, bool),
    dp: &DrawPalette,
) {
    let (is_hit, is_focus) = hit;
    let border = if is_focus {
        dp.accent
    } else if is_hit {
        dp.highlight
    } else {
        dp.border
    };
    fill_bordered_quad(renderer, rect, dp.chrome_bg, border, 4.0);

    // Subtle geometric horizon + sun dot silhouette inside the frame.
    let sil = Color::from_rgba(dp.muted_ink.r, dp.muted_ink.g, dp.muted_ink.b, 0.28);
    let inner_x = rect.x + 6.0;
    let inner_w = (rect.width - 12.0).max(8.0);
    let base_y = rect.y + rect.height - 5.0;
    fill_simple_quad(
        renderer,
        Rectangle::new(Point::new(inner_x, base_y), Size::new(inner_w, 2.0)),
        sil,
        1.0,
    );
    fill_simple_quad(
        renderer,
        Rectangle::new(
            Point::new(inner_x + inner_w * 0.14, base_y - 4.0),
            Size::new(inner_w * 0.34, 4.0),
        ),
        sil,
        1.5,
    );
    fill_simple_quad(
        renderer,
        Rectangle::new(
            Point::new(inner_x + inner_w * 0.48, base_y - 6.0),
            Size::new(inner_w * 0.30, 6.0),
        ),
        sil,
        1.5,
    );
    fill_simple_quad(
        renderer,
        Rectangle::new(
            Point::new(rect.x + rect.width - 13.0, rect.y + 5.0),
            Size::new(4.0, 4.0),
        ),
        sil,
        2.0,
    );
}

fn draw_item<Renderer>(
    renderer: &mut Renderer,
    item: &DocumentMapItem,
    pills: &[DocumentMapPill],
    bounds: Rectangle,
    dp: &DrawPalette,
) where
    Renderer: iced::advanced::graphics::core::Renderer + TextRenderer<Font = Font>,
{
    let origin = Point::new(bounds.x, bounds.y);
    let hit = item_highlight_state(item, dp);

    match item.visual {
        DocumentMapItemVisual::Heading { .. } => draw_heading_item(renderer, item, bounds, dp),
        DocumentMapItemVisual::Paragraph | DocumentMapItemVisual::BibliographyEntry => {
            for pill in pills {
                draw_pill(renderer, pill, origin, dp);
            }
        }
        DocumentMapItemVisual::Quote { bar_x } => {
            let rail = Rectangle::new(
                Point::new(bounds.x + bar_x, bounds.y + item.y_top),
                Size::new(2.0, (item.y_bot - item.y_top).max(4.0)),
            );
            fill_simple_quad(
                renderer,
                rail,
                Color::from_rgba(dp.muted_ink.r, dp.muted_ink.g, dp.muted_ink.b, 0.55),
                1.0,
            );
            for pill in pills {
                draw_pill(renderer, pill, origin, dp);
            }
        }
        DocumentMapItemVisual::Callout { kind, x, width } => {
            let colors = dp.palette.callout_colors(kind);
            let rect = Rectangle::new(
                Point::new(bounds.x + x, bounds.y + item.y_top),
                Size::new(width, (item.y_bot - item.y_top).max(14.0)),
            );
            fill_bordered_quad(
                renderer,
                rect,
                Color::from_rgba(
                    colors.surface_tint[0],
                    colors.surface_tint[1],
                    colors.surface_tint[2],
                    colors.surface_tint[3],
                ),
                Color::from_rgba(
                    colors.border[0],
                    colors.border[1],
                    colors.border[2],
                    colors.border[3],
                ),
                3.5,
            );
            fill_simple_quad(
                renderer,
                Rectangle::new(Point::new(rect.x + 5.0, rect.y + 3.0), Size::new(14.0, 2.0)),
                Color::from_rgba(
                    colors.accent[0],
                    colors.accent[1],
                    colors.accent[2],
                    colors.accent[3],
                ),
                1.0,
            );
            for pill in pills {
                draw_pill(renderer, pill, origin, dp);
            }
        }
        DocumentMapItemVisual::BulletItem { marker_x } => {
            fill_simple_quad(
                renderer,
                Rectangle::new(
                    Point::new(bounds.x + marker_x, bounds.y + item.y_top + 0.5),
                    Size::new(3.0, 3.0),
                ),
                Color::from_rgba(dp.muted_ink.r, dp.muted_ink.g, dp.muted_ink.b, 0.65),
                1.5,
            );
            for pill in pills {
                draw_pill(renderer, pill, origin, dp);
            }
        }
        DocumentMapItemVisual::NumberedItem { marker_x } => {
            fill_simple_quad(
                renderer,
                Rectangle::new(
                    Point::new(bounds.x + marker_x, bounds.y + item.y_top + 0.5),
                    Size::new(5.0, 2.5),
                ),
                Color::from_rgba(dp.muted_ink.r, dp.muted_ink.g, dp.muted_ink.b, 0.65),
                1.0,
            );
            for pill in pills {
                draw_pill(renderer, pill, origin, dp);
            }
        }
        DocumentMapItemVisual::Code {
            x,
            width,
            line_count,
        } => {
            let rect = Rectangle::new(
                Point::new(bounds.x + x, bounds.y + item.y_top),
                Size::new(width, item.y_bot - item.y_top),
            );
            draw_code_item(renderer, rect, line_count, hit, dp);
        }
        DocumentMapItemVisual::Latex { x, width } => {
            let rect = Rectangle::new(
                Point::new(bounds.x + x, bounds.y + item.y_top),
                Size::new(width, item.y_bot - item.y_top),
            );
            draw_latex_item(renderer, rect, hit, dp);
        }
        DocumentMapItemVisual::Table {
            x,
            width,
            rows,
            cols,
        } => {
            let rect = Rectangle::new(
                Point::new(bounds.x + x, bounds.y + item.y_top),
                Size::new(width, item.y_bot - item.y_top),
            );
            draw_table_item(renderer, rect, (rows, cols), hit, dp);
        }
        DocumentMapItemVisual::Image { x, width, height } => {
            let rect = Rectangle::new(
                Point::new(bounds.x + x, bounds.y + item.y_top),
                Size::new(width, height),
            );
            draw_image_item(renderer, rect, hit, dp);
        }
        DocumentMapItemVisual::Divider { x, width } => {
            let cy = bounds.y + (item.y_top + item.y_bot) * 0.5;
            fill_simple_quad(
                renderer,
                Rectangle::new(Point::new(bounds.x + x, cy), Size::new(width, 1.0)),
                dp.border,
                0.5,
            );
        }
    }
}

impl<Message> UnifiedDocumentMap<Message> {
    fn dispatch_click_hit(&self, hit: DocumentMapHit, shell: &mut Shell<'_, Message>) {
        match hit {
            DocumentMapHit::ToggleCollapse(block_id) => {
                if let Some(ref on_toggle) = self.handlers.on_toggle_collapse {
                    shell.publish(on_toggle(block_id));
                }
            }
            DocumentMapHit::Match(idx) => {
                shell.publish((self.handlers.on_select_match)(idx));
            }
            DocumentMapHit::Block(blk) => {
                shell.publish((self.handlers.on_select_block)(blk));
            }
        }
    }

    fn viewport_spec(&self, bounds: Rectangle) -> DocumentMapViewport {
        DocumentMapViewport {
            width: bounds.width,
            height: bounds.height,
            camera: self.view.camera,
        }
    }

    fn handle_wheel_event(
        &self,
        delta: mouse::ScrollDelta,
        visible: Option<Rectangle>,
        cursor: mouse::Cursor,
        shell: &mut Shell<'_, Message>,
    ) {
        let Some(vis) = visible else {
            return;
        };
        if !cursor.is_over(vis) {
            return;
        }
        let Some(ref on_scroll) = self.handlers.on_scroll_viewport else {
            return;
        };
        let dy = match delta {
            mouse::ScrollDelta::Lines { y, .. } => {
                -f64::from(y) * 54.0 * MAP_WHEEL_SPEED_MULTIPLIER
            }
            mouse::ScrollDelta::Pixels { y, .. } => -f64::from(y) * MAP_WHEEL_SPEED_MULTIPLIER,
        };
        shell.publish(on_scroll(dy));
        shell.capture_event();
    }

    fn hit_test_viewport_handle(&self, frame: &DocumentMapFrame, pos: Point) -> Option<f32> {
        if !frame.scrollable || self.handlers.on_scrub_fraction.is_none() {
            return None;
        }
        let bracket = frame.viewport_bracket?;
        if pos.x > VIEWPORT_HANDLE_HIT_W {
            return None;
        }
        let (top_y, bot_y) = viewport_handle_hit_rect(bracket);
        (pos.y >= top_y && pos.y <= bot_y).then_some(bot_y - top_y)
    }

    fn handle_press_event(
        &self,
        state: &mut DocMapWidgetState,
        bounds: Rectangle,
        pos: Point,
        shell: &mut Shell<'_, Message>,
    ) {
        let vp = self.viewport_spec(bounds);
        let (scrub_info, hit, drag_range) = {
            let mut cache = state.cache.lock().expect("doc map cache lock");
            cache.ensure_frame(&self.view.backing, &self.view.collapsed_headings, vp);
            if let Some(handle_h) = self.hit_test_viewport_handle(&cache.frame, pos) {
                (Some((cache.frame.scroll_fraction, handle_h)), None, None)
            } else {
                let hit = hit_test_document_map(
                    &cache.frame.layout,
                    pos.x,
                    pos.y,
                    self.view.show_highlights,
                );
                let drag = if self.handlers.on_move_blocks.is_some() {
                    hit_test_document_map_drag_source(&cache.frame.layout, pos.y)
                } else {
                    None
                };
                (None, hit, drag)
            }
        };

        if let Some((start_fraction, handle_h)) = scrub_info {
            state.scrubbing = Some(ScrubDragState {
                start_y: pos.y,
                start_fraction,
                handle_h,
            });
            state.hovered_item = None;
            shell.request_redraw();
            shell.capture_event();
            return;
        }

        if hit.is_some() || drag_range.is_some() {
            state.press = Some(DocMapPress {
                start_pos: pos,
                hit,
                drag_range,
                dragging: false,
                drop_target: None,
            });
            shell.capture_event();
        }
    }

    fn handle_cursor_moved_event(
        &self,
        state: &mut DocMapWidgetState,
        bounds: Rectangle,
        cursor: mouse::Cursor,
        shell: &mut Shell<'_, Message>,
    ) {
        if let Some(scrub) = state.scrubbing {
            if let Some(win_pos) = cursor.position()
                && let Some(ref on_scrub) = self.handlers.on_scrub_fraction
            {
                let local_y = win_pos.y - bounds.y;
                let frac = viewport_handle_drag_to_fraction(
                    scrub.start_y,
                    scrub.start_fraction,
                    local_y,
                    bounds.height,
                    scrub.handle_h,
                );
                shell.publish(on_scrub(frac));
                shell.request_redraw();
            }
            return;
        }

        let vp = self.viewport_spec(bounds);
        if let Some(ref mut press) = state.press {
            let Some(win_pos) = cursor.position() else {
                return;
            };
            let local_pos = Point::new(win_pos.x - bounds.x, win_pos.y - bounds.y);
            if let Some(ref range) = press.drag_range {
                if !press.dragging && press.start_pos.distance(local_pos) >= DRAG_THRESHOLD_PX {
                    press.dragging = true;
                }
                if press.dragging {
                    let mut cache = state.cache.lock().expect("doc map cache lock");
                    cache.ensure_frame(&self.view.backing, &self.view.collapsed_headings, vp);
                    press.drop_target =
                        compute_document_map_drop_target(&cache.frame.layout, range, local_pos.y);
                    shell.request_redraw();
                }
            }
            return;
        }

        let (next_handle_hover, next_hover) = match cursor.position_in(bounds) {
            Some(pos) => {
                let mut cache = state.cache.lock().expect("doc map cache lock");
                cache.ensure_frame(&self.view.backing, &self.view.collapsed_headings, vp);
                if self.hit_test_viewport_handle(&cache.frame, pos).is_some() {
                    (true, None)
                } else {
                    (
                        false,
                        hit_test_document_map_item_index(&cache.frame.layout, pos.y),
                    )
                }
            }
            None => (false, None),
        };
        if next_handle_hover != state.handle_hovered || next_hover != state.hovered_item {
            state.handle_hovered = next_handle_hover;
            state.hovered_item = next_hover;
            shell.request_redraw();
        }
    }

    fn handle_release_event(&self, state: &mut DocMapWidgetState, shell: &mut Shell<'_, Message>) {
        if state.scrubbing.take().is_some() {
            shell.request_redraw();
            shell.capture_event();
            return;
        }
        let Some(press) = state.press.take() else {
            return;
        };
        if press.dragging {
            if let (Some(range), Some(target), Some(on_move)) = (
                press.drag_range,
                press.drop_target,
                self.handlers.on_move_blocks.as_ref(),
            ) {
                shell.publish(on_move(range, target.target_gap));
            }
        } else if let Some(hit) = press.hit {
            self.dispatch_click_hit(hit, shell);
        }
        shell.request_redraw();
        shell.capture_event();
    }
}

impl<Message, Theme, Renderer> Widget<Message, Theme, Renderer> for UnifiedDocumentMap<Message>
where
    Renderer: iced::advanced::graphics::core::Renderer + TextRenderer<Font = Font>,
{
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<DocMapWidgetState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(DocMapWidgetState::default())
    }

    fn size(&self) -> Size<Length> {
        Size {
            width: Length::Fill,
            height: Length::Fill,
        }
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        _renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let w = limits.max().width.clamp(120.0, 600.0);
        if limits.max().height.is_finite() {
            let h = limits.max().height.max(96.0);
            return layout::Node::new(limits.resolve(Length::Fill, Length::Fill, Size::new(w, h)));
        }
        let state = tree.state.downcast_mut::<DocMapWidgetState>();
        let mut cache = state.cache.lock().expect("doc map cache lock");
        cache.ensure_frame(
            &self.view.backing,
            &self.view.collapsed_headings,
            DocumentMapViewport {
                width: w,
                height: 600.0,
                camera: self.view.camera,
            },
        );
        let h = cache.frame.layout.total_height.max(96.0);
        layout::Node::new(limits.resolve(Length::Fill, Length::Fixed(h), Size::new(w, h)))
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        _renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        let bounds = layout.bounds();
        let vp = self.viewport_spec(bounds);
        let state = tree.state.downcast_mut::<DocMapWidgetState>();
        let mut cache = state.cache.lock().expect("doc map cache lock");
        cache.ensure_frame(&self.view.backing, &self.view.collapsed_headings, vp);
        for item in &cache.frame.layout.items {
            if let DocumentMapItemVisual::Heading {
                ref title, text_x, ..
            } = item.visual
            {
                let rect = Rectangle {
                    x: bounds.x + text_x,
                    y: bounds.y + item.y_top,
                    width: (bounds.width - text_x - RIGHT_PAD_X).max(20.0),
                    height: (item.y_bot - item.y_top).max(1.0),
                };
                operation.text(None, rect, title);
            }
        }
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
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let visible = bounds.intersection(viewport);
        let state = tree.state.downcast_mut::<DocMapWidgetState>();

        match event {
            Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
                self.handle_wheel_event(*delta, visible, cursor, shell);
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if visible.is_some_and(|v| cursor.is_over(v))
                    && let Some(pos) = cursor.position_in(bounds)
                {
                    self.handle_press_event(state, bounds, pos, shell);
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                let active_capture = state.press.is_some() || state.scrubbing.is_some();
                let effective_cursor =
                    if active_capture || visible.is_some_and(|v| cursor.is_over(v)) {
                        cursor
                    } else {
                        mouse::Cursor::Unavailable
                    };
                self.handle_cursor_moved_event(state, bounds, effective_cursor, shell);
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                self.handle_release_event(state, shell);
            }
            Event::Keyboard(keyboard::Event::KeyPressed {
                key: keyboard::Key::Named(keyboard::key::Named::Escape),
                ..
            }) if state.scrubbing.is_some() || state.press.as_ref().is_some_and(|p| p.dragging) => {
                state.scrubbing = None;
                state.press = None;
                shell.request_redraw();
                shell.capture_event();
            }
            _ => {}
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        _renderer: &Renderer,
    ) -> mouse::Interaction {
        let state = tree.state.downcast_ref::<DocMapWidgetState>();
        if state.scrubbing.is_some() || state.press.as_ref().is_some_and(|p| p.dragging) {
            return mouse::Interaction::Grabbing;
        }
        let bounds = layout.bounds();
        let visible = bounds.intersection(viewport);
        if visible.is_some_and(|v| cursor.is_over(v))
            && let Some(pos) = cursor.position_in(bounds)
        {
            let vp = self.viewport_spec(bounds);
            let mut cache = state.cache.lock().expect("doc map cache lock");
            cache.ensure_frame(&self.view.backing, &self.view.collapsed_headings, vp);
            if self.hit_test_viewport_handle(&cache.frame, pos).is_some() {
                return mouse::Interaction::Grab;
            }
            if hit_test_document_map_item_index(&cache.frame.layout, pos.y).is_some() {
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

        let p = self.view.palette;
        let to_color = |c: [f32; 4], alpha: f32| Color::from_rgba(c[0], c[1], c[2], c[3] * alpha);
        fill_bordered_quad(
            renderer,
            bounds,
            to_color(p.paper, 1.0),
            to_color(p.border, 1.0),
            6.0,
        );

        let vp = self.viewport_spec(bounds);
        let state = tree.state.downcast_ref::<DocMapWidgetState>();
        let mut cache = state.cache.lock().expect("doc map cache lock");
        cache.ensure_frame(&self.view.backing, &self.view.collapsed_headings, vp);
        if cache.frame.layout.items.is_empty() {
            return;
        }

        let dp = DrawPalette {
            palette: p,
            ink: to_color(p.ink, 1.0),
            muted_ink: to_color(p.muted_ink, 1.0),
            pill_normal: to_color(p.muted_ink, 0.30),
            border: to_color(p.border, 1.0),
            paper: to_color(p.paper, 1.0),
            code_bg: to_color(p.code_bg, 1.0),
            chrome_bg: to_color(p.chrome_bg, 1.0),
            accent: to_color(p.accent, 1.0),
            highlight: to_color(self.view.colors.highlight, 0.96),
            focus_bg: to_color(self.view.colors.focus_bg, 1.0),
            show_highlights: self.view.show_highlights,
            focused_match_idx: self.view.focused_match_idx,
        };

        let vis_top = -16.0_f32;
        let vis_bot = bounds.height + 16.0;
        let start_idx = cache
            .frame
            .layout
            .items
            .partition_point(|it| it.y_bot < vis_top);

        renderer.with_layer(visible, |renderer| {
            if let Some(y_range) = cache.frame.viewport_bracket {
                let handle_state = if state.scrubbing.is_some() {
                    ViewportHandleState::Dragging
                } else if state.handle_hovered {
                    ViewportHandleState::Hovered
                } else {
                    ViewportHandleState::Idle
                };
                draw_viewport_bracket(renderer, y_range, bounds, p.accent, handle_state);
            }
            draw_hover_or_drag_highlights(renderer, state, &cache.frame.layout, bounds, &dp);
            for item in &cache.frame.layout.items[start_idx..] {
                if item.y_top > vis_bot {
                    break;
                }
                let pills = &cache.frame.layout.pills[item.pill_start..item.pill_end];
                draw_item(renderer, item, pills, bounds, &dp);
            }
            draw_drop_indicator(renderer, state, bounds, dp.accent);
        });
    }
}

impl<'a, Message: 'a, Theme: 'a, Renderer> From<UnifiedDocumentMap<Message>>
    for Element<'a, Message, Theme, Renderer>
where
    Renderer: iced::advanced::graphics::core::Renderer + TextRenderer<Font = Font> + 'a,
{
    fn from(w: UnifiedDocumentMap<Message>) -> Self {
        Self::new(w)
    }
}
