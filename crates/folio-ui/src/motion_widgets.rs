//! Lightweight custom Iced widgets and styles for borderless motion:
//! - [`SlidingInkRule`]: `1.5 px` accent ink bar gliding smoothly beneath active sidebar tabs.
//! - [`FittedTabStrip`]: horizontal tab strip that keeps `+` immediately beside the last tab when
//!   tabs fit, pins `+` at the right edge when tabs overflow into horizontal scroll, and hands all
//!   unused width to the trailing drag/drop spacer without ever clipping sibling titlebar controls.
//! - [`EllipsizedText`]: single-line shaped text widget that fits the longest `"<prefix>…"` inside
//!   its exact layout width budget using real glyph advance measurements.
//! - [`modal_dialog_animated`]: fast modal entrance with smooth scrim alpha and subtle settle.

use crate::kit;
use crate::theme::ThemePalette;
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Quad};
use iced::advanced::text::{self as adv_text, Paragraph as _};
use iced::advanced::widget::Operation;
use iced::advanced::widget::tree::{self, Tree};
use iced::advanced::{Clipboard, Shell, Widget};
use iced::widget::{container, mouse_area, space, stack};
use iced::{
    Background, Border, Color, Element, Event, Font, Length, Padding, Pixels, Point, Rectangle,
    Size, alignment, mouse, touch,
};

/// `1.5 px` accent ink rule gliding horizontally under a fixed-count row of equal-width tabs.
pub struct SlidingInkRule {
    slot_count: usize,
    active_slot: f32,
    color: Color,
    inset_x: f32,
}

impl SlidingInkRule {
    pub fn new(slot_count: usize, active_slot: f32, color: Color) -> Self {
        Self {
            slot_count: slot_count.max(1),
            active_slot,
            color,
            inset_x: 10.0,
        }
    }
}

impl<Message, Theme, Renderer> Widget<Message, Theme, Renderer> for SlidingInkRule
where
    Renderer: iced::advanced::Renderer,
{
    fn size(&self) -> Size<Length> {
        Size {
            width: Length::Fill,
            height: Length::Fixed(2.0),
        }
    }

    fn layout(
        &mut self,
        _tree: &mut Tree,
        _renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        layout::atomic(limits, Length::Fill, Length::Fixed(2.0))
    }

    fn draw(
        &self,
        _tree: &Tree,
        renderer: &mut Renderer,
        _theme: &Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        if bounds.width <= 2.0 {
            return;
        }
        let slot_w = bounds.width / self.slot_count as f32;
        let max_slot = (self.slot_count - 1) as f32;
        let slot_x = bounds.x + self.active_slot.clamp(0.0, max_slot) * slot_w;
        let pad = self.inset_x.min((slot_w - 16.0).max(0.0) * 0.5);
        let rule_bounds = Rectangle {
            x: slot_x + pad,
            y: bounds.y + 0.25,
            width: (slot_w - pad * 2.0).max(12.0),
            height: 1.5,
        };
        renderer.fill_quad(
            Quad {
                bounds: rule_bounds,
                border: Border {
                    radius: 1.0.into(),
                    ..Border::default()
                },
                ..Quad::default()
            },
            Background::Color(self.color),
        );
    }
}

impl<'a, Message: 'a, Theme: 'a, Renderer: iced::advanced::Renderer + 'a> From<SlidingInkRule>
    for Element<'a, Message, Theme, Renderer>
{
    fn from(rule: SlidingInkRule) -> Self {
        Self::new(rule)
    }
}

