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

use crate::icons;
use crate::popover_dropdown::{PopoverDropdown, PopoverOption, PopoverTriggerConfig};
use crate::theme::ThemePalette;
use iced::widget::{
    Id, button, checkbox, column, container, mouse_area, opaque, row, space, stack, text,
    text_editor, text_input,
};
use iced::{Alignment, Background, Border, Color, Element, Font, Length, Shadow, Vector};
use std::borrow::Borrow;
use std::sync::OnceLock;

static UI_FONT_FAMILY: OnceLock<&'static str> = OnceLock::new();
static CODE_FONT_FAMILY: OnceLock<&'static str> = OnceLock::new();

/// Registers Folio's bundled UI sans-serif (`Inter Variable`) and monospace (`iA Writer Mono`)
/// family names once at startup so styled UI text widgets never fall back to host `Font::DEFAULT`
/// or `Font::MONOSPACE` aliases that may be absent on minimal Linux systems.
pub fn register_ui_fonts(ui_family: &'static str, code_family: &'static str) {
    let _ = UI_FONT_FAMILY.set(ui_family);
    let _ = CODE_FONT_FAMILY.set(code_family);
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

// =========================================================================
// Color & contrast helpers
// =========================================================================

/// Converts an sRGB `[r, g, b, a]` palette color into an Iced [`Color`].
pub fn rgba(c: [f32; 4]) -> Color {
    Color::from_rgba(c[0], c[1], c[2], c[3])
}

/// Converts an sRGB `[r, g, b, a]` palette color with its alpha scaled by `alpha`.
pub fn rgba_alpha(c: [f32; 4], alpha: f32) -> Color {
    Color::from_rgba(c[0], c[1], c[2], c[3] * alpha)
}

/// Returns `true` when the active theme uses a dark paper surface (such as Dark Ink or OLED Black).
pub fn is_dark_palette(p: ThemePalette) -> bool {
    p.is_dark()
}

/// Returns a high-contrast foreground color suitable for text drawn over `p.accent`.
///
/// Guarantees readable primary buttons across light, sepia, and dark themes.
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
fn solid_hover_color(base: [f32; 4], p: ThemePalette) -> Color {
    let scale = if is_dark_palette(p) { 1.12 } else { 0.88 };
    Color::from_rgba(
        (base[0] * scale).clamp(0.0, 1.0),
        (base[1] * scale).clamp(0.0, 1.0),
        (base[2] * scale).clamp(0.0, 1.0),
        base[3],
    )
}

/// Returns a subtle hover/pressed variant of `p.accent`.
fn accent_hover_color(p: ThemePalette) -> Color {
    solid_hover_color(p.accent, p)
}

/// Interactive button/dropdown surface that lifts cleanly off `p.chrome_bg` across all themes.
fn control_button_bg(p: ThemePalette, hovered: bool) -> Color {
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
fn control_button_border(p: ThemePalette) -> Color {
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

// =========================================================================
// Surfaces & dividers
// =========================================================================

/// Flat unbordered background surface.
pub fn flat_surface(bg: [f32; 4]) -> container::Style {
    container::Style {
        background: Some(Background::Color(rgba(bg))),
        ..container::Style::default()
    }
}

/// Flat unbordered surface with per-corner border radius.
pub fn rounded_surface(bg: [f32; 4], radius: iced::border::Radius) -> container::Style {
    container::Style {
        background: Some(Background::Color(rgba(bg))),
        border: Border {
            radius,
            ..Border::default()
        },
        ..container::Style::default()
    }
}

/// Subtle tonal lift for flat hairline-separated sections (such as the focused
/// match/issue action band) without adding a nested card border.
pub fn tinted_band_surface(p: ThemePalette) -> container::Style {
    let alpha = if is_dark_palette(p) { 0.48 } else { 0.52 };
    container::Style {
        background: Some(Background::Color(rgba_alpha(p.paper, alpha))),
        ..container::Style::default()
    }
}

/// Bordered paper sheet surface for standalone cards and the document map.
pub fn bordered_card_surface(p: ThemePalette) -> container::Style {
    container::Style {
        background: Some(Background::Color(rgba(p.paper))),
        border: Border {
            color: rgba(p.border),
            width: 1.0,
            radius: 6.0.into(),
        },
        ..container::Style::default()
    }
}

/// Elevated floating popover or modal card surface with border and drop shadow.
pub fn elevated_popover_surface(p: ThemePalette) -> container::Style {
    container::Style {
        background: Some(Background::Color(rgba(p.paper))),
        border: Border {
            color: rgba(p.border),
            width: 1.0,
            radius: 10.0.into(),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.14),
            offset: Vector::new(0.0, 8.0),
            blur_radius: 24.0,
        },
        ..container::Style::default()
    }
}

/// Dimmed backdrop scrim clipped to the window's rounded outer corners.
pub fn modal_scrim_surface(alpha: f32, outer_radius: f32) -> container::Style {
    container::Style {
        background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, alpha))),
        border: Border {
            radius: outer_radius.into(),
            ..Border::default()
        },
        ..container::Style::default()
    }
}

/// Centers a modal `card` over a clickable dimmed backdrop scrim.
pub fn modal_dialog<'a, Message: Clone + 'a>(
    card: impl Into<Element<'a, Message>>,
    outer_radius: f32,
    scrim_alpha: f32,
    on_dismiss: Message,
) -> Element<'a, Message> {
    let backdrop = mouse_area(
        container(space::horizontal())
            .width(Length::Fill)
            .height(Length::Fill)
            .style(move |_| modal_scrim_surface(scrim_alpha, outer_radius)),
    )
    .on_press(on_dismiss);

    let centered = container(opaque(card))
        .width(Length::Fill)
        .height(Length::Fill)
        .center_x(Length::Fill)
        .center_y(Length::Fill);

    stack![backdrop, centered].into()
}

