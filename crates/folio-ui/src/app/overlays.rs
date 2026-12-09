//! Modal dialogs, floating popovers, citation hover cards, autocomplete, block menus,
//! right-click context menu, and Emacs kill-ring picker.

use super::widgets::{
    action_btn, elevated_popover_style, ghost_button_style, hairline_h, menu_row_style,
    pick_list_menu_style, pick_list_style, pill_toggle_style, quiet_btn, rgba, text_input_style,
    truncate,
};
use super::{
    AutocompleteRowSpec, AutocompleteState, BlockMenuState, CitationEditorState, ContextMenuState,
    FolioApp, InsertPickerState, KillRingPickerState, Message,
};
use crate::render_list::VisibleCitationRect;
use crate::workspace::DocId;
use folio_cite::{BookmarkCitation, CitationKind};
use folio_core::{BlockType, KeymapMode};
use iced::widget::{
    Id, button, column, container, mouse_area, opaque, pick_list, row, scrollable, space, stack,
    text, text_input,
};
use iced::{Alignment, Background, Border, Color, Element, Length, Shadow, Vector};

fn format_fallback_citation_text(r: &BookmarkCitation) -> String {
    let mut parts = Vec::new();
    if !r.authors.is_empty() {
        parts.push(r.authors.join("; "));
    }
    parts.push(r.title.clone());
    if let Some(ref ct) = r.container_title {
        parts.push(ct.clone());
    }
    if let Some(ref d) = r.date {
        parts.push(d.clone());
    }
    parts.push(r.url.clone());
    parts.join(". ")
}

fn view_block_convert_item<'a>(
    menu: &'a BlockMenuState,
    bt: BlockType,
    active: bool,
    p: crate::theme::ThemePalette,
) -> Element<'a, Message> {
    let badge = container(text(bt.short_badge()).size(10.5).color(rgba(if active {
        p.accent
    } else {
        p.muted_ink
    })))
    .width(Length::Fixed(28.0))
    .center_x(Length::Fixed(28.0))
    .padding([2, 3])
    .style(move |_| container::Style {
        background: Some(Background::Color(rgba(if active {
            p.selection
        } else {
            p.chrome_bg
        }))),
        border: Border {
            radius: 4.0.into(),
            ..Border::default()
        },
        ..container::Style::default()
    });
    button(
        row![
            badge,
            text(bt.display_name())
                .size(12.0)
                .color(rgba(if active { p.accent } else { p.ink })),
        ]
        .spacing(7)
        .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .padding([5, 7])
    .style(move |_, status| {
        if active {
            pill_toggle_style(true, status, p)
        } else {
            menu_row_style(status, p)
        }
    })
    .on_press(Message::BlockMenuConvert(menu.pane_id, menu.block_idx, bt))
    .into()
}

