//! Singleton `DocumentMetadata` adaptive inline interactive form overlay, smart inference
//! from Author Settings / headings / filename / local date, and `text_editor` synchronization.

use super::{FolioApp, Message};
use crate::kit;
use crate::render_list::{
    MetadataCardSections, VisibleMetadataRect, document_metadata_card_height_px,
    resolve_metadata_card_sections,
};
use crate::settings::AuthorProfile;
use crate::workspace::{DocId, PaneId};
use folio_core::{
    BlockData, DocPos, DocumentBuffer, DocumentMetadata, DocumentMetadataField, EditOrigin,
};
use iced::widget::{Id, button, column, container, opaque, row, space, text, text_editor};
use iced::{Alignment, Background, Border, Element, Length, Task};
use std::path::Path;

/// Widget ID for the pinned inline Document Metadata form card.
pub const METADATA_CARD_ID: &str = "document-metadata-card";

/// Widget ID for the `"Refresh inferred"` button inside the Document Metadata card.
pub const METADATA_REFRESH_BUTTON_ID: &str = "metadata-refresh-inferred";

/// Widget ID for the secondary section expand/collapse button inside the Document Metadata card.
pub const METADATA_TOGGLE_SECONDARY_ID: &str = "metadata-toggle-secondary";

pub const METADATA_FIELD_TITLE_ID: &str = "metadata-field-title";
pub const METADATA_FIELD_SUBTITLE_ID: &str = "metadata-field-subtitle";
pub const METADATA_FIELD_AUTHOR_ID: &str = "metadata-field-author";
pub const METADATA_FIELD_CREDIT_ID: &str = "metadata-field-credit";
pub const METADATA_FIELD_DRAFT_ID: &str = "metadata-field-draft";
pub const METADATA_FIELD_CONTACT_ID: &str = "metadata-field-contact";
pub const METADATA_FIELD_AFFILIATION_ID: &str = "metadata-field-affiliation";
pub const METADATA_FIELD_EMAIL_ID: &str = "metadata-field-email";
pub const METADATA_FIELD_ORCID_ID: &str = "metadata-field-orcid";
pub const METADATA_FIELD_WEBSITE_ID: &str = "metadata-field-website";
pub const METADATA_FIELD_DATE_ID: &str = "metadata-field-date";
pub const METADATA_FIELD_KEYWORDS_ID: &str = "metadata-field-keywords";
pub const METADATA_FIELD_ABSTRACT_ID: &str = "metadata-field-abstract";

/// User actions emitted by the inline interactive `DocumentMetadata` form card.
#[derive(Debug, Clone)]
pub enum MetadataAction {
    FieldChanged {
        pane_id: PaneId,
        block_id: u64,
        block_idx: usize,
        field: DocumentMetadataField,
        value: String,
    },
    AbstractAction {
        pane_id: PaneId,
        block_id: u64,
        block_idx: usize,
        action: text_editor::Action,
    },
    ContactAction {
        pane_id: PaneId,
        block_id: u64,
        block_idx: usize,
        action: text_editor::Action,
    },
    RefreshInferred {
        pane_id: PaneId,
        block_id: u64,
        block_idx: usize,
    },
    ToggleSecondarySection {
        pane_id: PaneId,
        doc_id: DocId,
    },
}

/// Synchronized metadata snapshot and multiline `text_editor::Content` caches for the inline card.
pub(super) struct MetadataEditorsCache {
    pub(super) block_id: u64,
    pub(super) block_generation: u64,
    pub(super) meta: DocumentMetadata,
    pub(super) abstract_content: text_editor::Content,
    pub(super) contact_content: text_editor::Content,
}

enum MetadataSyncOutcome {
    UpToDate,
    Removed,
    Updated {
        block_id: u64,
        block_generation: u64,
        meta: Box<DocumentMetadata>,
    },
}

#[derive(Clone, Copy)]
struct MetadataCardTarget {
    pane_id: PaneId,
    block_id: u64,
    block_idx: usize,
    is_focused_pane: bool,
}

impl MetadataCardTarget {
    fn widget_id(self, base: &'static str) -> Id {
        if self.is_focused_pane {
            Id::new(base)
        } else {
            Id::from(format!("{base}-pane-{}", self.pane_id.0))
        }
    }
}

#[derive(Clone, Copy)]
enum MultilineMetadataKind {
    Abstract,
    Contact,
}

/// Returns today's local calendar date formatted as `YYYY-MM-DD`.
pub fn local_today_ymd() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

/// Infers initial [`DocumentMetadata`] values from the document's headings, file path stem,
/// global [`AuthorProfile`] settings, and current `YYYY-MM-DD` date string.
pub fn infer_document_metadata(
    doc: &DocumentBuffer,
    path: Option<&Path>,
    author: &AuthorProfile,
    today_ymd: &str,
) -> DocumentMetadata {
    let title = infer_document_title(doc, path);
    let credit = if doc.script_block_count() > 0 {
        "Written by".to_owned()
    } else {
        String::new()
    };
    DocumentMetadata {
        title,
        subtitle: String::new(),
        author: author.name.trim().to_owned(),
        affiliation: author.affiliation.trim().to_owned(),
        email: author.email.trim().to_owned(),
        orcid: author.orcid.trim().to_owned(),
        website: author.website.trim().to_owned(),
        date: today_ymd.trim().to_owned(),
        abstract_text: String::new(),
        keywords: String::new(),
        credit,
        draft: String::new(),
        contact: String::new(),
        ..DocumentMetadata::default()
    }
}

