//! Right Inspector Search & Replace drawer built on `crate::kit` and the shared
//! flat-hairline Match Review panel.

use super::search_ops::SearchPanelMode;
use super::widgets::truncate;
use super::{FolioApp, Message};
use crate::doc_map::{DocumentMapBacking, UnifiedDocumentMapView};
use crate::kit::{self, SegmentOption};
use crate::match_review::{MatchReviewColors, MatchReviewPanelSpec, view_match_review_panel};
use folio_core::{BlockKindMask, SearchMatch};
use iced::widget::{Id, column, row, space, text};
use iced::{Alignment, Element};
use std::fmt;
use std::sync::Arc;

/// Stable semantic widget ID for the unified Search block-kind scope `PopoverDropdown`.
pub const SEARCH_BLOCK_SCOPE_TRIGGER_ID: &str = "search-block-scope-trigger";

/// Selectable block-kind scope offered in the Search panel `PopoverDropdown`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchScopeChoice {
    AllBlocks,
    BodyText,
    Headings,
    Quotes,
    Code,
    Lists,
    Tables,
    SceneHeadings,
    Action,
    Characters,
    Dialogue,
    Parentheticals,
    Transitions,
    Shots,
}

impl SearchScopeChoice {
    pub const PROSE_OPTIONS: [Self; 7] = [
        Self::AllBlocks,
        Self::BodyText,
        Self::Headings,
        Self::Quotes,
        Self::Code,
        Self::Lists,
        Self::Tables,
    ];

    pub const ALL_OPTIONS: [Self; 14] = [
        Self::AllBlocks,
        Self::BodyText,
        Self::Headings,
        Self::Quotes,
        Self::Code,
        Self::Lists,
        Self::Tables,
        Self::SceneHeadings,
        Self::Action,
        Self::Characters,
        Self::Dialogue,
        Self::Parentheticals,
        Self::Transitions,
        Self::Shots,
    ];

    pub const fn mask(self) -> BlockKindMask {
        match self {
            Self::AllBlocks => BlockKindMask::ALL,
            Self::BodyText => BlockKindMask::TEXT,
            Self::Headings => BlockKindMask::HEADINGS,
            Self::Quotes => BlockKindMask::QUOTES,
            Self::Code => BlockKindMask::CODE,
            Self::Lists => BlockKindMask::LISTS,
            Self::Tables => BlockKindMask::TABLES,
            Self::SceneHeadings => BlockKindMask::SCENE_HEADINGS,
            Self::Action => BlockKindMask::ACTION,
            Self::Characters => BlockKindMask::CHARACTERS,
            Self::Dialogue => BlockKindMask::DIALOGUE,
            Self::Parentheticals => BlockKindMask::PARENTHETICALS,
            Self::Transitions => BlockKindMask::TRANSITIONS,
            Self::Shots => BlockKindMask::SHOTS,
        }
    }

    pub const fn is_script_only_mask(mask: BlockKindMask) -> bool {
        (mask.bits() & BlockKindMask::ALL_PROSE.bits()) == 0
            && (mask.bits() & BlockKindMask::ALL_SCRIPT.bits()) != 0
    }

    pub const fn from_mask(mask: BlockKindMask) -> Option<Self> {
        match mask.bits() {
            b if b == BlockKindMask::ALL.bits() => Some(Self::AllBlocks),
            b if b == BlockKindMask::TEXT.bits() => Some(Self::BodyText),
            b if b == BlockKindMask::HEADINGS.bits() => Some(Self::Headings),
            b if b == BlockKindMask::QUOTES.bits() => Some(Self::Quotes),
            b if b == BlockKindMask::CODE.bits() => Some(Self::Code),
            b if b == BlockKindMask::LISTS.bits() => Some(Self::Lists),
            b if b == BlockKindMask::TABLES.bits() => Some(Self::Tables),
            b if b == BlockKindMask::SCENE_HEADINGS.bits() => Some(Self::SceneHeadings),
            b if b == BlockKindMask::ACTION.bits() => Some(Self::Action),
            b if b == BlockKindMask::CHARACTERS.bits() => Some(Self::Characters),
            b if b == BlockKindMask::DIALOGUE.bits() => Some(Self::Dialogue),
            b if b == BlockKindMask::PARENTHETICALS.bits() => Some(Self::Parentheticals),
            b if b == BlockKindMask::TRANSITIONS.bits() => Some(Self::Transitions),
            b if b == BlockKindMask::SHOTS.bits() => Some(Self::Shots),
            _ => None,
        }
    }
}

