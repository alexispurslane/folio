//! Floating overlay positioning widget (`UnclampedPin`) supporting fixed-size cutouts,
//! normalized-anchor clamped popovers/rails, and clipped sliding drawers.

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::widget::operation::Operation;
use iced::advanced::widget::tree::Tree;
use iced::advanced::{Clipboard, Shell, Widget};
use iced::mouse;
use iced::{Element, Event, Length, Rectangle, Size};

enum PinMode {
    Fixed(f32, f32),
    ClampedToLimits {
        margin: f32,
        anchor_x: f32,
        anchor_y: f32,
    },
    ClippedDrawer {
        fixed_width: f32,
        visible_width: f32,
        anchor_right: bool,
    },
}

/// Positions an overlay at `(x, y)` either with fixed `(width, height)` WITHOUT shrinking layout
/// limits past pane edges (`new`), or clamped by its measured size inside the parent limits
/// (`clamped` / `clamped_anchored`) for window-level floating popovers and WordStar HUD rails.
pub struct UnclampedPin<'a, Message, Theme = iced::Theme, Renderer = iced::Renderer> {
    content: Element<'a, Message, Theme, Renderer>,
    x: f32,
    y: f32,
    mode: PinMode,
}

impl<'a, Message, Theme, Renderer> UnclampedPin<'a, Message, Theme, Renderer> {
    pub fn new(
        content: impl Into<Element<'a, Message, Theme, Renderer>>,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
    ) -> Self {
        Self {
            content: content.into(),
            x,
            y,
            mode: PinMode::Fixed(width, height),
        }
    }

    pub fn clamped(
        content: impl Into<Element<'a, Message, Theme, Renderer>>,
        x: f32,
        y: f32,
        margin: f32,
    ) -> Self {
        Self::clamped_anchored(content, (x, y), (0.0, 0.0), margin)
    }

    /// Positions `content` at its natural measured size so normalized point `anchor` in `[0, 1]^2`
    /// (for example `(0.5, 1.0)` for bottom-center or `(1.0, 0.5)` for right-center) lands at
    /// `pos`, clamped inside parent limits with `margin`.
    pub fn clamped_anchored(
        content: impl Into<Element<'a, Message, Theme, Renderer>>,
        pos: (f32, f32),
        anchor: (f32, f32),
        margin: f32,
    ) -> Self {
        Self {
            content: content.into(),
            x: pos.0,
            y: pos.1,
            mode: PinMode::ClampedToLimits {
                margin,
                anchor_x: anchor.0.clamp(0.0, 1.0),
                anchor_y: anchor.1.clamp(0.0, 1.0),
            },
        }
    }

    /// Clips a fixed-width sidebar child into an animated outer box of width `visible_width`
    /// so opening and closing drawers slide cleanly with zero mid-slide text reflow.
    pub fn clipped_drawer(
        content: impl Into<Element<'a, Message, Theme, Renderer>>,
        fixed_width: f32,
        visible_width: f32,
        anchor_right: bool,
    ) -> Self {
        Self {
            content: content.into(),
            x: 0.0,
            y: 0.0,
            mode: PinMode::ClippedDrawer {
                fixed_width,
                visible_width: visible_width.clamp(0.0, fixed_width),
                anchor_right,
            },
        }
    }
}

fn clip_cursor_to_rect(cursor: mouse::Cursor, clip: Rectangle) -> mouse::Cursor {
    match cursor {
        mouse::Cursor::Available(p) if clip.contains(p) => cursor,
        mouse::Cursor::Levitating(p) if clip.contains(p) => cursor,
        _ => mouse::Cursor::Unavailable,
    }
}

impl<Message, Theme, Renderer> Widget<Message, Theme, Renderer>
    for UnclampedPin<'_, Message, Theme, Renderer>