const TITLE_SCAN_BLOCK_CAP: usize = 4_096;

fn infer_document_title(doc: &DocumentBuffer, path: Option<&Path>) -> String {
    let mut first_any_heading: Option<String> = None;
    let mut remaining_headings = doc.heading_count();
    let scan_end = if remaining_headings > 0 {
        doc.block_count().min(TITLE_SCAN_BLOCK_CAP)
    } else {
        0
    };
    for (idx, block) in doc.iter_blocks(0..scan_end).enumerate() {
        if block.transclusion_id.is_some() {
            continue;
        }
        let BlockData::Heading { level, text } = &block.data else {
            continue;
        };
        remaining_headings = remaining_headings.saturating_sub(1);
        if !folio_core::is_managed_bibliography_heading(doc, idx) {
            let trimmed = text.to_string().trim().to_owned();
            if !trimmed.is_empty() {
                if *level == 1 {
                    return trimmed;
                }
                first_any_heading.get_or_insert(trimmed);
            }
        }
        if remaining_headings == 0 {
            break;
        }
    }
    if let Some(h) = first_any_heading {
        return h;
    }
    path.and_then(|p| p.file_stem())
        .and_then(|s| s.to_str())
        .map(|stem| {
            stem.replace(['-', '_'], " ")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default()
}

impl FolioApp {
    pub(super) fn today_ymd(&self) -> String {
        self.test_hooks
            .today_ymd_override
            .clone()
            .unwrap_or_else(local_today_ymd)
    }

    pub(super) fn infer_metadata_for_doc(
        &self,
        doc: &DocumentBuffer,
        doc_id: DocId,
    ) -> DocumentMetadata {
        let path = self
            .documents
            .get(&doc_id)
            .and_then(|open| open.path.as_deref());
        infer_document_metadata(doc, path, &self.settings.author, &self.today_ymd())
    }

    /// Computes the exact adaptive logical card height for `doc_id`'s singleton metadata block.
    pub(super) fn metadata_card_height_for_doc(&self, doc_id: DocId, doc: &DocumentBuffer) -> f32 {
        let Some(meta) = doc.document_metadata() else {
            return folio_core::DOCUMENT_METADATA_HEIGHT_PX;
        };
        let toggled = self
            .media
            .metadata_secondary_expanded
            .get(&doc_id)
            .copied()
            .unwrap_or(false);
        let sections = resolve_metadata_card_sections(meta, doc.script_block_count() > 0, toggled);
        document_metadata_card_height_px(sections)
    }

    /// Dismisses overlays, then either jumps to the active document's existing singleton
    /// `DocumentMetadata` block or inserts one at index `0` pre-seeded from document and author
    /// settings, scrolling to it and focusing the `Title` field.
    pub(super) fn open_or_insert_document_metadata(&mut self) -> Task<Message> {
        self.dismiss_all_modals_and_popups();
        let pane_id = self.workspace.focused_pane;
        let Some((doc_id, tab_id)) = self.active_tab_ids(pane_id) else {
            return Task::none();
        };
        let Some(open) = self.documents.get(&doc_id) else {
            return Task::none();
        };
        let doc_handle = open.doc.clone();
        let existing_idx = doc_handle.read(DocumentBuffer::metadata_block_index);

        if let Some(meta_idx) = existing_idx {
            if let Some(tab) = self.tab_models.get_mut(&tab_id) {
                doc_handle.read(|doc| {
                    tab.session.cursor = DocPos::new(meta_idx, 0);
                    tab.session.clear_selection();
                    tab.selected_blocks.clear();
                    let top_pad = f64::from(crate::render_list::DOCUMENT_TOP_PADDING_PX);
                    let target_y = (doc.block_y_offset(meta_idx) - top_pad).max(0.0);
                    tab.scroll_y = target_y;
                    tab.visible_metadata = None;
                    tab.images_layout_epoch = tab.images_layout_epoch.wrapping_add(1);
                });
            }
            self.sync_metadata_editors_for_doc(doc_id);
            return self.focus_popup_input_for_pointer(METADATA_FIELD_TITLE_ID);
        }

        let seeded = doc_handle.read(|doc| self.infer_metadata_for_doc(doc, doc_id));
        if let Some(tab) = self.tab_models.get_mut(&tab_id) {
            doc_handle.edit(EditOrigin::User, |doc| {
                let prev_block = tab.session.cursor.block;
                if prev_block < doc.block_count() {
                    doc.commit_transient_edit(prev_block);
                }
                let cur = tab.session.cursor;
                let out = doc.insert_block(0, BlockData::document_metadata(seeded), cur);
                tab.session.cursor = out.new_cursor;
                tab.session.clear_selection();
                tab.session.reset_kill_yank_chain();
                tab.selected_blocks.clear();
                tab.scroll_y = 0.0;
                tab.visible_metadata = None;
                tab.images_layout_epoch = tab.images_layout_epoch.wrapping_add(1);
            });
        }
        self.mark_document_dirty(doc_id);
        self.refresh_active_doc_map();
        self.sync_metadata_editors_for_doc(doc_id);
        self.focus_popup_input_for_pointer(METADATA_FIELD_TITLE_ID)
    }

    /// Opens the cursor-anchored confirmation popup before erasing targeted block(s) into a
    /// singleton `DocumentMetadata` block (no-op if the document already has one).
    pub(super) fn open_convert_to_metadata_confirm(
        &mut self,
        pane_id: PaneId,
        block_idx: usize,
    ) -> Task<Message> {
        if self.pane_has_metadata_block(pane_id) {
            self.overlay.close_block_menu();
            self.clear_active_block_selection();
            self.status_toast = "This document already has a Metadata block".into();
            return self.focus_editor();
        }
        let block_menu_anchor = self
            .overlay
            .as_block_menu()
            .filter(|m| m.pane_id == pane_id)
            .map(|m| (m.x, m.y));
        let (targets, anchor_x, anchor_y) = self
            .workspace
            .active_tab_of(pane_id)
            .and_then(|e| self.tab_models.get(&e.tab_id))
            .map(|tab| {
                let targets = if tab.selected_blocks.len() > 1
                    && tab.selected_blocks.contains(&block_idx)
                {
                    tab.selected_blocks.iter().copied().collect()
                } else {
                    vec![block_idx]
                };
                let target_rect = tab
                    .visible_blocks
                    .iter()
                    .find(|br| br.block_idx == block_idx);
                let (ax, ay) = if let Some((mx, my)) = block_menu_anchor {
                    let center_x = target_rect.map_or(tab.canvas_origin_x + mx + 158.0, |br| {
                        tab.canvas_origin_x + br.x + br.width * 0.5
                    });
                    (
                        center_x,
                        if tab.last_pointer_window_y > 0.0 {
                            tab.last_pointer_window_y
                        } else {
                            tab.canvas_origin_y + my
                        },
                    )
                } else {
                    let caret = tab.current_caret_rect();
                    let center_x = target_rect.map_or(tab.canvas_origin_x + caret.x, |br| {
                        tab.canvas_origin_x + br.x + br.width * 0.5
                    });
                    (center_x, tab.canvas_origin_y + caret.y + caret.height)
                };
                (targets, ax.max(24.0), ay.max(48.0))
            })
            .unwrap_or_else(|| (vec![block_idx], 240.0, 140.0));

        self.open_overlay(super::ActiveOverlay::ConfirmConvertToMetadata(
            super::ConvertToMetadataConfirmState {
                pane_id,
                targets,
                anchor_x,
                anchor_y,
                selected_yes: true,
            },
        ));
        self.input
            .focused_editor_pane
            .store(0, std::sync::atomic::Ordering::Release);
        Task::none()
    }

    pub(super) fn toggle_convert_to_metadata_choice(&mut self) -> Task<Message> {
        if let super::ActiveOverlay::ConfirmConvertToMetadata(state) = &mut self.overlay {
            state.selected_yes = !state.selected_yes;
        }
        Task::none()
    }

    pub(super) fn submit_convert_to_metadata_choice(&mut self) -> Task<Message> {
        match self
            .overlay
            .as_confirm_convert_to_metadata()
            .map(|s| s.selected_yes)
        {
            Some(true) => self.confirm_convert_to_metadata(),
            Some(false) => self.cancel_convert_to_metadata(),
            None => Task::none(),
        }
    }

    pub(super) fn cancel_convert_to_metadata(&mut self) -> Task<Message> {
        if self.overlay.take_confirm_convert_to_metadata().is_some() {
            self.clear_active_block_selection();
            return self.focus_editor();
        }
        Task::none()
    }

    pub(super) fn confirm_convert_to_metadata(&mut self) -> Task<Message> {
        let Some(state) = self.overlay.take_confirm_convert_to_metadata() else {
            return Task::none();
        };
        if self.pane_has_metadata_block(state.pane_id) {
            self.status_toast = "This document already has a Metadata block".into();
            return self.focus_editor();
        }
        let Some((doc_id, tab_id)) = self.active_tab_ids(state.pane_id) else {
            return self.focus_editor();
        };
        let Some(open) = self.documents.get(&doc_id) else {
            return self.focus_editor();
        };
        let doc_handle = open.doc.clone();
        let mut changed = false;
        if let Some(tab) = self.tab_models.get_mut(&tab_id) {
            doc_handle.edit(EditOrigin::User, |doc| {
                let prev_block = tab.session.cursor.block;
                if prev_block < doc.block_count() {
                    doc.commit_transient_edit(prev_block);
                }
                let prev_ver = doc.version();
                let out = doc.replace_blocks_with_metadata(&state.targets, tab.session.cursor);
                if doc.version() != prev_ver {
                    changed = true;
                    tab.session.cursor = out.new_cursor;
                    tab.session.clear_selection();
                    tab.session.reset_kill_yank_chain();
                    tab.selected_blocks.clear();
                    tab.active_word_ghost = None;
                    tab.visible_metadata = None;
                    tab.images_layout_epoch = tab.images_layout_epoch.wrapping_add(1);
                    tab.scroll_caret_into_view(doc);
                }
            });
        }
        if !changed {
            return self.focus_editor();
        }
        self.record_block_type_choice(folio_core::BlockType::DocumentMetadata);
        self.mark_document_dirty(doc_id);
        self.refresh_active_doc_map();
        self.sync_metadata_editors_for_doc(doc_id);
        self.focus_popup_input_for_pointer(METADATA_FIELD_TITLE_ID)
    }

    /// Synchronizes `MetadataEditorsCache` for a single document, checking `(block.id, block.generation)`
    /// inside `open.doc.read(...)` before cloning `DocumentMetadata` or rebuilding editors.
    pub(super) fn sync_metadata_editors_for_doc(&mut self, doc_id: DocId) {
        let Some(open) = self.documents.get(&doc_id) else {
            self.media.metadata_editors.remove(&doc_id);
            self.media.metadata_secondary_expanded.remove(&doc_id);
            return;
        };
        let cached_key = self
            .media
            .metadata_editors
            .get(&doc_id)
            .map(|c| (c.block_id, c.block_generation));
        let outcome = open.doc.read(|doc| {
            let Some(idx) = doc.metadata_block_index() else {
                return MetadataSyncOutcome::Removed;
            };
            let blk = doc.block(idx);
            if cached_key == Some((blk.id, blk.generation)) {
                return MetadataSyncOutcome::UpToDate;
            }
            let BlockData::DocumentMetadata(meta) = &blk.data else {
                return MetadataSyncOutcome::Removed;
            };
            MetadataSyncOutcome::Updated {
                block_id: blk.id,
                block_generation: blk.generation,
                meta: Box::new((**meta).clone()),
            }
        });
        match outcome {
            MetadataSyncOutcome::UpToDate => {}
            MetadataSyncOutcome::Removed => {
                self.media.metadata_editors.remove(&doc_id);
            }
            MetadataSyncOutcome::Updated {
                block_id,
                block_generation,
                meta,
            } => {
                self.media.metadata_editor_rebuilds =
                    self.media.metadata_editor_rebuilds.saturating_add(1);
                let meta = *meta;
                let abstract_text = meta.abstract_text.clone();
                let contact_text = meta.contact.clone();
                self.media.metadata_editors.insert(
                    doc_id,
                    MetadataEditorsCache {
                        block_id,
                        block_generation,
                        meta,
                        abstract_content: text_editor::Content::with_text(&abstract_text),
                        contact_content: text_editor::Content::with_text(&contact_text),
                    },
                );
            }
        }
    }

    /// Ensures every open document with a `DocumentMetadata` block has generation-matched
    /// `text_editor::Content` caches for its multi-line `Abstract` and `Contact` boxes.
    pub(super) fn sync_metadata_abstract_editors(&mut self) {
        self.media
            .metadata_editors
            .retain(|doc_id, _| self.documents.contains_key(doc_id));
        self.media
            .metadata_secondary_expanded
            .retain(|doc_id, _| self.documents.contains_key(doc_id));
        let doc_ids: Vec<DocId> = self.documents.keys().copied().collect();
        for doc_id in doc_ids {
            self.sync_metadata_editors_for_doc(doc_id);
        }
    }

    pub(super) fn update_metadata_action(&mut self, action: MetadataAction) -> Task<Message> {
        match action {
            MetadataAction::FieldChanged {
                pane_id,
                block_id,
                block_idx,
                field,
                value,
            } => {
                self.apply_metadata_mutation(
                    MetadataCardTarget {
                        pane_id,
                        block_id,
                        block_idx,
                        is_focused_pane: pane_id == self.workspace.focused_pane,
                    },
                    |meta, _doc| {
                        meta.set_field(field, value);
                        true
                    },
                );
                Task::none()
            }
            MetadataAction::AbstractAction {
                pane_id,
                block_id,
                block_idx,
                action: ed_action,
            } => {
                let explicit_click = matches!(ed_action, text_editor::Action::Click(_));
                self.apply_metadata_editor_action(
                    MetadataCardTarget {
                        pane_id,
                        block_id,
                        block_idx,
                        is_focused_pane: pane_id == self.workspace.focused_pane,
                    },
                    MultilineMetadataKind::Abstract,
                    ed_action,
                );
                if explicit_click && !self.should_auto_focus_chrome_input() {
                    iced_winit::platform_ime::request_show_keyboard();
                }
                Task::none()
            }
            MetadataAction::ContactAction {
                pane_id,
                block_id,
                block_idx,
                action: ed_action,
            } => {
                let explicit_click = matches!(ed_action, text_editor::Action::Click(_));
                self.apply_metadata_editor_action(
                    MetadataCardTarget {
                        pane_id,
                        block_id,
                        block_idx,
                        is_focused_pane: pane_id == self.workspace.focused_pane,
                    },
                    MultilineMetadataKind::Contact,
                    ed_action,
                );
                if explicit_click && !self.should_auto_focus_chrome_input() {
                    iced_winit::platform_ime::request_show_keyboard();
                }
                Task::none()
            }
            MetadataAction::RefreshInferred {
                pane_id,
                block_id,
                block_idx,
            } => {
                let author = self.settings.author.clone();
                let today = self.today_ymd();
                let path = self
                    .workspace
                    .active_tab_of(pane_id)
                    .and_then(|e| self.documents.get(&e.doc_id))
                    .and_then(|open| open.path.clone());
                let changed = self.apply_metadata_mutation(
                    MetadataCardTarget {
                        pane_id,
                        block_id,
                        block_idx,
                        is_focused_pane: pane_id == self.workspace.focused_pane,
                    },
                    |meta, doc| {
                        let inferred =
                            infer_document_metadata(doc, path.as_deref(), &author, &today);
                        meta.fill_blank_from(&inferred)
                    },
                );
                self.status_toast = if changed {
                    "Filled blank metadata fields from document and Author settings".into()
                } else {
                    "All inferred metadata fields are already filled".into()
                };
                Task::none()
            }
            MetadataAction::ToggleSecondarySection { pane_id, doc_id } => {
                self.focus_pane_and_sync(pane_id);
                let entry = self
                    .media
                    .metadata_secondary_expanded
                    .entry(doc_id)
                    .or_insert(false);
                *entry = !*entry;
                for tab in self.tab_models.values_mut() {
                    if tab.doc_id == doc_id.0 {
                        tab.visible_metadata = None;
                        tab.images_layout_epoch = tab.images_layout_epoch.wrapping_add(1);
                    }
                }
                Task::none()
            }
        }
    }

    fn apply_metadata_mutation(
        &mut self,
        target: MetadataCardTarget,
        mutate: impl FnOnce(&mut DocumentMetadata, &DocumentBuffer) -> bool,
    ) -> bool {
        self.focus_pane_and_sync(target.pane_id);
        let Some((doc_id, tab_id)) = self.active_tab_ids(target.pane_id) else {
            return false;
        };
        let Some(open) = self.documents.get(&doc_id) else {
            return false;
        };
        let doc_handle = open.doc.clone();
        let next_payload = doc_handle.read(|doc| {
            let idx = doc.block_index_by_id(target.block_id, Some(target.block_idx))?;
            let BlockData::DocumentMetadata(cur) = &doc.block(idx).data else {
                return None;
            };
            let mut next = (**cur).clone();
            if !mutate(&mut next, doc) {
                return None;
            }
            Some((idx, next))
        });
        let Some((idx, next)) = next_payload else {
            return false;
        };
        let changed = if let Some(tab) = self.tab_models.get_mut(&tab_id) {
            let cur = tab.session.cursor;
            let did = doc_handle.edit(EditOrigin::User, |doc| {
                doc.update_document_metadata(idx, next, cur)
            });
            if did {
                tab.visible_metadata = None;
                tab.images_layout_epoch = tab.images_layout_epoch.wrapping_add(1);
            }
            did
        } else {
            false
        };
        if changed {
            self.mark_document_dirty(doc_id);
            self.refresh_active_doc_map();
            self.sync_metadata_editors_for_doc(doc_id);
        }
        changed
    }

    fn apply_metadata_editor_action(
        &mut self,
        target: MetadataCardTarget,
        kind: MultilineMetadataKind,
        ed_action: text_editor::Action,
    ) {
        self.focus_pane_and_sync(target.pane_id);
        let Some((doc_id, tab_id)) = self.active_tab_ids(target.pane_id) else {
            return;
        };
        self.sync_metadata_editors_for_doc(doc_id);
        let Some(cache) = self.media.metadata_editors.get_mut(&doc_id) else {
            return;
        };
        let is_edit = ed_action.is_edit();
        let content = match kind {
            MultilineMetadataKind::Abstract => &mut cache.abstract_content,
            MultilineMetadataKind::Contact => &mut cache.contact_content,
        };
        content.perform(ed_action);
        if !is_edit {
            return;
        }
        let next_text = content.text().replace("\r\n", "\n");
        let Some(open) = self.documents.get(&doc_id) else {
            return;
        };
        let doc_handle = open.doc.clone();
        let Some(tab) = self.tab_models.get_mut(&tab_id) else {
            return;
        };
        let cur = tab.session.cursor;
        let (changed, new_gen) = doc_handle.edit(EditOrigin::User, |doc| {
            let Some(idx) = doc.block_index_by_id(target.block_id, Some(target.block_idx)) else {
                return (false, 0);
            };
            let BlockData::DocumentMetadata(cur_meta) = &doc.block(idx).data else {
                return (false, 0);
            };
            let mut next = (**cur_meta).clone();
            match kind {
                MultilineMetadataKind::Abstract => next.abstract_text = next_text.clone(),
                MultilineMetadataKind::Contact => next.contact = next_text.clone(),
            }
            let did = doc.update_document_metadata(idx, next, cur);
            let gen_after = doc.block(idx).generation;
            (did, gen_after)
        });
        if changed {
            tab.visible_metadata = None;
            tab.images_layout_epoch = tab.images_layout_epoch.wrapping_add(1);
        }
        if let Some(cache) = self.media.metadata_editors.get_mut(&doc_id) {
            if new_gen != 0 {
                cache.block_generation = new_gen;
            }
            match kind {
                MultilineMetadataKind::Abstract => cache.meta.abstract_text = next_text,
                MultilineMetadataKind::Contact => cache.meta.contact = next_text,
            }
        }
        if changed {
            self.mark_document_dirty(doc_id);
            self.refresh_active_doc_map();
        }
    }

    /// Renders the pinned adaptive interactive Document Metadata card inside `metadata_layer`.
    pub(super) fn view_metadata_form_overlay<'a>(
        &'a self,
        pane_id: PaneId,
        doc_id: DocId,
        rect: &VisibleMetadataRect,
    ) -> Element<'a, Message> {
        let p = self.active_theme().palette();
        let target = MetadataCardTarget {
            pane_id,
            block_id: rect.block_id,
            block_idx: rect.block_idx,
            is_focused_pane: pane_id == self.workspace.focused_pane,
        };
        let Some(cache) = self
            .media
            .metadata_editors
            .get(&doc_id)
            .filter(|c| c.block_id == rect.block_id)
        else {
            return space::horizontal().width(0).height(0).into();
        };
        let has_script_blocks = self
            .documents
            .get(&doc_id)
            .is_some_and(|open| open.doc.read(|d| d.script_block_count() > 0));
        let toggled = self
            .media
            .metadata_secondary_expanded
            .get(&doc_id)
            .copied()
            .unwrap_or(false);
        let sections = resolve_metadata_card_sections(&cache.meta, has_script_blocks, toggled);

        let header = view_metadata_card_header(target, has_script_blocks, p);
        let body = view_metadata_card_sections(target, cache, sections, has_script_blocks, p);
        let footer = view_metadata_card_toggle(
            target,
            doc_id,
            &cache.meta,
            (has_script_blocks, toggled),
            p,
        );

        let card_body = column![header, kit::hairline_h(p.border), body, footer]
            .spacing(6)
            .width(Length::Fill);

        let card_bg = p.chrome_bg;
        let card = container(card_body)
            .id(target.widget_id(METADATA_CARD_ID))
            .width(Length::Fixed(rect.width))
            .height(Length::Fixed(rect.height))
            .padding([10, 14])
            .style(move |_| container::Style {
                background: Some(Background::Color(kit::rgba(card_bg))),
                border: Border {
                    color: kit::rgba(p.border),
                    width: 1.0,
                    radius: 8.0.into(),
                },
                ..container::Style::default()
            });

        opaque(card)
    }
}

