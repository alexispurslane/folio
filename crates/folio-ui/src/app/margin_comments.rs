//! Per-block flag actions, right-margin stacked comment chain decks, and inline multi-line
//! chain editor (`iced::widget::text_editor`).
//!
//! Each block's flag-tagged comment chains live in the right margin gutter next to the block:
//! - Resting state (pointer away from both the block and its margin card): muted ink,
//!   transparent background, no drop shadow, and a 1 px hairline outline. Multiple notes or
//!   chains tuck into a quiet stacked deck with bottom edge peeks and a `+N` badge.
//! - Active/hovered state (pointer over the block or margin card): lifts into Folio's paper
//!   card with a drop shadow, zero 1 px outline, and fans ONE compact two-line summary card
//!   per distinct flag chain (showing a turn count pill when a chain has multiple notes).
//! - Expanded chain state (on click or Block Menu / Command Palette action): displays every
//!   turn in the chain chronologically inside a scrollable list with per-turn Edit and Delete
//!   actions, an optional Author input, and a wrapping `text_editor` box that grows from ~56 px
//!   to 220 px (`Enter` inserts a newline; `Ctrl+Enter` or `Cmd+Enter` saves; `Escape` cancels).
//! - Narrow right margin gutter (`< 160 px`): renders a compact right-edge pill that expands
//!   into the elevated floating chain summary cards on hover or the full chain on click.

use super::widgets::truncate;
use super::{ActiveOverlay, FolioApp, Message};
use crate::doc_widget::UnclampedPin;
use crate::kit;
use crate::render_list::{DOCUMENT_TOP_PADDING_PX, VisibleBlockRect};
use crate::theme::ThemePalette;
use crate::workspace::PaneId;
use folio_core::{BlockComment, BlockFlags, DocumentBuffer, EditOrigin, group_comment_chains};
use folio_typo::{TypographyConfig, clamped_frame_typography};
use iced::border::Radius;
use iced::keyboard;
use iced::widget::{
    Id, button, column, container, mouse_area, opaque, row, scrollable, space, text, text_editor,
};
use iced::{Alignment, Background, Border, Color, Element, Length, Shadow, Size, Task};

/// Minimum right-margin gutter width (logical pixels) before collapsing to a compact pill.
pub const MARGIN_GUTTER_MIN_WIDE_PX: f32 = 160.0;

/// Widget ID for the active inline margin comment chain editor card.
pub const MARGIN_COMMENT_EDITOR_ID: &str = "margin-comment-editor-card";

/// Widget ID for the auto-focused growing multi-line text box inside the comment chain card.
pub const MARGIN_COMMENT_INPUT_ID: &str = "margin-comment-editor-input";

/// Widget ID for the optional author label input inside the comment chain card.
pub const MARGIN_COMMENT_AUTHOR_ID: &str = "margin-comment-editor-author";

/// Widget ID for the Block Menu's `Todo ▸` hover submenu trigger row.
pub const BLOCK_MENU_FLAG_TODO_ID: &str = "block-menu-flag-todo";

/// Widget ID for the Block Menu's `Critique ▸` hover submenu trigger row.
pub const BLOCK_MENU_FLAG_CRITIQUE_ID: &str = "block-menu-flag-critique";

/// Widget ID for the Block Menu Todo submenu's `Mark` toggle row.
pub const BLOCK_MENU_TOGGLE_TODO_ID: &str = "block-menu-toggle-todo";

/// Widget ID for the Block Menu Todo submenu's `Comment` action row.
pub const BLOCK_MENU_EDIT_TODO_NOTE_ID: &str = "block-menu-edit-todo-note";

/// Widget ID for the Block Menu Critique submenu's `Mark` toggle row.
pub const BLOCK_MENU_TOGGLE_CRITIQUE_ID: &str = "block-menu-toggle-critique";

/// Widget ID for the Block Menu Critique submenu's `Comment` action row.
pub const BLOCK_MENU_EDIT_CRITIQUE_NOTE_ID: &str = "block-menu-edit-critique-note";

/// Widget ID for the Block Menu's `Synopsis ▸` hover submenu trigger row.
pub const BLOCK_MENU_FLAG_SYNOPSIS_ID: &str = "block-menu-flag-synopsis";

/// Widget ID for the Block Menu Synopsis submenu's `Mark` toggle row.
pub const BLOCK_MENU_TOGGLE_SYNOPSIS_ID: &str = "block-menu-toggle-synopsis";

/// Widget ID for the Block Menu Synopsis submenu's `Comment` action row.
pub const BLOCK_MENU_EDIT_SYNOPSIS_NOTE_ID: &str = "block-menu-edit-synopsis-note";

/// Widget ID for the Block Menu's `Omitted ▸` hover submenu trigger row.
pub const BLOCK_MENU_FLAG_OMITTED_ID: &str = "block-menu-flag-omitted";

/// Widget ID for the Block Menu Omitted submenu's `Mark` toggle row.
pub const BLOCK_MENU_TOGGLE_OMITTED_ID: &str = "block-menu-toggle-omitted";

/// Widget ID for the Block Menu Omitted submenu's `Comment` action row.
pub const BLOCK_MENU_EDIT_OMITTED_NOTE_ID: &str = "block-menu-edit-omitted-note";

/// Widget ID for the Block Menu's `Alt ▸` hover submenu trigger row.
pub const BLOCK_MENU_FLAG_ALT_ID: &str = "block-menu-flag-alt";

/// Widget ID for the Block Menu Alt submenu's `Mark` toggle row.
pub const BLOCK_MENU_TOGGLE_ALT_ID: &str = "block-menu-toggle-alt";

/// Widget ID for the Block Menu Alt submenu's `Comment` action row.
pub const BLOCK_MENU_EDIT_ALT_NOTE_ID: &str = "block-menu-edit-alt-note";

/// Widget IDs for quiet Alt line cycling controls inside the expanded Alt margin card.
pub const MARGIN_ALT_PREV_ID: &str = "margin-alt-editor-prev";
pub const MARGIN_ALT_NEXT_ID: &str = "margin-alt-editor-next";
pub const MARGIN_ALT_SAVE_ID: &str = "margin-alt-editor-save";

