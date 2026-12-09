//! Left Outline sidebar and right Inspector drawers (Citations, Library, Spelling).

use super::widgets::{
    action_btn, hairline_h, icon_chrome_btn, menu_row_style, pick_list_menu_style, pick_list_style,
    pill_toggle_style, quiet_btn, rgba, rounded_surface, segment_btn, text_input_style, truncate,
};
use super::{FolioApp, Message, PlacementChoice, RightDrawer, StyleChoice};
use crate::icons;
use crate::spell_minimap::{MinimapSnapshot, SpellingMinimap};
use folio_cite::{BibliographyPlacement, CitationStyle, LibraryFilter};
use folio_spell::DocSpellIssue;
use iced::widget::{
    Id, button, column, container, pick_list, row, scrollable, space, text, text_input,
};
use iced::{Alignment, Background, Border, Color, Element, Length, Padding};

impl FolioApp {
    pub(super) fn view_outline_sidebar(&self) -> Element<'_, Message> {
        let p = self.theme.palette();
        let heading_count = self.active_document().map_or(0, |doc| doc.headings.len());

        let mut header_row = row![
            icon_chrome_btn(icons::PANEL_LEFT_SVG, 16.0, true, Message::ToggleOutline, p,),
            text("Outline").size(12.5).color(rgba(p.ink)),
            self.view_titlebar_drag_spacer(),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        if heading_count > 0 {
            header_row = header_row.push(
                container(
                    text(format!("{heading_count}"))
                        .size(10.5)
                        .color(rgba(p.muted_ink)),
                )
                .padding([1, 6])
                .style(move |_| container::Style {
                    background: Some(Background::Color(rgba(p.paper))),
                    border: Border {
                        color: rgba(p.border),
                        width: 1.0,
                        radius: 8.0.into(),
                    },
                    ..container::Style::default()
                }),
            );
        }

        let header = container(header_row)
            .height(Length::Fixed(40.0))
            .padding(Padding {
                top: 0.0,
                right: 10.0,
                bottom: 0.0,
                left: 10.0,
            })
            .width(Length::Fill)
            .align_y(Alignment::Center);

        let body = container(self.view_outline_drawer())
            .padding([10, 10])
            .width(Length::Fill)
            .height(Length::Fill);

        let inner_r = self.window_inner_radius();
        container(column![header, hairline_h(p.border), body].height(Length::Fill))
            .width(Length::Fixed(244.0))
            .height(Length::Fill)
            .style(move |_| {
                rounded_surface(
                    p.chrome_bg,
                    iced::border::Radius {
                        top_left: inner_r,
                        top_right: 0.0,
                        bottom_right: 0.0,
                        bottom_left: 0.0,
                    },
                )
            })
            .into()
    }

    pub(super) fn view_right_inspector(&self, drawer: RightDrawer) -> Element<'_, Message> {
        let p = self.theme.palette();
        let spell_issue_count = if self.spellcheck_enabled {
            self.services.spell_cache.doc_issues().len()
        } else {
            0
        };

