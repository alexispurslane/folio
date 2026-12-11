//! Per-block flag actions, right-margin stacked comment deck UI, and inline comment editor.
//!
//! Each block's flag-tagged comments live in the right margin gutter next to the block:
//! - Resting state (pointer away from both the block and its margin card): muted ink,
//!   transparent background, no drop shadow, and a 1 px hairline outline. Multiple comments
//!   tuck into a quiet stacked deck with bottom edge peeks and a `+N` badge.
//! - Active/hovered state (pointer over the block or margin card): lifts into Folio's paper
//!   card with a drop shadow, zero 1 px outline, full-contrast typography, and fans stacked
//!   comments into a readable vertical column.
//! - Narrow right margin gutter (`< 160 px`): renders a compact right-edge pill that expands
//!   into the elevated floating card on hover or click without reflowing the manuscript.

use super::widgets::truncate;
use super::{FolioApp, Message};
use crate::doc_widget::UnclampedPin;
use crate::kit;
use crate::render_list::{DOCUMENT_TOP_PADDING_PX, VisibleBlockRect};
use crate::theme::ThemePalette;
use crate::workspace::PaneId;
use folio_core::{BlockComment, BlockFlags, DocumentBuffer, EditOrigin};
use folio_typo::{TypographyConfig, clamped_frame_typography};
use iced::border::Radius;
use iced::widget::{Id, button, column, container, mouse_area, opaque, row, space, text};
use iced::{Alignment, Background, Border, Color, Element, Font, Length, Shadow, Size, Task, Vector};

/// Minimum right-margin gutter width (logical pixels) before collapsing to a compact pill.
pub const MARGIN_GUTTER_MIN_WIDE_PX: f32 = 160.0;

/// Widget ID for the active inline margin comment editor card.
pub const MARGIN_COMMENT_EDITOR_ID: &str = "margin-comment-editor-card";

/// Widget ID for the auto-focused text input inside the inline margin comment editor.
pub const MARGIN_COMMENT_INPUT_ID: &str = "margin-comment-editor-input";

/// Widget ID for the Block Menu's "Flag Todo" / "Clear Todo" toggle button.
pub const BLOCK_MENU_TOGGLE_TODO_ID: &str = "block-menu-toggle-todo";

/// Widget ID for the Block Menu's "Add Todo note" / "Edit Todo note" action button.
pub const BLOCK_MENU_EDIT_TODO_NOTE_ID: &str = "block-menu-edit-todo-note";

/// User actions for per-block flags and right-margin flag-tagged comments.
#[derive(Debug, Clone, PartialEq, Eq)]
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
    CommentDraftChanged(String),
    SaveComment,
    DeleteComment,
    CloseCommentEditor,
    HoverDeck(Option<(PaneId, usize)>),
}

