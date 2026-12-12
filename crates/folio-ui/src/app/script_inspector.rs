//! Data-driven Right Drawer Script Inspector (`Cast` and `Locations`) and centered
//! `Change Character Name` modal workflow with opt-in `Action` mention review.

use super::focus_filter::speaker_at_block;
use super::widgets::truncate;
use super::{ActiveOverlay, FolioApp, Message, RightDrawer};
use crate::kit::{self, SegmentOption};
use crate::render_list::FocusFilter;
use crate::workspace::DocId;
use folio_core::{
    CharacterStats, EditOrigin, EntityRenameMatch, LocationStats, canonical_character_name,
    find_entity_prose_mentions, plan_entity_rename,
};
use iced::widget::{Id, button, column, container, row, scrollable, space, text};
use iced::{Alignment, Element, Length, Padding, Task};
use std::collections::{HashMap, HashSet};

/// Stable semantic widget ID for the data-driven right-sidebar Script tab.
pub const RIGHT_TAB_SCRIPT_ID: &str = "right-tab-script";
/// Stable semantic widget ID for the Cast segmented control option.
pub const SCRIPT_SUBTAB_CAST_ID: &str = "script-inspector-subtab-cast";
/// Stable semantic widget ID for the Locations segmented control option.
pub const SCRIPT_SUBTAB_LOCATIONS_ID: &str = "script-inspector-subtab-locations";
/// Stable semantic widget ID for the centered Change Character Name modal card.
pub const RENAME_CHARACTER_MODAL_ID: &str = "rename-character-modal";
/// Stable semantic widget ID for the character rename text input.
pub const SCRIPT_RENAME_INPUT_ID: &str = "script-rename-input";
/// Stable semantic widget ID for the character rename commit button.
pub const SCRIPT_RENAME_APPLY_ID: &str = "script-rename-apply";
/// Stable semantic widget ID for the character rename cancel button.
pub const SCRIPT_RENAME_CANCEL_ID: &str = "script-rename-cancel";
/// Stable semantic widget ID for the Select all Action mentions button.
pub const SCRIPT_RENAME_SELECT_ALL_ID: &str = "script-rename-select-all";
/// Stable semantic widget ID for the Clear Action mentions button.
pub const SCRIPT_RENAME_CLEAR_ALL_ID: &str = "script-rename-clear-all";

/// Upper cap on rendered rows per Script Inspector list so huge casts stay O(viewport)-fast.
const MAX_RENDERED_ROSTER_ROWS: usize = 200;

/// Active sub-view inside the right-sidebar Script Inspector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScriptInspectorTab {
    #[default]
    Cast,
    Locations,
}

/// Typed actions routed to the Script Inspector owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScriptInspectorAction {
    SetSubtab(ScriptInspectorTab),
    OpenRename(String),
    OpenRenameForCaret,
    RenameInputChanged(String),
    ToggleActionMention(usize),
    SelectAllActionMentions,
    ClearActionMentions,
    ApplyRename,
    CancelRename,
    CycleLocation(String),
}

/// One deduplicated `Action` block entry in the opt-in semantic rename review list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ActionMentionRow {
    pub(super) block_idx: usize,
    pub(super) match_count: usize,
    pub(super) snippet: String,
}

/// Ephemeral modal state while centered `Change Character Name` is open in `ActiveOverlay`.
#[derive(Debug, Clone)]
pub struct RenameCharacterModalState {
    pub(super) doc_id: DocId,
    pub(super) old_canonical: String,
    pub(super) cue_count: usize,
    pub(super) new_name: String,
    pub(super) action_rows: Vec<ActionMentionRow>,
    pub(super) selected_action_blocks: HashSet<usize>,
}

/// Ephemeral UI state owned by the data-driven Script Inspector drawer.
#[derive(Default)]
pub(crate) struct ScriptInspectorState {
    pub(super) subtab: ScriptInspectorTab,
    pub(super) location_cycle: HashMap<(DocId, String), usize>,
    pub(super) selected_entity: Option<String>,
}

fn group_action_mentions_by_block(matches: Vec<EntityRenameMatch>) -> Vec<ActionMentionRow> {
    let mut rows: Vec<ActionMentionRow> = Vec::new();
    for m in matches {
        if let Some(last) = rows.last_mut()
            && last.block_idx == m.block_idx
        {
            last.match_count += 1;
        } else {
            rows.push(ActionMentionRow {
                block_idx: m.block_idx,
                match_count: 1,
                snippet: m.snippet,
            });
        }
    }
    rows
}

