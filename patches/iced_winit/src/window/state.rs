use crate::conversion;
use crate::core::{Color, Size};
use crate::core::{mouse, theme, window};
use crate::graphics::Viewport;
use crate::program::{self, Program};

use rustc_hash::FxHashSet;
use winit::event::{Touch, TouchPhase, WindowEvent};
use winit::window::Window;

use std::fmt::{Debug, Formatter};

/// Tracks window pointer coordinates and deferred touch-exit clearing across `winit` events.
///
/// Touch release events (`TouchPhase::Ended` / `TouchPhase::Cancelled`) keep the final touch
/// coordinates available while Iced dispatches `FingerLifted` / `FingerLost` so tap hit-testing
/// succeeds, then [`Self::take_post_dispatch_event`] clears the cursor and emits
/// [`mouse::Event::CursorLeft`] once the last active finger lifts.
#[derive(Debug, Default)]
pub struct PointerState {
    cursor_position: Option<winit::dpi::PhysicalPosition<f64>>,
    active_touches: FxHashSet<u64>,
    clear_cursor_after_dispatch: bool,
}

impl PointerState {
    /// Creates an empty [`PointerState`] with no active cursor or touches.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the current cursor in logical coordinates for `scale_factor`.
    pub fn cursor(&self, scale_factor: f32) -> mouse::Cursor {
        self.cursor_position
            .map(|cursor_position| {
                conversion::cursor_position(cursor_position, scale_factor)
            })
            .map(mouse::Cursor::Available)
            .unwrap_or(mouse::Cursor::Unavailable)
    }

    /// Updates pointer coordinates from a single incoming `winit` [`WindowEvent`].
    pub fn update(&mut self, event: &WindowEvent) {
        match event {
            WindowEvent::CursorMoved { position, .. } => {
                self.cursor_position = Some(*position);
                self.clear_cursor_after_dispatch = false;
            }
            WindowEvent::Touch(Touch {
                id,
                location,
                phase,
                ..
            }) => {
                self.cursor_position = Some(*location);
                match phase {
                    TouchPhase::Started | TouchPhase::Moved => {
                        let _ = self.active_touches.insert(*id);
                        self.clear_cursor_after_dispatch = false;
                    }
                    TouchPhase::Ended | TouchPhase::Cancelled => {
                        let _ = self.active_touches.remove(id);
                        if self.active_touches.is_empty() {
                            self.clear_cursor_after_dispatch = true;
                        }
                    }
                }
            }
            WindowEvent::CursorLeft { .. } => {
                self.cursor_position = None;
                self.clear_cursor_after_dispatch = false;
            }
            WindowEvent::Focused(false) => {
                if !self.active_touches.is_empty() {
                    self.active_touches.clear();
                    self.clear_cursor_after_dispatch = true;
                }
            }
            _ => {}
        }
    }

    /// Clears tracked pointer and touch state when the window is suspended.
    pub fn reset_on_suspend(&mut self) {
        self.cursor_position = None;
        self.active_touches.clear();
        self.clear_cursor_after_dispatch = false;
    }

    /// Consumes a deferred post-dispatch [`crate::core::Event`] (`CursorLeft` after the last
    /// active touch lifts or loses focus), clearing the cursor before returning the event.
    pub fn take_post_dispatch_event(&mut self) -> Option<crate::core::Event> {
        if self.clear_cursor_after_dispatch && self.active_touches.is_empty() {
            self.cursor_position = None;
            self.clear_cursor_after_dispatch = false;
            Some(crate::core::Event::Mouse(mouse::Event::CursorLeft))
        } else {
            None
        }
    }
}

/// The state of the window of a [`Program`].
pub struct State<P: Program>
where
    P::Theme: theme::Base,
{
    title: String,
    scale_factor: f32,
    viewport: Viewport,
    surface_version: u64,
    pointer: PointerState,
    modifiers: winit::keyboard::ModifiersState,
    theme: Option<P::Theme>,
    theme_mode: theme::Mode,
    default_theme: P::Theme,
    style: theme::Style,
}

impl<P: Program> Debug for State<P>
where
    P::Theme: theme::Base,
{
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("window::State")
            .field("title", &self.title)
            .field("scale_factor", &self.scale_factor)
            .field("viewport", &self.viewport)
            .field("cursor_position", &self.pointer.cursor_position)
            .field("style", &self.style)
            .finish()
    }
}