        let top_header = container(
            row![
                icon_chrome_btn(
                    icons::PANEL_RIGHT_SVG,
                    16.0,
                    true,
                    Message::ToggleRightPanel,
                    p,
                ),
                self.view_titlebar_drag_spacer(),
                self.view_window_controls(),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .height(Length::Fixed(40.0))
        .padding(Padding {
            top: 0.0,
            right: 10.0,
            bottom: 0.0,
            left: 10.0,
        })
        .width(Length::Fill)
        .align_y(Alignment::Center);

        let inspector_tab = |target: RightDrawer,
                             id_str: &'static str,
                             icon_bytes: &'static [u8],
                             label: &'static str,
                             badge_count: usize|
         -> Element<'_, Message> {
            let active = drawer == target;
            let fg = rgba(if active { p.accent } else { p.muted_ink });
            let mut inner = row![
                icons::icon_svg(icon_bytes, 13.5, fg),
                text(label)
                    .size(11.5)
                    .wrapping(text::Wrapping::None)
                    .color(fg),
            ]
            .spacing(5)
            .align_y(Alignment::Center);
            if badge_count > 0 {
                inner = inner.push(
                    container(text(format!("{badge_count}")).size(9.5).color(Color::WHITE))
                        .padding([1, 5])
                        .style(move |_| container::Style {
                            background: Some(Background::Color(rgba(p.spell_error))),
                            border: Border {
                                radius: 8.0.into(),
                                ..Border::default()
                            },
                            ..container::Style::default()
                        }),
                );
            }
            container(
                button(container(inner).width(Length::Fill).center_x(Length::Fill))
                    .width(Length::Fill)
                    .padding([6, 6])
                    .style(move |_, status| pill_toggle_style(active, status, p))
                    .on_press(Message::SelectRightDrawer(target)),
            )
            .id(Id::new(id_str))
            .width(Length::Fill)
            .into()
        };

        let tabs = row![
            inspector_tab(
                RightDrawer::DocumentCitations,
                "inspector-tab-citations",
                icons::BOOK_OPEN_SVG,
                "Citations",
                0,
            ),
            inspector_tab(
                RightDrawer::AllBookmarks,
                "inspector-tab-library",
                icons::LIBRARY_SVG,
                "Library",
                0,
            ),
            inspector_tab(
                RightDrawer::Spelling,
                "inspector-tab-spelling",
                icons::SPELL_CHECK_SVG,
                "Spelling",
                spell_issue_count,
            ),
        ]
        .spacing(5)
        .align_y(Alignment::Center);

        let body: Element<'_, Message> = match drawer {
            RightDrawer::DocumentCitations => self.view_document_citations_drawer(),
            RightDrawer::AllBookmarks => self.view_all_bookmarks_drawer(),
            RightDrawer::Spelling => self.view_spelling_drawer(),
        };

