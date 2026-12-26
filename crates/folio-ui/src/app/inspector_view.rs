//! Left Document sidebar (`Outline`, `Search`, `Spelling`) over `UnifiedDocumentMap`
//! and right Sources sidebar (`Citations`, `Library`).

use super::widgets::truncate;
use super::{FolioApp, LeftDrawer, Message, PlacementChoice, RightDrawer, StyleChoice};
use crate::doc_map::{
    DocumentMapBacking, UnifiedDocumentMap, UnifiedDocumentMapHandlers, UnifiedDocumentMapView,
};
use crate::icons;
use crate::kit::{self, SegmentOption};
use crate::match_review::{MatchReviewColors, MatchReviewPanelSpec, view_match_review_panel};
use crate::motion_widgets::{SlidingInkRule, sidebar_ink_tab_style};
use folio_cite::{BibliographyPlacement, CitationStyle, LibraryFilter};
use folio_core::CalloutKind;
use folio_spell::{DocSpellIssue, ScriptLintKind, SpellIssueKind};
use iced::widget::{Id, button, column, container, row, space, text};
use iced::{Alignment, Background, Border, Element, Length, Padding};
use std::sync::Arc;

/// Fixed logical width of the left Document sidebar (`Outline`, `Search`, `Spelling`).
pub(super) const LEFT_SIDEBAR_WIDTH: f32 = 324.0;

/// Fixed logical width of the right Sources sidebar (`Citations`, `Library`).
pub(super) const RIGHT_SIDEBAR_WIDTH: f32 = 340.0;

/// Upper cap on rendered rows in the Right Inspector `Citations` drawer so thesis-scale
/// bibliographies stay `O(viewport)`-fast on every `view()` frame.
const MAX_RENDERED_DOC_CITATION_ROWS: usize = 200;

struct SidebarTabSpec<'a> {
    id_str: &'static str,
    icon_bytes: &'static [u8],
    label: &'a str,
    active: bool,
    badge: (usize, [f32; 4]),
    on_press: Message,
}

fn view_sidebar_tab<'a>(
    spec: SidebarTabSpec<'a>,
    p: crate::theme::ThemePalette,
) -> Element<'a, Message> {
    let (badge_count, badge_col) = spec.badge;
    let fg = kit::rgba(if spec.active { p.ink } else { p.muted_ink });
    let icon_fg = kit::rgba(if spec.active { p.accent } else { p.muted_ink });
    let mut inner = row![
        icons::icon_svg(spec.icon_bytes, 14.0, icon_fg),
        text(spec.label)
            .size(11.5)
            .wrapping(text::Wrapping::None)
            .color(fg),
    ]
    .spacing(4)
    .align_y(Alignment::Center);
    if badge_count > 0 {
        inner = inner.push(kit::count_badge(badge_count, badge_col, p, None));
    }
    container(
        button(container(inner).width(Length::Fill).center_x(Length::Fill))
            .width(Length::Fill)
            .padding([6, 4])
            .style(move |_, status| sidebar_ink_tab_style(spec.active, status, p))
            .on_press(spec.on_press),
    )
    .id(Id::new(spec.id_str))
    .width(Length::Fill)
    .into()
}

struct SidebarShellSpec<'a> {
    header: Element<'a, Message>,
    tabs: Element<'a, Message>,
    body: Element<'a, Message>,
    body_pad: [u16; 2],
    header_height: f32,
    width: f32,
    radius: iced::border::Radius,
}

fn view_sidebar_shell<'a>(
    spec: SidebarShellSpec<'a>,
    p: crate::theme::ThemePalette,
) -> Element<'a, Message> {
    let header_box = container(spec.header)
        .height(Length::Fixed(spec.header_height))
        .padding(Padding {
            top: 0.0,
            right: 10.0,
            bottom: 0.0,
            left: 10.0,
        })
        .width(Length::Fill)
        .align_y(Alignment::Center);

    container(
        column![
            header_box,
            container(spec.tabs).padding([4, 10]),
            container(spec.body)
                .padding(spec.body_pad)
                .width(Length::Fill)
                .height(Length::Fill),
        ]
        .width(Length::Fill)
        .height(Length::Fill),
    )
    .width(Length::Fixed(spec.width))
    .height(Length::Fill)
    .style(move |_| kit::rounded_surface(p.paper_recessed, spec.radius))
    .into()
}