fn format_location_counts(loc: &LocationStats) -> String {
    match (loc.int_count, loc.ext_count) {
        (i, 0) => format!("{i} INT"),
        (0, e) => format!("{e} EXT"),
        (i, e) => format!("{i} INT · {e} EXT"),
    }
}

fn format_cast_stats(ch: &CharacterStats) -> String {
    let l_unit = if ch.line_count == 1 { "line" } else { "lines" };
    let w_unit = if ch.word_count == 1 { "word" } else { "words" };
    let s_unit = if ch.scene_count == 1 {
        "scene"
    } else {
        "scenes"
    };
    format!(
        "{} {l_unit} · {} {w_unit} · {} {s_unit}",
        ch.line_count, ch.word_count, ch.scene_count
    )
}

impl FolioApp {
    /// Returns the currently selected entity name in the Right Inspector, if any.
    pub fn selected_inspector_entity(&self) -> Option<&str> {
        self.script_inspector.selected_entity.as_deref()
    }

    /// Selects `entity_name` and opens the Right Inspector when the user clicks an unfocused
    /// `[[Entity]]` span on the document canvas.
    pub(super) fn inspect_entity_from_canvas(
        &mut self,
        pane_id: crate::workspace::PaneId,
        entity_name: &str,
    ) -> Task<Message> {
        self.hover.link = None;
        if let Some(tab_id) = self.workspace.active_tab_of(pane_id).map(|t| t.tab_id)
            && let Some(tab) = self.tab_models.get_mut(&tab_id)
        {
            tab.hovered_link = None;
        }
        let resolved = self
            .services
            .entity_cache
            .snapshot()
            .find_entity(entity_name)
            .map_or_else(|| entity_name.trim().to_owned(), |e| e.canonical_name.clone());
        if resolved.is_empty() {
            return Task::none();
        }
        self.script_inspector.selected_entity = Some(resolved);
        self.settings.panels.right_panel_open = true;
        self.settings.right_drawer_tab = RightDrawer::Script;
        self.persist_settings();
        Task::none()
    }

    /// Returns `true` when the centered Change Character Name modal is open.
    pub fn is_rename_character_modal_open(&self) -> bool {
        self.overlay.is_rename_character()
    }

    /// Returns `true` in `O(1)` when the active document contains at least one screenplay block.
    pub(super) fn active_doc_has_script_blocks(&self) -> bool {
        self.active_document()
            .is_some_and(|open| open.doc.read(|doc| doc.script_block_count() > 0))
    }

    pub(super) fn clear_script_inspector_transient(&mut self) {
        self.overlay.close_rename_character();
    }

    pub(super) fn toggle_script_inspector_from_palette(&mut self) -> Task<Message> {
        if !self.active_doc_has_script_blocks() {
            self.status_toast =
                "Script Inspector appears when the document contains screenplay blocks".into();
            return self.focus_editor();
        }
        if self.settings.panels.right_panel_open
            && self.settings.right_drawer_tab == RightDrawer::Script
        {
            return self.update(Message::ToggleRightPanel);
        }
        self.update(Message::SelectRightDrawer(RightDrawer::Script))
    }

    pub(super) fn update_script_inspector(
        &mut self,
        action: ScriptInspectorAction,
    ) -> Task<Message> {
        match action {
            ScriptInspectorAction::SetSubtab(tab) => {
                self.script_inspector.subtab = tab;
                Task::none()
            }
            ScriptInspectorAction::OpenRename(canonical) => {
                self.open_character_rename(&canonical)
            }
            ScriptInspectorAction::OpenRenameForCaret => self.open_character_rename_for_caret(),
            ScriptInspectorAction::RenameInputChanged(value) => {
                if let Some(ren) = self.overlay.as_rename_character_mut() {
                    ren.new_name = value;
                }
                Task::none()
            }
            ScriptInspectorAction::ToggleActionMention(block_idx) => {
                if let Some(ren) = self.overlay.as_rename_character_mut()
                    && !ren.selected_action_blocks.remove(&block_idx)
                {
                    ren.selected_action_blocks.insert(block_idx);
                }
                Task::none()
            }
            ScriptInspectorAction::SelectAllActionMentions => {
                if let Some(ren) = self.overlay.as_rename_character_mut() {
                    ren.selected_action_blocks =
                        ren.action_rows.iter().map(|r| r.block_idx).collect();
                }
                Task::none()
            }
            ScriptInspectorAction::ClearActionMentions => {
                if let Some(ren) = self.overlay.as_rename_character_mut() {
                    ren.selected_action_blocks.clear();
                }
                Task::none()
            }
            ScriptInspectorAction::ApplyRename => self.apply_character_rename(),
            ScriptInspectorAction::CancelRename => {
                self.overlay.close_rename_character();
                self.focus_editor()
            }
            ScriptInspectorAction::CycleLocation(loc_name) => {
                self.cycle_to_script_location(&loc_name)
            }
        }
    }

