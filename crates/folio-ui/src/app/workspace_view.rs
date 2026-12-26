//! Recursive split-pane tree rendering, leaf document surfaces, block hover chrome, and drag overlays.

use super::block_export::BlockExportKind;
use super::transclusion_ops::transclusion_change_button_id;
use super::video_ops::VideoPlayerAction;
use super::margin_comments::{
    MarginViewportSlice, VisibleCommentAnchor, collect_visible_comment_anchors,
};
use super::{FolioApp, Message};
use crate::doc_widget::{DocumentWidget, DocumentWidgetFlags, LiveTabModel, UnclampedPin};
use crate::icons;
use crate::kit;
use crate::render_list::{
    BLOCK_INSERT_BOTTOM_BUTTON_ID, BLOCK_INSERT_TOP_BUTTON_ID, BlockInsertEdge, HoveredBlock,
    PANE_HEADER_SLOT_HEIGHT_PX, VisibleImageRect, VisibleTransclusionRect, VisibleVideoRect,
    citation_popup_rect, resolve_gripper_target,
};
use crate::workspace::{DropZone, PaneId, PaneNode, SplitAxis, TabEntry};
use folio_core::BlockType;
use iced::widget::{
    Id, button, column, container, image, mouse_area, opaque, pin, row, space, stack, text,
};
use iced::{Alignment, Background, Border, Color, Element, Length, Shadow, Vector, mouse};
use std::sync::Arc;

fn pin_above_bottom_bar<'a>(pin_el: Element<'a, Message>, reserve_px: f32) -> Element<'a, Message> {
    if reserve_px > 0.0 {
        container(pin_el)
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(iced::Padding {
                bottom: reserve_px,
                ..iced::Padding::ZERO
            })
            .into()
    } else {
        pin_el
    }
}

impl FolioApp {
    pub(super) fn view_pane_node<'a>(&'a self, node: &'a PaneNode) -> Element<'a, Message> {
        match node {
            PaneNode::Split {
                axis,
                ratio,
                first,
                second,
            } => {
                let first_portion = ((*ratio * 100.0).round() as u16).clamp(10, 90);
                let second_portion = 100 - first_portion;
                let a = self.view_pane_node(first);
                let b = self.view_pane_node(second);
                let effective_axis = if *axis == SplitAxis::Vertical
                    && self.responsive_metrics().stack_vertical_splits()
                {
                    SplitAxis::Horizontal
                } else {
                    *axis
                };
                match effective_axis {
                    SplitAxis::Vertical => row![
                        container(a)
                            .width(Length::FillPortion(first_portion))
                            .height(Length::Fill),
                        container(b)
                            .width(Length::FillPortion(second_portion))
                            .height(Length::Fill),
                    ]
                    .spacing(8)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .into(),
                    SplitAxis::Horizontal => column![
                        container(a)
                            .width(Length::Fill)
                            .height(Length::FillPortion(first_portion)),
                        container(b)
                            .width(Length::Fill)
                            .height(Length::FillPortion(second_portion)),
                    ]
                    .spacing(8)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .into(),
                }
            }
            PaneNode::Leaf {
                pane_id,
                tabs,
                active_tab,
            } => self.view_leaf_pane(*pane_id, tabs, *active_tab),
        }
    }

