//! Closed semantic button grammar, icon controls, and dropdown/context menu rows.

use super::{
    accent_hover_color, control_button_bg, control_button_border, count_badge, is_dark_palette,
    on_accent_color, picker_badge_box, rgba, rgba_alpha, rounded_surface, solid_hover_color,
    touch_dense_w, touch_icon_px, touch_min_h, touch_pad, touch_text_px, touch_u32, with_id,
};
use crate::icons;
use crate::motion_widgets::sidebar_ink_tab_style;
use crate::theme::ThemePalette;
use iced::widget::{Id, button, column, container, mouse_area, row, space, text};
use iced::{Alignment, Background, Border, Color, Element, Length, Shadow, Vector};

const ACTION_BUTTON_PADDING: [u16; 2] = [5, 11];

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

fn action_button_box<'a, Message: 'a>(
    content: impl Into<Element<'a, Message>>,
    desktop_pad: [u16; 2],
    touch_pad_x: u16,
) -> (Element<'a, Message>, [u16; 2], Option<f32>) {
    if let Some(min_h) = touch_min_h() {
        let centered = container(content)
            .height(Length::Fill)
            .center_y(Length::Fill)
            .into();
        (centered, [0, touch_pad_x], Some(min_h))
    } else {
        (content.into(), desktop_pad, None)
    }
}

pub fn primary_button<'a, Message: Clone + 'a>(
    label: impl Into<String>,
    on_press: Message,
    p: ThemePalette,
) -> Element<'a, Message> {
    let fg = on_accent_color(p);
    let (inner, pad, min_h) = action_button_box(
        text(label.into())
            .size(touch_text_px(11.5))
            .wrapping(text::Wrapping::None)
            .color(fg),
        ACTION_BUTTON_PADDING,
        16,
    );
    let mut btn = button(inner)
        .padding(pad)
        .style(move |_, status| primary_button_style(status, p))
        .on_press(on_press);
    if let Some(h) = min_h {
        btn = btn.height(Length::Fixed(h));
    }
    btn.into()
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
    let (inner, pad, min_h) = action_button_box(
        text(label.into())
            .size(touch_text_px(11.5))
            .wrapping(text::Wrapping::None)
            .color(fg),
        ACTION_BUTTON_PADDING,
        16,
    );
    let mut btn = button(inner)
        .padding(pad)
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
        .on_press(on_press);
    if let Some(h) = min_h {
        btn = btn.height(Length::Fixed(h));
    }
    btn.into()
}

/// Bordered paper secondary action button (such as `Replace All`, `Fix All`,
/// `Pause`, `Cancel`, or alternate spelling suggestions).
pub fn secondary_button<'a, Message: Clone + 'a>(
    label: impl Into<String>,
    on_press: Message,
    p: ThemePalette,
) -> Element<'a, Message> {
    let (inner, pad, min_h) = action_button_box(
        text(label.into())
            .size(touch_text_px(11.5))
            .wrapping(text::Wrapping::None)
            .color(rgba(p.ink)),
        ACTION_BUTTON_PADDING,
        16,
    );
    let mut btn = button(inner)
        .padding(pad)
        .style(move |_, status| secondary_button_style(status, p))
        .on_press(on_press);
    if let Some(h) = min_h {
        btn = btn.height(Length::Fixed(h));
    }
    btn.into()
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

