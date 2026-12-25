//! Reusable floating action bubble primitives shared by the text selection toolbar,
//! the single focused-block action bubble, and the multi-block selection bubble.

use super::{
    elevated_popover_surface, flat_surface, menu_row_style, rgba, tab_toggle_style, with_id,
};
use crate::icons;
use crate::motion_widgets::touch_opaque;
use crate::theme::ThemePalette;
use iced::widget::{Id, button, container, mouse_area, row, space, text};
use iced::{Alignment, Element, Length, Size, mouse};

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

/// Optional multi-block selection badge shown beside the drag handle inside
/// [`block_action_bubble`], tapping which opens the block selection menu.
pub struct BlockBubbleSelectionBadge<Message> {
    pub id: &'static str,
    pub label: String,
    pub on_press: Message,
}

/// Optional whole-block selection action group (`Copy`, `Cut`, `Duplicate`, `Delete`) shown only
/// on the whole-block selection bubble (Bubble B), never on the focused single-block bubble.
pub struct BlockBubbleSelectionActions<Message> {
    pub copy_cut_duplicate: Option<(Message, Message, Message)>,
    pub on_delete: Message,
}

/// Optional paste control rendered inside [`block_action_bubble`].
pub enum BlockBubblePasteAction<Message> {
    None,
    InlineText(Message),
    BlocksBelow(Message),
}

/// Selection layout mode for deterministic [`block_action_bubble_size`] measurement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockBubbleSelectionFootprint {
    FocusedSingle,
    WholeBlockSelection {
        badge_chars: usize,
        has_copy_cut_duplicate: bool,
    },
}

/// Paste-control layout mode for deterministic [`block_action_bubble_size`] measurement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockBubblePasteFootprint {
    None,
    InlineText,
    BlocksBelow,
}

/// Exact structural footprint of one [`block_action_bubble`] for pixel-exact clamping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockBubbleFootprint {
    pub selection: BlockBubbleSelectionFootprint,
    pub paste: BlockBubblePasteFootprint,
}

/// Configuration for one unified floating [`block_action_bubble`], shared by the focused
/// single-block bubble (Bubble A) and the whole-block selection bubble (Bubble B).
pub struct BlockActionBubbleSpec<Message> {
    pub bubble_id: &'static str,
    pub gripper_id: &'static str,
    pub insert_id: &'static str,
    pub selection_badge: Option<BlockBubbleSelectionBadge<Message>>,
    pub on_gripper_press: Message,
    pub on_gripper_release: Message,
    /// Present only on Bubble B (whole-block selection); `None` on Bubble A (focused single block).
    pub selection_actions: Option<BlockBubbleSelectionActions<Message>>,
    pub paste_action: BlockBubblePasteAction<Message>,
    pub on_insert_below: Message,
}

/// Computes the deterministic `(width, height)` footprint in logical pixels for a floating
/// [`block_action_bubble`] from its active selection and paste groups.
#[must_use]
pub fn block_action_bubble_size(footprint: BlockBubbleFootprint) -> Size {
    let (icon_count, divider_count, badge_w, badge_items) = match footprint.selection {
        BlockBubbleSelectionFootprint::FocusedSingle => match footprint.paste {
            BlockBubblePasteFootprint::None => (2usize, 1usize, 0.0_f32, 0usize),
            BlockBubblePasteFootprint::InlineText => (3, 2, 0.0, 0),
            BlockBubblePasteFootprint::BlocksBelow => (3, 1, 0.0, 0),
        },
        BlockBubbleSelectionFootprint::WholeBlockSelection {
            badge_chars,
            has_copy_cut_duplicate,
        } => {
            let sel_icons = if has_copy_cut_duplicate { 4 } else { 1 };
            let paste_icons = usize::from(matches!(
                footprint.paste,
                BlockBubblePasteFootprint::BlocksBelow
            ));
            let bw = (badge_chars as f32 * 6.2 + 22.0).max(52.0);
            (1 + sel_icons + paste_icons + 1, 2, bw, 1)
        }
    };
    let item_count = icon_count + divider_count + badge_items;
    let gaps = item_count.saturating_sub(1) as f32 * 2.0;
    let dividers = divider_count as f32 * 7.0;
    let chrome = 12.0;
    let width = (icon_count as f32 * BUBBLE_ICON_BTN_W_PX + badge_w + gaps + dividers + chrome)
        .ceil();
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

/// Unified floating block-action bubble nested inside [`floating_action_bubble`], combining:
/// - the drag handle (`⋮⋮`, drag to reorder, tap to open single- or multi-block `BlockMenu`),
/// - an optional multi-block selection count badge (`N blocks ▾`),
/// - pure-icon block actions (`Copy`, `Cut`, `Paste below`, `Duplicate`, `Delete`), and
/// - the `+` button to open the block insertion sheet below the active or selected block(s).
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

    let mut strip = row![grip_btn].spacing(2).align_y(Alignment::Center);

    if let Some(badge) = spec.selection_badge {
        let badge_btn = with_id(
            badge.id,
            button(
                container(
                    row![
                        text(badge.label).size(11.5).color(rgba(p.ink)),
                        icons::icon_svg(icons::CHEVRON_DOWN_SVG, 10.5, rgba(p.muted_ink)),
                    ]
                    .spacing(4)
                    .align_y(Alignment::Center),
                )
                .height(Length::Fill)
                .center_y(Length::Fill),
            )
            .padding([0, 6])
            .height(Length::Fixed(BUBBLE_ICON_BTN_H_PX))
            .style(move |_, status| menu_row_style(status, p))
            .on_press(badge.on_press),
        );
        strip = strip.push(badge_btn);
    }

    strip = strip.push(bubble_divider(p));

    if let Some(actions) = spec.selection_actions {
        if let Some((on_copy, on_cut, on_duplicate)) = actions.copy_cut_duplicate {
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
                actions.on_delete,
                p,
            ))
            .push(bubble_divider(p));
        if let BlockBubblePasteAction::BlocksBelow(on_paste_below) = spec.paste_action {
            strip = strip.push(bubble_svg_button(
                BLOCK_BUBBLE_PASTE_BELOW_ID,
                icons::PASTE_BLOCKS_BELOW_SVG,
                p.ink,
                on_paste_below,
                p,
            ));
        }
    } else {
        match spec.paste_action {
            BlockBubblePasteAction::None => {}
            BlockBubblePasteAction::InlineText(on_paste_inline) => {
                strip = strip
                    .push(bubble_svg_button(
                        BLOCK_BUBBLE_PASTE_INLINE_ID,
                        icons::CLIPBOARD_PASTE_SVG,
                        p.ink,
                        on_paste_inline,
                        p,
                    ))
                    .push(bubble_divider(p));
            }
            BlockBubblePasteAction::BlocksBelow(on_paste_below) => {
                strip = strip.push(bubble_svg_button(
                    BLOCK_BUBBLE_PASTE_BELOW_ID,
                    icons::PASTE_BLOCKS_BELOW_SVG,
                    p.ink,
                    on_paste_below,
                    p,
                ));
            }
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