where
    Renderer: iced::advanced::graphics::core::Renderer,
{
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        match self.mode {
            PinMode::ClippedDrawer { visible_width, .. } => Size {
                width: Length::Fixed(visible_width),
                height: Length::Fill,
            },
            _ => Size {
                width: Length::Fill,
                height: Length::Fill,
            },
        }
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let max = limits.max();
        if let PinMode::ClippedDrawer {
            fixed_width,
            visible_width,
            anchor_right,
        } = self.mode
        {
            let outer = limits.resolve(
                Length::Fixed(visible_width),
                Length::Fill,
                Size::new(visible_width, max.height),
            );
            let exact = Size::new(fixed_width.max(1.0), outer.height.max(1.0));
            let child_limits = layout::Limits::new(exact, exact);
            let offset_x = if anchor_right {
                0.0
            } else {
                outer.width - fixed_width
            };
            let child = self
                .content
                .as_widget_mut()
                .layout(&mut tree.children[0], renderer, &child_limits)
                .move_to(iced::Point::new(offset_x, 0.0));
            return layout::Node::with_children(outer, vec![child]);
        }
        let child = match self.mode {
            PinMode::Fixed(width, height) => {
                let exact = Size::new(width.max(1.0), height.max(1.0));
                let child_limits = layout::Limits::new(exact, exact);
                self.content
                    .as_widget_mut()
                    .layout(&mut tree.children[0], renderer, &child_limits)
                    .move_to(iced::Point::new(self.x, self.y))
            }
            PinMode::ClampedToLimits {
                margin,
                anchor_x,
                anchor_y,
            } => {
                let avail = Size::new(
                    (max.width - margin * 2.0).max(1.0),
                    (max.height - margin * 2.0).max(1.0),
                );
                let child_limits = layout::Limits::new(Size::ZERO, avail);
                let node = self.content.as_widget_mut().layout(
                    &mut tree.children[0],
                    renderer,
                    &child_limits,
                );
                let sz = node.size();
                let desired_x = self.x - sz.width * anchor_x;
                let desired_y = self.y - sz.height * anchor_y;
                let cx = desired_x.clamp(margin, (max.width - sz.width - margin).max(margin));
                let cy = desired_y.clamp(margin, (max.height - sz.height - margin).max(margin));
                node.move_to(iced::Point::new(cx, cy))
            }
            PinMode::ClippedDrawer { .. } => unreachable!(),
        };
        layout::Node::with_children(max, vec![child])
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        if layout.bounds().width <= 0.5 {
            return;
        }
        if let Some(child_layout) = layout.children().next() {
            self.content.as_widget_mut().operate(
                &mut tree.children[0],
                child_layout,
                renderer,
                operation,
            );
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
        let bounds = layout.bounds();
        if let Some(clip) = bounds.intersection(viewport)
            && let Some(child_layout) = layout.children().next()
        {
            let clipped_cursor = clip_cursor_to_rect(cursor, clip);
            self.content.as_widget_mut().update(
                &mut tree.children[0],
                event,
                child_layout,
                clipped_cursor,
                renderer,
                clipboard,
                shell,
                &clip,
            );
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
        let bounds = layout.bounds();
        if let Some(clip) = bounds.intersection(viewport)
            && let Some(child_layout) = layout.children().next()
        {
            let clipped_cursor = clip_cursor_to_rect(cursor, clip);
            return self.content.as_widget().mouse_interaction(
                &tree.children[0],
                child_layout,
                clipped_cursor,
                &clip,
                renderer,
            );
        }
        mouse::Interaction::default()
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
        let bounds = layout.bounds();
        if let Some(clip) = bounds.intersection(viewport)
            && let Some(child_layout) = layout.children().next()
        {
            let clipped_cursor = clip_cursor_to_rect(cursor, clip);
            renderer.with_layer(clip, |renderer| {
                self.content.as_widget().draw(
                    &tree.children[0],
                    renderer,
                    theme,
                    style,
                    child_layout,
                    clipped_cursor,
                    &clip,
                );
            });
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
        let child_layout = layout.children().next()?;
        self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            child_layout,
            renderer,
            viewport,
            translation,
        )
    }
}

impl<'a, Message: 'a, Theme: 'a, Renderer: iced::advanced::graphics::core::Renderer + 'a>
    From<UnclampedPin<'a, Message, Theme, Renderer>> for Element<'a, Message, Theme, Renderer>
{
    fn from(p: UnclampedPin<'a, Message, Theme, Renderer>) -> Self {
        Self::new(p)
    }
}