impl FolioApp {
    pub(super) fn view_citation_editor_modal<'a>(
        &'a self,
        ed: &'a CitationEditorState,
    ) -> Element<'a, Message> {
        let p = self.theme.palette();
        let enrich_label = if ed.enriching {
            "Fetching DOI / URL…"
        } else {
            "Enrich from DOI / URL"
        };

        let body = column![
            row![
                column![
                    text(format!("Edit citation @{}", ed.cite_key))
                        .size(15.0)
                        .color(rgba(p.ink)),
                    text(truncate(&ed.url, 68))
                        .size(11.0)
                        .color(rgba(p.muted_ink)),
                ]
                .spacing(2),
                space::horizontal(),
                quiet_btn("Close", false, Message::CloseCitationEditor, p),
            ]
            .align_y(Alignment::Center),
            hairline_h(p.border),
            self.view_citation_editor_fields(ed),
            hairline_h(p.border),
            row![
                quiet_btn(enrich_label, ed.enriching, Message::EnrichFromEditor, p),
                space::horizontal(),
                quiet_btn("Cancel", false, Message::CloseCitationEditor, p),
                action_btn("Save changes", Message::SaveCitationEditor, p),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        ]
        .spacing(10);

        let card = container(body)
            .width(Length::Fixed(580.0))
            .padding(20)
            .style(move |_| elevated_popover_style(p));

        let backdrop = mouse_area(
            container(space::horizontal())
                .width(Length::Fill)
                .height(Length::Fill)
                .style(|_| container::Style {
                    background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.24))),
                    ..container::Style::default()
                }),
        )
        .on_press(Message::CloseCitationEditor);

        let centered = container(opaque(card))
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill)
            .center_y(Length::Fill);

        stack![backdrop, centered].into()
    }

    fn view_citation_editor_fields<'a>(
        &'a self,
        ed: &'a CitationEditorState,
    ) -> Element<'a, Message> {
        let p = self.theme.palette();
        let kinds = CitationKind::all();
        let field_label =
            move |label: &'static str| text(label).size(11.0).color(rgba(p.muted_ink));

        column![
            column![
                field_label("Title"),
                text_input("Article, paper, book, or page title", &ed.title)
                    .id(Id::new("citation-editor-title"))
                    .on_input(Message::EditorTitleChanged)
                    .on_submit(Message::SaveCitationEditor)
                    .size(12.5)
                    .padding([7, 9])
                    .style(move |_, status| text_input_style(status, p)),
            ]
            .spacing(4),
            column![
                field_label("Authors (separate multiple with ;)"),
                text_input("Knuth, Donald E.; Plass, Michael F.", &ed.authors)
                    .on_input(Message::EditorAuthorsChanged)
                    .on_submit(Message::SaveCitationEditor)
                    .size(12.5)
                    .padding([7, 9])
                    .style(move |_, status| text_input_style(status, p)),
            ]
            .spacing(4),
            row![
                column![
                    field_label("Source type"),
                    pick_list(kinds, Some(ed.entry_type), Message::EditorEntryTypeSelected)
                        .width(Length::Fill)
                        .text_size(12.0)
                        .padding([7, 9])
                        .style(move |_, status| pick_list_style(status, p))
                        .menu_style(move |_| pick_list_menu_style(p)),
                ]
                .spacing(4)
                .width(Length::FillPortion(5)),
                column![
                    field_label("Published date"),
                    text_input("YYYY-MM-DD", &ed.date)
                        .on_input(Message::EditorDateChanged)
                        .on_submit(Message::SaveCitationEditor)
                        .size(12.0)
                        .padding([7, 9])
                        .style(move |_, status| text_input_style(status, p)),
                ]
                .spacing(4)
                .width(Length::FillPortion(4)),
                column![
                    field_label("Accessed date"),
                    text_input("YYYY-MM-DD", &ed.accessed_at)
                        .on_input(Message::EditorAccessedChanged)
                        .on_submit(Message::SaveCitationEditor)
                        .size(12.0)
                        .padding([7, 9])
                        .style(move |_, status| text_input_style(status, p)),
                ]
                .spacing(4)
                .width(Length::FillPortion(4)),
            ]
            .spacing(8),
            row![
                column![
                    field_label("Journal / Proceedings / Book"),
                    text_input("Container title (optional)", &ed.container_title)
                        .on_input(Message::EditorContainerChanged)
                        .on_submit(Message::SaveCitationEditor)
                        .size(12.0)
                        .padding([7, 9])
                        .style(move |_, status| text_input_style(status, p)),
                ]
                .spacing(4)
                .width(Length::FillPortion(6)),
                column![
                    field_label("Publisher / Site"),
                    text_input("Publisher or site name", &ed.publisher)
                        .on_input(Message::EditorPublisherChanged)
                        .on_submit(Message::SaveCitationEditor)
                        .size(12.0)
                        .padding([7, 9])
                        .style(move |_, status| text_input_style(status, p)),
                ]
                .spacing(4)
                .width(Length::FillPortion(5)),
            ]
            .spacing(8),
            row![
                column![
                    field_label("Volume"),
                    text_input("42", &ed.volume)
                        .on_input(Message::EditorVolumeChanged)
                        .on_submit(Message::SaveCitationEditor)
                        .size(12.0)
                        .padding([7, 9])
                        .style(move |_, status| text_input_style(status, p)),
                ]
                .spacing(4)
                .width(Length::FillPortion(2)),
                column![
                    field_label("Issue"),
                    text_input("3", &ed.issue)
                        .on_input(Message::EditorIssueChanged)
                        .on_submit(Message::SaveCitationEditor)
                        .size(12.0)
                        .padding([7, 9])
                        .style(move |_, status| text_input_style(status, p)),
                ]
                .spacing(4)
                .width(Length::FillPortion(2)),
                column![
                    field_label("Pages"),
                    text_input("112-128", &ed.pages)
                        .on_input(Message::EditorPagesChanged)
                        .on_submit(Message::SaveCitationEditor)
                        .size(12.0)
                        .padding([7, 9])
                        .style(move |_, status| text_input_style(status, p)),
                ]
                .spacing(4)
                .width(Length::FillPortion(3)),
                column![
                    field_label("DOI"),
                    text_input("10.1145/...", &ed.doi)
                        .on_input(Message::EditorDoiChanged)
                        .on_submit(Message::SaveCitationEditor)
                        .size(12.0)
                        .padding([7, 9])
                        .style(move |_, status| text_input_style(status, p)),
                ]
                .spacing(4)
                .width(Length::FillPortion(5)),
            ]
            .spacing(8),
        ]
        .spacing(10)
        .into()
    }

    pub(super) fn view_citation_hover_card<'a>(
        &'a self,
        doc_id: DocId,
        cit: &'a VisibleCitationRect,
        card_w: f32,
    ) -> Element<'a, Message> {
        let p = self.theme.palette();
        let snap = self.search_index.load();
        let open_doc = self.documents.get(&doc_id);

        let mut card_col = column![].spacing(8);
        for (i, key) in cit.keys.iter().enumerate() {
            if i > 0 {
                card_col = card_col.push(hairline_h(p.border));
            }
            let record = snap.get_by_key(key);
            let bib_text = open_doc
                .and_then(|d| d.formatted.entries.iter().find(|e| e.cite_key == *key))
                .map(|e| e.formatted_text.clone())
                .or_else(|| record.map(format_fallback_citation_text))
                .unwrap_or_else(|| format!("Citation @{key} (not yet in library)"));

            let domain = record.map(BookmarkCitation::domain).unwrap_or_default();
            let kind_label = record
                .map(|r| r.entry_type.display_name())
                .unwrap_or("Citation");
            let eyebrow_right = record
                .and_then(|r| r.doi.as_deref())
                .map(|d| format!("DOI {d}"))
                .unwrap_or_else(|| truncate(&domain, 34));

            let mut eyebrow = row![].spacing(6).align_y(Alignment::Center);
            if !domain.is_empty() {
                eyebrow = eyebrow.push(self.view_domain_icon(&domain));
            }
            let kind_pill = container(text(kind_label).size(10.0).color(rgba(p.accent)))
                .padding([2, 6])
                .style(move |_| container::Style {
                    background: Some(Background::Color(rgba(p.selection))),
                    border: Border {
                        radius: 8.0.into(),
                        ..Border::default()
                    },
                    ..container::Style::default()
                });
            eyebrow = eyebrow
                .push(kind_pill)
                .push(text(eyebrow_right).size(10.5).color(rgba(p.muted_ink)));

            let mut footer = row![text(format!("@{key}")).size(10.5).color(rgba(p.accent))]
                .spacing(6)
                .align_y(Alignment::Center);

            if let Some(r) = record
                && !r.accessed_at.is_empty()
            {
                footer = footer.push(
                    text(format!("· Accessed {}", r.accessed_at))
                        .size(10.5)
                        .color(rgba(p.muted_ink)),
                );
            }
            footer = footer.push(space::horizontal());
            if record.is_some() {
                footer = footer
                    .push(quiet_btn(
                        "Enrich",
                        false,
                        Message::TriggerEnrich(key.clone()),
                        p,
                    ))
                    .push(quiet_btn(
                        "Edit",
                        false,
                        Message::OpenCitationEditor(key.clone()),
                        p,
                    ));
            }

            card_col = card_col.push(
                column![
                    eyebrow,
                    text(bib_text).size(12.5).color(rgba(p.ink)),
                    footer,
                ]
                .spacing(6),
            );
        }

        container(opaque(card_col))
            .width(Length::Fixed(card_w))
            .padding(12)
            .style(move |_| elevated_popover_style(p))
            .into()
    }

    pub(super) fn view_insert_picker<'a>(
        &'a self,
        picker: &'a InsertPickerState,
    ) -> Element<'a, Message> {
        let p = self.theme.palette();
        let all = BlockType::insertable_all();
        let mut grid = column![
            text("Insert block").size(11.0).color(rgba(p.muted_ink)),
            hairline_h(p.border),
        ]
        .spacing(5);

        for pair in all.chunks(2) {
            let mut r = row![].spacing(4);
            for &bt in pair {
                let badge = container(text(bt.short_badge()).size(10.5).color(rgba(p.accent)))
                    .width(Length::Fixed(28.0))
                    .center_x(Length::Fixed(28.0))
                    .padding([2, 3])
                    .style(move |_| container::Style {
                        background: Some(Background::Color(rgba(p.chrome_bg))),
                        border: Border {
                            radius: 4.0.into(),
                            ..Border::default()
                        },
                        ..container::Style::default()
                    });
                let item = button(
                    row![badge, text(bt.display_name()).size(12.0).color(rgba(p.ink))]
                        .spacing(7)
                        .align_y(Alignment::Center),
                )
                .width(Length::Fill)
                .padding([5, 7])
                .style(move |_, status| menu_row_style(status, p))
                .on_press(Message::InsertBlockType(
                    picker.pane_id,
                    picker.after_block,
                    bt,
                ));
                r = r.push(item);
            }
            grid = grid.push(r);
        }

        container(grid)
            .width(Length::Fixed(316.0))
            .padding(10)
            .style(move |_| elevated_popover_style(p))
            .into()
    }

    pub(super) fn view_block_menu<'a>(
        &'a self,
        menu: &'a BlockMenuState,
        selected_count: usize,
        uniform_type: Option<BlockType>,
    ) -> Element<'a, Message> {
        let p = self.theme.palette();
        let mut col = column![].spacing(6);
        if selected_count > 1 {
            col = col.push(
                row![
                    text(format!("{selected_count} blocks selected"))
                        .size(11.5)
                        .color(rgba(p.accent)),
                    space::horizontal(),
                    text("Hold Shift to add")
                        .size(10.0)
                        .color(rgba(p.muted_ink)),
                ]
                .align_y(Alignment::Center),
            );
            col = col.push(hairline_h(p.border));
        }

        col = col
            .push(
                row![
                    action_btn(
                        "Duplicate",
                        Message::BlockMenuDuplicate(menu.pane_id, menu.block_idx),
                        p,
                    ),
                    action_btn(
                        "Delete",
                        Message::BlockMenuDelete(menu.pane_id, menu.block_idx),
                        p,
                    ),
                ]
                .spacing(6),
            )
            .push(hairline_h(p.border))
            .push(text("Turn into").size(11.0).color(rgba(p.muted_ink)));

        for pair in BlockType::convertible_all().chunks(2) {
            let mut r = row![].spacing(4);
            for &bt in pair {
                let active = uniform_type == Some(bt);
                r = r.push(view_block_convert_item(menu, bt, active, p));
            }
            col = col.push(r);
        }

        if selected_count == 1 {
            col = col.push(hairline_h(p.border)).push(
                text("Hold Shift + click handles to select more")
                    .size(10.0)
                    .color(rgba(p.muted_ink)),
            );
        }

        container(col)
            .width(Length::Fixed(300.0))
            .padding(10)
            .style(move |_| elevated_popover_style(p))
            .into()
    }

    pub(super) fn view_context_menu<'a>(
        &'a self,
        cm: &'a ContextMenuState,
    ) -> Element<'a, Message> {
        let p = self.theme.palette();
        let menu_item = |label: &'static str, shortcut: &'static str, msg: Option<Message>| {
            let enabled = msg.is_some();
            let fg = if enabled { p.ink } else { p.dimmed_ink };
            let mut btn = button(
                row![
                    text(label).size(12.0).color(rgba(fg)),
                    space::horizontal(),
                    text(shortcut).size(10.5).color(rgba(p.muted_ink)),
                ]
                .align_y(Alignment::Center),
            )
            .width(Length::Fill)
            .padding([5, 10])
            .style(move |_, status| {
                if enabled {
                    menu_row_style(status, p)
                } else {
                    ghost_button_style(p.dimmed_ink)
                }
            });
            if let Some(m) = msg {
                btn = btn.on_press(m);
            }
            btn
        };

        let is_emacs = self.keymap_mode == KeymapMode::Emacs;
        let mut items = column![].spacing(2);

        if let Some(ref hit) = cm.spell_hit {
            if hit.suggestions.is_empty() {
                items = items.push(
                    container(
                        text("No spelling suggestions")
                            .size(11.5)
                            .color(rgba(p.muted_ink)),
                    )
                    .padding([4, 10]),
                );
            } else {
                for sugg in &hit.suggestions {
                    let s_label = sugg.clone();
                    let btn = button(
                        row![
                            text(s_label).size(12.0).color(rgba(p.accent)),
                            space::horizontal(),
                            text("Replace").size(10.0).color(rgba(p.muted_ink)),
                        ]
                        .align_y(Alignment::Center),
                    )
                    .width(Length::Fill)
                    .padding([5, 10])
                    .style(move |_, status| menu_row_style(status, p))
                    .on_press(Message::ApplySpellSuggestion {
                        block: hit.block,
                        raw_range: hit.raw_range.clone(),
                        word: hit.word.clone(),
                        replacement: sugg.clone(),
                    });
                    items = items.push(btn);
                }
            }
            let add_btn = button(
                text(format!("Add \"{}\" to dictionary", truncate(&hit.word, 18)))
                    .size(11.5)
                    .color(rgba(p.ink)),
            )
            .width(Length::Fill)
            .padding([5, 10])
            .style(move |_, status| menu_row_style(status, p))
            .on_press(Message::AddWordToDictionary(hit.word.clone()));
            let ignore_btn = button(
                text("Ignore in session")
                    .size(11.5)
                    .color(rgba(p.muted_ink)),
            )
            .width(Length::Fill)
            .padding([5, 10])
            .style(move |_, status| menu_row_style(status, p))
            .on_press(Message::IgnoreWordInSession(hit.word.clone()));

            items = items
                .push(hairline_h(p.border))
                .push(add_btn)
                .push(ignore_btn)
                .push(hairline_h(p.border));
        }

        items = items
            .push(menu_item(
                "Cut",
                if is_emacs { "C-w" } else { "Ctrl+X" },
                cm.has_selection.then_some(Message::ContextCut),
            ))
            .push(menu_item(
                "Copy",
                if is_emacs { "M-w" } else { "Ctrl+C" },
                cm.has_selection.then_some(Message::ContextCopy),
            ))
            .push(menu_item(
                "Paste",
                if is_emacs { "C-y" } else { "Ctrl+V" },
                Some(Message::ContextPaste),
            ))
            .push(menu_item(
                "Select All",
                if is_emacs { "C-x h" } else { "Ctrl+Shift+A" },
                Some(Message::ContextSelectAll),
            ))
            .push(hairline_h(p.border))
            .push(menu_item(
                "Undo",
                if is_emacs { "C-/" } else { "Ctrl+Z" },
                Some(Message::ContextUndo),
            ))
            .push(menu_item(
                "Redo",
                if is_emacs { "C-g C-/" } else { "Ctrl+Y" },
                Some(Message::ContextRedo),
            ))
            .push(hairline_h(p.border))
            .push(menu_item(
                "Insert Citation…",
                "[@",
                Some(Message::ContextInsertCitation),
            ));

        container(items)
            .width(Length::Fixed(232.0))
            .padding(6)
            .style(move |_| elevated_popover_style(p))
            .into()
    }

    pub(super) fn view_citation_autocomplete<'a>(
        &'a self,
        ac: &'a AutocompleteState,
    ) -> Element<'a, Message> {
        let p = self.theme.palette();
        let query_preview = truncate(&ac.trigger.query, 34);

        let mut list = column![
            row![
                text(format!("Cite: [@{query_preview}"))
                    .size(11.0)
                    .color(rgba(p.muted_ink)),
                space::horizontal(),
                text("Tab / Enter to insert")
                    .size(10.0)
                    .wrapping(text::Wrapping::None)
                    .color(rgba(p.muted_ink)),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            hairline_h(p.border),
        ]
        .spacing(4);

        let mut rows: Vec<(usize, AutocompleteRowSpec<'_>)> = Vec::with_capacity(ac.total_items());
        if let Some(ref manual) = ac.manual_link {
            let note = if let Some(ref doi) = manual.link.doi {
                Some(format!("Adds to library · DOI {}", truncate(doi, 34)))
            } else {
                Some("Adds to library".to_owned())
            };
            rows.push((
                0,
                AutocompleteRowSpec {
                    domain: &manual.link.domain,
                    title: &manual.link.fallback_title,
                    cite_key: &manual.preview_cite_key,
                    source_tag: "New link",
                    note,
                    badge: Some("New"),
                },
            ));
        }

        let offset = ac.manual_offset();
        for (idx, hit) in ac.hits.iter().enumerate() {
            let item_idx = offset + idx;
            let source_tag = if hit.is_bookmark { "★" } else { "History" };
            let note = (!hit.used_in_docs.is_empty())
                .then(|| format!("Cited in: {}", hit.used_in_docs.join(", ")));
            let badge = (ac.exact_url_match && idx == 0).then_some("In library");
            rows.push((
                item_idx,
                AutocompleteRowSpec {
                    domain: &hit.domain,
                    title: &hit.title,
                    cite_key: &hit.cite_key,
                    source_tag,
                    note,
                    badge,
                },
            ));
        }

        if rows.is_empty() {
            list = list.push(
                column![
                    text("No matching history or bookmarks")
                        .size(12.0)
                        .color(rgba(p.muted_ink)),
                    text("Paste or type any URL or DOI after [@ to add it to your library.")
                        .size(10.5)
                        .color(rgba(p.muted_ink)),
                ]
                .spacing(3)
                .padding([4, 2]),
            );
        } else {
            for (item_idx, spec) in rows {
                list =
                    list.push(self.view_autocomplete_row(item_idx, item_idx == ac.selected, spec));
            }
        }

        container(list)
            .width(Length::Fixed(460.0))
            .padding(8)
            .style(move |_| container::Style {
                background: Some(Background::Color(rgba(p.paper))),
                border: Border {
                    color: rgba(p.border),
                    width: 1.0,
                    radius: 8.0.into(),
                },
                shadow: Shadow {
                    color: Color::from_rgba(0.0, 0.0, 0.0, 0.16),
                    offset: Vector::new(0.0, 4.0),
                    blur_radius: 16.0,
                },
                ..container::Style::default()
            })
            .into()
    }

    fn view_autocomplete_row<'a>(
        &'a self,
        item_idx: usize,
        selected: bool,
        spec: AutocompleteRowSpec<'a>,
    ) -> Element<'a, Message> {
        let p = self.theme.palette();
        let mut item_col = column![
            text(truncate(spec.title, 48)).size(12.5).color(rgba(p.ink)),
            text(format!(
                "@{} · {} · {}",
                spec.cite_key,
                truncate(spec.domain, 26),
                spec.source_tag
            ))
            .size(10.5)
            .color(rgba(p.muted_ink)),
        ]
        .spacing(2);

        if let Some(note) = spec.note {
            item_col = item_col.push(text(note).size(10.0).color(rgba(p.accent)));
        }

        let mut row_inner = row![self.view_domain_icon(spec.domain), item_col]
            .spacing(9)
            .align_y(Alignment::Center);

        if let Some(label) = spec.badge {
            let pill = container(
                text(label)
                    .size(10.0)
                    .wrapping(text::Wrapping::None)
                    .color(rgba(p.accent)),
            )
            .padding([2, 6])
            .style(move |_| container::Style {
                background: Some(Background::Color(rgba(p.selection))),
                border: Border {
                    color: rgba(p.border),
                    width: 1.0,
                    radius: 4.0.into(),
                },
                ..container::Style::default()
            });
            row_inner = row_inner.push(space::horizontal()).push(pill);
        }

        button(row_inner)
            .width(Length::Fill)
            .padding([5, 8])
            .style(move |_, _| button::Style {
                background: Some(Background::Color(if selected {
                    rgba(p.selection)
                } else {
                    Color::TRANSPARENT
                })),
                text_color: rgba(p.ink),
                border: Border {
                    radius: 4.0.into(),
                    ..Border::default()
                },
                ..button::Style::default()
            })
            .on_press(Message::AcceptAutocompleteIndex(item_idx))
            .into()
    }

    pub(super) fn view_kill_ring_picker<'a>(
        &'a self,
        picker: &'a KillRingPickerState,
    ) -> Element<'a, Message> {
        let p = self.theme.palette();
        let matches = self
            .workspace
            .active_tab_of(picker.pane_id)
            .and_then(|t| self.tab_models.get(&t.tab_id))
            .and_then(|arc| arc.lock().ok())
            .map(|tab| tab.session.kill_ring.fuzzy_search(&picker.query))
            .unwrap_or_default();

        let first_pick = matches.first().map(|m| m.index);
        let mut input = text_input("Fuzzy search Emacs kill ring...", &picker.query)
            .id(Id::new("kill-ring-search"))
            .on_input(Message::KillRingQueryChanged)
            .size(13.0)
            .padding(8)
            .style(move |_, status| text_input_style(status, p));
        if let Some(idx) = first_pick {
            input = input.on_submit(Message::KillRingPick(idx));
        }

        let mut list = column![].spacing(4);
        if matches.is_empty() {
            list = list.push(
                text("Kill ring is empty or has no matches.")
                    .size(12.0)
                    .color(rgba(p.muted_ink)),
            );
        } else {
            for m in matches.into_iter().take(12) {
                let preview = truncate(&m.text.replace('\n', " ↵ "), 82);
                let btn = button(
                    row![
                        text(format!("#{}", m.index + 1))
                            .size(11.0)
                            .color(rgba(p.accent)),
                        text(preview).size(12.5).color(rgba(p.ink)),
                    ]
                    .spacing(8),
                )
                .width(Length::Fill)
                .padding([6, 8])
                .style(move |_, _| ghost_button_style(p.ink))
                .on_press(Message::KillRingPick(m.index));
                list = list.push(btn);
            }
        }

        let modal = container(
            column![
                row![
                    text("Emacs Kill Ring (C-c y / M-y)")
                        .size(13.0)
                        .color(rgba(p.accent)),
                    space::horizontal(),
                    quiet_btn("Close", false, Message::CloseKillRingPicker, p),
                ]
                .align_y(Alignment::Center),
                input,
                hairline_h(p.border),
                scrollable(list).height(Length::Fixed(280.0)),
            ]
            .spacing(8),
        )
        .width(Length::Fixed(540.0))
        .padding(14)
        .style(move |_| elevated_popover_style(p));

        let backdrop = mouse_area(
            container(space::horizontal())
                .width(Length::Fill)
                .height(Length::Fill)
                .style(|_| container::Style {
                    background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.28))),
                    ..container::Style::default()
                }),
        )
        .on_press(Message::CloseKillRingPicker);

        let centered = container(opaque(modal))
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill)
            .center_y(Length::Fill);

        stack![backdrop, centered].into()
    }
}
