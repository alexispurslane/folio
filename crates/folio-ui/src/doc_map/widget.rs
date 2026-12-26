use super::draw_blocks::{
    draw_callout_frame, draw_code_item, draw_image_item, draw_latex_item, draw_table_item,
    draw_video_item, fill_bordered_quad, fill_simple_quad,
};
use super::script_outline::draw_scene_heading_item;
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
    hit_test_document_map_drag_source_at, hit_test_document_map_item_index,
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
pub(super) const MAP_WHEEL_SPEED_MULTIPLIER: f64 = 4.0;

struct DocMapPress {
    start_pos: Point,
    hit: Option<DocumentMapHit>,
    drag_range: Option<Range<usize>>,
    dragging: bool,
    drop_target: Option<DocumentMapDropTarget>,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct ScrubDragState {
    pub(super) start_y: f32,
    pub(super) start_fraction: f32,
    pub(super) handle_h: f32,
}

#[derive(Default)]
pub(super) struct WidgetLayoutCache {
    cached_virtual: Option<Arc<DocumentMapSource>>,
    cached_materialized: Option<Arc<DocumentMapData>>,
    cached_collapsed: Option<Arc<BTreeSet<u64>>>,
    collapsed_index: CollapsedIndex,
    cached_width_q: u32,
    cached_height_q: u32,
    cached_scroll_q: i64,
    cached_ed_vh_q: u32,
    pub(super) frame: DocumentMapFrame,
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

