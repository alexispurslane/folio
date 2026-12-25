//! WordStar perimeter-rail HUD overlay: light paper veil (24% light / 28% dark),
//! four unified perimeter rails clamped cleanly inside the viewport, swapped semantic colors
//! (Blue = selection/selection verbs, Yellow = pure motion, Teal/Neutral = always-on edit &
//! adaptive block verbs), keycap + icon inline formatting pills, and mouse-clickable Action Deck.

use super::{FolioApp, Message};
use crate::doc_widget::UnclampedPin;
use crate::icons;
use crate::kit;
use crate::render_list::flash_yellow_color;
use crate::theme::ThemePalette;
use crate::wordstar_grammar::{
    WORDSTAR_HUD_RAILS_ID, WORDSTAR_PAPER_VEIL_ALPHA_DARK, WORDSTAR_PAPER_VEIL_ALPHA_LIGHT,
    WORDSTAR_RAIL_DECK_ID, WORDSTAR_RAIL_LEFT_ID, WORDSTAR_RAIL_LOWER_ID, WORDSTAR_RAIL_RIGHT_ID,
    WORDSTAR_RAIL_SEL_ID, WORDSTAR_RAIL_TOP_ID, WordStarRingMode, WordStarSlot,
};
use folio_core::{ActiveInlineFormats, InlineFormatKind, KeymapMode};
use iced::widget::{Id, Stack, button, column, container, opaque, row, space, stack, text};
use iced::{Alignment, Background, Border, Color, Element, Length, Shadow, Vector};

/// Target logical height of a single-row horizontal WordStar rail so every rail fits cleanly
/// inside the unchanged `WORDSTAR_PARTING_*` pockets (`48 px` above, `44 px` sel-only,
/// `94 px` base below, `136 px` base + sel below) without adding inter-block spacing.
const RAIL_HEIGHT_PX: f32 = 39.0;
/// Vertical stride (logical px) between stacked bottom rails (`39 px` rail + `3.5 px` gap).
const RAIL_ROW_STRIDE_PX: f32 = 42.5;
/// Uniform keycap badge height (logical px) inside every rail button (`29 + 4 btn + 6 shell = 39`).
const KEYCAP_HEIGHT_PX: f32 = 29.0;
/// Uniform square keycap width (logical px) for single-ASCII keycaps so skinny glyphs
/// (`I`, `,`, `.`, `J`, `/`) match wide letters (`W`, `P`, `O`, `L`).
const KEYCAP_SQUARE_WIDTH_PX: f32 = 29.0;
/// Bold monospace keycap font size (logical px) — maximized inside `KEYCAP_HEIGHT_PX`.
const KEYCAP_FONT_PX: f32 = 18.5;
/// Medium-weight sans label font size (logical px) — maximized for legibility and single-row fit.
const LABEL_FONT_PX: f32 = 18.0;
/// Inline format glyph and SVG icon size (logical px) inside the Blue Selection Verbs rail.
const FORMAT_ICON_PX: f32 = 24.0;

struct HudRenderContext {
    palette: ThemePalette,
    select_mode: bool,
    has_selection: bool,
    selected_block_count: usize,
    ring: WordStarRingMode,
    formats: ActiveInlineFormats,
    last_fired: Option<WordStarSlot>,
    reveal: f32,
}

struct HudLayoutGeometry {
    pane: (f32, f32, f32, f32),
    frame: (f32, f32, f32, f32),
    top_h: f32,
    lower_base_y: f32,
}

