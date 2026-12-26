//! Folio UI widget kit: thin, consistent Iced wrappers enforcing one shared visual
//! grammar across sidebars, toolbars, settings, popovers, and modals.
//!
//! All controls derive their surfaces, borders, hover states, and WCAG-checked text
//! contrast directly from [`ThemePalette`] so views express semantic role (primary,
//! secondary, subtle, segmented control, match stepper) instead of hand-styling raw
//! Iced widgets.
//!
//! ## Two-surface layout mindset
//!
//! Every surface in Folio uses one of two explicit layout archetypes:
//!
//! 1. **Embedded utility panel** (Right Inspector drawers, Left Outline, Titlebar,
//!    floating menus): dense, embedded, utilitarian chrome for ONE coherent workflow
//!    alongside the manuscript. Separate zones with edge-to-edge [`hairline_h`] dividers
//!    and [`tinted_band_surface`] rather than topic headings or nested grouped cards.
//! 2. **Multi-topic page or form** (Settings tabs, Citation Editor, multi-section dialogs):
//!    standalone pages containing several distinct topics or attribute groups. Split
//!    topics with [`topic_section`] (13 px semibold heading) and group related rows
//!    inside [`grouped_card`] with [`labeled_row`] or [`labeled_field`].
//!
//! See `docs/ui-kit.md` for the full component catalog and decision rules.

mod bubbles;
mod buttons;
mod forms;
mod surfaces;

pub use bubbles::{
    BLOCK_BUBBLE_COPY_ID, BLOCK_BUBBLE_CUT_ID, BLOCK_BUBBLE_DELETE_ID,
    BLOCK_BUBBLE_PASTE_BELOW_ID, BLOCK_BUBBLE_PASTE_INLINE_ID, BUBBLE_ICON_BTN_H_PX,
    BUBBLE_ICON_BTN_W_PX, BUBBLE_ICON_SIZE_PX, BlockActionBubbleSpec, BlockBubbleFootprint,
    BlockBubblePasteAction, BlockBubblePasteFootprint, BlockBubbleSelectionActions,
    BubbleClipboardGroup, BubbleClipboardPaste, FLOATING_BUBBLE_HEIGHT_PX, block_action_bubble,
    block_action_bubble_size, bubble_divider, bubble_divider_width, bubble_icon_btn_h,
    bubble_icon_btn_w, bubble_icon_button, bubble_icon_size, bubble_paste_blocks_button,
    bubble_svg_button, floating_action_bubble, floating_bubble_height,
    floating_bubble_horizontal_chrome, paste_blocks_badge_label, paste_blocks_button_width,
    push_bubble_clipboard_buttons,
};

pub use buttons::{
    ChromeIconButtonSpec, ChromeMenuButtonSpec, ChromePrimaryButtonSpec, ConcentricPillState,
    ConcentricPillStyleSpec, MenuActionRowSpec, MenuDisclosureRowSpec, MenuSelectableRowSpec,
    MenuSubmenuRowSpec, MenuSubtitleRowSpec, SidebarTabButtonSpec, accent_chip, back_nav_button,
    chrome_icon_button, chrome_icon_footprint_w, chrome_menu_button, chrome_primary_button,
    chrome_toggle_style, concentric_pill_button_style, danger_primary_button,
    floating_disclosure_trigger, ghost_button_style, icon_button, icon_label_button,
    icon_step_button, menu_action_row, menu_back_row, menu_disclosure_row, menu_dot_indicator,
    menu_empty_hint, menu_icon_action_row, menu_icon_submenu_row, menu_row_style,
    menu_selectable_row, menu_submenu_row, menu_subtitle_row, nav_item_style, picker_tile_button,
    primary_button, primary_button_style, right_pill_segment_style, secondary_button,
    secondary_button_style, sidebar_tab_button, subtle_button, subtle_button_focused,
    tab_toggle_style,
};
pub use forms::{
    SegmentOption, checkbox_option, checkbox_style, dropdown, dropdown_trigger_style,
    match_stepper, match_stepper_with_ids, segmented_control, text_editor_style, text_field,
    text_input_style, toggle_chip_group, value_stepper,
};
pub use surfaces::{
    KeycapBadgeSpec, PillCardSpec, active_tab_pill_bg, bordered_card_surface, count_badge,
    elevated_popover_surface, faint_seam_h, flat_surface, format_compact_badge_count, grouped_card,
    hairline_h, hairline_v, keycap_badge, labeled_field, labeled_row, modal_scrim_surface,
    picker_badge_box, pill_card, progress_bar, rounded_surface, section_title, status_dot,
    tinted_band_surface, token_badge, topic_section,
};

use crate::theme::ThemePalette;
use iced::widget::{Id, container};
use iced::{Color, Element, Font};
use std::cell::Cell;
use std::sync::OnceLock;