    fn open_character_rename_for_caret(&mut self) -> Task<Message> {
        if !self.active_doc_has_script_blocks() {
            self.status_toast = "No screenplay blocks in this document".into();
            return self.focus_editor();
        }

        let detected = self.active_tab_model().and_then(|tab| {
            let cur_block = tab.session.cursor.block;
            tab.doc.read(|doc| speaker_at_block(doc, cur_block))
        });
        if let Some(canonical) = detected {
            return self.open_character_rename(&canonical);
        }
        let first_char = self
            .services
            .entity_cache
            .snapshot()
            .characters
            .first()
            .map(|c| c.canonical_name.clone());
        if let Some(canonical) = first_char {
            return self.open_character_rename(&canonical);
        }
        self.status_toast = "No characters indexed yet".into();
        self.focus_editor()
    }

    fn open_character_rename(&mut self, canonical_name: &str) -> Task<Message> {
        let Some(doc_id) = self.active_doc_id() else {
            return Task::none();
        };
        let Some(open) = self.documents.get(&doc_id) else {
            return Task::none();
        };
        let (canonical, _) = canonical_character_name(canonical_name);
        if canonical.is_empty() {
            return Task::none();
        }
        let doc_snap = open.doc.snapshot();
        let script_snap = self.services.entity_cache.snapshot();
        let cue_count = script_snap
            .characters
            .binary_search_by(|c| c.canonical_name.as_str().cmp(canonical.as_str()))
            .ok()
            .map_or(0, |i| script_snap.characters[i].character_block_indices.len());
        let mentions = find_entity_prose_mentions(&doc_snap, &canonical);
        let action_rows = group_action_mentions_by_block(mentions);

        self.open_overlay(ActiveOverlay::RenameCharacter(Box::new(
            RenameCharacterModalState {
                doc_id,
                old_canonical: canonical,
                cue_count,
                new_name: String::new(),
                action_rows,
                selected_action_blocks: HashSet::new(),
            },
        )));
        self.focus_chrome_input(SCRIPT_RENAME_INPUT_ID)
    }

    fn apply_character_rename(&mut self) -> Task<Message> {
        let Some(current) = self.overlay.as_rename_character() else {
            return Task::none();
        };
        if current.new_name.trim().is_empty() {
            self.status_toast = "Enter a new character name".into();
            return Task::none();
        }
        let Some(rename) = self.overlay.take_rename_character() else {
            return Task::none();
        };
        let Some(doc_id) = self.active_doc_id() else {
            return Task::none();
        };
        if rename.doc_id != doc_id {
            return Task::none();
        }
        let trimmed_new = rename.new_name.trim();
        let (new_canon, _) = canonical_character_name(trimmed_new);
        let Some(tab) = self.active_tab_model_mut() else {
            return Task::none();
        };
        let doc_handle = tab.doc.clone();
        let snap = doc_handle.snapshot();
        let plan = plan_entity_rename(
            &snap,
            &rename.old_canonical,
            trimmed_new,
            &rename.selected_action_blocks,
        );
        let edit_count = plan.text_replacements.len();
        if edit_count == 0 && plan.metadata_updated.is_none() {
            self.status_toast = format!("No matching cues found for {}", rename.old_canonical);
            return self.focus_editor();
        }

        doc_handle.edit(EditOrigin::User, |doc| {
            let out = doc.apply_text_replacements_and_upsert_metadata(
                &plan.text_replacements,
                plan.metadata_updated,
                tab.session.cursor,
            );
            tab.session.cursor = out.new_cursor;
            tab.session.clear_selection();
            tab.session.reset_kill_yank_chain();
            tab.active_word_ghost = None;
        });

        self.mark_document_dirty(doc_id);
        self.status_toast = format!(
            "Renamed {} to {} ({edit_count} edits)",
            rename.old_canonical, new_canon
        );
        self.focus_editor()
    }