/// Full-width 1 px horizontal hairline divider.
pub fn hairline_h<'a, Message: 'a>(border_col: [f32; 4]) -> Element<'a, Message> {
    container(space::horizontal())
        .width(Length::Fill)
        .height(Length::Fixed(1.0))
        .style(move |_| flat_surface(border_col))
        .into()
}

/// Full-height 1 px vertical hairline divider.
pub fn hairline_v<'a, Message: 'a>(border_col: [f32; 4]) -> Element<'a, Message> {
    container(space::vertical())
        .width(Length::Fixed(1.0))
        .height(Length::Fill)
        .style(move |_| flat_surface(border_col))
        .into()
}

/// Whisper-faint 1 px horizontal seam for quiet chrome and split-pane edges.
pub fn faint_seam_h<'a, Message: 'a>(p: ThemePalette) -> Element<'a, Message> {
    let col = rgba_alpha(p.ink, 0.06);
    container(space::horizontal())
        .width(Length::Fill)
        .height(Length::Fixed(1.0))
        .style(move |_| container::Style {
            background: Some(Background::Color(col)),
            ..container::Style::default()
        })
        .into()
}

/// Whisper-faint 1 px vertical seam between adjacent split panes.
pub fn faint_seam_v<'a, Message: 'a>(p: ThemePalette) -> Element<'a, Message> {
    let col = rgba_alpha(p.ink, 0.06);
    container(space::vertical())
        .width(Length::Fixed(1.0))
        .height(Length::Fill)
        .style(move |_| container::Style {
            background: Some(Background::Color(col)),
            ..container::Style::default()
        })
        .into()
}

/// Soft borderless fill for the active tab pill in the unified top bar.
pub fn active_tab_pill_bg(p: ThemePalette) -> Color {
    rgba_alpha(p.ink, if is_dark_palette(p) { 0.085 } else { 0.055 })
}

/// Short 16 px vertical separator for toolbar button groups.
pub fn subtle_v_sep<'a, Message: 'a>(border_col: [f32; 4]) -> Element<'a, Message> {
    container(space::vertical())
        .width(Length::Fixed(1.0))
        .height(Length::Fixed(16.0))
        .style(move |_| flat_surface(border_col))
        .into()
}

// =========================================================================
// Closed semantic button grammar
// =========================================================================

fn button_style_for_status(
    active: bool,
    status: button::Status,
    p: ThemePalette,
    inactive_text: [f32; 4],
    border: Border,
) -> button::Style {
    if matches!(status, button::Status::Disabled) {
        return button::Style {
            background: None,
            text_color: rgba(p.dimmed_ink),
            border,
            ..button::Style::default()
        };
    }
    let bg = if active {
        Some(Background::Color(rgba(p.selection)))
    } else if matches!(status, button::Status::Hovered | button::Status::Pressed) {
        Some(Background::Color(rgba(p.code_bg)))
    } else {
        None
    };
    button::Style {
        background: bg,
        text_color: rgba(if active { p.accent } else { inactive_text }),
        border,
        ..button::Style::default()
    }
}

/// Solid high-contrast primary action button (one per decision surface, such as
/// `Replace`, `Fix`, `Save changes`, or `Connect`).
pub fn primary_button_style(status: button::Status, p: ThemePalette) -> button::Style {
    if matches!(status, button::Status::Disabled) {
        return button::Style {
            background: Some(Background::Color(rgba_alpha(p.accent, 0.35))),
            text_color: rgba(p.dimmed_ink),
            border: Border {
                color: rgba(p.border),
                width: 1.0,
                radius: 6.0.into(),
            },
            ..button::Style::default()
        };
    }
    let fg = on_accent_color(p);
    let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
    let fill = if hovered {
        accent_hover_color(p)
    } else {
        rgba(p.accent)
    };
    button::Style {
        background: Some(Background::Color(fill)),
        text_color: fg,
        border: Border {
            color: fill,
            width: 1.0,
            radius: 6.0.into(),
        },
        ..button::Style::default()
    }
}

pub fn primary_button<'a, Message: Clone + 'a>(
    label: impl Into<String>,
    on_press: Message,
    p: ThemePalette,
) -> Element<'a, Message> {
    let fg = on_accent_color(p);
    button(
        text(label.into())
            .size(11.5)
            .wrapping(text::Wrapping::None)
            .color(fg),
    )
    .padding([5, 11])
    .style(move |_, status| primary_button_style(status, p))
    .on_press(on_press)
    .into()
}

