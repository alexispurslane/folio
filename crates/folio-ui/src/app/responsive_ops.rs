//! Responsive window-size tracking, overlay sidebar sheets, and resize synchronization for `FolioApp`.

use super::{FolioApp, Message, SettingsTab};
use crate::doc_widget::UnclampedPin;
use crate::kit;
use crate::responsive::{
    ChromeInputMode, OverlayDrawerSide, ResponsiveMetrics, SidebarPlacement, clamp_window_size,
};
use crate::workspace::PaneId;
use iced::widget::{Id, container, mouse_area, space, stack};
use iced::{Background, Border, Color, Element, Length, Shadow, Size, Task, Vector};

/// Stable semantic Iced widget ID for the compact titlebar 1-tap Command Palette button.
pub const TITLEBAR_COMMAND_PALETTE_ID: &str = "titlebar-command-palette";

/// Stable semantic Iced widget ID for the mobile/touch Undo button in the primary chrome bar.
pub const TITLEBAR_UNDO_ID: &str = "titlebar-undo";

/// Stable semantic Iced widget ID for the mobile/touch Redo button in the primary chrome bar.
pub const TITLEBAR_REDO_ID: &str = "titlebar-redo";

/// Stable semantic Iced widget ID for the titlebar File menu button.
pub const TITLEBAR_FILE_MENU_ID: &str = "titlebar-file-menu";

/// Stable semantic Iced widget ID for the translucent scrim backdrop behind overlay sidebars.
pub const OVERLAY_SIDEBAR_SCRIM_ID: &str = "overlay-sidebar-scrim";

/// Stable semantic Iced widget ID for the left slide-over overlay drawer sheet.
pub const LEFT_OVERLAY_DRAWER_ID: &str = "left-overlay-drawer";

/// Stable semantic Iced widget ID for the right slide-over overlay drawer sheet.
pub const RIGHT_OVERLAY_DRAWER_ID: &str = "right-overlay-drawer";

/// Stable semantic Iced widget ID for the left overlay drawer's close button.
pub const LEFT_OVERLAY_DRAWER_CLOSE_ID: &str = "left-overlay-drawer-close";

/// Stable semantic Iced widget ID for the right overlay drawer's close button.
pub const RIGHT_OVERLAY_DRAWER_CLOSE_ID: &str = "right-overlay-drawer-close";

/// Stable semantic Iced widget ID for the Settings modal card container.
pub const SETTINGS_MODAL_CARD_ID: &str = "settings-modal-card";

/// Stable semantic Iced widget ID for the compact Settings detail Back button.
pub const SETTINGS_BACK_BUTTON_ID: &str = "settings-back";

/// Stable semantic Iced widget ID for the hover-free active-block floating action bubble.
pub const ACTIVE_BLOCK_HANDLE_PILL_ID: &str = "active-block-handle-pill";