/// Right-capped segment button style shared by floating block handle pills (`⋮⋮ | +` and
/// `⋮⋮ | N blocks ▾`).
pub fn right_pill_segment_style(
    status: button::Status,
    p: ThemePalette,
    idle_text: [f32; 4],
    radius_px: f32,
) -> button::Style {
    let active = matches!(status, button::Status::Hovered | button::Status::Pressed);
    button::Style {
        background: active.then(|| Background::Color(rgba(p.selection))),
        text_color: rgba(if active { p.accent } else { idle_text }),
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: iced::border::Radius {
                top_left: 0.0,
                top_right: radius_px,
                bottom_right: radius_px,
                bottom_left: 0.0,
            },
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
    let (inner, pad, min_h) = action_button_box(
        row![
            icons::icon_svg(svg_bytes, touch_icon_px(14.0), rgba(p.accent)),
            text(label.into())
                .size(touch_text_px(11.5))
                .wrapping(text::Wrapping::None)
                .color(rgba(p.ink)),
        ]
        .spacing(touch_u32(7))
        .align_y(Alignment::Center),
        ACTION_BUTTON_PADDING,
        16,
    );
    let mut btn = button(inner)
        .padding(pad)
        .style(move |_, status| secondary_button_style(status, p))
        .on_press(on_press);
    if let Some(h) = min_h {
        btn = btn.height(Length::Fixed(h));
    }
    btn.into()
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
    let (inner, pad, min_h) = action_button_box(
        text(label.into())
            .size(touch_text_px(11.0))
            .wrapping(text::Wrapping::None)
            .color(rgba(if focused { p.ink } else { p.muted_ink })),
        [3, 7],
        14,
    );
    let mut btn = button(inner)
        .padding(pad)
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
        .on_press(on_press);
    if let Some(h) = min_h {
        btn = btn.height(Length::Fixed(h));
    }
    btn.into()
}

/// Soft accent-tinted chip button for highlighted recommendations and resettable
/// status pills (such as the top spelling suggestion or `1 ignored · Clear`).
pub fn accent_chip<'a, Message: Clone + 'a>(
    label: impl Into<String>,
    on_press: Message,
    p: ThemePalette,
) -> Element<'a, Message> {
    let (inner, pad, min_h) = action_button_box(
        text(label.into())
            .size(touch_text_px(11.0))
            .wrapping(text::Wrapping::None)
            .color(rgba(p.accent)),
        [4, 9],
        14,
    );
    let mut btn = button(inner)
        .padding(pad)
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
        .on_press(on_press);
    if let Some(h) = min_h {
        btn = btn.height(Length::Fixed(h));
    }
    btn.into()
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

/// Resting state of a borderless concentric pill inside a [`super::pill_card`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConcentricPillState {
    Idle,
    /// Recently fired or softly emphasized slot (whisper tonal wash at rest).
    Highlighted,
    /// Active toggle whose inner keycap/icon carries the primary active state.
    Active,
}

/// Visual spec for [`concentric_pill_button_style`].
#[derive(Debug, Clone, Copy)]
pub struct ConcentricPillStyleSpec {
    pub accent: [f32; 4],
    pub alpha: f32,
    pub radius: f32,
    pub state: ConcentricPillState,
}

/// Borderless concentric pill button style matching Folio's tab pill language (`width: 0.0`,
/// exact concentric corner radius, soft tonal hover/press washes, and zero inner border).
pub fn concentric_pill_button_style(
    spec: ConcentricPillStyleSpec,
    status: button::Status,
    p: ThemePalette,
) -> button::Style {
    let alpha = spec.alpha.clamp(0.0, 1.0);
    let dark = is_dark_palette(p);
    let bg_alpha = match status {
        button::Status::Pressed => if dark { 0.24 } else { 0.20 },
        button::Status::Hovered => if dark { 0.16 } else { 0.13 },
        _ => match spec.state {
            ConcentricPillState::Highlighted => if dark { 0.10 } else { 0.07 },
            ConcentricPillState::Active | ConcentricPillState::Idle => 0.0,
        },
    };
    button::Style {
        background: (bg_alpha > 0.0).then(|| Background::Color(rgba_alpha(spec.accent, bg_alpha * alpha))),
        text_color: rgba_alpha(p.ink, alpha),
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: spec.radius.into(),
        },
        ..button::Style::default()
    }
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
    if let Some(side) = touch_min_h() {
        return button(
            container(icons::icon_svg(svg_bytes, touch_icon_px(size), icon_col))
                .width(Length::Fill)
                .height(Length::Fill)
                .center_x(Length::Fill)
                .center_y(Length::Fill),
        )
        .width(Length::Fixed(side))
        .height(Length::Fixed(side))
        .padding(0)
        .style(move |_, status| chrome_toggle_style(active, status, p))
        .on_press(on_press)
        .into();
    }
    button(icons::icon_svg(svg_bytes, size, icon_col))
        .padding([6, 7])
        .style(move |_, status| chrome_toggle_style(active, status, p))
        .on_press(on_press)
        .into()
}