/// Shared logical width (px) for the Settings Font Preview specimen viewport.
pub const FONT_PREVIEW_WIDTH_PX: u32 = 505;
/// Shared minimum logical height (px) for the Settings Font Preview specimen viewport.
pub const FONT_PREVIEW_HEIGHT_PX: u32 = 136;
/// Shared minimum viewport edge margin (px) for floating popovers and menus.
pub const POPOVER_MARGIN_PX: f32 = 8.0;
/// Shared maximum logical width (px) for the Insert Block / Turn Into picker card on desktop.
pub const BLOCK_PICKER_MAX_WIDTH_PX: f32 = 316.0;

/// Touch-aware maximum logical width (px) for Insert Block, Turn Into, and Slash picker cards.
#[must_use]
pub fn block_picker_max_width() -> f32 {
    if active_touch_density().is_touch() {
        384.0
    } else {
        BLOCK_PICKER_MAX_WIDTH_PX
    }
}

/// Touch-aware logical width (px) for floating menus and submenu cards.
///
/// Desktop keeps `desktop_px` unchanged; touch density scales card width proportionally to
/// touch typography so scaled menu rows and trailing format tags stay single-line. Callers
/// still clamp the returned width to the live viewport with `ResponsiveMetrics::clamp_popover_width`.
#[must_use]
pub fn menu_card_width(desktop_px: f32) -> f32 {
    if active_touch_density().is_touch() {
        (desktop_px * 1.22).round()
    } else {
        desktop_px
    }
}

/// Touch-aware maximum logical height (px) for scrollable floating menus and submenus.
///
/// Desktop keeps `desktop_px` unchanged; touch density expands the vertical budget to match
/// taller `48 dp` rows before viewport clamping.
#[must_use]
pub fn menu_card_max_height(desktop_px: f32) -> f32 {
    if active_touch_density().is_touch() {
        (desktop_px * 1.45).round()
    } else {
        desktop_px
    }
}

/// Vertical pitch (px) of one standard menu row plus inter-row spacing under the active density.
#[must_use]
pub fn menu_row_pitch_px() -> f32 {
    touch_min_h().map_or(28.0, |h| h + 2.0)
}

/// Vertical top offset (px) that aligns a side-by-side submenu card with a trigger row sitting
/// below `rows_above` menu rows and `hairlines_above` horizontal dividers.
#[must_use]
pub fn menu_side_submenu_offset_px(rows_above: usize, hairlines_above: usize) -> f32 {
    (rows_above as f32) * menu_row_pitch_px() + (hairlines_above as f32) * 9.0
}

thread_local! {
    static ACTIVE_TOUCH_DENSITY: Cell<crate::responsive::ChromeTouchDensity> =
        const { Cell::new(crate::responsive::ChromeTouchDensity::Desktop) };
}

struct TouchDensityGuard {
    prev: crate::responsive::ChromeTouchDensity,
}

impl Drop for TouchDensityGuard {
    fn drop(&mut self) {
        ACTIVE_TOUCH_DENSITY.with(|cell| cell.set(self.prev));
    }
}

/// Evaluates `build` with `density` installed as the thread-local UI-kit touch density,
/// restoring the previous density automatically on return or panic unwind.
///
/// Called once at the root of `FolioApp::view` so `kit` components enforce Android `48 dp`
/// minimum touch targets internally without requiring usage code to pass sizing arguments.
pub fn with_touch_density<R>(
    density: crate::responsive::ChromeTouchDensity,
    build: impl FnOnce() -> R,
) -> R {
    let prev = ACTIVE_TOUCH_DENSITY.with(|cell| cell.replace(density));
    let _guard = TouchDensityGuard { prev };
    build()
}

/// Returns the active thread-local UI-kit touch density (`Desktop` outside [`with_touch_density`]).
#[must_use]
pub fn active_touch_density() -> crate::responsive::ChromeTouchDensity {
    ACTIVE_TOUCH_DENSITY.with(Cell::get)
}

#[must_use]
pub(crate) fn touch_min_h() -> Option<f32> {
    active_touch_density().min_target_dp()
}

#[must_use]
pub(crate) fn touch_dense_w() -> Option<f32> {
    active_touch_density().dense_slot_w_dp()
}

#[must_use]
pub(crate) fn touch_text_px(base: f32) -> f32 {
    if active_touch_density().is_touch() {
        (base * 1.22).round().max(13.5)
    } else {
        base
    }
}

#[must_use]
pub(crate) fn touch_icon_px(base: f32) -> f32 {
    if active_touch_density().is_touch() {
        (base * 1.35).round().clamp(18.0, 22.0)
    } else {
        base
    }
}