fn view_metadata_card_header<'a>(
    target: MetadataCardTarget,
    has_script_blocks: bool,
    p: crate::theme::ThemePalette,
) -> Element<'a, Message> {
    let title = if has_script_blocks {
        "TITLE PAGE & METADATA"
    } else {
        "DOCUMENT METADATA"
    };
    let refresh_btn = container(
        button(
            text("Refresh inferred")
                .size(10.5)
                .wrapping(text::Wrapping::None)
                .color(kit::rgba(p.muted_ink)),
        )
        .padding([3, 8])
        .style(move |_, status| kit::secondary_button_style(status, p))
        .on_press(Message::Metadata(MetadataAction::RefreshInferred {
            pane_id: target.pane_id,
            block_id: target.block_id,
            block_idx: target.block_idx,
        })),
    )
    .id(target.widget_id(METADATA_REFRESH_BUTTON_ID));

    row![
        text(title)
            .size(9.5)
            .font(kit::ui_font_semibold())
            .color(kit::rgba(p.muted_ink)),
        space::horizontal(),
        refresh_btn,
    ]
    .align_y(Alignment::Center)
    .width(Length::Fill)
    .into()
}

struct TextFieldSpec<'a> {
    label: &'static str,
    id_str: &'static str,
    placeholder: &'static str,
    val: &'a str,
    field: DocumentMetadataField,
}