/// Specification for one chrome bar icon button with explicit foreground color, padding, and
/// optional enabled action (used across the primary titlebar/bottom bar and overlay drawer headers).
pub struct ChromeIconButtonSpec<Message> {
    pub svg_bytes: &'static [u8],
    pub size: f32,
    pub color: Color,
    pub active: bool,
    pub padding: [u16; 2],
    pub on_press: Option<Message>,
}

/// Renders one chrome bar icon button with Android `48 dp` minimum touch sizing in touch mode.
pub fn chrome_icon_button<'a, Message: Clone + 'a>(
    spec: ChromeIconButtonSpec<Message>,
    p: ThemePalette,
) -> Element<'a, Message> {
    let active = spec.active;
    let mut btn = if let (Some(slot_w), Some(min_h)) = (touch_dense_w(), touch_min_h()) {
        button(
            container(icons::icon_svg(
                spec.svg_bytes,
                touch_icon_px(spec.size),
                spec.color,
            ))
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill)
            .center_y(Length::Fill),
        )
        .width(Length::Fixed(slot_w))
        .height(Length::Fixed(min_h))
        .padding(0)
    } else {
        button(icons::icon_svg(spec.svg_bytes, spec.size, spec.color)).padding(spec.padding)
    }
    .style(move |_, status| chrome_toggle_style(active, status, p));
    if let Some(msg) = spec.on_press {
        btn = btn.on_press(msg);
    }
    btn.into()
}

/// Deterministic horizontal width (px) of one [`chrome_icon_button`] under the active touch density.
#[must_use]
pub fn chrome_icon_footprint_w(base_size: f32, base_pad: [u16; 2]) -> f32 {
    touch_dense_w().unwrap_or_else(|| base_size + f32::from(base_pad[1]) * 2.0)
}

/// Specification for the primary bar File menu trigger button.
pub struct ChromeMenuButtonSpec<Message> {
    pub compact: bool,
    pub chevron_svg: &'static [u8],
    pub fg: Color,
    pub active: bool,
    pub padding: [u16; 2],
    pub on_press: Message,
}

/// Renders the primary bar File menu trigger (compact icon+chevron or labeled `File`+chevron)
/// with Android `48 dp` minimum touch sizing in touch mode.
pub fn chrome_menu_button<'a, Message: Clone + 'a>(
    spec: ChromeMenuButtonSpec<Message>,
    p: ThemePalette,
) -> Element<'a, Message> {
    let active = spec.active;
    let content: Element<'a, Message> = if spec.compact {
        row![
            icons::icon_svg(icons::FILE_TEXT_SVG, touch_icon_px(15.0), spec.fg),
            icons::icon_svg(
                spec.chevron_svg,
                if touch_min_h().is_some() { 14.0 } else { 11.0 },
                spec.fg,
            ),
        ]
        .spacing(1)
        .align_y(Alignment::Center)
        .into()
    } else {
        row![
            text("File").size(touch_text_px(12.5)).color(spec.fg),
            icons::icon_svg(spec.chevron_svg, touch_icon_px(12.0), spec.fg),
        ]
        .spacing(touch_u32(4))
        .align_y(Alignment::Center)
        .into()
    };
    let btn = if let (Some(slot_w), Some(min_h)) = (touch_dense_w(), touch_min_h()) {
        if spec.compact {
            button(
                container(content)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .center_x(Length::Fill)
                    .center_y(Length::Fill),
            )
            .width(Length::Fixed(slot_w))
            .height(Length::Fixed(min_h))
            .padding(0)
        } else {
            button(container(content).height(Length::Fill).center_y(Length::Fill))
                .height(Length::Fixed(min_h))
                .padding([0, 14])
        }
    } else {
        button(content).padding(spec.padding)
    };
    btn.style(move |_, status| chrome_toggle_style(active, status, p))
        .on_press(spec.on_press)
        .into()
}

/// Specification for a veiled primary action button in the primary chrome bar (`Publish`).
pub struct ChromePrimaryButtonSpec<'a, Message> {
    pub compact: bool,
    pub compact_icon: &'static [u8],
    pub label: &'a str,
    pub veil: f32,
    pub compact_padding: [u16; 2],
    pub on_press: Message,
}

