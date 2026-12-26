//! Pure viewport-driven responsive layout metrics derived from `(window_size, left_open, right_open)`.
//!
//! Single authority for desktop-to-mobile responsive breakpoints, sidebar docking vs overlay-sheet
//! projection, split-pane stacking, modal/popover clamping, and compact chrome density. Never
//! mutates persisted `AppSettings` or `WorkspaceLayout`.

use iced::Size;

/// Default logical window dimensions used by headless boots before a live resize event arrives.
pub const DEFAULT_WINDOW_SIZE: Size = Size::new(1280.0, 800.0);

/// Safety floor for tracked logical window width (px).
pub const MIN_WINDOW_WIDTH_PX: f32 = 280.0;

/// Safety floor for tracked logical window height (px).
pub const MIN_WINDOW_HEIGHT_PX: f32 = 220.0;

/// Fixed logical width (px) of the docked left Document sidebar (`Outline`, `Search`, `Spelling`).
pub const DOCKED_LEFT_SIDEBAR_WIDTH_PX: f32 = 324.0;

/// Fixed logical width (px) of the docked right Sources sidebar (`Citations`, `Library`, `Entities`).
pub const DOCKED_RIGHT_SIDEBAR_WIDTH_PX: f32 = 340.0;

/// Minimum interactive touch target size (logical dp) recommended by Android Accessibility
/// Guidelines (`https://developer.android.com/guide/topics/ui/accessibility/apps#large-controls`)
/// and Material Design 3 ("Touch targets: at least 48 x 48 dp").
pub const ANDROID_MIN_TOUCH_TARGET_DP: f32 = 48.0;

/// Maximum chrome touch-target scale multiplier (legacy helper bound).
pub const MAX_CHROME_TOUCH_SCALE: f32 = 1.25;

/// Whether the active session uses pointer-first desktop input or touch-capable chrome input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChromeInputMode {
    #[default]
    Pointer,
    Touch,
}

/// Authoritative chrome touch-target sizing mode derived from viewport layout and input mode.
///
/// Desktop pointer sessions use compact desktop controls (`Desktop`). Phone viewports and touch
/// sessions enforce Android / Material Design 3's `48 x 48 dp` minimum touch target size
/// (`Touch`), narrowing dense 6–8 button strips to `44 dp` width only on `< 360 dp` screens so
/// buttons never overflow horizontally.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum ChromeTouchDensity {
    #[default]
    Desktop,
    Touch {
        min_target_dp: f32,
        dense_slot_w_dp: f32,
    },
}

impl ChromeTouchDensity {
    /// Derives chrome touch density from touch capability and effective logical viewport width.
    ///
    /// Implements Android Accessibility Guidelines and Material Design 3's `48 x 48 dp` minimum
    /// touch target size (`ANDROID_MIN_TOUCH_TARGET_DP`), narrowing dense 6–8 button strips to
    /// `44 dp` width only on `< 360 dp` screens so rows never overflow horizontally.
    #[must_use]
    pub fn from_chrome(is_touch_chrome: bool, viewport_width: f32) -> Self {
        if !is_touch_chrome {
            return Self::Desktop;
        }
        let dense_slot_w_dp = if viewport_width.is_finite() && viewport_width < 360.0 {
            44.0
        } else {
            ANDROID_MIN_TOUCH_TARGET_DP
        };
        Self::Touch {
            min_target_dp: ANDROID_MIN_TOUCH_TARGET_DP,
            dense_slot_w_dp,
        }
    }

    /// Returns `true` when Android `48 dp` touch-target sizing is active.
    #[must_use]
    pub const fn is_touch(self) -> bool {
        matches!(self, Self::Touch { .. })
    }

    /// Minimum interactive target height (dp) when in touch mode, or `None` on desktop.
    #[must_use]
    pub const fn min_target_dp(self) -> Option<f32> {
        match self {
            Self::Desktop => None,
            Self::Touch { min_target_dp, .. } => Some(min_target_dp),
        }
    }

    /// Per-slot horizontal width (dp) for dense 6–8 button strips in touch mode, or `None` on desktop.
    #[must_use]
    pub const fn dense_slot_w_dp(self) -> Option<f32> {
        match self {
            Self::Desktop => None,
            Self::Touch {
                dense_slot_w_dp, ..
            } => Some(dense_slot_w_dp),
        }
    }
}

/// Computes the chrome touch-target scale multiplier from touch capability and display DPI scale.
#[must_use]
pub fn compute_chrome_touch_scale(is_touch_chrome: bool, display_scale_factor: f32) -> f32 {
    if !is_touch_chrome || !display_scale_factor.is_finite() || display_scale_factor <= 1.0 {
        return 1.0;
    }
    (1.0 + 0.12 * (display_scale_factor - 1.0)).clamp(1.0, MAX_CHROME_TOUCH_SCALE)
}

/// Placement mode of a left or right sidebar panel for the current viewport size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidebarPlacement {
    /// Sidebar docks beside the center document workspace inside `main_row`.
    Docked,
    /// Sidebar projects as a slide-over overlay sheet above a tap-to-dismiss scrim backdrop.
    OverlaySheet,
}