/// User actions for per-block flags, right-margin comment chains, and the inline chain editor.
#[derive(Debug, Clone, PartialEq)]
pub enum BlockFlagAction {
    ToggleFlag {
        pane_id: PaneId,
        block_idx: usize,
        flag: BlockFlags,
    },
    OpenCommentEditor {
        pane_id: PaneId,
        block_idx: usize,
        comment_idx: Option<usize>,
        default_flags: BlockFlags,
    },
    EditChainTurn(usize),
    DeleteChainTurn(usize),
    CancelTurnEdit,
    CommentEditorAction(text_editor::Action),
    CommentDraftChanged(String),
    CommentAuthorChanged(String),
    SaveComment,
    DeleteComment,
    CloseCommentEditor,
    HoverDeck(Option<(PaneId, usize)>),
}

/// Ephemeral UI state while inspecting, replying to, or editing one right-margin comment chain.
#[derive(Debug)]
pub struct CommentEditorState {
    pub pane_id: PaneId,
    pub block_id: u64,
    pub block_idx: usize,
    pub editing_idx: Option<usize>,
    pub flags: BlockFlags,
    pub author: String,
    pub content: text_editor::Content,
}

/// One visible block carrying at least one flag-tagged comment to render in the right margin.
#[derive(Debug, Clone, PartialEq)]
pub struct VisibleCommentAnchor {
    pub block_idx: usize,
    pub block_id: u64,
    pub block_y: f32,
    pub block_height: f32,
    pub margin_right_x: f32,
    pub flags: BlockFlags,
    pub comments: Vec<BlockComment>,
}

/// Resolved right-margin placement for one block's comment card or narrow-gutter pill.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MarginCommentPlacement {
    WideCard { x: f32, y: f32, width: f32 },
    NarrowPill { x: f32, y: f32, popover_x: f32 },
}

/// Computes deterministic right-margin placement from the manuscript column edge and pane width.
pub fn compute_margin_comment_placement(
    margin_right_x: f32,
    block_y: f32,
    vp_w: f32,
    min_y: f32,
) -> MarginCommentPlacement {
    let y = block_y.max(min_y);
    let gutter_x = margin_right_x + 18.0;
    let avail_w = vp_w - gutter_x - 14.0;
    if avail_w >= MARGIN_GUTTER_MIN_WIDE_PX {
        MarginCommentPlacement::WideCard {
            x: gutter_x,
            y,
            width: avail_w.clamp(MARGIN_GUTTER_MIN_WIDE_PX, 224.0),
        }
    } else {
        let pill_w = 34.0_f32;
        let card_w = 216.0_f32.min((vp_w - 16.0).max(160.0));
        MarginCommentPlacement::NarrowPill {
            x: (vp_w - pill_w - 6.0).max(8.0),
            y: y + 2.0,
            popover_x: (vp_w - card_w - 8.0).max(8.0),
        }
    }
}

/// Key binding mapper for the multi-line margin comment `text_editor`:
/// plain `Enter` inserts a newline; `Ctrl+Enter` or `Cmd+Enter` submits and saves.
pub fn margin_comment_key_binding(
    key_press: text_editor::KeyPress,
) -> Option<text_editor::Binding<Message>> {
    if !matches!(key_press.status, text_editor::Status::Focused { .. }) {
        return None;
    }
    let is_enter = matches!(
        key_press.key,
        keyboard::Key::Named(keyboard::key::Named::Enter)
    ) || matches!(
        key_press.physical_key,
        keyboard::key::Physical::Code(
            keyboard::key::Code::Enter | keyboard::key::Code::NumpadEnter
        )
    );
    if is_enter
        && (key_press.modifiers.control() || key_press.modifiers.logo())
        && !key_press.modifiers.alt()
    {
        return Some(text_editor::Binding::Custom(Message::BlockFlag(
            BlockFlagAction::SaveComment,
        )));
    }
    text_editor::Binding::from_key_press(key_press)
}

/// Viewport slice parameters passed to [`collect_visible_comment_anchors`].
#[derive(Debug, Clone, Copy)]
pub struct MarginViewportSlice<'a> {
    pub scroll_y: f64,
    pub vp_w: f32,
    pub vp_h: f32,
    pub typo: &'a TypographyConfig,
}

/// Collects visible blocks that have margin comments in strictly `O(viewport)` time.
///
/// Uses live measured `visible_blocks` geometry when available, falling back to `BlockSumTree`
/// estimated offsets on the first headless frame before GPU draw runs.
pub fn collect_visible_comment_anchors(
    doc: &DocumentBuffer,
    visible_blocks: &[VisibleBlockRect],
    vp: MarginViewportSlice<'_>,
) -> Vec<VisibleCommentAnchor> {
    let mut anchors = Vec::new();
    let total = doc.block_count();
    if !visible_blocks.is_empty() {
        let visible_right_x = visible_blocks
            .iter()
            .filter(|r| r.block_idx < total)
            .map(|r| r.x + r.width)
            .fold(0.0_f32, f32::max);
        for br in visible_blocks {
            if br.block_idx >= total {
                continue;
            }
            let b = doc.block(br.block_idx);
            let ann = doc.block_annotations_or_empty(b.id);
            if ann.comments().is_empty() {
                continue;
            }
            anchors.push(VisibleCommentAnchor {
                block_idx: br.block_idx,
                block_id: b.id,
                block_y: br.y,
                block_height: br.height,
                margin_right_x: (br.x + br.width).max(visible_right_x),
                flags: ann.flags(),
                comments: ann.comments().to_vec(),
            });
        }
        return anchors;
    }

    let frame_typo = clamped_frame_typography(vp.typo, vp.vp_w.max(240.0));
    let margin_x = folio_typo::responsive_centered_margin_x(vp.vp_w.max(240.0), frame_typo.measure_px);
    let margin_right_x = margin_x + frame_typo.measure_px;
    let range = doc.visible_blocks(vp.scroll_y.max(0.0), f64::from(vp.vp_h.max(120.0)));
    for idx in range {
        let b = doc.block(idx);
        let ann = doc.block_annotations_or_empty(b.id);
        if ann.comments().is_empty() {
            continue;
        }
        let block_y = (doc.block_y_offset(idx) + f64::from(DOCUMENT_TOP_PADDING_PX) - vp.scroll_y)
            as f32;
        anchors.push(VisibleCommentAnchor {
            block_idx: idx,
            block_id: b.id,
            block_y,
            block_height: b.height(),
            margin_right_x,
            flags: ann.flags(),
            comments: ann.comments().to_vec(),
        });
    }
    anchors
}