/// Delegates transparent single-child `Widget` methods (`tag`, `state`, `children`, `diff`,
/// `size`, `size_hint`, `layout`, `operate`, `draw`) to `self.$field`.
macro_rules! delegate_transparent_widget_methods {
    ($field:ident) => {
        fn tag(&self) -> iced::advanced::widget::tree::Tag {
            self.$field.as_widget().tag()
        }

        fn state(&self) -> iced::advanced::widget::tree::State {
            self.$field.as_widget().state()
        }

        fn children(&self) -> Vec<iced::advanced::widget::tree::Tree> {
            self.$field.as_widget().children()
        }

        fn diff(&self, tree: &mut iced::advanced::widget::tree::Tree) {
            self.$field.as_widget().diff(tree);
        }

        fn size(&self) -> iced::Size<iced::Length> {
            self.$field.as_widget().size()
        }

        fn size_hint(&self) -> iced::Size<iced::Length> {
            self.$field.as_widget().size_hint()
        }

        fn layout(
            &mut self,
            tree: &mut iced::advanced::widget::tree::Tree,
            renderer: &Renderer,
            limits: &iced::advanced::layout::Limits,
        ) -> iced::advanced::layout::Node {
            self.$field.as_widget_mut().layout(tree, renderer, limits)
        }

        fn operate(
            &mut self,
            tree: &mut iced::advanced::widget::tree::Tree,
            layout: iced::advanced::layout::Layout<'_>,
            renderer: &Renderer,
            operation: &mut dyn iced::advanced::widget::Operation,
        ) {
            self.$field
                .as_widget_mut()
                .operate(tree, layout, renderer, operation);
        }

        fn draw(
            &self,
            tree: &iced::advanced::widget::tree::Tree,
            renderer: &mut Renderer,
            theme: &Theme,
            style: &iced::advanced::renderer::Style,
            layout: iced::advanced::layout::Layout<'_>,
            cursor: iced::mouse::Cursor,
            viewport: &iced::Rectangle,
        ) {
            self.$field
                .as_widget()
                .draw(tree, renderer, theme, style, layout, cursor, viewport);
        }
    };
}
pub(crate) use delegate_transparent_widget_methods;

/// Wraps `content` as an opaque modal/sheet layer that blocks both mouse and touch presses
/// inside its layout bounds from leaking to underlying `Stack` layers (such as `DocumentWidget`).
pub fn touch_opaque<'a, Message: 'a, Theme: 'a, Renderer: iced::advanced::Renderer + 'a>(
    content: impl Into<Element<'a, Message, Theme, Renderer>>,
) -> Element<'a, Message, Theme, Renderer> {
    struct TouchOpaque<'a, Message, Theme, Renderer> {
        content: Element<'a, Message, Theme, Renderer>,
    }

    impl<Message, Theme, Renderer> Widget<Message, Theme, Renderer>
        for TouchOpaque<'_, Message, Theme, Renderer>
    where
        Renderer: iced::advanced::Renderer,
    {
        delegate_transparent_widget_methods!(content);

        fn update(
            &mut self,
            tree: &mut Tree,
            event: &Event,
            layout: Layout<'_>,
            cursor: mouse::Cursor,
            renderer: &Renderer,
            clipboard: &mut dyn Clipboard,
            shell: &mut Shell<'_, Message>,
            viewport: &Rectangle,
        ) {
            self.content.as_widget_mut().update(
                tree, event, layout, cursor, renderer, clipboard, shell, viewport,
            );
            if shell.is_event_captured() {
                return;
            }
            let over = match event {
                Event::Mouse(mouse::Event::ButtonPressed(_)) => cursor.is_over(layout.bounds()),
                Event::Touch(
                    touch::Event::FingerPressed { position, .. }
                    | touch::Event::FingerMoved { position, .. }
                    | touch::Event::FingerLifted { position, .. },
                ) => match cursor {
                    mouse::Cursor::Unavailable => layout.bounds().contains(*position),
                    other => other.is_over(layout.bounds()),
                },
                _ => false,
            };
            if over {
                shell.capture_event();
            }
        }

        fn mouse_interaction(
            &self,
            tree: &Tree,
            layout: Layout<'_>,
            cursor: mouse::Cursor,
            viewport: &Rectangle,
            renderer: &Renderer,
        ) -> mouse::Interaction {
            let interaction = self
                .content
                .as_widget()
                .mouse_interaction(tree, layout, cursor, viewport, renderer);
            if interaction == mouse::Interaction::None && cursor.is_over(layout.bounds()) {
                mouse::Interaction::Idle
            } else {
                interaction
            }
        }

        fn overlay<'b>(
            &'b mut self,
            tree: &'b mut Tree,
            layout: Layout<'b>,
            renderer: &Renderer,
            viewport: &Rectangle,
            translation: iced::Vector,
        ) -> Option<iced::advanced::overlay::Element<'b, Message, Theme, Renderer>> {
            self.content
                .as_widget_mut()
                .overlay(tree, layout, renderer, viewport, translation)
        }
    }

    Element::new(TouchOpaque {
        content: content.into(),
    })
}