impl FolioApp {
    /// Renders the two-stage WordStar HUD over the focused pane:
    /// - Selection active (without `Ctrl`): parts blocks below and renders only the Blue
    ///   Selection Verbs rail between blocks (replacing the floating CUA selection toolbar).
    /// - `Ctrl` held past `180 ms`: smoothly fills in the light paper veil, active block border,
    ///   four Yellow/Blue motion rails, and Teal always-on Action Deck around the Blue rail.
    pub(super) fn view_wordstar_hud_overlay(&self) -> Element<'_, Message> {
        if self.settings.keymap_mode != KeymapMode::WordStar
            || self.overlay.is_open()
            || self.drag.is_active()
        {
            return space::horizontal().width(0).height(0).into();
        }
        let pane_id = self.workspace.focused_pane;
        let Some(entry) = self.workspace.active_tab_of(pane_id) else {
            return space::horizontal().width(0).height(0).into();
        };
        let Some(tab) = self.tab_models.get(&entry.tab_id) else {
            return space::horizontal().width(0).height(0).into();
        };

        let (has_selection, frame_range) = self.active_wordstar_selection_and_frame(pane_id);
        let sel_eligible = has_selection && !tab.is_drag_selecting();
        let (full_alpha, sel_alpha) = if self.motion.is_instant_mode() {
            (
                if self.input.wordstar_hud.is_visible() {
                    1.0
                } else {
                    0.0
                },
                if sel_eligible { 1.0 } else { 0.0 },
            )
        } else {
            (
                self.motion.wordstar_reveal_progress(pane_id.0),
                self.motion.wordstar_sel_deck_progress(pane_id.0),
            )
        };
        if full_alpha <= 0.01 && sel_alpha <= 0.01 {
            return space::horizontal().width(0).height(0).into();
        }

        let (origin_x, origin_y, _, top_h) = self.pane_canvas_window_origin(pane_id);
        let vp_w = tab.last_viewport_width.max(480.0);
        let vp_h = tab.last_viewport_height.max(320.0);
        let formats = tab
            .session
            .selection()
            .map(|sel| tab.doc.read(|doc| doc.active_inline_formats(sel)))
            .unwrap_or_default();

        let focus_offset_y = self.motion.wordstar_focus_offset_y(pane_id.0);
        let target_frame = compute_active_block_frame(
            tab,
            frame_range,
            focus_offset_y,
            (origin_x, origin_y),
            (vp_w, vp_h),
        );
        let frame = self.motion.resolve_wordstar_hud_frame(
            pane_id.0,
            target_frame,
            (origin_x, origin_y),
            tab.last_drawn_scroll_y as f32,
        );
        let full_below_needed =
            RAIL_HEIGHT_PX + 6.0 + RAIL_ROW_STRIDE_PX * (1.0 + sel_alpha);
        let lower_base_y = (frame.1 + frame.3 + 2.5)
            .min((origin_y + vp_h - full_below_needed).max(top_h + 6.0));
        let geom = HudLayoutGeometry {
            pane: (origin_x, origin_y, vp_w, vp_h),
            frame,
            top_h,
            lower_base_y,
        };

        let mut layers: Vec<Element<'_, Message>> = Vec::with_capacity(7);

        if full_alpha > 0.01 {
            let full_ctx = HudRenderContext {
                palette: self.settings.theme.palette(),
                select_mode: self.input.shift_held,
                has_selection: sel_eligible,
                selected_block_count: tab.selected_blocks.len(),
                ring: self.settings.wordstar_ring,
                formats: formats.clone(),
                last_fired: self.input.wordstar_hud.last_fired,
                reveal: full_alpha.clamp(0.05, 1.0),
            };
            push_full_hud_layers(&mut layers, &full_ctx, &geom, full_alpha, sel_alpha);
        }