/// Computes pane-local `(x, y)` for the hover-free active-block floating handle pill.
///
/// Right-aligns the pill with the active block (`br.x + br.width - pill.width`) so the left
/// reading margin and blinking caret stay unobstructed and the pill tucks cleanly over ragged
/// right whitespace. Prefers floating directly above the active block (`br.y - pill.height - 4 px`)
/// when room exists above it, sits in the top padding (`y = 2 px`) for top-of-document blocks
/// (`br.y >= 12 px`), tucks below scrolled-past-top blocks when space exists beneath them, and
/// falls back to the top-right corner for tall blocks spanning the viewport. Always clamps to
/// finite coordinates keeping the entire pill inside `[0..viewport.width, 0..viewport.height]`.
#[must_use]
pub fn compute_active_block_handle_pos(
    br: crate::render_list::VisibleBlockRect,
    viewport: Size,
    pill_size: Size,
) -> iced::Point {
    const GAP: f32 = 4.0;
    let vp_w = if viewport.width.is_finite() {
        viewport.width.max(0.0)
    } else {
        0.0
    };
    let vp_h = if viewport.height.is_finite() {
        viewport.height.max(0.0)
    } else {
        0.0
    };
    let pw = if pill_size.width.is_finite() {
        pill_size.width.max(0.0)
    } else {
        0.0
    };
    let ph = if pill_size.height.is_finite() {
        pill_size.height.max(0.0)
    } else {
        0.0
    };
    let max_x = (vp_w - pw).max(0.0);
    let max_y = (vp_h - ph).max(0.0);
    let min_x = GAP.min(max_x);
    let max_x_in = (max_x - GAP).max(min_x);

    let br_x = if br.x.is_finite() { br.x } else { min_x };
    let br_y = if br.y.is_finite() { br.y } else { 0.0 };
    let br_w = if br.width.is_finite() {
        br.width.max(0.0)
    } else {
        0.0
    };
    let br_h = if br.height.is_finite() {
        br.height.max(0.0)
    } else {
        0.0
    };
    let content_top = br_y
        + if br.content_top_pad_y.is_finite() {
            br.content_top_pad_y.max(0.0)
        } else {
            0.0
        };

    let raw_x = br_x + br_w - pw;
    let raw_y = if br_y >= ph + GAP && br_y <= vp_h - GAP {
        br_y - ph - GAP
    } else if content_top >= ph + GAP && br_y <= vp_h - GAP {
        content_top - ph - GAP
    } else if br_y >= 12.0 && br_y <= vp_h - GAP {
        2.0_f32.min(max_y)
    } else if br_y + br_h + GAP + ph <= vp_h {
        (br_y + br_h + GAP).max(GAP)
    } else {
        GAP.min(max_y)
    };

    iced::Point::new(raw_x.clamp(min_x, max_x_in), raw_y.clamp(0.0, max_y))
}

/// Stable semantic Iced widget ID for the Citation Editor modal card container.
pub const CITATION_EDITOR_MODAL_ID: &str = "citation-editor-modal";

/// Stable semantic Iced widget ID for the Kill-Ring picker modal card container.
pub const KILL_RING_MODAL_ID: &str = "kill-ring-modal";

impl FolioApp {
    /// Returns the live tracked window dimensions in logical pixels.
    #[must_use]
    pub fn window_size(&self) -> Size {
        self.chrome.window_size
    }

    /// Returns the live sanitized OS safe-area and soft-keyboard insets in logical pixels.
    #[must_use]
    pub fn safe_insets(&self) -> crate::platform::SafeInsets {
        self.chrome.safe_insets
    }

    /// Returns the live observed OS display scale factor (`1.0` on standard 1x displays, `2.625`
    /// on a 420 dpi phone, `3.0` on a 3x display).
    #[must_use]
    pub fn display_scale_factor(&self) -> f32 {
        let raw = f32::from_bits(
            self.services
                .observed_scale
                .load(std::sync::atomic::Ordering::Relaxed),
        );
        if raw.is_finite() && raw > 0.0 {
            raw.clamp(0.5, 4.0)
        } else {
            1.0
        }
    }

    /// Returns `true` when the active session uses touch-capable input (touch events observed or
    /// native Android/iOS host).
    #[must_use]
    pub fn is_touch_input_active(&self) -> bool {
        self.input.last_input_was_touch || cfg!(any(target_os = "android", target_os = "ios"))
    }

    /// Clears both editor focus tracking and every focused Iced widget so mobile hosts
    /// transition IME to `Disabled` and dismiss any open soft keyboard cleanly.
    pub(super) fn blur_all_inputs(&mut self) -> Task<Message> {
        struct UnfocusAllOp;
        impl<T> iced::advanced::widget::Operation<T> for UnfocusAllOp {
            fn traverse(
                &mut self,
                operate: &mut dyn FnMut(&mut dyn iced::advanced::widget::Operation<T>),
            ) {
                operate(self);
            }
            fn focusable(
                &mut self,
                _id: Option<&Id>,
                _bounds: iced::Rectangle,
                state: &mut dyn iced::advanced::widget::operation::Focusable,
            ) {
                if state.is_focused() {
                    state.unfocus();
                }
            }
        }
        self.input
            .focused_editor_pane
            .store(0, std::sync::atomic::Ordering::Release);
        iced::advanced::widget::operate(UnfocusAllOp)
    }

    /// Returns `true` when opening a panel, search bar, or modal should auto-focus its text
    /// input (desktop pointer sessions only; mobile/touch waits for an explicit tap).
    #[must_use]
    pub(super) fn should_auto_focus_chrome_input(&self) -> bool {
        !(self.is_touch_input_active() || crate::platform::uses_virtual_ime())
    }