fn view_metadata_text_field<'a>(
    target: MetadataCardTarget,
    spec: TextFieldSpec<'a>,
    p: crate::theme::ThemePalette,
) -> Element<'a, Message> {
    let field = spec.field;
    let input = kit::text_field(
        spec.placeholder,
        spec.val,
        move |value| {
            Message::Metadata(MetadataAction::FieldChanged {
                pane_id: target.pane_id,
                block_id: target.block_id,
                block_idx: target.block_idx,
                field,
                value,
            })
        },
        p,
    )
    .id(target.widget_id(spec.id_str))
    .size(12.0)
    .padding([4, 8]);
    column![
        text(spec.label).size(10.0).color(kit::rgba(p.muted_ink)),
        input,
    ]
    .spacing(2)
    .width(Length::Fill)
    .into()
}

struct MultilineFieldSpec<'a> {
    label: &'static str,
    id_str: &'static str,
    placeholder: &'static str,
    content: &'a text_editor::Content,
    kind: MultilineMetadataKind,
}

fn view_multiline_metadata_field<'a>(
    target: MetadataCardTarget,
    spec: MultilineFieldSpec<'a>,
    p: crate::theme::ThemePalette,
) -> Element<'a, Message> {
    let editor = text_editor(spec.content)
        .id(target.widget_id(spec.id_str))
        .placeholder(spec.placeholder)
        .wrapping(text::Wrapping::Word)
        .height(Length::Fixed(54.0))
        .size(11.5)
        .padding([5, 8])
        .style(move |_, status| kit::text_editor_style(status, p))
        .on_action(move |action| {
            let msg = match spec.kind {
                MultilineMetadataKind::Abstract => MetadataAction::AbstractAction {
                    pane_id: target.pane_id,
                    block_id: target.block_id,
                    block_idx: target.block_idx,
                    action,
                },
                MultilineMetadataKind::Contact => MetadataAction::ContactAction {
                    pane_id: target.pane_id,
                    block_id: target.block_id,
                    block_idx: target.block_idx,
                    action,
                },
            };
            Message::Metadata(msg)
        });
    column![
        text(spec.label).size(10.0).color(kit::rgba(p.muted_ink)),
        editor,
    ]
    .spacing(2)
    .width(Length::Fill)
    .into()
}

