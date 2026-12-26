//! Touch-kinetic scrollable wrapper (`KineticScrollable`) sharing Folio's unified
//! `TouchVelocityTracker`, fast-flick gain, consecutive-flick momentum stacking, and exponential
//! `KineticScroll` coasting with `DocumentWidget`.
//!
//! Adds touch-slop vertical drag takeover (`> TOUCH_SLOP_PX`) so dragging a finger starting on a
//! full-width interactive button, dropdown, checkbox, or category row smoothly cancels the child
//! press and scrolls the panel without misfiring clicks.

use crate::doc_widget::touch::TOUCH_SLOP_PX;
use crate::motion::{
    KineticScroll, TOUCH_FLING_CHAIN_WINDOW_MS, TOUCH_FLING_MIN_VELOCITY_PX_PER_SEC,
    TouchVelocityTracker, apply_flick_gain, combine_kinetic_velocity,
};
use crate::platform::{Duration, Instant};
use iced::advanced::layout::{self, Layout};
use iced::advanced::overlay;
use iced::advanced::renderer;
use iced::advanced::widget::operation::{self, Operation, Scrollable};
use iced::advanced::widget::tree::{self, Tree};
use iced::advanced::{Clipboard, Shell, Widget};
use iced::{
    Background, Border, Color, Element, Event, Length, Point, Rectangle, Size, Vector, mouse,
    touch, window,
};

/// Width and thumb thickness (logical px) of the mobile-friendly `KineticScrollable` scrollbar.
pub const KINETIC_SCROLLBAR_WIDTH_PX: f32 = 3.0;

/// Scrollbar style for `KineticScrollable` (transparent rail with a subtle pill thumb).
pub fn kinetic_scrollbar_style(
    theme: &iced::Theme,
    status: iced::widget::scrollable::Status,
) -> iced::widget::scrollable::Style {
    use iced::widget::scrollable::{Rail, Scroller, Status};

    let active = matches!(
        status,
        Status::Hovered {
            is_vertical_scrollbar_hovered: true,
            ..
        } | Status::Dragged {
            is_vertical_scrollbar_dragged: true,
            ..
        }
    );
    let thumb_alpha = if active { 0.48 } else { 0.26 };
    let rail = Rail {
        background: None,
        border: Border::default(),
        scroller: Scroller {
            background: Background::Color(Color {
                a: thumb_alpha,
                ..theme.palette().text
            }),
            border: Border {
                radius: (KINETIC_SCROLLBAR_WIDTH_PX * 0.5).into(),
                ..Border::default()
            },
        },
    };
    let mut style = iced::widget::scrollable::default(theme, status);
    style.vertical_rail = rail;
    style.horizontal_rail = rail;
    style.gap = None;
    style
}

macro_rules! delegate_inner_scrollable_passthrough {
    () => {
        fn children(&self) -> Vec<Tree> {
            vec![Tree {
                tag: Widget::tag(&self.inner),
                state: Widget::state(&self.inner),
                children: Widget::children(&self.inner),
            }]
        }

        fn diff(&self, tree: &mut Tree) {
            if tree.children.len() == 1 {
                Widget::diff(&self.inner, &mut tree.children[0]);
            } else {
                tree.children = self.children();
            }
        }

        fn size(&self) -> Size<Length> {
            Widget::size(&self.inner)
        }

        fn size_hint(&self) -> Size<Length> {
            Widget::size_hint(&self.inner)
        }

        fn operate(
            &mut self,
            tree: &mut Tree,
            layout: Layout<'_>,
            renderer: &iced::Renderer,
            operation: &mut dyn Operation,
        ) {
            Widget::operate(&mut self.inner, &mut tree.children[0], layout, renderer, operation);
        }

        fn mouse_interaction(
            &self,
            tree: &Tree,
            layout: Layout<'_>,
            cursor: mouse::Cursor,
            viewport: &Rectangle,
            renderer: &iced::Renderer,
        ) -> mouse::Interaction {
            Widget::mouse_interaction(&self.inner, &tree.children[0], layout, cursor, viewport, renderer)
        }

        fn draw(
            &self,
            tree: &Tree,
            renderer: &mut iced::Renderer,
            theme: &iced::Theme,
            style: &renderer::Style,
            layout: Layout<'_>,
            cursor: mouse::Cursor,
            viewport: &Rectangle,
        ) {
            Widget::draw(
                &self.inner,
                &tree.children[0],
                renderer,
                theme,
                style,
                layout,
                cursor,
                viewport,
            );
        }

        fn overlay<'b>(
            &'b mut self,
            tree: &'b mut Tree,
            layout: Layout<'b>,
            renderer: &iced::Renderer,
            viewport: &Rectangle,
            translation: Vector,
        ) -> Option<overlay::Element<'b, Message, iced::Theme, iced::Renderer>> {
            Widget::overlay(
                &mut self.inner,
                &mut tree.children[0],
                layout,
                renderer,
                viewport,
                translation,
            )
        }
    };
}