/// Ephemeral UI state while editing one right-margin flag comment inline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommentEditorState {
    pub pane_id: PaneId,
    pub block_idx: usize,
    pub comment_idx: Option<usize>,
    pub flags: BlockFlags,
    pub draft: String,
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
        let card_w = 216.0_f32;
        MarginCommentPlacement::NarrowPill {
            x: (vp_w - pill_w - 6.0).max(8.0),
            y: y + 2.0,
            popover_x: (vp_w - card_w - 8.0).max(8.0),
        }
    }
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
        for br in visible_blocks {
            if br.block_idx >= total {
                continue;
            }
            let b = doc.block(br.block_idx);
            if b.annotations.comments().is_empty() {
                continue;
            }
            anchors.push(VisibleCommentAnchor {
                block_idx: br.block_idx,
                block_id: b.id,
                block_y: br.y,
                block_height: br.height,
                margin_right_x: br.x + br.width,
                flags: b.annotations.flags(),
                comments: b.annotations.comments().to_vec(),
            });
        }
        return anchors;
    }

    let frame_typo = clamped_frame_typography(vp.typo, vp.vp_w.max(240.0));
    let margin_x = ((vp.vp_w - frame_typo.measure_px) * 0.5).max(48.0);
    let margin_right_x = margin_x + frame_typo.measure_px;
    let range = doc.visible_blocks(vp.scroll_y.max(0.0), f64::from(vp.vp_h.max(120.0)));
    for idx in range {
        let b = doc.block(idx);
        if b.annotations.comments().is_empty() {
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
            flags: b.annotations.flags(),
            comments: b.annotations.comments().to_vec(),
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

/// Hovered / active margin card container style: Folio paper fill, drop shadow, no 1 px outline.
pub fn elevated_comment_card_style(p: ThemePalette) -> container::Style {
    let shadow_alpha = if kit::is_dark_palette(p) { 0.42 } else { 0.14 };
    container::Style {
        background: Some(Background::Color(kit::rgba(p.paper))),
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 8.0.into(),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, shadow_alpha),
            offset: Vector::new(0.0, 6.0),
            blur_radius: 18.0,
        },
        ..container::Style::default()
    }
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
    extra_count: usize,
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
            .font(Font {
                weight: iced::font::Weight::Semibold,
                ..Font::DEFAULT
            })
            .wrapping(text::Wrapping::None)
            .color(accent),
    ]
    .spacing(5)
    .align_y(Alignment::Center);

    if extra_count > 0 {
        let badge = container(
            text(format!("+{extra_count}"))
                .size(9.0)
                .wrapping(text::Wrapping::None)
                .color(kit::rgba(p.muted_ink)),
        )
        .padding([0, 5])
        .style(move |_| container::Style {
            background: None,
            border: Border {
                color: kit::rgba(p.border),
                width: 1.0,
                radius: 8.0.into(),
            },
            ..container::Style::default()
        });
        r = r.push(space::horizontal()).push(badge);
    }
    r.width(Length::Fill).into()
}

#[derive(Clone, Copy)]
struct MarginCardCtx {
    pane_id: PaneId,
    block_idx: usize,
    comment_idx: usize,
    extra_count: usize,
    elevated: bool,
}

fn render_single_margin_card<'a>(
    ctx: MarginCardCtx,
    comment: &BlockComment,
    p: ThemePalette,
) -> Element<'a, Message> {
    let raw = comment.text.to_string();
    let display = if ctx.elevated {
        truncate(&raw, 280)
    } else {
        truncate(&raw.replace('\n', " "), 110)
    };
    let body_col = if ctx.elevated { p.ink } else { p.muted_ink };
    let body = column![
        comment_eyebrow(comment.flags, ctx.extra_count, ctx.elevated, p),
        text(display).size(11.5).color(kit::rgba(body_col)),
    ]
    .spacing(3)
    .width(Length::Fill);

    let card_id = format!("margin-comment-card-{}-{}", ctx.block_idx, ctx.comment_idx);
    let clickable = button(body)
        .width(Length::Fill)
        .padding(if ctx.elevated { [8, 10] } else { [7, 9] })
        .style(move |_, _| button::Style {
            background: None,
            text_color: kit::rgba(body_col),
            border: Border::default(),
            ..button::Style::default()
        })
        .on_press(Message::BlockFlag(BlockFlagAction::OpenCommentEditor {
            pane_id: ctx.pane_id,
            block_idx: ctx.block_idx,
            comment_idx: Some(ctx.comment_idx),
            default_flags: comment.flags,
        }));

    let elevated = ctx.elevated;
    container(clickable)
        .id(Id::from(card_id))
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

fn tucked_deck_edge<'a>(inset_x: u16, height_px: f32, radius_px: f32, p: ThemePalette) -> Element<'a, Message> {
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
    let extra = anchor.comments.len().saturating_sub(1);
    let front = render_single_margin_card(
        MarginCardCtx {
            pane_id,
            block_idx: anchor.block_idx,
            comment_idx: 0,
            extra_count: extra,
            elevated: false,
        },
        &anchor.comments[0],
        p,
    );
    let mut stack_col = column![front].spacing(0).width(Length::Fixed(width));
    if extra >= 1 {
        stack_col = stack_col.push(tucked_deck_edge(7, 5.0, 6.0, p));
    }
    if extra >= 2 {
        stack_col = stack_col.push(tucked_deck_edge(14, 4.0, 5.0, p));
    }
    stack_col.into()
}

