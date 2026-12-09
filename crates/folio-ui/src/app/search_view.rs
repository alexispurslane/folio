//! Right Inspector Search & Replace drawer built on the shared Match Review panel and
//! zoomed-out `DocumentMatchMinimap`.

use super::search_ops::SearchPanelMode;
use super::widgets::{
    action_btn, bordered_card_surface, pill_toggle_style, quiet_btn, rgba, text_input_style,
    truncate,
};
use super::{FolioApp, Message};
use crate::match_review::{MatchReviewColors, MatchReviewPanelSpec, view_match_review_panel};
use folio_core::SearchMatch;
use iced::widget::{Id, button, column, container, row, space, text, text_input};
use iced::{Alignment, Element, Length};
use std::sync::Arc;

impl FolioApp {
    pub(super) fn view_search_drawer(&self) -> Element<'_, Message> {
        let p = self.theme.palette();
        let total = self.search.matches.len();
        let is_replace = self.search.mode == SearchPanelMode::Replace;
        let ignored_count = self.search.ignored_count_for(self.active_doc_id());

        let header = self.view_search_header(is_replace);

        let (status_label, status_color) = if self.search.error.is_some() {
            ("Invalid regular expression".to_owned(), p.spell_error)
        } else if self.search.query.is_empty() {
            ("Type a pattern to search".to_owned(), p.muted_ink)
        } else if total == 0 {
            ("No matches".to_owned(), p.muted_ink)
        } else if let Some(idx) = self.search.focused_idx.filter(|&i| i < total) {
            (format!("Match {} of {total}", idx + 1), p.ink)
        } else {
            (
                format!("{total} match{}", if total == 1 { "" } else { "es" }),
                p.ink,
            )
        };