/// Chrome density tier controlling titlebar captions and status-bar metric detail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChromeTier {
    /// Wide desktop (`width >= 860 px`): full captions and complete status metrics.
    Full,
    /// Medium tablet/narrow desktop (`560..860 px`): condensed status metrics.
    Medium,
    /// Compact mobile (`< 560 px`): icon-only titlebar controls and concise status metrics.
    Compact,
}

/// Which side's overlay drawer sits foremost when both panels are open in `OverlaySheet` mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OverlayDrawerSide {
    #[default]
    Left,
    Right,
}

/// Sanitizes an incoming OS/browser window size to finite values above the safety floor.
#[must_use]
pub fn clamp_window_size(raw: Size) -> Size {
    let w = if raw.width.is_finite() {
        raw.width.max(MIN_WINDOW_WIDTH_PX)
    } else {
        DEFAULT_WINDOW_SIZE.width
    };
    let h = if raw.height.is_finite() {
        raw.height.max(MIN_WINDOW_HEIGHT_PX)
    } else {
        DEFAULT_WINDOW_SIZE.height
    };
    Size::new(w, h)
}

/// Authoritative responsive layout projection derived purely from live window dimensions and
/// open-panel booleans (never mutating persisted settings or workspace split trees).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResponsiveMetrics {
    pub window_size: Size,
    pub chrome_tier: ChromeTier,
    pub left_sidebar_placement: SidebarPlacement,
    pub right_sidebar_placement: SidebarPlacement,
    pub overlay_sidebar_width: f32,
    pub center_editor_width: f32,
    pub touch_scale: f32,
    pub touch_density: ChromeTouchDensity,
}

impl ResponsiveMetrics {
    /// Computes responsive layout metrics from `(window_size, left_open, right_open)` at `1.0x`
    /// display scale with pointer input.
    #[must_use]
    pub fn from_window(window_size: Size, left_open: bool, right_open: bool) -> Self {
        Self::from_window_with_scale(
            window_size,
            left_open,
            right_open,
            ChromeInputMode::Pointer,
            1.0,
        )
    }

    /// Computes responsive layout metrics including DPI-aware touch chrome scaling.
    #[must_use]
    pub fn from_window_with_scale(
        window_size: Size,
        left_open: bool,
        right_open: bool,
        input_mode: ChromeInputMode,
        display_scale_factor: f32,
    ) -> Self {
        let clamped = clamp_window_size(window_size);
        let width = clamped.width;
        let is_phone = width < 480.0 || clamped.height < 520.0;
        let is_touch_chrome = is_phone || matches!(input_mode, ChromeInputMode::Touch);
        let touch_scale = compute_chrome_touch_scale(is_touch_chrome, display_scale_factor);
        let touch_density = ChromeTouchDensity::from_chrome(is_touch_chrome, width);

        let chrome_tier = if is_phone || width < 560.0 {
            ChromeTier::Compact
        } else if width >= 860.0 {
            ChromeTier::Full
        } else {
            ChromeTier::Medium
        };

        let (left_sidebar_placement, right_sidebar_placement) = if is_phone || width < 760.0 {
            (
                SidebarPlacement::OverlaySheet,
                SidebarPlacement::OverlaySheet,
            )
        } else if width >= 1040.0 {
            (SidebarPlacement::Docked, SidebarPlacement::Docked)
        } else if left_open && right_open {
            (SidebarPlacement::Docked, SidebarPlacement::OverlaySheet)
        } else {
            (SidebarPlacement::Docked, SidebarPlacement::Docked)
        };

        let overlay_sidebar_width = (width - 28.0).clamp(248.0, DOCKED_RIGHT_SIDEBAR_WIDTH_PX);
        let docked_left = if left_open && left_sidebar_placement == SidebarPlacement::Docked {
            DOCKED_LEFT_SIDEBAR_WIDTH_PX
        } else {
            0.0
        };
        let docked_right = if right_open && right_sidebar_placement == SidebarPlacement::Docked {
            DOCKED_RIGHT_SIDEBAR_WIDTH_PX
        } else {
            0.0
        };
        let center_editor_width = (width - docked_left - docked_right).max(240.0);

        Self {
            window_size: clamped,
            chrome_tier,
            left_sidebar_placement,
            right_sidebar_placement,
            overlay_sidebar_width,
            center_editor_width,
            touch_scale,
            touch_density,
        }
    }

    /// Returns `true` when window width is below the compact titlebar/padding threshold (`< 680 px`).
    #[must_use]
    pub const fn is_compact_width(&self) -> bool {
        self.window_size.width < 680.0
    }

    /// Returns `true` when the center editor titlebar should switch to compact controls
    /// (either because `window_size.width < 680 px` or because docked sidebars narrowed
    /// `center_editor_width` below `560 px`, while preserving full desktop controls at
    /// `1280x800` with both sidebars open where `center_editor_width >= 616 px`).
    #[must_use]
    pub const fn is_compact_center_titlebar(&self) -> bool {
        self.is_compact_width() || self.is_phone_layout() || self.center_editor_width < 560.0
    }