    /// Transfers keyboard focus to chrome text input `id` on desktop pointers, or blurs inputs on
    /// touch/mobile so opening a panel never auto-summons the soft keyboard.
    pub(super) fn focus_chrome_input_for_pointer(&mut self, id: &'static str) -> Task<Message> {
        self.dismiss_pane_popups();
        self.focus_popup_input_for_pointer(id)
    }

    /// Focuses popup text input `id` on desktop pointers, or blurs inputs on touch/mobile so the
    /// soft keyboard never covers newly opened popovers or sheets.
    pub(super) fn focus_popup_input_for_pointer(&mut self, id: &'static str) -> Task<Message> {
        if self.should_auto_focus_chrome_input() {
            self.focus_popup_input(id)
        } else {
            self.blur_all_inputs()
        }
    }

    /// Returns `true` when Settings is drilled into a detail page in compact phone navigation.
    #[must_use]
    pub fn is_settings_compact_detail_open(&self) -> bool {
        self.overlay.is_settings_compact_detail_open()
    }

    /// Returns `true` when a left or right sidebar is currently open in `OverlaySheet` mode.
    #[must_use]
    pub fn has_open_overlay_sidebar(&self) -> bool {
        let resp = self.responsive_metrics();
        (self.settings.panels.outline_open
            && resp.left_sidebar_placement == SidebarPlacement::OverlaySheet)
            || (self.settings.panels.right_panel_open
                && resp.right_sidebar_placement == SidebarPlacement::OverlaySheet)
    }

    /// Returns the height (logical px) of the slim phone top title/tab bar (`0.0` on desktop).
    #[must_use]
    pub fn phone_top_strip_height(&self) -> f32 {
        if !self.responsive_metrics().uses_bottom_bar() {
            return 0.0;
        }
        let multi_tab = self
            .workspace
            .focused_leaf()
            .is_some_and(|(_, tabs, _)| tabs.len() > 1)
            || !self.workspace.is_single_pane();
        if multi_tab { 52.0 } else { 36.0 }
    }

    /// Returns bottom clearance (logical px) for bottom-anchored popovers (`SessionTimer`, `Update`).
    #[must_use]
    pub(super) fn bottom_popover_clearance(&self) -> f32 {
        let resp = self.responsive_metrics();
        if resp.uses_bottom_bar() {
            resp.titlebar_height() + if self.status_hud_visible() { 34.0 } else { 8.0 }
        } else {
            34.0
        }
    }

    /// Single authority deciding whether the active pane renders the hover-free floating
    /// active-block handle pill (`⋮⋮ | +`) instead of desktop hover-only margin handles.
    ///
    /// Enabled on compact widths (`< 680 px`), phone layouts (including landscape phones), and
    /// touch-capable sessions (touch input observed or native Android/iOS host).
    #[must_use]
    pub(super) fn uses_active_block_handle(&self) -> bool {
        let resp = self.responsive_metrics();
        resp.is_compact_width() || resp.is_phone_layout() || self.is_touch_input_active()
    }

    /// Computes the pure view-time responsive layout projection for the current window size
    /// (minus safe-area insets) and open-panel settings without mutating any persisted state.
    #[must_use]
    pub fn responsive_metrics(&self) -> ResponsiveMetrics {
        let safe = self.chrome.safe_insets;
        let effective = Size::new(
            (self.chrome.window_size.width - safe.horizontal_total())
                .max(crate::responsive::MIN_WINDOW_WIDTH_PX),
            (self.chrome.window_size.height - safe.vertical_total())
                .max(crate::responsive::MIN_WINDOW_HEIGHT_PX),
        );
        let input_mode = if self.is_touch_input_active() {
            ChromeInputMode::Touch
        } else {
            ChromeInputMode::Pointer
        };
        ResponsiveMetrics::from_window_with_scale(
            effective,
            self.settings.panels.outline_open,
            self.settings.panels.right_panel_open,
            input_mode,
            self.display_scale_factor(),
        )
    }