    fn cycle_to_script_location(&mut self, loc_name: &str) -> Task<Message> {
        let Some(doc_id) = self.active_doc_id() else {
            return Task::none();
        };
        let snap = self.services.entity_cache.snapshot();
        let Some(loc) = snap
            .locations
            .binary_search_by(|l| l.name.as_str().cmp(loc_name))
            .ok()
            .map(|i| &snap.locations[i])
        else {
            return Task::none();
        };
        if loc.scene_indices.is_empty() {
            return Task::none();
        }
        let cur_block = self
            .active_tab_model()
            .map(|t| t.session.cursor.block);
        let entry = self
            .script_inspector
            .location_cycle
            .entry((doc_id, loc.name.clone()))
            .or_insert(0);
        let len = loc.scene_indices.len();
        let mut idx = *entry % len;
        if cur_block == Some(loc.scene_indices[idx]) && len > 1 {
            idx = (idx + 1) % len;
        }
        let target_block = loc.scene_indices[idx];
        *entry = (idx + 1) % len;
        self.update(Message::JumpToBlock(target_block))
    }

    pub(super) fn view_script_inspector_drawer(&self) -> Element<'_, Message> {
        let p = self.settings.theme.palette();
        let Some(doc_id) = self.active_doc_id() else {
            return text("No active document")
                .size(12.0)
                .color(kit::rgba(p.muted_ink))
                .into();
        };

        let subtabs = kit::segmented_control(
            [
                SegmentOption {
                    label: "Cast",
                    active: self.script_inspector.subtab == ScriptInspectorTab::Cast,
                    on_press: Message::ScriptInspector(ScriptInspectorAction::SetSubtab(
                        ScriptInspectorTab::Cast,
                    )),
                    id: Some(SCRIPT_SUBTAB_CAST_ID),
                },
                SegmentOption {
                    label: "Locations",
                    active: self.script_inspector.subtab == ScriptInspectorTab::Locations,
                    on_press: Message::ScriptInspector(ScriptInspectorAction::SetSubtab(
                        ScriptInspectorTab::Locations,
                    )),
                    id: Some(SCRIPT_SUBTAB_LOCATIONS_ID),
                },
            ],
            true,
            p,
        );

