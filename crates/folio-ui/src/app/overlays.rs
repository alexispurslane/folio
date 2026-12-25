//! Modal dialogs, floating popovers, citation hover cards, autocomplete, block menus,
//! right-click context menu, and Emacs kill-ring picker.

use super::margin_comments::{
    BLOCK_MENU_EDIT_ALT_NOTE_ID, BLOCK_MENU_EDIT_CRITIQUE_NOTE_ID,
    BLOCK_MENU_EDIT_OMITTED_NOTE_ID, BLOCK_MENU_EDIT_SYNOPSIS_NOTE_ID,
    BLOCK_MENU_EDIT_TODO_NOTE_ID, BLOCK_MENU_FLAG_ALT_ID, BLOCK_MENU_FLAG_CRITIQUE_ID,
    BLOCK_MENU_FLAG_OMITTED_ID, BLOCK_MENU_FLAG_SYNOPSIS_ID, BLOCK_MENU_FLAG_TODO_ID,
    BLOCK_MENU_TOGGLE_ALT_ID, BLOCK_MENU_TOGGLE_CRITIQUE_ID, BLOCK_MENU_TOGGLE_OMITTED_ID,
    BLOCK_MENU_TOGGLE_SYNOPSIS_ID, BLOCK_MENU_TOGGLE_TODO_ID, BlockFlagAction,
};
use super::widgets::truncate;
use super::{
    AutocompleteRowSpec, AutocompleteState, BlockMenuState, BlockPickerMode, ContextMenuState,
    ConvertToMetadataConfirmState, FolioApp, InsertPickerState, KillRingPickerState, Message,
};
use crate::block_picker::{
    BLOCK_MENU_SEARCH_ID, BlockPickerGridEntry, BlockPickerGroup, INSERT_PICKER_SEARCH_ID,
    build_default_picker_grid, group_badge, group_contains, group_label, group_member_label,
    group_members, group_trigger_id,
};
use crate::doc_widget::UnclampedPin;
use crate::icons;
use crate::kit;
use crate::popover_dropdown::{PopoverDropdown, PopoverOption, PopoverTriggerConfig};
use crate::render_list::VisibleCitationRect;
use crate::workspace::{DocId, PaneId};
use folio_cite::BookmarkCitation;
use folio_core::{BlockFlagKind, BlockFlags, BlockType, CalloutKind, KeymapMode};
use folio_spell::{ScriptLintKind, SpellIssueKind};
use iced::widget::{
    Id, button, column, container, mouse_area, opaque, row, scrollable, space, stack, text,
};
use iced::{Alignment, Element, Length, Padding};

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

pub(super) fn view_block_picker_button<'a>(
    bt: BlockType,
    highlighted: bool,
    on_press: Message,
    p: crate::theme::ThemePalette,
) -> Element<'a, Message> {
    let badge = kit::picker_badge_box(bt.short_badge(), highlighted, None, p);
    button(
        row![
            badge,
            text(bt.display_name())
                .size(12.0)
                .color(kit::rgba(if highlighted { p.accent } else { p.ink })),
        ]
        .spacing(7)
        .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .padding([5, 7])
    .style(move |_, status| {
        if highlighted {
            kit::tab_toggle_style(true, status, p)
        } else {
            kit::menu_row_style(status, p)
        }
    })
    .on_press(on_press)
    .into()
}

fn callout_badge_color(bt: BlockType, p: crate::theme::ThemePalette) -> Option<[f32; 4]> {
    let kind = match bt {
        BlockType::CalloutNote => CalloutKind::Note,
        BlockType::CalloutTip => CalloutKind::Tip,
        BlockType::CalloutImportant => CalloutKind::Important,
        BlockType::CalloutWarning => CalloutKind::Warning,
        BlockType::CalloutCaution => CalloutKind::Caution,
        _ => return None,
    };
    Some(p.callout_colors(kind).accent)
}

fn view_block_picker_group<'a>(
    group: BlockPickerGroup,
    uniform_type: Option<BlockType>,
    highlighted: bool,
    make_msg: impl Fn(BlockType) -> Message + 'a,
    p: crate::theme::ThemePalette,
) -> Element<'a, Message> {
    let active = highlighted || uniform_type.is_some_and(|bt| group_contains(group, bt));
    let badge_color = match group {
        BlockPickerGroup::Heading | BlockPickerGroup::Script => None,
        BlockPickerGroup::Alert => uniform_type
            .and_then(|bt| callout_badge_color(bt, p))
            .or_else(|| Some(p.callout_colors(CalloutKind::Note).accent)),
    };
    let options: Vec<PopoverOption<BlockType>> = group_members(group)
        .iter()
        .map(|&bt| {
            PopoverOption::plain(bt, group_member_label(bt), uniform_type == Some(bt))
                .with_badge(bt.short_badge(), callout_badge_color(bt, p))
        })
        .collect();
    let cfg = PopoverTriggerConfig::picker_tile(
        group_label(group),
        group_badge(group),
        badge_color,
        active,
    );
    PopoverDropdown::new(cfg, options, make_msg, p)
        .id(Id::new(group_trigger_id(group)))
        .into()
}

pub(super) struct BlockGridSpec<'b, F> {
    pub selected: usize,
    pub candidates: &'b [BlockType],
    pub uniform_type: Option<BlockType>,
    pub on_pick: F,
}

pub(super) fn push_grouped_block_grid<'a, F>(
    mut col: iced::widget::Column<'a, Message>,
    spec: &BlockGridSpec<'_, F>,
    p: crate::theme::ThemePalette,
) -> iced::widget::Column<'a, Message>
where
    F: Fn(BlockType) -> Message + Copy + 'a,
{
    let entries = build_default_picker_grid(spec.candidates);
    let clamped = spec.selected.min(entries.len().saturating_sub(1));
    for (row_idx, pair) in entries.chunks(2).enumerate() {
        let mut r = row![].spacing(4);
        for (col_idx, &entry) in pair.iter().enumerate() {
            let idx = row_idx * 2 + col_idx;
            let is_selected = idx == clamped;
            let cell = match entry {
                BlockPickerGridEntry::Single(bt) => view_block_picker_button(
                    bt,
                    is_selected || spec.uniform_type == Some(bt),
                    (spec.on_pick)(bt),
                    p,
                ),
                BlockPickerGridEntry::Group(group) => view_block_picker_group(
                    group,
                    spec.uniform_type,
                    is_selected,
                    spec.on_pick,
                    p,
                ),
            };
            r = r.push(cell);
        }
        if pair.len() == 1 {
            r = r.push(space::horizontal().width(Length::Fill));
        }
        col = col.push(r);
    }
    col
}