fn view_metadata_card_sections<'a>(
    target: MetadataCardTarget,
    cache: &'a MetadataEditorsCache,
    sections: MetadataCardSections,
    has_script_blocks: bool,
    p: crate::theme::ThemePalette,
) -> Element<'a, Message> {
    let meta = &cache.meta;
    let row_title_date = row![
        container(view_metadata_text_field(
            target,
            TextFieldSpec {
                label: "Title",
                id_str: METADATA_FIELD_TITLE_ID,
                placeholder: "Document title",
                val: &meta.title,
                field: DocumentMetadataField::Title,
            },
            p,
        ))
        .width(Length::FillPortion(3)),
        container(view_metadata_text_field(
            target,
            TextFieldSpec {
                label: "Date",
                id_str: METADATA_FIELD_DATE_ID,
                placeholder: "YYYY-MM-DD",
                val: &meta.date,
                field: DocumentMetadataField::Date,
            },
            p,
        ))
        .width(Length::FillPortion(1)),
    ]
    .spacing(10)
    .width(Length::Fill);

    let row_subtitle = view_metadata_text_field(
        target,
        TextFieldSpec {
            label: "Subtitle",
            id_str: METADATA_FIELD_SUBTITLE_ID,
            placeholder: "Optional subtitle",
            val: &meta.subtitle,
            field: DocumentMetadataField::Subtitle,
        },
        p,
    );

    let mut col = column![row_title_date, row_subtitle]
        .spacing(6)
        .width(Length::Fill);

    match (sections.show_scholarly, sections.show_title_page) {
        (true, false) => {
            col = col.push(view_scholarly_section(target, cache, true, p));
        }
        (false, true) => {
            col = col.push(view_title_page_only_section(target, cache, p));
        }
        (true, true) => {
            let row_author_affil = view_author_affiliation_row(target, meta, p);
            col = col.push(row_author_affil);
            if has_script_blocks {
                col = col
                    .push(view_title_page_extra_rows(target, cache, p))
                    .push(kit::hairline_h(p.border))
                    .push(view_scholarly_section(target, cache, false, p));
            } else {
                col = col
                    .push(view_scholarly_section(target, cache, false, p))
                    .push(kit::hairline_h(p.border))
                    .push(view_title_page_extra_rows(target, cache, p));
            }
        }
        (false, false) => {
            col = col.push(view_metadata_text_field(
                target,
                TextFieldSpec {
                    label: "Author",
                    id_str: METADATA_FIELD_AUTHOR_ID,
                    placeholder: "Author name",
                    val: &meta.author,
                    field: DocumentMetadataField::Author,
                },
                p,
            ));
        }
    }

    col.into()
}

