//! `/query` slash command: a caret-anchored popup that turns the current block into another
//! block type.
//!
//! The popup is one more payload of the unified caret-anchored autocomplete in
//! `script_autocomplete`, so it shares that module's key routing, positioning, dismissal and
//! rendering. This module owns what is specific to slash commands: the ranked candidates, the
//! accept path and the memo that keeps a dismissed popup closed.

use super::overlays::{BlockGridSpec, push_grouped_block_grid};
use super::script_autocomplete::{
    AUTOCOMPLETE_POPUP_ID, AutocompletePayload, AutocompleteState, AutocompleteTrigger,
    autocomplete_header, autocomplete_shell, replace_autocomplete_trigger_text,
};
use super::{ActiveOverlay, FolioApp, Message};
use crate::block_picker::{
    BLOCK_PICKER_MAX_RESULTS, BlockPickerGridEntry, build_default_picker_grid, group_trigger_id,
    rank_block_types,
};
use crate::kit;
use crate::popover_dropdown::open_popover_dropdown;
use crate::workspace::PaneId;
use folio_core::BlockType;
use folio_typo::Rect;
use iced::widget::{Id, container};
use iced::{Element, Length, Task};

/// The `/query` text of a popup that the user closed with Escape.
///
/// While the live `/query` text of the same block still starts with `text`, the user is typing
/// on in the same trigger run, so the popup stays closed. Any other trigger state forgets the memo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SlashDismissal {
    pane_id: PaneId,
    block_idx: usize,
    text: String,
}

impl SlashDismissal {
    fn covers(&self, pane_id: PaneId, block_idx: usize, text: &str) -> bool {
        self.pane_id == pane_id && self.block_idx == block_idx && text.starts_with(&self.text)
    }
}

impl FolioApp {
    /// Block types the slash command offers for `query`, best match first.
    ///
    /// Candidates are the pane's `Turn into` types without the block's current type. A block
    /// inside a transclusion offers nothing, because it cannot be converted.
    fn slash_candidates(&self, pane_id: PaneId, block_idx: usize, query: &str) -> Vec<BlockType> {
        let current = self
            .workspace
            .active_tab_of(pane_id)
            .and_then(|entry| self.tab_models.get(&entry.tab_id))
            .and_then(|tab| {
                tab.doc.read(|doc| {
                    (block_idx < doc.block_count())
                        .then(|| doc.block(block_idx))
                        .and_then(|b| b.transclusion_id.is_none().then(|| b.data.block_type()))
                })
            });
        let Some(current) = current else {
            return Vec::new();
        };
        let candidates: Vec<BlockType> = self
            .convertible_block_types_for_pane(pane_id)
            .into_iter()
            .filter(|&bt| bt != current)
            .collect();
        if query.trim().is_empty() {
            return candidates;
        }
        let mut ranked = rank_block_types(
            &candidates,
            query,
            &self.settings.block_type_usage,
            self.palette_now_secs(),
        );
        ranked.truncate(BLOCK_PICKER_MAX_RESULTS);
        ranked
    }

    pub(super) fn open_or_update_slash_autocomplete(
        &mut self,
        pane_id: PaneId,
        trigger: AutocompleteTrigger,
        caret_rect: Rect,
    ) -> Task<Message> {
        let AutocompleteTrigger::Slash {
            block_idx, query, ..
        } = &trigger
        else {
            return Task::none();
        };
        let (block_idx, query) = (*block_idx, query.clone());
        let run_text = format!("/{query}");
        if self
            .input
            .slash_dismissal
            .as_ref()
            .is_some_and(|d| d.covers(pane_id, block_idx, &run_text))
        {
            self.overlay.close_autocomplete();
            return Task::none();
        }
        self.input.slash_dismissal = None;

        let candidates = self.slash_candidates(pane_id, block_idx, &query);
        if candidates.is_empty() {
            self.overlay.close_autocomplete();
            return Task::none();
        }
        let item_count = if query.trim().is_empty() {
            build_default_picker_grid(&candidates).len()
        } else {
            candidates.len()
        };
        if item_count == 0 {
            self.overlay.close_autocomplete();
            return Task::none();
        }
        let selected = self
            .overlay
            .as_autocomplete()
            .filter(|prev| {
                matches!(&prev.trigger, AutocompleteTrigger::Slash { block_idx: b, query: q, .. }
                    if *b == block_idx && *q == query)
            })
            .map_or(0, |prev| prev.selected.min(item_count - 1));
        self.open_overlay(ActiveOverlay::Autocomplete(Box::new(AutocompleteState {
            pane_id,
            trigger,
            caret_rect,
            payload: AutocompletePayload::BlockTypes { candidates },
            selected,
        })));
        Task::none()
    }

    /// Closes the autocomplete popup on Escape and remembers a slash popup so that typing on in
    /// the same `/query` run does not reopen it.
    pub(super) fn dismiss_autocomplete(&mut self) {
        if let Some(ac) = self.overlay.as_autocomplete()
            && let AutocompleteTrigger::Slash {
                block_idx, query, ..
            } = &ac.trigger
        {
            self.input.slash_dismissal = Some(SlashDismissal {
                pane_id: ac.pane_id,
                block_idx: *block_idx,
                text: format!("/{query}"),
            });
        }
        self.overlay.close_autocomplete();
    }