fn render_fanned_cards<'a>(
    pane_id: PaneId,
    anchor: &VisibleCommentAnchor,
    width: f32,
    p: ThemePalette,
) -> Element<'a, Message> {
    let mut col = column![].spacing(6).width(Length::Fixed(width));
    for (idx, comment) in anchor.comments.iter().enumerate() {
        col = col.push(render_single_margin_card(
            MarginCardCtx {
                pane_id,
                block_idx: anchor.block_idx,
                comment_idx: idx,
                extra_count: 0,
                elevated: true,
            },
            comment,
            p,
        ));
    }
    col.into()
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
        .padding(if total > 1 { [3, 6] } else { [5, 7] })
        .style(move |_, _| button::Style {
            background: None,
            text_color: kit::rgba(p.muted_ink),
            border: Border {
                color: kit::rgba(p.border),
                width: 1.0,
                radius: 10.0.into(),
            },
            ..button::Style::default()
        })
        .on_press(Message::BlockFlag(BlockFlagAction::OpenCommentEditor {
            pane_id,
            block_idx: anchor.block_idx,
            comment_idx: Some(0),
            default_flags: first.flags,
        }));
    container(btn).id(Id::from(pill_id)).into()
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
            BlockFlagAction::CommentDraftChanged(draft) => {
                if let Some(ref mut ed) = self.comment_editor {
                    ed.draft = draft;
                }
                Task::none()
            }
            BlockFlagAction::SaveComment => self.save_margin_comment_editor(),
            BlockFlagAction::DeleteComment => self.delete_margin_comment_editor(),
            BlockFlagAction::CloseCommentEditor => {
                self.comment_editor = None;
                self.focus_editor()
            }
            BlockFlagAction::HoverDeck(hovered) => {
                self.margin_comment_hover = hovered;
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
        self.block_menu = None;
        self.workspace.focused_pane = pane_id;
        let Some(tab_entry) = self.workspace.active_tab_of(pane_id).cloned() else {
            return Task::none();
        };
        let Some(tab_arc) = self.tab_models.get(&tab_entry.tab_id).cloned() else {
            return Task::none();
        };
        let (now_set, changed) = if let Ok(mut tab) = tab_arc.lock() {
            let cur = tab.session.cursor;
            let doc_handle = tab.doc.clone();
            let res = doc_handle.edit(EditOrigin::User, |doc| {
                let ver_before = doc.version();
                let set = doc.toggle_block_flag(block_idx, flag, cur);
                (set, doc.version() != ver_before)
            });
            if res.1 {
                tab.images_layout_epoch = tab.images_layout_epoch.wrapping_add(1);
            }
            res
        } else {
            return Task::none();
        };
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

    fn open_margin_comment_editor(
        &mut self,
        pane_id: PaneId,
        block_idx: usize,
        comment_idx: Option<usize>,
        default_flags: BlockFlags,
    ) -> Task<Message> {
        self.block_menu = None;
        self.insert_picker = None;
        self.context_menu = None;
        self.workspace.focused_pane = pane_id;
        let (resolved_idx, flags, draft) = self
            .workspace
            .active_tab_of(pane_id)
            .and_then(|t| self.tab_models.get(&t.tab_id))
            .and_then(|arc| arc.lock().ok())
            .map(|tab| {
                tab.doc.read(|doc| {
                    if block_idx >= doc.block_count() {
                        return (None, default_flags, String::new());
                    }
                    let comments = doc.block(block_idx).annotations.comments();
                    if let Some(idx) = comment_idx
                        && let Some(c) = comments.get(idx)
                    {
                        return (Some(idx), c.flags, c.text.to_string());
                    }
                    if let Some((idx, c)) = comments
                        .iter()
                        .enumerate()
                        .find(|(_, c)| c.flags == default_flags)
                    {
                        return (Some(idx), c.flags, c.text.to_string());
                    }
                    (None, default_flags, String::new())
                })
            })
            .unwrap_or((None, default_flags, String::new()));

        self.comment_editor = Some(CommentEditorState {
            pane_id,
            block_idx,
            comment_idx: resolved_idx,
            flags,
            draft,
        });
        self.focus_popup_input(MARGIN_COMMENT_INPUT_ID)
    }

    fn apply_comment_editor_mutation(
        &mut self,
        pane_id: PaneId,
        mutate: impl FnOnce(&mut folio_core::DocumentBuffer, folio_core::DocPos) -> bool,
    ) -> Task<Message> {
        let Some(tab_entry) = self.workspace.active_tab_of(pane_id).cloned() else {
            return self.focus_editor();
        };
        let Some(tab_arc) = self.tab_models.get(&tab_entry.tab_id).cloned() else {
            return self.focus_editor();
        };
        let changed = if let Ok(mut tab) = tab_arc.lock() {
            let cur = tab.session.cursor;
            let doc_handle = tab.doc.clone();
            let ch = doc_handle.edit(EditOrigin::User, |doc| mutate(doc, cur));
            tab.images_layout_epoch = tab.images_layout_epoch.wrapping_add(1);
            ch
        } else {
            false
        };
        if changed {
            self.mark_document_dirty(tab_entry.doc_id);
            self.refresh_active_doc_map();
        }
        self.focus_editor()
    }

    fn save_margin_comment_editor(&mut self) -> Task<Message> {
        let Some(ed) = self.comment_editor.take() else {
            return Task::none();
        };
        self.apply_comment_editor_mutation(ed.pane_id, |doc, cur| {
            if let Some(cidx) = ed.comment_idx {
                doc.update_block_comment(ed.block_idx, cidx, ed.draft.as_str(), cur)
            } else {
                doc.upsert_block_comment(ed.block_idx, ed.flags, ed.draft.as_str(), cur)
            }
        })
    }

    fn delete_margin_comment_editor(&mut self) -> Task<Message> {
        let Some(ed) = self.comment_editor.take() else {
            return Task::none();
        };
        self.apply_comment_editor_mutation(ed.pane_id, |doc, cur| {
            if let Some(cidx) = ed.comment_idx {
                doc.remove_block_comment(ed.block_idx, cidx, cur)
            } else {
                doc.clear_block_flag(ed.block_idx, ed.flags, cur)
            }
        })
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
        let p = self.theme.palette();
        let mut stack = iced::widget::Stack::new();
        let mut hovered_overlays: Vec<Element<'a, Message>> = Vec::new();
        let mut next_min_y = 8.0_f32;

        for anchor in anchors {
            if anchor.block_y > vp_h + 40.0 || anchor.block_y + anchor.block_height < -40.0 {
                continue;
            }
            let editing_this = self
                .comment_editor
                .as_ref()
                .is_some_and(|e| e.pane_id == pane_id && e.block_idx == anchor.block_idx);
            if editing_this {
                next_min_y = anchor.block_y.max(next_min_y) + 124.0;
                continue;
            }
            let hovered_this = hovered_block_idx == Some(anchor.block_idx)
                || self.margin_comment_hover == Some((pane_id, anchor.block_idx));

            let placement = compute_margin_comment_placement(
                anchor.margin_right_x,
                anchor.block_y,
                vp_w,
                next_min_y,
            );
            let b_idx = anchor.block_idx;
            let count = anchor.comments.len();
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
                            (count as f32) * 76.0 + 12.0
                        } else {
                            76.0 + (count.saturating_sub(1).min(2) as f32) * 5.0
                        };
                    UnclampedPin::clamped(interactive, x, y, 8.0).into()
                }
                MarginCommentPlacement::NarrowPill { x, y, popover_x } => {
                    let (px, widget_body) = if hovered_this {
                        (popover_x, render_fanned_cards(pane_id, anchor, 216.0, p))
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
                            (count as f32) * 76.0 + 12.0
                        } else {
                            32.0
                        };
                    UnclampedPin::clamped(interactive, px, y, 8.0).into()
                }
            };
            if hovered_this {
                hovered_overlays.push(pinned);
            } else {
                stack = stack.push(pinned);
            }
        }
        for pinned in hovered_overlays {
            stack = stack.push(pinned);
        }

        stack.width(Length::Fill).height(Length::Fill).into()
    }

    /// Renders the elevated inline editor card for `self.comment_editor` beside its block.
    pub(super) fn view_margin_comment_editor<'a>(
        &'a self,
        ed: &'a CommentEditorState,
        anchor_xy: (f32, f32),
        vp_w: f32,
    ) -> Element<'a, Message> {
        let p = self.theme.palette();
        let accent = kit::rgba(p.primary_flag_accent(ed.flags));
        let heading = format!("{} note", ed.flags.display_labels());

        let input = kit::text_field(
            "Write a margin note…",
            &ed.draft,
            |s| Message::BlockFlag(BlockFlagAction::CommentDraftChanged(s)),
            p,
        )
        .id(Id::new(MARGIN_COMMENT_INPUT_ID))
        .size(12.0)
        .padding([6, 8])
        .on_submit(Message::BlockFlag(BlockFlagAction::SaveComment));

        let compact_subtle = |label: &'static str, msg: Message| -> Element<'a, Message> {
            button(
                text(label)
                    .size(11.0)
                    .wrapping(text::Wrapping::None)
                    .color(kit::rgba(p.ink)),
            )
            .padding([4, 6])
            .style(move |_, status| kit::secondary_button_style(status, p))
            .on_press(msg)
            .into()
        };
        let compact_save: Element<'a, Message> = button(
            text("Save")
                .size(11.0)
                .wrapping(text::Wrapping::None)
                .color(kit::on_accent_color(p)),
        )
        .padding([4, 8])
        .style(move |_, status| kit::primary_button_style(status, p))
        .on_press(Message::BlockFlag(BlockFlagAction::SaveComment))
        .into();

        let mut actions = row![].spacing(4).align_y(Alignment::Center);
        if ed.comment_idx.is_some() {
            actions = actions.push(compact_subtle(
                "Remove",
                Message::BlockFlag(BlockFlagAction::DeleteComment),
            ));
        }
        actions = actions
            .push(space::horizontal())
            .push(compact_subtle(
                "Cancel",
                Message::BlockFlag(BlockFlagAction::CloseCommentEditor),
            ))
            .push(compact_save);

        let gutter_x = anchor_xy.0 + 18.0;
        let avail_w = vp_w - gutter_x - 14.0;
        let (px, card_w) = if avail_w >= MARGIN_GUTTER_MIN_WIDE_PX {
            (gutter_x, avail_w.clamp(MARGIN_GUTTER_MIN_WIDE_PX, 268.0))
        } else {
            let w = (vp_w - 24.0).clamp(200.0, 248.0);
            ((vp_w - w - 8.0).max(8.0), w)
        };
        let card = container(
            column![
                row![
                    flag_dot(accent),
                    text(heading.to_ascii_uppercase())
                        .size(10.0)
                        .font(Font {
                            weight: iced::font::Weight::Semibold,
                            ..Font::DEFAULT
                        })
                        .color(accent),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
                input,
                actions,
            ]
            .spacing(8),
        )
        .id(Id::new(MARGIN_COMMENT_EDITOR_ID))
        .width(Length::Fixed(card_w))
        .padding(9)
        .style(move |_| elevated_comment_card_style(p));

        UnclampedPin::clamped(opaque(card), px, anchor_xy.1, 8.0).into()
    }
}