/// Renders a primary-styled chrome bar action button (icon-only when compact, labeled otherwise)
/// with Android `48 dp` minimum touch sizing in touch mode and focus-veil opacity.
pub fn chrome_primary_button<'a, Message: Clone + 'a>(
    spec: ChromePrimaryButtonSpec<'a, Message>,
    p: ThemePalette,
) -> Element<'a, Message> {
    let veil = spec.veil;
    let mut fg = on_accent_color(p);
    fg.a *= veil;
    let btn = if let (Some(slot_w), Some(min_h)) = (touch_dense_w(), touch_min_h()) {
        if spec.compact {
            button(
                container(icons::icon_svg(spec.compact_icon, touch_icon_px(15.0), fg))
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .center_x(Length::Fill)
                    .center_y(Length::Fill),
            )
            .width(Length::Fixed(slot_w))
            .height(Length::Fixed(min_h))
            .padding(0)
        } else {
            button(
                container(
                    text(spec.label)
                        .size(touch_text_px(11.5))
                        .wrapping(text::Wrapping::None)
                        .color(fg),
                )
                .height(Length::Fill)
                .center_y(Length::Fill),
            )
            .height(Length::Fixed(min_h))
            .padding([0, 16])
        }
    } else if spec.compact {
        button(icons::icon_svg(spec.compact_icon, 15.0, fg)).padding(spec.compact_padding)
    } else {
        button(
            text(spec.label)
                .size(11.5)
                .wrapping(text::Wrapping::None)
                .color(fg),
        )
        .padding(ACTION_BUTTON_PADDING)
    };
    btn.style(move |_, status| {
        let mut st = primary_button_style(status, p);
        if let Some(Background::Color(ref mut c)) = st.background {
            c.a *= veil;
        }
        st.text_color.a *= veil;
        st.border.color.a *= veil;
        st
    })
    .on_press(spec.on_press)
    .into()
}

/// Compact back-navigation button (`< label`) used in compact drill-down headers.
pub fn back_nav_button<'a, Message: Clone + 'a>(
    label: &'a str,
    on_press: Message,
    p: ThemePalette,
) -> Element<'a, Message> {
    let content = row![
        icons::icon_svg(icons::CHEVRON_LEFT_SVG, touch_icon_px(16.0), rgba(p.accent)),
        text(label)
            .size(touch_text_px(13.5))
            .wrapping(text::Wrapping::None)
            .color(rgba(p.accent)),
    ]
    .spacing(touch_u32(4))
    .align_y(Alignment::Center);
    let (inner, pad, min_h) = action_button_box(content, [8, 8], 10);
    let mut btn = button(inner)
        .padding(pad)
        .style(move |_, status| menu_row_style(status, p))
        .on_press(on_press);
    if let Some(h) = min_h {
        btn = btn.height(Length::Fixed(h));
    }
    btn.into()
}

/// Two-column block-picker tile button (`[badge] label`) shared by Insert and Turn Into pickers.
pub fn picker_tile_button<'a, Message: Clone + 'a>(
    badge: &str,
    label: impl Into<String>,
    highlighted: bool,
    on_press: Message,
    p: ThemePalette,
) -> Element<'a, Message> {
    let badge_el = picker_badge_box(badge, highlighted, None, p);
    let label_el = container(
        text(label.into())
            .size(touch_text_px(12.0))
            .wrapping(text::Wrapping::None)
            .color(rgba(if highlighted { p.accent } else { p.ink })),
    )
    .width(Length::Fill)
    .clip(true);
    let content = row![badge_el, label_el]
        .spacing(touch_u32(7))
        .align_y(Alignment::Center);
    let (inner, pad, min_h) = action_button_box(content, [5, 7], 8);
    let mut btn = button(inner)
        .width(Length::Fill)
        .padding(pad)
        .style(move |_, status| {
            if highlighted {
                tab_toggle_style(true, status, p)
            } else {
                menu_row_style(status, p)
            }
        })
        .on_press(on_press);
    if let Some(h) = min_h {
        btn = btn.height(Length::Fixed(h));
    }
    btn.into()
}