/// Resting margin card container style: transparent background, no shadow, thin 1 px outline.
pub fn resting_comment_card_style(p: ThemePalette) -> container::Style {
    container::Style {
        background: None,
        border: Border {
            color: kit::rgba(p.border),
            width: 1.0,
            radius: 6.0.into(),
        },
        shadow: Shadow::default(),
        ..container::Style::default()
    }
}

/// Hovered / active margin card container style: derived from [`kit::elevated_popover_surface`]
/// (paper fill and theme-aware drop shadow) while dropping the 1 px outline.
pub fn elevated_comment_card_style(p: ThemePalette) -> container::Style {
    let mut style = kit::elevated_popover_surface(p);
    style.border = Border {
        color: Color::TRANSPARENT,
        width: 0.0,
        radius: 8.0.into(),
    };
    style
}

fn flag_dot<'a>(color: Color) -> Element<'a, Message> {
    container(space::horizontal())
        .width(Length::Fixed(5.5))
        .height(Length::Fixed(5.5))
        .style(move |_| container::Style {
            background: Some(Background::Color(color)),
            border: Border {
                radius: 3.0.into(),
                ..Border::default()
            },
            ..container::Style::default()
        })
        .into()
}

fn comment_eyebrow<'a>(
    flags: BlockFlags,
    badge_label: Option<String>,
    elevated: bool,
    p: ThemePalette,
) -> Element<'a, Message> {
    let accent = if elevated {
        kit::rgba(p.primary_flag_accent(flags))
    } else {
        kit::rgba(p.muted_ink)
    };
    let dot_col = if elevated {
        accent
    } else {
        kit::rgba_alpha(p.muted_ink, 0.6)
    };
    let label = flags.display_labels().to_ascii_uppercase();
    let mut r = row![
        flag_dot(dot_col),
        text(label)
            .size(9.5)
            .font(kit::ui_font_semibold())
            .wrapping(text::Wrapping::None)
            .color(accent),
    ]
    .spacing(5)
    .align_y(Alignment::Center);

    if let Some(badge_text) = badge_label {
        let badge = container(
            text(badge_text)
                .size(9.0)
                .wrapping(text::Wrapping::None)
                .color(kit::rgba(p.muted_ink)),
        )
        .padding([1, 5])
        .style(move |_| container::Style {
            background: if elevated {
                Some(Background::Color(kit::rgba(p.chrome_bg)))
            } else {
                None
            },
            border: Border {
                color: kit::rgba(p.border),
                width: if elevated { 0.0 } else { 1.0 },
                radius: 8.0.into(),
            },
            ..container::Style::default()
        });
        r = r.push(space::horizontal()).push(badge);
    }
    r.width(Length::Fill).into()
}

fn format_turn_preview(comment: &BlockComment, max_chars: usize) -> String {
    let flat = comment.text.to_string().replace('\n', " ");
    let collapsed = flat.split_whitespace().collect::<Vec<_>>().join(" ");
    let combined = match comment.author.as_deref() {
        Some(author) => format!("{author}: {collapsed}"),
        None => collapsed,
    };
    truncate(&combined, max_chars)
}

struct SummaryCardSpec<'a> {
    card_id: String,
    flags: BlockFlags,
    badge_label: Option<String>,
    preview: String,
    elevated: bool,
    on_press: Message,
    palette: ThemePalette,
    _marker: std::marker::PhantomData<&'a ()>,
}

fn render_summary_card<'a>(spec: SummaryCardSpec<'a>) -> Element<'a, Message> {
    let p = spec.palette;
    let body_col = if spec.elevated { p.ink } else { p.muted_ink };
    let body = column![
        comment_eyebrow(spec.flags, spec.badge_label, spec.elevated, p),
        text(spec.preview)
            .size(11.5)
            .wrapping(text::Wrapping::Word)
            .color(kit::rgba(body_col)),
    ]
    .spacing(3)
    .width(Length::Fill);

    let clickable = button(body)
        .width(Length::Fill)
        .padding(if spec.elevated { [8, 10] } else { [7, 9] })
        .style(move |_, _| button::Style {
            background: None,
            text_color: kit::rgba(body_col),
            border: Border::default(),
            ..button::Style::default()
        })
        .on_press(spec.on_press);

    let elevated = spec.elevated;
    container(clickable)
        .id(Id::from(spec.card_id))
        .width(Length::Fill)
        .style(move |_| {
            if elevated {
                elevated_comment_card_style(p)
            } else {
                resting_comment_card_style(p)
            }
        })
        .into()
}

fn tucked_deck_edge<'a>(
    inset_x: u16,
    height_px: f32,
    radius_px: f32,
    p: ThemePalette,
) -> Element<'a, Message> {
    let border_col = kit::rgba(p.border);
    let bottom_radii = Radius {
        top_left: 0.0,
        top_right: 0.0,
        bottom_right: radius_px,
        bottom_left: radius_px,
    };
    container(
        container(space::horizontal())
            .width(Length::Fill)
            .height(Length::Fixed(height_px))
            .style(move |_| container::Style {
                background: None,
                border: Border {
                    color: border_col,
                    width: 1.0,
                    radius: bottom_radii,
                },
                ..container::Style::default()
            }),
    )
    .padding([0, inset_x])
    .width(Length::Fill)
    .into()
}