        if sel_alpha > 0.01 && sel_eligible {
            let sel_ctx = HudRenderContext {
                palette: self.settings.theme.palette(),
                select_mode: self.input.shift_held,
                has_selection: true,
                selected_block_count: tab.selected_blocks.len(),
                ring: self.settings.wordstar_ring,
                formats,
                last_fired: self.input.wordstar_hud.last_fired,
                reveal: sel_alpha.clamp(0.05, 1.0),
            };
            let frame_cx = frame.0 + frame.2 * 0.5;
            let sel_only_y =
                (frame.1 + frame.3 + 1.5).min(origin_y + vp_h - RAIL_HEIGHT_PX - 4.0);
            let sel_full_y = (lower_base_y + RAIL_ROW_STRIDE_PX)
                .min(origin_y + vp_h - RAIL_HEIGHT_PX - 4.0);
            let sel_y = sel_only_y + (sel_full_y - sel_only_y) * full_alpha;
            layers.push(
                UnclampedPin::clamped_anchored(
                    opaque(kit::with_id(
                        WORDSTAR_RAIL_SEL_ID,
                        view_selection_verbs_rail(&sel_ctx),
                    )),
                    (frame_cx, sel_y),
                    (0.5, 0.0),
                    6.0,
                )
                .into(),
            );
        }

        container(Stack::with_children(layers))
            .id(Id::new(WORDSTAR_HUD_RAILS_ID))
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }
}

fn push_full_hud_layers<'a>(
    layers: &mut Vec<Element<'a, Message>>,
    ctx: &HudRenderContext,
    geom: &HudLayoutGeometry,
    full_alpha: f32,
    sel_alpha: f32,
) {
    let (origin_x, origin_y, _, vp_h) = geom.pane;
    let (frame_x, frame_y, frame_w, frame_h) = geom.frame;
    let frame_cx = frame_x + frame_w * 0.5;
    let inv = 1.0 - full_alpha;

    layers.push(view_light_paper_veil(
        ctx.palette,
        ctx.select_mode || ctx.has_selection,
        geom.pane,
        geom.frame,
        ctx.reveal,
    ));

    let top_bottom_y = (frame_y - 2.0 - 6.0 * inv).max(geom.top_h + RAIL_HEIGHT_PX + 4.0);
    let side_cy = (frame_y + frame_h * 0.5)
        .clamp(geom.top_h + 46.0, (origin_y + vp_h - 140.0).max(geom.top_h + 46.0));
    let left_right_x = (frame_x - 10.0 - 8.0 * inv).max(origin_x + 6.0);
    let right_left_x = frame_x + frame_w + 10.0 + 8.0 * inv;
    let teal_y = (geom.lower_base_y
        + RAIL_ROW_STRIDE_PX
        + RAIL_ROW_STRIDE_PX * sel_alpha
        + 6.0 * inv)
        .min(origin_y + vp_h - RAIL_HEIGHT_PX - 4.0);

    layers.push(
        UnclampedPin::clamped_anchored(
            opaque(kit::with_id(WORDSTAR_RAIL_TOP_ID, view_top_motion_rail(ctx))),
            (frame_cx, top_bottom_y),
            (0.5, 1.0),
            6.0,
        )
        .into(),
    );
    layers.push(
        UnclampedPin::clamped_anchored(
            opaque(kit::with_id(
                WORDSTAR_RAIL_LEFT_ID,
                view_side_motion_rail(ctx, true),
            )),
            (left_right_x, side_cy),
            (1.0, 0.5),
            6.0,
        )
        .into(),
    );
    layers.push(
        UnclampedPin::clamped_anchored(
            opaque(kit::with_id(
                WORDSTAR_RAIL_RIGHT_ID,
                view_side_motion_rail(ctx, false),
            )),
            (right_left_x, side_cy),
            (0.0, 0.5),
            6.0,
        )
        .into(),
    );
    layers.push(
        UnclampedPin::clamped_anchored(
            opaque(kit::with_id(
                WORDSTAR_RAIL_LOWER_ID,
                view_lower_motion_rail(ctx),
            )),
            (frame_cx, geom.lower_base_y),
            (0.5, 0.0),
            6.0,
        )
        .into(),
    );
    layers.push(
        UnclampedPin::clamped_anchored(
            opaque(kit::with_id(
                WORDSTAR_RAIL_DECK_ID,
                view_always_on_action_deck(ctx),
            )),
            (frame_cx, teal_y),
            (0.5, 0.0),
            6.0,
        )
        .into(),
    );
}