/// Destructive solid red primary button derived from `p.spell_error` with accessible light
/// foreground text and a crisp focus ring when `focused == true` (for pre-selected confirmation).
pub fn danger_primary_button<'a, Message: Clone + 'a>(
    label: impl Into<String>,
    on_press: Message,
    focused: bool,
    p: ThemePalette,
) -> Element<'a, Message> {
    let opaque_danger = [p.spell_error[0], p.spell_error[1], p.spell_error[2], 1.0];
    let fg = rgba(p.contrasting_ink(opaque_danger));
    button(
        text(label.into())
            .size(11.5)
            .wrapping(text::Wrapping::None)
            .color(fg),
    )
    .padding([4, 10])
    .style(move |_, status| {
        if matches!(status, button::Status::Disabled) {
            return button::Style {
                background: Some(Background::Color(rgba_alpha(opaque_danger, 0.35))),
                text_color: rgba(p.dimmed_ink),
                border: Border {
                    color: rgba(p.border),
                    width: 1.0,
                    radius: 6.0.into(),
                },
                ..button::Style::default()
            };
        }
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        let fill = if hovered {
            solid_hover_color(opaque_danger, p)
        } else {
            rgba(opaque_danger)
        };
        let ring_color = if focused {
            if is_dark_palette(p) {
                Color::WHITE
            } else {
                rgba(p.ink)
            }
        } else {
            fill
        };
        button::Style {
            background: Some(Background::Color(fill)),
            text_color: fg,
            border: Border {
                color: ring_color,
                width: if focused { 2.0 } else { 1.0 },
                radius: 6.0.into(),
            },
            ..button::Style::default()
        }
    })
    .on_press(on_press)
    .into()
}

/// Bordered paper secondary action button (such as `Replace All`, `Fix All`,
/// `Pause`, `Cancel`, or alternate spelling suggestions).
pub fn secondary_button<'a, Message: Clone + 'a>(
    label: impl Into<String>,
    on_press: Message,
    p: ThemePalette,
) -> Element<'a, Message> {
    button(
        text(label.into())
            .size(11.5)
            .wrapping(text::Wrapping::None)
            .color(rgba(p.ink)),
    )
    .padding([4, 10])
    .style(move |_, status| secondary_button_style(status, p))
    .on_press(on_press)
    .into()
}

/// Secondary button style shared by text buttons, icon-plus-label actions, and
/// compact stepper buttons.
pub fn secondary_button_style(status: button::Status, p: ThemePalette) -> button::Style {
    if matches!(status, button::Status::Disabled) {
        return button::Style {
            background: Some(Background::Color(rgba(p.chrome_bg))),
            text_color: rgba(p.dimmed_ink),
            border: Border {
                color: rgba(p.border),
                width: 1.0,
                radius: 6.0.into(),
            },
            ..button::Style::default()
        };
    }
    let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
    button::Style {
        background: Some(Background::Color(control_button_bg(p, hovered))),
        text_color: rgba(p.ink),
        border: Border {
            color: control_button_border(p),
            width: 1.0,
            radius: 6.0.into(),
        },
        ..button::Style::default()
    }
}

/// Bordered paper secondary button pairing a leading Lucide/brand icon with a label.
pub fn icon_label_button<'a, Message: Clone + 'a>(
    svg_bytes: &'static [u8],
    label: impl Into<String>,
    on_press: Message,
    p: ThemePalette,
) -> Element<'a, Message> {
    button(
        row![
            icons::icon_svg(svg_bytes, 14.0, rgba(p.accent)),
            text(label.into())
                .size(11.5)
                .wrapping(text::Wrapping::None)
                .color(rgba(p.ink)),
        ]
        .spacing(7)
        .align_y(Alignment::Center),
    )
    .padding([5, 11])
    .style(move |_, status| secondary_button_style(status, p))
    .on_press(on_press)
    .into()
}

/// Quiet low-emphasis button for secondary inline actions (`Ignore`, `Add`, `Reset`,
/// `Jump`, `Enrich`, `Edit`, `Close`).
pub fn subtle_button<'a, Message: Clone + 'a>(
    label: impl Into<String>,
    on_press: Message,
    p: ThemePalette,
) -> Element<'a, Message> {
    subtle_button_focused(label, on_press, false, p)
}

/// Variant of [`subtle_button`] that draws a crisp `p.accent` focus ring when `focused == true`.
pub fn subtle_button_focused<'a, Message: Clone + 'a>(
    label: impl Into<String>,
    on_press: Message,
    focused: bool,
    p: ThemePalette,
) -> Element<'a, Message> {
    button(
        text(label.into())
            .size(11.0)
            .wrapping(text::Wrapping::None)
            .color(rgba(if focused { p.ink } else { p.muted_ink })),
    )
    .padding([3, 7])
    .style(move |_, status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        button::Style {
            background: Some(Background::Color(if hovered || focused {
                rgba(p.code_bg)
            } else {
                rgba_alpha(p.code_bg, 0.55)
            })),
            text_color: rgba(if hovered || focused { p.ink } else { p.muted_ink }),
            border: Border {
                color: if focused {
                    rgba(p.accent)
                } else {
                    Color::TRANSPARENT
                },
                width: if focused { 1.5 } else { 0.0 },
                radius: 5.0.into(),
            },
            ..button::Style::default()
        }
    })
    .on_press(on_press)
    .into()
}

/// Soft accent-tinted chip button for highlighted recommendations and resettable
/// status pills (such as the top spelling suggestion or `1 ignored · Clear`).
pub fn accent_chip<'a, Message: Clone + 'a>(
    label: impl Into<String>,
    on_press: Message,
    p: ThemePalette,
) -> Element<'a, Message> {
    button(
        text(label.into())
            .size(11.0)
            .wrapping(text::Wrapping::None)
            .color(rgba(p.accent)),
    )
    .padding([4, 9])
    .style(move |_, status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        button::Style {
            background: Some(Background::Color(rgba(p.selection))),
            text_color: rgba(p.accent),
            border: Border {
                color: rgba_alpha(p.accent, if hovered { 0.70 } else { 0.35 }),
                width: 1.0,
                radius: 6.0.into(),
            },
            ..button::Style::default()
        }
    })
    .on_press(on_press)
    .into()
}