    pub(super) fn ensure_frame(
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
                let map_overflows_viewport = layout.total_height > viewport.height + 0.5;
                self.frame = DocumentMapFrame {
                    layout,
                    viewport_bracket: None,
                    scroll_fraction: 0.0,
                    thumb_fraction: 1.0,
                    scrollable: false,
                    map_overflows_viewport,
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
pub(super) struct DocMapWidgetState {
    pub(super) cache: Mutex<WidgetLayoutCache>,
    press: Option<DocMapPress>,
    pub(super) scrubbing: Option<ScrubDragState>,
    pub(super) touch: super::widget_touch::DocMapTouchState,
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
    /// Optional color for secondary word highlights layered beneath primary matches
    /// (for example, red spellcheck word rects shown in the main Outline alongside amber search hits).
    pub secondary_highlight: Option<[f32; 4]>,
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
    pub(super) view: UnifiedDocumentMapView,
    pub(super) handlers: UnifiedDocumentMapHandlers<Message>,
}

impl<Message> UnifiedDocumentMap<Message> {
    pub fn new(
        view: UnifiedDocumentMapView,
        handlers: UnifiedDocumentMapHandlers<Message>,
    ) -> Self {
        Self { view, handlers }
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct ItemHighlight {
    pub(super) color: Option<Color>,
    pub(super) is_focus: bool,
}

pub(super) struct DrawPalette {
    pub(super) palette: ThemePalette,
    pub(super) ink: Color,
    pub(super) muted_ink: Color,
    pub(super) pill_normal: Color,
    pub(super) border: Color,
    pub(super) paper: Color,
    pub(super) code_bg: Color,
    pub(super) chrome_bg: Color,
    pub(super) accent: Color,
    pub(super) highlight: Color,
    pub(super) secondary_highlight: Option<Color>,
    pub(super) focus_bg: Color,
    pub(super) show_highlights: bool,
    pub(super) focused_match_idx: Option<usize>,
}

pub(super) fn chevron_step_rects(cx: f32, cy: f32, collapsed: bool) -> [Rectangle; 3] {
    if collapsed {
        // Right-pointing miniature triangle (▸) built from 3 overlapping vertical steps
        // so high-DPI pixel snapping never opens subpixel gaps between slices.
        [
            Rectangle::new(Point::new(cx - 2.0, cy - 3.0), Size::new(1.5, 6.0)),
            Rectangle::new(Point::new(cx - 1.0, cy - 2.0), Size::new(2.0, 4.0)),
            Rectangle::new(Point::new(cx + 0.5, cy - 1.0), Size::new(2.0, 2.0)),
        ]
    } else {
        // Down-pointing miniature triangle (▾) built from 3 overlapping horizontal steps.
        [
            Rectangle::new(Point::new(cx - 3.0, cy - 2.0), Size::new(6.0, 1.5)),
            Rectangle::new(Point::new(cx - 2.0, cy - 1.0), Size::new(4.0, 2.0)),
            Rectangle::new(Point::new(cx - 1.0, cy + 0.5), Size::new(2.0, 2.0)),
        ]
    }
}

pub(super) fn draw_chevron_quads<Renderer: iced::advanced::graphics::core::Renderer>(
    renderer: &mut Renderer,
    cx: f32,
    cy: f32,
    collapsed: bool,
    color: Color,
) {
    for rect in chevron_step_rects(cx, cy, collapsed) {
        fill_simple_quad(renderer, rect, color, 0.0);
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
        let (hx, hw) = match it.visual.dual_column_bounds() {
            Some((x_min, x_max)) => (bounds.x + x_min - 2.0, (x_max - x_min + 4.0).max(12.0)),
            None => (bounds.x + 6.0, (bounds.width - 12.0).max(12.0)),
        };
        let row_rect = Rectangle {
            x: hx,
            y: bounds.y + it.y_top - 1.5,
            width: hw,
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
    draw_pill_with_base(renderer, pill, origin, dp.pill_normal, dp);
}

fn draw_pill_with_base<Renderer: iced::advanced::graphics::core::Renderer>(
    renderer: &mut Renderer,
    pill: &DocumentMapPill,
    origin: Point,
    base_color: Color,
    dp: &DrawPalette,
) {
    let rect = Rectangle {
        x: origin.x + pill.x,
        y: origin.y + pill.y,
        width: pill.width,
        height: pill.height,
    };
    let is_primary = dp.show_highlights && pill.match_idx.is_some();
    let sec_col = (dp.show_highlights && pill.secondary_hit)
        .then_some(dp.secondary_highlight)
        .flatten();
    let is_focused =
        is_primary && dp.focused_match_idx.is_some() && pill.match_idx == dp.focused_match_idx;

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

    let (fill, emphasized) = if is_primary {
        (dp.highlight, true)
    } else if let Some(col) = sec_col {
        (col, true)
    } else {
        (base_color, false)
    };
    let draw_rect = if emphasized {
        Rectangle {
            y: rect.y - 0.5,
            height: rect.height + 1.0,
            ..rect
        }
    } else {
        rect
    };
    fill_simple_quad(renderer, draw_rect, fill, draw_rect.height * 0.5);
    // When a misspelled word also matches an active search query, paint a crisp secondary
    // underline directly beneath the primary amber pill so both channels stay legible.
    if is_primary && let Some(col) = sec_col {
        fill_simple_quad(
            renderer,
            Rectangle::new(
                Point::new(draw_rect.x, draw_rect.y + draw_rect.height + 0.5),
                Size::new(draw_rect.width, 1.5),
            ),
            col,
            0.75,
        );
    }
}

fn item_highlight_state(item: &DocumentMapItem, dp: &DrawPalette) -> ItemHighlight {
    if !dp.show_highlights {
        return ItemHighlight {
            color: None,
            is_focus: false,
        };
    }
    if item.first_match.is_some() {
        let direct_focus = dp
            .focused_match_idx
            .is_some_and(|f| item.has_match_indices.contains(&f));
        return ItemHighlight {
            color: Some(dp.highlight),
            is_focus: direct_focus,
        };
    }
    if item.has_secondary_match && let Some(sec) = dp.secondary_highlight {
        return ItemHighlight {
            color: Some(sec),
            is_focus: false,
        };
    }
    ItemHighlight {
        color: None,
        is_focus: false,
    }
}

pub(super) fn draw_collapsed_heading_dots<Renderer: iced::advanced::graphics::core::Renderer>(
    renderer: &mut Renderer,
    right_mid: Point,
    primary: Option<bool>,
    secondary: Option<Color>,
    dp: &DrawPalette,
) {
    let mut right_edge = right_mid.x;
    let dot_y = right_mid.y - 3.5;
    if let Some(sec_col) = secondary {
        let dot_x = right_edge - 7.0;
        fill_simple_quad(
            renderer,
            Rectangle::new(Point::new(dot_x, dot_y), Size::new(7.0, 7.0)),
            sec_col,
            3.5,
        );
        right_edge -= 10.0;
    }
    if let Some(is_focus) = primary {
        let dot_x = right_edge - 7.0;
        if is_focus {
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

pub(super) fn draw_landmark_highlight_rect<Renderer: iced::advanced::graphics::core::Renderer>(
    renderer: &mut Renderer,
    bounds: Rectangle,
    row_geom: (f32, f32, f32),
    hit: ItemHighlight,
    dp: &DrawPalette,
) {
    let Some(hi_col) = hit.color else {
        return;
    };
    let (text_x, row_y, row_h) = row_geom;
    let hi_rect = Rectangle::new(
        Point::new(bounds.x + text_x - 3.0, row_y + 1.0),
        Size::new(
            (bounds.width - text_x - RIGHT_PAD_X + 3.0).max(20.0),
            row_h - 2.0,
        ),
    );
    let bg = if hit.is_focus {
        dp.focus_bg
    } else {
        Color::from_rgba(hi_col.r, hi_col.g, hi_col.b, 0.16)
    };
    let border = if hit.is_focus {
        dp.accent
    } else {
        Color::from_rgba(hi_col.r, hi_col.g, hi_col.b, 0.55)
    };
    fill_bordered_quad(renderer, hi_rect, bg, border, 4.0);
}

#[derive(Debug, Clone, Copy)]
pub(super) struct CollapsedDotLayout {
    pub(super) primary_focus: Option<bool>,
    pub(super) secondary_color: Option<Color>,
    pub(super) reserve_px: f32,
}

impl CollapsedDotLayout {
    pub(super) fn has_any(self) -> bool {
        self.primary_focus.is_some() || self.secondary_color.is_some()
    }
}

pub(super) fn compute_collapsed_dot_layout(
    dp: &DrawPalette,
    collapsed: bool,
    collapsed_match_count: usize,
    collapsed_match_range: &Range<usize>,
    collapsed_secondary_hit: bool,
) -> CollapsedDotLayout {
    let has_primary = dp.show_highlights && collapsed && collapsed_match_count > 0;
    let primary_focus = has_primary.then(|| {
        dp.focused_match_idx
            .is_some_and(|f| collapsed_match_range.contains(&f))
    });
    let secondary_color = (dp.show_highlights && collapsed && collapsed_secondary_hit)
        .then_some(dp.secondary_highlight)
        .flatten();
    let count = usize::from(primary_focus.is_some()) + usize::from(secondary_color.is_some());
    let reserve_px = if count > 0 {
        (count as f32) * 10.0 + 4.0
    } else {
        0.0
    };
    CollapsedDotLayout {
        primary_focus,
        secondary_color,
        reserve_px,
    }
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
        collapsed_secondary_hit,
        ..
    } = item.visual
    else {
        return;
    };

    let row_y = bounds.y + item.y_top;
    let row_h = item.y_bot - item.y_top;
    let hit = item_highlight_state(item, dp);
    let dots = compute_collapsed_dot_layout(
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
            row_y + row_h * 0.5,
            collapsed,
            dp.muted_ink,
        );
    }

    let text_w = (bounds.width - text_x - RIGHT_PAD_X - dots.reserve_px).max(24.0);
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
                ..renderer.default_font()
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

    if dots.has_any() {
        draw_collapsed_heading_dots(
            renderer,
            Point::new(bounds.x + bounds.width - RIGHT_PAD_X, row_y + row_h * 0.5),
            dots.primary_focus,
            dots.secondary_color,
            dp,
        );
    }
}

fn draw_metadata_item<Renderer>(renderer: &mut Renderer, rect: Rectangle, dp: &DrawPalette)
where
    Renderer: iced::advanced::graphics::core::Renderer + TextRenderer<Font = Font>,
{
    let bg = dp.palette.chrome_bg;
    fill_bordered_quad(
        renderer,
        rect,
        Color::from_rgba(bg[0], bg[1], bg[2], bg[3]),
        dp.border,
        3.0,
    );
    for row_idx in 0..3 {
        let ry = rect.y + 5.0 + (row_idx as f32) * 5.5;
        let rw = if row_idx == 0 {
            (rect.width - 12.0).max(10.0)
        } else {
            ((rect.width - 16.0) * 0.46).max(8.0)
        };
        fill_simple_quad(
            renderer,
            Rectangle::new(Point::new(rect.x + 6.0, ry), Size::new(rw, 2.5)),
            dp.pill_normal,
            1.0,
        );
    }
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
        DocumentMapItemVisual::SceneHeading { .. } => {
            draw_scene_heading_item(renderer, item, bounds, hit, dp);
        }
        DocumentMapItemVisual::ScriptCharacter { .. }
        | DocumentMapItemVisual::ScriptShot { .. } => {
            let strong = Color::from_rgba(dp.muted_ink.r, dp.muted_ink.g, dp.muted_ink.b, 0.56);
            for pill in pills {
                draw_pill_with_base(renderer, pill, origin, strong, dp);
            }
        }
        DocumentMapItemVisual::ScriptAction { .. }
        | DocumentMapItemVisual::ScriptParenthetical { .. }
        | DocumentMapItemVisual::ScriptDialogue { .. }
        | DocumentMapItemVisual::ScriptTransition { .. }
        | DocumentMapItemVisual::Paragraph
        | DocumentMapItemVisual::BibliographyEntry => {
            for pill in pills {
                draw_pill(renderer, pill, origin, dp);
            }
        }
        DocumentMapItemVisual::Quote => {
            for pill in pills {
                draw_pill(renderer, pill, origin, dp);
            }
        }
        DocumentMapItemVisual::Callout { kind, x, width } => {
            let rect = Rectangle::new(
                Point::new(bounds.x + x, bounds.y + item.y_top),
                Size::new(width, (item.y_bot - item.y_top).max(14.0)),
            );
            draw_callout_frame(renderer, rect, kind, dp);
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
        DocumentMapItemVisual::Video { x, width, height } => {
            let rect = Rectangle::new(
                Point::new(bounds.x + x, bounds.y + item.y_top),
                Size::new(width, height),
            );
            draw_video_item(renderer, rect, hit, dp);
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
        DocumentMapItemVisual::DocumentMetadata { x, width, height }
        | DocumentMapItemVisual::Transclusion { x, width, height } => draw_metadata_item(
            renderer,
            Rectangle::new(Point::new(bounds.x + x, bounds.y + item.y_top), Size::new(width, height)),
            dp,
        ),
    }
    if !item.flags.is_empty() {
        let col = dp.palette.primary_flag_accent(item.flags);
        fill_simple_quad(
            renderer,
            Rectangle::new(
                Point::new(bounds.x + 4.0, bounds.y + item.y_top),
                Size::new(2.5, (item.y_bot - item.y_top).max(4.0)),
            ),
            Color::from_rgba(col[0], col[1], col[2], col[3]),
            1.25,
        );
    }
}

impl<Message> UnifiedDocumentMap<Message> {
    pub(super) fn dispatch_click_hit(&self, hit: DocumentMapHit, shell: &mut Shell<'_, Message>) {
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

    pub(super) fn viewport_spec(&self, bounds: Rectangle) -> DocumentMapViewport {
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

    pub(super) fn hit_test_viewport_handle(&self, frame: &DocumentMapFrame, pos: Point) -> Option<f32> {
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
                    hit_test_document_map_drag_source_at(&cache.frame.layout, Some(pos.x), pos.y)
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

    pub(super) fn handle_cursor_moved_event(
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
                        hit_test_document_map_item_index(&cache.frame.layout, Some(pos.x), pos.y),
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
            match item.visual {
                DocumentMapItemVisual::Heading {
                    ref title, text_x, ..
                } => {
                    let rect = Rectangle {
                        x: bounds.x + text_x,
                        y: bounds.y + item.y_top,
                        width: (bounds.width - text_x - RIGHT_PAD_X).max(20.0),
                        height: (item.y_bot - item.y_top).max(1.0),
                    };
                    operation.text(None, rect, title);
                }
                DocumentMapItemVisual::SceneHeading {
                    ref title,
                    ref timing_label,
                    ref synopsis,
                    text_x,
                    ..
                } => {
                    let rect = Rectangle {
                        x: bounds.x + text_x,
                        y: bounds.y + item.y_top,
                        width: (bounds.width - text_x - RIGHT_PAD_X).max(20.0),
                        height: (item.y_bot - item.y_top).max(1.0),
                    };
                    operation.text(None, rect, title);
                    if !timing_label.is_empty() {
                        operation.text(None, rect, timing_label);
                    }
                    if let Some(syn) = synopsis {
                        operation.text(None, rect, syn);
                    }
                }
                _ => {}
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
            Event::Touch(touch_ev) => {
                if matches!(touch_ev, iced::touch::Event::FingerPressed { .. })
                    && matches!(cursor, mouse::Cursor::Levitating(_))
                {
                    return;
                }
                self.handle_touch_event(
                    state,
                    *touch_ev,
                    super::widget_touch::TouchContext { bounds, visible },
                    shell,
                );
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
            if hit_test_document_map_item_index(&cache.frame.layout, Some(pos.x), pos.y).is_some() {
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
            pill_normal: to_color(p.muted_ink, 0.32),
            border: to_color(p.border, 1.0),
            paper: to_color(p.paper, 1.0),
            code_bg: to_color(p.code_bg, 1.0),
            chrome_bg: to_color(p.chrome_bg, 1.0),
            accent: to_color(p.accent, 1.0),
            highlight: to_color(self.view.colors.highlight, 0.96),
            secondary_highlight: self
                .view
                .secondary_highlight
                .map(|c| to_color(c, 0.92)),
            focus_bg: to_color(self.view.colors.focus_bg, 1.0),
            show_highlights: self.view.show_highlights,
            focused_match_idx: self.view.focused_match_idx,
        };

        let vis_top = -16.0_f32;
        let vis_bot = bounds.height + 16.0;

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
            for item in &cache.frame.layout.items {
                if item.y_bot < vis_top || item.y_top > vis_bot {
                    continue;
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

#[cfg(test)]
mod tests {
    use super::chevron_step_rects;

    #[test]
    fn chevron_steps_overlap_and_stay_gap_free_at_mobile_dpi_scales() {
        let cx = 20.0_f32;
        let cy = 30.0_f32;
        for collapsed in [true, false] {
            let rects = chevron_step_rects(cx, cy, collapsed);
            for pair in rects.windows(2) {
                let (a_start, a_end, b_start, b_end) = if collapsed {
                    (pair[0].x, pair[0].x + pair[0].width, pair[1].x, pair[1].x + pair[1].width)
                } else {
                    (pair[0].y, pair[0].y + pair[0].height, pair[1].y, pair[1].y + pair[1].height)
                };
                assert!(
                    a_end - b_start >= 0.5,
                    "chevron steps (collapsed={collapsed}) must overlap by >= 0.5 px (got a={a_start}..{a_end}, b={b_start}..{b_end})"
                );
                for scale in [1.0_f32, 2.0, 2.625, 3.0] {
                    let a_px_end = (a_end * scale).round();
                    let b_px_start = (b_start * scale).round();
                    assert!(
                        b_px_start <= a_px_end,
                        "chevron gap at scale={scale} collapsed={collapsed}: {a_px_end} < {b_px_start}"
                    );
                }
            }
            if collapsed {
                let min_x = rects.iter().map(|r| r.x).fold(f32::INFINITY, f32::min);
                let max_x = rects.iter().map(|r| r.x + r.width).fold(f32::NEG_INFINITY, f32::max);
                let min_y = rects.iter().map(|r| r.y).fold(f32::INFINITY, f32::min);
                let max_y = rects.iter().map(|r| r.y + r.height).fold(f32::NEG_INFINITY, f32::max);
                assert!(min_x >= cx - 2.0 && max_x <= cx + 2.5);
                assert!(min_y >= cy - 3.0 && max_y <= cy + 3.0);
            } else {
                let min_x = rects.iter().map(|r| r.x).fold(f32::INFINITY, f32::min);
                let max_x = rects.iter().map(|r| r.x + r.width).fold(f32::NEG_INFINITY, f32::max);
                let min_y = rects.iter().map(|r| r.y).fold(f32::INFINITY, f32::min);
                let max_y = rects.iter().map(|r| r.y + r.height).fold(f32::NEG_INFINITY, f32::max);
                assert!(min_x >= cx - 3.0 && max_x <= cx + 3.0);
                assert!(min_y >= cy - 2.0 && max_y <= cy + 2.5);
            }
        }
    }
}