    fn view_leaf_pane<'a>(
        &'a self,
        pane_id: PaneId,
        tabs: &'a [TabEntry],
        active_tab: usize,
    ) -> Element<'a, Message> {
        let p = self.active_theme().palette();
        let is_focused = self.workspace.focused_pane == pane_id;
        let single_pane = self.workspace.is_single_pane();
        let hold_unfocused_header = self
            .drag
            .as_tab()
            .is_some_and(|d| d.from_pane == pane_id && !d.from_was_focused);
        let is_recessed = !single_pane && !is_focused;
        let sheet_t = self.motion.workbench_sheet.value();
        let focus_t = if single_pane {
            1.0
        } else {
            self.motion.pane_focus_value(pane_id.0, is_focused)
        };
        let card_t = (sheet_t * focus_t).clamp(0.0, 1.0);
        let card_radius = 12.0 * card_t;
        let surface_bg = crate::motion::lerp_rgba(p.paper_recessed, p.paper, focus_t);
        let dark = kit::is_dark_palette(p);
        let card_pad = if dark && sheet_t > 0.05 { 1.0 } else { 0.0 };
        let inner_radius = (card_radius - card_pad).max(0.0);
        let top_radius = iced::border::Radius {
            top_left: inner_radius,
            top_right: inner_radius,
            bottom_right: 0.0,
            bottom_left: 0.0,
        };
        let header_h = PANE_HEADER_SLOT_HEIGHT_PX - card_pad;

        // Tonal Focus Wash: pre-allocate the 28 px mini-tab-bar slot at the top of every leaf
        // pane at all times (subtracting dark-theme `card_pad` so `canvas.y - pane.y` stays an
        // exact 28.0 px across Light and Dark themes, focus changes, and splits).
        let header_slot: Element<'_, Message> =
            if !single_pane && (!is_focused || hold_unfocused_header) {
                self.view_pane_tab_bar(pane_id, tabs, active_tab, (surface_bg, top_radius, header_h))
            } else {
                container(space::horizontal())
                    .height(Length::Fixed(header_h))
                    .width(Length::Fill)
                    .style(move |_| kit::rounded_surface(surface_bg, top_radius))
                    .into()
            };

        let active_entry = tabs.get(active_tab);
        let active_tab_model = active_entry.and_then(|e| self.tab_models.get(&e.tab_id));
        let canvas = self.view_pane_document_canvas(
            pane_id,
            is_focused,
            is_recessed,
            active_entry.and_then(|e| self.tab_models.get(&e.tab_id).map(|t| (e.tab_id, t))),
        );
        let mut media_stack = stack![canvas];

        let (visible_images, visible_videos) = active_tab_model
            .map(|tab| self.visible_media_for_tab(tab))
            .unwrap_or_default();
        for img_rect in &visible_images {
            if let Some(cached) = self.media.image_cache.get(&img_rect.path) {
                let img_widget = image(cached.handle.clone())
                    .width(Length::Fixed(img_rect.width))
                    .height(Length::Fixed(img_rect.height))
                    .content_fit(iced::ContentFit::Fill);
                media_stack = media_stack.push(UnclampedPin::new(
                    img_widget,
                    img_rect.x,
                    img_rect.y,
                    img_rect.width,
                    img_rect.height,
                ));
            }
        }
        if let Some(entry) = active_entry {
            for vid_rect in &visible_videos {
                if let Some(loaded) = self.media.video_cache.get(&vid_rect.path) {
                    let vid_widget =
                        self.view_video_overlay(pane_id, entry.tab_id, vid_rect, loaded);
                    media_stack = media_stack.push(UnclampedPin::new(
                        vid_widget,
                        vid_rect.x,
                        vid_rect.y,
                        vid_rect.width,
                        vid_rect.height,
                    ));
                }
            }
        }

        let metadata_layer: Element<'_, Message> = if let (Some(entry), Some(tab)) =
            (active_entry, active_tab_model)
            && let Some((meta_rect, _)) = self.visible_metadata_for_tab(tab)
        {
            let meta_widget = self.view_metadata_form_overlay(pane_id, entry.doc_id, &meta_rect);
            UnclampedPin::new(
                meta_widget,
                meta_rect.x,
                meta_rect.y,
                meta_rect.width,
                meta_rect.height,
            )
            .into()
        } else {
            empty_stack_slot()
        };

        // Isolate dynamic media and hover chrome in their own sub-stacks before fixed-slot
        // popups so media loads, hover changes, or Shift toggles never shift positional
        // Iced `Tree` indices and wipe focused popup inputs.
        let mut hover_stack = stack![empty_stack_slot()];
        for overlay in self.view_pane_hover_chrome(
            pane_id,
            active_tab_model,
            &visible_images,
            &visible_videos,
        ) {
            hover_stack = hover_stack.push(overlay);
        }
        if let Some(gripper) = self.view_pane_drag_gripper(pane_id, active_tab_model) {
            hover_stack = hover_stack.push(gripper);
        }
        if let Some(pill) = self.view_pane_active_block_handle(pane_id, active_tab_model) {
            hover_stack = hover_stack.push(pill);
        }
        for trans_btn in self.view_pane_transclusion_buttons(pane_id, active_tab_model) {
            hover_stack = hover_stack.push(trans_btn);
        }

        let margin_comments_layer = self.view_pane_margin_comments(pane_id, active_tab_model);
        let clipped_overlays = self.view_pane_clipped_overlays(pane_id, active_tab_model);
        let layers = stack![
            media_stack.width(Length::Fill).height(Length::Fill),
            metadata_layer,
            margin_comments_layer,
            hover_stack.width(Length::Fill).height(Length::Fill),
            clipped_overlays,
        ];

        let clipped_layers = container(layers)
            .id(Id::from(format!("workspace-pane-canvas-{}", pane_id.0)))
            .width(Length::Fill)
            .height(Length::Fill)
            .clip(true);

        let conflict_banner = self.view_pane_external_disk_conflict_banner(pane_id, active_entry);
        let pane_body = build_leaf_pane_body(
            header_slot,
            conflict_banner,
            clipped_layers.into(),
            (surface_bg, sheet_t, card_pad, inner_radius),
        );

        container(pane_body)
            .id(Id::from(format!("workspace-pane-{}", pane_id.0)))
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(card_pad)
            .style(move |_| document_sheet_card_style(p, surface_bg, card_t))
            .into()
    }

    fn view_pane_tab_bar<'a>(
        &'a self,
        pane_id: PaneId,
        tabs: &'a [TabEntry],
        active_tab: usize,
        surface: ([f32; 4], iced::border::Radius, f32),
    ) -> Element<'a, Message> {
        let (surface_bg, top_radius, header_h) = surface;
        let tab_strip = self.view_scrollable_tab_strip(pane_id, tabs, active_tab, false);
        container(tab_strip)
            .id(Id::from(format!("pane-recessed-header-{}", pane_id.0)))
            .height(Length::Fixed(header_h))
            .padding([3, 12])
            .width(Length::Fill)
            .align_y(Alignment::Center)
            .style(move |_| kit::rounded_surface(surface_bg, top_radius))
            .into()
    }

    fn view_pane_margin_comments<'a>(
        &'a self,
        pane_id: PaneId,
        active_tab: Option<&'a LiveTabModel>,
    ) -> Element<'a, Message> {
        let fallback = self.pane_effective_viewport_size(pane_id);
        let (vp_w_pane, vp_h_pane, comment_anchors): (f32, f32, Vec<VisibleCommentAnchor>) =
            active_tab
                .map(|t| {
                    let vw = t.last_viewport_width;
                    let vh = t.last_viewport_height;
                    let anchors = t.doc.read(|doc| {
                        collect_visible_comment_anchors(
                            doc,
                            &t.visible_blocks,
                            MarginViewportSlice {
                                scroll_y: t.scroll_y,
                                vp_w: vw,
                                vp_h: vh,
                                typo: &self.typo,
                            },
                        )
                    });
                    (vw, vh, anchors)
                })
                .unwrap_or((fallback.width, fallback.height, Vec::new()));
        let hovered_block_idx = self
            .hover
            .block
            .and_then(|(hp, hb)| (hp == pane_id).then_some(hb.rect.block_idx));
        self.view_margin_comments_layer(
            pane_id,
            &comment_anchors,
            hovered_block_idx,
            iced::Size::new(vp_w_pane, vp_h_pane),
        )
    }

    fn view_pane_document_canvas<'a>(
        &'a self,
        pane_id: PaneId,
        is_focused: bool,
        is_recessed: bool,
        active_tab: Option<(crate::workspace::TabId, &'a LiveTabModel)>,
    ) -> Element<'a, Message> {
        let drag_for_pane = self.drag.as_block().filter(|d| d.pane_id == pane_id);
        let modal_open = self.overlay.blocks_editor_keyboard();

        let Some((tab_id, tab)) = active_tab else {
            return container(text("No open document"))
                .width(Length::Fill)
                .height(Length::Fill)
                .into();
        };
        let ac_open = self
            .overlay
            .as_autocomplete()
            .is_some_and(|a| a.pane_id == pane_id);
        let metadata_card_height_px = tab
            .doc
            .read(|doc| self.metadata_card_height_for_doc(crate::workspace::DocId(tab.doc_id), doc));
        let screenplay_page_breaks =
            self.screenplay_page_breaks_for_doc(crate::workspace::DocId(tab.doc_id));
        let is_height_authority =
            self.is_height_authority_pane(pane_id, crate::workspace::DocId(tab.doc_id));
        DocumentWidget {
            pane_id: pane_id.0,
            flags: DocumentWidgetFlags::NONE
                .with_focused(is_focused)
                .with_accepts_keyboard(is_focused && !modal_open)
                .with_autocomplete_open(ac_open)
                .with_block_menu_open(self.overlay.is_block_menu())
                .with_block_drag_pending(drag_for_pane.is_some())
                .with_spellcheck_enabled(self.settings.spellcheck_enabled)
                .with_typewriter_scroll(tab.typewriter_engaged(self.settings.typewriter_scroll))
                .with_recessed_surface(is_recessed)
                .with_show_page_breaks(self.settings.canvas_guides.show_page_breaks)
                .with_height_authority(is_height_authority),
            focused_editor_pane: Arc::clone(&self.input.focused_editor_pane),
            block_drag_active: drag_for_pane.filter(|d| d.moved).map(|d| d.from_block),
            drop_indicator: drag_for_pane.and_then(|d| d.drop_indicator),
            focused_spell_issue: is_focused
                .then(|| self.spelling.focused_issue.clone())
                .flatten(),
            view: tab.view_snapshot(tab_id.0),
            services: Arc::clone(&self.services),
            theme: self.active_theme(),
            typo: self.typo.clone(),
            raster_mode: self.settings.raster_mode,
            focus_dimming: self.settings.focus_dimming,
            metadata_card_height_px,
            screenplay_page_breaks,
            motion: self.motion.canvas_motion_for_pane(
                pane_id.0,
                is_focused,
                self.workspace.is_single_pane(),
                self.active_theme().palette(),
            ),
            on_signal: Box::new(Message::Document),
        }
        .into()
    }

    fn view_pane_hover_chrome<'a>(
        &'a self,
        pane_id: PaneId,
        active_tab: Option<&'a LiveTabModel>,
        visible_images: &[VisibleImageRect],
        visible_videos: &[VisibleVideoRect],
    ) -> Vec<Element<'a, Message>> {
        let mut out = Vec::new();
        let chrome_blocked = self.drag.is_active()
            || self.overlay.blocks_hover_chrome()
            || self.input.shift_held
            || self.is_wordstar_selection_deck_visible();
        if chrome_blocked {
            return out;
        }
        let Some((hp, cached_hb)) = self.hover.block else {
            return out;
        };
        let cached_br = cached_hb.rect;
        if hp != pane_id {
            return out;
        }
        let fallback_h = self.pane_effective_viewport_size(pane_id).height;
        let (br, first_bib_rect, vp_h) = active_tab
            .map(|t| {
                let found = t
                    .visible_blocks
                    .iter()
                    .copied()
                    .find(|r| r.block_idx == cached_br.block_idx)
                    .unwrap_or(cached_br);
                let first_bib = t
                    .visible_blocks
                    .iter()
                    .copied()
                    .find(|r| r.block_type == BlockType::BibliographyEntry);
                (found, first_bib, t.last_viewport_height)
            })
            .unwrap_or((cached_br, None, fallback_h));

        if br.y + br.height <= 12.0 || br.height <= 4.0 {
            return out;
        }

        if br.block_type == BlockType::BibliographyEntry {
            let anchor = first_bib_rect.unwrap_or(br);
            out.push(self.view_block_export_trigger(
                pane_id,
                anchor,
                vp_h,
                BlockExportKind::Bibliography,
            ));
            return out;
        }

        if br.block_type == BlockType::Image {
            let anchor = visible_images
                .iter()
                .find(|im| im.block_idx == br.block_idx)
                .map_or((br.x, br.y, br.width), |im| (im.x, im.y, im.width));
            out.push(self.view_replace_media_button(
                "Replace image…",
                anchor,
                vp_h,
                Message::ReplaceImageBlock(pane_id, br.block_idx),
            ));
        } else if br.block_type == BlockType::Video {
            let anchor = visible_videos
                .iter()
                .find(|v| v.block_idx == br.block_idx)
                .map_or((br.x, br.y, br.width), |v| (v.x, v.y, v.width));
            out.push(self.view_replace_media_button(
                "Replace video…",
                anchor,
                vp_h,
                Message::VideoPlayer(VideoPlayerAction::ReplaceVideo {
                    pane_id,
                    block_idx: br.block_idx,
                }),
            ));
        } else if br.block_type == BlockType::Table {
            out.push(self.view_block_export_trigger(
                pane_id,
                br,
                vp_h,
                BlockExportKind::Table,
            ));
        }
        let hovered = HoveredBlock::new(br, cached_hb.insert_edge);
        let bubble_c_open_for_pane = self
            .active_window_selection_for_toolbar()
            .is_some_and(|info| info.pane_id == pane_id);
        let insert_bar_visible = !self.block_bubble_exposes_actions(pane_id)
            && !bubble_c_open_for_pane
            && match hovered.insert_edge {
                BlockInsertEdge::Top => br.y >= 0.0,
                BlockInsertEdge::Bottom => br.y + br.height >= 24.0,
            };
        if insert_bar_visible {
            out.push(self.view_block_insert_bar(pane_id, hovered));
        }
        out
    }

    fn view_replace_media_button<'a>(
        &'a self,
        label: &'static str,
        anchor: (f32, f32, f32),
        vp_h: f32,
        on_press: Message,
    ) -> Element<'a, Message> {
        let p = self.active_theme().palette();
        let (rx, ry, rw) = anchor;
        let btn_x = (rx + rw - 118.0).max(rx + 6.0);
        let btn_y = (ry + 8.0).clamp(8.0, (vp_h - 36.0).max(8.0));
        let replace_btn = button(
            text(label)
                .size(11.5)
                .wrapping(text::Wrapping::None)
                .color(kit::rgba(p.ink)),
        )
        .padding([4, 9])
        .style(move |_, status| button::Style {
            shadow: Shadow {
                color: Color::from_rgba(0.0, 0.0, 0.0, 0.18),
                offset: Vector::new(0.0, 2.0),
                blur_radius: 6.0,
            },
            ..kit::secondary_button_style(status, p)
        })
        .on_press(on_press);
        pin(opaque(replace_btn)).x(btn_x).y(btn_y).into()
    }

    fn view_pane_transclusion_buttons<'a>(
        &'a self,
        pane_id: PaneId,
        active_tab: Option<&'a LiveTabModel>,
    ) -> Vec<Element<'a, Message>> {
        let mut out = Vec::new();
        if self.drag.is_active() || self.overlay.blocks_hover_chrome() {
            return out;
        }
        let Some(tab) = active_tab else {
            return out;
        };
        let hovered_idx = self
            .hover
            .block
            .and_then(|(hp, hb)| (hp == pane_id).then_some(hb.rect.block_idx));
        let active_idx = tab.session.cursor.block;
        let vp_h = tab.last_viewport_height.max(120.0);
        let vp_w = tab.last_viewport_width.max(200.0);
        let doc_id = crate::workspace::DocId(tab.doc_id);
        for tr in self.visible_transclusions_for_tab(tab) {
            if tr.y + tr.height <= 12.0 || tr.y >= vp_h - 8.0 {
                continue;
            }
            if let Some(conflict_chip) =
                self.view_transclusion_conflict_banner(doc_id, &tr, (vp_w, vp_h))
            {
                out.push(conflict_chip);
            }
            let in_span = |idx: usize| idx >= tr.block_idx && idx < tr.span_end.max(tr.block_idx + 1);
            let show = tr.needs_attention
                || hovered_idx.is_some_and(in_span)
                || in_span(active_idx)
                || tab.selected_blocks.iter().copied().any(in_span);
            if !show {
                continue;
            }
            out.push(self.view_transclusion_change_button(pane_id, &tr, (vp_w, vp_h)));
        }
        out
    }

    fn view_transclusion_change_button<'a>(
        &'a self,
        pane_id: PaneId,
        tr: &VisibleTransclusionRect,
        viewport: (f32, f32),
    ) -> Element<'a, Message> {
        let (vp_w, vp_h) = viewport;
        let p = self.active_theme().palette();
        let label = if tr.target.trim().is_empty() {
            "Choose document…"
        } else {
            "Change…"
        };
        let approx_w = if tr.target.trim().is_empty() {
            142.0
        } else {
            78.0
        };
        let max_x = (vp_w - approx_w - 8.0).max(8.0);
        let btn_x = (tr.x + tr.width - approx_w - 8.0)
            .max(tr.x + 8.0)
            .clamp(8.0, max_x);
        let btn_y = (tr.y + 6.0).clamp(8.0, (vp_h - 36.0).max(8.0));
        let needs_attention = tr.needs_attention;
        let btn = container(
            button(
                row![
                    icons::icon_svg(
                        icons::FILE_TEXT_SVG,
                        if needs_attention { 12.0 } else { 11.0 },
                        kit::rgba(p.muted_ink),
                    ),
                    text(label)
                        .size(if needs_attention { 11.5 } else { 10.5 })
                        .wrapping(text::Wrapping::None)
                        .color(kit::rgba(if needs_attention { p.ink } else { p.muted_ink })),
                ]
                .spacing(4)
                .align_y(Alignment::Center),
            )
            .padding(if needs_attention { [4, 9] } else { [2, 7] })
            .style(move |_, status| {
                if needs_attention {
                    return button::Style {
                        shadow: Shadow {
                            color: Color::from_rgba(0.0, 0.0, 0.0, 0.14),
                            offset: Vector::new(0.0, 2.0),
                            blur_radius: 6.0,
                        },
                        ..kit::secondary_button_style(status, p)
                    };
                }
                let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
                let mut bg = p.paper;
                bg[3] = if hovered { 0.96 } else { 0.78 };
                let mut brd = p.border;
                brd[3] = if hovered { 0.70 } else { 0.32 };
                button::Style {
                    background: Some(Background::Color(kit::rgba(bg))),
                    text_color: kit::rgba(if hovered { p.ink } else { p.muted_ink }),
                    border: Border {
                        color: kit::rgba(brd),
                        width: 1.0,
                        radius: 5.0.into(),
                    },
                    shadow: Shadow::default(),
                    snap: true,
                }
            })
            .on_press(Message::ReplaceTransclusionBlock(pane_id, tr.block_idx)),
        )
        .id(Id::from(transclusion_change_button_id(tr.block_idx)));
        pin(opaque(btn)).x(btn_x).y(btn_y).into()
    }

    fn view_block_insert_bar<'a>(
        &'a self,
        pane_id: PaneId,
        hovered: HoveredBlock,
    ) -> Element<'a, Message> {
        let p = self.active_theme().palette();
        let br = hovered.rect;
        let insert_at = hovered.insert_at();
        let (bar_y, bar_id) = if insert_at == 0 {
            ((br.y - 11.0).max(6.0), BLOCK_INSERT_TOP_BUTTON_ID)
        } else {
            (
                (br.y + br.height - 11.0).max(8.0),
                BLOCK_INSERT_BOTTOM_BUTTON_ID,
            )
        };
        let picker_x = (br.x + (br.width * 0.5 - 155.0).max(0.0)).max(16.0);
        let picker_y = bar_y + 20.0;
        let plus_pill = button(text("+").size(12.0).color(kit::rgba(p.muted_ink)))
            .padding([0, 7])
            .style(move |_, status| {
                let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
                button::Style {
                    background: Some(Background::Color(if hovered {
                        kit::rgba(p.selection)
                    } else {
                        kit::rgba(p.paper)
                    })),
                    text_color: kit::rgba(if hovered { p.accent } else { p.muted_ink }),
                    border: Border {
                        color: kit::rgba(if hovered { p.accent } else { p.border }),
                        width: 1.0,
                        radius: 9.0.into(),
                    },
                    ..button::Style::default()
                }
            })
            .on_press(Message::OpenInsertPicker(
                pane_id, insert_at, picker_x, picker_y,
            ));

        let subtle_line = kit::rgba_alpha(p.border, 0.65);
        let line_seg = move || {
            container(space::horizontal())
                .width(Length::Fill)
                .height(Length::Fixed(1.0))
                .style(move |_| container::Style {
                    background: Some(Background::Color(subtle_line)),
                    ..container::Style::default()
                })
        };
        let insert_bar = row![
            line_seg(),
            kit::with_id(bar_id, opaque(plus_pill)),
            line_seg()
        ]
        .spacing(6)
        .width(Length::Fixed(br.width))
        .align_y(Alignment::Center);
        pin(insert_bar).x(br.x).y(bar_y).into()
    }

    /// Pane-local overlays that belong inside the clipped leaf canvas (`FocusFilter` banner and
    /// tab-drag split drop zones).
    fn view_pane_clipped_overlays<'a>(
        &'a self,
        pane_id: PaneId,
        active_tab: Option<&'a LiveTabModel>,
    ) -> Element<'a, Message> {
        let can_drop_onto_pane = self.responsive_metrics().allows_pane_splitting()
            && self.drag.as_tab().is_some_and(|drag| {
                drag.from_pane != pane_id
                    || self
                        .workspace
                        .tabs_of(drag.from_pane)
                        .is_some_and(|t| t.len() > 1)
            });
        let drop_zone_slot = if can_drop_onto_pane {
            let show_visual_zones = matches!(
                self.hover.drop,
                Some((
                    hp,
                    DropZone::Top
                        | DropZone::Bottom
                        | DropZone::Left
                        | DropZone::Right
                        | DropZone::Center
                )) if hp == pane_id
            );
            self.view_split_drop_overlay(pane_id, show_visual_zones)
        } else {
            empty_stack_slot()
        };

        let fallback_w = self.pane_effective_viewport_size(pane_id).width.max(180.0);
        let vp_w = active_tab.map_or(fallback_w, |t| t.last_viewport_width.max(180.0));
        let focus_filter_slot = self
            .view_pane_focus_filter_bar(pane_id, active_tab, vp_w)
            .unwrap_or_else(empty_stack_slot);

        stack![focus_filter_slot, drop_zone_slot]
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    /// Window-level layer hosting floating pane-anchored popovers (`CitationHover`,
    /// `Autocomplete`, `InsertPicker`, `BlockMenu`, `BlockExport`, `CommentEditor`) in fixed
    /// positional slots translated to window coordinates and clamped by `UnclampedPin::clamped`,
    /// so short or narrow split panes never clip popover rendering or click hit-testing.
    pub(super) fn view_window_pane_popups(&self) -> Element<'_, Message> {
        let pane_context = |pane_id: PaneId| -> (Option<&TabEntry>, Option<&LiveTabModel>, f32, f32, f32, f32) {
            let entry = self.workspace.active_tab_of(pane_id);
            let tab = entry.and_then(|e| self.tab_models.get(&e.tab_id));
            let (origin_x, origin_y, _, _) = self.pane_canvas_window_origin(pane_id);
            let fallback = self.pane_effective_viewport_size(pane_id);
            let (vp_w, vp_h) = tab.map_or((fallback.width, fallback.height), |t| {
                (t.last_viewport_width.max(200.0), t.last_viewport_height.max(120.0))
            });
            (entry, tab, origin_x, origin_y, vp_w, vp_h)
        };

        let citation_slot = if !self.drag.is_active()
            && !self.overlay.blocks_hover_chrome()
            && let Some((cp, ref cit)) = self.hover.citation
            && let (Some(entry), _, origin_x, origin_y, vp_w, vp_h) = pane_context(cp)
        {
            let (cx, cy, card_w, _card_h) = citation_popup_rect(cit, vp_w, vp_h);
            let card = self.view_citation_hover_card(entry.doc_id, cit, card_w);
            UnclampedPin::clamped(card, origin_x + cx, origin_y + cy, 8.0).into()
        } else {
            empty_stack_slot()
        };

        let resp = self.responsive_metrics();
        let bottom_bar_reserve = if resp.uses_bottom_bar() {
            resp.titlebar_height() + 2.0
        } else {
            0.0
        };

        let autocomplete_slot = if let Some(ac) = self.overlay.as_autocomplete() {
            let (_, _, origin_x, origin_y, _, _) = pane_context(ac.pane_id);
            let popup = self.view_citation_autocomplete(ac);
            let win_x = origin_x + ac.caret_rect.x;
            let win_y = origin_y + ac.caret_rect.y + ac.caret_rect.height + 6.0;
            pin_above_bottom_bar(
                UnclampedPin::clamped(opaque(popup), win_x, win_y, 8.0).into(),
                bottom_bar_reserve,
            )
        } else {
            empty_stack_slot()
        };

        let insert_picker_slot = if let Some(picker) = self.overlay.as_insert_picker() {
            let (_, _, origin_x, origin_y, _, _) = pane_context(picker.pane_id);
            let picker_w = resp.clamp_popover_width(kit::block_picker_max_width());
            stack![
                dismiss_backdrop(),
                pin_above_bottom_bar(
                    UnclampedPin::clamped(
                        self.view_insert_picker(picker, picker_w),
                        origin_x + picker.x,
                        origin_y + picker.y,
                        8.0,
                    )
                    .into(),
                    bottom_bar_reserve,
                ),
            ]
            .into()
        } else {
            empty_stack_slot()
        };

        let block_menu_slot = self.view_window_block_menu_slot();

        let block_export_slot =
            if let super::ActiveOverlay::BlockExportMenu(menu) = self.overlay {
                let (_, _, origin_x, origin_y, _, _) = pane_context(menu.pane_id);
                stack![
                    dismiss_backdrop(),
                    self.view_block_export_dropdown(menu, origin_x, origin_y),
                ]
                .into()
            } else {
                empty_stack_slot()
            };

        let comment_editor_slot = if let Some(ed) = self.overlay.as_comment_editor() {
            let (_, active_tab, origin_x, origin_y, vp_w, vp_h) = pane_context(ed.pane_id);
            let anchor_xy = comment_editor_anchor_xy(
                active_tab,
                ed.block_id,
                ed.block_idx,
                &self.typo,
                vp_w,
            );
            let chain_entries =
                collect_chain_entries_for_editor(active_tab, ed.block_id, ed.flags);
            stack![
                dismiss_backdrop(),
                self.view_margin_comment_editor(
                    ed,
                    &chain_entries,
                    anchor_xy,
                    iced::Rectangle {
                        x: origin_x,
                        y: origin_y,
                        width: vp_w,
                        height: vp_h,
                    },
                ),
            ]
            .into()
        } else {
            empty_stack_slot()
        };

        let wordstar_slot = self.view_wordstar_hud_overlay();

        stack![
            citation_slot,
            wordstar_slot,
            autocomplete_slot,
            insert_picker_slot,
            block_menu_slot,
            block_export_slot,
            comment_editor_slot,
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

    fn view_window_block_menu_slot(&self) -> Element<'_, Message> {
        let Some(menu) = self.overlay.as_block_menu() else {
            return empty_stack_slot();
        };
        let resp = self.responsive_metrics();
        let active_tab = self
            .workspace
            .active_tab_of(menu.pane_id)
            .and_then(|e| self.tab_models.get(&e.tab_id));
        let (origin_x, origin_y, _, _) = self.pane_canvas_window_origin(menu.pane_id);
        let est_window_w = resp.window_size.width;

        let sel = block_menu_selection_summary(active_tab, menu.block_idx);
        let menu_w = resp.clamp_popover_width(kit::block_picker_max_width());
        let inline_submenus = resp.inline_menu_submenus();
        let win_x = (origin_x + menu.x).max(8.0);
        let win_y = (origin_y + menu.y).max(16.0);
        let sub_span = kit::menu_card_width(super::overlays::BLOCK_MENU_SUBMENU_W)
            + super::overlays::BLOCK_MENU_SUBMENU_GAP;
        let submenu_placement = if inline_submenus {
            super::overlays::BlockMenuSubmenuPlacement::Inline
        } else if win_x + menu_w + sub_span + 8.0 > est_window_w {
            super::overlays::BlockMenuSubmenuPlacement::Left
        } else {
            super::overlays::BlockMenuSubmenuPlacement::Right
        };
        let pin_x = if menu.open_submenu.is_some()
            && submenu_placement == super::overlays::BlockMenuSubmenuPlacement::Left
        {
            (win_x - sub_span).max(8.0)
        } else {
            win_x
        };
        let pinned: Element<'_, Message> = UnclampedPin::clamped(
            self.view_block_menu(
                menu,
                super::overlays::BlockMenuViewSummary {
                    selected_count: sel.selected_count,
                    uniform_type: sel.uniform_type,
                    flags: sel.flags,
                    comment_counts: sel.comment_counts,
                    show_dual_dialogue: sel.show_dual_dialogue,
                    dual_dialogue_active: sel.dual_dialogue_active,
                    menu_w,
                    submenu_placement,
                },
            ),
            pin_x,
            win_y,
            8.0,
        )
        .into();
        pin_above_bottom_bar(
            pinned,
            if resp.uses_bottom_bar() {
                resp.titlebar_height() + 2.0
            } else {
                0.0
            },
        )
    }

    fn view_pane_drag_gripper<'a>(
        &'a self,
        pane_id: PaneId,
        active_tab: Option<&'a LiveTabModel>,
    ) -> Option<Element<'a, Message>> {
        if self.uses_active_block_handle()
            || self.drag.is_active()
            || self.overlay.blocks_drag_gripper()
            || self.is_wordstar_hud_visible()
        {
            return None;
        }
        let (hp, cached_hb) = self.hover.block?;
        let cached_br = cached_hb.rect;
        if hp != pane_id {
            return None;
        }
        let (br, is_selected) = active_tab.and_then(|t| {
            resolve_gripper_target(
                cached_br,
                &t.visible_blocks,
                &t.selected_blocks,
                self.input.shift_held,
            )
        })?;
        let p = self.active_theme().palette();
        let grip_x = (br.x - 32.0).max(4.0);
        let grip_y = br.grip_y.max(4.0);
        let grip_icon = icons::icon_svg(
            icons::GRIP_SVG,
            14.0,
            kit::rgba(if is_selected { p.accent } else { p.muted_ink }),
        );
        let grip_visual = container(grip_icon)
            .id(Id::new("block-drag-gripper"))
            .width(Length::Fixed(22.0))
            .height(Length::Fixed(24.0))
            .center_x(Length::Fixed(22.0))
            .center_y(Length::Fixed(24.0))
            .style(move |_| container::Style {
                background: Some(Background::Color(kit::rgba(if is_selected {
                    p.selection
                } else {
                    p.chrome_bg
                }))),
                border: Border {
                    color: kit::rgba(if is_selected { p.accent } else { p.border }),
                    width: 1.0,
                    radius: 5.0.into(),
                },
                ..container::Style::default()
            });
        let grip_btn = mouse_area(grip_visual)
            .interaction(if self.input.shift_held {
                mouse::Interaction::Pointer
            } else {
                mouse::Interaction::Grab
            })
            .on_press(Message::BlockGripperPress(
                pane_id,
                br.block_idx,
                (grip_x + 28.0).max(44.0),
                grip_y,
            ))
            .on_release(Message::BlockDragRelease);
        Some(pin(opaque(grip_btn)).x(grip_x).y(grip_y).into())
    }

    /// Hover-free floating handle pill (`⋮⋮ | +`) anchored to the active block on compact
    /// viewports (`< 680 px`) and touchscreens. Tapping `⋮⋮` opens `BlockMenu`; dragging `⋮⋮`
    /// reorders blocks live on canvas; tapping `+` opens `InsertPicker` below the active block.
    fn view_pane_active_block_handle<'a>(
        &'a self,
        pane_id: PaneId,
        active_tab: Option<&'a LiveTabModel>,
    ) -> Option<Element<'a, Message>> {
        if pane_id != self.workspace.focused_pane
            || !self.uses_active_block_handle()
            || self.drag.is_active()
            || self.overlay.is_open()
            || self.is_wordstar_hud_visible()
        {
            return None;
        }
        let tab = active_tab?;
        if tab.session.selection().is_some() || !tab.selected_blocks.is_empty() {
            return None;
        }
        let active_idx = tab.session.cursor.block;
        let br = tab
            .visible_blocks
            .iter()
            .copied()
            .find(|r| r.block_idx == active_idx)?;
        if br.block_type == BlockType::BibliographyEntry {
            return None;
        }
        let fallback = self.pane_effective_viewport_size(pane_id);
        let vp_w = if tab.last_viewport_width > 1.0 {
            tab.last_viewport_width
        } else {
            fallback.width
        };
        let vp_h = if tab.last_viewport_height > 1.0 {
            tab.last_viewport_height
        } else {
            fallback.height
        };
        if br.y + br.height <= 12.0 || br.y >= vp_h - 8.0 {
            return None;
        }

        let insert_at = br.block_idx + 1;
        let is_sole_metadata = br.block_type == BlockType::DocumentMetadata;
        let (paste_footprint, paste_action) = super::clipboard_state::resolve_block_bubble_paste(
            self.clipboard.kind(),
            super::block_type_accepts_inline_paste(br.block_type),
            pane_id,
            insert_at,
        );
        let pill_size = kit::block_action_bubble_size(kit::BlockBubbleFootprint {
            has_copy_cut: !is_sole_metadata,
            paste: paste_footprint,
        });
        let mut pill_pos =
            super::compute_active_block_handle_pos(br, iced::Size::new(vp_w, vp_h), pill_size);
        let has_narrow_comment_pill = pill_pos.y + pill_size.height > br.y
            && (vp_w - (br.x + br.width + 18.0) - 14.0) < super::MARGIN_GUTTER_MIN_WIDE_PX
            && tab.doc.read(|doc| {
                br.block_idx < doc.block_count()
                    && !doc
                        .block_annotations_or_empty(doc.block(br.block_idx).id)
                        .comments()
                        .is_empty()
            });
        if has_narrow_comment_pill {
            let comment_pill_x = (vp_w - 40.0).max(8.0);
            pill_pos.x = pill_pos
                .x
                .min((comment_pill_x - 6.0 - pill_size.width).max(4.0));
        }
        let p = self.active_theme().palette();
        let menu_x = pill_pos.x;
        let menu_y = pill_pos.y + pill_size.height + 6.0;

        let bubble = kit::block_action_bubble(
            kit::BlockActionBubbleSpec {
                bubble_id: super::ACTIVE_BLOCK_HANDLE_PILL_ID,
                gripper_id: "block-drag-gripper",
                insert_id: BLOCK_INSERT_BOTTOM_BUTTON_ID,
                on_gripper_press: Message::BlockGripperPress(
                    pane_id,
                    br.block_idx,
                    menu_x,
                    menu_y,
                ),
                on_gripper_release: Message::BlockDragRelease,
                selection_actions: kit::BlockBubbleSelectionActions {
                    copy_cut: (!is_sole_metadata).then_some((
                        Message::BlockMenuCopy(pane_id, br.block_idx),
                        Message::BlockMenuCut(pane_id, br.block_idx),
                    )),
                    on_delete: Message::RequestDeleteBlocks(pane_id, br.block_idx),
                },
                paste_action,
                on_insert_below: Message::OpenInsertPicker(pane_id, insert_at, menu_x, menu_y),
            },
            p,
        );

        Some(pin(bubble).x(pill_pos.x).y(pill_pos.y).into())
    }

    fn view_split_drop_overlay(&self, pane_id: PaneId, visible: bool) -> Element<'_, Message> {
        let p = self.active_theme().palette();
        let make_zone = |zone: DropZone, label: &'static str, w: Length, h: Length| {
            let hovered = self.hover.drop == Some((pane_id, zone));
            let slug = match zone {
                DropZone::Top => "top",
                DropZone::Bottom => "bottom",
                DropZone::Left => "left",
                DropZone::Right => "right",
                DropZone::Center => "center",
                DropZone::TabSlot(_) => "slot",
            };
            let content: Element<'_, Message> = if visible {
                text(label)
                    .size(12.0)
                    .color(kit::rgba(if hovered { p.paper } else { p.accent }))
                    .into()
            } else {
                space::horizontal().into()
            };
            let box_el = container(content)
                .id(Id::from(format!("drop-zone-{}-{slug}", pane_id.0)))
                .width(w)
                .height(h)
                .center_x(w)
                .center_y(h)
                .style(move |_| {
                    if !visible {
                        return container::Style::default();
                    }
                    let accent = kit::rgba_alpha(p.accent, if hovered { 0.45 } else { 0.10 });
                    container::Style {
                        background: Some(Background::Color(accent)),
                        border: Border {
                            color: kit::rgba(p.accent),
                            width: if hovered { 2.0 } else { 1.0 },
                            radius: 4.0.into(),
                        },
                        ..container::Style::default()
                    }
                });
            mouse_area(box_el)
                .on_enter(Message::TabHoverDrop(Some((pane_id, zone))))
                .on_exit(Message::TabExitDrop(pane_id, zone))
                .on_release(Message::TabDropOn(pane_id, zone))
        };

        column![
            make_zone(
                DropZone::Top,
                "Split Top",
                Length::Fill,
                Length::FillPortion(2)
            ),
            row![
                make_zone(
                    DropZone::Left,
                    "Split Left",
                    Length::FillPortion(2),
                    Length::Fill
                ),
                make_zone(
                    DropZone::Center,
                    "Move Tab Here",
                    Length::FillPortion(6),
                    Length::Fill
                ),
                make_zone(
                    DropZone::Right,
                    "Split Right",
                    Length::FillPortion(2),
                    Length::Fill
                ),
            ]
            .height(Length::FillPortion(6))
            .width(Length::Fill),
            make_zone(
                DropZone::Bottom,
                "Split Bottom",
                Length::Fill,
                Length::FillPortion(2)
            ),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }
}