/// Style for borderless toolbar and chrome toggles that light up with a soft `p.selection` fill.
pub fn chrome_toggle_style(active: bool, status: button::Status, p: ThemePalette) -> button::Style {
    button_style_for_status(
        active,
        status,
        p,
        p.muted_ink,
        Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 6.0.into(),
        },
    )
}

/// Borderless style for tab and picker toggles with soft `p.selection` tint when active.
pub fn tab_toggle_style(active: bool, status: button::Status, p: ThemePalette) -> button::Style {
    if matches!(status, button::Status::Disabled) {
        return button::Style {
            background: Some(Background::Color(rgba(p.chrome_bg))),
            text_color: rgba(p.dimmed_ink),
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 6.0.into(),
            },
            ..button::Style::default()
        };
    }
    let bg = if active {
        rgba(p.selection)
    } else if matches!(status, button::Status::Hovered | button::Status::Pressed) {
        rgba(p.code_bg)
    } else {
        rgba(p.chrome_bg)
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: rgba(if active { p.accent } else { p.ink }),
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 6.0.into(),
        },
        ..button::Style::default()
    }
}

/// Compact chrome icon button used in the titlebar, sidebar headers, and modal headers.
pub fn icon_button<'a, Message: Clone + 'a>(
    svg_bytes: &'static [u8],
    size: f32,
    active: bool,
    on_press: Message,
    p: ThemePalette,
) -> Element<'a, Message> {
    let icon_col = rgba(if active { p.accent } else { p.muted_ink });
    button(icons::icon_svg(svg_bytes, size, icon_col))
        .padding([6, 7])
        .style(move |_, status| chrome_toggle_style(active, status, p))
        .on_press(on_press)
        .into()
}

/// Compact bordered 24x24 icon button used by match steppers and numeric steppers.
///
/// Uses an even 14 px icon size inside the 24 px square so `(24 - 14) / 2 = 5 px`
/// lands on an exact integer coordinate and avoids WGSL round-to-even nearest-neighbor
/// decimation of 1 px strokes.
pub fn icon_step_button<'a, Message: Clone + 'a>(
    svg_bytes: &'static [u8],
    on_press: Message,
    p: ThemePalette,
) -> Element<'a, Message> {
    button(
        container(icons::icon_svg(svg_bytes, 14.0, rgba(p.ink)))
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill)
            .center_y(Length::Fill),
    )
    .width(Length::Fixed(24.0))
    .height(Length::Fixed(24.0))
    .padding(0)
    .style(move |_, status| secondary_button_style(status, p))
    .on_press(on_press)
    .into()
}

/// Transparent button style carrying only foreground text color.
pub fn ghost_button_style(text_col: [f32; 4]) -> button::Style {
    button::Style {
        background: None,
        text_color: rgba(text_col),
        border: Border::default(),
        ..button::Style::default()
    }
}

/// Full-width hoverable row style used in File menus, context menus, Outline, and pickers.
pub fn menu_row_style(status: button::Status, p: ThemePalette) -> button::Style {
    let disabled = matches!(status, button::Status::Disabled);
    let bg = match status {
        button::Status::Hovered | button::Status::Pressed => {
            Some(Background::Color(rgba(p.code_bg)))
        }
        _ => None,
    };
    button::Style {
        background: bg,
        text_color: rgba(if disabled { p.dimmed_ink } else { p.ink }),
        border: Border {
            radius: 6.0.into(),
            ..Border::default()
        },
        ..button::Style::default()
    }
}

/// Configuration for one standard right-click or dropdown menu action row.
pub struct MenuActionRowSpec<'a, 'b, Message> {
    pub id: Option<&'static str>,
    pub leading: Option<Element<'a, Message>>,
    pub label: &'b str,
    pub trailing: &'b str,
    pub text_color: Option<[f32; 4]>,
    pub on_press: Option<Message>,
    pub on_hover: Option<Message>,
}

/// Standard full-width menu action row shared by File menu, Block Menu, and Context Menu.
///
/// When `on_hover` is set, pointer entry emits it (for example to close a sibling submenu).
pub fn menu_action_row<'a, 'b, Message: Clone + 'a>(
    spec: MenuActionRowSpec<'a, 'b, Message>,
    p: ThemePalette,
) -> Element<'a, Message> {
    let enabled = spec.on_press.is_some();
    let fg = if enabled {
        spec.text_color.unwrap_or(p.ink)
    } else {
        p.dimmed_ink
    };
    let mut inner = row![].spacing(8).align_y(Alignment::Center);
    if let Some(leading) = spec.leading {
        inner = inner.push(leading);
    }
    inner = inner
        .push(text(spec.label.to_owned()).size(12.0).color(rgba(fg)))
        .push(space::horizontal());
    if !spec.trailing.is_empty() {
        inner = inner.push(
            text(spec.trailing.to_owned())
                .size(10.5)
                .color(rgba(p.muted_ink)),
        );
    }
    let mut btn = button(inner)
        .width(Length::Fill)
        .padding([5, 10])
        .style(move |_, status| {
            if enabled {
                menu_row_style(status, p)
            } else {
                ghost_button_style(p.dimmed_ink)
            }
        });
    if let Some(msg) = spec.on_press {
        btn = btn.on_press(msg);
    }
    let elem: Element<'a, Message> = if let Some(hover_msg) = spec.on_hover {
        mouse_area(btn).on_enter(hover_msg).into()
    } else {
        btn.into()
    };
    if let Some(id) = spec.id {
        with_id(id, elem)
    } else {
        elem
    }
}