fn push_ranked_block_rows<'a>(
    mut col: iced::widget::Column<'a, Message>,
    ranked: &[BlockType],
    selected: usize,
    make_msg: impl Fn(BlockType) -> Message,
    p: crate::theme::ThemePalette,
) -> iced::widget::Column<'a, Message> {
    if ranked.is_empty() {
        return col.push(
            container(
                text("No matching block types")
                    .size(11.5)
                    .color(kit::rgba(p.muted_ink)),
            )
            .padding([8, 4]),
        );
    }
    let clamped = selected.min(ranked.len().saturating_sub(1));
    for (idx, &bt) in ranked.iter().enumerate() {
        col = col.push(view_block_picker_button(bt, idx == clamped, make_msg(bt), p));
    }
    col
}

impl FolioApp {
    pub(super) fn view_citation_hover_card<'a>(
        &'a self,
        doc_id: DocId,
        cit: &'a VisibleCitationRect,
        card_w: f32,
    ) -> Element<'a, Message> {
        let p = self.settings.theme.palette();
        let snap = self.citations_ui.search_index.load();
        let cite_out = self.services.citation_cache.doc_output(doc_id.0);

        let mut card_col = column![].spacing(8);
        for (i, key) in cit.keys.iter().enumerate() {
            if i > 0 {
                card_col = card_col.push(kit::hairline_h(p.border));
            }
            let record = snap.get_by_key(key);
            let bib_text = cite_out
                .formatted
                .entries
                .iter()
                .find(|e| e.cite_key == *key)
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
            let kind_pill = container(text(kind_label).size(10.0).color(kit::rgba(p.accent)))
                .padding([2, 6])
                .style(move |_| kit::rounded_surface(p.selection, 8.0.into()));
            eyebrow = eyebrow
                .push(kind_pill)
                .push(text(eyebrow_right).size(10.5).color(kit::rgba(p.muted_ink)));

            let mut footer = row![
                text(format!("@{key}"))
                    .size(10.5)
                    .color(kit::rgba(p.accent))
            ]
            .spacing(6)
            .align_y(Alignment::Center);

            if let Some(r) = record
                && !r.accessed_at.is_empty()
            {
                footer = footer.push(
                    text(format!("· Accessed {}", r.accessed_at))
                        .size(10.5)
                        .color(kit::rgba(p.muted_ink)),
                );
            }
            footer = footer.push(space::horizontal());
            if record.is_some() {
                footer = footer
                    .push(kit::subtle_button(
                        "Enrich",
                        Message::TriggerEnrich(key.clone()),
                        p,
                    ))
                    .push(kit::subtle_button(
                        "Edit",
                        Message::OpenCitationEditor(key.clone()),
                        p,
                    ));
            }

            card_col = card_col.push(
                column![
                    eyebrow,
                    text(bib_text).size(12.5).color(kit::rgba(p.ink)),
                    footer,
                ]
                .spacing(6),
            );
        }

        container(opaque(card_col))
            .width(Length::Fixed(card_w))
            .padding(12)
            .style(move |_| kit::elevated_popover_surface(p))
            .into()
    }

    /// Unified atomic block-type selector shared by Insert, Convert, and BlockMenu sheets:
    /// gray section title, fuzzy search text input, and 2-column grouped block grid (or ranked
    /// rows while filtering). Sheet-level actions always belong above this unit, never inside it.
    pub(super) fn view_block_selector<'a, 'b, F>(
        &'a self,
        spec: BlockSelectorSpec<'a, 'b, F>,
    ) -> Element<'a, Message>
    where
        F: Fn(BlockType) -> Message + Copy + 'a,
    {
        let p = self.settings.theme.palette();
        let search = kit::text_field(
            spec.placeholder,
            spec.query,
            Message::BlockPickerQueryChanged,
            p,
        )
        .id(Id::new(spec.search_id))
        .on_submit(Message::BlockPickerSubmit);

        let mut content = column![
            text(spec.header_label)
                .size(11.0)
                .color(kit::rgba(p.muted_ink)),
            search,
        ]
        .spacing(6);

        if spec.query.trim().is_empty() {
            content = push_grouped_block_grid(
                content,
                &BlockGridSpec {
                    selected: spec.selected,
                    candidates: spec.candidates,
                    uniform_type: spec.uniform_type,
                    on_pick: spec.on_pick,
                },
                p,
            );
        } else {
            content = push_ranked_block_rows(
                content,
                &self.block_picker_ranked_cache,
                spec.selected,
                spec.on_pick,
                p,
            );
        }
        content.into()
    }

    pub(super) fn view_insert_picker<'a>(
        &'a self,
        picker: &'a InsertPickerState,
        picker_w: f32,
    ) -> Element<'a, Message> {
        let p = self.settings.theme.palette();
        let pane_id = picker.pane_id;
        let is_insert = picker.is_insert();
        let candidates = self.active_block_picker_candidates(pane_id, is_insert);
        let (header_owned, uniform_type): (std::borrow::Cow<'static, str>, Option<BlockType>) =
            match picker.mode {
                BlockPickerMode::Insert { .. } => (std::borrow::Cow::Borrowed("Insert block"), None),
                BlockPickerMode::Convert { block_idx } => {
                    let (count, uniform) = self.convert_picker_selection_info(pane_id, block_idx);
                    let label = if count > 1 {
                        std::borrow::Cow::Owned(format!("Turn {count} blocks into"))
                    } else {
                        std::borrow::Cow::Borrowed("Turn into")
                    };
                    (label, uniform)
                }
            };
        let mode = picker.mode;
        let mut col = column![].spacing(6);
        if let BlockPickerMode::Insert { insert_at } = mode
            && let Some(paste) = self.resolve_insert_picker_paste(picker)
        {
            col = col
                .push(block_sheet_icon_action(
                    icons::PASTE_BLOCKS_BELOW_SVG,
                    kit::MenuActionRowSpec {
                        id: Some(INSERT_PICKER_PASTE_BUTTON_ID),
                        leading: None,
                        label: paste.label(),
                        trailing: "",
                        text_color: None,
                        on_press: Some(Message::InsertPickerPasteBlocks(pane_id, insert_at)),
                        on_hover: None,
                    },
                    p,
                ))
                .push(kit::hairline_h(p.border));
        }

        let selector = self.view_block_selector(BlockSelectorSpec {
            header_label: header_owned,
            placeholder: "Filter block types…",
            search_id: INSERT_PICKER_SEARCH_ID,
            query: &picker.query,
            selected: picker.selected,
            candidates: &candidates,
            uniform_type,
            on_pick: move |bt| match mode {
                BlockPickerMode::Insert { insert_at } => {
                    Message::InsertBlockType(pane_id, insert_at, bt)
                }
                BlockPickerMode::Convert { block_idx } => {
                    Message::BlockMenuConvert(pane_id, block_idx, bt)
                }
            },
        });
        col = col.push(selector);

        let max_sheet_h = self.responsive_metrics().clamp_popover_height(620.0, 24.0);
        view_block_sheet_card(col.into(), picker_w, max_sheet_h, p)
    }

    fn convert_picker_selection_info(
        &self,
        pane_id: PaneId,
        block_idx: usize,
    ) -> (usize, Option<BlockType>) {
        self.workspace
            .active_tab_of(pane_id)
            .and_then(|e| self.tab_models.get(&e.tab_id))
            .map_or((1, None), |tab| {
                tab.doc.read(|doc| {
                    let targets: Vec<usize> = if tab.selected_blocks.is_empty() {
                        vec![block_idx]
                    } else {
                        tab.selected_blocks.iter().copied().collect()
                    };
                    let first_bt = targets.first().and_then(|&i| {
                        (i < doc.block_count()).then(|| doc.block(i).data.block_type())
                    });
                    let uniform = first_bt.filter(|&bt| {
                        targets
                            .iter()
                            .all(|&i| i < doc.block_count() && doc.block(i).data.block_type() == bt)
                    });
                    (targets.len().max(1), uniform)
                })
            })
    }
}

