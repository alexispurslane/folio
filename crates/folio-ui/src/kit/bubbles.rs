//! Reusable floating action bubble primitives shared by the text selection toolbar,
//! the single focused-block action bubble, and the multi-block selection bubble.

use super::{
    elevated_popover_surface, flat_surface, menu_row_style, rgba, rgba_alpha, tab_toggle_style,
    ui_font_semibold, with_id,
};
use crate::icons;
use crate::motion_widgets::touch_opaque;
use crate::theme::ThemePalette;
use iced::widget::{Id, button, container, mouse_area, row, space, text};
use iced::{Alignment, Background, Border, Element, Length, Size, mouse};

/// Shared logical height (px) of every floating action bubble across text selection,
/// focused single block, and multi-block selection.
pub const FLOATING_BUBBLE_HEIGHT_PX: f32 = 34.0;

/// Width (px) of one pure-icon action button inside a floating action bubble.
pub const BUBBLE_ICON_BTN_W_PX: f32 = 26.0;

/// Height (px) of one pure-icon action button inside a floating action bubble.
pub const BUBBLE_ICON_BTN_H_PX: f32 = 24.0;

/// Logical icon size (px) inside a floating action bubble button.
pub const BUBBLE_ICON_SIZE_PX: f32 = 13.5;

/// Semantic Iced widget ID for the top-level Copy icon button inside [`block_action_bubble`].
pub const BLOCK_BUBBLE_COPY_ID: &str = "block-bubble-copy";

/// Semantic Iced widget ID for the top-level Cut icon button inside [`block_action_bubble`].
pub const BLOCK_BUBBLE_CUT_ID: &str = "block-bubble-cut";

/// Semantic Iced widget ID for the top-level inline-text Paste icon button inside
/// [`block_action_bubble`] (shown on Bubble A when the clipboard holds text).
pub const BLOCK_BUBBLE_PASTE_INLINE_ID: &str = "block-bubble-paste-inline";

/// Semantic Iced widget ID for the top-level Paste-below icon button inside [`block_action_bubble`].
pub const BLOCK_BUBBLE_PASTE_BELOW_ID: &str = "block-bubble-paste-below";

/// Semantic Iced widget ID for the top-level Duplicate icon button inside [`block_action_bubble`].
pub const BLOCK_BUBBLE_DUPLICATE_ID: &str = "block-bubble-duplicate";

/// Semantic Iced widget ID for the top-level Delete icon button inside [`block_action_bubble`].
pub const BLOCK_BUBBLE_DELETE_ID: &str = "block-bubble-delete";

/// Whole-block action group (`Copy`, `Cut`, `Duplicate`, `Delete`) shown consistently on both
/// the focused single-block bubble (Bubble A) and the whole-block selection bubble (Bubble B).
pub struct BlockBubbleSelectionActions<Message> {
    pub copy_cut_duplicate: Option<(Message, Message, Message)>,
    pub on_delete: Message,
}

/// Optional paste control rendered inside [`block_action_bubble`].
pub enum BlockBubblePasteAction<Message> {
    None,
    InlineText(Message),
    BlocksBelow { count: usize, on_press: Message },
}

/// Paste-control layout mode for deterministic [`block_action_bubble_size`] measurement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockBubblePasteFootprint {
    None,
    InlineText,
    BlocksBelow { count: usize },
}

/// Exact structural footprint of one [`block_action_bubble`] for pixel-exact clamping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockBubbleFootprint {
    pub has_copy_cut_duplicate: bool,
    pub paste: BlockBubblePasteFootprint,
}

/// Configuration for one unified floating [`block_action_bubble`], shared by the focused
/// single-block bubble (Bubble A) and the whole-block selection bubble (Bubble B).
pub struct BlockActionBubbleSpec<Message> {
    pub bubble_id: &'static str,
    pub gripper_id: &'static str,
    pub insert_id: &'static str,
    pub on_gripper_press: Message,
    pub on_gripper_release: Message,
    pub selection_actions: BlockBubbleSelectionActions<Message>,
    pub paste_action: BlockBubblePasteAction<Message>,
    pub on_insert_below: Message,
}

/// Formats the compact numeric badge shown on the `Paste blocks below` button (`"1"`..`"99"`,
/// or `"99+"` for counts above 99).
#[must_use]
pub fn paste_blocks_badge_label(count: usize) -> String {
    let n = count.max(1);
    if n > 99 {
        "99+".to_owned()
    } else {
        n.to_string()
    }
}