/// Centers a modal `card` over an animated dimmed backdrop scrim (`progress` in `0.0..=1.0`)
/// with a gentle vertical settle on arrival.
pub fn modal_dialog_animated<'a, Message: Clone + 'a>(
    card: impl Into<Element<'a, Message>>,
    outer_radius: f32,
    scrim_alpha: f32,
    progress: f32,
    on_dismiss: Message,
) -> Element<'a, Message> {
    let t = progress.clamp(0.0, 1.0);
    let alpha = scrim_alpha * t;
    let drop_px = ((1.0 - t) * 14.0).round().max(0.0);

    let backdrop = mouse_area(
        container(space::horizontal())
            .width(Length::Fill)
            .height(Length::Fill)
            .style(move |_| kit::modal_scrim_surface(alpha, outer_radius)),
    )
    .on_press(on_dismiss);

    let centered = container(touch_opaque(card))
        .width(Length::Fill)
        .height(Length::Fill)
        .padding(Padding {
            top: drop_px,
            right: 0.0,
            bottom: 0.0,
            left: 0.0,
        })
        .center_x(Length::Fill)
        .center_y(Length::Fill);

    stack![backdrop, centered].into()
}

/// Borderless horizontal sidebar tab button style (calm hover tint, zero rectangular active box;
/// the gliding [`SlidingInkRule`] carries the active indicator underneath).
pub fn sidebar_ink_tab_style(
    active: bool,
    status: iced::widget::button::Status,
    p: ThemePalette,
) -> iced::widget::button::Style {
    let hovered = matches!(
        status,
        iced::widget::button::Status::Hovered | iced::widget::button::Status::Pressed
    );
    let bg = if hovered {
        Some(Background::Color(kit::rgba_alpha(
            p.ink,
            if kit::is_dark_palette(p) { 0.06 } else { 0.04 },
        )))
    } else {
        None
    };
    iced::widget::button::Style {
        background: bg,
        text_color: kit::rgba(if active { p.ink } else { p.muted_ink }),
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 6.0.into(),
        },
        ..iced::widget::button::Style::default()
    }
}

/// Three-slot horizontal tab strip (`[tabs_scroller, new_tab_btn, tail_spacer]`) that claims
/// `Length::Fill` inside its parent row without ever overflowing sibling right-hand controls.
///
/// Layout order:
/// 1. Measure `new_tab_btn` first so its width is always reserved.
/// 2. Clamp `tabs_scroller` to `available_width - new_tab_width - spacing`, so tabs stay at their
///    natural width when they fit and scroll horizontally when they overflow.
/// 3. Place `new_tab_btn` immediately after `tabs_scroller`, then give all remaining width to
///    `tail_spacer` (used for window dragging and trailing tab-drop zones).
pub struct FittedTabStrip<'a, Message, Theme = iced::Theme, Renderer = iced::Renderer> {
    slots: [Element<'a, Message, Theme, Renderer>; 3],
    spacing: f32,
}

impl<'a, Message, Theme, Renderer> FittedTabStrip<'a, Message, Theme, Renderer> {
    pub fn new(
        tabs_scroller: impl Into<Element<'a, Message, Theme, Renderer>>,
        new_tab_btn: impl Into<Element<'a, Message, Theme, Renderer>>,
        tail_spacer: impl Into<Element<'a, Message, Theme, Renderer>>,
        spacing: f32,
    ) -> Self {
        Self {
            slots: [tabs_scroller.into(), new_tab_btn.into(), tail_spacer.into()],
            spacing: spacing.max(0.0),
        }
    }
}

impl<Message, Theme, Renderer> Widget<Message, Theme, Renderer>
    for FittedTabStrip<'_, Message, Theme, Renderer>