fn render_resting_deck<'a>(
    pane_id: PaneId,
    anchor: &VisibleCommentAnchor,
    width: f32,
    p: ThemePalette,
) -> Element<'a, Message> {
    let first = &anchor.comments[0];
    let extra = anchor.comments.len().saturating_sub(1);
    let front = render_summary_card(SummaryCardSpec {
        card_id: format!("margin-comment-card-{}-0", anchor.block_idx),
        flags: first.flags,
        badge_label: (extra > 0).then(|| format!("+{extra}")),
        preview: format_turn_preview(first, 96),
        elevated: false,
        on_press: Message::BlockFlag(BlockFlagAction::OpenCommentEditor {
            pane_id,
            block_idx: anchor.block_idx,
            comment_idx: None,
            default_flags: first.flags,
        }),
        palette: p,
        _marker: std::marker::PhantomData,
    });
    let mut stack_col = column![front].spacing(0).width(Length::Fixed(width));
    if extra >= 1 {
        stack_col = stack_col.push(tucked_deck_edge(7, 5.0, 6.0, p));
    }
    if extra >= 2 {
        stack_col = stack_col.push(tucked_deck_edge(14, 4.0, 5.0, p));
    }
    stack_col.into()
}

fn render_alt_controls_row<'a>(
    block_idx: usize,
    prev_id: String,
    next_id: String,
    save_id: String,
    p: ThemePalette,
) -> Element<'a, Message> {
    row![
        subtle_link_btn(
            prev_id,
            "Prev",
            Message::CycleAltLine {
                block_idx,
                forward: false,
            },
            p,
        ),
        subtle_link_btn(
            next_id,
            "Next",
            Message::CycleAltLine {
                block_idx,
                forward: true,
            },
            p,
        ),
        space::horizontal(),
        subtle_link_btn(save_id, "Save as Alt", Message::AddAltLine(block_idx), p),
    ]
    .spacing(4)
    .align_y(Alignment::Center)
    .width(Length::Fill)
    .into()
}

fn render_fanned_cards<'a>(
    pane_id: PaneId,
    anchor: &VisibleCommentAnchor,
    width: f32,
    p: ThemePalette,
) -> Element<'a, Message> {
    let chains = group_comment_chains(&anchor.comments);
    let mut col = column![].spacing(6).width(Length::Fixed(width));
    for (chain_idx, chain) in chains.iter().enumerate() {
        let count = chain.entries.len();
        let latest = chain.entries[count - 1].1;
        let badge_label = (count > 1).then(|| format!("{count} notes"));
        let card_id = format!("margin-comment-card-{}-{chain_idx}", anchor.block_idx);
        let on_press = Message::BlockFlag(BlockFlagAction::OpenCommentEditor {
            pane_id,
            block_idx: anchor.block_idx,
            comment_idx: None,
            default_flags: chain.flags,
        });
        if chain.flags.contains(folio_core::BlockFlags::ALT) {
            let body_col = p.ink;
            let top_btn = button(
                column![
                    comment_eyebrow(chain.flags, badge_label, true, p),
                    text(format_turn_preview(latest, 92))
                        .size(11.5)
                        .wrapping(text::Wrapping::Word)
                        .color(kit::rgba(body_col)),
                ]
                .spacing(3)
                .width(Length::Fill),
            )
            .width(Length::Fill)
            .padding([8, 10])
            .style(move |_, _| button::Style {
                background: None,
                text_color: kit::rgba(body_col),
                border: Border::default(),
                ..button::Style::default()
            })
            .on_press(on_press);
            let footer = container(render_alt_controls_row(
                anchor.block_idx,
                format!("margin-alt-prev-{}", anchor.block_idx),
                format!("margin-alt-next-{}", anchor.block_idx),
                format!("margin-alt-save-{}", anchor.block_idx),
                p,
            ))
            .padding([4, 8])
            .width(Length::Fill);
            col = col.push(
                container(column![top_btn, kit::hairline_h(p.border), footer].width(Length::Fill))
                    .id(Id::from(card_id))
                    .width(Length::Fill)
                    .style(move |_| elevated_comment_card_style(p)),
            );
        } else {
            col = col.push(render_summary_card(SummaryCardSpec {
                card_id,
                flags: chain.flags,
                badge_label,
                preview: format_turn_preview(latest, 92),
                elevated: true,
                on_press,
                palette: p,
                _marker: std::marker::PhantomData,
            }));
        }
    }
    col.into()
}

fn hover_pill_button_style(
    status: button::Status,
    p: ThemePalette,
    outlined: bool,
    radius: f32,
) -> button::Style {
    let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
    button::Style {
        background: hovered.then(|| Background::Color(kit::rgba(p.chrome_bg))),
        text_color: kit::rgba(if hovered { p.ink } else { p.muted_ink }),
        border: Border {
            color: if outlined {
                kit::rgba(if hovered { p.accent } else { p.border })
            } else {
                Color::TRANSPARENT
            },
            width: if outlined { 1.0 } else { 0.0 },
            radius: radius.into(),
        },
        ..button::Style::default()
    }
}

fn render_narrow_pill<'a>(
    pane_id: PaneId,
    anchor: &VisibleCommentAnchor,
    p: ThemePalette,
) -> Element<'a, Message> {
    let first = &anchor.comments[0];
    let total = anchor.comments.len();
    let pill_id = format!("margin-comment-pill-{}", anchor.block_idx);
    let mut inner = row![flag_dot(kit::rgba_alpha(p.muted_ink, 0.75))]
        .spacing(4)
        .align_y(Alignment::Center);
    if total > 1 {
        inner = inner.push(
            text(total.to_string())
                .size(10.0)
                .wrapping(text::Wrapping::None)
                .color(kit::rgba(p.muted_ink)),
        );
    }
    let btn = button(inner)
        .padding(if total > 1 { [5, 8] } else { [7, 9] })
        .style(move |_, status| hover_pill_button_style(status, p, true, 10.0))
        .on_press(Message::BlockFlag(BlockFlagAction::OpenCommentEditor {
            pane_id,
            block_idx: anchor.block_idx,
            comment_idx: None,
            default_flags: first.flags,
        }));
    container(btn).id(Id::from(pill_id)).into()
}

fn subtle_link_btn<'a>(
    id_str: String,
    label: &'static str,
    on_press: Message,
    p: ThemePalette,
) -> Element<'a, Message> {
    let btn = button(
        text(label)
            .size(10.0)
            .wrapping(text::Wrapping::None)
            .color(kit::rgba(p.muted_ink)),
    )
    .padding([1, 4])
    .style(move |_, status| hover_pill_button_style(status, p, false, 4.0))
    .on_press(on_press);
    container(btn).id(Id::from(id_str)).into()
}