/// Configuration for one hover-open submenu trigger row inside a dropdown menu.
pub struct MenuSubmenuRowSpec<'a, Message> {
    pub id: Option<&'static str>,
    pub leading: Option<Element<'a, Message>>,
    pub label: &'a str,
    pub trailing: &'a str,
    pub active: bool,
    pub on_hover: Message,
    pub on_press: Message,
}

/// Full-width dropdown submenu row shared by File menu, Block Menu, and Context Menu.
///
/// Opens its submenu immediately on pointer hover (`mouse_area::on_enter`) while also
/// supporting direct click activation.
pub fn menu_submenu_row<'a, Message: Clone + 'a>(
    spec: MenuSubmenuRowSpec<'a, Message>,
    p: ThemePalette,
) -> Element<'a, Message> {
    let active = spec.active;
    let fg = rgba(if active { p.accent } else { p.ink });
    let chev_col = rgba(if active { p.accent } else { p.muted_ink });
    let mut inner = row![].spacing(8).align_y(Alignment::Center);
    if let Some(leading) = spec.leading {
        inner = inner.push(leading);
    }
    inner = inner
        .push(text(spec.label).size(12.0).color(fg))
        .push(space::horizontal());
    if !spec.trailing.is_empty() {
        inner = inner.push(text(spec.trailing).size(10.5).color(rgba(p.muted_ink)));
    }
    inner = inner.push(icons::icon_svg(icons::CHEVRON_RIGHT_SVG, 13.0, chev_col));
    let btn = button(inner)
        .width(Length::Fill)
        .padding([5, 10])
        .style(move |_, status| {
            if active {
                tab_toggle_style(true, status, p)
            } else {
                menu_row_style(status, p)
            }
        })
        .on_press(spec.on_press);
    let elem: Element<'a, Message> = mouse_area(btn).on_enter(spec.on_hover).into();
    if let Some(id) = spec.id {
        with_id(id, elem)
    } else {
        elem
    }
}

/// Settings sidebar navigation item style (borderless rounded pill with selection tint).
pub fn nav_item_style(active: bool, status: button::Status, p: ThemePalette) -> button::Style {
    button_style_for_status(
        active,
        status,
        p,
        p.ink,
        Border {
            radius: 7.0.into(),
            ..Border::default()
        },
    )
}

// =========================================================================
// Compound controls
// =========================================================================

/// One segment or compact flag toggle inside [`segmented_control`] or [`toggle_chip_group`].
pub struct SegmentOption<'a, Message> {
    pub label: &'a str,
    pub active: bool,
    pub on_press: Message,
    pub id: Option<&'static str>,
}

fn segment_track_container<'a, Message: 'a>(
    content: impl Into<Element<'a, Message>>,
    fill_width: bool,
    p: ThemePalette,
) -> Element<'a, Message> {
    let width = if fill_width {
        Length::Fill
    } else {
        Length::Shrink
    };
    container(content)
        .width(width)
        .padding(2)
        .style(move |_| container::Style {
            background: Some(Background::Color(rgba(p.code_bg))),
            border: Border {
                color: rgba(p.border),
                width: 1.0,
                radius: 7.0.into(),
            },
            ..container::Style::default()
        })
        .into()
}

#[derive(Clone, Copy)]
enum TrackStyle {
    Mode { fill_width: bool },
    FlagChips,
}

fn build_track_segments<'a, Message: Clone + 'a>(
    options: impl IntoIterator<Item = SegmentOption<'a, Message>>,
    style: TrackStyle,
    p: ThemePalette,
) -> Element<'a, Message> {
    let fill_width = matches!(style, TrackStyle::Mode { fill_width: true });
    let accent_active = matches!(style, TrackStyle::FlagChips);
    let mut track_row = row![].spacing(2).align_y(Alignment::Center);
    for opt in options {
        let active = opt.active;
        let fg = if active && accent_active {
            p.accent
        } else if active {
            p.ink
        } else {
            p.muted_ink
        };
        let label = text(opt.label)
            .size(if accent_active { 11.0 } else { 11.5 })
            .wrapping(text::Wrapping::None)
            .color(rgba(fg));
        let inner: Element<'a, Message> = if fill_width {
            container(label)
                .width(Length::Fill)
                .center_x(Length::Fill)
                .into()
        } else {
            label.into()
        };
        let pad: [u16; 2] = if accent_active { [4, 7] } else { [4, 10] };
        let mut btn = button(inner)
            .padding(pad)
            .style(move |_, status| {
                let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
                let bg = if active {
                    Some(Background::Color(rgba(p.paper)))
                } else if hovered {
                    Some(Background::Color(rgba_alpha(p.paper, 0.55)))
                } else {
                    None
                };
                button::Style {
                    background: bg,
                    text_color: rgba(fg),
                    border: Border {
                        color: if active {
                            rgba_alpha(p.border, 0.85)
                        } else {
                            Color::TRANSPARENT
                        },
                        width: if active { 1.0 } else { 0.0 },
                        radius: 5.0.into(),
                    },
                    ..button::Style::default()
                }
            })
            .on_press(opt.on_press);
        if fill_width {
            btn = btn.width(Length::Fill);
        }
        let item: Element<'a, Message> = if let Some(id_str) = opt.id {
            let mut wrapped = container(btn).id(Id::new(id_str));
            if fill_width {
                wrapped = wrapped.width(Length::Fill);
            }
            wrapped.into()
        } else {
            btn.into()
        };
        track_row = track_row.push(item);
    }
    segment_track_container(track_row, fill_width, p)
}