where
    Renderer: iced::advanced::Renderer,
{
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn children(&self) -> Vec<Tree> {
        self.slots.iter().map(Tree::new).collect()
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(&self.slots);
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let max = limits.max();
        let avail_w = if max.width.is_finite() { max.width } else { 0.0 };
        let avail_h = if max.height.is_finite() {
            max.height
        } else {
            32.0
        };

        let plus_limits = layout::Limits::new(Size::ZERO, Size::new(avail_w, avail_h));
        let plus_raw = self.slots[1].as_widget_mut().layout(
            &mut tree.children[1],
            renderer,
            &plus_limits,
        );
        let plus_sz = plus_raw.size();

        let max_tabs_w = (avail_w - plus_sz.width - self.spacing).max(0.0);
        let tabs_limits = layout::Limits::new(Size::ZERO, Size::new(max_tabs_w, avail_h));
        let tabs_raw = self.slots[0].as_widget_mut().layout(
            &mut tree.children[0],
            renderer,
            &tabs_limits,
        );
        let tabs_sz = tabs_raw.size();

        let tabs_y = ((avail_h - tabs_sz.height) * 0.5).max(0.0);
        let plus_x = tabs_sz.width + self.spacing;
        let plus_y = ((avail_h - plus_sz.height) * 0.5).max(0.0);
        let tail_x = plus_x + plus_sz.width + self.spacing;
        let tail_w = (avail_w - tail_x).max(0.0);

        let tail_limits =
            layout::Limits::new(Size::new(tail_w, avail_h), Size::new(tail_w, avail_h));
        let tail_raw = self.slots[2].as_widget_mut().layout(
            &mut tree.children[2],
            renderer,
            &tail_limits,
        );

        layout::Node::with_children(
            Size::new(avail_w, avail_h),
            vec![
                tabs_raw.move_to(Point::new(0.0, tabs_y)),
                plus_raw.move_to(Point::new(plus_x, plus_y)),
                tail_raw.move_to(Point::new(tail_x, 0.0)),
            ],
        )
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        for ((slot, child_tree), child_layout) in self
            .slots
            .iter_mut()
            .zip(&mut tree.children)
            .zip(layout.children())
        {
            if child_layout.bounds().width > 0.5 {
                slot.as_widget_mut()
                    .operate(child_tree, child_layout, renderer, operation);
            }
        }
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let Some(clip) = layout.bounds().intersection(viewport) else {
            return;
        };
        for ((slot, child_tree), child_layout) in self
            .slots
            .iter_mut()
            .zip(&mut tree.children)
            .zip(layout.children())
        {
            if child_layout.bounds().width > 0.5 {
                slot.as_widget_mut().update(
                    child_tree,
                    event,
                    child_layout,
                    cursor,
                    renderer,
                    clipboard,
                    shell,
                    &clip,
                );
            }
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        let Some(clip) = layout.bounds().intersection(viewport) else {
            return mouse::Interaction::default();
        };
        self.slots
            .iter()
            .zip(&tree.children)
            .zip(layout.children())
            .map(|((slot, child_tree), child_layout)| {
                if child_layout.bounds().width > 0.5 {
                    slot.as_widget().mouse_interaction(
                        child_tree,
                        child_layout,
                        cursor,
                        &clip,
                        renderer,
                    )
                } else {
                    mouse::Interaction::default()
                }
            })
            .max()
            .unwrap_or_default()
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let Some(clip) = layout.bounds().intersection(viewport) else {
            return;
        };
        for ((slot, child_tree), child_layout) in self
            .slots
            .iter()
            .zip(&tree.children)
            .zip(layout.children())
        {
            if child_layout.bounds().width > 0.5 {
                slot.as_widget().draw(
                    child_tree,
                    renderer,
                    theme,
                    style,
                    child_layout,
                    cursor,
                    &clip,
                );
            }
        }
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: iced::Vector,
    ) -> Option<iced::advanced::overlay::Element<'b, Message, Theme, Renderer>> {
        iced::advanced::overlay::from_children(
            &mut self.slots,
            tree,
            layout,
            renderer,
            viewport,
            translation,
        )
    }
}

impl<'a, Message: 'a, Theme: 'a, Renderer: iced::advanced::Renderer + 'a>
    From<FittedTabStrip<'a, Message, Theme, Renderer>> for Element<'a, Message, Theme, Renderer>
{
    fn from(strip: FittedTabStrip<'a, Message, Theme, Renderer>) -> Self {
        Self::new(strip)
    }
}

/// Single-line text widget that measures real shaped glyph widths against its layout `Limits`
/// and binary-searches the longest `"<prefix>…"` that fits without mid-glyph clipping.
pub struct EllipsizedText {
    content: String,
    size: Pixels,
    font: Option<Font>,
    color: Color,
    reserved_trailing_px: f32,
}

impl EllipsizedText {
    #[must_use]
    pub fn new(content: impl Into<String>, size: impl Into<Pixels>, color: Color) -> Self {
        Self {
            content: content.into(),
            size: size.into(),
            font: None,
            color,
            reserved_trailing_px: 0.0,
        }
    }

    #[must_use]
    pub fn font(mut self, font: Font) -> Self {
        self.font = Some(font);
        self
    }

    #[must_use]
    pub fn reserved_trailing_px(mut self, px: f32) -> Self {
        self.reserved_trailing_px = px.max(0.0);
        self
    }
}

struct EllipsizedTextState<P> {
    paragraph: P,
    displayed: String,
    cache_key: Option<(String, u32, u32, Option<Font>)>,
}