    /// Returns `true` when the center editor column (`center_editor_width`) is below `480 px`.
    #[must_use]
    pub const fn is_narrow_center_titlebar(&self) -> bool {
        self.center_editor_width < 480.0
    }

    /// Returns `true` when window width is in the phone range (`< 480 px`).
    #[must_use]
    pub const fn is_phone_width(&self) -> bool {
        self.window_size.width < 480.0
    }

    /// Returns `true` when window height is constrained (such as phone landscape `< 520 px`).
    #[must_use]
    pub const fn is_short_height(&self) -> bool {
        self.window_size.height < 520.0
    }

    /// Returns `true` when the viewport uses the phone layout (narrow width or short height).
    #[must_use]
    pub const fn is_phone_layout(&self) -> bool {
        self.is_phone_width() || self.is_short_height()
    }

    /// Returns `true` when creating new pane splits and split drop zones is allowed.
    #[must_use]
    pub const fn allows_pane_splitting(&self) -> bool {
        !self.is_phone_layout()
    }

    /// Returns `true` when the primary chrome bar anchors at the bottom for reachability.
    #[must_use]
    pub const fn uses_bottom_bar(&self) -> bool {
        self.is_phone_layout()
    }

    /// Returns `true` when `SplitAxis::Vertical` panes stack vertically (`width < 640 px`).
    #[must_use]
    pub const fn stack_vertical_splits(&self) -> bool {
        self.window_size.width < 640.0
    }

    /// Returns `true` when Settings switches its category rail to a top horizontal pill strip.
    #[must_use]
    pub const fn settings_compact_nav(&self) -> bool {
        self.window_size.width < 640.0 || self.window_size.height < 480.0
    }

    /// Returns `true` when File/Block menu submenus expand inline instead of side-by-side.
    #[must_use]
    pub const fn inline_menu_submenus(&self) -> bool {
        self.window_size.width < 540.0
    }

    /// Returns `true` when outer desktop sheet padding applies around the workspace card.
    #[must_use]
    pub const fn use_desktop_sheet_padding(&self) -> bool {
        !self.is_compact_width()
    }

    /// Returns the logical primary bar height (`56 dp` in touch mode to host `48 dp` targets,
    /// `44 px` on compact desktop widths, `40 px` on desktop).
    #[must_use]
    pub const fn titlebar_height(&self) -> f32 {
        if self.touch_density.is_touch() {
            56.0
        } else if self.is_compact_width() {
            44.0
        } else {
            40.0
        }
    }

    /// Clamps a modal dialog's `(ideal_w, ideal_h)` to fit cleanly inside the live window bounds.
    ///
    /// Preserves exact `(740.0, 636.0)` for Settings whenever `width >= 756 && height >= 652`.
    #[must_use]
    pub fn clamp_modal_size(&self, ideal_w: f32, ideal_h: f32) -> (f32, f32) {
        let max_w = ideal_w.max(1.0).min(self.window_size.width);
        let min_w = 248.0_f32.min(max_w);
        let w = (self.window_size.width - 16.0).clamp(min_w, max_w);

        let max_h = ideal_h.max(1.0).min(self.window_size.height);
        let min_h = 180.0_f32.min(max_h);
        let h = (self.window_size.height - 16.0).clamp(min_h, max_h);
        (w, h)
    }

    /// Clamps a popover or menu width to fit cleanly inside the live window width with 8 px margins.
    #[must_use]
    pub fn clamp_popover_width(&self, ideal_w: f32) -> f32 {
        let max_w = ideal_w.max(1.0).min(self.window_size.width);
        (self.window_size.width - 16.0).max(1.0).min(max_w)
    }

    /// Clamps a popover or menu maximum height given vertical chrome clearance.
    #[must_use]
    pub fn clamp_popover_height(&self, ideal_h: f32, reserved_vertical_px: f32) -> f32 {
        let avail = (self.window_size.height - reserved_vertical_px)
            .max(120.0)
            .min(self.window_size.height);
        ideal_h.max(1.0).min(avail)
    }

    /// Returns inner padding (logical px) for modal dialogs (compact on phone or short landscape).
    #[must_use]
    pub const fn modal_padding(&self) -> u16 {
        if self.is_phone_layout() {
            12
        } else {
            20
        }
    }

    /// Returns the logical width (px) for the Settings typography font specimen preview.
    #[must_use]
    pub fn font_preview_width_px(&self) -> u32 {
        let (modal_w, _) = self.clamp_modal_size(740.0, 636.0);
        let content_w = if self.settings_compact_nav() {
            modal_w - 28.0
        } else {
            modal_w - 190.0 - 41.0
        };
        let clamped = (content_w - 4.0)
            .clamp(200.0, crate::kit::FONT_PREVIEW_WIDTH_PX as f32)
            .min(self.window_size.width);
        clamped.round() as u32
    }
}