/// Specification for one sidebar drawer tab (`Outline`, `Search`, `Spelling`, `Citations`, etc.).
pub struct SidebarTabButtonSpec<'a, Message> {
    pub id_str: &'static str,
    pub icon_bytes: &'static [u8],
    pub label: &'a str,
    pub active: bool,
    pub badge: (usize, [f32; 4]),
    pub on_press: Message,
}

/// Renders one sidebar drawer tab button with `48 dp` minimum touch height in touch mode.
pub fn sidebar_tab_button<'a, Message: Clone + 'a>(
    spec: SidebarTabButtonSpec<'a, Message>,
    p: ThemePalette,
) -> Element<'a, Message> {
    let (badge_count, badge_col) = spec.badge;
    let fg = rgba(if spec.active { p.ink } else { p.muted_ink });
    let icon_fg = rgba(if spec.active { p.accent } else { p.muted_ink });
    let mut inner = row![
        icons::icon_svg(spec.icon_bytes, touch_icon_px(14.0), icon_fg),
        text(spec.label)
            .size(touch_text_px(11.5))
            .wrapping(text::Wrapping::None)
            .color(fg),
    ]
    .spacing(touch_u32(4))
    .align_y(Alignment::Center);
    if badge_count > 0 {
        inner = inner.push(count_badge(badge_count, badge_col, p, None));
    }
    let min_h = touch_min_h();
    let centered = if min_h.is_some() {
        container(inner)
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill)
            .center_y(Length::Fill)
    } else {
        container(inner).width(Length::Fill).center_x(Length::Fill)
    };
    let mut btn = button(centered)
        .width(Length::Fill)
        .padding(if min_h.is_some() { [0, 4] } else { [6, 4] })
        .style(move |_, status| sidebar_ink_tab_style(spec.active, status, p))
        .on_press(spec.on_press);
    if let Some(h) = min_h {
        btn = btn.height(Length::Fixed(h));
    }
    container(btn)
        .id(Id::new(spec.id_str))
        .width(Length::Fill)
        .into()
}

/// Compact bordered stepper icon button (`24 x 24 px` on desktop, `48 x 48 dp` in touch mode).
pub fn icon_step_button<'a, Message: Clone + 'a>(
    svg_bytes: &'static [u8],
    on_press: Message,
    p: ThemePalette,
) -> Element<'a, Message> {
    let side = touch_min_h().unwrap_or(24.0);
    let icon_sz = if touch_min_h().is_some() { 20.0 } else { 14.0 };
    button(
        container(icons::icon_svg(svg_bytes, icon_sz, rgba(p.ink)))
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill)
            .center_y(Length::Fill),
    )
    .width(Length::Fixed(side))
    .height(Length::Fixed(side))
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
    let mut inner = row![].spacing(touch_u32(8)).align_y(Alignment::Center);
    if let Some(leading) = spec.leading {
        inner = inner.push(leading);
    }
    inner = inner
        .push(text(spec.label.to_owned()).size(touch_text_px(12.0)).color(rgba(fg)))
        .push(space::horizontal());
    if !spec.trailing.is_empty() {
        inner = inner.push(
            text(spec.trailing.to_owned())
                .size(touch_text_px(10.5))
                .wrapping(text::Wrapping::None)
                .color(rgba(p.muted_ink)),
        );
    }
    let (content, pad, min_h) = action_button_box(inner, [5, 10], 12);
    let mut btn = button(content)
        .width(Length::Fill)
        .padding(pad)
        .style(move |_, status| {
            if enabled {
                menu_row_style(status, p)
            } else {
                ghost_button_style(p.dimmed_ink)
            }
        });
    if let Some(h) = min_h {
        btn = btn.height(Length::Fixed(h));
    }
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