/// Recessed segmented control track for mutually exclusive mode switches
/// (such as Search `Find | Replace` and Library `All | History | Bookmarks`).
pub fn segmented_control<'a, Message: Clone + 'a>(
    options: impl IntoIterator<Item = SegmentOption<'a, Message>>,
    fill_width: bool,
    p: ThemePalette,
) -> Element<'a, Message> {
    build_track_segments(options, TrackStyle::Mode { fill_width }, p)
}

/// Compact recessed toggle group for independent query flags (such as `.*` and `Aa`),
/// highlighting active options with `p.paper` fill and `p.accent` ink.
pub fn toggle_chip_group<'a, Message: Clone + 'a>(
    options: impl IntoIterator<Item = SegmentOption<'a, Message>>,
    p: ThemePalette,
) -> Element<'a, Message> {
    build_track_segments(options, TrackStyle::FlagChips, p)
}

/// Numeric value stepper (`-` `value` `+`) built on [`icon_step_button`].
pub fn value_stepper<'a, Message: Clone + 'a>(
    value: impl Into<String>,
    on_dec: Message,
    on_inc: Message,
    p: ThemePalette,
) -> Element<'a, Message> {
    row![
        icon_step_button(icons::MINUS_SVG, on_dec, p),
        text(value.into())
            .size(12.0)
            .color(rgba(p.ink))
            .width(Length::Fill)
            .align_x(Alignment::Center),
        icon_step_button(icons::PLUS_SVG, on_inc, p),
    ]
    .spacing(4)
    .align_y(Alignment::Center)
    .into()
}

/// Shared compact chevron stepper (`^ 1 / 4 v`) with stable widget IDs
/// `match-step-prev` and `match-step-next`.
pub fn match_stepper<'a, Message: Clone + 'a>(
    current_1based: usize,
    total: usize,
    on_prev: Message,
    on_next: Message,
    p: ThemePalette,
) -> Element<'a, Message> {
    match_stepper_with_ids(
        (current_1based, total),
        (on_prev, on_next),
        ("match-step-prev", "match-step-next"),
        p,
    )
}

/// Shared compact chevron stepper with caller-supplied stable semantic widget IDs `(prev_id, next_id)`.
pub fn match_stepper_with_ids<'a, Message: Clone + 'a>(
    counts: (usize, usize),
    actions: (Message, Message),
    ids: (&'static str, &'static str),
    p: ThemePalette,
) -> Element<'a, Message> {
    let (current_1based, total) = counts;
    let (on_prev, on_next) = actions;
    let (prev_id, next_id) = ids;
    row![
        with_id(prev_id, icon_step_button(icons::CHEVRON_UP_SVG, on_prev, p)),
        container(
            text(format!("{current_1based} / {total}"))
                .size(12.0)
                .wrapping(text::Wrapping::None)
                .color(rgba(p.ink)),
        )
        .padding([0, 6]),
        with_id(next_id, icon_step_button(icons::CHEVRON_DOWN_SVG, on_next, p)),
    ]
    .spacing(2)
    .align_y(Alignment::Center)
    .into()
}

// =========================================================================
// Form inputs & native controls
// =========================================================================

/// Pre-styled Folio single-line text input; callers may chain `.id(...)` or `.on_submit(...)`.
pub fn text_field<'a, Message: Clone + 'a>(
    placeholder: &'a str,
    value: &'a str,
    on_input: impl Fn(String) -> Message + 'a,
    p: ThemePalette,
) -> text_input::TextInput<'a, Message> {
    text_input(placeholder, value)
        .on_input(on_input)
        .size(12.5)
        .padding([6, 9])
        .style(move |_, status| text_input_style(status, p))
}

/// Standard Folio text input style with focus ring on `p.accent` and SC 1.4.11 resting border.
pub fn text_input_style(status: text_input::Status, p: ThemePalette) -> text_input::Style {
    let disabled = matches!(status, text_input::Status::Disabled);
    let border_col = match status {
        text_input::Status::Focused { .. } => rgba(p.accent),
        text_input::Status::Disabled => rgba(p.border),
        _ => rgba(p.control_border()),
    };
    text_input::Style {
        background: Background::Color(rgba(if disabled { p.chrome_bg } else { p.paper })),
        border: Border {
            color: border_col,
            width: 1.0,
            radius: 6.0.into(),
        },
        icon: rgba(if disabled { p.dimmed_ink } else { p.muted_ink }),
        placeholder: rgba(if disabled { p.dimmed_ink } else { p.muted_ink }),
        value: rgba(if disabled { p.dimmed_ink } else { p.ink }),
        selection: rgba(p.selection),
    }
}

/// Standard Folio multi-line text editor style matching [`text_input_style`].
pub fn text_editor_style(status: text_editor::Status, p: ThemePalette) -> text_editor::Style {
    let disabled = matches!(status, text_editor::Status::Disabled);
    let border_col = match status {
        text_editor::Status::Focused { .. } => rgba(p.accent),
        text_editor::Status::Disabled => rgba(p.border),
        _ => rgba(p.control_border()),
    };
    text_editor::Style {
        background: Background::Color(rgba(if disabled { p.chrome_bg } else { p.paper })),
        border: Border {
            color: border_col,
            width: 1.0,
            radius: 6.0.into(),
        },
        placeholder: rgba(if disabled { p.dimmed_ink } else { p.muted_ink }),
        value: rgba(if disabled { p.dimmed_ink } else { p.ink }),
        selection: rgba(p.selection),
    }
}