fn render_chain_turn_row<'a>(
    cidx: usize,
    comment: &BlockComment,
    is_editing: bool,
    p: ThemePalette,
) -> Element<'a, Message> {
    let author_label = comment.author.as_deref().unwrap_or("Anonymous");
    let mut header = row![
        text(author_label.to_owned())
            .size(10.5)
            .font(kit::ui_font_semibold())
            .color(kit::rgba(p.muted_ink)),
    ]
    .spacing(6)
    .align_y(Alignment::Center);
    header = header.push(space::horizontal());
    if is_editing {
        header = header.push(
            text("Editing")
                .size(10.0)
                .font(kit::ui_font_semibold())
                .color(kit::rgba(p.accent)),
        );
    } else {
        header = header
            .push(subtle_link_btn(
                format!("margin-chain-edit-{cidx}"),
                "Edit",
                Message::BlockFlag(BlockFlagAction::EditChainTurn(cidx)),
                p,
            ))
            .push(subtle_link_btn(
                format!("margin-chain-delete-{cidx}"),
                "Delete",
                Message::BlockFlag(BlockFlagAction::DeleteChainTurn(cidx)),
                p,
            ));
    }

    column![
        header.width(Length::Fill),
        text(comment.text.to_string())
            .size(11.5)
            .wrapping(text::Wrapping::Word)
            .color(kit::rgba(p.ink)),
    ]
    .spacing(3)
    .width(Length::Fill)
    .into()
}

fn render_chain_composer<'a>(
    ed: &'a CommentEditorState,
    has_prior_turns: bool,
    show_shortcut_hint: bool,
    p: ThemePalette,
) -> Element<'a, Message> {
    let author_input = kit::text_field(
        "Anonymous",
        &ed.author,
        |s| Message::BlockFlag(BlockFlagAction::CommentAuthorChanged(s)),
        p,
    )
    .id(Id::new(MARGIN_COMMENT_AUTHOR_ID))
    .size(10.5)
    .padding([4, 7]);

    let placeholder = if ed.editing_idx.is_some() {
        "Edit note…"
    } else if has_prior_turns {
        "Write a reply…"
    } else {
        "Write a margin note…"
    };

    let editor = text_editor(&ed.content)
        .id(Id::new(MARGIN_COMMENT_INPUT_ID))
        .placeholder(placeholder)
        .wrapping(text::Wrapping::Word)
        .height(Length::Shrink)
        .min_height(56.0)
        .max_height(220.0)
        .size(12.0)
        .padding([6, 8])
        .key_binding(margin_comment_key_binding)
        .style(move |_, status| kit::text_editor_style(status, p))
        .on_action(|action| Message::BlockFlag(BlockFlagAction::CommentEditorAction(action)));

    let hint_text = if cfg!(target_os = "macos") {
        "⌘↵"
    } else {
        "Ctrl+↵"
    };
    let cancel_msg = if ed.editing_idx.is_some() && has_prior_turns {
        Message::BlockFlag(BlockFlagAction::CancelTurnEdit)
    } else {
        Message::BlockFlag(BlockFlagAction::CloseCommentEditor)
    };
    let primary_label = if ed.editing_idx.is_some() || !has_prior_turns {
        "Save"
    } else {
        "Reply"
    };

    let cancel_btn = button(
        text("Cancel")
            .size(11.0)
            .wrapping(text::Wrapping::None)
            .color(kit::rgba(p.ink)),
    )
    .padding([4, 7])
    .style(move |_, status| kit::secondary_button_style(status, p))
    .on_press(cancel_msg);

    let save_btn = button(
        text(primary_label)
            .size(11.0)
            .wrapping(text::Wrapping::None)
            .color(kit::on_accent_color(p)),
    )
    .padding([4, 9])
    .style(move |_, status| kit::primary_button_style(status, p))
    .on_press(Message::BlockFlag(BlockFlagAction::SaveComment));

    let mut actions = row![].spacing(5).align_y(Alignment::Center);
    if show_shortcut_hint {
        actions = actions.push(
            text(hint_text)
                .size(9.5)
                .wrapping(text::Wrapping::None)
                .color(kit::rgba(p.muted_ink)),
        );
    }
    actions = actions
        .push(space::horizontal())
        .push(cancel_btn)
        .push(save_btn);

    column![author_input, editor, actions]
        .spacing(6)
        .width(Length::Fill)
        .into()
}

impl FolioApp {
    pub(super) fn handle_block_flag_action(&mut self, action: BlockFlagAction) -> Task<Message> {
        match action {
            BlockFlagAction::ToggleFlag {
                pane_id,
                block_idx,
                flag,
            } => self.toggle_flag_on_block(pane_id, block_idx, flag),
            BlockFlagAction::OpenCommentEditor {
                pane_id,
                block_idx,
                comment_idx,
                default_flags,
            } => self.open_margin_comment_editor(pane_id, block_idx, comment_idx, default_flags),
            BlockFlagAction::EditChainTurn(cidx) => self.begin_editing_chain_turn(cidx),
            BlockFlagAction::DeleteChainTurn(cidx) => self.delete_chain_turn(cidx),
            BlockFlagAction::CancelTurnEdit => {
                let default_author = self.settings.author.default_comment_author();
                if let Some(ed) = self.overlay.as_comment_editor_mut() {
                    ed.editing_idx = None;
                    ed.author = default_author;
                    ed.content = text_editor::Content::new();
                }
                self.focus_popup_input_for_pointer(MARGIN_COMMENT_INPUT_ID)
            }
            BlockFlagAction::CommentEditorAction(ed_action) => {
                let explicit_click = matches!(ed_action, text_editor::Action::Click(_));
                if let Some(ed) = self.overlay.as_comment_editor_mut() {
                    ed.content.perform(ed_action);
                }
                if explicit_click && !self.should_auto_focus_chrome_input() {
                    iced_winit::platform_ime::request_show_keyboard();
                }
                Task::none()
            }
            BlockFlagAction::CommentDraftChanged(draft) => {
                if let Some(ed) = self.overlay.as_comment_editor_mut() {
                    ed.content = text_editor::Content::with_text(&draft);
                }
                Task::none()
            }
            BlockFlagAction::CommentAuthorChanged(author) => {
                if let Some(ed) = self.overlay.as_comment_editor_mut() {
                    ed.author = author;
                }
                Task::none()
            }
            BlockFlagAction::SaveComment => self.save_margin_comment_editor(),
            BlockFlagAction::DeleteComment => self.delete_margin_comment_editor(),
            BlockFlagAction::CloseCommentEditor => {
                self.overlay.close_comment_editor();
                self.focus_editor()
            }
            BlockFlagAction::HoverDeck(hovered) => {
                self.hover.margin_comment = hovered;
                Task::none()
            }
        }
    }