/// Deterministic width (px) of the badged `Paste blocks below` button inside [`block_action_bubble`].
#[must_use]
fn paste_blocks_button_width(count: usize) -> f32 {
    let n = count.max(1);
    if n > 99 {
        52.0
    } else if n >= 10 {
        47.0
    } else {
        42.0
    }
}

/// Computes the deterministic `(width, height)` footprint in logical pixels for a floating
/// [`block_action_bubble`] from its active action and paste groups.
#[must_use]
pub fn block_action_bubble_size(footprint: BlockBubbleFootprint) -> Size {
    let sel_icons = if footprint.has_copy_cut_duplicate { 4 } else { 1 };
    let icon_count = 1 + sel_icons + 1;
    let (paste_items, paste_w) = match footprint.paste {
        BlockBubblePasteFootprint::None => (0usize, 0.0_f32),
        BlockBubblePasteFootprint::InlineText => (1, BUBBLE_ICON_BTN_W_PX),
        BlockBubblePasteFootprint::BlocksBelow { count } => (1, paste_blocks_button_width(count)),
    };
    let divider_count = 2usize;
    let item_count = icon_count + paste_items + divider_count;
    let gaps = item_count.saturating_sub(1) as f32 * 2.0;
    let dividers = divider_count as f32 * 7.0;
    let chrome = 12.0;
    let width =
        (icon_count as f32 * BUBBLE_ICON_BTN_W_PX + paste_w + gaps + dividers + chrome).ceil();
    Size::new(width, FLOATING_BUBBLE_HEIGHT_PX)
}

/// Shared elevated floating action bubble container wrapped in [`touch_opaque`] so touch
/// presses inside non-interactive bubble chrome never leak through to the canvas behind it.
pub fn floating_action_bubble<'a, Message: 'a>(
    id: &'static str,
    body: impl Into<Element<'a, Message>>,
    width: Length,
    max_width: Option<f32>,
    p: ThemePalette,
) -> Element<'a, Message> {
    let mut card = container(body)
        .id(Id::new(id))
        .width(width)
        .padding([4, 5])
        .style(move |_| elevated_popover_surface(p));
    if let Some(limit) = max_width {
        card = card.max_width(limit);
    }
    touch_opaque(card)
}

/// Standard `26 x 24 px` icon button cell shared by all floating action bubbles.
pub fn bubble_icon_button<'a, Message: Clone + 'a>(
    id: &'static str,
    content: impl Into<Element<'a, Message>>,
    active: bool,
    on_press: Message,
    p: ThemePalette,
) -> Element<'a, Message> {
    with_id(
        id,
        button(
            container(content)
                .width(Length::Fixed(BUBBLE_ICON_BTN_W_PX))
                .height(Length::Fixed(BUBBLE_ICON_BTN_H_PX))
                .center_x(Length::Fixed(BUBBLE_ICON_BTN_W_PX))
                .center_y(Length::Fixed(BUBBLE_ICON_BTN_H_PX)),
        )
        .padding(0)
        .style(move |_, status| {
            if active {
                tab_toggle_style(true, status, p)
            } else {
                menu_row_style(status, p)
            }
        })
        .on_press(on_press),
    )
}

/// Pure monochrome Lucide SVG icon button inside a floating action bubble.
pub fn bubble_svg_button<'a, Message: Clone + 'a>(
    id: &'static str,
    icon_bytes: &'static [u8],
    color: [f32; 4],
    on_press: Message,
    p: ThemePalette,
) -> Element<'a, Message> {
    bubble_icon_button(
        id,
        icons::icon_svg(icon_bytes, BUBBLE_ICON_SIZE_PX, rgba(color)),
        false,
        on_press,
        p,
    )
}

/// `1 x 14 px` vertical hairline separating logical action groups inside a floating bubble.
pub fn bubble_divider<'a, Message: 'a>(p: ThemePalette) -> Element<'a, Message> {
    container(
        container(space::vertical())
            .width(Length::Fixed(1.0))
            .height(Length::Fixed(14.0))
            .style(move |_| flat_surface(p.border)),
    )
    .padding([0, 3])
    .into()
}