pub(super) fn compute_active_block_frame(
    tab: &crate::doc_widget::LiveTabModel,
    frame_range: (usize, usize),
    focus_offset_y: f32,
    pane_origin: (f32, f32),
    vp_size: (f32, f32),
) -> (f32, f32, f32, f32) {
    let (ox, oy) = pane_origin;
    let (vp_w, vp_h) = vp_size;
    let applied_parting = tab.last_applied_parting;
    let mut min_x = f32::MAX;
    let mut min_y = f32::MAX;
    let mut max_x = f32::MIN;
    let mut max_y = f32::MIN;
    for br in tab.visible_blocks.iter() {
        if br.block_idx >= frame_range.0 && br.block_idx <= frame_range.1 {
            let rest_y = br.y - applied_parting.map_or(0.0, |p| p.y_offset_for(br.block_idx));
            let y = rest_y + focus_offset_y;
            min_x = min_x.min(br.x);
            min_y = min_y.min(y);
            max_x = max_x.max(br.x + br.width);
            max_y = max_y.max(y + br.height);
        }
    }
    if min_x < max_x && min_y < max_y {
        let fx = (ox + min_x - 8.0).max(ox + 8.0);
        let fy = (oy + min_y - 6.0).clamp(oy + 4.0, oy + vp_h - 140.0);
        let fw = (max_x - min_x + 16.0).min(vp_w - 16.0);
        let fh = (max_y - min_y + 8.0).clamp(32.0, (vp_h - 160.0).max(48.0));
        (fx, fy, fw, fh)
    } else {
        let caret = tab.current_caret_rect();
        let fw = (vp_w * 0.68).clamp(320.0, 680.0);
        let fx = ox + (vp_w - fw) * 0.5;
        let fy = (oy + caret.y + focus_offset_y - 8.0).clamp(oy + 56.0, oy + vp_h - 170.0);
        (fx, fy, fw, 56.0)
    }
}

fn motion_amber(p: ThemePalette) -> [f32; 4] {
    if p.is_dark() {
        [0.955, 0.725, 0.215, 1.0]
    } else {
        [0.680, 0.430, 0.020, 1.0]
    }
}

fn teal_structural(p: ThemePalette) -> [f32; 4] {
    if p.is_dark() {
        [0.345, 0.755, 0.725, 1.0]
    } else {
        [0.095, 0.455, 0.440, 1.0]
    }
}

fn with_alpha(c: [f32; 4], alpha: f32) -> Color {
    Color::from_rgba(c[0], c[1], c[2], (c[3] * alpha).clamp(0.0, 1.0))
}

fn view_light_paper_veil<'a>(
    p: ThemePalette,
    selection_accent: bool,
    pane: (f32, f32, f32, f32),
    frame: (f32, f32, f32, f32),
    alpha: f32,
) -> Element<'a, Message> {
    let veil_a = if p.is_dark() {
        WORDSTAR_PAPER_VEIL_ALPHA_DARK
    } else {
        WORDSTAR_PAPER_VEIL_ALPHA_LIGHT
    } * alpha;
    let veil_color = with_alpha(p.paper, veil_a);
    let border_rgb = if selection_accent {
        p.accent
    } else {
        motion_amber(p)
    };
    let border_col = with_alpha(border_rgb, 0.55 * alpha);

    let (px, py, pw, ph) = pane;
    let (fx, fy, fw, fh) = frame;
    let top_h = (fy - py).max(0.0);
    let bot_y = fy + fh;
    let bot_h = (py + ph - bot_y).max(0.0);
    let left_w = (fx - px).max(0.0);
    let right_x = fx + fw;
    let right_w = (px + pw - right_x).max(0.0);

    let band = move |w: f32, h: f32| {
        container(space::horizontal())
            .width(Length::Fixed(w))
            .height(Length::Fixed(h))
            .style(move |_| container::Style {
                background: Some(Background::Color(veil_color)),
                ..container::Style::default()
            })
    };

    let cutout_border = container(space::horizontal())
        .width(Length::Fixed(fw))
        .height(Length::Fixed(fh))
        .style(move |_| container::Style {
            background: None,
            border: Border {
                color: border_col,
                width: 1.5,
                radius: 7.0.into(),
            },
            ..container::Style::default()
        });

    stack![
        UnclampedPin::new(band(pw, top_h), px, py, pw, top_h),
        UnclampedPin::new(band(pw, bot_h), px, bot_y, pw, bot_h),
        UnclampedPin::new(band(left_w, fh), px, fy, left_w, fh),
        UnclampedPin::new(band(right_w, fh), right_x, fy, right_w, fh),
        UnclampedPin::new(cutout_border, fx, fy, fw, fh),
    ]
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