    /// Forgets a dismissed slash popup because no slash trigger exists at the caret any more.
    pub(super) fn clear_slash_dismissal(&mut self) {
        self.input.slash_dismissal = None;
    }

    /// Deletes the `/query` text and turns the block into the chosen candidate.
    ///
    /// Both steps run in one `SharedDocument::edit`. They are two undo records: one for the
    /// deletion and one for the conversion. `DocumentMetadata` only deletes the text and then
    /// opens the existing confirmation popup.
    pub(super) fn accept_slash_autocomplete(
        &mut self,
        ac: AutocompleteState,
        item_idx: usize,
    ) -> Task<Message> {
        let AutocompletePayload::BlockTypes { candidates } = &ac.payload else {
            return Task::none();
        };
        let query_empty = matches!(
            &ac.trigger,
            AutocompleteTrigger::Slash { query, .. } if query.trim().is_empty()
        );
        if query_empty {
            let entries = build_default_picker_grid(candidates);
            let Some(&entry) = entries.get(item_idx) else {
                return Task::none();
            };
            return match entry {
                BlockPickerGridEntry::Single(bt) => self.apply_slash_block_type(ac, bt),
                BlockPickerGridEntry::Group(group) => {
                    self.overlay = ActiveOverlay::Autocomplete(Box::new(ac));
                    open_popover_dropdown(Id::new(group_trigger_id(group)))
                }
            };
        }
        let Some(&target) = candidates.get(item_idx) else {
            return Task::none();
        };
        self.apply_slash_block_type(ac, target)
    }

    pub(super) fn accept_slash_block_type(&mut self, target: BlockType) -> Task<Message> {
        let ac = match std::mem::take(&mut self.overlay) {
            ActiveOverlay::Autocomplete(ac)
                if matches!(ac.trigger, AutocompleteTrigger::Slash { .. }) =>
            {
                *ac
            }
            other => {
                self.overlay = other;
                return Task::none();
            }
        };
        self.apply_slash_block_type(ac, target)
    }

    fn apply_slash_block_type(
        &mut self,
        ac: AutocompleteState,
        target: BlockType,
    ) -> Task<Message> {
        let (pane_id, block_idx, trigger) = (ac.pane_id, ac.trigger.block_idx(), &ac.trigger);
        let to_metadata = target == BlockType::DocumentMetadata;
        let edit_task = self.edit_pane_doc_and_refresh(pane_id, |tab, doc| {
            replace_autocomplete_trigger_text(doc, tab, trigger, "");
            tab.active_word_ghost = None;
            if to_metadata {
                return;
            }
            let block = block_idx.min(doc.block_count().saturating_sub(1));
            let cursor = tab.session.cursor;
            tab.session.cursor = match target.script_kind() {
                Some(kind) => doc
                    .convert_script_kind(block, kind, cursor)
                    .map_or(cursor, |out| out.new_cursor),
                None => doc.convert_block_type(block, target, cursor).new_cursor,
            };
        });
        if to_metadata {
            let confirm_task = self.open_convert_to_metadata_confirm(pane_id, block_idx);
            return Task::batch([edit_task, confirm_task]);
        }
        self.record_block_type_choice(target);
        edit_task
    }

    pub(super) fn view_block_type_autocomplete<'a>(
        &'a self,
        ac: &'a AutocompleteState,
    ) -> Element<'a, Message> {
        let AutocompletePayload::BlockTypes { candidates } = &ac.payload else {
            return iced::widget::space::horizontal().into();
        };
        let p = self.settings.theme.palette();
        let resp = self.responsive_metrics();
        let max_h = resp.clamp_popover_height(360.0, 48.0);
        let query_empty = matches!(
            &ac.trigger,
            AutocompleteTrigger::Slash { query, .. } if query.trim().is_empty()
        );
        let mut list = autocomplete_header(ac, p);
        if query_empty {
            let spec = BlockGridSpec {
                selected: ac.selected,
                candidates,
                uniform_type: None,
                on_pick: Message::AcceptSlashBlockType,
            };
            list = push_grouped_block_grid(list, &spec, p);
            return container(iced::widget::scrollable(list).height(Length::Shrink))
                .id(Id::new(AUTOCOMPLETE_POPUP_ID))
                .width(Length::Fixed(
                    resp.clamp_popover_width(kit::BLOCK_PICKER_MAX_WIDTH_PX),
                ))
                .max_height(max_h)
                .padding(8)
                .style(move |_| kit::elevated_popover_surface(p))
                .into();
        }
        for (idx, &bt) in candidates.iter().enumerate() {
            let row = super::overlays::view_block_picker_button(
                bt,
                idx == ac.selected,
                Message::AcceptAutocompleteIndex(idx),
                p,
            );
            list = list.push(
                container(row)
                    .id(Id::from(format!("autocomplete-row-{idx}")))
                    .width(Length::Fill),
            );
        }
        autocomplete_shell(list, resp.clamp_popover_width(300.0), max_h, p)
    }
}