impl<P: Program> State<P>
where
    P::Theme: theme::Base,
{
    /// Creates a new [`State`] for the provided [`Program`]'s `window`.
    pub fn new(
        program: &program::Instance<P>,
        window_id: window::Id,
        window: &Window,
        system_theme: theme::Mode,
    ) -> Self {
        let title = program.title(window_id);
        let scale_factor = program.scale_factor(window_id);
        let theme = program.theme(window_id);
        let theme_mode =
            theme.as_ref().map(theme::Base::mode).unwrap_or_default();
        let default_theme = <P::Theme as theme::Base>::default(system_theme);
        let style = program.style(theme.as_ref().unwrap_or(&default_theme));

        let viewport = {
            let physical_size = window.inner_size();

            Viewport::with_physical_size(
                Size::new(physical_size.width, physical_size.height),
                window.scale_factor() as f32 * scale_factor,
            )
        };

        Self {
            title,
            scale_factor,
            viewport,
            surface_version: 0,
            pointer: PointerState::new(),
            modifiers: winit::keyboard::ModifiersState::default(),
            theme,
            theme_mode,
            default_theme,
            style,
        }
    }

    pub fn viewport(&self) -> &Viewport {
        &self.viewport
    }

    pub fn surface_version(&self) -> u64 {
        self.surface_version
    }

    pub fn physical_size(&self) -> Size<u32> {
        self.viewport.physical_size()
    }

    pub fn logical_size(&self) -> Size<f32> {
        self.viewport.logical_size()
    }

    pub fn scale_factor(&self) -> f32 {
        self.viewport.scale_factor()
    }

    pub fn cursor(&self) -> mouse::Cursor {
        self.pointer.cursor(self.viewport.scale_factor())
    }

    pub fn take_post_dispatch_event(&mut self) -> Option<crate::core::Event> {
        self.pointer.take_post_dispatch_event()
    }

    pub fn reset_pointer_on_suspend(&mut self) {
        self.pointer.reset_on_suspend();
    }

    pub fn modifiers(&self) -> winit::keyboard::ModifiersState {
        self.modifiers
    }

    pub fn theme(&self) -> &P::Theme {
        self.theme.as_ref().unwrap_or(&self.default_theme)
    }

    pub fn theme_mode(&self) -> theme::Mode {
        self.theme_mode
    }

    pub fn background_color(&self) -> Color {
        self.style.background_color
    }

    pub fn text_color(&self) -> Color {
        self.style.text_color
    }

    pub fn update(
        &mut self,
        program: &program::Instance<P>,
        window: &Window,
        event: &WindowEvent,
    ) {
        match event {
            WindowEvent::Resized(new_size) => {
                let size = Size::new(new_size.width, new_size.height);

                self.viewport = Viewport::with_physical_size(
                    size,
                    window.scale_factor() as f32 * self.scale_factor,
                );
                self.surface_version += 1;
            }
            WindowEvent::ScaleFactorChanged {
                scale_factor: new_scale_factor,
                ..
            } => {
                let size = self.viewport.physical_size();

                self.viewport = Viewport::with_physical_size(
                    size,
                    *new_scale_factor as f32 * self.scale_factor,
                );
                self.surface_version += 1;
            }
            WindowEvent::CursorMoved { .. }
            | WindowEvent::Touch(_)
            | WindowEvent::CursorLeft { .. }
            | WindowEvent::Focused(false) => {
                self.pointer.update(event);
            }
            WindowEvent::ModifiersChanged(new_modifiers) => {
                self.modifiers = new_modifiers.state();
            }
            WindowEvent::ThemeChanged(theme) => {
                self.default_theme = <P::Theme as theme::Base>::default(
                    conversion::theme_mode(*theme),
                );

                if self.theme.is_none() {
                    self.style = program.style(&self.default_theme);
                    window.request_redraw();
                }
            }
            _ => {}
        }
    }

    pub fn synchronize(
        &mut self,
        program: &program::Instance<P>,
        window_id: window::Id,
        window: &Window,
    ) {
        // Update window title
        let new_title = program.title(window_id);

        if self.title != new_title {
            window.set_title(&new_title);
            self.title = new_title;
        }

        // Update scale factor
        let new_scale_factor = program.scale_factor(window_id);

        if self.scale_factor != new_scale_factor {
            self.viewport = Viewport::with_physical_size(
                self.viewport.physical_size(),
                window.scale_factor() as f32 * new_scale_factor,
            );

            self.scale_factor = new_scale_factor;
        }

        // Update theme and appearance
        self.theme = program.theme(window_id);
        self.style = program.style(self.theme());

        let new_mode = self
            .theme
            .as_ref()
            .map(theme::Base::mode)
            .unwrap_or_default();

        if self.theme_mode != new_mode {
            #[cfg(not(target_os = "linux"))]
            {
                window.set_theme(conversion::window_theme(new_mode));

                // Assume the old mode matches the system one
                // We will be notified otherwise
                if new_mode == theme::Mode::None {
                    self.default_theme =
                        <P::Theme as theme::Base>::default(self.theme_mode);

                    if self.theme.is_none() {
                        self.style = program.style(&self.default_theme);
                    }
                }
            }

            #[cfg(target_os = "linux")]
            {
                // mundy always notifies system theme changes, so we
                // just restore the default theme mode.
                let new_mode = if new_mode == theme::Mode::None {
                    theme::Base::mode(&self.default_theme)
                } else {
                    new_mode
                };

                window.set_theme(conversion::window_theme(new_mode));
            }

            self.theme_mode = new_mode;
        }
    }
}
