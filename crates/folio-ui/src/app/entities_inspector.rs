//! Unified Right Inspector `Entities` tab (`All`, `Characters`, `Locations`, `Concepts`,
//! `Terms`), screenplay timing stats, jump-to-occurrence list, and centered
//! `ActiveOverlay::EditEntity` modal (canonical name + Semantic Rename, category, aliases,
//! case sensitivity, and atomic collapsed `DocumentMetadata` persistence).

use super::focus_filter::speaker_at_block;
use super::widgets::truncate;
use super::{ActiveOverlay, FolioApp, Message, RightDrawer};
use crate::kit::{self, SegmentOption};
use crate::render_list::FocusFilter;
use crate::workspace::{DocId, PaneId};
use folio_core::{
    DocumentBuffer, DocumentMetadata, EditOrigin, EntityCategory, EntityEntry,
    EntityOccurrenceKind, EntityRenameMatch, EntityStats, canonical_character_name,
    find_entity_prose_mentions, plan_entity_rename, plan_entity_rename_from_index,
    prose_mentions_from_entity_stats, upsert_entity_in_metadata,
};
use folio_typo::screenplay_page_body_height_px;
use iced::widget::{Id, button, column, container, row, scrollable, space, text};
use iced::{Alignment, Element, Length, Padding, Task};
use std::collections::HashSet;

/// Stable semantic widget ID for the unified right-sidebar Entities tab.
pub const RIGHT_TAB_ENTITIES_ID: &str = "right-tab-entities";
/// Stable semantic widget IDs for the fixed Entities category filter pills.
pub const ENTITIES_FILTER_ALL_ID: &str = "entities-filter-all";
pub const ENTITIES_FILTER_CHARACTERS_ID: &str = "entities-filter-characters";
pub const ENTITIES_FILTER_LOCATIONS_ID: &str = "entities-filter-locations";
pub const ENTITIES_FILTER_CONCEPTS_ID: &str = "entities-filter-concepts";
pub const ENTITIES_FILTER_TERMS_ID: &str = "entities-filter-terms";
/// Stable semantic widget ID for the Add Entity button in the Entities Inspector.
pub const ENTITIES_ADD_BTN_ID: &str = "entities-add-button";
/// Stable semantic widget ID for the screenplay timing summary band (shown when `script_block_count > 0`).
pub const ENTITIES_SCRIPT_TIMING_ID: &str = "entities-script-timing";
/// Stable semantic widget ID for the centered Edit Entity modal card.
pub const EDIT_ENTITY_MODAL_ID: &str = "edit-entity-modal";
/// Stable semantic widget ID for the entity canonical name input.
pub const EDIT_ENTITY_NAME_INPUT_ID: &str = "edit-entity-name-input";
/// Stable semantic widget ID for the comma-separated aliases input.
pub const EDIT_ENTITY_ALIASES_INPUT_ID: &str = "edit-entity-aliases-input";
/// Stable semantic widget ID for the case-sensitivity checkbox toggle.
pub const EDIT_ENTITY_CASE_TOGGLE_ID: &str = "edit-entity-case-toggle";
/// Stable semantic widget IDs for the 4 category buttons in the Edit Entity modal.
pub const EDIT_ENTITY_CAT_CHAR_ID: &str = "edit-entity-cat-character";
pub const EDIT_ENTITY_CAT_LOC_ID: &str = "edit-entity-cat-location";
pub const EDIT_ENTITY_CAT_CONCEPT_ID: &str = "edit-entity-cat-concept";
pub const EDIT_ENTITY_CAT_TERM_ID: &str = "edit-entity-cat-term";
/// Stable semantic widget ID for the Save button in the Edit Entity modal.
pub const EDIT_ENTITY_SAVE_ID: &str = "edit-entity-save";
/// Stable semantic widget ID for the Cancel button in the Edit Entity modal.
pub const EDIT_ENTITY_CANCEL_ID: &str = "edit-entity-cancel";
/// Stable semantic widget ID for selecting all opt-in prose mentions.
pub const EDIT_ENTITY_SELECT_ALL_ID: &str = "edit-entity-select-all";
/// Stable semantic widget ID for clearing all opt-in prose mentions.
pub const EDIT_ENTITY_CLEAR_ALL_ID: &str = "edit-entity-clear-all";

/// Upper cap on rendered rows per Entities Inspector list so huge rosters stay O(viewport)-fast.
const MAX_RENDERED_ENTITY_ROWS: usize = 200;
/// Upper cap on rendered occurrence jump rows for the selected entity.
const MAX_RENDERED_OCCURRENCE_ROWS: usize = 80;

/// Active category filter pill inside the Right Inspector `Entities` tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EntityFilter {
    #[default]
    All,
    Category(EntityCategory),
}

impl EntityFilter {
    pub fn matches(self, cat: EntityCategory) -> bool {
        match self {
            Self::All => true,
            Self::Category(c) => c == cat,
        }
    }
}

/// Maximum blocks scanned synchronously when `entity_cache` is cold or stale during Edit/Rename.
const SYNC_COLD_ENTITY_SCAN_MAX_BLOCKS: usize = 4_096;

/// Payload returned when off-thread Semantic Rename planning finishes for a huge document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AsyncRenamePlanPayload {
    pub(super) doc_id: DocId,
    pub(super) expected_version: u64,
    pub(super) old_canonical: String,
    pub(super) new_name: String,
    pub(super) entry: EntityEntry,
    pub(super) replacements: Vec<folio_core::TextReplacement>,
}

/// Typed actions routed to the Entities Inspector and EditEntity modal owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntitiesInspectorAction {
    SetFilter(EntityFilter),
    SelectEntity(Option<String>),
    OpenAdd,
    OpenEdit(String),
    OpenEditForCaret,
    NameChanged(String),
    CategoryChanged(EntityCategory),
    AliasesChanged(String),
    CaseSensitiveToggled(bool),
    ToggleProseMention(usize),
    SelectAllProseMentions,
    ClearProseMentions,
    SaveEntity,
    CancelEdit,
    ProseMentionsLoaded {
        doc_id: DocId,
        canonical: String,
        rows: Vec<ProseMentionRow>,
    },
    RenamePlanReady(Box<AsyncRenamePlanPayload>),
}

/// One deduplicated plain-prose (or screenplay `Action`) block row in the opt-in rename review list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProseMentionRow {
    pub(super) block_idx: usize,
    pub(super) match_count: usize,
    pub(super) snippet: String,
}