fn build_leaf_pane_body<'a>(
    header_slot: Element<'a, Message>,
    conflict_banner: Option<Element<'a, Message>>,
    clipped_layers: Element<'a, Message>,
    sheet_geom: ([f32; 4], f32, f32, f32),
) -> Element<'a, Message> {
    let (surface_bg, sheet_t, card_pad, inner_radius) = sheet_geom;
    let mut pane_body = column![header_slot]
        .width(Length::Fill)
        .height(Length::Fill);
    if let Some(banner) = conflict_banner {
        pane_body = pane_body.push(banner);
    }
    pane_body = pane_body.push(clipped_layers);
    if sheet_t > 0.01 {
        let bottom_cap_h = ((12.0 * sheet_t).round() - card_pad).max(1.0);
        let bottom_radius = iced::border::Radius {
            top_left: 0.0,
            top_right: 0.0,
            bottom_right: inner_radius,
            bottom_left: inner_radius,
        };
        pane_body = pane_body.push(
            container(space::horizontal())
                .height(Length::Fixed(bottom_cap_h))
                .width(Length::Fill)
                .style(move |_| kit::rounded_surface(surface_bg, bottom_radius)),
        );
    }
    pane_body.into()
}

fn empty_stack_slot<'a>() -> Element<'a, Message> {
    space::horizontal()
        .width(Length::Shrink)
        .height(Length::Shrink)
        .into()
}