#[must_use]
pub(crate) fn touch_pad(base: [u16; 2]) -> [u16; 2] {
    if active_touch_density().is_touch() {
        [
            (f32::from(base[0]) * 1.35).round() as u16,
            (f32::from(base[1]) * 1.35).round() as u16,
        ]
    } else {
        base
    }
}

#[must_use]
pub(crate) fn touch_u32(base: u32) -> u32 {
    if active_touch_density().is_touch() {
        (base as f32 * 1.25).round() as u32
    } else {
        base
    }
}

static UI_FONT_FAMILY: OnceLock<&'static str> = OnceLock::new();
static CODE_FONT_FAMILY: OnceLock<&'static str> = OnceLock::new();

/// Registers Folio's bundled UI sans-serif family (`Inter Variable`) independently.
pub fn register_ui_font(ui_family: &'static str) {
    let _ = UI_FONT_FAMILY.set(ui_family);
}

/// Registers Folio's bundled UI monospace family (`iA Writer Mono`) independently.
pub fn register_code_font(code_family: &'static str) {
    let _ = CODE_FONT_FAMILY.set(code_family);
}

/// Registers both Folio's bundled UI sans-serif and monospace family names at startup.
pub fn register_ui_fonts(ui_family: &'static str, code_family: &'static str) {
    register_ui_font(ui_family);
    register_code_font(code_family);
}

/// Primary bundled UI sans-serif font (`Inter Variable`), falling back to `Font::DEFAULT`.
#[must_use]
pub fn ui_font() -> Font {
    UI_FONT_FAMILY
        .get()
        .copied()
        .map(Font::with_name)
        .unwrap_or(Font::DEFAULT)
}

/// Medium-weight bundled UI sans-serif font.
#[must_use]
pub fn ui_font_medium() -> Font {
    Font {
        weight: iced::font::Weight::Medium,
        ..ui_font()
    }
}

/// Semibold bundled UI sans-serif font.
#[must_use]
pub fn ui_font_semibold() -> Font {
    Font {
        weight: iced::font::Weight::Semibold,
        ..ui_font()
    }
}

/// Bold bundled UI sans-serif font.
#[must_use]
pub fn ui_font_bold() -> Font {
    Font {
        weight: iced::font::Weight::Bold,
        ..ui_font()
    }
}

/// Italic bundled UI sans-serif font.
#[must_use]
pub fn ui_font_italic() -> Font {
    Font {
        style: iced::font::Style::Italic,
        ..ui_font()
    }
}

/// Bundled upright UI monospace font (`iA Writer Mono`), falling back to `Font::MONOSPACE`.
#[must_use]
pub fn ui_font_mono() -> Font {
    CODE_FONT_FAMILY
        .get()
        .copied()
        .map(Font::with_name)
        .unwrap_or(Font::MONOSPACE)
}

/// Bold bundled UI monospace font for high-legibility keycap badges.
#[must_use]
pub fn ui_font_mono_bold() -> Font {
    Font {
        weight: iced::font::Weight::Bold,
        ..ui_font_mono()
    }
}

// =========================================================================
// Color & contrast helpers
// =========================================================================

/// Converts an sRGB `[r, g, b, a]` palette color into an Iced [`Color`].
pub fn rgba(c: [f32; 4]) -> Color {
    Color::from_rgba(c[0], c[1], c[2], c[3])
}

/// Converts an sRGB `[r, g, b, a]` palette color with its alpha scaled by `alpha` and
/// clamped to `[0.0, 1.0]`.
pub fn rgba_alpha(c: [f32; 4], alpha: f32) -> Color {
    Color::from_rgba(c[0], c[1], c[2], (c[3] * alpha).clamp(0.0, 1.0))
}

/// Returns `true` when the active theme uses a dark paper surface (such as Dark Ink or OLED Black).
pub fn is_dark_palette(p: ThemePalette) -> bool {
    p.is_dark()
}

/// Returns a high-contrast foreground color suitable for text drawn over `p.accent`.
///
/// Guarantees readable primary buttons across Paper Light, Warm Sepia, Dark Ink, and OLED Black.
pub fn on_accent_color(p: ThemePalette) -> Color {
    rgba(p.contrasting_ink(p.accent))
}

/// Returns the background tint for an inline misspelled-word token pill with
/// readable contrast against `p.spell_error` across all themes.
pub fn spell_badge_bg(p: ThemePalette) -> Color {
    let alpha = if is_dark_palette(p) { 0.40 } else { 0.65 };
    rgba_alpha(p.spell_focus_bg, alpha)
}

/// Returns a subtle hover/pressed variant of a solid fill color.
pub(super) fn solid_hover_color(base: [f32; 4], p: ThemePalette) -> Color {
    let scale = if is_dark_palette(p) { 1.12 } else { 0.88 };
    Color::from_rgba(
        (base[0] * scale).clamp(0.0, 1.0),
        (base[1] * scale).clamp(0.0, 1.0),
        (base[2] * scale).clamp(0.0, 1.0),
        base[3],
    )
}