/// Standard menu action row with a touch-aware leading monochrome SVG icon.
pub fn menu_icon_action_row<'a, 'b, Message: Clone + 'a>(
    icon_bytes: &'static [u8],
    mut spec: MenuActionRowSpec<'a, 'b, Message>,
    p: ThemePalette,
) -> Element<'a, Message> {
    let icon_col = spec.text_color.unwrap_or(p.muted_ink);
    spec.leading = Some(icons::icon_svg(icon_bytes, touch_icon_px(14.0), rgba(icon_col)).into());
    menu_action_row(spec, p)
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
pub fn menu_submenu_row<'a, Message: Clone + 'a>(
    spec: MenuSubmenuRowSpec<'a, Message>,
    p: ThemePalette,
) -> Element<'a, Message> {
    let active = spec.active;
    let fg = rgba(if active { p.accent } else { p.ink });
    let chev_col = rgba(if active { p.accent } else { p.muted_ink });
    let mut inner = row![].spacing(touch_u32(8)).align_y(Alignment::Center);
    if let Some(leading) = spec.leading {
        inner = inner.push(leading);
    }
    inner = inner
        .push(text(spec.label).size(touch_text_px(12.0)).color(fg))
        .push(space::horizontal());
    if !spec.trailing.is_empty() {
        inner = inner.push(
            text(spec.trailing)
                .size(touch_text_px(10.5))
                .wrapping(text::Wrapping::None)
                .color(rgba(p.muted_ink)),
        );
    }
    inner = inner.push(icons::icon_svg(
        icons::CHEVRON_RIGHT_SVG,
        touch_icon_px(12.0),
        chev_col,
    ));
    let (content, pad, min_h) = action_button_box(inner, [5, 10], 12);
    let mut btn = button(content)
        .width(Length::Fill)
        .padding(pad)
        .style(move |_, status| {
            if active {
                tab_toggle_style(true, status, p)
            } else {
                menu_row_style(status, p)
            }
        })
        .on_press(spec.on_press);
    if let Some(h) = min_h {
        btn = btn.height(Length::Fixed(h));
    }
    let elem: Element<'a, Message> = mouse_area(btn).on_enter(spec.on_hover).into();
    if let Some(id) = spec.id {
        with_id(id, elem)
    } else {
        elem
    }
}

/// Full-width dropdown submenu trigger row with a touch-aware leading monochrome SVG icon.
pub fn menu_icon_submenu_row<'a, Message: Clone + 'a>(
    icon_bytes: &'static [u8],
    mut spec: MenuSubmenuRowSpec<'a, Message>,
    p: ThemePalette,
) -> Element<'a, Message> {
    let icon_col = if spec.active { p.accent } else { p.muted_ink };
    spec.leading = Some(icons::icon_svg(icon_bytes, touch_icon_px(14.0), rgba(icon_col)).into());
    menu_submenu_row(spec, p)
}

/// Full-width drill-down submenu header (`< Heading`) inside inline mobile submenus.
pub fn menu_back_row<'a, Message: Clone + 'a>(
    id: Option<&'static str>,
    label: &'a str,
    on_press: Message,
    p: ThemePalette,
) -> Element<'a, Message> {
    let inner = row![
        icons::icon_svg(icons::CHEVRON_LEFT_SVG, touch_icon_px(14.0), rgba(p.accent)),
        text(label)
            .size(touch_text_px(12.0))
            .wrapping(text::Wrapping::None)
            .color(rgba(p.ink)),
    ]
    .spacing(touch_u32(6))
    .align_y(Alignment::Center);
    let (content, pad, min_h) = action_button_box(inner, [7, 10], 12);
    let mut btn = button(content)
        .width(Length::Fill)
        .padding(pad)
        .style(move |_, status| menu_row_style(status, p))
        .on_press(on_press);
    if let Some(h) = min_h {
        btn = btn.height(Length::Fixed(h));
    }
    let elem: Element<'a, Message> = btn.into();
    if let Some(id) = id {
        with_id(id, elem)
    } else {
        elem
    }
}

/// Configuration for a full-width two-line menu or autocomplete list row.
pub struct MenuSubtitleRowSpec<'a, Message> {
    pub id: Option<&'static str>,
    pub leading: Option<Element<'a, Message>>,
    pub title: String,
    pub subtitle: String,
    pub note: Option<String>,
    pub badge: Option<&'a str>,
    pub selected: bool,
    pub on_press: Message,
}