fn view_author_affiliation_row<'a>(
    target: MetadataCardTarget,
    meta: &'a DocumentMetadata,
    p: crate::theme::ThemePalette,
) -> Element<'a, Message> {
    row![
        container(view_metadata_text_field(
            target,
            TextFieldSpec {
                label: "Author",
                id_str: METADATA_FIELD_AUTHOR_ID,
                placeholder: "Author name",
                val: &meta.author,
                field: DocumentMetadataField::Author,
            },
            p,
        ))
        .width(Length::FillPortion(1)),
        container(view_metadata_text_field(
            target,
            TextFieldSpec {
                label: "Affiliation",
                id_str: METADATA_FIELD_AFFILIATION_ID,
                placeholder: "University, lab, or publication",
                val: &meta.affiliation,
                field: DocumentMetadataField::Affiliation,
            },
            p,
        ))
        .width(Length::FillPortion(1)),
    ]
    .spacing(10)
    .width(Length::Fill)
    .into()
}

fn view_scholarly_section<'a>(
    target: MetadataCardTarget,
    cache: &'a MetadataEditorsCache,
    include_author_affil: bool,
    p: crate::theme::ThemePalette,
) -> Element<'a, Message> {
    let meta = &cache.meta;
    let mut col = column![].spacing(6).width(Length::Fill);
    if include_author_affil {
        col = col.push(view_author_affiliation_row(target, meta, p));
    }
    let row_email_orcid = row![
        container(view_metadata_text_field(
            target,
            TextFieldSpec {
                label: "Email",
                id_str: METADATA_FIELD_EMAIL_ID,
                placeholder: "name@example.org",
                val: &meta.email,
                field: DocumentMetadataField::Email,
            },
            p,
        ))
        .width(Length::FillPortion(1)),
        container(view_metadata_text_field(
            target,
            TextFieldSpec {
                label: "ORCID",
                id_str: METADATA_FIELD_ORCID_ID,
                placeholder: "0000-0000-0000-0000",
                val: &meta.orcid,
                field: DocumentMetadataField::Orcid,
            },
            p,
        ))
        .width(Length::FillPortion(1)),
    ]
    .spacing(10)
    .width(Length::Fill);

    let row_web_keywords = row![
        container(view_metadata_text_field(
            target,
            TextFieldSpec {
                label: "Website",
                id_str: METADATA_FIELD_WEBSITE_ID,
                placeholder: "https://example.org",
                val: &meta.website,
                field: DocumentMetadataField::Website,
            },
            p,
        ))
        .width(Length::FillPortion(1)),
        container(view_metadata_text_field(
            target,
            TextFieldSpec {
                label: "Keywords",
                id_str: METADATA_FIELD_KEYWORDS_ID,
                placeholder: "comma-separated keywords",
                val: &meta.keywords,
                field: DocumentMetadataField::Keywords,
            },
            p,
        ))
        .width(Length::FillPortion(1)),
    ]
    .spacing(10)
    .width(Length::Fill);

    let row_abstract = view_multiline_metadata_field(
        target,
        MultilineFieldSpec {
            label: "Abstract",
            id_str: METADATA_FIELD_ABSTRACT_ID,
            placeholder: "Brief summary or abstract…",
            content: &cache.abstract_content,
            kind: MultilineMetadataKind::Abstract,
        },
        p,
    );

    col.push(row_email_orcid)
        .push(row_web_keywords)
        .push(row_abstract)
        .into()
}