    /// Computes the estimated logical viewport dimensions of `pane_id` from the live window size,
    /// safe-area/IME insets, docked sidebars, and stacked-split projection.
    #[must_use]
    pub(super) fn pane_effective_viewport_size(&self, pane_id: PaneId) -> Size {
        let resp = self.responsive_metrics();
        let safe = self.chrome.safe_insets;
        let pane_rects = self.workspace.pane_rects();
        let pane_count = pane_rects.len().max(1) as f32;
        let rect = pane_rects
            .into_iter()
            .find_map(|(id, r)| (id == pane_id).then_some(r))
            .unwrap_or(crate::workspace::PaneRect::FULL);

        let top_h = resp.titlebar_height()
            + self.phone_top_strip_height()
            + if pane_count > 1.0 {
                crate::PANE_HEADER_SLOT_HEIGHT_PX
            } else {
                0.0
            };
        let bottom_h = if self.status_hud_visible() { 30.0 } else { 0.0 };
        let inner_h = (self.chrome.window_size.height - safe.vertical_total()).max(120.0);
        let ws_h = (inner_h - top_h - bottom_h).max(120.0);

        let (pw, ph) = if resp.stack_vertical_splits() {
            (resp.center_editor_width, (ws_h / pane_count).max(120.0))
        } else {
            (
                (resp.center_editor_width * rect.width).max(200.0),
                (ws_h * rect.height).max(120.0),
            )
        };
        Size::new(pw, ph)
    }

    fn sync_pane_viewports_from_window(&mut self) {
        let pane_ids = self.workspace.pane_ids();
        for pane_id in pane_ids {
            let eff = self.pane_effective_viewport_size(pane_id);
            let Some(tabs) = self.workspace.tabs_of(pane_id) else {
                continue;
            };
            let tab_ids: Vec<_> = tabs.iter().map(|t| t.tab_id).collect();
            for tab_id in tab_ids {
                if let Some(tab) = self.tab_models.get_mut(&tab_id) {
                    tab.last_viewport_width = eff.width;
                    tab.last_viewport_height = eff.height;
                }
            }
        }
        self.sync_height_worker_typography_if_changed();
        if self.overlay.is_settings() && self.chrome.settings_tab == SettingsTab::Typography {
            self.ensure_font_preview_fresh();
        }
    }

    /// Handles a live OS/browser/test window resize without mutating `settings.panels`,
    /// `WorkspaceLayout`, focus, or open overlays.
    pub(super) fn handle_window_resized(&mut self, size: Size) -> Task<Message> {
        let clamped = clamp_window_size(size);
        self.chrome.window_size = clamped;
        self.sync_pane_viewports_from_window();
        Task::none()
    }

    /// Stores an updated OS/display scale factor and re-syncs pane viewports when it changes.
    pub(super) fn handle_window_scale_factor_observed(&mut self, scale: f32) -> Task<Message> {
        if scale.is_finite() && scale > 0.0 {
            let clamped = scale.clamp(0.5, 4.0);
            let prev = self.display_scale_factor();
            self.services
                .observed_scale
                .store(clamped.to_bits(), std::sync::atomic::Ordering::Relaxed);
            if (clamped - prev).abs() > 1e-4 {
                self.sync_pane_viewports_from_window();
            }
        }
        Task::none()
    }

    /// Applies updated safe-area and soft-keyboard insets from Android/iOS without mutating
    /// persisted desktop `settings.panels`, scrolling the active caret above an opening keyboard.
    pub(super) fn handle_safe_insets_changed(
        &mut self,
        insets: crate::platform::SafeInsets,
    ) -> Task<Message> {
        let clean = insets.sanitized();
        let prev_ime = self.chrome.safe_insets.ime_bottom;
        self.chrome.safe_insets = clean;
        crate::platform::set_current_safe_insets(clean);
        self.sync_pane_viewports_from_window();
        if clean.ime_bottom > prev_ime
            && let Some(tab) = self.active_tab_model_mut()
        {
            let doc = tab.doc.clone();
            doc.read(|buf| tab.scroll_caret_into_view(buf));
        }
        Task::none()
    }

