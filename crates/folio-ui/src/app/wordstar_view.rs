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
    WordStarRingMode, WordStarSlot,
};
use folio_core::{ActiveInlineFormats, InlineFormatKind, KeymapMode};
use iced::widget::{Id, button, column, container, opaque, row, space, stack, text};
use iced::{Alignment, Background, Border, Color, Element, Length, Shadow, Vector};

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

impl FolioApp {
    /// Renders the WordStar perimeter-rail HUD and subtle paper veil directly over the focused
    /// pane when `Ctrl` has dwelled past `180 ms` in `KeymapMode::WordStar`.
    pub(super) fn view_wordstar_hud_overlay(&self) -> Element<'_, Message> {
        if self.settings.keymap_mode != KeymapMode::WordStar
            || self.overlay.is_open()
            || self.drag.is_active()
        {
            return space::horizontal().width(0).height(0).into();
        }
        let pane_id = self.workspace.focused_pane;
        let reveal = self.motion.wordstar_reveal_progress(pane_id.0);
        let visible = self.input.wordstar_hud.is_visible() || reveal > 0.01;
        if !visible {
            return space::horizontal().width(0).height(0).into();
        }
        let alpha = if self.motion.is_instant_mode() {
            1.0
        } else {
            reveal.clamp(0.05, 1.0)
        };

        let Some(entry) = self.workspace.active_tab_of(pane_id) else {
            return space::horizontal().width(0).height(0).into();
        };
        let Some(tab) = self.tab_models.get(&entry.tab_id) else {
            return space::horizontal().width(0).height(0).into();
        };

        let (origin_x, origin_y, _, top_h) = self.pane_canvas_window_origin(pane_id);
        let vp_w = tab.last_viewport_width.max(480.0);
        let vp_h = tab.last_viewport_height.max(320.0);
        let (has_selection, frame_range) = self.active_wordstar_selection_and_frame(pane_id);
        let formats = tab
            .session
            .selection()
            .map(|sel| tab.doc.read(|doc| doc.active_inline_formats(sel)))
            .unwrap_or_default();

        let (frame_x, frame_y, frame_w, frame_h) =
            compute_active_block_frame(tab, frame_range, (origin_x, origin_y), (vp_w, vp_h));

        let ctx = HudRenderContext {
            palette: self.settings.theme.palette(),
            select_mode: self.input.shift_held,
            has_selection,
            selected_block_count: tab.selected_blocks.len(),
            ring: self.settings.wordstar_ring,
            formats,
            last_fired: self.input.wordstar_hud.last_fired,
            reveal: alpha,
        };

        let veil_layer = view_light_paper_veil(
            ctx.palette,
            ctx.select_mode || ctx.has_selection,
            (origin_x, origin_y, vp_w, vp_h),
            (frame_x, frame_y, frame_w, frame_h),
            alpha,
        );

        let top_rail = container(opaque(view_top_motion_rail(&ctx)))
            .width(Length::Fixed(frame_w))
            .center_x(Length::Fixed(frame_w));
        let left_rail = view_side_motion_rail(&ctx, true);
        let right_rail = view_side_motion_rail(&ctx, false);
        let bottom_rail = container(opaque(view_bottom_rail_and_action_deck(&ctx)))
            .width(Length::Fixed(frame_w))
            .center_x(Length::Fixed(frame_w));

        let top_x = frame_x.max(origin_x + 8.0);
        let top_y = (frame_y - 36.0).max(top_h + 4.0);
        let side_y = (frame_y + frame_h * 0.5 - 32.0).clamp(origin_y + 46.0, origin_y + vp_h - 140.0);
        let left_x = (frame_x - 86.0).max(origin_x + 6.0);
        let right_x = (frame_x + frame_w + 10.0).min(origin_x + vp_w - 80.0);
        let bot_x = frame_x.max(origin_x + 8.0);
        let bot_h_est = if ctx.has_selection { 108.0 } else { 70.0 };
        let bot_y = (frame_y + frame_h + 10.0).min(origin_y + vp_h - bot_h_est - 8.0);