fn view_overlay_drawer_close_button<'a>(
    id_str: &'static str,
    on_press: Message,
    p: crate::theme::ThemePalette,
) -> Element<'a, Message> {
    kit::with_id(
        id_str,
        button(icons::icon_svg(icons::CLOSE_SVG, 15.0, kit::rgba(p.muted_ink)))
            .padding([8, 8])
            .style(move |_, status| kit::chrome_toggle_style(false, status, p))
            .on_press(on_press),
    )
}

impl FolioApp {
    pub(super) fn view_outline_sidebar(&self) -> Element<'_, Message> {
        self.view_outline_sidebar_sheet(LEFT_SIDEBAR_WIDTH, false)
    }

    pub(super) fn view_outline_sidebar_sheet(
        &self,
        width: f32,
        is_overlay: bool,
    ) -> Element<'_, Message> {
        let p = self.active_theme().palette();
        let drawer = self.settings.left_drawer_tab;
        let spell_issue_count = if self.settings.spellcheck_enabled {
            self.services.spell_cache.doc_issues().len()
        } else {
            0
        };
        let search_match_count = self.search.matches.len();

        let header: Element<'_, Message> = if is_overlay {
            row![
                text("Document").size(13.0).color(kit::rgba(p.ink)),
                space::horizontal(),
                view_overlay_drawer_close_button(
                    super::LEFT_OVERLAY_DRAWER_CLOSE_ID,
                    Message::ToggleOutline,
                    p,
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into()
        } else {
            let toggle_btn = kit::icon_button(
                icons::PANEL_LEFT_SVG,
                16.0,
                self.settings.panels.outline_open,
                Message::ToggleOutline,
                p,
            );
            let toggle_el = if self.settings.panels.outline_open {
                kit::with_id("titlebar-toggle-outline", toggle_btn)
            } else {
                toggle_btn
            };
            row![
                toggle_el,
                text("Document").size(12.5).color(kit::rgba(p.ink)),
                self.view_titlebar_drag_spacer(),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into()
        };

        let tabs = column![
            row![
                view_sidebar_tab(
                    SidebarTabSpec {
                        id_str: "left-tab-outline",
                        icon_bytes: icons::OUTLINE_SVG,
                        label: "Outline",
                        active: drawer == LeftDrawer::Outline,
                        badge: (0, p.accent),
                        on_press: Message::SelectLeftDrawer(LeftDrawer::Outline),
                    },
                    p,
                ),
                view_sidebar_tab(
                    SidebarTabSpec {
                        id_str: "inspector-tab-search",
                        icon_bytes: icons::SEARCH_SVG,
                        label: "Search",
                        active: drawer == LeftDrawer::Search,
                        badge: (search_match_count, p.search_minimap_pill),
                        on_press: Message::SelectLeftDrawer(LeftDrawer::Search),
                    },
                    p,
                ),
                view_sidebar_tab(
                    SidebarTabSpec {
                        id_str: "inspector-tab-spelling",
                        icon_bytes: icons::SPELL_CHECK_SVG,
                        label: "Spelling",
                        active: drawer == LeftDrawer::Spelling,
                        badge: (spell_issue_count, p.spell_error),
                        on_press: Message::SelectLeftDrawer(LeftDrawer::Spelling),
                    },
                    p,
                ),
            ]
            .spacing(2)
            .align_y(Alignment::Center),
            SlidingInkRule::new(3, self.motion.left_tab_rule.value(), kit::rgba(p.accent)),
        ]
        .spacing(2)
        .into();

        let body: Element<'_, Message> = match drawer {
            LeftDrawer::Outline => self.view_outline_drawer(),
            LeftDrawer::Search => self.view_search_drawer(),
            LeftDrawer::Spelling => self.view_spelling_drawer(),
        };

        let inner_r = if is_overlay {
            0.0
        } else {
            self.window_inner_radius()
        };
        view_sidebar_shell(
            SidebarShellSpec {
                header,
                tabs,
                body,
                body_pad: [0, 0],
                header_height: if is_overlay { 44.0 } else { 40.0 },
                width,
                radius: iced::border::Radius {
                    top_left: inner_r,
                    top_right: 0.0,
                    bottom_right: 0.0,
                    bottom_left: if self.status_hud_visible() { 0.0 } else { inner_r },
                },
            },
            p,
        )
    }

    pub(super) fn view_right_inspector(&self, drawer: RightDrawer) -> Element<'_, Message> {
        self.view_right_inspector_sheet(drawer, RIGHT_SIDEBAR_WIDTH, false)
    }

    pub(super) fn view_right_inspector_sheet(
        &self,
        drawer: RightDrawer,
        width: f32,
        is_overlay: bool,
    ) -> Element<'_, Message> {
        let p = self.active_theme().palette();
        let entity_badge_count = self
            .active_doc_id()
            .map_or(0, |doc_id| {
                let snap = self.services.entity_cache.snapshot();
                if snap.doc_id == doc_id.0 {
                    snap.entities.len()
                } else {
                    0
                }
            });

        let header: Element<'_, Message> = if is_overlay {
            row![
                text("Sources").size(13.0).color(kit::rgba(p.ink)),
                space::horizontal(),
                view_overlay_drawer_close_button(
                    super::RIGHT_OVERLAY_DRAWER_CLOSE_ID,
                    Message::ToggleRightPanel,
                    p,
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into()
        } else {
            let toggle_btn = kit::icon_button(
                icons::PANEL_RIGHT_SVG,
                16.0,
                self.settings.panels.right_panel_open,
                Message::ToggleRightPanel,
                p,
            );
            let toggle_el = if self.settings.panels.right_panel_open {
                kit::with_id("titlebar-toggle-right-panel", toggle_btn)
            } else {
                toggle_btn
            };
            let mut header_row = row![
                toggle_el,
                text("Sources").size(12.5).color(kit::rgba(p.ink)),
                self.view_titlebar_drag_spacer(),
            ]
            .spacing(8)
            .align_y(Alignment::Center);
            if self.settings.panels.right_panel_open && !crate::platform::uses_host_chrome() {
                header_row = header_row.push(self.view_window_controls());
            }
            header_row.into()
        };

        let tabs = column![
            row![
                view_sidebar_tab(
                    SidebarTabSpec {
                        id_str: "inspector-tab-citations",
                        icon_bytes: icons::BOOK_OPEN_SVG,
                        label: "Citations",
                        active: drawer == RightDrawer::DocumentCitations,
                        badge: (0, p.accent),
                        on_press: Message::SelectRightDrawer(RightDrawer::DocumentCitations),
                    },
                    p,
                ),
                view_sidebar_tab(
                    SidebarTabSpec {
                        id_str: "inspector-tab-library",
                        icon_bytes: icons::LIBRARY_SVG,
                        label: "Library",
                        active: drawer == RightDrawer::AllBookmarks,
                        badge: (0, p.accent),
                        on_press: Message::SelectRightDrawer(RightDrawer::AllBookmarks),
                    },
                    p,
                ),
                view_sidebar_tab(
                    SidebarTabSpec {
                        id_str: super::RIGHT_TAB_ENTITIES_ID,
                        icon_bytes: icons::USER_SVG,
                        label: "Entities",
                        active: drawer == RightDrawer::Entities,
                        badge: (entity_badge_count, p.accent),
                        on_press: Message::SelectRightDrawer(RightDrawer::Entities),
                    },
                    p,
                ),
            ]
            .spacing(2)
            .align_y(Alignment::Center),
            SlidingInkRule::new(3, self.motion.right_tab_rule.value(), kit::rgba(p.accent)),
        ]
        .spacing(2)
        .into();

        let body: Element<'_, Message> = match drawer {
            RightDrawer::DocumentCitations => self.view_document_citations_drawer(),
            RightDrawer::AllBookmarks => self.view_all_bookmarks_drawer(),
            RightDrawer::Entities => self.view_entities_inspector_drawer(),
        };

        let inner_r = if is_overlay {
            0.0
        } else {
            self.window_inner_radius()
        };
        let body_pad = if width < 300.0 { [10, 10] } else { [12, 14] };
        view_sidebar_shell(
            SidebarShellSpec {
                header,
                tabs,
                body,
                body_pad,
                header_height: if is_overlay { 44.0 } else { 40.0 },
                width,
                radius: iced::border::Radius {
                    top_left: 0.0,
                    top_right: inner_r,
                    bottom_right: if self.status_hud_visible() { 0.0 } else { inner_r },
                    bottom_left: 0.0,
                },
            },
            p,
        )
    }

    fn view_document_citations_drawer(&self) -> Element<'_, Message> {
        let p = self.active_theme().palette();
        let Some(doc) = self.active_document() else {
            return text("No active document").size(12.0).into();
        };
        let styles = CitationStyle::all().map(StyleChoice);
        let placements = [
            PlacementChoice(BibliographyPlacement::Bibliography),
            PlacementChoice(BibliographyPlacement::Footnote),
        ];

        let is_custom = doc.has_custom_citation_settings
            || doc.citation_style != self.settings.citation_style
            || doc.placement != self.settings.placement;
        let scope_header: Element<'_, Message> = row![
            text("This document")
                .size(11.0)
                .color(kit::rgba(p.muted_ink)),
            space::horizontal(),
            if is_custom {
                kit::subtle_button(
                    "Reset to default",
                    Message::ResetDocumentCitationsToDefault,
                    p,
                )
            } else {
                text("Default")
                    .size(10.5)
                    .color(kit::rgba(p.muted_ink))
                    .into()
            },
        ]
        .align_y(Alignment::Center)
        .into();

        let mut col = column![
            scope_header,
            kit::with_id(
                "doc-citation-style-dropdown",
                kit::dropdown(
                    styles,
                    Some(StyleChoice(doc.citation_style)),
                    Message::SelectDocumentCitationStyle,
                    p,
                ),
            ),
            kit::with_id(
                "doc-citation-placement-dropdown",
                kit::dropdown(
                    placements,
                    Some(PlacementChoice(doc.placement)),
                    Message::SelectDocumentPlacement,
                    p,
                ),
            ),
        ]
        .spacing(8);

        let cite_out = self.services.citation_cache.doc_output(doc.id.0);
        if cite_out.occurrences.is_empty() {
            col = col.push(
                text("No citations in this document yet. Type [@ anywhere in the editor to search and insert from your bookmarks.")
                    .size(12.0)
                    .color(kit::rgba(p.muted_ink)),
            );
        } else {
            let total_entries = cite_out.formatted.entries.len();
            let shown_entries = total_entries.min(MAX_RENDERED_DOC_CITATION_ROWS);
            let mut entries_col = column![].spacing(10);
            for entry in cite_out.formatted.entries.iter().take(shown_entries) {
                let (first_block, occ_count) = cite_out
                    .key_stats
                    .get(&entry.cite_key)
                    .copied()
                    .unwrap_or((0, 0));

                let item = column![
                    row![
                        text(format!("[{}] @{}", entry.number, entry.cite_key))
                            .size(12.0)
                            .color(kit::rgba(p.accent)),
                        space::horizontal(),
                        text(format!("{occ_count}×"))
                            .size(11.0)
                            .color(kit::rgba(p.muted_ink)),
                    ],
                    text(entry.formatted_text.clone())
                        .size(12.0)
                        .color(kit::rgba(p.ink)),
                    row![
                        kit::subtle_button("Jump", Message::JumpToBlock(first_block), p),
                        kit::subtle_button(
                            "Enrich",
                            Message::TriggerEnrich(entry.cite_key.clone()),
                            p,
                        ),
                        kit::subtle_button(
                            "Edit",
                            Message::OpenCitationEditor(entry.cite_key.clone()),
                            p,
                        ),
                    ]
                    .spacing(4),
                ]
                .spacing(5)
                .padding(Padding {
                    top: 6.0,
                    right: 12.0,
                    bottom: 6.0,
                    left: 0.0,
                });
                entries_col = entries_col.push(item);
            }
            if total_entries > shown_entries {
                entries_col = entries_col.push(
                    text(format!("Showing {shown_entries} of {total_entries} citations"))
                        .size(11.0)
                        .color(kit::rgba(p.muted_ink)),
                );
            }
            col = col.push(crate::kinetic_scrollable::kinetic_scrollable(entries_col).height(Length::Fill));
        }

        col.height(Length::Fill).into()
    }

    fn view_all_bookmarks_drawer(&self) -> Element<'_, Message> {
        let p = self.active_theme().palette();
        let snap = self.citations_ui.search_index.load();
        let total_synced = snap.len();
        let page_hits = self.citations_ui.bookmarks_page_hits.clone();

        let mut list = column![].spacing(10);
        for hit in page_hits {
            let meta_line = if hit.is_bookmark && hit.visit_count > 0 {
                format!(
                    "★ · {} · {} visits",
                    truncate(&hit.domain, 24),
                    hit.visit_count
                )
            } else if hit.is_bookmark {
                format!("★ Bookmark · {}", truncate(&hit.domain, 28))
            } else if hit.visit_count > 1 {
                format!("{} · {} visits", truncate(&hit.domain, 26), hit.visit_count)
            } else {
                truncate(&hit.domain, 36)
            };

            let header = row![
                self.view_domain_icon(&hit.domain),
                column![
                    text(truncate(&hit.title, 42))
                        .size(12.5)
                        .color(kit::rgba(p.ink)),
                    text(meta_line).size(10.5).color(kit::rgba(p.muted_ink)),
                ]
                .spacing(2),
            ]
            .spacing(8)
            .align_y(Alignment::Center);

            let mut row_col = column![header].spacing(4);

            if !hit.folder.is_empty() {
                row_col = row_col.push(text(hit.folder).size(10.0).color(kit::rgba(p.muted_ink)));
            }

            if !hit.used_in_docs.is_empty() {
                let mut tags_row = row![].spacing(4);
                for doc_tag in hit.used_in_docs.iter().take(3) {
                    let pill =
                        container(text(doc_tag.clone()).size(10.0).color(kit::rgba(p.accent)))
                            .padding([2, 6])
                            .style(move |_| container::Style {
                                background: Some(Background::Color(kit::rgba(p.selection))),
                                border: Border {
                                    radius: 10.0.into(),
                                    ..Border::default()
                                },
                                ..container::Style::default()
                            });
                    tags_row = tags_row.push(pill);
                }
                row_col = row_col.push(tags_row);
            }

            row_col = row_col.push(
                row![
                    kit::subtle_button("Cite", Message::CiteBookmarkKey(hit.cite_key.clone()), p),
                    kit::subtle_button("Enrich", Message::TriggerEnrich(hit.cite_key.clone()), p),
                    kit::subtle_button("Edit", Message::OpenCitationEditor(hit.cite_key), p),
                    space::horizontal(),
                    kit::subtle_button("Forget", Message::ForgetUrl(hit.url.clone()), p),
                    kit::subtle_button("Site", Message::ForgetDomain(hit.domain), p),
                ]
                .spacing(3)
                .align_y(Alignment::Center),
            );

            list = list.push(
                container(row_col)
                    .padding(Padding {
                        top: 6.0,
                        right: 12.0,
                        bottom: 6.0,
                        left: 0.0,
                    })
                    .width(Length::Fill),
            );
        }

        let filter_row = kit::segmented_control(
            [
                SegmentOption {
                    label: "All",
                    active: self.citations_ui.library_filter == LibraryFilter::All,
                    on_press: Message::SetLibraryFilter(LibraryFilter::All),
                    id: None,
                },
                SegmentOption {
                    label: "History",
                    active: self.citations_ui.library_filter == LibraryFilter::History,
                    on_press: Message::SetLibraryFilter(LibraryFilter::History),
                    id: None,
                },
                SegmentOption {
                    label: "Bookmarks",
                    active: self.citations_ui.library_filter == LibraryFilter::Bookmarks,
                    on_press: Message::SetLibraryFilter(LibraryFilter::Bookmarks),
                    id: None,
                },
            ],
            true,
            p,
        );

        let pager = row![
            text(format!(
                "{} archived · page {}",
                total_synced,
                self.citations_ui.bookmarks_page + 1
            ))
            .size(11.0)
            .color(kit::rgba(p.muted_ink)),
            space::horizontal(),
            kit::subtle_button("Prev", Message::BookmarksPageStep(-1), p),
            kit::subtle_button("Next", Message::BookmarksPageStep(1), p),
        ]
        .align_y(Alignment::Center)
        .spacing(4);

        column![
            kit::text_field(
                "Search history and bookmarks by title or URL...",
                &self.citations_ui.bookmarks_query,
                Message::BookmarksQueryChanged,
                p,
            )
            .id(Id::new("bookmarks-search")),
            filter_row,
            pager,
            crate::kinetic_scrollable::kinetic_scrollable(list).height(Length::Fill),
        ]
        .spacing(8)
        .height(Length::Fill)
        .into()
    }

    pub(super) fn doc_map_handlers(
        &self,
        on_select_match: impl Fn(usize) -> Message + 'static,
    ) -> UnifiedDocumentMapHandlers<Message> {
        UnifiedDocumentMapHandlers {
            on_toggle_collapse: Some(Box::new(Message::ToggleDocumentMapSection)),
            on_select_match: Box::new(on_select_match),
            on_select_block: Box::new(Message::JumpToBlock),
            on_move_blocks: Some(Box::new(|range, target_gap| {
                Message::MoveDocumentMapBlocks { range, target_gap }
            })),
            on_scroll_viewport: Some(Box::new(|delta_y| Message::ScrollActivePaneFromMap {
                delta_y,
            })),
            on_scrub_fraction: Some(Box::new(Message::ScrubActivePaneFromMap)),
        }
    }

    fn view_outline_drawer(&self) -> Element<'_, Message> {
        let p = self.active_theme().palette();
        if self.active_document().is_none() {
            return container(
                text("No active document")
                    .size(12.0)
                    .color(kit::rgba(p.muted_ink)),
            )
            .padding([12, 14])
            .into();
        }
        let show_spell = self.settings.spellcheck_enabled && !self.services.spell_dict.is_empty();
        let map_widget: Element<'_, Message> = UnifiedDocumentMap::new(
            UnifiedDocumentMapView {
                backing: DocumentMapBacking::Virtual(Arc::clone(&self.doc_map.source)),
                collapsed_headings: self.active_collapsed_headings(),
                camera: self.active_doc_map_camera(),
                show_highlights: true,
                focused_match_idx: self.search.focused_idx,
                colors: MatchReviewColors {
                    highlight: p.search_minimap_pill,
                    focus_bg: p.search_match,
                },
                secondary_highlight: show_spell.then_some(p.spell_error),
                palette: p,
            },
            self.doc_map_handlers(Message::FocusSearchMatchAt),
        )
        .into();

        container(map_widget)
            .id(Id::new("outline-doc-map"))
            .padding([10, 14])
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    fn view_focused_spelling_section<'a>(
        &'a self,
        focused: &DocSpellIssue,
    ) -> Element<'a, Message> {
        let p = self.active_theme().palette();
        if let SpellIssueKind::ScriptLint(lint) = focused.kind {
            let warn = p.callout_colors(CalloutKind::Warning);
            let top_row = row![
                kit::token_badge(
                    lint.label(),
                    kit::rgba(warn.surface_tint),
                    kit::rgba(warn.accent),
                ),
                space::horizontal(),
            ]
            .spacing(4)
            .align_y(Alignment::Center);

            if let Some(ref fix) = focused.quick_fix {
                let chip_label = match lint {
                    ScriptLintKind::ConsecutiveSpaces => "Fix spacing".to_owned(),
                    ScriptLintKind::SpeakerCasingDrift => truncate(fix, 18),
                    _ => truncate(fix, 18),
                };
                let chip = kit::accent_chip(
                    chip_label,
                    Message::ApplySpellSuggestion {
                        block: focused.block,
                        raw_range: focused.raw_range.clone(),
                        word: focused.word.clone(),
                        replacement: fix.clone(),
                    },
                    p,
                );
                let action_row = row![
                    container(chip).width(Length::Fill),
                    kit::with_id(
                        "spelling-fix-focused",
                        kit::primary_button("Fix", Message::AutoCorrectFocusedIssue, p),
                    ),
                ]
                .spacing(6)
                .align_y(Alignment::Center);
                return column![top_row, action_row].spacing(7).into();
            }

            return column![
                top_row,
                text(lint.description())
                    .size(11.0)
                    .color(kit::rgba(p.muted_ink)),
            ]
            .spacing(7)
            .into();
        }

        let epoch = self.services.spell_worker.dict_epoch();
        let suggestions: &[String] = self
            .spelling
            .cached_suggestions
            .as_ref()
            .filter(|(w, e, _)| w == &focused.word && *e == epoch)
            .map_or(&[], |(_, _, list)| list.as_slice());
        let has_suggestions = !suggestions.is_empty();

        let top_row = row![
            kit::token_badge(
                truncate(&focused.word, 24),
                kit::spell_badge_bg(p),
                kit::rgba(p.spell_error),
            ),
            space::horizontal(),
            kit::subtle_button("Add", Message::AddWordToDictionary(focused.word.clone()), p),
            kit::subtle_button(
                "Ignore",
                Message::IgnoreWordInSession(focused.word.clone()),
                p,
            ),
        ]
        .spacing(4)
        .align_y(Alignment::Center);

        let chips_el: Element<'a, Message> = if has_suggestions {
            let mut sugg_row = row![].spacing(5).align_y(Alignment::Center);
            for (idx, s) in suggestions.iter().enumerate() {
                let s_label = truncate(s, 18);
                let msg = Message::ApplySpellSuggestion {
                    block: focused.block,
                    raw_range: focused.raw_range.clone(),
                    word: focused.word.clone(),
                    replacement: s.clone(),
                };
                let chip = if idx == 0 {
                    kit::accent_chip(s_label, msg, p)
                } else {
                    kit::secondary_button(s_label, msg, p)
                };
                sugg_row = sugg_row.push(chip);
            }
            sugg_row.wrap().into()
        } else {
            text("No suggestions")
                .size(11.0)
                .color(kit::rgba(p.muted_ink))
                .into()
        };

        let mut action_row = row![container(chips_el).width(Length::Fill)]
            .spacing(6)
            .align_y(Alignment::Center);
        if has_suggestions {
            action_row = action_row.push(kit::with_id(
                "spelling-fix-focused",
                kit::primary_button("Fix", Message::AutoCorrectFocusedIssue, p),
            ));
        }

        column![top_row, action_row].spacing(7).into()
    }

    fn view_spelling_drawer(&self) -> Element<'_, Message> {
        let p = self.active_theme().palette();
        let issues = self.services.spell_cache.doc_issues();
        let dict_loaded = !self.services.spell_dict.is_empty();
        let has_issues = !issues.is_empty();
        let active_total = if self.settings.spellcheck_enabled && (dict_loaded || has_issues) {
            issues.len()
        } else {
            0
        };

        let (header_title, dot_color) = if !self.settings.spellcheck_enabled {
            ("Spellcheck paused", kit::rgba(p.muted_ink))
        } else if !dict_loaded {
            ("Dictionary not loaded", kit::rgba(p.muted_ink))
        } else {
            (
                "Live check active",
                kit::rgba(p.semantic_status_colors().success),
            )
        };

        let header = row![
            kit::status_dot(dot_color),
            text(header_title).size(12.0).color(kit::rgba(p.ink)),
            space::horizontal(),
            kit::with_id(
                "spelling-toggle-pause",
                kit::secondary_button(
                    if self.settings.spellcheck_enabled {
                        "Pause"
                    } else {
                        "Enable"
                    },
                    Message::ToggleSpellcheck,
                    p,
                ),
            ),
        ]
        .spacing(7)
        .align_y(Alignment::Center)
        .into();

        let empty_status_label = if !self.settings.spellcheck_enabled {
            "Click Enable to resume checking".to_owned()
        } else if !dict_loaded {
            "Add en.fst dictionary to enable checking".to_owned()
        } else {
            "No spelling issues".to_owned()
        };

        let effective_focus = (active_total > 0).then(|| {
            self.spelling.focused_issue_idx
                .filter(|&i| i < active_total)
                .unwrap_or(0)
        });

        let bulk_action = if let Some(progress) = self.spelling.fix_all_in_flight {
            let ratio = if progress.total > 0 {
                progress.completed as f32 / progress.total as f32
            } else {
                0.0
            };
            Some(
                row![
                    column![
                        kit::with_id(
                            "spelling-fix-all-progress",
                            kit::progress_bar(ratio, 58.0, 4.0, p),
                        ),
                        text(format!("{} / {}", progress.completed, progress.total))
                            .size(10.0)
                            .wrapping(text::Wrapping::None)
                            .color(kit::rgba(p.muted_ink)),
                    ]
                    .spacing(3)
                    .align_x(Alignment::End),
                    kit::with_id(
                        "spelling-cancel-fix-all",
                        kit::secondary_button("Cancel", Message::CancelSpellFixAll, p),
                    ),
                ]
                .spacing(6)
                .align_y(Alignment::Center)
                .into(),
            )
        } else {
            (active_total > 0).then(|| {
                kit::with_id(
                    "spelling-fix-all",
                    kit::secondary_button("Fix All", Message::AutoCorrectAllIssues, p),
                )
            })
        };

        let focused_section =
            effective_focus.map(|idx| self.view_focused_spelling_section(&issues[idx]));

        view_match_review_panel(MatchReviewPanelSpec {
            header,
            total_matches: active_total,
            focused_match_idx: effective_focus,
            scanning: false,
            empty_status_label,
            empty_status_color: p.muted_ink,
            bulk_action,
            on_prev: Message::StepSpellingIssue { forward: false },
            on_next: Message::StepSpellingIssue { forward: true },
            focused_section,
            map_hint: if self.show_desktop_shortcut_hints() {
                "F7 / Shift+F7 · Tab fixes"
            } else {
                ""
            },
            map_view: UnifiedDocumentMapView {
                backing: DocumentMapBacking::Virtual(Arc::clone(&self.doc_map.source)),
                collapsed_headings: self.active_collapsed_headings(),
                camera: self.active_doc_map_camera(),
                show_highlights: self.settings.spellcheck_enabled && (dict_loaded || has_issues),
                focused_match_idx: effective_focus,
                colors: MatchReviewColors {
                    highlight: p.spell_error,
                    focus_bg: p.spell_focus_bg,
                },
                secondary_highlight: None,
                palette: p,
            },
            map_handlers: self.doc_map_handlers(Message::FocusSpellingIssueAt),
            palette: p,
        })
    }
}