impl fmt::Display for SearchScopeChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = match self {
            Self::AllBlocks => "All blocks",
            Self::BodyText => "Body text",
            Self::Headings => "Headings",
            Self::Quotes => "Quotes",
            Self::Code => "Code",
            Self::Lists => "Lists",
            Self::Tables => "Tables",
            Self::SceneHeadings => "Scene Headings",
            Self::Action => "Action",
            Self::Characters => "Characters",
            Self::Dialogue => "Dialogue",
            Self::Parentheticals => "Parentheticals",
            Self::Transitions => "Transitions",
            Self::Shots => "Shots",
        };
        f.write_str(label)
    }
}

impl FolioApp {
    pub(super) fn view_search_drawer(&self) -> Element<'_, Message> {
        let p = self.active_theme().palette();
        let total = self.search.matches.len();
        let is_replace = self.search.mode == SearchPanelMode::Replace;
        let ignored_count = self.search.ignored_count_for(self.active_doc_id());

        let header = self.view_search_header(is_replace, ignored_count);

        let (empty_status_label, empty_status_color) = if self.search.error.is_some() {
            ("Invalid regular expression".to_owned(), p.spell_error)
        } else if self.search.query.is_empty() {
            ("Type a pattern to search".to_owned(), p.muted_ink)
        } else if self.search.scanning {
            ("Scanning…".to_owned(), p.muted_ink)
        } else {
            ("No matches".to_owned(), p.muted_ink)
        };

        let bulk_action = if !is_replace {
            None
        } else if self.search.replace_all_in_flight.is_some() {
            let (done, total_items) = self.services.search_cache.replace_all_progress();
            let ratio = if total_items > 0 {
                done as f32 / total_items as f32
            } else {
                0.2
            };
            let label = if total_items > 0 {
                format!("{done} / {total_items}")
            } else {
                "Replacing…".to_owned()
            };
            Some(
                row![
                    column![
                        kit::with_id(
                            "search-replace-all-progress",
                            kit::progress_bar(ratio, 58.0, 4.0, p),
                        ),
                        text(label)
                            .size(10.0)
                            .wrapping(text::Wrapping::None)
                            .color(kit::rgba(p.muted_ink)),
                    ]
                    .spacing(3)
                    .align_x(Alignment::End),
                    kit::with_id(
                        "search-cancel-replace-all",
                        kit::secondary_button("Cancel", Message::CancelReplaceAll, p),
                    ),
                ]
                .spacing(6)
                .align_y(Alignment::Center)
                .into(),
            )
        } else {
            Some(kit::with_id(
                "search-replace-all",
                kit::secondary_button("Replace All", Message::ReplaceAllSearchMatches, p),
            ))
        };

        let focused_section = if is_replace && total > 0 {
            self.search
                .focused_match()
                .map(|m| self.view_focused_search_replace_section(m))
        } else {
            None
        };

        let map_hint = match (
            self.show_desktop_shortcut_hints(),
            is_replace && self.search.regex_mode,
        ) {
            (true, true) => "F3 / Shift+F3 · $1 / ${name}",
            (true, false) => "F3 / Shift+F3",
            (false, true) => "$1 / ${name}",
            (false, false) => "",
        };