fn rail_shell<'a>(
    content: impl Into<Element<'a, Message>>,
    accent: [f32; 4],
    p: ThemePalette,
    alpha: f32,
) -> Element<'a, Message> {
    let bg = with_alpha(p.chrome_bg, 0.96 * alpha);
    let border = with_alpha(accent, 0.45 * alpha);
    container(content)
        .padding([3, 5])
        .style(move |_| container::Style {
            background: Some(Background::Color(bg)),
            border: Border {
                color: border,
                width: 1.0,
                radius: 9.0.into(),
            },
            shadow: Shadow {
                color: Color::from_rgba(0.0, 0.0, 0.0, if p.is_dark() { 0.34 } else { 0.10 } * alpha),
                offset: Vector::new(0.0, 2.0),
                blur_radius: 10.0,
            },
            ..container::Style::default()
        })
        .into()
}

fn rail_button<'a>(
    slot: WordStarSlot,
    content: impl Into<Element<'a, Message>>,
    accent: [f32; 4],
    active: bool,
    ctx: &HudRenderContext,
) -> Element<'a, Message> {
    let p = ctx.palette;
    let alpha = ctx.reveal;
    let select = ctx.select_mode;
    let fired = ctx.last_fired == Some(slot);
    let btn = button(content)
        .padding([2, 7])
        .style(move |_, status| {
            let hover_bg = match status {
                button::Status::Hovered => Some(Background::Color(with_alpha(accent, 0.20 * alpha))),
                button::Status::Pressed => Some(Background::Color(with_alpha(accent, 0.32 * alpha))),
                _ if fired => Some(Background::Color(with_alpha(
                    flash_yellow_color(&p),
                    0.35 * alpha,
                ))),
                _ if active => Some(Background::Color(with_alpha(accent, 0.16 * alpha))),
                _ => None,
            };
            button::Style {
                background: hover_bg,
                text_color: with_alpha(p.ink, alpha),
                border: Border {
                    color: if active || matches!(status, button::Status::Hovered) {
                        with_alpha(accent, 0.42 * alpha)
                    } else {
                        Color::TRANSPARENT
                    },
                    width: 1.0,
                    radius: 6.0.into(),
                },
                ..button::Style::default()
            }
        })
        .on_press(Message::WordStarSlot {
            slot,
            select,
            from_mouse: true,
        });
    match slot.widget_id() {
        Some(id) => kit::with_id(id, btn),
        None => btn.into(),
    }
}