/// Pre-merged top-`MAX_RENDERED_OCCURRENCE_ROWS` occurrence previews cached for the selected entity.
#[derive(Debug, Clone)]
pub(super) struct CachedEntityOccurrences {
    pub(super) doc_id: DocId,
    pub(super) entity_key: String,
    pub(super) entity_revision: u64,
    pub(super) doc_version: u64,
    pub(super) rows: Vec<(usize, &'static str, String)>,
}

/// Ephemeral modal state while centered `ActiveOverlay::EditEntity` is open.
#[derive(Debug, Clone)]
pub struct EditEntityModalState {
    pub(super) doc_id: DocId,
    /// `Some(name)` when editing/renaming an existing entity, `None` when adding a new entity.
    pub(super) old_canonical: Option<String>,
    pub(super) declared_count: usize,
    pub(super) name_input: String,
    pub(super) category: EntityCategory,
    pub(super) aliases_input: String,
    pub(super) case_sensitive: bool,
    pub(super) prose_rows: Vec<ProseMentionRow>,
    pub(super) selected_prose_blocks: HashSet<usize>,
}

/// Ephemeral UI state owned by the Right Inspector `Entities` tab.
#[derive(Default)]
pub(crate) struct EntitiesInspectorState {
    pub(super) filter: EntityFilter,
    pub(super) selected_entity: Option<String>,
    pub(super) cached_occurrences: Option<CachedEntityOccurrences>,
}

fn group_prose_mentions_by_block(matches: Vec<EntityRenameMatch>) -> Vec<ProseMentionRow> {
    let mut rows: Vec<ProseMentionRow> = Vec::new();
    for m in matches {
        if let Some(last) = rows.last_mut()
            && last.block_idx == m.block_idx
        {
            last.match_count += 1;
        } else {
            rows.push(ProseMentionRow {
                block_idx: m.block_idx,
                match_count: 1,
                snippet: m.snippet,
            });
        }
    }
    rows
}

fn parse_aliases_csv(raw: &str, canonical_name: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in raw.split(',') {
        let trimmed = part.trim();
        if trimmed.is_empty()
            || trimmed == canonical_name
            || out.iter().any(|existing| existing == trimmed)
        {
            continue;
        }
        out.push(trimmed.to_owned());
    }
    out
}

fn format_entity_subtitle(entity: &EntityStats) -> String {
    if let Some(ch) = &entity.script_character {
        let l_unit = if ch.line_count == 1 { "line" } else { "lines" };
        let w_unit = if ch.word_count == 1 { "word" } else { "words" };
        let s_unit = if ch.scene_count == 1 {
            "scene"
        } else {
            "scenes"
        };
        if entity.prose_hits.is_empty() {
            return format!(
                "{} {l_unit} · {} {w_unit} · {} {s_unit}",
                ch.line_count, ch.word_count, ch.scene_count
            );
        }
        return format!(
            "{} {l_unit} · {} {s_unit} · {} prose",
            ch.line_count,
            ch.scene_count,
            entity.prose_hits.len()
        );
    }
    if let Some(loc) = &entity.script_location {
        let ie = match (loc.int_count, loc.ext_count) {
            (i, 0) => format!("{i} INT"),
            (0, e) => format!("{e} EXT"),
            (i, e) => format!("{i} INT · {e} EXT"),
        };
        let s_count = loc.scene_indices.len();
        let s_unit = if s_count == 1 { "scene" } else { "scenes" };
        if entity.prose_hits.is_empty() {
            return format!("{ie} · {s_count} {s_unit}");
        }
        return format!("{ie} · {s_count} {s_unit} · {} prose", entity.prose_hits.len());
    }
    let decl = entity.declared_occurrences.len();
    let prose = entity.prose_hits.len();
    let cat = entity.category.label();
    match (decl, prose) {
        (0, 0) => format!("{cat} · no mentions"),
        (d, 0) => format!("{cat} · {d} tagged"),
        (0, p) => format!("{cat} · {p} prose"),
        (d, p) => format!("{cat} · {d} tagged · {p} prose"),
    }
}

fn category_button_id(cat: EntityCategory) -> &'static str {
    match cat {
        EntityCategory::Character => EDIT_ENTITY_CAT_CHAR_ID,
        EntityCategory::Location => EDIT_ENTITY_CAT_LOC_ID,
        EntityCategory::Concept => EDIT_ENTITY_CAT_CONCEPT_ID,
        EntityCategory::Term => EDIT_ENTITY_CAT_TERM_ID,
    }
}

fn declared_occurrence_label(kind: &EntityOccurrenceKind) -> &'static str {
    match kind {
        EntityOccurrenceKind::EntityTag { .. } => "Tag",
        EntityOccurrenceKind::ScriptCharacter => "Cue",
        EntityOccurrenceKind::ScriptSceneHeading => "Scene",
    }
}