        container(stack![
            veil_layer,
            UnclampedPin::clamped(top_rail, top_x, top_y, 6.0),
            UnclampedPin::clamped(opaque(left_rail), left_x, side_y, 6.0),
            UnclampedPin::clamped(opaque(right_rail), right_x, side_y, 6.0),
            UnclampedPin::clamped(bottom_rail, bot_x, bot_y, 6.0),
        ])
        .id(Id::new(WORDSTAR_HUD_RAILS_ID))
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }
}

fn compute_active_block_frame(
    tab: &crate::doc_widget::LiveTabModel,
    frame_range: (usize, usize),
    pane_origin: (f32, f32),
    vp_size: (f32, f32),
) -> (f32, f32, f32, f32) {
    let (ox, oy) = pane_origin;
    let (vp_w, vp_h) = vp_size;
    let mut min_x = f32::MAX;
    let mut min_y = f32::MAX;
    let mut max_x = f32::MIN;
    let mut max_y = f32::MIN;
    for br in tab.visible_blocks.iter() {
        if br.block_idx >= frame_range.0 && br.block_idx <= frame_range.1 {
            min_x = min_x.min(br.x);
            min_y = min_y.min(br.y);
            max_x = max_x.max(br.x + br.width);
            max_y = max_y.max(br.y + br.height);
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
        let fy = (oy + caret.y - 8.0).clamp(oy + 56.0, oy + vp_h - 170.0);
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
        .padding([3, 6])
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
        .padding([3, 6])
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
    container(
        text(cap)
            .size(10.0)
            .font(kit::ui_font_mono())
            .color(with_alpha(accent, alpha)),
    )
    .padding([1, 4])
    .style(move |_| container::Style {
        background: Some(Background::Color(with_alpha(accent, 0.14 * alpha))),
        border: Border {
            color: with_alpha(accent, 0.34 * alpha),
            width: 1.0,
            radius: 4.0.into(),
        },
        ..container::Style::default()
    })
    .into()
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
    let icon: Element<'a, Message> = match kind {
        Some(fk) => kit::inline_format_icon(fk, icon_rgb),
        None => icons::icon_svg(icons::LINK_SVG, 12.5, with_alpha(icon_rgb, ctx.reveal)).into(),
    };
    let inner = row![keycap_badge(slot.key_cap(), accent, ctx.reveal), icon]
        .spacing(4)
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
            .size(11.0)
            .color(with_alpha(ctx.palette.ink, ctx.reveal)),
    ]
    .spacing(4)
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

fn view_bottom_rail_and_action_deck<'a>(ctx: &HudRenderContext) -> Element<'a, Message> {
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

    let mut deck = column![rail_shell(
        lower_motion,
        motion_accent,
        ctx.palette,
        ctx.reveal
    )]
    .spacing(4)
    .align_x(Alignment::Center);

    if ctx.has_selection {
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
        deck = deck.push(rail_shell(sel_row, sel_accent, ctx.palette, ctx.reveal));
    }

    let teal = teal_structural(ctx.palette);
    let divider_color = ctx.palette.border;
    let always_on = row![
        action_text_pill(WordStarSlot::EditPaste, teal, ctx),
        action_text_pill(WordStarSlot::EditUndo, teal, ctx),
        action_text_pill(WordStarSlot::EditRedo, teal, ctx),
        container(space::vertical())
            .width(Length::Fixed(1.0))
            .height(Length::Fixed(14.0))
            .style(move |_| kit::flat_surface(divider_color)),
        action_text_pill(WordStarSlot::BlockMoveUp, teal, ctx),
        action_text_pill(WordStarSlot::BlockMoveDown, teal, ctx),
        action_text_pill(WordStarSlot::BlockDuplicate, teal, ctx),
        action_text_pill(WordStarSlot::BlockTurnInto, teal, ctx),
    ]
    .spacing(3)
    .align_y(Alignment::Center);
    deck = deck.push(rail_shell(always_on, teal, ctx.palette, ctx.reveal));

    deck.into()
}
