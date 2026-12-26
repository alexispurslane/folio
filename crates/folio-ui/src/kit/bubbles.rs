//! Reusable floating action bubble primitives shared by the text selection toolbar,
//! the single focused-block action bubble, and the multi-block selection bubble.

use super::{
    active_touch_density, elevated_popover_surface, flat_surface, menu_row_style, rgba, rgba_alpha,
    tab_toggle_style, touch_dense_w, touch_min_h, ui_font_semibold, with_id,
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

/// Logical icon size (px) inside a floating action bubble button on desktop.
pub const BUBBLE_ICON_SIZE_PX: f32 = 13.5;

fn bubble_pad() -> [u16; 2] {
    if active_touch_density().is_touch() {
        [4, 4]
    } else {
        [4, 5]
    }
}

/// Touch-aware width (px) of one icon button cell inside a floating action bubble (`48 dp` on
/// standard phones, `44 dp` on `< 360 dp` phones, `26 px` on desktop).
#[must_use]
pub fn bubble_icon_btn_w() -> f32 {
    touch_dense_w().unwrap_or(BUBBLE_ICON_BTN_W_PX)
}

/// Touch-aware height (px) of one icon button cell inside a floating action bubble (`48 dp` in
/// touch mode, `24 px` on desktop).
#[must_use]
pub fn bubble_icon_btn_h() -> f32 {
    touch_min_h().unwrap_or(BUBBLE_ICON_BTN_H_PX)
}

/// Touch-aware logical icon size (px) inside a floating action bubble button (`19 dp` in touch
/// mode, `13.5 px` on desktop).
#[must_use]
pub fn bubble_icon_size() -> f32 {
    if active_touch_density().is_touch() {
        19.0
    } else {
        BUBBLE_ICON_SIZE_PX
    }
}

/// Touch-aware width (px) of one [`bubble_divider`] (`5 dp` in touch mode, `7 px` on desktop).
#[must_use]
pub fn bubble_divider_width() -> f32 {
    if active_touch_density().is_touch() {
        5.0
    } else {
        7.0
    }
}

/// Touch-aware logical height (px) of every floating action bubble (`56 dp` in touch mode,
/// `34 px` on desktop), matching its rendered padding and inner button height identically.
#[must_use]
pub fn floating_bubble_height() -> f32 {
    if active_touch_density().is_touch() {
        let pad = bubble_pad();
        bubble_icon_btn_h() + f32::from(pad[0]) * 2.0
    } else {
        FLOATING_BUBBLE_HEIGHT_PX
    }
}

/// Touch-aware horizontal padding plus border chrome (px) for floating action bubble clamping.
#[must_use]
pub fn floating_bubble_horizontal_chrome() -> f32 {
    f32::from(bubble_pad()[1]) * 2.0 + 2.0
}

/// Semantic Iced widget ID for the top-level Copy icon button inside [`block_action_bubble`].
pub const BLOCK_BUBBLE_COPY_ID: &str = "block-bubble-copy";

/// Semantic Iced widget ID for the top-level Cut icon button inside [`block_action_bubble`].
pub const BLOCK_BUBBLE_CUT_ID: &str = "block-bubble-cut";

/// Semantic Iced widget ID for the top-level inline-text Paste icon button inside
/// [`block_action_bubble`] (shown on Bubble A and Bubble B when the clipboard holds text).
pub const BLOCK_BUBBLE_PASTE_INLINE_ID: &str = "block-bubble-paste-inline";

/// Semantic Iced widget ID for the top-level Paste-below icon button shared by all floating
/// action bubbles when the clipboard holds whole blocks.
pub const BLOCK_BUBBLE_PASTE_BELOW_ID: &str = "block-bubble-paste-below";

/// Semantic Iced widget ID for the top-level Delete icon button inside [`block_action_bubble`].
pub const BLOCK_BUBBLE_DELETE_ID: &str = "block-bubble-delete";

/// Optional paste control rendered in the 3rd clipboard slot of any floating action bubble
/// (`[Copy?] [Cut?] [Paste?]`).
pub enum BubbleClipboardPaste<Message> {
    None,
    InlineText {
        id: &'static str,
        on_press: Message,
    },
    BlocksBelow {
        count: usize,
        on_press: Message,
    },
}

/// Shared clipboard action group (`[Copy?] [Cut?] [Paste?]`) rendered in one identical slot
/// order across all three floating action bubbles (Bubble A, Bubble B, and Bubble C).
pub struct BubbleClipboardGroup<Message> {
    pub copy: Option<(&'static str, Message)>,
    pub cut: Option<(&'static str, Message)>,
    pub paste: BubbleClipboardPaste<Message>,
}

impl<Message> BubbleClipboardGroup<Message> {
    /// Returns `true` when this clipboard group renders no buttons.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.copy.is_none()
            && self.cut.is_none()
            && matches!(self.paste, BubbleClipboardPaste::None)
    }
}

/// Whole-block action group (`Copy`, `Cut`, `Delete`) shown consistently on both
/// the focused single-block bubble (Bubble A) and the whole-block selection bubble (Bubble B).
pub struct BlockBubbleSelectionActions<Message> {
    pub copy_cut: Option<(Message, Message)>,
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
    pub has_copy_cut: bool,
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

/// Deterministic width (px) of the badged `Paste blocks below` button shared by all three
/// floating action bubbles under the active UI-kit touch density.
#[must_use]
pub fn paste_blocks_button_width(count: usize) -> f32 {
    let n = count.max(1);
    if let Some(slot_w) = touch_dense_w() {
        let extra = if n > 99 {
            18.0
        } else if n >= 10 {
            14.0
        } else {
            12.0
        };
        return slot_w + extra;
    }
    if n > 99 {
        52.0
    } else if n >= 10 {
        47.0
    } else {
        42.0
    }
}

/// Computes the deterministic `(width, height)` footprint in logical pixels for a floating
/// [`block_action_bubble`] from its active clipboard and paste groups:
/// `[ ⋮⋮ ] | ([Copy] [Cut] [Paste?] |)? [Delete] | [+]`.
#[must_use]
pub fn block_action_bubble_size(footprint: BlockBubbleFootprint) -> Size {
    let btn_w = bubble_icon_btn_w();
    let copy_cut_icons = if footprint.has_copy_cut { 2usize } else { 0 };
    let (paste_items, paste_w) = match footprint.paste {
        BlockBubblePasteFootprint::None => (0usize, 0.0_f32),
        BlockBubblePasteFootprint::InlineText => (1, btn_w),
        BlockBubblePasteFootprint::BlocksBelow { count } => (1, paste_blocks_button_width(count)),
    };
    let has_clipboard = footprint.has_copy_cut || paste_items > 0;
    let icon_count = 1 + copy_cut_icons + 1 + 1;
    let divider_count = if has_clipboard { 3usize } else { 2usize };
    let item_count = icon_count + paste_items + divider_count;
    let gaps = item_count.saturating_sub(1) as f32 * 2.0;
    let dividers = divider_count as f32 * bubble_divider_width();
    let chrome = floating_bubble_horizontal_chrome();
    let width = (icon_count as f32 * btn_w + paste_w + gaps + dividers + chrome).ceil();
    Size::new(width, floating_bubble_height())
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
        .padding(bubble_pad())
        .style(move |_| elevated_popover_surface(p));
    if let Some(limit) = max_width {
        card = card.max_width(limit);
    }
    touch_opaque(card)
}

/// Standard icon button cell shared by all floating action bubbles, scaled internally by `kit`.
pub fn bubble_icon_button<'a, Message: Clone + 'a>(
    id: &'static str,
    content: impl Into<Element<'a, Message>>,
    active: bool,
    on_press: Message,
    p: ThemePalette,
) -> Element<'a, Message> {
    let btn_w = bubble_icon_btn_w();
    let btn_h = bubble_icon_btn_h();
    with_id(
        id,
        button(
            container(content)
                .width(Length::Fixed(btn_w))
                .height(Length::Fixed(btn_h))
                .center_x(Length::Fixed(btn_w))
                .center_y(Length::Fixed(btn_h)),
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
        icons::icon_svg(icon_bytes, bubble_icon_size(), rgba(color)),
        false,
        on_press,
        p,
    )
}

/// Vertical hairline separating logical action groups inside a floating bubble.
pub fn bubble_divider<'a, Message: 'a>(p: ThemePalette) -> Element<'a, Message> {
    let is_touch = active_touch_density().is_touch();
    let div_h = if is_touch { 24.0 } else { 14.0 };
    let pad_x = if is_touch { 2 } else { 3 };
    container(
        container(space::vertical())
            .width(Length::Fixed(1.0))
            .height(Length::Fixed(div_h))
            .style(move |_| flat_surface(p.border)),
    )
    .padding([0, pad_x])
    .into()
}

/// Badged `Paste blocks below` button displaying the downward paste icon beside a compact
/// rounded count chip (`1`, `2`, ..., `99+`). Shared across Bubble A, Bubble B, and Bubble C.
pub fn bubble_paste_blocks_button<'a, Message: Clone + 'a>(
    count: usize,
    on_press: Message,
    p: ThemePalette,
) -> Element<'a, Message> {
    let badge = paste_blocks_badge_label(count);
    let btn_w = paste_blocks_button_width(count);
    let btn_h = bubble_icon_btn_h();
    let is_touch = active_touch_density().is_touch();
    let chip = container(
        text(badge)
            .size(if is_touch { 12.0 } else { 9.5 })
            .line_height(1.0)
            .font(ui_font_semibold())
            .wrapping(text::Wrapping::None)
            .color(rgba(p.accent)),
    )
    .padding(if is_touch { [2, 5] } else { [1, 4] })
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
                        bubble_icon_size(),
                        rgba(p.ink),
                    ),
                    chip,
                ]
                .spacing(2)
                .align_y(Alignment::Center),
            )
            .width(Length::Fixed(btn_w))
            .height(Length::Fixed(btn_h))
            .center_x(Length::Fixed(btn_w))
            .center_y(Length::Fixed(btn_h)),
        )
        .padding(0)
        .style(move |_, status| menu_row_style(status, p))
        .on_press(on_press),
    )
}