fn keycap_badge<'a>(cap: &'static str, accent: [f32; 4], alpha: f32) -> Element<'a, Message> {
    let badge = container(
        text(cap)
            .size(KEYCAP_FONT_PX)
            .line_height(1.1)
            .font(kit::ui_font_mono_bold())
            .color(with_alpha(accent, alpha)),
    )
    .height(Length::Fixed(KEYCAP_HEIGHT_PX))
    .center_y(Length::Fixed(KEYCAP_HEIGHT_PX))
    .style(move |_| container::Style {
        background: Some(Background::Color(with_alpha(accent, 0.16 * alpha))),
        border: Border {
            color: with_alpha(accent, 0.38 * alpha),
            width: 1.0,
            radius: 5.0.into(),
        },
        ..container::Style::default()
    });
    if cap.is_ascii() && cap.len() == 1 {
        badge
            .width(Length::Fixed(KEYCAP_SQUARE_WIDTH_PX))
            .center_x(Length::Fixed(KEYCAP_SQUARE_WIDTH_PX))
            .into()
    } else {
        badge.padding([0, 6]).into()
    }
}

fn motion_pill<'a>(slot: WordStarSlot, ctx: &HudRenderContext) -> Element<'a, Message> {
    let accent = if ctx.select_mode {
        ctx.palette.accent
    } else {
        motion_amber(ctx.palette)
    };
    action_text_pill(slot, accent, ctx)
}

fn format_icon_pill<'a>(
    slot: WordStarSlot,
    kind: Option<InlineFormatKind>,
    active: bool,
    ctx: &HudRenderContext,
) -> Element<'a, Message> {
    let accent = ctx.palette.accent;
    let icon_rgb = if active { accent } else { ctx.palette.ink };
    let icon_rgba = [
        icon_rgb[0],
        icon_rgb[1],
        icon_rgb[2],
        (icon_rgb[3] * ctx.reveal).clamp(0.0, 1.0),
    ];
    let icon: Element<'a, Message> = match kind {
        Some(fk) => kit::inline_format_icon_sized(fk, icon_rgba, FORMAT_ICON_PX),
        None => {
            icons::icon_svg(icons::LINK_SVG, FORMAT_ICON_PX, with_alpha(icon_rgb, ctx.reveal))
                .into()
        }
    };
    let inner = row![keycap_badge(slot.key_cap(), accent, ctx.reveal), icon]
        .spacing(5)
        .align_y(Alignment::Center);
    rail_button(slot, inner, accent, active, ctx)
}

fn action_text_pill<'a>(
    slot: WordStarSlot,
    accent: [f32; 4],
    ctx: &HudRenderContext,
) -> Element<'a, Message> {
    let label = slot.label(ctx.select_mode, ctx.selected_block_count);
    let inner = row![
        keycap_badge(slot.key_cap(), accent, ctx.reveal),
        text(label)
            .size(LABEL_FONT_PX)
            .line_height(1.1)
            .font(kit::ui_font_medium())
            .color(with_alpha(ctx.palette.ink, ctx.reveal)),
    ]
    .spacing(5)
    .align_y(Alignment::Center);
    rail_button(slot, inner, accent, false, ctx)
}

fn view_top_motion_rail<'a>(ctx: &HudRenderContext) -> Element<'a, Message> {
    let accent = if ctx.select_mode {
        ctx.palette.accent
    } else {
        motion_amber(ctx.palette)
    };
    let mut r = row![].spacing(4).align_y(Alignment::Center);
    if ctx.ring == WordStarRingMode::Extended {
        r = r.push(motion_pill(WordStarSlot::SentencePrev, ctx));
    }
    r = r.push(motion_pill(WordStarSlot::LineUp, ctx));
    if ctx.ring == WordStarRingMode::Extended {
        r = r.push(motion_pill(WordStarSlot::BlockUp, ctx));
    }
    rail_shell(r, accent, ctx.palette, ctx.reveal)
}