pub(super) struct BlockSelectorSpec<'a, 'b, F> {
    pub header_label: std::borrow::Cow<'a, str>,
    pub placeholder: &'a str,
    pub search_id: &'static str,
    pub query: &'a str,
    pub selected: usize,
    pub candidates: &'b [BlockType],
    pub uniform_type: Option<BlockType>,
    pub on_pick: F,
}

/// Widget ID for the Modify Block menu's quiet `Dual dialogue` toggle row.
/// Stable semantic widget IDs for the cursor-anchored `Convert to Metadata` confirmation popup.
pub const CONVERT_METADATA_CONFIRM_POPUP_ID: &str = "convert-metadata-confirm-popup";
pub const CONVERT_METADATA_CONFIRM_YES_ID: &str = "convert-metadata-confirm-yes";
pub const CONVERT_METADATA_CONFIRM_NO_ID: &str = "convert-metadata-confirm-no";

impl FolioApp {
    /// Renders the compact cursor-anchored destructive confirmation popup matching the floating
    /// selection toolbar's pill/card geometry (`kit::elevated_popover_surface`, `padding([5, 8])`).
    pub(super) fn view_convert_to_metadata_confirm<'a>(
        &'a self,
        state: &'a ConvertToMetadataConfirmState,
    ) -> Element<'a, Message> {
        let p = self.settings.theme.palette();
        let prompt = if state.targets.len() == 1 {
            "Erase block and turn into Metadata?".to_owned()
        } else {
            format!("Erase {} blocks and turn into Metadata?", state.targets.len())
        };
        let yes_btn = kit::with_id(
            CONVERT_METADATA_CONFIRM_YES_ID,
            kit::danger_primary_button(
                "Yes",
                Message::ConfirmConvertToMetadata,
                state.selected_yes,
                p,
            ),
        );
        let no_btn = kit::with_id(
            CONVERT_METADATA_CONFIRM_NO_ID,
            kit::subtle_button_focused(
                "No",
                Message::CancelConvertToMetadata,
                !state.selected_yes,
                p,
            ),
        );
        let resp = self.responsive_metrics();
        let phone = resp.is_phone_width();
        let prompt_txt = if phone {
            text(prompt).size(12.0).color(kit::rgba(p.ink))
        } else {
            text(prompt)
                .size(12.0)
                .wrapping(text::Wrapping::None)
                .color(kit::rgba(p.ink))
        };
        let content: Element<'_, Message> = if phone {
            column![
                prompt_txt,
                row![space::horizontal(), yes_btn, no_btn]
                    .spacing(8)
                    .align_y(Alignment::Center),
            ]
            .spacing(6)
            .into()
        } else {
            row![prompt_txt, yes_btn, no_btn]
                .spacing(8)
                .align_y(Alignment::Center)
                .into()
        };

        let est_w = resp.clamp_popover_width(340.0);
        let card = container(content)
            .id(Id::new(CONVERT_METADATA_CONFIRM_POPUP_ID))
            .max_width(est_w)
            .padding([5, 8])
            .style(move |_| kit::elevated_popover_surface(p));

        let px = (state.anchor_x - est_w * 0.5).max(kit::POPOVER_MARGIN_PX);
        let py = state.anchor_y + 10.0;

        let dismiss_layer = mouse_area(
            container(space::horizontal())
                .width(Length::Fill)
                .height(Length::Fill),
        )
        .on_press(Message::CancelConvertToMetadata);

        stack![
            dismiss_layer,
            UnclampedPin::clamped(opaque(card), px, py, kit::POPOVER_MARGIN_PX),
        ]
        .into()
    }
}