/// Merges sorted `declared_occurrences` and `prose_hits` in `O(limit)` without sorting all hits.
fn collect_top_entity_occurrences(
    entity: &EntityStats,
    limit: usize,
) -> Vec<(usize, &'static str)> {
    let declared = &entity.declared_occurrences;
    let prose = &entity.prose_hits;
    let mut out: Vec<(usize, &'static str)> = Vec::with_capacity(limit.min(declared.len() + prose.len()));
    let (mut i, mut j) = (0usize, 0usize);
    while out.len() < limit && (i < declared.len() || j < prose.len()) {
        let take_declared = match (declared.get(i), prose.get(j)) {
            (Some(d), Some(p)) => d.block_idx <= p.block_idx,
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (None, None) => break,
        };
        let item = if take_declared {
            let occ = &declared[i];
            i += 1;
            (occ.block_idx, declared_occurrence_label(&occ.kind))
        } else {
            let hit = &prose[j];
            j += 1;
            (hit.block_idx, "Prose")
        };
        if out.last().copied() != Some(item) {
            out.push(item);
        }
    }
    out
}

fn spawn_async_rename_plan(
    doc_id: DocId,
    snap: folio_core::DocumentSnapshot,
    old_canonical: String,
    new_name: String,
    extras: (EntityEntry, std::collections::HashSet<usize>),
) -> Task<Message> {
    let (entry, selected_prose) = extras;
    let expected_version = snap.version;
    let old_bg = old_canonical.clone();
    let new_bg = new_name.clone();
    Task::perform(
        async move {
            crate::platform::run_blocking(move || {
                plan_entity_rename(&snap, &old_bg, &new_bg, &selected_prose).text_replacements
            })
            .await
            .unwrap_or_default()
        },
        move |replacements| {
            Message::EntitiesInspector(EntitiesInspectorAction::RenamePlanReady(Box::new(
                AsyncRenamePlanPayload {
                    doc_id,
                    expected_version,
                    old_canonical: old_canonical.clone(),
                    new_name: new_name.clone(),
                    entry: entry.clone(),
                    replacements,
                },
            )))
        },
    )
}

fn detect_caret_tag_or_speaker(
    doc: &folio_core::DocumentBuffer,
    cur_block: usize,
    offset: usize,
) -> Option<String> {
    if let Some(speaker) = speaker_at_block(doc, cur_block) {
        return Some(speaker);
    }
    if cur_block >= doc.block_count() || !doc.block(cur_block).data.contains_entity_tag_start() {
        return None;
    }
    let raw = doc.block_text(cur_block);
    folio_core::parse_entity_tags(&raw)
        .into_iter()
        .find(|tag| tag.raw_range.start <= offset && offset <= tag.raw_range.end)
        .map(|tag| raw[tag.target_range].to_owned())
}

impl FolioApp {
    /// Returns the currently selected entity name in the Right Inspector, if any.
    pub fn selected_inspector_entity(&self) -> Option<&str> {
        self.entities_inspector.selected_entity.as_deref()
    }

    /// Returns `true` when the centered Edit Entity modal is open.
    pub fn is_edit_entity_modal_open(&self) -> bool {
        matches!(self.overlay, ActiveOverlay::EditEntity(_))
    }

    /// Refreshes the cached top-80 occurrence preview rows for the currently selected entity
    /// under a single `open.doc.read(...)` lock so `view_entity_occurrences` never sorts or locks.
    pub(super) fn refresh_entity_occurrences_cache(&mut self) {
        let Some(doc_id) = self.active_doc_id() else {
            self.entities_inspector.cached_occurrences = None;
            return;
        };
        let Some(selected) = self.entities_inspector.selected_entity.clone() else {
            self.entities_inspector.cached_occurrences = None;
            return;
        };
        let Some(open) = self.documents.get(&doc_id) else {
            self.entities_inspector.cached_occurrences = None;
            return;
        };
        let snap = self.services.entity_cache.snapshot();
        if snap.doc_id != doc_id.0 {
            self.entities_inspector.cached_occurrences = None;
            return;
        }
        let rev = self.services.entity_cache.revision();
        let doc_version = open.doc.read(DocumentBuffer::version);
        if self.entities_inspector.cached_occurrences.as_ref().is_some_and(|c| {
            c.doc_id == doc_id
                && c.entity_revision == rev
                && c.doc_version == doc_version
                && c.entity_key.eq_ignore_ascii_case(&selected)
        }) {
            return;
        }
        let Some(entity) = snap.find_entity(&selected).or_else(|| {
            snap.entities
                .iter()
                .find(|e| e.canonical_name.eq_ignore_ascii_case(&selected))
        }) else {
            self.entities_inspector.cached_occurrences = None;
            return;
        };
        let top = collect_top_entity_occurrences(entity, MAX_RENDERED_OCCURRENCE_ROWS);
        let rows = open.doc.read(|doc| {
            let total = doc.block_count();
            top.into_iter()
                .map(|(block_idx, kind_label)| {
                    let preview = if block_idx < total {
                        truncate(doc.block_text(block_idx).trim(), 30)
                    } else {
                        String::new()
                    };
                    (block_idx, kind_label, preview)
                })
                .collect()
        });
        self.entities_inspector.cached_occurrences = Some(CachedEntityOccurrences {
            doc_id,
            entity_key: entity.canonical_name.clone(),
            entity_revision: rev,
            doc_version,
            rows,
        });
    }

    /// Returns `true` in `O(1)` when the active document contains at least one screenplay block.
    pub(super) fn active_doc_has_script_blocks(&self) -> bool {
        self.active_document()
            .is_some_and(|open| open.doc.read(|doc| doc.script_block_count() > 0))
    }

    pub(super) fn clear_entities_inspector_transient(&mut self) {
        self.overlay.close_edit_entity();
        self.entities_inspector.cached_occurrences = None;
    }

    /// Selects `entity_name` and opens the Right Inspector `Entities` tab when the user clicks
    /// an unfocused `[[Entity]]` span on the document canvas.
    pub(super) fn inspect_entity_from_canvas(
        &mut self,
        pane_id: PaneId,
        entity_name: &str,
    ) -> Task<Message> {
        self.focus_pane_and_sync(pane_id);
        self.hover.link = None;
        let pane_doc_id = self.workspace.active_tab_of(pane_id).map(|t| t.doc_id);
        if let Some(tab_id) = self.workspace.active_tab_of(pane_id).map(|t| t.tab_id)
            && let Some(tab) = self.tab_models.get_mut(&tab_id)
        {
            tab.hovered_link = None;
        }
        let cache_snap = self.services.entity_cache.snapshot();
        let resolved = if pane_doc_id.is_some_and(|id| cache_snap.doc_id == id.0) {
            cache_snap
                .find_entity(entity_name)
                .map_or_else(|| entity_name.trim().to_owned(), |e| e.canonical_name.clone())
        } else {
            entity_name.trim().to_owned()
        };
        if resolved.is_empty() {
            return Task::none();
        }
        self.entities_inspector.filter = EntityFilter::All;
        self.entities_inspector.selected_entity = Some(resolved);
        self.settings.panels.right_panel_open = true;
        self.settings.right_drawer_tab = RightDrawer::Entities;
        self.refresh_entity_occurrences_cache();
        self.persist_settings();
        Task::none()
    }

    pub(super) fn toggle_entities_inspector_from_palette(&mut self) -> Task<Message> {
        if self.settings.panels.right_panel_open
            && self.settings.right_drawer_tab == RightDrawer::Entities
        {
            return self.dispatch_update(Message::ToggleRightPanel);
        }
        self.dispatch_update(Message::SelectRightDrawer(RightDrawer::Entities))
    }

    pub(super) fn update_entities_inspector(
        &mut self,
        action: EntitiesInspectorAction,
    ) -> Task<Message> {
        match action {
            EntitiesInspectorAction::SetFilter(filter) => {
                self.entities_inspector.filter = filter;
                Task::none()
            }
            EntitiesInspectorAction::SelectEntity(name) => {
                if self.entities_inspector.selected_entity == name {
                    self.entities_inspector.selected_entity = None;
                } else {
                    self.entities_inspector.selected_entity = name;
                }
                self.refresh_entity_occurrences_cache();
                Task::none()
            }
            EntitiesInspectorAction::OpenAdd => self.open_add_entity_modal(),
            EntitiesInspectorAction::OpenEdit(name) => self.open_edit_entity_modal(&name),
            EntitiesInspectorAction::OpenEditForCaret => self.open_edit_entity_for_caret(),
            EntitiesInspectorAction::NameChanged(value) => {
                if let Some(ed) = self.overlay.as_edit_entity_mut() {
                    ed.name_input = value;
                }
                Task::none()
            }
            EntitiesInspectorAction::CategoryChanged(cat) => {
                if let Some(ed) = self.overlay.as_edit_entity_mut() {
                    ed.category = cat;
                }
                Task::none()
            }
            EntitiesInspectorAction::AliasesChanged(value) => {
                if let Some(ed) = self.overlay.as_edit_entity_mut() {
                    ed.aliases_input = value;
                }
                Task::none()
            }
            EntitiesInspectorAction::CaseSensitiveToggled(flag) => {
                if let Some(ed) = self.overlay.as_edit_entity_mut() {
                    ed.case_sensitive = flag;
                }
                Task::none()
            }
            EntitiesInspectorAction::ToggleProseMention(block_idx) => {
                if let Some(ed) = self.overlay.as_edit_entity_mut()
                    && !ed.selected_prose_blocks.remove(&block_idx)
                {
                    ed.selected_prose_blocks.insert(block_idx);
                }
                Task::none()
            }
            EntitiesInspectorAction::SelectAllProseMentions => {
                if let Some(ed) = self.overlay.as_edit_entity_mut() {
                    ed.selected_prose_blocks =
                        ed.prose_rows.iter().map(|r| r.block_idx).collect();
                }
                Task::none()
            }
            EntitiesInspectorAction::ClearProseMentions => {
                if let Some(ed) = self.overlay.as_edit_entity_mut() {
                    ed.selected_prose_blocks.clear();
                }
                Task::none()
            }
            EntitiesInspectorAction::SaveEntity => self.save_edit_entity(),
            EntitiesInspectorAction::CancelEdit => {
                self.overlay.close_edit_entity();
                self.focus_editor()
            }
            EntitiesInspectorAction::ProseMentionsLoaded {
                doc_id,
                canonical,
                rows,
            } => {
                if let Some(ed) = self.overlay.as_edit_entity_mut()
                    && ed.doc_id == doc_id
                    && ed.old_canonical.as_deref() == Some(canonical.as_str())
                {
                    ed.prose_rows = rows;
                }
                Task::none()
            }
            EntitiesInspectorAction::RenamePlanReady(payload) => {
                self.apply_async_entity_rename_plan(*payload)
            }
        }
    }

    fn open_add_entity_modal(&mut self) -> Task<Message> {
        let Some(doc_id) = self.active_doc_id() else {
            return Task::none();
        };
        let default_cat = match self.entities_inspector.filter {
            EntityFilter::All => EntityCategory::Character,
            EntityFilter::Category(c) => c,
        };
        self.open_overlay(ActiveOverlay::EditEntity(Box::new(EditEntityModalState {
            doc_id,
            old_canonical: None,
            declared_count: 0,
            name_input: String::new(),
            category: default_cat,
            aliases_input: String::new(),
            case_sensitive: false,
            prose_rows: Vec::new(),
            selected_prose_blocks: HashSet::new(),
        })));
        self.focus_chrome_input_for_pointer(EDIT_ENTITY_NAME_INPUT_ID)
    }

    fn open_edit_entity_for_caret(&mut self) -> Task<Message> {
        let detected = self.active_tab_model().and_then(|tab| {
            let cur_block = tab.session.cursor.block;
            let offset = tab.session.cursor.offset;
            tab.doc.read(|doc| detect_caret_tag_or_speaker(doc, cur_block, offset))
        });
        if let Some(name) = detected {
            return self.open_edit_entity_modal(&name);
        }
        if let Some(selected) = self.entities_inspector.selected_entity.clone() {
            return self.open_edit_entity_modal(&selected);
        }
        let first = self
            .services
            .entity_cache
            .snapshot()
            .entities
            .first()
            .map(|e| e.canonical_name.clone());
        if let Some(name) = first {
            return self.open_edit_entity_modal(&name);
        }
        self.open_add_entity_modal()
    }

    fn open_edit_entity_modal(&mut self, entity_name: &str) -> Task<Message> {
        let Some(doc_id) = self.active_doc_id() else {
            return Task::none();
        };
        let Some(open) = self.documents.get(&doc_id) else {
            return Task::none();
        };
        let trimmed = entity_name.trim();
        if trimmed.is_empty() {
            return Task::none();
        }
        let doc_snap = open.doc.snapshot();
        let idx_snap = self.services.entity_cache.snapshot();
        let found = idx_snap.find_entity(trimmed).or_else(|| {
            idx_snap
                .entities
                .iter()
                .find(|e| e.canonical_name.eq_ignore_ascii_case(trimmed))
        });
        let meta_entry = doc_snap.document_metadata().and_then(|m| {
            let key = found.map_or(trimmed, |e| e.canonical_name.as_str());
            m.entities
                .iter()
                .find(|e| e.canonical_name.eq_ignore_ascii_case(key))
        });

        let canonical = found
            .map(|e| e.canonical_name.clone())
            .or_else(|| meta_entry.map(|e| e.canonical_name.clone()))
            .unwrap_or_else(|| trimmed.to_owned());
        let category = meta_entry
            .map(|e| e.category)
            .or_else(|| found.map(|e| e.category))
            .unwrap_or(EntityCategory::Character);
        let aliases_input = meta_entry
            .map(|e| e.aliases.join(", "))
            .or_else(|| found.map(|e| e.aliases.join(", ")))
            .unwrap_or_default();
        let case_sensitive = meta_entry
            .map(|e| e.case_sensitive)
            .unwrap_or_else(|| found.is_some_and(|e| e.case_sensitive));
        let declared_count = found.map_or(0, |e| e.declared_occurrences.len());

        let index_ready = idx_snap.doc_id == doc_id.0 && self.services.entity_cache.revision() > 0;
        let (prose_rows, bg_task) = if index_ready {
            let mentions = found
                .map(|entity| prose_mentions_from_entity_stats(&doc_snap, entity))
                .unwrap_or_default();
            (group_prose_mentions_by_block(mentions), Task::none())
        } else if doc_snap.block_count() <= SYNC_COLD_ENTITY_SCAN_MAX_BLOCKS {
            let mentions = find_entity_prose_mentions(&doc_snap, &canonical);
            (group_prose_mentions_by_block(mentions), Task::none())
        } else {
            let bg_snap = doc_snap.clone();
            let bg_canon = canonical.clone();
            let task = Task::perform(
                async move {
                    crate::platform::run_blocking(move || {
                        group_prose_mentions_by_block(find_entity_prose_mentions(
                            &bg_snap, &bg_canon,
                        ))
                    })
                    .await
                    .unwrap_or_default()
                },
                move |rows| {
                    Message::EntitiesInspector(EntitiesInspectorAction::ProseMentionsLoaded {
                        doc_id,
                        canonical: canonical.clone(),
                        rows,
                    })
                },
            );
            (Vec::new(), task)
        };

        let name_for_modal = found
            .map(|e| e.canonical_name.clone())
            .or_else(|| meta_entry.map(|e| e.canonical_name.clone()))
            .unwrap_or_else(|| trimmed.to_owned());

        self.open_overlay(ActiveOverlay::EditEntity(Box::new(EditEntityModalState {
            doc_id,
            old_canonical: Some(name_for_modal.clone()),
            declared_count,
            name_input: name_for_modal,
            category,
            aliases_input,
            case_sensitive,
            prose_rows,
            selected_prose_blocks: HashSet::new(),
        })));
        Task::batch([
            self.focus_chrome_input_for_pointer(EDIT_ENTITY_NAME_INPUT_ID),
            bg_task,
        ])
    }

    fn commit_entity_save(
        &mut self,
        doc_id: DocId,
        old_canonical: Option<&str>,
        entry: EntityEntry,
        replacements: (&[folio_core::TextReplacement], Option<u64>),
    ) -> bool {
        let (replacements, expected_version) = replacements;
        let Some(tab) = self.active_tab_model_mut() else {
            return false;
        };
        if DocId(tab.doc_id) != doc_id {
            return false;
        }
        let doc_handle = tab.doc.clone();
        let snap = doc_handle.snapshot();
        if expected_version.is_some_and(|ver| snap.version != ver) {
            self.status_toast = "Document changed during rename; try again".into();
            return false;
        }
        let new_name = entry.canonical_name.clone();
        let is_rename = old_canonical.is_some_and(|old| old != new_name);
        let existing_meta = snap.document_metadata();
        let had_meta_entry = existing_meta.is_some_and(|m| {
            old_canonical.is_some_and(|old| {
                m.entities
                    .iter()
                    .any(|e| e.canonical_name.eq_ignore_ascii_case(old))
            })
        });
        let needs_metadata = old_canonical.is_none()
            || had_meta_entry
            || entry.category != EntityCategory::Character
            || !entry.aliases.is_empty()
            || entry.case_sensitive;
        let next_meta = if needs_metadata {
            let mut meta = existing_meta
                .cloned()
                .unwrap_or_else(DocumentMetadata::default);
            let _ = upsert_entity_in_metadata(&mut meta, old_canonical, entry);
            Some(meta)
        } else {
            None
        };

        let edit_count = replacements.len();
        let mutated = if !replacements.is_empty() || next_meta.is_some() {
            doc_handle.edit(EditOrigin::User, |doc| {
                let prev_ver = doc.version();
                let out = doc.apply_text_replacements_and_upsert_metadata(
                    replacements,
                    next_meta,
                    tab.session.cursor,
                );
                let changed = doc.version() != prev_ver;
                if changed {
                    tab.session.cursor = out.new_cursor;
                    tab.session.clear_selection();
                    tab.session.reset_kill_yank_chain();
                    tab.active_word_ghost = None;
                }
                changed
            })
        } else {
            false
        };

        if let Some(old_name) = old_canonical
            && is_rename
            && let Some(tab) = self.active_tab_model_mut()
            && let FocusFilter::Entity {
                ref mut canonical_name,
            } = tab.focus_filter
            && (canonical_name.eq_ignore_ascii_case(old_name)
                || canonical_character_name(canonical_name).0
                    == canonical_character_name(old_name).0)
        {
            *canonical_name = new_name.clone();
        }

        self.entities_inspector.selected_entity = Some(new_name.clone());
        if mutated {
            self.sync_metadata_editors_for_doc(doc_id);
            self.mark_document_dirty(doc_id);
            self.refresh_entity_occurrences_cache();
        }
        self.status_toast = if let Some(old) = old_canonical
            && is_rename
        {
            format!("Renamed {old} to {new_name} ({edit_count} edits)")
        } else {
            format!("Saved entity {new_name}")
        };
        true
    }

    fn apply_async_entity_rename_plan(&mut self, payload: AsyncRenamePlanPayload) -> Task<Message> {
        let _ = self.commit_entity_save(
            payload.doc_id,
            Some(&payload.old_canonical),
            payload.entry,
            (&payload.replacements, Some(payload.expected_version)),
        );
        self.focus_editor()
    }

    fn save_edit_entity(&mut self) -> Task<Message> {
        let Some(current) = self.overlay.as_edit_entity() else {
            return Task::none();
        };
        if current.name_input.trim().is_empty() {
            self.status_toast = "Enter an entity name".into();
            return Task::none();
        }
        let ed = match std::mem::take(&mut self.overlay) {
            ActiveOverlay::EditEntity(ed) => *ed,
            other => {
                self.overlay = other;
                return Task::none();
            }
        };
        let Some(doc_id) = self.active_doc_id() else {
            return Task::none();
        };
        if ed.doc_id != doc_id {
            return Task::none();
        }
        let new_name = ed.name_input.trim().to_owned();
        let aliases = parse_aliases_csv(&ed.aliases_input, &new_name);
        let entry = EntityEntry {
            canonical_name: new_name.clone(),
            category: ed.category,
            aliases,
            case_sensitive: ed.case_sensitive,
        };

        let Some(snap) = self.active_tab_model().map(|tab| tab.doc.snapshot()) else {
            return Task::none();
        };
        let is_rename = ed
            .old_canonical
            .as_deref()
            .is_some_and(|old| old != new_name);
        let replacements = if let Some(ref old_name) = ed.old_canonical
            && is_rename
        {
            let idx_snap = self.services.entity_cache.snapshot();
            if idx_snap.doc_id == doc_id.0
                && idx_snap.doc_version == snap.version
                && self.services.entity_cache.revision() > 0
            {
                plan_entity_rename_from_index(
                    &snap,
                    &idx_snap,
                    old_name,
                    &new_name,
                    &ed.selected_prose_blocks,
                )
                .text_replacements
            } else if snap.block_count() <= SYNC_COLD_ENTITY_SCAN_MAX_BLOCKS {
                plan_entity_rename(&snap, old_name, &new_name, &ed.selected_prose_blocks)
                    .text_replacements
            } else {
                let old_owned = old_name.clone();
                self.status_toast = format!("Planning rename for {old_owned}…");
                let bg_task = spawn_async_rename_plan(
                    doc_id,
                    snap,
                    old_owned,
                    new_name,
                    (entry, ed.selected_prose_blocks),
                );
                return Task::batch([self.focus_editor(), bg_task]);
            }
        } else {
            Vec::new()
        };

        let _ = self.commit_entity_save(
            doc_id,
            ed.old_canonical.as_deref(),
            entry,
            (&replacements, None),
        );
        self.focus_editor()
    }

    fn screenplay_timing_summary(&self) -> Option<String> {
        let open = self.active_document()?;
        open.doc.read(|doc| {
            if doc.script_block_count() == 0 {
                return None;
            }
            let scenes = doc.scene_heading_count();
            let active_h = (doc.total_height() - doc.omitted_height_px()).max(0.0);
            let page_h = f64::from(screenplay_page_body_height_px(&self.typo)).max(1.0);
            let pages = (active_h / page_h).max(0.1);
            let mins = pages.round().max(1.0) as usize;
            let s_unit = if scenes == 1 { "scene" } else { "scenes" };
            Some(format!("{scenes} {s_unit} · ~{pages:.1} pg · ~{mins} min"))
        })
    }

    pub(super) fn view_entities_inspector_drawer(&self) -> Element<'_, Message> {
        let p = self.active_theme().palette();
        let Some(doc_id) = self.active_doc_id() else {
            return text("No active document")
                .size(12.0)
                .color(kit::rgba(p.muted_ink))
                .into();
        };

        let snap = self.services.entity_cache.snapshot();
        let all_entities = if snap.doc_id == doc_id.0 {
            snap.entities.as_slice()
        } else {
            &[]
        };

        let entity_word = if all_entities.len() == 1 {
            "entity"
        } else {
            "entities"
        };
        let header_row = row![
            text(format!("{} {entity_word}", all_entities.len()))
                .size(11.0)
                .color(kit::rgba(p.muted_ink)),
            space::horizontal(),
            kit::with_id(
                ENTITIES_ADD_BTN_ID,
                kit::subtle_button(
                    "+ Add",
                    Message::EntitiesInspector(EntitiesInspectorAction::OpenAdd),
                    p,
                ),
            ),
        ]
        .spacing(6)
        .align_y(Alignment::Center);

        let filter_pills = self.view_entity_filter_pills();

        let mut col = column![header_row, filter_pills].spacing(8);
        if let Some(timing) = self.screenplay_timing_summary() {
            col = col.push(
                container(text(timing).size(10.5).color(kit::rgba(p.muted_ink)))
                    .id(Id::new(ENTITIES_SCRIPT_TIMING_ID))
                    .padding([4, 8])
                    .width(Length::Fill)
                    .style(move |_| kit::tinted_band_surface(p)),
            );
        }
        col = col.push(self.view_entities_list(all_entities));
        col.height(Length::Fill).into()
    }

    fn view_entity_filter_pills(&self) -> Element<'_, Message> {
        let p = self.active_theme().palette();
        let active = self.entities_inspector.filter;
        let top_row = kit::segmented_control(
            [
                SegmentOption {
                    label: "All",
                    active: active == EntityFilter::All,
                    on_press: Message::EntitiesInspector(EntitiesInspectorAction::SetFilter(
                        EntityFilter::All,
                    )),
                    id: Some(ENTITIES_FILTER_ALL_ID),
                },
                SegmentOption {
                    label: "Characters",
                    active: active == EntityFilter::Category(EntityCategory::Character),
                    on_press: Message::EntitiesInspector(EntitiesInspectorAction::SetFilter(
                        EntityFilter::Category(EntityCategory::Character),
                    )),
                    id: Some(ENTITIES_FILTER_CHARACTERS_ID),
                },
                SegmentOption {
                    label: "Locations",
                    active: active == EntityFilter::Category(EntityCategory::Location),
                    on_press: Message::EntitiesInspector(EntitiesInspectorAction::SetFilter(
                        EntityFilter::Category(EntityCategory::Location),
                    )),
                    id: Some(ENTITIES_FILTER_LOCATIONS_ID),
                },
            ],
            true,
            p,
        );
        let bottom_row = kit::segmented_control(
            [
                SegmentOption {
                    label: "Concepts",
                    active: active == EntityFilter::Category(EntityCategory::Concept),
                    on_press: Message::EntitiesInspector(EntitiesInspectorAction::SetFilter(
                        EntityFilter::Category(EntityCategory::Concept),
                    )),
                    id: Some(ENTITIES_FILTER_CONCEPTS_ID),
                },
                SegmentOption {
                    label: "Terms",
                    active: active == EntityFilter::Category(EntityCategory::Term),
                    on_press: Message::EntitiesInspector(EntitiesInspectorAction::SetFilter(
                        EntityFilter::Category(EntityCategory::Term),
                    )),
                    id: Some(ENTITIES_FILTER_TERMS_ID),
                },
            ],
            true,
            p,
        );
        column![top_row, bottom_row].spacing(4).into()
    }

    fn view_entities_list(&self, entities: &[EntityStats]) -> Element<'_, Message> {
        let p = self.active_theme().palette();
        let filtered: Vec<&EntityStats> = entities
            .iter()
            .filter(|e| self.entities_inspector.filter.matches(e.category))
            .collect();

        if filtered.is_empty() {
            return text("No entities yet. Type [[Name]] in the editor or click + Add.")
                .size(12.0)
                .color(kit::rgba(p.muted_ink))
                .into();
        }

        let active_focus = self.active_tab_model().and_then(|t| match &t.focus_filter {
            FocusFilter::Entity { canonical_name } => Some(canonical_name.as_str()),
            _ => None,
        });
        let selected_name = self.entities_inspector.selected_entity.as_deref();

        let shown = filtered.len().min(MAX_RENDERED_ENTITY_ROWS);
        let mut list = column![].spacing(6);
        for (idx, entity) in filtered.iter().take(shown).enumerate() {
            let is_focused = active_focus
                .is_some_and(|f| f.eq_ignore_ascii_case(&entity.canonical_name));
            let is_selected = selected_name
                .is_some_and(|s| s.eq_ignore_ascii_case(&entity.canonical_name));
            let name_col = if is_focused || is_selected {
                p.accent
            } else {
                p.ink
            };

            let select_btn = button(
                column![
                    text(truncate(&entity.canonical_name, 22))
                        .size(12.5)
                        .color(kit::rgba(name_col)),
                    text(format_entity_subtitle(entity))
                        .size(10.5)
                        .color(kit::rgba(p.muted_ink)),
                ]
                .spacing(2),
            )
            .width(Length::Fill)
            .padding([6, 6])
            .style(move |_, status| kit::nav_item_style(is_selected, status, p))
            .on_press(Message::EntitiesInspector(
                EntitiesInspectorAction::SelectEntity(Some(entity.canonical_name.clone())),
            ));

            let focus_msg = if is_focused {
                Message::ClearFocusFilter
            } else {
                Message::SetFocusFilter(FocusFilter::Entity {
                    canonical_name: entity.canonical_name.clone(),
                })
            };
            let focus_btn = if is_focused {
                kit::accent_chip("Focus", focus_msg, p)
            } else {
                kit::subtle_button("Focus", focus_msg, p)
            };
            let edit_btn = kit::subtle_button(
                "Edit",
                Message::EntitiesInspector(EntitiesInspectorAction::OpenEdit(
                    entity.canonical_name.clone(),
                )),
                p,
            );

            let row_item = row![
                container(select_btn)
                    .id(Id::from(format!("entity-row-{idx}")))
                    .width(Length::Fill),
                container(focus_btn).id(Id::from(format!("entity-focus-{idx}"))),
                container(edit_btn).id(Id::from(format!("entity-edit-{idx}"))),
            ]
            .spacing(4)
            .align_y(Alignment::Center)
            .padding(Padding {
                top: 2.0,
                right: 8.0,
                bottom: 2.0,
                left: 0.0,
            });
            list = list.push(row_item);

            if is_selected {
                list = list.push(self.view_entity_occurrences(entity));
            }
        }

        crate::kinetic_scrollable::kinetic_scrollable(list)
            .height(Length::Fill)
            .into()
    }

    fn view_entity_occurrences(&self, entity: &EntityStats) -> Element<'_, Message> {
        let p = self.active_theme().palette();
        let active_doc = self.active_doc_id();
        let cached_rows = self
            .entities_inspector
            .cached_occurrences
            .as_ref()
            .filter(|c| {
                active_doc == Some(c.doc_id)
                    && c.entity_key.eq_ignore_ascii_case(&entity.canonical_name)
            })
            .map(|c| c.rows.as_slice())
            .unwrap_or(&[]);

        if cached_rows.is_empty() {
            return container(
                text("No occurrences in document yet.")
                    .size(10.5)
                    .color(kit::rgba(p.muted_ink)),
            )
            .padding([4, 10])
            .into();
        }

        let mut col = column![].spacing(2);
        for (idx, (block_idx, kind_label, preview)) in cached_rows.iter().enumerate() {
            let row_btn = button(
                row![
                    text(format!("B{} · {kind_label}", block_idx + 1))
                        .size(10.0)
                        .color(kit::rgba(p.accent)),
                    text(preview.as_str())
                        .size(10.5)
                        .color(kit::rgba(p.muted_ink)),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .width(Length::Fill)
            .padding([3, 6])
            .style(move |_, status| kit::nav_item_style(false, status, p))
            .on_press(Message::JumpToBlock(*block_idx));

            col = col.push(
                container(row_btn)
                    .id(Id::from(format!("entity-occ-{idx}")))
                    .width(Length::Fill),
            );
        }

        container(col)
            .padding(Padding {
                top: 2.0,
                right: 10.0,
                bottom: 6.0,
                left: 10.0,
            })
            .style(move |_| kit::tinted_band_surface(p))
            .width(Length::Fill)
            .into()
    }

    pub(super) fn view_edit_entity_modal<'a>(
        &'a self,
        ed: &'a EditEntityModalState,
    ) -> Element<'a, Message> {
        let p = self.active_theme().palette();
        let title_str = if ed.old_canonical.is_some() {
            "Edit Entity"
        } else {
            "Add Entity"
        };
        let subtitle = match &ed.old_canonical {
            Some(old) => format!(
                "{old} · {} declared · {} prose blocks",
                ed.declared_count,
                ed.prose_rows.len()
            ),
            None => "Add an entity definition to Document Metadata".to_owned(),
        };

        let header = row![
            column![
                text(title_str).size(15.0).color(kit::rgba(p.ink)),
                text(subtitle).size(11.0).color(kit::rgba(p.muted_ink)),
            ]
            .spacing(3)
            .width(Length::Fill),
            kit::subtle_button(
                "×",
                Message::EntitiesInspector(EntitiesInspectorAction::CancelEdit),
                p,
            ),
        ]
        .spacing(8)
        .align_y(Alignment::Start);

        let name_field = kit::labeled_field(
            "Canonical name",
            kit::text_field(
                "Enter entity name…",
                &ed.name_input,
                |v| Message::EntitiesInspector(EntitiesInspectorAction::NameChanged(v)),
                p,
            )
            .id(Id::new(EDIT_ENTITY_NAME_INPUT_ID))
            .on_submit(Message::EntitiesInspector(
                EntitiesInspectorAction::SaveEntity,
            )),
            p,
        );

        let resp = self.responsive_metrics();
        let card_w = resp.clamp_popover_width(480.0);
        let pad = resp.modal_padding();
        let max_card_h = (resp.window_size.height - 16.0).max(180.0);
        let max_middle_h = (max_card_h - f32::from(pad) * 2.0 - 140.0).max(60.0);

        let cat_row = view_entity_category_picker(ed.category, card_w < 380.0, p);
        let category_field = kit::labeled_field("Category", cat_row, p);

        let aliases_field = kit::labeled_field(
            "Aliases (comma-separated)",
            kit::text_field(
                "e.g. Mara, The Captain",
                &ed.aliases_input,
                |v| Message::EntitiesInspector(EntitiesInspectorAction::AliasesChanged(v)),
                p,
            )
            .id(Id::new(EDIT_ENTITY_ALIASES_INPUT_ID))
            .on_submit(Message::EntitiesInspector(
                EntitiesInspectorAction::SaveEntity,
            )),
            p,
        );

        let case_toggle = container(kit::checkbox_option(
            ed.case_sensitive,
            "Match case strictly".to_owned(),
            |flag| Message::EntitiesInspector(EntitiesInspectorAction::CaseSensitiveToggled(flag)),
            p,
        ))
        .id(Id::new(EDIT_ENTITY_CASE_TOGGLE_ID));

        let is_rename = ed
            .old_canonical
            .as_deref()
            .is_some_and(|old| !ed.name_input.trim().is_empty() && old != ed.name_input.trim());
        let save_label = if is_rename {
            "Save & Rename"
        } else {
            "Save Entity"
        };

        let footer = row![
            space::horizontal(),
            kit::with_id(
                EDIT_ENTITY_CANCEL_ID,
                kit::secondary_button(
                    "Cancel",
                    Message::EntitiesInspector(EntitiesInspectorAction::CancelEdit),
                    p,
                ),
            ),
            kit::with_id(
                EDIT_ENTITY_SAVE_ID,
                kit::primary_button(
                    save_label,
                    Message::EntitiesInspector(EntitiesInspectorAction::SaveEntity),
                    p,
                ),
            ),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        let mut middle = column![name_field, category_field, aliases_field, case_toggle].spacing(10);
        if ed.old_canonical.is_some() {
            middle = middle.push(self.view_edit_entity_prose_mentions(ed));
        }

        let body = column![
            header,
            kit::hairline_h(p.border),
            container(scrollable(middle).height(Length::Shrink))
                .width(Length::Fill)
                .max_height(max_middle_h),
            kit::hairline_h(p.border),
            footer,
        ]
        .spacing(if resp.is_short_height() { 8 } else { 10 });

        let card = container(body)
            .id(Id::new(EDIT_ENTITY_MODAL_ID))
            .width(Length::Fixed(card_w))
            .max_height(max_card_h)
            .padding(pad)
            .style(move |_| kit::elevated_popover_surface(p));

        crate::motion_widgets::modal_dialog_animated(
            card,
            self.window_outer_radius(),
            0.24,
            self.motion.modal_appear.value(),
            Message::EntitiesInspector(EntitiesInspectorAction::CancelEdit),
        )
    }

    fn view_edit_entity_prose_mentions<'a>(
        &'a self,
        ed: &'a EditEntityModalState,
    ) -> Element<'a, Message> {
        let p = self.active_theme().palette();
        if ed.prose_rows.is_empty() {
            return text("No plain-prose mentions found for opt-in rename.")
                .size(11.5)
                .color(kit::rgba(p.muted_ink))
                .into();
        }

        let mut header = row![
            text(format!(
                "Plain-prose mentions ({}, opt-in rename)",
                ed.prose_rows.len()
            ))
            .size(11.5)
            .color(kit::rgba(p.muted_ink)),
            space::horizontal(),
        ]
        .spacing(6)
        .align_y(Alignment::Center);

        if ed.prose_rows.len() > 1 {
            header = header
                .push(kit::with_id(
                    EDIT_ENTITY_SELECT_ALL_ID,
                    kit::subtle_button(
                        "Select all",
                        Message::EntitiesInspector(EntitiesInspectorAction::SelectAllProseMentions),
                        p,
                    ),
                ))
                .push(kit::with_id(
                    EDIT_ENTITY_CLEAR_ALL_ID,
                    kit::subtle_button(
                        "Clear",
                        Message::EntitiesInspector(EntitiesInspectorAction::ClearProseMentions),
                        p,
                    ),
                ));
        }

        let mut mentions_col = column![].spacing(6);
        for row_m in ed.prose_rows.iter().take(120) {
            let checked = ed.selected_prose_blocks.contains(&row_m.block_idx);
            let blk_num = row_m.block_idx + 1;
            let meta = if row_m.match_count > 1 {
                format!("Block\u{00a0}{blk_num} · {}×", row_m.match_count)
            } else {
                format!("Block\u{00a0}{blk_num}")
            };
            let clean_snippet = row_m.snippet.trim_end_matches(['.', '…']);
            let trimmed_snippet = truncate(clean_snippet, 46);
            let label = format!("{trimmed_snippet}  ({meta})");
            let blk_idx = row_m.block_idx;
            let cb = kit::checkbox_option(
                checked,
                label,
                move |_| {
                    Message::EntitiesInspector(EntitiesInspectorAction::ToggleProseMention(blk_idx))
                },
                p,
            );
            mentions_col = mentions_col.push(
                container(cb)
                    .id(Id::from(format!("edit-entity-prose-{blk_idx}")))
                    .padding(Padding {
                        top: 2.0,
                        right: 10.0,
                        bottom: 2.0,
                        left: 2.0,
                    }),
            );
        }

        let list_h = ((ed.prose_rows.len() as f32) * 32.0).clamp(52.0, 180.0);
        let list_box = container(scrollable(mentions_col).height(Length::Fixed(list_h)))
            .width(Length::Fill)
            .padding([8, 8])
            .style(move |_| kit::tinted_band_surface(p));

        column![header, list_box].spacing(6).into()
    }
}

fn view_entity_category_picker<'a>(
    active_cat: EntityCategory,
    two_by_two: bool,
    p: crate::theme::ThemePalette,
) -> Element<'a, Message> {
    let make_opt = |cat: EntityCategory| SegmentOption {
        label: cat.label(),
        active: active_cat == cat,
        on_press: Message::EntitiesInspector(EntitiesInspectorAction::CategoryChanged(cat)),
        id: Some(category_button_id(cat)),
    };
    if two_by_two {
        column![
            kit::segmented_control(
                [EntityCategory::Character, EntityCategory::Location].map(make_opt),
                true,
                p,
            ),
            kit::segmented_control(
                [EntityCategory::Concept, EntityCategory::Term].map(make_opt),
                true,
                p,
            ),
        ]
        .spacing(6)
        .into()
    } else {
        kit::segmented_control(EntityCategory::ALL.map(make_opt), true, p)
    }
}