impl<P: Default> Default for EllipsizedTextState<P> {
    fn default() -> Self {
        Self {
            paragraph: P::default(),
            displayed: String::new(),
            cache_key: None,
        }
    }
}

fn shape_single_line<P: adv_text::Paragraph>(
    content: &str,
    size: Pixels,
    font: P::Font,
    max_h: f32,
) -> P {
    P::with_text(adv_text::Text {
        content,
        bounds: Size::new(f32::INFINITY, max_h),
        size,
        line_height: iced::widget::text::LineHeight::default(),
        font,
        align_x: adv_text::Alignment::Default,
        align_y: alignment::Vertical::Center,
        shaping: iced::widget::text::Shaping::Advanced,
        wrapping: iced::widget::text::Wrapping::None,
    })
}

fn fit_ellipsized_paragraph<P: adv_text::Paragraph>(
    content: &str,
    size: Pixels,
    font: P::Font,
    avail_w: f32,
    max_h: f32,
) -> (P, String) {
    let full_para = shape_single_line::<P>(content, size, font, max_h);
    if !avail_w.is_finite() || full_para.min_bounds().width <= avail_w {
        return (full_para, content.to_owned());
    }
    let char_ends: Vec<usize> = content
        .char_indices()
        .map(|(i, ch)| i + ch.len_utf8())
        .collect();
    let mut best_str = String::from("…");
    let mut best_para = shape_single_line::<P>(&best_str, size, font, max_h);
    if char_ends.is_empty() || best_para.min_bounds().width > avail_w {
        return (best_para, best_str);
    }
    let mut lo = 1usize;
    let mut hi = char_ends.len().saturating_sub(1);
    while lo <= hi {
        let mid = lo + (hi - lo) / 2;
        let candidate = format!("{}…", &content[..char_ends[mid - 1]]);
        let para = shape_single_line::<P>(&candidate, size, font, max_h);
        if para.min_bounds().width <= avail_w {
            best_str = candidate;
            best_para = para;
            lo = mid + 1;
        } else if mid == 1 {
            break;
        } else {
            hi = mid - 1;
        }
    }
    (best_para, best_str)
}

impl<Message, Theme, Renderer> Widget<Message, Theme, Renderer> for EllipsizedText
where
    Renderer: adv_text::Renderer<Font = Font>,
{
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<EllipsizedTextState<Renderer::Paragraph>>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(EllipsizedTextState::<Renderer::Paragraph>::default())
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Shrink, Length::Shrink)
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let state = tree
            .state
            .downcast_mut::<EllipsizedTextState<Renderer::Paragraph>>();
        let max = limits.max();
        let avail_w = if max.width.is_finite() {
            (max.width - self.reserved_trailing_px).max(0.0)
        } else {
            f32::INFINITY
        };
        let max_h = if max.height.is_finite() {
            max.height.max(1.0)
        } else {
            32.0
        };
        let font = self.font.unwrap_or_else(|| renderer.default_font());
        let key = (
            self.content.clone(),
            avail_w.to_bits(),
            self.size.0.to_bits(),
            Some(font),
        );

        if state.cache_key.as_ref() != Some(&key) {
            let (para, displayed) = fit_ellipsized_paragraph::<Renderer::Paragraph>(
                &self.content,
                self.size,
                font,
                avail_w,
                max_h,
            );
            state.paragraph = para;
            state.displayed = displayed;
            state.cache_key = Some(key);
        }

        let min_b = state.paragraph.min_bounds();
        let node_w = if avail_w.is_finite() {
            min_b.width.min(avail_w)
        } else {
            min_b.width
        };
        layout::Node::new(Size::new(node_w, min_b.height))
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        _renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        let state = tree
            .state
            .downcast_ref::<EllipsizedTextState<Renderer::Paragraph>>();
        operation.text(None, layout.bounds(), &state.displayed);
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
        let state = tree
            .state
            .downcast_ref::<EllipsizedTextState<Renderer::Paragraph>>();
        let bounds = layout.bounds();
        let anchor = bounds.anchor(
            state.paragraph.min_bounds(),
            state.paragraph.align_x(),
            state.paragraph.align_y(),
        );
        renderer.fill_paragraph(&state.paragraph, anchor, self.color, *viewport);
    }
}

impl<'a, Message: 'a, Theme: 'a, Renderer> From<EllipsizedText>
    for Element<'a, Message, Theme, Renderer>
where
    Renderer: adv_text::Renderer<Font = Font> + 'a,
{
    fn from(w: EllipsizedText) -> Self {
        Self::new(w)
    }
}