        let snap = self.services.entity_cache.snapshot();
        let body: Element<'_, Message> = if snap.doc_id != doc_id.0 && snap.is_empty() {
            text("Indexing screenplay...")
                .size(12.0)
                .color(kit::rgba(p.muted_ink))
                .into()
        } else {
            match self.script_inspector.subtab {
                ScriptInspectorTab::Cast => self.view_script_cast_list(&snap.characters),
                ScriptInspectorTab::Locations => self.view_script_locations_list(&snap.locations),
            }
        };

        column![subtabs, kit::hairline_h(p.border), body]
            .spacing(8)
            .height(Length::Fill)
            .into()
    }

    fn view_script_cast_list<'a>(&'a self, characters: &[CharacterStats]) -> Element<'a, Message> {
        let p = self.settings.theme.palette();
        if characters.is_empty() {
            return text("No speaking characters yet. Type a Character cue to populate the cast.")
                .size(12.0)
                .color(kit::rgba(p.muted_ink))
                .into();
        }

        let active_speaker = self.active_tab_model().and_then(|t| match &t.focus_filter {
            FocusFilter::Speaker { canonical_name } => Some(canonical_name.as_str()),
            _ => None,
        });

        let shown = characters.len().min(MAX_RENDERED_ROSTER_ROWS);
        let mut list = column![].spacing(2);
        for (idx, ch) in characters.iter().take(shown).enumerate() {
            let is_focused = active_speaker == Some(ch.canonical_name.as_str());
            let name_col = if is_focused { p.accent } else { p.ink };
            let focus_btn = button(
                column![
                    text(truncate(&ch.canonical_name, 26))
                        .size(12.5)
                        .color(kit::rgba(name_col)),
                    text(format_cast_stats(ch))
                        .size(10.5)
                        .color(kit::rgba(p.muted_ink)),
                ]
                .spacing(2),
            )
            .width(Length::Fill)
            .padding([6, 6])
            .style(move |_, status| kit::nav_item_style(is_focused, status, p))
            .on_press(Message::SetFocusFilter(FocusFilter::Speaker {
                canonical_name: ch.canonical_name.clone(),
            }));

            let rename_btn = kit::subtle_button(
                "Rename",
                Message::ScriptInspector(ScriptInspectorAction::OpenRename(
                    ch.canonical_name.clone(),
                )),
                p,
            );

            let row_item = row![
                container(focus_btn)
                    .id(Id::from(format!("script-cast-row-{idx}")))
                    .width(Length::Fill),
                container(rename_btn).id(Id::from(format!("script-cast-rename-{idx}"))),
            ]
            .spacing(6)
            .align_y(Alignment::Center)
            .padding(Padding {
                top: 2.0,
                right: 10.0,
                bottom: 2.0,
                left: 0.0,
            });
            list = list.push(row_item);
            if idx + 1 < shown {
                list = list.push(kit::faint_seam_h(p));
            }
        }
        if characters.len() > shown {
            list = list.push(
                text(format!(
                    "Showing first {shown} of {} characters",
                    characters.len()
                ))
                .size(10.5)
                .color(kit::rgba(p.muted_ink)),
            );
        }

        scrollable(list).height(Length::Fill).into()
    }

    pub(super) fn view_rename_character_modal<'a>(
        &'a self,
        ren: &'a RenameCharacterModalState,
    ) -> Element<'a, Message> {
        let p = self.settings.theme.palette();
        let cue_unit = if ren.cue_count == 1 { "cue" } else { "cues" };
        let subtitle = format!(
            "Renaming {} across {} character {cue_unit} (extensions like (V.O.) are preserved)",
            ren.old_canonical, ren.cue_count
        );

        let header = row![
            column![
                text("Change Character Name")
                    .size(15.0)
                    .color(kit::rgba(p.ink)),
                text(subtitle).size(11.0).color(kit::rgba(p.muted_ink)),
            ]
            .spacing(3)
            .width(Length::Fill),
            kit::subtle_button(
                "×",
                Message::ScriptInspector(ScriptInspectorAction::CancelRename),
                p,
            ),
        ]
        .spacing(8)
        .align_y(Alignment::Start);

        let name_field = kit::labeled_field(
            "New character name",
            kit::text_field(
                "Enter new character name…",
                &ren.new_name,
                |v| Message::ScriptInspector(ScriptInspectorAction::RenameInputChanged(v)),
                p,
            )
            .id(Id::new(SCRIPT_RENAME_INPUT_ID))
            .on_submit(Message::ScriptInspector(ScriptInspectorAction::ApplyRename)),
            p,
        );

        let checked_actions = ren.selected_action_blocks.len();
        let footer_summary = if checked_actions == 0 {
            format!("{} character {cue_unit}", ren.cue_count)
        } else {
            let a_unit = if checked_actions == 1 {
                "Action block"
            } else {
                "Action blocks"
            };
            format!(
                "{} character {cue_unit} + {checked_actions} {a_unit}",
                ren.cue_count
            )
        };

        let footer = row![
            text(footer_summary).size(11.0).color(kit::rgba(p.muted_ink)),
            space::horizontal(),
            kit::with_id(
                SCRIPT_RENAME_CANCEL_ID,
                kit::secondary_button(
                    "Cancel",
                    Message::ScriptInspector(ScriptInspectorAction::CancelRename),
                    p,
                ),
            ),
            kit::with_id(
                SCRIPT_RENAME_APPLY_ID,
                kit::primary_button(
                    "Apply Rename",
                    Message::ScriptInspector(ScriptInspectorAction::ApplyRename),
                    p,
                ),
            ),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        let body = column![
            header,
            kit::hairline_h(p.border),
            name_field,
            self.view_rename_action_mentions(ren),
            kit::hairline_h(p.border),
            footer,
        ]
        .spacing(12);

        let card = container(body)
            .id(Id::new(RENAME_CHARACTER_MODAL_ID))
            .width(Length::Fixed(480.0))
            .padding(20)
            .style(move |_| kit::elevated_popover_surface(p));

        kit::modal_dialog(
            card,
            self.window_outer_radius(),
            0.24,
            Message::ScriptInspector(ScriptInspectorAction::CancelRename),
        )
    }

    fn view_rename_action_mentions<'a>(
        &'a self,
        ren: &'a RenameCharacterModalState,
    ) -> Element<'a, Message> {
        let p = self.settings.theme.palette();
        if ren.action_rows.is_empty() {
            return text("No matching mentions found in Action blocks.")
                .size(11.5)
                .color(kit::rgba(p.muted_ink))
                .into();
        }

        let mut header = row![
            text(format!(
                "Action mentions ({}, opt-in only)",
                ren.action_rows.len()
            ))
            .size(11.5)
            .color(kit::rgba(p.muted_ink)),
            space::horizontal(),
        ]
        .spacing(6)
        .align_y(Alignment::Center);

        if ren.action_rows.len() > 1 {
            header = header
                .push(kit::with_id(
                    SCRIPT_RENAME_SELECT_ALL_ID,
                    kit::subtle_button(
                        "Select all",
                        Message::ScriptInspector(ScriptInspectorAction::SelectAllActionMentions),
                        p,
                    ),
                ))
                .push(kit::with_id(
                    SCRIPT_RENAME_CLEAR_ALL_ID,
                    kit::subtle_button(
                        "Clear",
                        Message::ScriptInspector(ScriptInspectorAction::ClearActionMentions),
                        p,
                    ),
                ));
        }

        let mut mentions_col = column![].spacing(6);
        for row_m in ren.action_rows.iter().take(120) {
            let checked = ren.selected_action_blocks.contains(&row_m.block_idx);
            let blk_num = row_m.block_idx + 1;
            let meta = if row_m.match_count > 1 {
                format!("Block {blk_num} · {}×", row_m.match_count)
            } else {
                format!("Block {blk_num}")
            };
            let label = format!("{}  ({meta})", truncate(&row_m.snippet, 54));
            let blk_idx = row_m.block_idx;
            let cb = kit::checkbox_option(
                checked,
                label,
                move |_| {
                    Message::ScriptInspector(ScriptInspectorAction::ToggleActionMention(blk_idx))
                },
                p,
            );
            mentions_col = mentions_col.push(
                container(cb)
                    .id(Id::from(format!("script-rename-action-{blk_idx}")))
                    .padding(Padding {
                        top: 2.0,
                        right: 10.0,
                        bottom: 2.0,
                        left: 2.0,
                    }),
            );
        }

        let list_h = ((ren.action_rows.len() as f32) * 32.0).clamp(52.0, 210.0);
        let list_box = container(scrollable(mentions_col).height(Length::Fixed(list_h)))
            .width(Length::Fill)
            .padding([8, 8])
            .style(move |_| kit::tinted_band_surface(p));

        column![header, list_box].spacing(6).into()
    }

    fn view_script_locations_list<'a>(
        &'a self,
        locations: &[LocationStats],
    ) -> Element<'a, Message> {
        let p = self.settings.theme.palette();
        if locations.is_empty() {
            return text("No scene locations yet. Type INT. or EXT. to add a Scene Heading.")
                .size(12.0)
                .color(kit::rgba(p.muted_ink))
                .into();
        }
        let shown = locations.len().min(MAX_RENDERED_ROSTER_ROWS);
        let mut list = column![].spacing(2);
        for (idx, loc) in locations.iter().take(shown).enumerate() {
            let s_count = loc.scene_indices.len();
            let s_unit = if s_count == 1 { "scene" } else { "scenes" };
            let meta = format!("{} · {s_count} {s_unit}", format_location_counts(loc));
            let row_btn = button(
                column![
                    text(truncate(&loc.name, 34))
                        .size(12.5)
                        .color(kit::rgba(p.ink)),
                    text(meta).size(10.5).color(kit::rgba(p.muted_ink)),
                ]
                .spacing(2),
            )
            .width(Length::Fill)
            .padding([6, 6])
            .style(move |_, status| kit::menu_row_style(status, p))
            .on_press(Message::ScriptInspector(
                ScriptInspectorAction::CycleLocation(loc.name.clone()),
            ));

            list = list.push(
                container(row_btn)
                    .id(Id::from(format!("script-location-row-{idx}")))
                    .padding(Padding {
                        top: 2.0,
                        right: 10.0,
                        bottom: 2.0,
                        left: 0.0,
                    })
                    .width(Length::Fill),
            );
            if idx + 1 < shown {
                list = list.push(kit::faint_seam_h(p));
            }
        }
        if locations.len() > shown {
            list = list.push(
                text(format!(
                    "Showing first {shown} of {} locations",
                    locations.len()
                ))
                .size(10.5)
                .color(kit::rgba(p.muted_ink)),
            );
        }

        scrollable(list).height(Length::Fill).into()
    }
}