/// Minimum coasting speed (px/s) where a touch-down absorbs the tap to arrest the scroll
/// instead of clicking an item flying underneath the finger.
const FAST_COAST_STOP_CAPTURE_SPEED_PX_PER_SEC: f32 = 160.0;
const MAX_COAST_FRAME_DT_MS: f32 = 64.0;

/// Wraps `content` in a vertical scrollable with mobile touch inertia, consecutive-flick
/// velocity acceleration, and touch-slop drag takeover over interactive child controls.
pub fn kinetic_scrollable<'a, Message: 'a>(
    content: impl Into<Element<'a, Message>>,
) -> KineticScrollable<'a, Message> {
    use iced::widget::scrollable::{Direction, Scrollbar};

    let scrollbar = Scrollbar::new()
        .width(KINETIC_SCROLLBAR_WIDTH_PX)
        .scroller_width(KINETIC_SCROLLBAR_WIDTH_PX)
        .margin(1.0);
    KineticScrollable {
        inner: iced::widget::scrollable(content)
            .direction(Direction::Vertical(scrollbar))
            .style(kinetic_scrollbar_style),
        clock: None,
    }
}

/// Custom Iced wrapper around `iced::widget::Scrollable` providing mobile kinetic momentum
/// coasting and touch-slop vertical scrolling over interactive child rows.
pub struct KineticScrollable<'a, Message> {
    inner: iced::widget::Scrollable<'a, Message>,
    clock: Option<Box<dyn Fn() -> Instant + 'a>>,
}

impl<'a, Message: 'a> KineticScrollable<'a, Message> {
    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.inner = self.inner.width(width);
        self
    }

    pub fn height(mut self, height: impl Into<Length>) -> Self {
        self.inner = self.inner.height(height);
        self
    }

    pub fn on_scroll(
        mut self,
        f: impl Fn(iced::widget::scrollable::Viewport) -> Message + 'a,
    ) -> Self {
        self.inner = self.inner.on_scroll(f);
        self
    }

    /// Injects a deterministic clock for headless tests without real sleeps.
    pub fn with_clock(mut self, clock: impl Fn() -> Instant + 'a) -> Self {
        self.clock = Some(Box::new(clock));
        self
    }

    fn now(&self) -> Instant {
        match self.clock.as_ref() {
            Some(f) => f(),
            None => Instant::now(),
        }
    }
}

struct KineticScrollableState {
    finger: Option<touch::Finger>,
    start_pos: Point,
    last_pos: Point,
    dragging: bool,
    tracker: TouchVelocityTracker,
    velocity_y: f32,
    last_frame: Option<Instant>,
    interrupted_velocity: Option<(f32, Instant)>,
}

impl Default for KineticScrollableState {
    fn default() -> Self {
        Self {
            finger: None,
            start_pos: Point::ORIGIN,
            last_pos: Point::ORIGIN,
            dragging: false,
            tracker: TouchVelocityTracker::new(),
            velocity_y: 0.0,
            last_frame: None,
            interrupted_velocity: None,
        }
    }
}

struct ReadInnerScrollMetrics {
    offset_y: Option<f32>,
    max_scroll_y: f32,
}

impl Operation for ReadInnerScrollMetrics {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        if self.offset_y.is_none() {
            operate(self);
        }
    }

    fn scrollable(
        &mut self,
        _id: Option<&iced::widget::Id>,
        bounds: Rectangle,
        content_bounds: Rectangle,
        translation: Vector,
        _state: &mut dyn Scrollable,
    ) {
        if self.offset_y.is_none() {
            self.offset_y = Some(translation.y);
            self.max_scroll_y = (content_bounds.height - bounds.height).max(0.0);
        }
    }
}

struct ApplyInnerScrollDelta {
    delta_y: f32,
    applied: bool,
    moved: bool,
}