fn dismiss_backdrop<'a>() -> Element<'a, Message> {
    mouse_area(
        container(space::horizontal())
            .width(Length::Fill)
            .height(Length::Fill),
    )
    .on_press(Message::DismissOverlay)
    .into()
}

fn comment_editor_anchor_xy(
    active_tab: Option<&LiveTabModel>,
    block_id: u64,
    hint_idx: usize,
    typo: &folio_typo::TypographyConfig,
    vp_w: f32,
) -> (f32, f32) {
    if let Some(t) = active_tab {
        let resolved_idx = t
            .doc
            .read(|d| d.block_index_by_id(block_id, Some(hint_idx)))
            .unwrap_or(hint_idx);
        if let Some(br) = t.visible_blocks.iter().find(|r| r.block_idx == resolved_idx) {
            let visible_right_x = t
                .visible_blocks
                .iter()
                .map(|r| r.x + r.width)
                .fold(br.x + br.width, f32::max);
            return (visible_right_x, br.y);
        }
        let frame_typo = folio_typo::clamped_frame_typography(typo, vp_w.max(240.0));
        let margin_x = folio_typo::responsive_centered_margin_x(vp_w.max(240.0), frame_typo.measure_px);
        let y = t.doc.read(|d| {
            let idx = resolved_idx.min(d.block_count().saturating_sub(1));
            (d.block_y_offset(idx) + f64::from(crate::render_list::DOCUMENT_TOP_PADDING_PX)
                - t.scroll_y) as f32
        });
        return (margin_x + frame_typo.measure_px, y);
    }
    (vp_w * 0.7, 96.0)
}