pub const BLOCK_MENU_COPY_ID: &str = "block-menu-copy";
pub const BLOCK_MENU_CUT_ID: &str = "block-menu-cut";
pub const BLOCK_MENU_PASTE_BELOW_ID: &str = "block-menu-paste-below";
pub const BLOCK_MENU_DUPLICATE_ID: &str = "block-menu-duplicate";
pub const BLOCK_MENU_DELETE_ID: &str = "block-menu-delete";
pub const BLOCK_MENU_DUAL_DIALOGUE_TOGGLE_ID: &str = "block-menu-dual-dialogue-toggle";
pub const INSERT_PICKER_PASTE_BUTTON_ID: &str = "insert-picker-paste-blocks";

pub(super) const BLOCK_MENU_SUBMENU_W: f32 = 148.0;
pub(super) const BLOCK_MENU_SUBMENU_GAP: f32 = 4.0;
const BLOCK_SHEET_ICON_SIZE_PX: f32 = 14.0;
const BLOCK_SHEET_PADDING_PX: u16 = 10;

/// Single shared elevated card wrapper for Insert, Convert, and BlockMenu sheets.
fn view_block_sheet_card<'a>(
    content: Element<'a, Message>,
    sheet_w: f32,
    max_h: f32,
    p: crate::theme::ThemePalette,
) -> Element<'a, Message> {
    crate::motion_widgets::touch_opaque(
        container(crate::kinetic_scrollable::kinetic_scrollable(content).height(Length::Shrink))
            .width(Length::Fixed(sheet_w))
            .max_height(max_h)
            .padding(BLOCK_SHEET_PADDING_PX)
            .style(move |_| kit::elevated_popover_surface(p)),
    )
}

/// Shared icon-bearing action row for every top-level action in Insert and BlockMenu sheets.
fn block_sheet_icon_action<'a, 'b>(
    icon_bytes: &'static [u8],
    mut spec: kit::MenuActionRowSpec<'a, 'b, Message>,
    p: crate::theme::ThemePalette,
) -> Element<'a, Message> {
    let icon_col = spec.text_color.unwrap_or(p.muted_ink);
    spec.leading = Some(icons::icon_svg(icon_bytes, BLOCK_SHEET_ICON_SIZE_PX, kit::rgba(icon_col)).into());
    kit::menu_action_row(spec, p)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BlockMenuSubmenuPlacement {
    Right,
    Left,
    Inline,
}

pub(super) struct BlockMenuViewSummary {
    pub selected_count: usize,
    pub uniform_type: Option<BlockType>,
    pub flags: BlockFlags,
    pub comment_counts: [usize; 5],
    pub show_dual_dialogue: bool,
    pub dual_dialogue_active: bool,
    pub menu_w: f32,
    pub submenu_placement: BlockMenuSubmenuPlacement,
}

fn flag_menu_meta(kind: BlockFlagKind) -> (usize, &'static str, &'static str, &'static str) {
    match kind {
        BlockFlagKind::Todo => (0, BLOCK_MENU_FLAG_TODO_ID, BLOCK_MENU_TOGGLE_TODO_ID, BLOCK_MENU_EDIT_TODO_NOTE_ID),
        BlockFlagKind::Critique => (1, BLOCK_MENU_FLAG_CRITIQUE_ID, BLOCK_MENU_TOGGLE_CRITIQUE_ID, BLOCK_MENU_EDIT_CRITIQUE_NOTE_ID),
        BlockFlagKind::Synopsis => (2, BLOCK_MENU_FLAG_SYNOPSIS_ID, BLOCK_MENU_TOGGLE_SYNOPSIS_ID, BLOCK_MENU_EDIT_SYNOPSIS_NOTE_ID),
        BlockFlagKind::Omitted => (3, BLOCK_MENU_FLAG_OMITTED_ID, BLOCK_MENU_TOGGLE_OMITTED_ID, BLOCK_MENU_EDIT_OMITTED_NOTE_ID),
        BlockFlagKind::Alt => (4, BLOCK_MENU_FLAG_ALT_ID, BLOCK_MENU_TOGGLE_ALT_ID, BLOCK_MENU_EDIT_ALT_NOTE_ID),
    }
}

fn flag_dot<'a>(color: [f32; 4]) -> Element<'a, Message> {
    let dot = container(space::horizontal())
        .width(Length::Fixed(7.0))
        .height(Length::Fixed(7.0))
        .style(move |_| kit::rounded_surface(color, 99.0.into()));
    container(dot)
        .width(Length::Fixed(BLOCK_SHEET_ICON_SIZE_PX))
        .height(Length::Fixed(BLOCK_SHEET_ICON_SIZE_PX))
        .center_x(Length::Fixed(BLOCK_SHEET_ICON_SIZE_PX))
        .center_y(Length::Fixed(BLOCK_SHEET_ICON_SIZE_PX))
        .into()
}