impl Operation for ApplyInnerScrollDelta {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        if !self.applied {
            operate(self);
        }
    }

    fn scrollable(
        &mut self,
        _id: Option<&iced::widget::Id>,
        bounds: Rectangle,
        content_bounds: Rectangle,
        translation: Vector,
        state: &mut dyn Scrollable,
    ) {
        if !self.applied {
            self.applied = true;
            let max_y = (content_bounds.height - bounds.height).max(0.0);
            let next_y = (translation.y + self.delta_y).clamp(0.0, max_y);
            if (next_y - translation.y).abs() > 0.01 {
                state.scroll_to(operation::scrollable::AbsoluteOffset {
                    x: None,
                    y: Some(next_y),
                });
                self.moved = true;
            }
        }
    }
}

struct SetInnerScrollY {
    target_y: f32,
    applied: bool,
}

impl Operation for SetInnerScrollY {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        if !self.applied {
            operate(self);
        }
    }

    fn scrollable(
        &mut self,
        _id: Option<&iced::widget::Id>,
        bounds: Rectangle,
        content_bounds: Rectangle,
        _translation: Vector,
        state: &mut dyn Scrollable,
    ) {
        if !self.applied {
            self.applied = true;
            let max_y = (content_bounds.height - bounds.height).max(0.0);
            state.scroll_to(operation::scrollable::AbsoluteOffset {
                x: None,
                y: Some(self.target_y.clamp(0.0, max_y)),
            });
        }
    }
}

struct InnerUpdateCtx<'a, 'b, Message> {
    child_tree: &'a mut Tree,
    layout: Layout<'a>,
    cursor: mouse::Cursor,
    renderer: &'a iced::Renderer,
    clipboard: &'a mut dyn Clipboard,
    shell: &'a mut Shell<'b, Message>,
    viewport: &'a Rectangle,
}

