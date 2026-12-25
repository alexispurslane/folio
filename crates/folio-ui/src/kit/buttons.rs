//! Closed semantic button grammar, icon controls, and dropdown/context menu rows.

use super::{
    accent_hover_color, control_button_bg, control_button_border, is_dark_palette, on_accent_color,
    rgba, rgba_alpha, solid_hover_color, with_id,
};
use crate::icons;
use crate::theme::ThemePalette;
use iced::widget::{button, container, mouse_area, row, space, text};
use iced::{Alignment, Background, Border, Color, Element, Length};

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
    .padding(ACTION_BUTTON_PADDING)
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
    .padding(ACTION_BUTTON_PADDING)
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
    .padding(ACTION_BUTTON_PADDING)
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
    .padding(ACTION_BUTTON_PADDING)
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
    button(icons::icon_svg(svg_bytes, size, icon_col))
        .padding([6, 7])
        .style(move |_, status| chrome_toggle_style(active, status, p))
        .on_press(on_press)
        .into()
}

/// Compact bordered 24x24 icon button used by match steppers and numeric steppers.
///
/// Uses an even 14 px icon size inside the 24 px square so `(24 - 14) / 2 = 5 px`
/// lands on an exact integer coordinate and avoids nearest-neighbor stroke decimation.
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
    inner = inner.push(icons::icon_svg(icons::CHEVRON_RIGHT_SVG, 12.0, chev_col));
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