fn collect_chain_entries_for_editor(
    active_tab: Option<&LiveTabModel>,
    block_id: u64,
    flags: folio_core::BlockFlags,
) -> Vec<(usize, folio_core::BlockComment)> {
    let Some(t) = active_tab else {
        return Vec::new();
    };
    t.doc.read(|d| {
        d.block_annotations_or_empty(block_id)
            .comments()
            .iter()
            .enumerate()
            .filter(|(_, c)| c.flags == flags)
            .map(|(i, c)| (i, c.clone()))
            .collect()
    })
}

struct BlockMenuSelectionInfo {
    selected_count: usize,
    uniform_type: Option<BlockType>,
    flags: folio_core::BlockFlags,
    comment_counts: [usize; 5],
    show_dual_dialogue: bool,
    dual_dialogue_active: bool,
}

fn owning_character_dual_state(doc: &folio_core::DocumentBuffer, block_idx: usize) -> (bool, bool) {
    use folio_core::ScriptElementKind;
    if block_idx >= doc.block_count() {
        return (false, false);
    }
    match doc.block(block_idx).data.script_kind() {
        Some(ScriptElementKind::Character) => (true, doc.block(block_idx).data.is_dual_character()),
        Some(ScriptElementKind::Parenthetical | ScriptElementKind::Dialogue) => {
            let mut i = block_idx;
            while i > 0 {
                i -= 1;
                match doc.block(i).data.script_kind() {
                    Some(ScriptElementKind::Character) => {
                        return (true, doc.block(i).data.is_dual_character());
                    }
                    Some(ScriptElementKind::Parenthetical | ScriptElementKind::Dialogue) => {}
                    _ => break,
                }
            }
            (true, false)
        }
        _ => (false, false),
    }
}