impl<'a, Message: 'a> KineticScrollable<'a, Message> {
    fn forward_to_inner(&mut self, event: &Event, ctx: &mut InnerUpdateCtx<'_, '_, Message>) {
        Widget::update(
            &mut self.inner,
            ctx.child_tree,
            event,
            ctx.layout,
            ctx.cursor,
            ctx.renderer,
            ctx.clipboard,
            ctx.shell,
            ctx.viewport,
        );
    }

    fn apply_scroll_delta(
        &mut self,
        child_tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        delta_y: f32,
    ) -> bool {
        let mut op = ApplyInnerScrollDelta {
            delta_y,
            applied: false,
            moved: false,
        };
        Widget::operate(&mut self.inner, child_tree, layout, renderer, &mut op);
        op.moved
    }

    fn advance_coast(
        &mut self,
        state: &mut KineticScrollableState,
        ctx: &mut InnerUpdateCtx<'_, '_, Message>,
        frame_now: Instant,
    ) {
        let mut metrics = ReadInnerScrollMetrics {
            offset_y: None,
            max_scroll_y: 0.0,
        };
        Widget::operate(
            &mut self.inner,
            ctx.child_tree,
            ctx.layout,
            ctx.renderer,
            &mut metrics,
        );
        let (Some(offset_y), max_y) = (metrics.offset_y, metrics.max_scroll_y) else {
            state.velocity_y = 0.0;
            state.last_frame = None;
            return;
        };
        if max_y <= 0.5 {
            state.velocity_y = 0.0;
            state.last_frame = None;
            return;
        }
        let dt_ms = state.last_frame.map_or(16.0, |prev| {
            (frame_now.saturating_duration_since(prev).as_secs_f32() * 1000.0)
                .clamp(0.5, MAX_COAST_FRAME_DT_MS)
        });
        let mut ks = KineticScroll {
            tab_id: 0,
            scroll_y: f64::from(offset_y),
            max_scroll_y: f64::from(max_y),
            velocity_px_per_sec: state.velocity_y,
        };
        let (next_y, still_active) = ks.advance_ms(dt_ms);
        let mut set_op = SetInnerScrollY {
            target_y: next_y as f32,
            applied: false,
        };
        Widget::operate(
            &mut self.inner,
            ctx.child_tree,
            ctx.layout,
            ctx.renderer,
            &mut set_op,
        );

        if still_active {
            state.velocity_y = ks.velocity_px_per_sec;
            state.last_frame = Some(frame_now);
            ctx.shell.request_redraw();
        } else {
            state.velocity_y = 0.0;
            state.last_frame = None;
            ctx.shell.request_redraw();
        }
    }

    fn on_touch_press(
        &mut self,
        state: &mut KineticScrollableState,
        press: (touch::Finger, Point, Instant),
        raw_event: &Event,
        ctx: &mut InnerUpdateCtx<'_, '_, Message>,
    ) {
        let (id, position, now) = press;
        if state.finger.is_some() {
            return;
        }
        let over_bounds = match ctx.cursor {
            mouse::Cursor::Unavailable => ctx.layout.bounds().contains(position),
            other => other.is_over(ctx.layout.bounds()),
        };
        if !over_bounds {
            self.forward_to_inner(raw_event, ctx);
            return;
        }
        let was_fast_coasting = state.velocity_y.abs() >= FAST_COAST_STOP_CAPTURE_SPEED_PX_PER_SEC;
        state.interrupted_velocity = (state.velocity_y.abs() > 1.0).then_some((state.velocity_y, now));
        state.velocity_y = 0.0;
        state.last_frame = None;
        state.finger = Some(id);
        state.start_pos = position;
        state.last_pos = position;
        state.dragging = was_fast_coasting;
        state.tracker.reset(now, position.y);
        if was_fast_coasting {
            ctx.shell.capture_event();
            ctx.shell.request_redraw();
        } else {
            self.forward_to_inner(raw_event, ctx);
        }
    }

    fn on_touch_move(
        &mut self,
        state: &mut KineticScrollableState,
        mv: (touch::Finger, Point, Instant),
        raw_event: &Event,
        ctx: &mut InnerUpdateCtx<'_, '_, Message>,
    ) {
        let (id, position, now) = mv;
        state.tracker.push(now, position.y);
        if !state.dragging {
            let dy_total = (position.y - state.start_pos.y).abs();
            let dx_total = (position.x - state.start_pos.x).abs();
            if dy_total > TOUCH_SLOP_PX && dy_total >= dx_total {
                state.dragging = true;
                // Cancel any child button/dropdown press and inner Scrollable TouchScrolling
                // so KineticScrollable owns scroll displacement cleanly with no double step.
                let lost = Event::Touch(touch::Event::FingerLost { id, position });
                let mut discarded = Vec::new();
                let mut scratch = Shell::new(&mut discarded);
                Widget::update(
                    &mut self.inner,
                    ctx.child_tree,
                    &lost,
                    ctx.layout,
                    mouse::Cursor::Unavailable,
                    ctx.renderer,
                    ctx.clipboard,
                    &mut scratch,
                    ctx.viewport,
                );
            } else {
                self.forward_to_inner(raw_event, ctx);
                return;
            }
        }
        let dy = state.last_pos.y - position.y;
        state.last_pos = position;
        if dy.abs() > 0.01 {
            let _ = self.apply_scroll_delta(ctx.child_tree, ctx.layout, ctx.renderer, dy);
        }
        ctx.shell.capture_event();
        ctx.shell.request_redraw();
    }

    fn on_touch_lift(
        &mut self,
        state: &mut KineticScrollableState,
        now: Instant,
        raw_event: &Event,
        ctx: &mut InnerUpdateCtx<'_, '_, Message>,
    ) {
        state.finger = None;
        let was_dragging = state.dragging;
        state.dragging = false;
        if was_dragging {
            let raw_vel = state.tracker.release_velocity(now);
            let interrupted = state
                .interrupted_velocity
                .take()
                .filter(|(_, ts)| {
                    now.saturating_duration_since(*ts)
                        <= Duration::from_millis(TOUCH_FLING_CHAIN_WINDOW_MS)
                })
                .map(|(v, _)| v);
            if raw_vel.abs() >= TOUCH_FLING_MIN_VELOCITY_PX_PER_SEC {
                let gained = apply_flick_gain(raw_vel);
                state.velocity_y = combine_kinetic_velocity(interrupted, gained);
                state.last_frame = Some(now);
                ctx.shell.request_redraw();
            }
            ctx.shell.capture_event();
        } else {
            state.interrupted_velocity = None;
            self.forward_to_inner(raw_event, ctx);
        }
    }

    fn handle_touch_event(
        &mut self,
        state: &mut KineticScrollableState,
        touch_ev: touch::Event,
        raw_event: &Event,
        ctx: &mut InnerUpdateCtx<'_, '_, Message>,
    ) {
        let now = self.now();
        match touch_ev {
            touch::Event::FingerPressed { id, position } => {
                self.on_touch_press(state, (id, position, now), raw_event, ctx);
            }
            touch::Event::FingerMoved { id, position } if state.finger == Some(id) => {
                self.on_touch_move(state, (id, position, now), raw_event, ctx);
            }
            touch::Event::FingerLifted { id, .. } if state.finger == Some(id) => {
                self.on_touch_lift(state, now, raw_event, ctx);
            }
            touch::Event::FingerLost { id, .. } if state.finger == Some(id) => {
                state.finger = None;
                state.dragging = false;
                state.interrupted_velocity = None;
                self.forward_to_inner(raw_event, ctx);
            }
            _ => self.forward_to_inner(raw_event, ctx),
        }
    }
}