/// Returns a subtle hover/pressed variant of `p.accent`.
pub(super) fn accent_hover_color(p: ThemePalette) -> Color {
    solid_hover_color(p.accent, p)
}

/// Interactive button/dropdown surface that lifts cleanly off `p.chrome_bg` across all themes.
pub(super) fn control_button_bg(p: ThemePalette, hovered: bool) -> Color {
    if is_dark_palette(p) {
        let lift = if hovered { 0.054 } else { 0.022 };
        Color::from_rgba(
            (p.code_bg[0] + lift).clamp(0.0, 1.0),
            (p.code_bg[1] + lift).clamp(0.0, 1.0),
            (p.code_bg[2] + lift * 1.1).clamp(0.0, 1.0),
            1.0,
        )
    } else if hovered {
        rgba(p.code_bg)
    } else {
        rgba(p.paper)
    }
}

/// Crisp physical outline for secondary buttons and dropdown triggers meeting SC 1.4.11 (`>= 3.0:1`).
pub(super) fn control_button_border(p: ThemePalette) -> Color {
    rgba(p.control_border())
}

/// Readable chevron affordance color for dropdown triggers.
pub fn dropdown_handle_color_for(p: ThemePalette, active: bool) -> Color {
    if active {
        return rgba(p.accent);
    }
    let t = 0.55_f32;
    Color::from_rgba(
        p.muted_ink[0] + (p.ink[0] - p.muted_ink[0]) * t,
        p.muted_ink[1] + (p.ink[1] - p.muted_ink[1]) * t,
        p.muted_ink[2] + (p.ink[2] - p.muted_ink[2]) * t,
        1.0,
    )
}

/// Wraps any element in a container tagged with a stable widget [`Id`].
pub fn with_id<'a, Message: 'a>(
    id: &'static str,
    content: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    container(content).id(Id::new(id)).into()
}

/// Shared crisp typographic icon for Bold, Italic, Underline, and Strikethrough used by both
/// the floating selection toolbar and the WordStar Action Deck.
pub fn inline_format_icon<'a, Message: 'a>(
    kind: folio_core::InlineFormatKind,
    color: [f32; 4],
) -> Element<'a, Message> {
    let sz = if active_touch_density().is_touch() {
        18.0
    } else {
        12.5
    };
    inline_format_icon_sized(kind, color, sz)
}

/// Crisp typographic icon for Bold, Italic, Underline, and Strikethrough scaled proportionally
/// to `size` logical pixels.
pub fn inline_format_icon_sized<'a, Message: 'a>(
    kind: folio_core::InlineFormatKind,
    color: [f32; 4],
    size: f32,
) -> Element<'a, Message> {
    use iced::widget::{column, space, stack, text};
    use iced::{Alignment, Length};

    let size = size.max(8.0);
    let u_size = (size * 0.96).max(8.0);
    let bar_thick = (size * 0.095).max(1.0);
    let box_w = (size * 0.96).max(10.0);
    let box_h = (size * 1.18).max(14.0);

    match kind {
        folio_core::InlineFormatKind::Bold => text("B")
            .size(size)
            .line_height(1.05)
            .font(ui_font_bold())
            .color(rgba(color))
            .into(),
        folio_core::InlineFormatKind::Italic => {
            crate::icons::icon_svg(crate::icons::ITALIC_SVG, size, rgba(color)).into()
        }
        folio_core::InlineFormatKind::Underline => column![
            text("U")
                .size(u_size)
                .line_height(1.0)
                .font(ui_font_semibold())
                .color(rgba(color)),
            container(space::horizontal())
                .width(Length::Fixed(size * 0.72))
                .height(Length::Fixed(bar_thick))
                .style(move |_| flat_surface(color)),
        ]
        .align_x(Alignment::Center)
        .spacing(0)
        .into(),
        folio_core::InlineFormatKind::Strikethrough => stack![
            container(
                text("S")
                    .size(size)
                    .line_height(1.0)
                    .font(ui_font_semibold())
                    .color(rgba(color)),
            )
            .width(Length::Fixed(box_w))
            .height(Length::Fixed(box_h))
            .center_x(Length::Fixed(box_w))
            .center_y(Length::Fixed(box_h)),
            container(
                container(space::horizontal())
                    .width(Length::Fixed(size * 0.82))
                    .height(Length::Fixed(bar_thick.max(1.2)))
                    .style(move |_| flat_surface(color)),
            )
            .width(Length::Fixed(box_w))
            .height(Length::Fixed(box_h))
            .center_x(Length::Fixed(box_w))
            .center_y(Length::Fixed(box_h)),
        ]
        .into(),
    }
}