/// Appends the shared homologous clipboard group (`[Copy?] [Cut?] [Paste?]`) onto a floating
/// bubble row so Bubble A, Bubble B, and Bubble C always place homologous buttons in the exact
/// same left-to-right slot order.
pub fn push_bubble_clipboard_buttons<'a, Message: Clone + 'a>(
    mut strip: iced::widget::Row<'a, Message>,
    group: BubbleClipboardGroup<Message>,
    p: ThemePalette,
) -> iced::widget::Row<'a, Message> {
    if let Some((copy_id, on_copy)) = group.copy {
        strip = strip.push(bubble_svg_button(
            copy_id,
            icons::COPY_SVG,
            p.ink,
            on_copy,
            p,
        ));
    }
    if let Some((cut_id, on_cut)) = group.cut {
        strip = strip.push(bubble_svg_button(
            cut_id,
            icons::SCISSORS_SVG,
            p.ink,
            on_cut,
            p,
        ));
    }
    match group.paste {
        BubbleClipboardPaste::None => {}
        BubbleClipboardPaste::InlineText { id, on_press } => {
            strip = strip.push(bubble_svg_button(
                id,
                icons::CLIPBOARD_PASTE_SVG,
                p.ink,
                on_press,
                p,
            ));
        }
        BubbleClipboardPaste::BlocksBelow { count, on_press } => {
            strip = strip.push(bubble_paste_blocks_button(count, on_press, p));
        }
    }
    strip
}