fn block_menu_selection_summary(
    active_tab: Option<&LiveTabModel>,
    fallback_block: usize,
) -> BlockMenuSelectionInfo {
    let Some(t) = active_tab else {
        return BlockMenuSelectionInfo {
            selected_count: 1,
            uniform_type: Some(BlockType::Text),
            flags: folio_core::BlockFlags::EMPTY,
            comment_counts: [0; 5],
            show_dual_dialogue: false,
            dual_dialogue_active: false,
        };
    };
    let indices: Vec<usize> = if t.selected_blocks.is_empty() {
        vec![fallback_block]
    } else {
        t.selected_blocks.iter().copied().collect()
    };
    let selected_count = indices.len().max(1);
    t.doc.read(|d| {
        let fb = fallback_block.min(d.block_count().saturating_sub(1));
        let ann = d.block_annotations_at(fb);
        let flags = ann.flags();
        let mut comment_counts = [0usize; 5];
        for (slot, kind) in folio_core::BlockFlagKind::ALL.into_iter().enumerate() {
            let bit = folio_core::BlockFlags::from_kind(kind);
            comment_counts[slot] = ann
                .comments()
                .iter()
                .filter(|c| c.flags.contains(bit))
                .count();
        }
        let first = indices
            .first()
            .copied()
            .filter(|&i| i < d.block_count())
            .map(|i| d.block(i).data.block_type());
        let uniform_type = first.and_then(|ft| {
            let all_same = indices
                .iter()
                .all(|&i| i < d.block_count() && d.block(i).data.block_type() == ft);
            all_same.then_some(ft)
        });
        let (show_dual_dialogue, dual_dialogue_active) = if selected_count == 1 {
            owning_character_dual_state(d, fb)
        } else {
            (false, false)
        };
        BlockMenuSelectionInfo {
            selected_count,
            uniform_type,
            flags,
            comment_counts,
            show_dual_dialogue,
            dual_dialogue_active,
        }
    })
}