/// Pre-styled full-width Folio button-turns-into-dropdown control.
///
/// The closed trigger reads as an interactive secondary button with a trailing `▾` chevron;
/// clicking it morphs in place into an elevated popover card (`p.paper`, `p.border`, drop
/// shadow) headed by the active label and `▴` in `p.accent`.
pub fn dropdown<'a, T, L, V, Message>(
    options: L,
    selected: Option<V>,
    on_selected: impl Fn(T) -> Message + 'a,
    p: ThemePalette,
) -> PopoverDropdown<'a, T, Message>
where
    T: ToString + PartialEq + Clone + 'a,
    L: Borrow<[T]> + 'a,
    V: Borrow<T> + 'a,
    Message: Clone + 'a,
{
    let sel_ref = selected.as_ref().map(Borrow::borrow);
    let label = sel_ref
        .map(ToString::to_string)
        .unwrap_or_else(|| "Select…".to_owned());
    let items: Vec<PopoverOption<T>> = options
        .borrow()
        .iter()
        .map(|opt| {
            let is_sel = sel_ref.is_some_and(|s| s == opt);
            PopoverOption::plain(opt.clone(), opt.to_string(), is_sel)
        })
        .collect();
    PopoverDropdown::new(PopoverTriggerConfig::control(label), items, on_selected, p)
}

/// Standard Folio dropdown trigger style matching [`secondary_button_style`] so
/// dropdowns read as interactive button controls rather than flat chrome boxes.
pub fn dropdown_trigger_style(status: button::Status, p: ThemePalette) -> button::Style {
    if matches!(status, button::Status::Disabled) {
        return secondary_button_style(status, p);
    }
    let active = matches!(status, button::Status::Hovered | button::Status::Pressed);
    let border_col = if active {
        rgba(p.accent)
    } else {
        control_button_border(p)
    };
    button::Style {
        background: Some(Background::Color(control_button_bg(p, active))),
        text_color: rgba(p.ink),
        border: Border {
            color: border_col,
            width: 1.0,
            radius: 6.0.into(),
        },
        ..button::Style::default()
    }
}

/// Elevated floating card surface shared by [`PopoverDropdown`] and block export menus.
pub fn popover_card_style(p: ThemePalette) -> container::Style {
    container::Style {
        background: Some(Background::Color(rgba(p.paper))),
        border: Border {
            color: rgba(p.border),
            width: 1.0,
            radius: 8.0.into(),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.22),
            offset: Vector::new(0.0, 6.0),
            blur_radius: 18.0,
        },
        ..container::Style::default()
    }
}

/// Pre-styled Folio checkbox with consistent 15 px indicator and 12 px label.
pub fn checkbox_option<'a, Message: 'a>(
    checked: bool,
    label: impl Into<String>,
    on_toggle: impl Fn(bool) -> Message + 'a,
    p: ThemePalette,
) -> checkbox::Checkbox<'a, Message> {
    checkbox(checked)
        .label(label.into())
        .on_toggle(on_toggle)
        .size(15.0)
        .spacing(7)
        .text_size(12.0)
        .style(move |_, status| checkbox_style(status, p))
}

/// Standard Folio checkbox style.
pub fn checkbox_style(status: checkbox::Status, p: ThemePalette) -> checkbox::Style {
    let (is_checked, hovered, disabled) = match status {
        checkbox::Status::Active { is_checked } => (is_checked, false, false),
        checkbox::Status::Hovered { is_checked } => (is_checked, true, false),
        checkbox::Status::Disabled { is_checked } => (is_checked, false, true),
    };
    checkbox::Style {
        background: Background::Color(if disabled {
            rgba_alpha(if is_checked { p.accent } else { p.chrome_bg }, 0.45)
        } else if is_checked {
            rgba(p.accent)
        } else if hovered {
            rgba(p.chrome_bg)
        } else {
            rgba(p.paper)
        }),
        icon_color: if disabled {
            rgba(p.dimmed_ink)
        } else {
            on_accent_color(p)
        },
        border: Border {
            color: if disabled {
                rgba(p.border)
            } else if is_checked || hovered {
                rgba(p.accent)
            } else {
                rgba(p.control_border())
            },
            width: 1.25,
            radius: 4.0.into(),
        },
        text_color: Some(rgba(if disabled { p.dimmed_ink } else { p.ink })),
    }
}

// =========================================================================
// Semantic badges & status indicators
// =========================================================================

/// Inline rounded token badge for highlighting a matched string or misspelled word.
pub fn token_badge<'a, Message: 'a>(
    label: impl Into<String>,
    bg: Color,
    fg: Color,
) -> Element<'a, Message> {
    container(
        text(label.into())
            .size(12.0)
            .wrapping(text::Wrapping::None)
            .color(fg),
    )
    .padding([2, 7])
    .style(move |_| container::Style {
        background: Some(Background::Color(bg)),
        border: Border {
            radius: 4.0.into(),
            ..Border::default()
        },
        ..container::Style::default()
    })
    .into()
}

/// Formats badge counts compactly so 6- or 7-digit counts never clip inside narrow tab pills.
pub fn format_compact_badge_count(count: usize) -> String {
    if count < 10_000 {
        format!("{count}")
    } else if count < 1_000_000 {
        format!("{}k", count / 1_000)
    } else {
        format!("{:.1}M", (count as f64) / 1_000_000.0)
    }
}