/// Badged `Paste blocks below` button displaying the downward paste icon beside a compact
/// rounded count chip (`1`, `2`, ..., `99+`).
fn bubble_paste_blocks_button<'a, Message: Clone + 'a>(
    count: usize,
    on_press: Message,
    p: ThemePalette,
) -> Element<'a, Message> {
    let badge = paste_blocks_badge_label(count);
    let btn_w = paste_blocks_button_width(count);
    let chip = container(
        text(badge)
            .size(9.5)
            .line_height(1.0)
            .font(ui_font_semibold())
            .wrapping(text::Wrapping::None)
            .color(rgba(p.accent)),
    )
    .padding([1, 4])
    .style(move |_| container::Style {
        background: Some(Background::Color(rgba_alpha(p.accent, 0.14))),
        border: Border {
            radius: 6.0.into(),
            ..Border::default()
        },
        ..container::Style::default()
    });
    with_id(
        BLOCK_BUBBLE_PASTE_BELOW_ID,
        button(
            container(
                row![
                    icons::icon_svg(
                        icons::PASTE_BLOCKS_BELOW_SVG,
                        BUBBLE_ICON_SIZE_PX,
                        rgba(p.ink),
                    ),
                    chip,
                ]
                .spacing(2)
                .align_y(Alignment::Center),
            )
            .width(Length::Fixed(btn_w))
            .height(Length::Fixed(BUBBLE_ICON_BTN_H_PX))
            .center_x(Length::Fixed(btn_w))
            .center_y(Length::Fixed(BUBBLE_ICON_BTN_H_PX)),
        )
        .padding(0)
        .style(move |_, status| menu_row_style(status, p))
        .on_press(on_press),
    )
}

/// Unified floating block-action bubble nested inside [`floating_action_bubble`], combining:
/// - the drag handle (`⋮⋮`, drag to reorder, tap to open single- or multi-block `BlockMenu`),
/// - pure-icon block actions (`Copy`, `Cut`, `Duplicate`, `Delete`), and
/// - optional paste (`Paste inline` on Bubble A or numeric-badged `Paste blocks below`) + `+`.
pub fn block_action_bubble<'a, Message: Clone + 'a>(
    spec: BlockActionBubbleSpec<Message>,
    p: ThemePalette,
) -> Element<'a, Message> {
    let grip_cell = container(icons::icon_svg(
        icons::GRIP_SVG,
        BUBBLE_ICON_SIZE_PX,
        rgba(p.muted_ink),
    ))
    .id(Id::new(spec.gripper_id))
    .width(Length::Fixed(BUBBLE_ICON_BTN_W_PX))
    .height(Length::Fixed(BUBBLE_ICON_BTN_H_PX))
    .center_x(Length::Fixed(BUBBLE_ICON_BTN_W_PX))
    .center_y(Length::Fixed(BUBBLE_ICON_BTN_H_PX));
    let grip_btn = mouse_area(grip_cell)
        .interaction(mouse::Interaction::Grab)
        .on_press(spec.on_gripper_press)
        .on_release(spec.on_gripper_release);

    let mut strip = row![grip_btn]
        .spacing(2)
        .align_y(Alignment::Center)
        .push(bubble_divider(p));

    if let Some((on_copy, on_cut, on_duplicate)) = spec.selection_actions.copy_cut_duplicate {
        strip = strip
            .push(bubble_svg_button(
                BLOCK_BUBBLE_COPY_ID,
                icons::COPY_SVG,
                p.ink,
                on_copy,
                p,
            ))
            .push(bubble_svg_button(
                BLOCK_BUBBLE_CUT_ID,
                icons::SCISSORS_SVG,
                p.ink,
                on_cut,
                p,
            ))
            .push(bubble_svg_button(
                BLOCK_BUBBLE_DUPLICATE_ID,
                icons::COPY_PLUS_SVG,
                p.ink,
                on_duplicate,
                p,
            ));
    }
    strip = strip
        .push(bubble_svg_button(
            BLOCK_BUBBLE_DELETE_ID,
            icons::TRASH_SVG,
            p.spell_error,
            spec.selection_actions.on_delete,
            p,
        ))
        .push(bubble_divider(p));

    match spec.paste_action {
        BlockBubblePasteAction::None => {}
        BlockBubblePasteAction::InlineText(on_paste_inline) => {
            strip = strip.push(bubble_svg_button(
                BLOCK_BUBBLE_PASTE_INLINE_ID,
                icons::CLIPBOARD_PASTE_SVG,
                p.ink,
                on_paste_inline,
                p,
            ));
        }
        BlockBubblePasteAction::BlocksBelow { count, on_press } => {
            strip = strip.push(bubble_paste_blocks_button(count, on_press, p));
        }
    }

    strip = strip.push(bubble_svg_button(
        spec.insert_id,
        icons::PLUS_SVG,
        p.ink,
        spec.on_insert_below,
        p,
    ));

    floating_action_bubble(spec.bubble_id, strip, Length::Shrink, None, p)
}