/// Unified floating block-action bubble nested inside [`floating_action_bubble`], combining:
/// - the drag handle (`⋮⋮`, drag to reorder, tap to open single- or multi-block `BlockMenu`),
/// - the shared homologous clipboard group (`[Copy] [Cut] [Paste?]`, omitted with no double
///   divider when empty),
/// - `Delete`, and
/// - `+` (Insert block below).
pub fn block_action_bubble<'a, Message: Clone + 'a>(
    spec: BlockActionBubbleSpec<Message>,
    p: ThemePalette,
) -> Element<'a, Message> {
    let btn_w = bubble_icon_btn_w();
    let btn_h = bubble_icon_btn_h();
    let grip_cell = container(icons::icon_svg(
        icons::GRIP_SVG,
        bubble_icon_size(),
        rgba(p.muted_ink),
    ))
    .id(Id::new(spec.gripper_id))
    .width(Length::Fixed(btn_w))
    .height(Length::Fixed(btn_h))
    .center_x(Length::Fixed(btn_w))
    .center_y(Length::Fixed(btn_h));
    let grip_btn = mouse_area(grip_cell)
        .interaction(mouse::Interaction::Grab)
        .on_press(spec.on_gripper_press)
        .on_release(spec.on_gripper_release);

    let (copy, cut) = match spec.selection_actions.copy_cut {
        Some((on_copy, on_cut)) => (
            Some((BLOCK_BUBBLE_COPY_ID, on_copy)),
            Some((BLOCK_BUBBLE_CUT_ID, on_cut)),
        ),
        None => (None, None),
    };
    let paste = match spec.paste_action {
        BlockBubblePasteAction::None => BubbleClipboardPaste::None,
        BlockBubblePasteAction::InlineText(on_press) => BubbleClipboardPaste::InlineText {
            id: BLOCK_BUBBLE_PASTE_INLINE_ID,
            on_press,
        },
        BlockBubblePasteAction::BlocksBelow { count, on_press } => {
            BubbleClipboardPaste::BlocksBelow { count, on_press }
        }
    };
    let clipboard_group = BubbleClipboardGroup { copy, cut, paste };
    let has_clipboard = !clipboard_group.is_empty();

    let mut strip = row![grip_btn]
        .spacing(2)
        .align_y(Alignment::Center)
        .push(bubble_divider(p));

    if has_clipboard {
        strip = push_bubble_clipboard_buttons(strip, clipboard_group, p).push(bubble_divider(p));
    }

    strip = strip
        .push(bubble_svg_button(
            BLOCK_BUBBLE_DELETE_ID,
            icons::TRASH_SVG,
            p.spell_error,
            spec.selection_actions.on_delete,
            p,
        ))
        .push(bubble_divider(p))
        .push(bubble_svg_button(
            spec.insert_id,
            icons::PLUS_SVG,
            p.ink,
            spec.on_insert_below,
            p,
        ));

    floating_action_bubble(spec.bubble_id, strip, Length::Shrink, None, p)
}