    fn toggle_flag_on_block(
        &mut self,
        pane_id: PaneId,
        block_idx: usize,
        flag: BlockFlags,
    ) -> Task<Message> {
        self.overlay.close_block_menu();
        self.focus_pane_and_sync(pane_id);
        let Some(tab_entry) = self.workspace.active_tab_of(pane_id).cloned() else {
            return Task::none();
        };
        let Some(tab) = self.tab_models.get_mut(&tab_entry.tab_id) else {
            return Task::none();
        };
        let cur = tab.session.cursor;
        tab.clear_block_selection();
        let doc_handle = tab.doc.clone();
        let (now_set, changed) = doc_handle.edit(EditOrigin::User, |doc| {
            let ver_before = doc.version();
            let set = doc.toggle_block_flag(block_idx, flag, cur);
            (set, doc.version() != ver_before)
        });
        if changed {
            tab.images_layout_epoch = tab.images_layout_epoch.wrapping_add(1);
        }
        if changed {
            self.mark_document_dirty(tab_entry.doc_id);
            self.refresh_active_doc_map();
            self.status_toast = if now_set {
                format!("Flagged block as {}", flag.display_labels())
            } else {
                format!("Cleared {} flag", flag.display_labels())
            };
        }
        self.focus_editor()
    }

    fn read_block_comment_by_id(
        &self,
        pane_id: PaneId,
        block_id: u64,
        comment_idx: usize,
    ) -> Option<BlockComment> {
        self.workspace
            .active_tab_of(pane_id)
            .and_then(|t| self.tab_models.get(&t.tab_id))
            .and_then(|tab| {
                tab.doc.read(|doc| {
                    doc.block_annotations(block_id)
                        .and_then(|ann| ann.comments().get(comment_idx).cloned())
                })
            })
    }

    fn resolve_block_id(&self, pane_id: PaneId, block_idx: usize) -> Option<u64> {
        self.workspace
            .active_tab_of(pane_id)
            .and_then(|t| self.tab_models.get(&t.tab_id))
            .and_then(|tab| {
                tab.doc
                    .read(|doc| (block_idx < doc.block_count()).then(|| doc.block(block_idx).id))
            })
    }

    fn open_margin_comment_editor(
        &mut self,
        pane_id: PaneId,
        block_idx: usize,
        comment_idx: Option<usize>,
        default_flags: BlockFlags,
    ) -> Task<Message> {
        self.focus_pane_and_sync(pane_id);
        let block_id = self.resolve_block_id(pane_id, block_idx).unwrap_or(0);
        let (editing_idx, flags, author, content) = if let Some(idx) = comment_idx
            && let Some(c) = self.read_block_comment_by_id(pane_id, block_id, idx)
        {
            (
                Some(idx),
                c.flags,
                c.author.unwrap_or_default(),
                text_editor::Content::with_text(&c.text.to_string()),
            )
        } else {
            (
                None,
                default_flags,
                self.settings.author.default_comment_author(),
                text_editor::Content::new(),
            )
        };

        self.open_overlay(ActiveOverlay::CommentEditor(Box::new(CommentEditorState {
            pane_id,
            block_id,
            block_idx,
            editing_idx,
            flags,
            author,
            content,
        })));
        self.focus_popup_input_for_pointer(MARGIN_COMMENT_INPUT_ID)
    }

    fn begin_editing_chain_turn(&mut self, cidx: usize) -> Task<Message> {
        let Some((pane_id, block_id, flags)) = self
            .overlay
            .as_comment_editor()
            .map(|ed| (ed.pane_id, ed.block_id, ed.flags))
        else {
            return Task::none();
        };
        let Some(c) = self.read_block_comment_by_id(pane_id, block_id, cidx) else {
            return Task::none();
        };
        if c.flags != flags {
            return Task::none();
        }
        if let Some(ed) = self.overlay.as_comment_editor_mut() {
            ed.editing_idx = Some(cidx);
            ed.author = c.author.unwrap_or_default();
            ed.content = text_editor::Content::with_text(&c.text.to_string());
        }
        self.focus_popup_input_for_pointer(MARGIN_COMMENT_INPUT_ID)
    }

    fn delete_chain_turn(&mut self, cidx: usize) -> Task<Message> {
        let Some((pane_id, block_id, hint_idx, flags)) = self
            .overlay
            .as_comment_editor()
            .map(|ed| (ed.pane_id, ed.block_id, ed.block_idx, ed.flags))
        else {
            return Task::none();
        };
        let (changed, remaining_in_chain) =
            self.mutate_comment_block(pane_id, |doc, cur| {
                let Some(block_idx) = doc.block_index_by_id(block_id, Some(hint_idx)) else {
                    return (false, 0);
                };
                let removed = if flags.contains(BlockFlags::ALT) {
                    doc.delete_alt(block_idx, cidx, cur).is_some()
                } else {
                    doc.remove_block_comment(block_idx, cidx, cur)
                };
                let left = doc
                    .block_annotations_or_empty(block_id)
                    .comments()
                    .iter()
                    .filter(|c| c.flags == flags)
                    .count();
                (removed, left)
            });
        if !changed {
            return Task::none();
        }
        if remaining_in_chain == 0 {
            self.overlay.close_comment_editor();
            return self.focus_editor();
        }
        let default_author = self.settings.author.default_comment_author();
        if let Some(ed) = self.overlay.as_comment_editor_mut() {
            match ed.editing_idx {
                Some(e) if e == cidx => {
                    ed.editing_idx = None;
                    ed.author = default_author;
                    ed.content = text_editor::Content::new();
                }
                Some(e) if e > cidx => {
                    ed.editing_idx = Some(e - 1);
                }
                _ => {}
            }
        }
        self.focus_popup_input_for_pointer(MARGIN_COMMENT_INPUT_ID)
    }

