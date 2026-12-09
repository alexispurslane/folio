//! Left Outline sidebar and right Inspector drawers (Citations, Library, Search, Spelling).

use super::widgets::truncate;
use super::{FolioApp, Message, PlacementChoice, RightDrawer, StyleChoice};
use crate::icons;
use crate::kit::{self, SegmentOption};
use crate::match_review::{MatchReviewColors, MatchReviewPanelSpec, view_match_review_panel};
use folio_cite::{BibliographyPlacement, CitationStyle, LibraryFilter};
use folio_spell::DocSpellIssue;
use iced::widget::{Id, button, column, container, row, scrollable, space, text};
use iced::{Alignment, Background, Border, Color, Element, Length, Padding};
use std::sync::Arc;

impl FolioApp {
    pub(super) fn view_outline_sidebar(&self) -> Element<'_, Message> {
        let p = self.theme.palette();
        let heading_count = self.active_document().map_or(0, |doc| doc.headings.len());

        let mut header_row = row![
            kit::icon_button(icons::PANEL_LEFT_SVG, 16.0, true, Message::ToggleOutline, p),
            text("Outline").size(12.5).color(kit::rgba(p.ink)),
            self.view_titlebar_drag_spacer(),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        if heading_count > 0 {
            header_row = header_row.push(kit::count_badge(
                heading_count,
                p.paper,
                kit::rgba(p.muted_ink),
                Some(p.border),
            ));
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
        container(column![header, kit::hairline_h(p.border), body].height(Length::Fill))
            .width(Length::Fixed(244.0))
            .height(Length::Fill)
            .style(move |_| {
                kit::rounded_surface(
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
        let search_match_count = self.search.matches.len();

        let top_header = container(
            row![
                kit::icon_button(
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
                             badge: (usize, [f32; 4])|
         -> Element<'_, Message> {
            let (badge_count, badge_col) = badge;
            let active = drawer == target;
            let fg = kit::rgba(if active { p.accent } else { p.muted_ink });
            let mut inner = row![
                icons::icon_svg(icon_bytes, 13.0, fg),
                text(label)
                    .size(11.0)
                    .wrapping(text::Wrapping::None)
                    .color(fg),
            ]
            .spacing(4)
            .align_y(Alignment::Center);
            if badge_count > 0 {
                inner = inner.push(kit::count_badge(badge_count, badge_col, Color::WHITE, None));
            }
            container(
                button(container(inner).width(Length::Fill).center_x(Length::Fill))
                    .width(Length::Fill)
                    .padding([6, 4])
                    .style(move |_, status| kit::tab_toggle_style(active, status, p))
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
                (0, p.accent),
            ),
            inspector_tab(
                RightDrawer::AllBookmarks,
                "inspector-tab-library",
                icons::LIBRARY_SVG,
                "Library",
                (0, p.accent),
            ),
            inspector_tab(
                RightDrawer::Search,
                "inspector-tab-search",
                icons::SEARCH_SVG,
                "Search",
                (search_match_count, p.search_minimap_pill),
            ),
            inspector_tab(
                RightDrawer::Spelling,
                "inspector-tab-spelling",
                icons::SPELL_CHECK_SVG,
                "Spelling",
                (spell_issue_count, p.spell_error),
            ),
        ]
        .spacing(4)
        .align_y(Alignment::Center);

        let body: Element<'_, Message> = match drawer {
            RightDrawer::DocumentCitations => self.view_document_citations_drawer(),
            RightDrawer::AllBookmarks => self.view_all_bookmarks_drawer(),
            RightDrawer::Search => self.view_search_drawer(),
            RightDrawer::Spelling => self.view_spelling_drawer(),
        };

        let body_pad: [u16; 2] = match drawer {
            RightDrawer::Search | RightDrawer::Spelling => [0, 0],
            RightDrawer::DocumentCitations | RightDrawer::AllBookmarks => [12, 14],
        };

        let inner_r = self.window_inner_radius();
        container(
            column![
                top_header,
                kit::hairline_h(p.border),
                container(tabs).padding([8, 10]),
                kit::hairline_h(p.border),
                container(body)
                    .padding(body_pad)
                    .width(Length::Fill)
                    .height(Length::Fill),
            ]
            .width(Length::Fill)
            .height(Length::Fill),
        )
        .width(Length::Fixed(404.0))
        .height(Length::Fill)
        .style(move |_| {
            kit::rounded_surface(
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
            kit::dropdown(
                styles,
                Some(StyleChoice(doc.citation_style)),
                Message::SelectDocumentCitationStyle,
                p,
            ),
            kit::dropdown(
                placements,
                Some(PlacementChoice(doc.placement)),
                Message::SelectDocumentPlacement,
                p,
            ),
            kit::hairline_h(p.border),
        ]
        .spacing(8);

        if doc.citations.is_empty() {
            col = col.push(
                text("No citations in this document yet. Type [@ anywhere in the editor to search and insert from your bookmarks.")
                    .size(12.0)
                    .color(kit::rgba(p.muted_ink)),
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
                            .color(kit::rgba(p.accent)),
                        space::horizontal(),
                        text(format!("{occ_count}×"))
                            .size(11.0)
                            .color(kit::rgba(p.muted_ink)),
                    ],
                    text(&entry.formatted_text)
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
                    top: 8.0,
                    right: 12.0,
                    bottom: 8.0,
                    left: 0.0,
                });
                entries_col = entries_col.push(item);
                if idx + 1 < doc.formatted.entries.len() {
                    entries_col = entries_col.push(kit::hairline_h(p.border));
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
                        top: 8.0,
                        right: 12.0,
                        bottom: 8.0,
                        left: 0.0,
                    })
                    .width(Length::Fill),
            );
            if idx + 1 < count {
                list = list.push(kit::hairline_h(p.border));
            }
        }

        let filter_row = kit::segmented_control(
            [
                SegmentOption {
                    label: "All",
                    active: self.library_filter == LibraryFilter::All,
                    on_press: Message::SetLibraryFilter(LibraryFilter::All),
                    id: None,
                },
                SegmentOption {
                    label: "History",
                    active: self.library_filter == LibraryFilter::History,
                    on_press: Message::SetLibraryFilter(LibraryFilter::History),
                    id: None,
                },
                SegmentOption {
                    label: "Bookmarks",
                    active: self.library_filter == LibraryFilter::Bookmarks,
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
                self.bookmarks_page + 1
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
                &self.bookmarks_query,
                Message::BookmarksQueryChanged,
                p,
            )
            .id(Id::new("bookmarks-search")),
            filter_row,
            pager,
            kit::hairline_h(p.border),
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
                    .color(kit::rgba(p.muted_ink)),
            )
            .padding([8, 6])
            .into();
        }
        let mut list = column![].spacing(2);
        for h in doc.headings.iter().take(200) {
            let indent = (h.level.saturating_sub(1) as f32) * 12.0;
            let font_sz = if h.level == 1 { 12.5 } else { 12.0 };
            let fg = if h.level == 1 { p.ink } else { p.muted_ink };
            let btn = button(text(&h.title).size(font_sz).color(kit::rgba(fg)))
                .width(Length::Fill)
                .padding(Padding {
                    top: 6.0,
                    right: 8.0,
                    bottom: 6.0,
                    left: 8.0 + indent,
                })
                .style(move |_, status| kit::menu_row_style(status, p))
                .on_press(Message::JumpToBlock(h.block_idx));
            list = list.push(btn);
        }
        scrollable(list).height(Length::Fill).into()
    }

    fn view_focused_spelling_section<'a>(
        &'a self,
        focused: &DocSpellIssue,
    ) -> Element<'a, Message> {
        let p = self.theme.palette();
        let suggestions = self.suggest_for_word(&focused.word, 3);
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
            for (idx, s) in suggestions.into_iter().enumerate() {
                let s_label = truncate(&s, 18);
                let msg = Message::ApplySpellSuggestion {
                    block: focused.block,
                    raw_range: focused.raw_range.clone(),
                    word: focused.word.clone(),
                    replacement: s,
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
        let p = self.theme.palette();
        let issues = self.services.spell_cache.doc_issues();
        let dict_loaded = !self.services.spell_dict.is_empty();
        let active_total = if self.spellcheck_enabled && dict_loaded {
            issues.len()
        } else {
            0
        };

        let (header_title, dot_color) = if !self.spellcheck_enabled {
            ("Spellcheck paused", kit::rgba(p.muted_ink))
        } else if !dict_loaded {
            ("Dictionary not loaded", kit::rgba(p.muted_ink))
        } else {
            ("Live check active", Color::from_rgb(0.12, 0.56, 0.31))
        };

        let header = row![
            kit::status_dot(dot_color),
            text(header_title).size(12.0).color(kit::rgba(p.ink)),
            space::horizontal(),
            kit::with_id(
                "spelling-toggle-pause",
                kit::secondary_button(
                    if self.spellcheck_enabled {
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

        let empty_status_label = if !self.spellcheck_enabled {
            "Click Enable to resume checking".to_owned()
        } else if !dict_loaded {
            "Add en.fst dictionary to enable checking".to_owned()
        } else {
            "No spelling issues".to_owned()
        };

        let effective_focus = (active_total > 0).then(|| {
            self.focused_spell_issue_idx
                .filter(|&i| i < active_total)
                .unwrap_or(0)
        });

        let bulk_action = (active_total > 0).then(|| {
            kit::with_id(
                "spelling-fix-all",
                kit::secondary_button("Fix All", Message::AutoCorrectAllIssues, p),
            )
        });

        let focused_section =
            effective_focus.map(|idx| self.view_focused_spelling_section(&issues[idx]));

        view_match_review_panel(MatchReviewPanelSpec {
            header,
            total_matches: active_total,
            focused_match_idx: effective_focus,
            empty_status_label,
            empty_status_color: p.muted_ink,
            bulk_action,
            on_prev: Message::StepSpellingIssue { forward: false },
            on_next: Message::StepSpellingIssue { forward: true },
            focused_section,
            map_hint: "F7 / Shift+F7 · Tab fixes",
            minimap_data: Arc::clone(&self.spell_minimap_data),
            colors: MatchReviewColors {
                highlight: p.spell_error,
                focus_bg: p.spell_focus_bg,
            },
            minimap_scroll_id: "spelling-minimap-scroll",
            palette: p,
            on_select_match: Box::new(Message::FocusSpellingIssueAt),
            on_select_block: Box::new(Message::JumpToBlock),
        })
    }
}