/// Full-width two-line selectable menu/list row (`Open Recent` files, citation autocomplete).
pub fn menu_subtitle_row<'a, Message: Clone + 'a>(
    spec: MenuSubtitleRowSpec<'a, Message>,
    p: ThemePalette,
) -> Element<'a, Message> {
    let is_touch = touch_min_h().is_some();
    let title_el = container(
        text(spec.title)
            .size(touch_text_px(12.0))
            .wrapping(text::Wrapping::None)
            .color(rgba(p.ink)),
    )
    .width(Length::Fill)
    .clip(true);
    let sub_el = container(
        text(spec.subtitle)
            .size(if is_touch { 12.5 } else { 10.0 })
            .wrapping(text::Wrapping::None)
            .color(rgba(p.muted_ink)),
    )
    .width(Length::Fill)
    .clip(true);
    let has_note = spec.note.is_some();
    let mut text_col = column![title_el, sub_el].spacing(if has_note { 2 } else { 1 });
    if let Some(note) = spec.note {
        text_col = text_col.push(
            text(note)
                .size(if is_touch { 12.0 } else { 10.0 })
                .color(rgba(p.accent)),
        );
    }

    let mut inner = row![].spacing(touch_u32(8)).align_y(Alignment::Center);
    if let Some(leading) = spec.leading {
        inner = inner.push(leading);
    }
    inner = inner.push(text_col.width(Length::Fill));
    if let Some(badge) = spec.badge {
        let pill = container(
            text(badge)
                .size(if is_touch { 12.0 } else { 10.0 })
                .wrapping(text::Wrapping::None)
                .color(rgba(p.accent)),
        )
        .padding(touch_pad([2, 6]))
        .style(move |_| rounded_surface(p.selection, 4.0.into()));
        inner = inner.push(pill);
    }

    let selected = spec.selected;
    let mut btn = if let Some(min_h) = touch_min_h() {
        if has_note {
            button(inner).width(Length::Fill).padding([8, 12])
        } else {
            button(
                container(inner)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .center_y(Length::Fill),
            )
            .width(Length::Fill)
            .height(Length::Fixed(min_h.max(52.0)))
            .padding([0, 12])
        }
    } else {
        button(inner).width(Length::Fill).padding([5, 10])
    };
    btn = btn
        .style(move |_, status| {
            if selected {
                nav_item_style(true, status, p)
            } else {
                menu_row_style(status, p)
            }
        })
        .on_press(spec.on_press);
    let elem: Element<'a, Message> = btn.into();
    if let Some(id) = spec.id {
        with_id(id, elem)
    } else {
        elem
    }
}

/// Configuration for a single-line keyboard-selectable popup option row.
pub struct MenuSelectableRowSpec<'a, Message> {
    pub id: Option<Id>,
    pub label: &'a str,
    pub detail: Option<&'a str>,
    pub selected: bool,
    pub on_press: Message,
}

/// Single-line keyboard-selectable popup row (screenplay/entity autocomplete) with `48 dp`
/// touch height in touch mode.
pub fn menu_selectable_row<'a, Message: Clone + 'a>(
    spec: MenuSelectableRowSpec<'a, Message>,
    p: ThemePalette,
) -> Element<'a, Message> {
    let selected = spec.selected;
    let mut inner = row![
        text(spec.label)
            .size(touch_text_px(12.5))
            .wrapping(text::Wrapping::None)
            .color(rgba(if selected { p.accent } else { p.ink })),
        space::horizontal(),
    ]
    .spacing(touch_u32(8))
    .align_y(Alignment::Center);
    if let Some(detail) = spec.detail {
        inner = inner.push(
            text(detail)
                .size(touch_text_px(10.5))
                .wrapping(text::Wrapping::None)
                .color(rgba(p.muted_ink)),
        );
    }
    let (content, pad, min_h) = action_button_box(inner, [5, 8], 12);
    let mut btn = button(content)
        .width(Length::Fill)
        .padding(pad)
        .style(move |_, status| nav_item_style(selected, status, p))
        .on_press(spec.on_press);
    if let Some(h) = min_h {
        btn = btn.height(Length::Fixed(h));
    }
    if let Some(id) = spec.id {
        container(btn).id(id).width(Length::Fill).into()
    } else {
        btn.into()
    }
}

/// Configuration for a menu or inline disclosure toggle row (`label` + up/down chevron).
pub struct MenuDisclosureRowSpec<'a, Message> {
    pub id: Option<&'static str>,
    pub label: &'a str,
    pub expanded: bool,
    pub fill_width: bool,
    pub text_color: [f32; 4],
    pub on_press: Message,
}