    pub(super) fn mutate_comment_block<R>(
        &mut self,
        pane_id: PaneId,
        mutate: impl FnOnce(&mut folio_core::DocumentBuffer, folio_core::DocPos) -> (bool, R),
    ) -> (bool, R)
    where
        R: Default,
    {
        let Some(tab_entry) = self.workspace.active_tab_of(pane_id).cloned() else {
            return (false, R::default());
        };
        let Some(tab) = self.tab_models.get_mut(&tab_entry.tab_id) else {
            return (false, R::default());
        };
        let cur = tab.session.cursor;
        let doc_handle = tab.doc.clone();
        let (changed, extra) = doc_handle.edit(EditOrigin::User, |doc| mutate(doc, cur));
        tab.images_layout_epoch = tab.images_layout_epoch.wrapping_add(1);
        if changed {
            self.mark_document_dirty(tab_entry.doc_id);
            self.refresh_active_doc_map();
        }
        (changed, extra)
    }

    fn save_margin_comment_editor(&mut self) -> Task<Message> {
        let Some(ed) = self.overlay.take_comment_editor() else {
            return Task::none();
        };
        let body = ed.content.text().replace("\r\n", "\n");
        let author_trimmed = ed.author.trim();
        let author_opt = (!author_trimmed.is_empty()).then_some(author_trimmed);
        let comment = BlockComment::with_author(ed.flags, author_opt, body);
        let _ = self.mutate_comment_block(ed.pane_id, |doc, cur| {
            let Some(block_idx) = doc.block_index_by_id(ed.block_id, Some(ed.block_idx)) else {
                return (false, ());
            };
            let changed = if let Some(cidx) = ed.editing_idx {
                doc.replace_block_comment(block_idx, cidx, comment, cur)
            } else {
                doc.push_block_comment(block_idx, comment, cur)
            };
            (changed, ())
        });
        self.focus_editor()
    }

    fn delete_margin_comment_editor(&mut self) -> Task<Message> {
        let Some(ed) = self.overlay.take_comment_editor() else {
            return Task::none();
        };
        let _ = self.mutate_comment_block(ed.pane_id, |doc, cur| {
            let Some(block_idx) = doc.block_index_by_id(ed.block_id, Some(ed.block_idx)) else {
                return (false, ());
            };
            let changed = if let Some(cidx) = ed.editing_idx {
                if ed.flags.contains(BlockFlags::ALT) {
                    doc.delete_alt(block_idx, cidx, cur).is_some()
                } else {
                    doc.remove_block_comment(block_idx, cidx, cur)
                }
            } else {
                doc.clear_block_flag(block_idx, ed.flags, cur)
            };
            (changed, ())
        });
        self.focus_editor()
    }

    pub(super) fn handle_add_alt_line(&mut self, block_idx: usize) -> Task<Message> {
        let pane_id = self.workspace.focused_pane;
        let editor_open = self.overlay.as_comment_editor().is_some();
        let (changed, block_len) = self.mutate_comment_block(pane_id, |doc, cur| {
            let Some(_) = doc.add_alt(block_idx, cur) else {
                return (false, 0);
            };
            let len = doc.block(block_idx).data.editable_len();
            (true, len)
        });
        if !changed {
            self.status_toast = "Current block does not support Alt lines".into();
            return Task::none();
        }
        if !editor_open
            && let Some(tab_id) = self.workspace.active_tab_of(pane_id).map(|t| t.tab_id)
            && let Some(tab) = self.tab_models.get_mut(&tab_id)
        {
            tab.session.mark = Some(folio_core::DocPos::new(block_idx, 0));
            tab.session.cursor = folio_core::DocPos::new(block_idx, block_len);
            tab.session.mark_from_shift = true;
            tab.session.reset_kill_yank_chain();
        }
        self.status_toast = "Saved current line as Alt".into();
        if editor_open {
            Task::none()
        } else {
            self.focus_editor()
        }
    }

    pub(super) fn handle_cycle_alt_line(
        &mut self,
        block_idx: usize,
        forward: bool,
    ) -> Task<Message> {
        let pane_id = self.workspace.focused_pane;
        let editor_open = self.overlay.as_comment_editor().is_some();
        let (changed, next_cursor) = self.mutate_comment_block(pane_id, |doc, cur| {
            let Some(out) = doc.cycle_alt(block_idx, forward, cur) else {
                return (false, None);
            };
            (true, Some(out.new_cursor))
        });
        if !changed {
            self.status_toast = "No Alt lines on this block".into();
            return Task::none();
        }
        if let Some(next_cur) = next_cursor
            && let Some(tab_id) = self.workspace.active_tab_of(pane_id).map(|t| t.tab_id)
            && let Some(tab) = self.tab_models.get_mut(&tab_id)
        {
            tab.session.cursor = next_cur;
            tab.session.clear_selection();
            tab.session.reset_kill_yank_chain();
        }
        self.status_toast = if forward {
            "Cycled to next Alt line".into()
        } else {
            "Cycled to previous Alt line".into()
        };
        if editor_open {
            Task::none()
        } else {
            self.focus_editor()
        }
    }