/// Compact pill count badge used on Inspector tabs and the Outline header.
///
/// Automatically computes a WCAG AA foreground ink from `bg` via `p.contrasting_ink` so
/// callers cannot accidentally render low-contrast text on bright amber or coral pills.
pub fn count_badge<'a, Message: 'a>(
    count: usize,
    bg: [f32; 4],
    p: ThemePalette,
    border: Option<[f32; 4]>,
) -> Element<'a, Message> {
    let fg = rgba(p.contrasting_ink(bg));
    container(
        text(format_compact_badge_count(count))
            .size(9.5)
            .wrapping(text::Wrapping::None)
            .color(fg),
    )
    .padding([1, 5])
    .style(move |_| container::Style {
        background: Some(Background::Color(rgba(bg))),
        border: Border {
            color: border.map_or(Color::TRANSPARENT, rgba),
            width: if border.is_some() { 1.0 } else { 0.0 },
            radius: 8.0.into(),
        },
        ..container::Style::default()
    })
    .into()
}

/// Small 7 px circular live status indicator dot.
pub fn status_dot<'a, Message: 'a>(color: Color) -> Element<'a, Message> {
    container(space::horizontal())
        .width(Length::Fixed(7.0))
        .height(Length::Fixed(7.0))
        .style(move |_| container::Style {
            background: Some(Background::Color(color)),
            border: Border {
                radius: 4.0.into(),
                ..Border::default()
            },
            ..container::Style::default()
        })
        .into()
}

// =========================================================================
// Multi-topic page sections & grouped cards (for dialogs and long forms,
// NOT embedded utility side panels)
// =========================================================================

/// Noticeable 13 px semibold topic heading for multi-topic pages and dialogs.
///
/// Use on standalone pages that cover several unrelated topics (such as Settings tabs
/// or multi-group forms). Do not use in dense embedded utility sidebars.
pub fn section_title<'a, Message: 'a>(title: &'a str, p: ThemePalette) -> Element<'a, Message> {
    text(title)
        .size(13.0)
        .font(ui_font_semibold())
        .color(rgba(p.ink))
        .into()
}

/// Pairs a noticeable [`section_title`] heading with its grouped content below
/// (a [`grouped_card`] or a cohesive compound widget such as the Font specimen card).
pub fn topic_section<'a, Message: 'a>(
    title: &'a str,
    body: impl Into<Element<'a, Message>>,
    p: ThemePalette,
) -> Element<'a, Message> {
    column![section_title(title, p), body.into()]
        .spacing(7)
        .width(Length::Fill)
        .into()
}

/// Rounded preference or form group card (`p.chrome_bg` with `1 px` border) that
/// pads each row and separates rows with edge-to-edge hairlines.
///
/// Use inside [`topic_section`] on standalone pages and dialogs; avoid in dense
/// embedded sidebars where flat hairlines keep chrome embedded.
pub fn grouped_card<'a, Message: 'a>(
    rows: Vec<Element<'a, Message>>,
    p: ThemePalette,
) -> Element<'a, Message> {
    let total = rows.len();
    let mut col = column![];
    for (idx, item) in rows.into_iter().enumerate() {
        col = col.push(container(item).padding([10, 12]).width(Length::Fill));
        if idx + 1 < total {
            col = col.push(hairline_h(p.border));
        }
    }
    container(col)
        .width(Length::Fill)
        .style(move |_| container::Style {
            background: Some(Background::Color(rgba(p.chrome_bg))),
            border: Border {
                color: rgba(p.border),
                width: 1.0,
                radius: 8.0.into(),
            },
            ..container::Style::default()
        })
        .into()
}

/// Horizontal two-column preference row: 12 px ink label on the left, control on the right.
pub fn labeled_row<'a, Message: 'a>(
    label: &'a str,
    control: impl Into<Element<'a, Message>>,
    p: ThemePalette,
) -> Element<'a, Message> {
    row![
        text(label).size(12.0).color(rgba(p.ink)),
        space::horizontal(),
        control.into(),
    ]
    .spacing(12)
    .align_y(Alignment::Center)
    .into()
}

/// Vertical stacked form field: 10.5 px muted caption positioned 4 px above its control.
pub fn labeled_field<'a, Message: 'a>(
    label: &'a str,
    control: impl Into<Element<'a, Message>>,
    p: ThemePalette,
) -> Element<'a, Message> {
    column![
        text(label).size(10.5).color(rgba(p.muted_ink)),
        control.into(),
    ]
    .spacing(4)
    .into()
}

/// Compact rounded progress track shared by Session Timer, Search Replace All, and Spell Fix All.
pub fn progress_bar<'a, Message: 'a>(
    ratio: f32,
    width_px: f32,
    height_px: f32,
    p: ThemePalette,
) -> Element<'a, Message> {
    let clamped = ratio.clamp(0.0, 1.0);
    let fill_w = (width_px * clamped).round();
    let fill_el = container(space::horizontal())
        .width(Length::Fixed(fill_w))
        .height(Length::Fixed(height_px))
        .style(move |_| container::Style {
            background: Some(Background::Color(rgba(p.accent))),
            border: Border {
                radius: (height_px * 0.5).into(),
                ..Border::default()
            },
            ..container::Style::default()
        });
    container(fill_el)
        .width(Length::Fixed(width_px))
        .height(Length::Fixed(height_px))
        .style(move |_| container::Style {
            background: Some(Background::Color(rgba_alpha(p.border, 0.75))),
            border: Border {
                radius: (height_px * 0.5).into(),
                ..Border::default()
            },
            ..container::Style::default()
        })
        .into()
}