impl FolioApp {
    pub(super) fn view_block_menu<'a>(
        &'a self,
        menu: &'a BlockMenuState,
        summary: BlockMenuViewSummary,
    ) -> Element<'a, Message> {
        let p = self.settings.theme.palette();
        let resp = self.responsive_metrics();
        let BlockMenuViewSummary {
            selected_count,
            uniform_type,
            menu_w,
            submenu_placement,
            ..
        } = summary;
        let inline_sub = submenu_placement == BlockMenuSubmenuPlacement::Inline;

        let mut col = column![].spacing(6);
        if selected_count > 1 {
            let mut header = row![
                text(format!("{selected_count} blocks selected"))
                    .size(11.5)
                    .color(kit::rgba(p.accent)),
            ]
            .align_y(Alignment::Center);
            if !self.uses_active_block_handle() {
                header = header.push(space::horizontal()).push(
                    text("Hold Shift to add")
                        .size(10.0)
                        .color(kit::rgba(p.muted_ink)),
                );
            }
            col = col.push(header);
            col = col.push(kit::hairline_h(p.border));
        }

        let is_sole_metadata =
            selected_count == 1 && uniform_type == Some(BlockType::DocumentMetadata);
        let pane_id = menu.pane_id;
        let block_idx = menu.block_idx;
        col = col.push(self.build_block_menu_actions_column(
            menu,
            &summary,
            is_sole_metadata,
            inline_sub,
        ));
        if !is_sole_metadata {
            let candidates = self.active_block_picker_candidates(pane_id, false);
            let selector = self.view_block_selector(BlockSelectorSpec {
                header_label: std::borrow::Cow::Borrowed("Turn into"),
                placeholder: "Filter block types…",
                search_id: BLOCK_MENU_SEARCH_ID,
                query: &menu.query,
                selected: menu.selected,
                candidates: &candidates,
                uniform_type,
                on_pick: move |bt| Message::BlockMenuConvert(pane_id, block_idx, bt),
            });
            let selector_el: Element<'_, Message> = if inline_sub {
                selector
            } else {
                mouse_area(selector)
                    .on_enter(Message::HoverBlockMenuSubmenu(None))
                    .into()
            };
            col = col.push(kit::hairline_h(p.border)).push(selector_el);
        }

        if selected_count == 1
            && menu.query.trim().is_empty()
            && !self.uses_active_block_handle()
        {
            col = col.push(kit::hairline_h(p.border)).push(
                text("Hold Shift + click handles to select more")
                    .size(10.0)
                    .color(kit::rgba(p.muted_ink)),
            );
        }

        let max_menu_h = resp.clamp_popover_height(620.0, 24.0);
        let primary_card = view_block_sheet_card(col.into(), menu_w, max_menu_h, p);

        let Some(sub_kind) = menu.open_submenu else {
            return primary_card;
        };
        if inline_sub {
            return primary_card;
        }
        let sub_card = self.view_block_menu_submenu(menu, sub_kind, summary);
        if submenu_placement == BlockMenuSubmenuPlacement::Left {
            row![sub_card, primary_card]
                .spacing(BLOCK_MENU_SUBMENU_GAP)
                .align_y(Alignment::Start)
                .into()
        } else {
            row![primary_card, sub_card]
                .spacing(BLOCK_MENU_SUBMENU_GAP)
                .align_y(Alignment::Start)
                .into()
        }
    }

    fn build_block_menu_actions_column<'a>(
        &'a self,
        menu: &'a BlockMenuState,
        summary: &BlockMenuViewSummary,
        is_sole_metadata: bool,
        inline_sub: bool,
    ) -> Element<'a, Message> {
        let p = self.settings.theme.palette();
        let flags = summary.flags;
        let clear_hover = (!inline_sub).then_some(Message::HoverBlockMenuSubmenu(None));
        let mut actions_col = column![].spacing(2);
        let push_action = |col: iced::widget::Column<'a, Message>,
                           icon_bytes: &'static [u8],
                           id: Option<&'static str>,
                           label: &str,
                           text_color: Option<[f32; 4]>,
                           msg: Message| {
            col.push(block_sheet_icon_action(
                icon_bytes,
                kit::MenuActionRowSpec {
                    id,
                    leading: None,
                    label,
                    trailing: "",
                    text_color,
                    on_press: Some(msg),
                    on_hover: clear_hover.clone(),
                },
                p,
            ))
        };
        let bubble_has_actions = self.uses_active_block_handle() || menu.opened_from_bubble;
        if !bubble_has_actions {
            if !is_sole_metadata {
                actions_col = push_action(
                    actions_col,
                    icons::COPY_SVG,
                    Some(BLOCK_MENU_COPY_ID),
                    "Copy",
                    None,
                    Message::BlockMenuCopy(menu.pane_id, menu.block_idx),
                );
                actions_col = push_action(
                    actions_col,
                    icons::SCISSORS_SVG,
                    Some(BLOCK_MENU_CUT_ID),
                    "Cut",
                    None,
                    Message::BlockMenuCut(menu.pane_id, menu.block_idx),
                );
            }
            if let super::ClipboardKind::Blocks { count } = self.clipboard.kind() {
                let last_target = self
                    .workspace
                    .active_tab_of(menu.pane_id)
                    .and_then(|e| self.tab_models.get(&e.tab_id))
                    .and_then(|t| t.selected_blocks.last().copied())
                    .unwrap_or(menu.block_idx);
                let label = super::clipboard_state::block_action_below_label("Paste", count);
                actions_col = push_action(
                    actions_col,
                    icons::PASTE_BLOCKS_BELOW_SVG,
                    Some(BLOCK_MENU_PASTE_BELOW_ID),
                    &label,
                    None,
                    Message::PasteBlocksBelow(menu.pane_id, last_target + 1),
                );
            }
            if !is_sole_metadata {
                actions_col = push_action(
                    actions_col,
                    icons::COPY_PLUS_SVG,
                    Some(BLOCK_MENU_DUPLICATE_ID),
                    "Duplicate",
                    None,
                    Message::BlockMenuDuplicate(menu.pane_id, menu.block_idx),
                );
            }
            actions_col = push_action(
                actions_col,
                icons::TRASH_SVG,
                Some(BLOCK_MENU_DELETE_ID),
                "Delete",
                Some(p.spell_error),
                Message::RequestDeleteBlocks(menu.pane_id, menu.block_idx),
            )
            .push(kit::hairline_h(p.border));
        }
        if summary.show_dual_dialogue {
            actions_col = actions_col.push(block_sheet_icon_action(
                icons::COLUMNS_2_SVG,
                kit::MenuActionRowSpec {
                    id: Some(BLOCK_MENU_DUAL_DIALOGUE_TOGGLE_ID),
                    leading: None,
                    label: "Dual dialogue",
                    trailing: if summary.dual_dialogue_active { "✓" } else { "" },
                    text_color: None,
                    on_press: Some(Message::ToggleDualDialogue(menu.block_idx)),
                    on_hover: clear_hover,
                },
                p,
            ));
        }
        for kind in BlockFlagKind::ALL {
            let (_, trigger_id, _, _) = flag_menu_meta(kind);
            let flag = BlockFlags::from_kind(kind);
            let is_open = menu.open_submenu == Some(kind);
            actions_col = actions_col.push(kit::menu_submenu_row(
                kit::MenuSubmenuRowSpec {
                    id: Some(trigger_id),
                    leading: Some(flag_dot(p.primary_flag_accent(flag))),
                    label: kind.display_label(),
                    trailing: if flags.contains(flag) { "✓" } else { "" },
                    active: is_open,
                    on_hover: if inline_sub {
                        Message::HoverBlockMenuSubmenu(menu.open_submenu)
                    } else {
                        Message::HoverBlockMenuSubmenu(Some(kind))
                    },
                    on_press: Message::HoverBlockMenuSubmenu(if inline_sub && is_open {
                        None
                    } else {
                        Some(kind)
                    }),
                },
                p,
            ));
            if inline_sub && is_open {
                actions_col = actions_col.push(
                    container(self.build_block_menu_flag_actions(menu, kind, summary))
                        .padding(Padding {
                            top: 2.0,
                            right: 4.0,
                            bottom: 2.0,
                            left: 16.0,
                        })
                        .width(Length::Fill),
                );
            }
        }
        actions_col.into()
    }

    fn build_block_menu_flag_actions<'a>(
        &'a self,
        menu: &'a BlockMenuState,
        sub_kind: BlockFlagKind,
        summary: &BlockMenuViewSummary,
    ) -> Element<'a, Message> {
        let p = self.settings.theme.palette();
        let pane_id = menu.pane_id;
        let block_idx = menu.block_idx;
        let flag = BlockFlags::from_kind(sub_kind);
        let (slot, _, toggle_id, note_id) = flag_menu_meta(sub_kind);
        let note_count = summary.comment_counts[slot];
        let count_label = if note_count > 0 {
            note_count.to_string()
        } else {
            String::new()
        };
        column![
            block_sheet_icon_action(
                icons::FLAG_SVG,
                kit::MenuActionRowSpec {
                    id: Some(toggle_id),
                    leading: None,
                    label: "Mark",
                    trailing: if summary.flags.contains(flag) { "✓" } else { "" },
                    text_color: None,
                    on_press: Some(Message::BlockFlag(BlockFlagAction::ToggleFlag {
                        pane_id,
                        block_idx,
                        flag,
                    })),
                    on_hover: None,
                },
                p,
            ),
            block_sheet_icon_action(
                icons::MESSAGE_SQUARE_SVG,
                kit::MenuActionRowSpec {
                    id: Some(note_id),
                    leading: None,
                    label: "Comment",
                    trailing: &count_label,
                    text_color: None,
                    on_press: Some(Message::BlockFlag(BlockFlagAction::OpenCommentEditor {
                        pane_id,
                        block_idx,
                        comment_idx: None,
                        default_flags: flag,
                    })),
                    on_hover: None,
                },
                p,
            ),
        ]
        .spacing(2)
        .into()
    }

    fn view_block_menu_submenu<'a>(
        &'a self,
        menu: &'a BlockMenuState,
        sub_kind: BlockFlagKind,
        summary: BlockMenuViewSummary,
    ) -> Element<'a, Message> {
        let p = self.settings.theme.palette();
        let (slot, _, _, _) = flag_menu_meta(sub_kind);
        let bubble_has_actions = self.uses_active_block_handle() || menu.opened_from_bubble;
        let is_sole_metadata =
            summary.selected_count == 1 && summary.uniform_type == Some(BlockType::DocumentMetadata);
        let top_actions_shift = if bubble_has_actions {
            0.0
        } else {
            let base_rows = if is_sole_metadata { 1 } else { 4 };
            let paste_row = usize::from(self.clipboard.kind().shows_paste_blocks_below());
            (base_rows + paste_row) as f32 * 28.0 + 8.0
        };
        let dual_shift = if summary.show_dual_dialogue { 28.0 } else { 0.0 };
        let multi_shift = if summary.selected_count > 1 { 28.0 } else { 0.0 };
        let top_pad = if self.responsive_metrics().is_short_height() {
            0.0
        } else {
            (slot as f32) * 28.0 + top_actions_shift + dual_shift + multi_shift
        };
        let sub_col = self.build_block_menu_flag_actions(menu, sub_kind, &summary);
        container(crate::motion_widgets::touch_opaque(
            container(sub_col)
                .width(Length::Fixed(BLOCK_MENU_SUBMENU_W))
                .padding(6)
                .style(move |_| kit::elevated_popover_surface(p)),
        ))
        .padding(Padding {
            top: top_pad,
            right: 0.0,
            bottom: 0.0,
            left: 0.0,
        })
        .into()
    }

    pub(super) fn view_context_menu_overlay<'a>(
        &'a self,
        cm: &'a ContextMenuState,
    ) -> Element<'a, Message> {
        let backdrop = mouse_area(
            container(space::horizontal())
                .width(Length::Fill)
                .height(Length::Fill),
        )
        .on_press(Message::DismissOverlay);
        let safe = self.chrome.safe_insets;
        let menu = UnclampedPin::clamped(
            opaque(self.view_context_menu(cm)),
            (cm.x - safe.left).max(0.0),
            (cm.y - safe.top).max(0.0),
            kit::POPOVER_MARGIN_PX,
        );
        stack![backdrop, menu]
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    pub(super) fn view_context_menu<'a>(
        &'a self,
        cm: &'a ContextMenuState,
    ) -> Element<'a, Message> {
        let p = self.settings.theme.palette();
        let menu_item = |label: &'static str, shortcut: &'static str, msg: Option<Message>| {
            kit::menu_action_row(
                kit::MenuActionRowSpec {
                    id: None,
                    leading: None,
                    label,
                    trailing: shortcut,
                    text_color: None,
                    on_press: msg,
                    on_hover: None,
                },
                p,
            )
        };

        let mode = self.settings.keymap_mode;
        let mut items = column![].spacing(2);

        if let Some(ref target) = cm.link_target {
            items = items
                .push(menu_item(
                    "Open link",
                    "",
                    Some(Message::ContextOpenLink(cm.pane_id, target.clone())),
                ))
                .push(kit::hairline_h(p.border));
        }

        if let Some(ref hit) = cm.spell_hit {
            items = push_context_spell_hit_items(items, hit, p);
        }

        items = items
            .push(menu_item(
                "Cut",
                match mode {
                    KeymapMode::Emacs => "C-w",
                    KeymapMode::Cua => "Ctrl+X",
                    KeymapMode::WordStar => "Ctrl+⌫",
                },
                cm.has_selection.then_some(Message::ContextCut),
            ))
            .push(menu_item(
                "Copy",
                match mode {
                    KeymapMode::Emacs => "M-w",
                    KeymapMode::Cua => "Ctrl+C",
                    KeymapMode::WordStar => "Ctrl+Y",
                },
                cm.has_selection.then_some(Message::ContextCopy),
            ))
            .push(menu_item(
                "Paste",
                match mode {
                    KeymapMode::Emacs => "C-y",
                    KeymapMode::Cua => "Ctrl+V",
                    KeymapMode::WordStar => "Ctrl+P",
                },
                self.clipboard
                    .kind()
                    .shows_inline_paste()
                    .then_some(Message::ContextPaste),
            ))
            .push(menu_item(
                "Select All",
                match mode {
                    KeymapMode::Emacs => "C-x h",
                    KeymapMode::Cua => "Ctrl+A",
                    KeymapMode::WordStar => "",
                },
                Some(Message::ContextSelectAll),
            ))
            .push(kit::hairline_h(p.border))
            .push(menu_item(
                "Undo",
                match mode {
                    KeymapMode::Emacs => "C-/",
                    KeymapMode::Cua => "Ctrl+Z",
                    KeymapMode::WordStar => "Ctrl+,",
                },
                Some(Message::ContextUndo),
            ))
            .push(menu_item(
                "Redo",
                match mode {
                    KeymapMode::Emacs => "C-g C-/",
                    KeymapMode::Cua => "Ctrl+Y",
                    KeymapMode::WordStar => "Ctrl+.",
                },
                Some(Message::ContextRedo),
            ))
            .push(kit::hairline_h(p.border))
            .push(menu_item(
                "Insert Citation…",
                "[@",
                Some(Message::ContextInsertCitation),
            ));

        let resp = self.responsive_metrics();
        container(scrollable(items).height(Length::Shrink))
            .width(Length::Fixed(resp.clamp_popover_width(232.0)))
            .max_height(resp.clamp_popover_height(520.0, 24.0))
            .padding(6)
            .style(move |_| kit::elevated_popover_surface(p))
            .into()
    }

    pub(super) fn view_citation_autocomplete<'a>(
        &'a self,
        ac: &'a AutocompleteState,
    ) -> Element<'a, Message> {
        let super::script_autocomplete::AutocompletePayload::Citation {
            ref manual_link,
            ref hits,
            exact_url_match,
        } = ac.payload
        else {
            let super::script_autocomplete::AutocompletePayload::Script { ref candidates } =
                ac.payload
            else {
                return self.view_block_type_autocomplete(ac);
            };
            return self.view_script_autocomplete(ac, candidates);
        };
        let query = match &ac.trigger {
            super::AutocompleteTrigger::Citation { query, .. } => query.as_str(),
            _ => "",
        };
        let p = self.settings.theme.palette();
        let resp = self.responsive_metrics();
        let query_preview = truncate(query, if resp.is_phone_width() { 22 } else { 34 });

        let mut header_row = row![
            text(format!("Cite: [@{query_preview}"))
                .size(11.0)
                .color(kit::rgba(p.muted_ink)),
            space::horizontal(),
        ]
        .spacing(8)
        .align_y(Alignment::Center);
        if !resp.is_phone_width() {
            header_row = header_row.push(
                text("Tab / Enter to insert")
                    .size(10.0)
                    .wrapping(text::Wrapping::None)
                    .color(kit::rgba(p.muted_ink)),
            );
        }
        let mut list = column![header_row, kit::hairline_h(p.border)].spacing(4);

        let mut rows: Vec<(usize, AutocompleteRowSpec<'_>)> = Vec::with_capacity(ac.total_items());
        if let Some(manual) = manual_link {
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

        let offset = usize::from(manual_link.is_some());
        for (idx, hit) in hits.iter().enumerate() {
            let item_idx = offset + idx;
            let source_tag = if hit.is_bookmark { "★" } else { "History" };
            let note = (!hit.used_in_docs.is_empty())
                .then(|| format!("Cited in: {}", hit.used_in_docs.join(", ")));
            let badge = (exact_url_match && idx == 0).then_some("In library");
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
                        .color(kit::rgba(p.muted_ink)),
                    text("Paste or type any URL or DOI after [@ to add it to your library.")
                        .size(10.5)
                        .color(kit::rgba(p.muted_ink)),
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

        container(scrollable(list).height(Length::Shrink))
            .id(Id::new(super::AUTOCOMPLETE_POPUP_ID))
            .width(Length::Fixed(resp.clamp_popover_width(460.0)))
            .max_height(resp.clamp_popover_height(360.0, 48.0))
            .padding(8)
            .style(move |_| kit::elevated_popover_surface(p))
            .into()
    }

    fn view_autocomplete_row<'a>(
        &'a self,
        item_idx: usize,
        selected: bool,
        spec: AutocompleteRowSpec<'a>,
    ) -> Element<'a, Message> {
        let p = self.settings.theme.palette();
        let mut item_col = column![
            text(truncate(spec.title, 48))
                .size(12.5)
                .color(kit::rgba(p.ink)),
            text(format!(
                "@{} · {} · {}",
                spec.cite_key,
                truncate(spec.domain, 26),
                spec.source_tag
            ))
            .size(10.5)
            .color(kit::rgba(p.muted_ink)),
        ]
        .spacing(2);

        if let Some(note) = spec.note {
            item_col = item_col.push(text(note).size(10.0).color(kit::rgba(p.accent)));
        }

        let mut row_inner = row![self.view_domain_icon(spec.domain), item_col]
            .spacing(9)
            .align_y(Alignment::Center);

        if let Some(label) = spec.badge {
            let pill = container(
                text(label)
                    .size(10.0)
                    .wrapping(text::Wrapping::None)
                    .color(kit::rgba(p.accent)),
            )
            .padding([2, 6])
            .style(move |_| kit::rounded_surface(p.selection, 4.0.into()));
            row_inner = row_inner.push(space::horizontal()).push(pill);
        }

        button(row_inner)
            .width(Length::Fill)
            .padding([5, 8])
            .style(move |_, status| kit::nav_item_style(selected, status, p))
            .on_press(Message::AcceptAutocompleteIndex(item_idx))
            .into()
    }

    pub(super) fn view_kill_ring_picker<'a>(
        &'a self,
        picker: &'a KillRingPickerState,
    ) -> Element<'a, Message> {
        let p = self.settings.theme.palette();
        let matches = self
            .workspace
            .active_tab_of(picker.pane_id)
            .and_then(|t| self.tab_models.get(&t.tab_id))
            .map(|tab| tab.session.kill_ring.fuzzy_search(&picker.query))
            .unwrap_or_default();

        let first_pick = matches.first().map(|m| m.index);
        let mut input = kit::text_field(
            "Fuzzy search Emacs kill ring...",
            &picker.query,
            Message::KillRingQueryChanged,
            p,
        )
        .id(Id::new("kill-ring-search"))
        .size(13.0)
        .padding(8);
        if let Some(idx) = first_pick {
            input = input.on_submit(Message::KillRingPick(idx));
        }

        let mut list = column![].spacing(4);
        if matches.is_empty() {
            list = list.push(
                text("Kill ring is empty or has no matches.")
                    .size(12.0)
                    .color(kit::rgba(p.muted_ink)),
            );
        } else {
            for m in matches.into_iter().take(12) {
                let preview = truncate(&m.text.replace('\n', " ↵ "), 82);
                let btn = button(
                    row![
                        text(format!("#{}", m.index + 1))
                            .size(11.0)
                            .color(kit::rgba(p.accent)),
                        text(preview).size(12.5).color(kit::rgba(p.ink)),
                    ]
                    .spacing(8),
                )
                .width(Length::Fill)
                .padding([6, 8])
                .style(move |_, status| kit::menu_row_style(status, p))
                .on_press(Message::KillRingPick(m.index));
                list = list.push(btn);
            }
        }

        let resp = self.responsive_metrics();
        let card_w = resp.clamp_popover_width(540.0);
        let pad = if resp.is_phone_width() || resp.is_short_height() {
            10
        } else {
            14
        };
        let list_h = (resp.window_size.height - 150.0).clamp(80.0, 280.0);
        let heading = if resp.is_phone_width() {
            "Emacs Kill Ring"
        } else {
            "Emacs Kill Ring (C-c y / M-y)"
        };

        let modal = container(
            column![
                row![
                    text(heading).size(13.0).color(kit::rgba(p.accent)),
                    space::horizontal(),
                    kit::subtle_button("Close", Message::CloseKillRingPicker, p),
                ]
                .align_y(Alignment::Center),
                input,
                kit::hairline_h(p.border),
                scrollable(list).height(Length::Fixed(list_h)),
            ]
            .spacing(8),
        )
        .id(Id::new(super::KILL_RING_MODAL_ID))
        .width(Length::Fixed(card_w))
        .padding(pad)
        .style(move |_| kit::elevated_popover_surface(p));

        crate::motion_widgets::modal_dialog_animated(
            modal,
            self.window_outer_radius(),
            0.28,
            self.motion.modal_appear.value(),
            Message::CloseKillRingPicker,
        )
    }
}