        view_match_review_panel(MatchReviewPanelSpec {
            header,
            total_matches: total,
            focused_match_idx: self.search.focused_idx,
            scanning: self.search.scanning,
            empty_status_label,
            empty_status_color,
            bulk_action,
            on_prev: Message::StepSearchMatch { forward: false },
            on_next: Message::StepSearchMatch { forward: true },
            focused_section,
            map_hint,
            map_view: UnifiedDocumentMapView {
                backing: DocumentMapBacking::Virtual(Arc::clone(&self.doc_map.source)),
                collapsed_headings: self.active_collapsed_headings(),
                camera: self.active_doc_map_camera(),
                show_highlights: true,
                focused_match_idx: self.search.focused_idx,
                colors: MatchReviewColors {
                    highlight: p.search_minimap_pill,
                    focus_bg: p.search_match,
                },
                secondary_highlight: None,
                palette: p,
            },
            map_handlers: self.doc_map_handlers(Message::FocusSearchMatchAt),
            palette: p,
        })
    }

    fn view_search_header(&self, is_replace: bool, ignored_count: usize) -> Element<'_, Message> {
        let p = self.active_theme().palette();
        let mode_switch = kit::segmented_control(
            [
                SegmentOption {
                    label: "Find",
                    active: !is_replace,
                    on_press: Message::SetSearchMode(SearchPanelMode::Find),
                    id: Some("search-mode-find"),
                },
                SegmentOption {
                    label: "Replace",
                    active: is_replace,
                    on_press: Message::SetSearchMode(SearchPanelMode::Replace),
                    id: Some("search-mode-replace"),
                },
            ],
            false,
            p,
        );

        let mut top_row = row![mode_switch, space::horizontal()]
            .spacing(6)
            .align_y(Alignment::Center);
        if ignored_count > 0 {
            top_row = top_row.push(kit::with_id(
                "search-clear-ignored",
                kit::accent_chip(
                    format!("{ignored_count} ignored · Clear"),
                    Message::ClearIgnoredSearchMatches,
                    p,
                ),
            ));
        }

        let find_placeholder = if self.search.regex_mode {
            "Find regex pattern..."
        } else {
            "Find literal text..."
        };
        let find_input = kit::text_field(
            find_placeholder,
            &self.search.query,
            Message::SearchQueryChanged,
            p,
        )
        .id(Id::new("search-query-input"))
        .on_submit(Message::StepSearchMatch { forward: true });

        let query_flags = kit::toggle_chip_group(
            [
                SegmentOption {
                    label: ".*",
                    active: self.search.regex_mode,
                    on_press: Message::ToggleSearchRegex,
                    id: Some("search-toggle-regex"),
                },
                SegmentOption {
                    label: "Aa",
                    active: self.search.exact_case,
                    on_press: Message::ToggleSearchExactCase,
                    id: Some("search-toggle-case"),
                },
            ],
            p,
        );

        let find_row = row![find_input, query_flags]
            .spacing(6)
            .align_y(Alignment::Center);

        let scope_options: &[SearchScopeChoice] = if self.active_doc_has_script_blocks() {
            &SearchScopeChoice::ALL_OPTIONS
        } else {
            &SearchScopeChoice::PROSE_OPTIONS
        };
        let scope_dropdown = kit::with_id(
            SEARCH_BLOCK_SCOPE_TRIGGER_ID,
            kit::dropdown(
                scope_options,
                SearchScopeChoice::from_mask(self.search.block_kind_mask),
                |choice| Message::SetSearchBlockScope(choice.mask()),
                p,
            )
            .max_menu_height(480.0),
        );
        let scope_row = row![
            text("Scope").size(11.0).color(kit::rgba(p.muted_ink)),
            scope_dropdown,
        ]
        .spacing(6)
        .align_y(Alignment::Center);

        let mut header_col = column![top_row, find_row, scope_row].spacing(7);

        if let Some(ref err) = self.search.error {
            header_col = header_col.push(
                text(truncate(err, 58))
                    .size(10.5)
                    .color(kit::rgba(p.spell_error)),
            );
        }

        if is_replace {
            let replace_placeholder = if self.search.regex_mode {
                "Replace with ($1, ${name}, $0)..."
            } else {
                "Replace with..."
            };
            let replace_input = kit::text_field(
                replace_placeholder,
                &self.search.replacement,
                Message::SearchReplacementChanged,
                p,
            )
            .id(Id::new("search-replace-input"))
            .on_submit(Message::ReplaceFocusedSearchMatch);
            header_col = header_col.push(replace_input);
        }

        header_col.into()
    }

    fn view_focused_search_replace_section<'a>(
        &'a self,
        focused: &SearchMatch,
    ) -> Element<'a, Message> {
        let p = self.active_theme().palette();
        let is_edited = self.search.preview_override != focused.expanded_replacement;
        let case_note = if is_edited {
            "Edited"
        } else if self.search.search_query().is_case_insensitive() {
            "Smart-case"
        } else {
            "Exact-case"
        };

        let mut top_row = row![
            kit::token_badge(
                format!("\"{}\"", truncate(&focused.matched_text, 22)),
                kit::rgba(p.search_match),
                kit::rgba(p.ink),
            ),
            text(case_note).size(10.5).color(kit::rgba(p.muted_ink)),
            space::horizontal(),
        ]
        .spacing(6)
        .align_y(Alignment::Center);

        if is_edited {
            top_row = top_row.push(kit::with_id(
                "search-preview-reset",
                kit::subtle_button("Reset", Message::ResetSearchPreviewOverride, p),
            ));
        }
        top_row = top_row.push(kit::with_id(
            "search-ignore-focused",
            kit::subtle_button("Ignore", Message::IgnoreFocusedSearchMatch, p),
        ));

        let preview_input = kit::text_field(
            "Replacement preview...",
            &self.search.preview_override,
            Message::SearchPreviewOverrideChanged,
            p,
        )
        .id(Id::new("search-preview-input"))
        .on_submit(Message::ReplaceFocusedSearchMatch)
        .size(12.0);

        let action_row = row![
            preview_input,
            kit::with_id(
                "search-card-replace",
                kit::primary_button("Replace", Message::ReplaceFocusedSearchMatch, p),
            ),
        ]
        .spacing(6)
        .align_y(Alignment::Center);

        column![top_row, action_row].spacing(7).into()
    }
}