fn view_side_motion_rail<'a>(ctx: &HudRenderContext, left: bool) -> Element<'a, Message> {
    let accent = if ctx.select_mode {
        ctx.palette.accent
    } else {
        motion_amber(ctx.palette)
    };
    let mut c = column![].spacing(3).align_x(Alignment::Center);
    if left {
        if ctx.ring == WordStarRingMode::Extended {
            c = c.push(motion_pill(WordStarSlot::WordLeft, ctx));
        }
        c = c.push(motion_pill(WordStarSlot::CharLeft, ctx));
    } else {
        c = c.push(motion_pill(WordStarSlot::CharRight, ctx));
        if ctx.ring == WordStarRingMode::Extended {
            c = c.push(motion_pill(WordStarSlot::WordRight, ctx));
        }
    }
    rail_shell(c, accent, ctx.palette, ctx.reveal)
}

fn view_lower_motion_rail<'a>(ctx: &HudRenderContext) -> Element<'a, Message> {
    let motion_accent = if ctx.select_mode {
        ctx.palette.accent
    } else {
        motion_amber(ctx.palette)
    };
    let mut lower_motion = row![].spacing(4).align_y(Alignment::Center);
    if ctx.ring == WordStarRingMode::Extended {
        lower_motion = lower_motion.push(motion_pill(WordStarSlot::SentenceNext, ctx));
    }
    lower_motion = lower_motion.push(motion_pill(WordStarSlot::LineDown, ctx));
    if ctx.ring == WordStarRingMode::Extended {
        lower_motion = lower_motion.push(motion_pill(WordStarSlot::BlockDown, ctx));
    }
    rail_shell(lower_motion, motion_accent, ctx.palette, ctx.reveal)
}

fn view_selection_verbs_rail<'a>(ctx: &HudRenderContext) -> Element<'a, Message> {
    let sel_accent = ctx.palette.accent;
    let sel_row = row![
        format_icon_pill(
            WordStarSlot::SelBold,
            Some(InlineFormatKind::Bold),
            ctx.formats.is_bold(),
            ctx,
        ),
        format_icon_pill(
            WordStarSlot::SelItalic,
            Some(InlineFormatKind::Italic),
            ctx.formats.is_italic(),
            ctx,
        ),
        format_icon_pill(
            WordStarSlot::SelUnderline,
            Some(InlineFormatKind::Underline),
            ctx.formats.is_underline(),
            ctx,
        ),
        format_icon_pill(
            WordStarSlot::SelStrikethrough,
            Some(InlineFormatKind::Strikethrough),
            ctx.formats.is_strikethrough(),
            ctx,
        ),
        format_icon_pill(
            WordStarSlot::SelLink,
            None,
            ctx.formats.link_url.is_some(),
            ctx,
        ),
        action_text_pill(WordStarSlot::SelCopy, sel_accent, ctx),
        action_text_pill(WordStarSlot::SelCut, sel_accent, ctx),
    ]
    .spacing(3)
    .align_y(Alignment::Center);
    rail_shell(sel_row, sel_accent, ctx.palette, ctx.reveal)
}

fn view_always_on_action_deck<'a>(ctx: &HudRenderContext) -> Element<'a, Message> {
    let teal = teal_structural(ctx.palette);
    let divider_color = [
        teal[0],
        teal[1],
        teal[2],
        (0.36 * ctx.reveal).clamp(0.0, 1.0),
    ];
    let always_on = row![
        action_text_pill(WordStarSlot::EditPaste, teal, ctx),
        action_text_pill(WordStarSlot::EditUndo, teal, ctx),
        action_text_pill(WordStarSlot::EditRedo, teal, ctx),
        container(space::vertical())
            .width(Length::Fixed(1.0))
            .height(Length::Fixed(24.0))
            .style(move |_| kit::flat_surface(divider_color)),
        action_text_pill(WordStarSlot::BlockMoveUp, teal, ctx),
        action_text_pill(WordStarSlot::BlockMoveDown, teal, ctx),
        action_text_pill(WordStarSlot::BlockDuplicate, teal, ctx),
        action_text_pill(WordStarSlot::BlockTurnInto, teal, ctx),
    ]
    .spacing(3)
    .align_y(Alignment::Center);
    rail_shell(always_on, teal, ctx.palette, ctx.reveal)
}