impl<'a, Message: 'a> Widget<Message, iced::Theme, iced::Renderer>
    for KineticScrollable<'a, Message>
{
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<KineticScrollableState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(KineticScrollableState::default())
    }

    delegate_inner_scrollable_passthrough!();

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        Widget::layout(&mut self.inner, &mut tree.children[0], renderer, limits)
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<KineticScrollableState>();
        let mut ctx = InnerUpdateCtx {
            child_tree: &mut tree.children[0],
            layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        };
        match event {
            Event::Touch(touch_ev) => {
                self.handle_touch_event(state, *touch_ev, event, &mut ctx);
            }
            Event::Window(window::Event::RedrawRequested(frame_now)) => {
                if state.velocity_y.abs() > 0.0 && state.finger.is_none() {
                    let now = if self.clock.is_some() {
                        self.now()
                    } else {
                        *frame_now
                    };
                    self.advance_coast(state, &mut ctx, now);
                }
                self.forward_to_inner(event, &mut ctx);
            }
            Event::Mouse(mouse::Event::WheelScrolled { .. }) => {
                if cursor.is_over(layout.bounds()) {
                    state.velocity_y = 0.0;
                    state.last_frame = None;
                    state.interrupted_velocity = None;
                }
                self.forward_to_inner(event, &mut ctx);
            }
            _ => self.forward_to_inner(event, &mut ctx),
        }
    }
}

impl<'a, Message: 'a> From<KineticScrollable<'a, Message>> for Element<'a, Message> {
    fn from(ks: KineticScrollable<'a, Message>) -> Self {
        Self::new(ks)
    }
}

/// Wraps a horizontal tab row in a hidden-scrollbar `Scrollable` that automatically scrolls
/// `active_idx` into view when selection or geometry changes and supports horizontal touch swipes.
pub fn horizontal_tab_scrollable<'a, Message: 'a>(
    content: impl Into<Element<'a, Message>>,
    id: iced::widget::Id,
    active_idx: usize,
    item_count: usize,
) -> HorizontalTabScroller<'a, Message> {
    use iced::widget::scrollable::{Direction, Scrollbar};

    HorizontalTabScroller {
        inner: iced::widget::scrollable(content)
            .id(id)
            .direction(Direction::Horizontal(Scrollbar::hidden()))
            .width(Length::Shrink),
        active_idx,
        item_count,
    }
}

/// Horizontal tab-strip wrapper keeping the active tab pill revealed and touch-scrollable.
pub struct HorizontalTabScroller<'a, Message> {
    inner: iced::widget::Scrollable<'a, Message>,
    active_idx: usize,
    item_count: usize,
}

#[derive(Default)]
struct HorizontalTabScrollerState {
    last_reveal_key: Option<(usize, usize, u32, i32, u32)>,
    finger: Option<touch::Finger>,
    start_pos: Point,
    last_x: f32,
    dragging: bool,
}

enum HorizontalScrollOpKind {
    Reveal { child_x: f32, child_w: f32 },
    Delta(f32),
}

struct HorizontalScrollOp {
    kind: HorizontalScrollOpKind,
    applied: bool,
}