fn context_spell_fix_button<'a>(
    label: String,
    action_tag: &'static str,
    hit: &'a super::ContextSpellHit,
    replacement: String,
    p: crate::theme::ThemePalette,
) -> Element<'a, Message> {
    button(
        row![
            text(label).size(12.0).color(kit::rgba(p.accent)),
            space::horizontal(),
            text(action_tag).size(10.0).color(kit::rgba(p.muted_ink)),
        ]
        .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .padding([5, 10])
    .style(move |_, status| kit::menu_row_style(status, p))
    .on_press(Message::ApplySpellSuggestion {
        block: hit.block,
        raw_range: hit.raw_range.clone(),
        word: hit.word.clone(),
        replacement,
    })
    .into()
}

fn push_context_spell_hit_items<'a>(
    mut items: iced::widget::Column<'a, Message>,
    hit: &'a super::ContextSpellHit,
    p: crate::theme::ThemePalette,
) -> iced::widget::Column<'a, Message> {
    if let SpellIssueKind::ScriptLint(lint) = hit.kind {
        let warn_accent = p.callout_colors(CalloutKind::Warning).accent;
        items = items.push(
            container(text(lint.label()).size(11.0).color(kit::rgba(warn_accent))).padding([4, 10]),
        );
        if hit.suggestions.is_empty() {
            items = items.push(
                container(
                    text(lint.description())
                        .size(11.0)
                        .color(kit::rgba(p.muted_ink)),
                )
                .padding([2, 10]),
            );
        } else {
            for sugg in &hit.suggestions {
                let label = match lint {
                    ScriptLintKind::ConsecutiveSpaces => "Fix spacing".to_owned(),
                    ScriptLintKind::SpeakerCasingDrift => {
                        format!("Fix speaker cue ({})", truncate(sugg, 18))
                    }
                    _ => truncate(sugg, 22),
                };
                items = items.push(context_spell_fix_button(label, "Fix", hit, sugg.clone(), p));
            }
        }
        return items.push(kit::hairline_h(p.border));
    }

    if hit.suggestions.is_empty() {
        items = items.push(
            container(
                text("No spelling suggestions")
                    .size(11.5)
                    .color(kit::rgba(p.muted_ink)),
            )
            .padding([4, 10]),
        );
    } else {
        for sugg in &hit.suggestions {
            items = items.push(context_spell_fix_button(
                sugg.clone(),
                "Replace",
                hit,
                sugg.clone(),
                p,
            ));
        }
    }
    let add_btn = button(
        text(format!("Add \"{}\" to dictionary", truncate(&hit.word, 18)))
            .size(11.5)
            .color(kit::rgba(p.ink)),
    )
    .width(Length::Fill)
    .padding([5, 10])
    .style(move |_, status| kit::menu_row_style(status, p))
    .on_press(Message::AddWordToDictionary(hit.word.clone()));
    let ignore_btn = button(
        text("Ignore in session")
            .size(11.5)
            .color(kit::rgba(p.muted_ink)),
    )
    .width(Length::Fill)
    .padding([5, 10])
    .style(move |_, status| kit::menu_row_style(status, p))
    .on_press(Message::IgnoreWordInSession(hit.word.clone()));

    items
        .push(kit::hairline_h(p.border))
        .push(add_btn)
        .push(ignore_btn)
        .push(kit::hairline_h(p.border))
}