/// Menu collapse header (`Export ▴`) or inline disclosure toggle (`Show scholarly fields ▾`)
/// with `48 dp` touch height in touch mode.
pub fn menu_disclosure_row<'a, Message: Clone + 'a>(
    spec: MenuDisclosureRowSpec<'a, Message>,
    p: ThemePalette,
) -> Element<'a, Message> {
    let chevron = if spec.expanded {
        icons::CHEVRON_UP_SVG
    } else {
        icons::CHEVRON_DOWN_SVG
    };
    let fg = rgba(spec.text_color);
    let mut inner = row![
        text(spec.label)
            .size(touch_text_px(11.5))
            .wrapping(text::Wrapping::None)
            .color(fg),
    ]
    .spacing(touch_u32(5))
    .align_y(Alignment::Center);
    if spec.fill_width {
        inner = inner.push(space::horizontal()).width(Length::Fill);
    }
    inner = inner.push(icons::icon_svg(chevron, touch_icon_px(12.5), fg));
    let desktop_pad = if spec.fill_width { [5, 10] } else { [4, 8] };
    let (content, pad, min_h) = action_button_box(inner, desktop_pad, 12);
    let mut btn = button(content)
        .padding(pad)
        .style(move |_, status| menu_row_style(status, p))
        .on_press(spec.on_press);
    if spec.fill_width {
        btn = btn.width(Length::Fill);
    }
    if let Some(h) = min_h {
        btn = btn.height(Length::Fixed(h));
    }
    let elem: Element<'a, Message> = btn.into();
    if let Some(id) = spec.id {
        with_id(id, elem)
    } else {
        elem
    }
}

/// Elevated floating dropdown trigger button (`Export ▾`) pinned over Table and Bibliography
/// blocks, enforcing `48 dp` minimum height in touch mode.
pub fn floating_disclosure_trigger<'a, Message: Clone + 'a>(
    id: &'static str,
    label: &'a str,
    on_press: Message,
    p: ThemePalette,
) -> Element<'a, Message> {
    let inner = row![
        text(label)
            .size(touch_text_px(11.5))
            .wrapping(text::Wrapping::None)
            .color(rgba(p.ink)),
        icons::icon_svg(
            icons::CHEVRON_DOWN_SVG,
            touch_icon_px(12.5),
            rgba(p.muted_ink),
        ),
    ]
    .spacing(touch_u32(5))
    .align_y(Alignment::Center);
    let (content, pad, min_h) = action_button_box(inner, [4, 9], 12);
    let mut btn = button(content)
        .padding(pad)
        .style(move |_, status| button::Style {
            shadow: Shadow {
                color: Color::from_rgba(0.0, 0.0, 0.0, 0.16),
                offset: Vector::new(0.0, 2.0),
                blur_radius: 6.0,
            },
            ..secondary_button_style(status, p)
        })
        .on_press(on_press);
    if let Some(h) = min_h {
        btn = btn.height(Length::Fixed(h));
    }
    with_id(id, btn)
}

/// Quiet muted empty-state hint row inside menus and submenus (`No recent files yet`, etc.).
pub fn menu_empty_hint<'a, Message: 'a>(
    message: &'a str,
    p: ThemePalette,
) -> Element<'a, Message> {
    container(
        text(message)
            .size(touch_text_px(11.5))
            .color(rgba(p.muted_ink)),
    )
    .padding(touch_pad([8, 10]))
    .into()
}

/// Colored circular status dot centered inside the same square icon slot as [`menu_icon_action_row`]
/// so dotted rows (such as Block Menu flags) align cleanly with icon rows across densities.
pub fn menu_dot_indicator<'a, Message: 'a>(color: [f32; 4]) -> Element<'a, Message> {
    let slot = touch_icon_px(14.0);
    let dot_sz = if touch_min_h().is_some() { 9.0 } else { 7.0 };
    let dot = container(space::horizontal())
        .width(Length::Fixed(dot_sz))
        .height(Length::Fixed(dot_sz))
        .style(move |_| rounded_surface(color, 99.0.into()));
    container(dot)
        .width(Length::Fixed(slot))
        .height(Length::Fixed(slot))
        .center_x(Length::Fixed(slot))
        .center_y(Length::Fixed(slot))
        .into()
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