fn view_title_page_only_section<'a>(
    target: MetadataCardTarget,
    cache: &'a MetadataEditorsCache,
    p: crate::theme::ThemePalette,
) -> Element<'a, Message> {
    let meta = &cache.meta;
    let row_credit_author = row![
        container(view_metadata_text_field(
            target,
            TextFieldSpec {
                label: "Credit",
                id_str: METADATA_FIELD_CREDIT_ID,
                placeholder: "Written by",
                val: &meta.credit,
                field: DocumentMetadataField::Credit,
            },
            p,
        ))
        .width(Length::FillPortion(2)),
        container(view_metadata_text_field(
            target,
            TextFieldSpec {
                label: "Author",
                id_str: METADATA_FIELD_AUTHOR_ID,
                placeholder: "Writer name",
                val: &meta.author,
                field: DocumentMetadataField::Author,
            },
            p,
        ))
        .width(Length::FillPortion(3)),
    ]
    .spacing(10)
    .width(Length::Fill);

    let row_draft = view_metadata_text_field(
        target,
        TextFieldSpec {
            label: "Draft",
            id_str: METADATA_FIELD_DRAFT_ID,
            placeholder: "First Draft",
            val: &meta.draft,
            field: DocumentMetadataField::Draft,
        },
        p,
    );

    let row_contact = view_multiline_metadata_field(
        target,
        MultilineFieldSpec {
            label: "Contact",
            id_str: METADATA_FIELD_CONTACT_ID,
            placeholder: "Agency, email, or phone…",
            content: &cache.contact_content,
            kind: MultilineMetadataKind::Contact,
        },
        p,
    );

    column![row_credit_author, row_draft, row_contact]
        .spacing(6)
        .width(Length::Fill)
        .into()
}