    /// Renders all visible right-margin comment cards / stacked decks for `pane_id`.
    pub(super) fn view_margin_comments_layer<'a>(
        &'a self,
        pane_id: PaneId,
        anchors: &[VisibleCommentAnchor],
        hovered_block_idx: Option<usize>,
        vp_size: Size,
    ) -> Element<'a, Message> {
        let (vp_w, vp_h) = (vp_size.width, vp_size.height);
        if anchors.is_empty() {
            return space::horizontal().width(0).height(0).into();
        }
        let p = self.active_theme().palette();
        let mut stack = iced::widget::Stack::new();
        let mut next_min_y = 8.0_f32;

        for anchor in anchors {
            if anchor.block_y > vp_h + 40.0 || anchor.block_y + anchor.block_height < -40.0 {
                continue;
            }
            let editing_this = self
                .overlay
                .as_comment_editor()
                .is_some_and(|e| e.pane_id == pane_id && e.block_id == anchor.block_id);
            if editing_this {
                next_min_y = anchor.block_y.max(next_min_y) + 180.0;
                continue;
            }
            let hovered_this = hovered_block_idx == Some(anchor.block_idx)
                || self.hover.margin_comment == Some((pane_id, anchor.block_idx));

            let placement = compute_margin_comment_placement(
                anchor.margin_right_x,
                anchor.block_y,
                vp_w,
                next_min_y,
            );
            let b_idx = anchor.block_idx;
            let chain_count = group_comment_chains(&anchor.comments).len().max(1);
            let total_count = anchor.comments.len();
            let pinned: Element<'a, Message> = match placement {
                MarginCommentPlacement::WideCard { x, y, width } => {
                    let body = if hovered_this {
                        render_fanned_cards(pane_id, anchor, width, p)
                    } else {
                        render_resting_deck(pane_id, anchor, width, p)
                    };
                    let interactive = opaque(
                        mouse_area(body)
                            .on_enter(Message::BlockFlag(BlockFlagAction::HoverDeck(Some((
                                pane_id, b_idx,
                            )))))
                            .on_exit(Message::BlockFlag(BlockFlagAction::HoverDeck(None))),
                    );
                    next_min_y = y
                        + if hovered_this {
                            (chain_count as f32) * 76.0 + 12.0
                        } else {
                            76.0 + (total_count.saturating_sub(1).min(2) as f32) * 5.0
                        };
                    UnclampedPin::clamped(interactive, x, y, 8.0).into()
                }
                MarginCommentPlacement::NarrowPill { x, y, popover_x } => {
                    let card_w = 216.0_f32.min((vp_w - 16.0).max(160.0));
                    let (px, widget_body) = if hovered_this {
                        (popover_x, render_fanned_cards(pane_id, anchor, card_w, p))
                    } else {
                        (x, render_narrow_pill(pane_id, anchor, p))
                    };
                    let interactive = opaque(
                        mouse_area(widget_body)
                            .on_enter(Message::BlockFlag(BlockFlagAction::HoverDeck(Some((
                                pane_id, b_idx,
                            )))))
                            .on_exit(Message::BlockFlag(BlockFlagAction::HoverDeck(None))),
                    );
                    next_min_y = y
                        + if hovered_this {
                            (chain_count as f32) * 76.0 + 12.0
                        } else {
                            32.0
                        };
                    UnclampedPin::clamped(interactive, px, y, 8.0).into()
                }
            };
            stack = stack.push(pinned);
        }

        stack.width(Length::Fill).height(Length::Fill).into()
    }

    /// Renders the elevated expanded chain card and growing multi-line composer in window space,
    /// anchored beside its block in `pane_bounds` and clamped cleanly to the full window viewport.
    pub(super) fn view_margin_comment_editor<'a>(
        &'a self,
        ed: &'a CommentEditorState,
        chain_entries: &[(usize, BlockComment)],
        anchor_xy: (f32, f32),
        pane_bounds: iced::Rectangle,
    ) -> Element<'a, Message> {
        let p = self.active_theme().palette();
        let vp_w = pane_bounds.width;
        let badge = (!chain_entries.is_empty()).then(|| {
            if chain_entries.len() == 1 {
                "1 note".to_owned()
            } else {
                format!("{} notes", chain_entries.len())
            }
        });

        let mut card_col = column![comment_eyebrow(ed.flags, badge, true, p)]
            .spacing(8)
            .width(Length::Fill);

        if ed.flags.contains(BlockFlags::ALT) {
            card_col = card_col.push(render_alt_controls_row(
                ed.block_idx,
                MARGIN_ALT_PREV_ID.to_owned(),
                MARGIN_ALT_NEXT_ID.to_owned(),
                MARGIN_ALT_SAVE_ID.to_owned(),
                p,
            ));
        }

        let max_turns_h = (self.chrome.window_size.height - 190.0).clamp(64.0, 220.0);
        if !chain_entries.is_empty() {
            let mut turns_col = column![].spacing(7).width(Length::Fill);
            for (pos, (cidx, comment)) in chain_entries.iter().enumerate() {
                if pos > 0 {
                    turns_col = turns_col.push(kit::hairline_h(p.border));
                }
                turns_col = turns_col.push(render_chain_turn_row(
                    *cidx,
                    comment,
                    ed.editing_idx == Some(*cidx),
                    p,
                ));
            }
            let turns_scroll = container(
                scrollable(turns_col.padding(iced::Padding {
                    right: 8.0,
                    ..iced::Padding::ZERO
                }))
                .direction(scrollable::Direction::Vertical(
                    scrollable::Scrollbar::new().width(4).scroller_width(4),
                ))
                .height(Length::Shrink),
            )
            .max_height(max_turns_h)
            .width(Length::Fill);
            card_col = card_col
                .push(kit::hairline_h(p.border))
                .push(turns_scroll)
                .push(kit::hairline_h(p.border));
        }

        let resp = self.responsive_metrics();
        let gutter_x = anchor_xy.0 + 18.0;
        let avail_w = vp_w - gutter_x - 14.0;
        let (px, card_w) = if avail_w >= MARGIN_GUTTER_MIN_WIDE_PX {
            (
                gutter_x,
                resp.clamp_popover_width(avail_w.clamp(MARGIN_GUTTER_MIN_WIDE_PX, 288.0)),
            )
        } else {
            let w = resp.clamp_popover_width((vp_w - 16.0).clamp(160.0, 232.0));
            ((vp_w - w - 8.0).max(8.0), w)
        };
        card_col = card_col.push(render_chain_composer(
            ed,
            !chain_entries.is_empty(),
            card_w >= 190.0 && self.show_desktop_shortcut_hints(),
            p,
        ));
        let win_px = pane_bounds.x + px;
        let win_py = pane_bounds.y + anchor_xy.1;

        let card = container(card_col)
            .id(Id::new(MARGIN_COMMENT_EDITOR_ID))
            .width(Length::Fixed(card_w))
            .padding([10, 10])
            .style(move |_| elevated_comment_card_style(p));

        UnclampedPin::clamped(opaque(card), win_px, win_py, 8.0).into()
    }
}
