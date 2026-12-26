//! Compound controls (segmented tracks, steppers) and form inputs (text fields, dropdowns, checkboxes).

use super::{
    control_button_bg, control_button_border, icon_step_button, on_accent_color, rgba, rgba_alpha,
    secondary_button_style, touch_min_h, touch_pad, touch_text_px, touch_u32, with_id,
};
use crate::icons;
use crate::popover_dropdown::{PopoverDropdown, PopoverOption, PopoverTriggerConfig};
use crate::theme::ThemePalette;
use iced::widget::{Id, button, checkbox, container, mouse_area, row, text, text_editor, text_input};
use iced::{Alignment, Background, Border, Color, Element, Length};
use std::borrow::Borrow;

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
            .size(touch_text_px(if accent_active { 11.0 } else { 11.5 }))
            .wrapping(text::Wrapping::None)
            .color(rgba(fg));
        let min_h = touch_min_h();
        let inner: Element<'a, Message> = if fill_width {
            let c = container(label)
                .width(Length::Fill)
                .center_x(Length::Fill);
            if min_h.is_some() {
                c.height(Length::Fill).center_y(Length::Fill).into()
            } else {
                c.into()
            }
        } else if min_h.is_some() {
            container(label)
                .height(Length::Fill)
                .center_y(Length::Fill)
                .center_x(Length::Shrink)
                .into()
        } else {
            label.into()
        };
        let pad: [u16; 2] = if min_h.is_some() {
            [0, 14]
        } else if accent_active {
            [4, 7]
        } else {
            [4, 10]
        };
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
        if let Some(h) = min_h {
            btn = btn.height(Length::Fixed(h));
        }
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
            .size(touch_text_px(12.0))
            .color(rgba(p.ink))
            .width(Length::Fill)
            .align_x(Alignment::Center),
        icon_step_button(icons::PLUS_SVG, on_inc, p),
    ]
    .spacing(touch_u32(4))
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
                .size(touch_text_px(12.0))
                .wrapping(text::Wrapping::None)
                .color(rgba(p.ink)),
        )
        .padding(touch_pad([0, 6])),
        with_id(
            next_id,
            icon_step_button(icons::CHEVRON_DOWN_SVG, on_next, p)
        ),
    ]
    .spacing(2)
    .align_y(Alignment::Center)
    .into()
}

/// Pre-styled Folio single-line text input; callers may chain `.id(...)`, `.secure(...)`,
/// `.borderless(...)`, or `.on_submit(...)`.
pub fn text_field<'a, Message: Clone + 'a>(
    placeholder: &'a str,
    value: &'a str,
    on_input: impl Fn(String) -> Message + 'a,
    p: ThemePalette,
) -> crate::text_field::FolioTextInput<'a, Message> {
    crate::text_field::FolioTextInput::new(placeholder, value, p).on_input(on_input)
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

/// Pre-styled Folio checkbox with desktop `15 px` indicator and Android `48 dp` minimum touch
/// height on phone and touch screens.
pub fn checkbox_option<'a, Message: Clone + 'a>(
    checked: bool,
    label: impl Into<String>,
    on_toggle: impl Fn(bool) -> Message + 'a,
    p: ThemePalette,
) -> Element<'a, Message> {
    if let Some(min_h) = touch_min_h() {
        let next_msg = on_toggle(!checked);
        let cb = checkbox(checked)
            .label(label.into())
            .on_toggle(on_toggle)
            .size(22.0)
            .spacing(10)
            .text_size(touch_text_px(12.0))
            .style(move |_, status| checkbox_style(status, p));
        return mouse_area(
            container(cb)
                .height(Length::Fixed(min_h))
                .align_y(Alignment::Center),
        )
        .on_press(next_msg)
        .into();
    }
    checkbox(checked)
        .label(label.into())
        .on_toggle(on_toggle)
        .size(15.0)
        .spacing(7)
        .text_size(12.0)
        .style(move |_, status| checkbox_style(status, p))
        .into()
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