impl Operation for HorizontalScrollOp {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        if !self.applied {
            operate(self);
        }
    }

    fn scrollable(
        &mut self,
        _id: Option<&iced::widget::Id>,
        bounds: Rectangle,
        content_bounds: Rectangle,
        translation: Vector,
        state: &mut dyn Scrollable,
    ) {
        if self.applied {
            return;
        }
        self.applied = true;
        let max_x = (content_bounds.width - bounds.width).max(0.0);
        let cur_x = translation.x.clamp(0.0, max_x);
        let target_x = match self.kind {
            HorizontalScrollOpKind::Reveal { child_x, child_w } => {
                if child_x < cur_x {
                    child_x
                } else if child_x + child_w > cur_x + bounds.width {
                    child_x + child_w - bounds.width
                } else {
                    cur_x
                }
            }
            HorizontalScrollOpKind::Delta(dx) => cur_x + dx,
        }
        .clamp(0.0, max_x);
        state.scroll_to(operation::scrollable::AbsoluteOffset {
            x: Some(target_x),
            y: None,
        });
    }
}

impl<'a, Message: 'a> Widget<Message, iced::Theme, iced::Renderer>
    for HorizontalTabScroller<'a, Message>
{
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<HorizontalTabScrollerState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(HorizontalTabScrollerState::default())
    }

    delegate_inner_scrollable_passthrough!();

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let node = Widget::layout(&mut self.inner, &mut tree.children[0], renderer, limits);
        let viewport_w = node.size().width;
        if viewport_w > 0.5
            && let Some(child_node) = node
                .children()
                .first()
                .and_then(|row_node| row_node.children().get(self.active_idx))
        {
            let child_bounds = child_node.bounds();
            let key = (
                self.active_idx,
                self.item_count,
                (viewport_w * 2.0).round() as u32,
                (child_bounds.x * 2.0).round() as i32,
                (child_bounds.width * 2.0).round() as u32,
            );
            let st = tree.state.downcast_mut::<HorizontalTabScrollerState>();
            if st.last_reveal_key != Some(key) {
                let mut op = HorizontalScrollOp {
                    kind: HorizontalScrollOpKind::Reveal {
                        child_x: child_bounds.x,
                        child_w: child_bounds.width,
                    },
                    applied: false,
                };
                Widget::operate(
                    &mut self.inner,
                    &mut tree.children[0],
                    Layout::new(&node),
                    renderer,
                    &mut op,
                );
                if op.applied {
                    st.last_reveal_key = Some(key);
                }
            }
        }
        node
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let st = tree.state.downcast_mut::<HorizontalTabScrollerState>();
        if let Event::Touch(touch_ev) = event {
            match *touch_ev {
                touch::Event::FingerPressed { id, position }
                    if st.finger.is_none() && layout.bounds().contains(position) =>
                {
                    st.finger = Some(id);
                    st.start_pos = position;
                    st.last_x = position.x;
                    st.dragging = false;
                }
                touch::Event::FingerMoved { id, position } if st.finger == Some(id) => {
                    let dx_tot = (position.x - st.start_pos.x).abs();
                    let dy_tot = (position.y - st.start_pos.y).abs();
                    if !st.dragging && dx_tot > TOUCH_SLOP_PX && dx_tot >= dy_tot {
                        st.dragging = true;
                        let lost = Event::Touch(touch::Event::FingerLost { id, position });
                        let mut dropped = Vec::new();
                        let mut scratch = Shell::new(&mut dropped);
                        Widget::update(
                            &mut self.inner,
                            &mut tree.children[0],
                            &lost,
                            layout,
                            mouse::Cursor::Unavailable,
                            renderer,
                            clipboard,
                            &mut scratch,
                            viewport,
                        );
                    }
                    if st.dragging {
                        let dx = st.last_x - position.x;
                        st.last_x = position.x;
                        let mut op = HorizontalScrollOp {
                            kind: HorizontalScrollOpKind::Delta(dx),
                            applied: false,
                        };
                        Widget::operate(
                            &mut self.inner,
                            &mut tree.children[0],
                            layout,
                            renderer,
                            &mut op,
                        );
                        shell.capture_event();
                        shell.request_redraw();
                        return;
                    }
                }
                touch::Event::FingerLifted { id, .. } | touch::Event::FingerLost { id, .. }
                    if st.finger == Some(id) =>
                {
                    st.finger = None;
                    if st.dragging {
                        st.dragging = false;
                        shell.capture_event();
                        return;
                    }
                }
                _ => {}
            }
        }
        Widget::update(
            &mut self.inner,
            &mut tree.children[0],
            event,
            layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );
    }
}

impl<'a, Message: 'a> From<HorizontalTabScroller<'a, Message>> for Element<'a, Message> {
    fn from(s: HorizontalTabScroller<'a, Message>) -> Self {
        Self::new(s)
    }
}