    /// Dismisses any currently open sidebar(s) projected in `OverlaySheet` mode when the user
    /// taps the translucent scrim backdrop.
    pub(super) fn handle_dismiss_overlay_sidebars(&mut self) -> Task<Message> {
        let resp = self.responsive_metrics();
        let mut changed = false;
        if self.settings.panels.outline_open
            && resp.left_sidebar_placement == SidebarPlacement::OverlaySheet
        {
            self.settings.panels.outline_open = false;
            self.doc_map.key = None;
            self.sync_search_highlights();
            changed = true;
        }
        if self.settings.panels.right_panel_open
            && resp.right_sidebar_placement == SidebarPlacement::OverlaySheet
        {
            self.settings.panels.right_panel_open = false;
            changed = true;
        }
        if changed {
            self.persist_settings();
            return self.focus_editor();
        }
        Task::none()
    }

    /// Renders a fixed-slot slide-over overlay sidebar sheet (above the editor and below modals)
    /// whenever an open sidebar projects in `OverlaySheet` mode.
    pub(super) fn view_overlay_sidebar_sheet(&self) -> Element<'_, Message> {
        let resp = self.responsive_metrics();
        let left_anim = self.motion.left_sidebar.value();
        let right_anim = self.motion.right_sidebar.value();
        let left_active = resp.left_sidebar_placement == SidebarPlacement::OverlaySheet
            && (self.settings.panels.outline_open || left_anim > 0.01);
        let right_active = resp.right_sidebar_placement == SidebarPlacement::OverlaySheet
            && (self.settings.panels.right_panel_open || right_anim > 0.01);

        let side = match (left_active, right_active) {
            (false, false) => {
                return space::horizontal()
                    .width(Length::Shrink)
                    .height(Length::Shrink)
                    .into();
            }
            (true, false) => OverlayDrawerSide::Left,
            (false, true) => OverlayDrawerSide::Right,
            (true, true) => self.chrome.last_overlay_drawer_side,
        };

        let p = self.active_theme().palette();
        let dark = kit::is_dark_palette(p);
        let full_w = resp.overlay_sidebar_width;
        let progress = match side {
            OverlayDrawerSide::Left => left_anim.clamp(0.0, 1.0),
            OverlayDrawerSide::Right => right_anim.clamp(0.0, 1.0),
        };
        let visible_w = (full_w * progress).round().max(1.0);
        let scrim_alpha = (if dark { 0.42 } else { 0.24 }) * progress;
        let outer_radius = self.window_outer_radius();

        let scrim = mouse_area(
            container(space::horizontal())
                .id(Id::new(OVERLAY_SIDEBAR_SCRIM_ID))
                .width(Length::Fill)
                .height(Length::Fill)
                .style(move |_| kit::modal_scrim_surface(scrim_alpha, outer_radius)),
        )
        .on_press(Message::DismissOverlaySidebars);

        let (drawer_content, drawer_id, anchor_right): (Element<'_, Message>, &'static str, bool) =
            match side {
                OverlayDrawerSide::Left => (
                    self.view_outline_sidebar_sheet(full_w, true),
                    LEFT_OVERLAY_DRAWER_ID,
                    false,
                ),
                OverlayDrawerSide::Right => (
                    self.view_right_inspector_sheet(self.settings.right_drawer_tab, full_w, true),
                    RIGHT_OVERLAY_DRAWER_ID,
                    true,
                ),
            };

        let elevated_drawer = container(crate::motion_widgets::touch_opaque(drawer_content))
            .id(Id::new(drawer_id))
            .width(Length::Fixed(full_w))
            .height(Length::Fill)
            .style(move |_| container::Style {
                background: Some(Background::Color(kit::rgba(p.paper_recessed))),
                border: Border {
                    color: kit::rgba(p.border),
                    width: 1.0,
                    radius: 0.0.into(),
                },
                shadow: Shadow {
                    color: Color::from_rgba(0.0, 0.0, 0.0, if dark { 0.45 } else { 0.18 }),
                    offset: Vector::new(if anchor_right { -3.0 } else { 3.0 }, 0.0),
                    blur_radius: 18.0,
                },
                ..container::Style::default()
            });

        let sliding = UnclampedPin::clipped_drawer(elevated_drawer, full_w, visible_w, anchor_right);
        let aligned = if anchor_right {
            container(sliding)
                .width(Length::Fill)
                .height(Length::Fill)
                .align_right(Length::Fill)
        } else {
            container(sliding)
                .width(Length::Fill)
                .height(Length::Fill)
                .align_left(Length::Fill)
        };

        stack![scrim, aligned]
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }
}