/// Floating rounded paper sheet card surface on the seamless `paper_recessed` Workbench desk.
///
/// Declares elevation once: light themes use a soft paper shadow with zero border; dark themes
/// use a quiet `1 px` hairline with zero shadow. At `card_t == 0.0` (Focus mode or recessed split
/// pane), renders completely flat and borderless.
fn document_sheet_card_style(
    p: crate::theme::ThemePalette,
    surface_bg: [f32; 4],
    card_t: f32,
) -> container::Style {
    let t = card_t.clamp(0.0, 1.0);
    if t <= 0.01 {
        return kit::flat_surface(surface_bg);
    }
    let dark = kit::is_dark_palette(p);
    let radius = 12.0 * t;
    let border = if dark {
        Border {
            color: kit::rgba_alpha(p.border, 0.72 * t),
            width: if t > 0.05 { 1.0 } else { 0.0 },
            radius: radius.into(),
        }
    } else {
        Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: radius.into(),
        }
    };
    let shadow = if dark {
        Shadow::default()
    } else {
        Shadow {
            color: kit::rgba_alpha(p.ink, 0.075 * t),
            offset: Vector::new(0.0, 2.0 * t),
            blur_radius: 14.0 * t,
        }
    };
    container::Style {
        background: Some(Background::Color(kit::rgba(surface_bg))),
        border,
        shadow,
        ..container::Style::default()
    }
}
