//! Surface styles, hairline dividers, semantic badges, and multi-topic form sections.

use super::{
    active_touch_density, is_dark_palette, rgba, rgba_alpha, touch_pad, ui_font_mono_bold,
    ui_font_semibold,
};
use crate::theme::ThemePalette;
use iced::widget::{column, container, row, space, text};
use iced::{Alignment, Background, Border, Color, Element, Length, Shadow, Vector};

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

/// Elevated floating popover or modal card surface with border and theme-aware drop shadow.
pub fn elevated_popover_surface(p: ThemePalette) -> container::Style {
    let shadow_alpha = if is_dark_palette(p) { 0.42 } else { 0.14 };
    container::Style {
        background: Some(Background::Color(rgba(p.paper))),
        border: Border {
            color: rgba(p.border),
            width: 1.0,
            radius: 10.0.into(),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, shadow_alpha),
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

/// Soft borderless fill for the active tab pill in the unified top bar.
pub fn active_tab_pill_bg(p: ThemePalette) -> Color {
    rgba_alpha(p.ink, if is_dark_palette(p) { 0.085 } else { 0.055 })
}

/// Geometry and accent configuration for a floating rail card hosting concentric borderless pills.
#[derive(Debug, Clone, Copy)]
pub struct PillCardSpec {
    pub accent: [f32; 4],
    pub alpha: f32,
    pub outer_radius: f32,
    pub inset_px: u16,
}

impl PillCardSpec {
    /// Exact concentric corner radius (`outer_radius - inset_px`) for inner pills inside this card.
    #[must_use]
    pub fn inner_radius(self) -> f32 {
        (self.outer_radius - f32::from(self.inset_px)).max(0.0)
    }
}

/// Floating pill rail card with uniform inset padding, translucent chrome background, accent
/// hairline border, and theme-aware shadow. Pairs with [`super::concentric_pill_button_style`].
pub fn pill_card<'a, Message: 'a>(
    content: impl Into<Element<'a, Message>>,
    spec: PillCardSpec,
    p: ThemePalette,
) -> Element<'a, Message> {
    let alpha = spec.alpha.clamp(0.0, 1.0);
    let bg = rgba_alpha(p.chrome_bg, 0.96 * alpha);
    let border = rgba_alpha(spec.accent, 0.45 * alpha);
    let shadow_alpha = if is_dark_palette(p) { 0.34 } else { 0.10 } * alpha;
    container(content)
        .padding(spec.inset_px)
        .style(move |_| container::Style {
            background: Some(Background::Color(bg)),
            border: Border {
                color: border,
                width: 1.0,
                radius: spec.outer_radius.into(),
            },
            shadow: Shadow {
                color: Color::from_rgba(0.0, 0.0, 0.0, shadow_alpha),
                offset: Vector::new(0.0, 2.0),
                blur_radius: 10.0,
            },
            ..container::Style::default()
        })
        .into()
}

/// Configuration for a physical keycap badge rendered inside command rails and shortcut strips.
#[derive(Debug, Clone, Copy)]
pub struct KeycapBadgeSpec {
    pub accent: [f32; 4],
    pub alpha: f32,
    pub font_size: f32,
    pub height: f32,
    pub square_width: f32,
    pub radius: f32,
    /// When `true`, fills the keycap solid with `accent` and WCAG-contrasting inverted glyph ink
    /// to signify an active toggle or last-used command without adding an extra nested highlight box.
    pub inverted: bool,
}

/// Crisp bold-monospace keycap badge (`square_width x height` for single-ASCII keys, padded for
/// wider symbols like `⌫`) with resting tinted and solid-inverted states.
pub fn keycap_badge<'a, Message: 'a>(
    cap: &'static str,
    spec: KeycapBadgeSpec,
    p: ThemePalette,
) -> Element<'a, Message> {
    let alpha = spec.alpha.clamp(0.0, 1.0);
    let opaque_accent = [spec.accent[0], spec.accent[1], spec.accent[2], 1.0];
    let fg = if spec.inverted {
        rgba_alpha(p.contrasting_ink(opaque_accent), alpha)
    } else {
        rgba_alpha(spec.accent, alpha)
    };
    let bg = if spec.inverted {
        rgba_alpha(spec.accent, alpha)
    } else {
        rgba_alpha(spec.accent, 0.15 * alpha)
    };
    let border_col = if spec.inverted {
        rgba_alpha(spec.accent, alpha)
    } else {
        rgba_alpha(spec.accent, 0.36 * alpha)
    };
    let badge = container(
        text(cap)
            .size(spec.font_size)
            .line_height(1.1)
            .font(ui_font_mono_bold())
            .color(fg),
    )
    .height(Length::Fixed(spec.height))
    .center_y(Length::Fixed(spec.height))
    .style(move |_| container::Style {
        background: Some(Background::Color(bg)),
        border: Border {
            color: border_col,
            width: 1.0,
            radius: spec.radius.into(),
        },
        ..container::Style::default()
    });
    if cap.is_ascii() && cap.len() == 1 {
        badge
            .width(Length::Fixed(spec.square_width))
            .center_x(Length::Fixed(spec.square_width))
            .into()
    } else {
        badge.padding([0, 6]).into()
    }
}

// =========================================================================
// Semantic badges & status indicators
// =========================================================================

/// Rounded leading badge box shared by block pickers and `PopoverDropdown` rows.
pub fn picker_badge_box<'a, Message: 'a>(
    badge: &str,
    highlighted: bool,
    badge_color: Option<[f32; 4]>,
    p: ThemePalette,
) -> Element<'a, Message> {
    let badge_bg = if highlighted { p.selection } else { p.chrome_bg };
    let fg = badge_color.unwrap_or(if highlighted { p.accent } else { p.muted_ink });
    let is_touch = active_touch_density().is_touch();
    let w = if is_touch { 44.0 } else { 36.0 };
    container(
        text(badge.to_owned())
            .size(if is_touch { 12.0 } else { 10.0 })
            .wrapping(text::Wrapping::None)
            .color(rgba(fg)),
    )
    .width(Length::Fixed(w))
    .center_x(Length::Fixed(w))
    .padding(touch_pad([2, 3]))
    .style(move |_| rounded_surface(badge_bg, 4.0.into()))
    .into()
}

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
    let is_touch = active_touch_density().is_touch();
    container(
        text(format_compact_badge_count(count))
            .size(if is_touch { 11.5 } else { 9.5 })
            .wrapping(text::Wrapping::None)
            .color(fg),
    )
    .padding(touch_pad([1, 5]))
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
// Multi-topic page sections & grouped cards
// =========================================================================

/// Noticeable 13 px semibold topic heading for multi-topic pages and dialogs.
pub fn section_title<'a, Message: 'a>(title: &'a str, p: ThemePalette) -> Element<'a, Message> {
    text(title)
        .size(13.0)
        .font(ui_font_semibold())
        .color(rgba(p.ink))
        .into()
}

/// Pairs a noticeable [`section_title`] heading with its grouped content below.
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