        let inner_r = self.window_inner_radius();
        container(
            column![
                top_header,
                hairline_h(p.border),
                container(tabs).padding([8, 10]),
                hairline_h(p.border),
                container(body)
                    .padding([12, 14])
                    .width(Length::Fill)
                    .height(Length::Fill),
            ]
            .width(Length::Fill)
            .height(Length::Fill),
        )
        .width(Length::Fixed(372.0))
        .height(Length::Fill)
        .style(move |_| {
            rounded_surface(
                p.chrome_bg,
                iced::border::Radius {
                    top_left: 0.0,
                    top_right: inner_r,
                    bottom_right: 0.0,
                    bottom_left: 0.0,
                },
            )
        })
        .into()
    }

    fn view_document_citations_drawer(&self) -> Element<'_, Message> {
        let p = self.theme.palette();
        let Some(doc) = self.active_document() else {
            return text("No active document").size(12.0).into();
        };
        let styles = CitationStyle::all().map(StyleChoice);
        let placements = [
            PlacementChoice(BibliographyPlacement::Bibliography),
            PlacementChoice(BibliographyPlacement::Footnote),
        ];

        let is_custom = doc.has_custom_citation_settings
            || doc.citation_style != self.citation_style
            || doc.placement != self.placement;
        let scope_header: Element<'_, Message> = row![
            text("This document").size(11.0).color(rgba(p.muted_ink)),
            space::horizontal(),
            if is_custom {
                quiet_btn(
                    "Reset to default",
                    false,
                    Message::ResetDocumentCitationsToDefault,
                    p,
                )
            } else {
                text("Default").size(10.5).color(rgba(p.muted_ink)).into()
            },
        ]
        .align_y(Alignment::Center)
        .into();

        let mut col = column![
            scope_header,
            pick_list(
                styles,
                Some(StyleChoice(doc.citation_style)),
                Message::SelectDocumentCitationStyle,
            )
            .width(Length::Fill)
            .text_size(12.0)
            .padding([6, 10])
            .style(move |_, status| pick_list_style(status, p))
            .menu_style(move |_| pick_list_menu_style(p)),
            pick_list(
                placements,
                Some(PlacementChoice(doc.placement)),
                Message::SelectDocumentPlacement,
            )
            .width(Length::Fill)
            .text_size(12.0)
            .padding([6, 10])
            .style(move |_, status| pick_list_style(status, p))
            .menu_style(move |_| pick_list_menu_style(p)),
            hairline_h(p.border),
        ]
        .spacing(8);

        if doc.citations.is_empty() {
            col = col.push(
                text("No citations in this document yet. Type [@ anywhere in the editor to search and insert from your bookmarks.")
                    .size(12.0)
                    .color(rgba(p.muted_ink)),
            );
        } else {
            let mut entries_col = column![].spacing(4);
            for (idx, entry) in doc.formatted.entries.iter().enumerate() {
                let first_block = doc
                    .citations
                    .iter()
                    .find(|o| o.items.iter().any(|t| t.key == entry.cite_key))
                    .map_or(0, |o| o.block_idx);
                let occ_count = doc
                    .citations
                    .iter()
                    .filter(|o| o.items.iter().any(|t| t.key == entry.cite_key))
                    .count();

                let item = column![
                    row![
                        text(format!("[{}] @{}", entry.number, entry.cite_key))
                            .size(12.0)
                            .color(rgba(p.accent)),
                        space::horizontal(),
                        text(format!("{occ_count}×"))
                            .size(11.0)
                            .color(rgba(p.muted_ink)),
                    ],
                    text(&entry.formatted_text).size(12.0).color(rgba(p.ink)),
                    row![
                        quiet_btn("Jump", false, Message::JumpToBlock(first_block), p),
                        quiet_btn(
                            "Enrich",
                            false,
                            Message::TriggerEnrich(entry.cite_key.clone()),
                            p
                        ),
                        quiet_btn(
                            "Edit",
                            false,
                            Message::OpenCitationEditor(entry.cite_key.clone()),
                            p
                        ),
                    ]
                    .spacing(4),
                ]
                .spacing(5)
                .padding(Padding {
                    top: 8.0,
                    right: 12.0,
                    bottom: 8.0,
                    left: 0.0,
                });
                entries_col = entries_col.push(item);
                if idx + 1 < doc.formatted.entries.len() {
                    entries_col = entries_col.push(hairline_h(p.border));
                }
            }
            col = col.push(scrollable(entries_col).height(Length::Fill));
        }

        col.height(Length::Fill).into()
    }

    fn view_all_bookmarks_drawer(&self) -> Element<'_, Message> {
        let p = self.theme.palette();
        let snap = self.search_index.load();
        let total_synced = snap.len();
        let page_hits = self.bookmarks_page_hits.clone();

        let count = page_hits.len();
        let mut list = column![].spacing(2);
        for (idx, hit) in page_hits.into_iter().enumerate() {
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
                    text(truncate(&hit.title, 42)).size(12.5).color(rgba(p.ink)),
                    text(meta_line).size(10.5).color(rgba(p.muted_ink)),
                ]
                .spacing(2),
            ]
            .spacing(8)
            .align_y(Alignment::Center);

            let mut row_col = column![header].spacing(4);

            if !hit.folder.is_empty() {
                row_col = row_col.push(text(hit.folder).size(10.0).color(rgba(p.muted_ink)));
            }

            if !hit.used_in_docs.is_empty() {
                let mut tags_row = row![].spacing(4);
                for doc_tag in hit.used_in_docs.iter().take(3) {
                    let pill = container(text(doc_tag.clone()).size(10.0).color(rgba(p.accent)))
                        .padding([2, 6])
                        .style(move |_| container::Style {
                            background: Some(Background::Color(rgba(p.selection))),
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
                    quiet_btn(
                        "Cite",
                        false,
                        Message::CiteBookmarkKey(hit.cite_key.clone()),
                        p
                    ),
                    quiet_btn(
                        "Enrich",
                        false,
                        Message::TriggerEnrich(hit.cite_key.clone()),
                        p
                    ),
                    quiet_btn("Edit", false, Message::OpenCitationEditor(hit.cite_key), p),
                    space::horizontal(),
                    quiet_btn("Forget", false, Message::ForgetUrl(hit.url.clone()), p),
                    quiet_btn("Site", false, Message::ForgetDomain(hit.domain), p),
                ]
                .spacing(3)
                .align_y(Alignment::Center),
            );

            list = list.push(
                container(row_col)
                    .padding(Padding {
                        top: 8.0,
                        right: 12.0,
                        bottom: 8.0,
                        left: 0.0,
                    })
                    .width(Length::Fill),
            );
            if idx + 1 < count {
                list = list.push(hairline_h(p.border));
            }
        }

        let filter_row = row![
            segment_btn(
                "All",
                self.library_filter == LibraryFilter::All,
                Message::SetLibraryFilter(LibraryFilter::All),
                p,
            ),
            segment_btn(
                "History",
                self.library_filter == LibraryFilter::History,
                Message::SetLibraryFilter(LibraryFilter::History),
                p,
            ),
            segment_btn(
                "Bookmarks",
                self.library_filter == LibraryFilter::Bookmarks,
                Message::SetLibraryFilter(LibraryFilter::Bookmarks),
                p,
            ),
        ]
        .spacing(4);

        let pager = row![
            text(format!(
                "{} archived · page {}",
                total_synced,
                self.bookmarks_page + 1
            ))
            .size(11.0)
            .color(rgba(p.muted_ink)),
            space::horizontal(),
            quiet_btn("Prev", false, Message::BookmarksPageStep(-1), p),
            quiet_btn("Next", false, Message::BookmarksPageStep(1), p),
        ]
        .align_y(Alignment::Center)
        .spacing(4);

        column![
            text_input(
                "Search history and bookmarks by title or URL...",
                &self.bookmarks_query
            )
            .id(Id::new("bookmarks-search"))
            .on_input(Message::BookmarksQueryChanged)
            .size(12.5)
            .padding([7, 10])
            .style(move |_, status| text_input_style(status, p)),
            filter_row,
            pager,
            hairline_h(p.border),
            scrollable(list).height(Length::Fill),
        ]
        .spacing(8)
        .height(Length::Fill)
        .into()
    }

    fn view_outline_drawer(&self) -> Element<'_, Message> {
        let p = self.theme.palette();
        let Some(doc) = self.active_document() else {
            return text("No active document").size(12.0).into();
        };
        if doc.headings.is_empty() {
            return container(
                text("Add a # heading to navigate your document.")
                    .size(11.5)
                    .color(rgba(p.muted_ink)),
            )
            .padding([8, 6])
            .into();
        }
        let mut list = column![].spacing(2);
        for h in doc.headings.iter().take(200) {
            let indent = (h.level.saturating_sub(1) as f32) * 12.0;
            let font_sz = if h.level == 1 { 12.5 } else { 12.0 };
            let fg = if h.level == 1 { p.ink } else { p.muted_ink };
            let btn = button(text(&h.title).size(font_sz).color(rgba(fg)))
                .width(Length::Fill)
                .padding(Padding {
                    top: 6.0,
                    right: 8.0,
                    bottom: 6.0,
                    left: 8.0 + indent,
                })
                .style(move |_, status| menu_row_style(status, p))
                .on_press(Message::JumpToBlock(h.block_idx));
            list = list.push(btn);
        }
        scrollable(list).height(Length::Fill).into()
    }

    fn view_focused_spelling_card<'a>(&'a self, focused: &DocSpellIssue) -> Element<'a, Message> {
        let p = self.theme.palette();
        let suggestions = self.suggest_for_word(&focused.word, 3);

        let mut sugg_row = row![].spacing(4);
        if suggestions.is_empty() {
            sugg_row = sugg_row.push(text("No suggestions").size(11.0).color(rgba(p.muted_ink)));
        } else {
            for s in suggestions {
                let s_label = truncate(&s, 22);
                sugg_row = sugg_row.push(
                    button(
                        text(s_label)
                            .size(11.0)
                            .wrapping(text::Wrapping::None)
                            .color(rgba(p.accent)),
                    )
                    .padding([3, 7])
                    .style(move |_, status| pill_toggle_style(false, status, p))
                    .on_press(Message::ApplySpellSuggestion {
                        block: focused.block,
                        raw_range: focused.raw_range.clone(),
                        word: focused.word.clone(),
                        replacement: s,
                    }),
                );
            }
        }

        container(
            column![
                row![
                    text(truncate(&focused.word, 26))
                        .size(13.0)
                        .color(rgba(p.spell_error)),
                    space::horizontal(),
                    quiet_btn(
                        "Add",
                        false,
                        Message::AddWordToDictionary(focused.word.clone()),
                        p,
                    ),
                    quiet_btn(
                        "Ignore",
                        false,
                        Message::IgnoreWordInSession(focused.word.clone()),
                        p,
                    ),
                ]
                .spacing(4)
                .align_y(Alignment::Center),
                sugg_row,
            ]
            .spacing(6),
        )
        .padding([8, 10])
        .width(Length::Fill)
        .style(move |_| container::Style {
            background: Some(Background::Color(rgba(p.paper))),
            border: Border {
                color: rgba(p.border),
                width: 1.0,
                radius: 6.0.into(),
            },
            ..container::Style::default()
        })
        .into()
    }

    fn view_spelling_drawer(&self) -> Element<'_, Message> {
        let p = self.theme.palette();
        let issues = self.services.spell_cache.doc_issues();
        let minimap = self.services.spell_cache.minimap();
        let total = issues.len();

        let status_label = if !self.spellcheck_enabled {
            "Spellcheck is paused".to_owned()
        } else if self.services.spell_dict.is_empty() {
            "Dictionary not loaded".to_owned()
        } else if total == 0 {
            "No spelling issues".to_owned()
        } else if let Some(idx) = self.focused_spell_issue_idx.filter(|&i| i < total) {
            format!("Issue {} of {total}", idx + 1)
        } else {
            format!(
                "{total} spelling issue{}",
                if total == 1 { "" } else { "s" }
            )
        };

        let header_row = row![
            text(status_label)
                .size(12.0)
                .color(rgba(if total > 0 && self.spellcheck_enabled {
                    p.spell_error
                } else {
                    p.muted_ink
                })),
            space::horizontal(),
            quiet_btn(
                if self.spellcheck_enabled {
                    "Pause"
                } else {
                    "Enable"
                },
                !self.spellcheck_enabled,
                Message::ToggleSpellcheck,
                p,
            ),
        ]
        .align_y(Alignment::Center)
        .spacing(6);

        let nav_row = row![
            quiet_btn(
                "Prev",
                false,
                Message::StepSpellingIssue { forward: false },
                p
            ),
            quiet_btn(
                "Next",
                false,
                Message::StepSpellingIssue { forward: true },
                p
            ),
            space::horizontal(),
            action_btn("Fix", Message::AutoCorrectFocusedIssue, p),
            quiet_btn("Fix All", false, Message::AutoCorrectAllIssues, p),
        ]
        .spacing(4)
        .align_y(Alignment::Center);

        let hint_row = text("F7 / Shift+F7 step · Tab fixes active word")
            .size(10.0)
            .color(rgba(p.muted_ink));

        let mut col = column![header_row, nav_row, hint_row, hairline_h(p.border)].spacing(8);

        if self.spellcheck_enabled && !issues.is_empty() {
            let focus_idx = self
                .focused_spell_issue_idx
                .filter(|&i| i < issues.len())
                .unwrap_or(0);
            col = col.push(self.view_focused_spelling_card(&issues[focus_idx]));
        }

        let map_widget: Element<'_, Message> = SpellingMinimap::new(
            MinimapSnapshot {
                minimap,
                issues,
                focused_issue_idx: self.focused_spell_issue_idx,
            },
            p,
            Message::FocusSpellingIssueAt,
            Message::JumpToBlock,
        )
        .into();

        col = col.push(
            scrollable(map_widget)
                .id(Id::new("spelling-minimap-scroll"))
                .height(Length::Fill)
                .width(Length::Fill),
        );

        col.height(Length::Fill).into()
    }
}