        let status_trailing: Option<Element<'_, Message>> = (ignored_count > 0).then(|| {
            container(
                button(
                    text(format!("{ignored_count} ignored · Clear"))
                        .size(10.5)
                        .wrapping(text::Wrapping::None)
                        .color(rgba(p.accent)),
                )
                .padding([3, 7])
                .style(move |_, status| pill_toggle_style(false, status, p))
                .on_press(Message::ClearIgnoredSearchMatches),
            )
            .id(Id::new("search-clear-ignored"))
            .into()
        });

        let bulk_actions: Option<Element<'_, Message>> = is_replace.then(|| {
            container(quiet_btn(
                "Replace All",
                false,
                Message::ReplaceAllSearchMatches,
                p,
            ))
            .id(Id::new("search-replace-all"))
            .into()
        });

        let action_card: Option<Element<'_, Message>> = if is_replace && total > 0 {
            let focus_idx = self.search.focused_idx.filter(|&i| i < total).unwrap_or(0);
            Some(self.view_focused_search_replace_card(&self.search.matches[focus_idx]))
        } else {
            None
        };

        let hint = if is_replace {
            "F3 / Shift+F3 step · Enter replaces · $1 / ${name} captures"
        } else {
            "F3 / Shift+F3 step · Enter finds · Smart case"
        };

        view_match_review_panel(MatchReviewPanelSpec {
            header: Some(header),
            status_label,
            status_color,
            status_trailing,
            on_prev: Message::StepSearchMatch { forward: false },
            on_next: Message::StepSearchMatch { forward: true },
            bulk_actions,
            hint,
            action_card,
            minimap_data: Arc::clone(&self.search.minimap_data),
            focused_match_idx: self.search.focused_idx,
            colors: MatchReviewColors {
                highlight: p.search_minimap_pill,
                focus_bg: p.search_match,
            },
            minimap_scroll_id: "search-minimap-scroll",
            palette: p,
            on_select_match: Box::new(Message::FocusSearchMatchAt),
            on_select_block: Box::new(Message::JumpToBlock),
        })
    }

    fn view_search_header(&self, is_replace: bool) -> Element<'_, Message> {
        let p = self.theme.palette();
        let mode_pill =
            |label: &'static str, active: bool, mode: SearchPanelMode, id: &'static str| {
                container(
                    button(
                        text(label)
                            .size(11.5)
                            .wrapping(text::Wrapping::None)
                            .color(rgba(if active { p.accent } else { p.ink })),
                    )
                    .padding([5, 11])
                    .style(move |_, status| pill_toggle_style(active, status, p))
                    .on_press(Message::SetSearchMode(mode)),
                )
                .id(Id::new(id))
            };
        let mode_and_flags = row![
            mode_pill(
                "Find",
                !is_replace,
                SearchPanelMode::Find,
                "search-mode-find"
            ),
            mode_pill(
                "Replace",
                is_replace,
                SearchPanelMode::Replace,
                "search-mode-replace",
            ),
            space::horizontal(),
            container(quiet_btn(
                ".*",
                self.search.regex_mode,
                Message::ToggleSearchRegex,
                p,
            ))
            .id(Id::new("search-toggle-regex")),
            container(quiet_btn(
                "Aa",
                self.search.exact_case,
                Message::ToggleSearchExactCase,
                p,
            ))
            .id(Id::new("search-toggle-case")),
        ]
        .spacing(4)
        .align_y(Alignment::Center);

        let find_placeholder = if self.search.regex_mode {
            "Find regex pattern..."
        } else {
            "Find literal text..."
        };
        let find_input = text_input(find_placeholder, &self.search.query)
            .id(Id::new("search-query-input"))
            .on_input(Message::SearchQueryChanged)
            .on_submit(Message::StepSearchMatch { forward: true })
            .size(12.5)
            .padding([7, 10])
            .style(move |_, status| text_input_style(status, p));

        let mut header_col = column![mode_and_flags, find_input].spacing(6);

        if let Some(ref err) = self.search.error {
            header_col = header_col.push(
                text(truncate(err, 58))
                    .size(10.5)
                    .color(rgba(p.spell_error)),
            );
        }

        if is_replace {
            let replace_placeholder = if self.search.regex_mode {
                "Replace with ($1, ${name}, $0)..."
            } else {
                "Replace with..."
            };
            let replace_input = text_input(replace_placeholder, &self.search.replacement)
                .id(Id::new("search-replace-input"))
                .on_input(Message::SearchReplacementChanged)
                .on_submit(Message::ReplaceFocusedSearchMatch)
                .size(12.5)
                .padding([7, 10])
                .style(move |_, status| text_input_style(status, p));
            header_col = header_col.push(replace_input);
        }

        header_col.into()
    }

    fn view_focused_search_replace_card<'a>(
        &'a self,
        focused: &SearchMatch,
    ) -> Element<'a, Message> {
        let p = self.theme.palette();
        let is_edited = self.search.preview_override != focused.expanded_replacement;
        let case_note = if is_edited {
            "Edited preview"
        } else if self.search.search_query().is_case_insensitive() {
            "Smart-case preview"
        } else {
            "Exact-case preview"
        };

        let top_row = row![
            text(format!("\"{}\"", truncate(&focused.matched_text, 24)))
                .size(12.5)
                .color(rgba(p.search_minimap_pill)),
            space::horizontal(),
            container(quiet_btn(
                "Ignore",
                false,
                Message::IgnoreFocusedSearchMatch,
                p,
            ))
            .id(Id::new("search-ignore-focused")),
        ]
        .spacing(4)
        .align_y(Alignment::Center);

        let preview_input = text_input("Replacement preview...", &self.search.preview_override)
            .id(Id::new("search-preview-input"))
            .on_input(Message::SearchPreviewOverrideChanged)
            .on_submit(Message::ReplaceFocusedSearchMatch)
            .size(12.0)
            .padding([6, 8])
            .style(move |_, status| text_input_style(status, p));

        let mut footer_row = row![
            text(case_note).size(10.5).color(rgba(p.muted_ink)),
            space::horizontal(),
        ]
        .spacing(4)
        .align_y(Alignment::Center);

        if is_edited {
            footer_row = footer_row.push(
                container(quiet_btn(
                    "Reset",
                    false,
                    Message::ResetSearchPreviewOverride,
                    p,
                ))
                .id(Id::new("search-preview-reset")),
            );
        }
        footer_row = footer_row.push(
            container(action_btn("Replace", Message::ReplaceFocusedSearchMatch, p))
                .id(Id::new("search-card-replace")),
        );

        container(
            column![
                top_row,
                text("Replace this match with")
                    .size(10.5)
                    .color(rgba(p.muted_ink)),
                preview_input,
                footer_row,
            ]
            .spacing(6),
        )
        .padding([8, 10])
        .width(Length::Fill)
        .style(move |_| bordered_card_surface(p))
        .into()
    }
}