fn view_title_page_extra_rows<'a>(
    target: MetadataCardTarget,
    cache: &'a MetadataEditorsCache,
    p: crate::theme::ThemePalette,
) -> Element<'a, Message> {
    let meta = &cache.meta;
    let row_credit_draft = row![
        container(view_metadata_text_field(
            target,
            TextFieldSpec {
                label: "Credit",
                id_str: METADATA_FIELD_CREDIT_ID,
                placeholder: "Written by",
                val: &meta.credit,
                field: DocumentMetadataField::Credit,
            },
            p,
        ))
        .width(Length::FillPortion(1)),
        container(view_metadata_text_field(
            target,
            TextFieldSpec {
                label: "Draft",
                id_str: METADATA_FIELD_DRAFT_ID,
                placeholder: "First Draft",
                val: &meta.draft,
                field: DocumentMetadataField::Draft,
            },
            p,
        ))
        .width(Length::FillPortion(1)),
    ]
    .spacing(10)
    .width(Length::Fill);

    let row_contact = view_multiline_metadata_field(
        target,
        MultilineFieldSpec {
            label: "Contact",
            id_str: METADATA_FIELD_CONTACT_ID,
            placeholder: "Agency, email, or phone…",
            content: &cache.contact_content,
            kind: MultilineMetadataKind::Contact,
        },
        p,
    );

    column![row_credit_draft, row_contact]
        .spacing(6)
        .width(Length::Fill)
        .into()
}

fn view_metadata_card_toggle<'a>(
    target: MetadataCardTarget,
    doc_id: DocId,
    meta: &DocumentMetadata,
    state: (bool, bool),
    p: crate::theme::ThemePalette,
) -> Element<'a, Message> {
    let (has_script_blocks, toggled) = state;
    let secondary_populated = if has_script_blocks {
        meta.has_scholarly_fields()
    } else {
        meta.has_title_page_fields()
    };
    if secondary_populated {
        let note = if has_script_blocks {
            "Scholarly fields (populated)"
        } else {
            "Title page fields (populated)"
        };
        return container(
            text(note)
                .size(10.5)
                .wrapping(text::Wrapping::None)
                .color(kit::rgba(p.muted_ink)),
        )
        .padding([3, 2])
        .into();
    }

    let (label, chevron_svg) = match (has_script_blocks, toggled) {
        (true, false) => ("Show scholarly fields", crate::icons::CHEVRON_DOWN_SVG),
        (true, true) => ("Hide scholarly fields", crate::icons::CHEVRON_UP_SVG),
        (false, false) => ("Show title page fields", crate::icons::CHEVRON_DOWN_SVG),
        (false, true) => ("Hide title page fields", crate::icons::CHEVRON_UP_SVG),
    };

    let toggle_btn = button(
        row![
            text(label)
                .size(11.5)
                .wrapping(text::Wrapping::None)
                .color(kit::rgba(p.muted_ink)),
            crate::icons::icon_svg(chevron_svg, 12.5, kit::rgba(p.muted_ink)),
        ]
        .spacing(4)
        .align_y(Alignment::Center),
    )
    .padding([4, 8])
    .style(move |_, status| kit::menu_row_style(status, p))
    .on_press(Message::Metadata(MetadataAction::ToggleSecondarySection {
        pane_id: target.pane_id,
        doc_id,
    }));

    container(toggle_btn)
        .id(target.widget_id(METADATA_TOGGLE_SECONDARY_ID))
        .into()
}
