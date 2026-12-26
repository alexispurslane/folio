//! Unified caret-anchored autocomplete trigger detection, screenplay candidate ranking,
//! acceptance, and popup UI shared seamlessly with `[@` citation autocomplete.

use super::{ActiveOverlay, FolioApp, ManualAutocompleteEntry, Message};
use crate::block_picker::block_type_stable_key;
use crate::kit;
use crate::workspace::PaneId;
use folio_cite::SearchHit;
use folio_core::{
    BlockData, BlockType, CitationTrigger, DocPos, DocumentBuffer, DocumentMetadata, EditOrigin,
    EntityCategory, EntityEntry, EntityIndexSnapshot, EntityTrigger, ScriptElementKind,
    detect_active_citation_trigger, detect_active_entity_trigger, detect_active_slash_trigger,
    upsert_entity_in_metadata,
};
use folio_typo::Rect;
use iced::widget::{Id, button, column, container, row, space, text};
use iced::{Alignment, Element, Length, Task};
use std::ops::Range;
use std::sync::atomic::Ordering;

/// Stable semantic widget ID for the floating caret-anchored autocomplete popup.
pub const AUTOCOMPLETE_POPUP_ID: &str = "autocomplete-popup";

const MAX_SCRIPT_CANDIDATES: usize = 8;

const SCENE_INTRO_OPTIONS: &[(&str, &str)] = &[
    ("INT. ", "Interior"),
    ("EXT. ", "Exterior"),
    ("INT./EXT. ", "Interior / Exterior"),
    ("I/E. ", "Interior / Exterior (short)"),
];

const COMPLETED_SCENE_INTROS: &[&str] = &[
    "INT./EXT.",
    "EXT./INT.",
    "INT/EXT.",
    "EXT/INT.",
    "I/E.",
    "INT.",
    "EXT.",
];

const SCENE_TIME_OPTIONS: &[&str] = &[
    "DAY",
    "NIGHT",
    "LATER",
    "CONTINUOUS",
    "MOMENTS LATER",
    "MORNING",
    "EVENING",
];

const CHARACTER_EXTENSION_OPTIONS: &[(&str, &str)] = &[
    ("(V.O.)", "Voice-over"),
    ("(O.S.)", "Off-screen"),
    ("(O.C.)", "Off-camera"),
    ("(CONT'D)", "Continued"),
    ("(PRE-LAP)", "Pre-lap audio"),
];

/// Closed union of all caret-anchored autocomplete triggers across prose and screenplay blocks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutocompleteTrigger {
    Citation {
        block_idx: usize,
        raw_range: Range<usize>,
        query: String,
    },
    Entity {
        block_idx: usize,
        raw_range: Range<usize>,
        query: String,
    },
    SceneIntro {
        block_idx: usize,
        raw_range: Range<usize>,
        prefix: String,
    },
    SceneLocation {
        block_idx: usize,
        raw_range: Range<usize>,
        prefix: String,
    },
    SceneTime {
        block_idx: usize,
        raw_range: Range<usize>,
        prefix: String,
    },
    CharacterName {
        block_idx: usize,
        raw_range: Range<usize>,
        prefix: String,
    },
    CharacterExtension {
        block_idx: usize,
        raw_range: Range<usize>,
        prefix: String,
    },
    /// `/query` slash command at the start of a block that converts the block type.
    Slash {
        block_idx: usize,
        raw_range: Range<usize>,
        query: String,
    },
}

impl AutocompleteTrigger {
    pub fn from_citation(trig: CitationTrigger) -> Self {
        Self::Citation {
            block_idx: trig.block_idx,
            raw_range: trig.replace_range,
            query: trig.query,
        }
    }

    pub fn from_entity(trig: EntityTrigger) -> Self {
        Self::Entity {
            block_idx: trig.block_idx,
            raw_range: trig.replace_range,
            query: trig.query,
        }
    }

    pub fn block_idx(&self) -> usize {
        match self {
            Self::Citation { block_idx, .. }
            | Self::Entity { block_idx, .. }
            | Self::SceneIntro { block_idx, .. }
            | Self::SceneLocation { block_idx, .. }
            | Self::SceneTime { block_idx, .. }
            | Self::CharacterName { block_idx, .. }
            | Self::CharacterExtension { block_idx, .. }
            | Self::Slash { block_idx, .. } => *block_idx,
        }
    }

    pub fn raw_range(&self) -> Range<usize> {
        match self {
            Self::Citation { raw_range, .. }
            | Self::Entity { raw_range, .. }
            | Self::SceneIntro { raw_range, .. }
            | Self::SceneLocation { raw_range, .. }
            | Self::SceneTime { raw_range, .. }
            | Self::CharacterName { raw_range, .. }
            | Self::CharacterExtension { raw_range, .. }
            | Self::Slash { raw_range, .. } => raw_range.clone(),
        }
    }

    fn header_label(&self) -> &'static str {
        match self {
            Self::Citation { .. } => "Cite",
            Self::Entity { .. } => "Entity",
            Self::SceneIntro { .. } => "Scene intro",
            Self::SceneLocation { .. } => "Location",
            Self::SceneTime { .. } => "Time of day",
            Self::CharacterName { .. } => "Character",
            Self::CharacterExtension { .. } => "Extension",
            Self::Slash { .. } => "Turn into",
        }
    }
}

/// One candidate row inside entity or screenplay autocomplete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptAutocompleteCandidate {
    pub label: String,
    pub insert_text: String,
    pub detail: Option<String>,
    /// Explicit metadata entry recorded in `DocumentMetadata::entities` on acceptance
    /// (only set for non-default `Location | Concept | Term` creation rows so bare/Character
    /// insertions never mutate `DocumentMetadata`).
    pub create_entity: Option<EntityEntry>,
}

/// Mode-specific candidate payload stored inside the unified `AutocompleteState`.
#[derive(Debug, Clone)]
pub(super) enum AutocompletePayload {
    Citation {
        manual_link: Option<ManualAutocompleteEntry>,
        hits: Vec<SearchHit>,
        exact_url_match: bool,
    },
    Script {
        candidates: Vec<ScriptAutocompleteCandidate>,
    },
    /// Block types offered by the `/query` slash command, best match first.
    BlockTypes { candidates: Vec<BlockType> },
}

/// Active unified caret-anchored autocomplete popup state (serving citations and screenplay blocks).
#[derive(Debug, Clone)]
pub(crate) struct AutocompleteState {
    pub(super) pane_id: PaneId,
    pub(super) trigger: AutocompleteTrigger,
    pub(super) caret_rect: Rect,
    pub(super) payload: AutocompletePayload,
    pub(super) selected: usize,
}

impl AutocompleteState {
    pub(super) fn is_slash_empty_grid(&self) -> bool {
        matches!(
            (&self.trigger, &self.payload),
            (
                AutocompleteTrigger::Slash { query, .. },
                AutocompletePayload::BlockTypes { .. }
            ) if query.trim().is_empty()
        )
    }

    pub(super) fn total_items(&self) -> usize {
        match &self.payload {
            AutocompletePayload::Citation {
                manual_link, hits, ..
            } => usize::from(manual_link.is_some()) + hits.len(),
            AutocompletePayload::Script { candidates } => candidates.len(),
            AutocompletePayload::BlockTypes { candidates } => {
                if self.is_slash_empty_grid() {
                    crate::block_picker::build_default_picker_grid(candidates).len()
                } else {
                    candidates.len()
                }
            }
        }
    }

    pub(super) fn snapshot_keys(&self) -> Vec<String> {
        match &self.payload {
            AutocompletePayload::Citation {
                manual_link, hits, ..
            } => {
                let mut keys = Vec::with_capacity(usize::from(manual_link.is_some()) + hits.len());
                if let Some(manual) = manual_link {
                    keys.push(manual.preview_cite_key.clone());
                }
                keys.extend(hits.iter().map(|h| h.cite_key.clone()));
                keys
            }
            AutocompletePayload::Script { candidates } => {
                candidates.iter().map(|c| c.insert_text.clone()).collect()
            }
            AutocompletePayload::BlockTypes { candidates } => candidates
                .iter()
                .map(|&bt| block_type_stable_key(bt).to_owned())
                .collect(),
        }
    }
}

fn find_last_scene_time_separator(before: &str) -> Option<(usize, usize)> {
    const SEPARATORS: [&str; 3] = [" - ", " \u{2013} ", " \u{2014} "];
    SEPARATORS
        .iter()
        .filter_map(|sep| before.rfind(sep).map(|idx| (idx, sep.len())))
        .max_by_key(|&(idx, _)| idx)
}

fn completed_intro_end(before: &str) -> Option<usize> {
    let lead = before.len() - before.trim_start().len();
    let trimmed = &before[lead..];
    for &intro in COMPLETED_SCENE_INTROS {
        if trimmed.len() <= intro.len() {
            continue;
        }
        let Some(head) = trimmed.get(..intro.len()) else {
            continue;
        };
        if !head.eq_ignore_ascii_case(intro) {
            continue;
        }
        let after = &trimmed[intro.len()..];
        let ws_len = after.len() - after.trim_start().len();
        if ws_len > 0 {
            return Some(lead + intro.len() + ws_len);
        }
    }
    None
}

fn detect_scene_heading_trigger(
    block_idx: usize,
    text: &str,
    offset: usize,
) -> Option<AutocompleteTrigger> {
    let before = text.get(..offset)?;
    if let Some((sep_idx, sep_len)) = find_last_scene_time_separator(before) {
        let sep_end = sep_idx + sep_len;
        return Some(AutocompleteTrigger::SceneTime {
            block_idx,
            raw_range: sep_end..offset,
            prefix: before[sep_end..].trim_start().to_owned(),
        });
    }
    if let Some(loc_start) = completed_intro_end(before) {
        return Some(AutocompleteTrigger::SceneLocation {
            block_idx,
            raw_range: loc_start..offset,
            prefix: before[loc_start..].to_owned(),
        });
    }
    Some(AutocompleteTrigger::SceneIntro {
        block_idx,
        raw_range: 0..offset,
        prefix: before.to_owned(),
    })
}

fn detect_character_trigger(
    block_idx: usize,
    text: &str,
    offset: usize,
) -> Option<AutocompleteTrigger> {
    let before = text.get(..offset)?;
    if let Some(paren_idx) = before.rfind('(') {
        if !before[paren_idx + 1..].contains(')') {
            let end = if text[offset..].starts_with(')') {
                offset + 1
            } else {
                offset
            };
            return Some(AutocompleteTrigger::CharacterExtension {
                block_idx,
                raw_range: paren_idx..end,
                prefix: before[paren_idx + 1..].to_owned(),
            });
        }
        return None;
    }
    Some(AutocompleteTrigger::CharacterName {
        block_idx,
        raw_range: 0..offset,
        prefix: before.to_owned(),
    })
}

/// Detects the active caret-anchored autocomplete trigger at `cursor`.
///
/// Always checks `[@` citation triggers first so citations inside screenplay blocks
/// (such as `Dialogue` or `Action`) still trigger citation autocomplete.
pub fn detect_active_autocomplete_trigger(
    doc: &DocumentBuffer,
    cursor: DocPos,
) -> Option<AutocompleteTrigger> {
    let pos = doc.clamp_pos(cursor);
    let data = &doc.block(pos.block).data;
    if !data.supports_inline_markdown() {
        return None;
    }
    let slice = doc.block_text(pos.block);
    if let Some(mut trig) = detect_active_citation_trigger(&slice, pos.offset) {
        trig.block_idx = pos.block;
        return Some(AutocompleteTrigger::from_citation(trig));
    }
    if let Some(mut trig) = detect_active_entity_trigger(&slice, pos.offset) {
        trig.block_idx = pos.block;
        return Some(AutocompleteTrigger::from_entity(trig));
    }
    if BlockType::convertible_all().contains(&data.block_type())
        && let Some((raw_range, query)) = detect_active_slash_trigger(&slice, pos.offset)
    {
        return Some(AutocompleteTrigger::Slash {
            block_idx: pos.block,
            raw_range,
            query: query.to_owned(),
        });
    }
    match data {
        BlockData::Script {
            kind: ScriptElementKind::SceneHeading,
            ..
        } => detect_scene_heading_trigger(pos.block, &slice, pos.offset),
        BlockData::Script {
            kind: ScriptElementKind::Character,
            ..
        } => detect_character_trigger(pos.block, &slice, pos.offset),
        _ => None,
    }
}

fn filter_ranked_strings<T, F>(items: &[T], prefix: &str, mut key_fn: F) -> Vec<usize>
where
    F: FnMut(&T) -> &str,
{
    let needle = prefix.trim().to_uppercase();
    if needle.is_empty() {
        return (0..items.len()).take(MAX_SCRIPT_CANDIDATES).collect();
    }
    let mut prefix_hits = Vec::new();
    let mut sub_hits = Vec::new();
    for (idx, item) in items.iter().enumerate() {
        let upper = key_fn(item).to_uppercase();
        if upper.starts_with(&needle) {
            prefix_hits.push(idx);
        } else if upper.contains(&needle) {
            sub_hits.push(idx);
        }
    }
    prefix_hits.extend(sub_hits);
    prefix_hits.truncate(MAX_SCRIPT_CANDIDATES);
    prefix_hits
}

fn character_candidate_detail(
    snapshot: &EntityIndexSnapshot,
    name: &str,
    is_top_predicted: bool,
) -> Option<String> {
    if is_top_predicted {
        return Some("Next speaker".to_owned());
    }
    let ci = snapshot
        .characters
        .binary_search_by(|c| c.canonical_name.as_str().cmp(name))
        .ok()?;
    let lines = snapshot.characters[ci].line_count;
    let unit = if lines == 1 { "line" } else { "lines" };
    Some(format!("{lines} {unit}"))
}

/// Builds ranked screenplay autocomplete candidates for `trigger` from `snapshot` in `O(C + L)`.
pub fn build_script_candidates(
    trigger: &AutocompleteTrigger,
    snapshot: &EntityIndexSnapshot,
) -> Vec<ScriptAutocompleteCandidate> {
    match trigger {
        AutocompleteTrigger::Citation { .. } | AutocompleteTrigger::Slash { .. } => Vec::new(),
        AutocompleteTrigger::Entity { query, .. } => build_entity_candidates(query, snapshot),
        AutocompleteTrigger::SceneIntro { prefix, .. } => {
            let needle = prefix.trim_start().to_uppercase();
            SCENE_INTRO_OPTIONS
                .iter()
                .filter(|(opt, _)| needle.is_empty() || opt.starts_with(&needle))
                .map(|&(opt, desc)| ScriptAutocompleteCandidate {
                    label: opt.trim_end().to_owned(),
                    insert_text: opt.to_owned(),
                    detail: Some(desc.to_owned()),
                    create_entity: None,
                })
                .collect()
        }
        AutocompleteTrigger::SceneLocation { prefix, .. } => {
            let indices = filter_ranked_strings(&snapshot.locations, prefix, |l| l.name.as_str());
            indices
                .into_iter()
                .map(|i| {
                    let loc = &snapshot.locations[i];
                    let detail = match (loc.int_count, loc.ext_count) {
                        (i_c, 0) => format!("{i_c} INT"),
                        (0, e_c) => format!("{e_c} EXT"),
                        (i_c, e_c) => format!("{i_c} INT · {e_c} EXT"),
                    };
                    ScriptAutocompleteCandidate {
                        label: loc.name.clone(),
                        insert_text: loc.name.clone(),
                        detail: Some(detail),
                        create_entity: None,
                    }
                })
                .collect()
        }
        AutocompleteTrigger::SceneTime { prefix, .. } => {
            let indices = filter_ranked_strings(SCENE_TIME_OPTIONS, prefix, |s| s);
            indices
                .into_iter()
                .map(|i| {
                    let opt = SCENE_TIME_OPTIONS[i];
                    ScriptAutocompleteCandidate {
                        label: opt.to_owned(),
                        insert_text: opt.to_owned(),
                        detail: None,
                        create_entity: None,
                    }
                })
                .collect()
        }
        AutocompleteTrigger::CharacterName {
            block_idx, prefix, ..
        } => {
            let predicted = snapshot.predict_next_character(*block_idx);
            let indices = filter_ranked_strings(&predicted, prefix, String::as_str);
            let empty_prefix = prefix.trim().is_empty();
            indices
                .into_iter()
                .enumerate()
                .map(|(rank, i)| {
                    let name = &predicted[i];
                    let is_top_predicted = empty_prefix && rank == 0 && predicted.len() >= 2;
                    let detail = character_candidate_detail(snapshot, name, is_top_predicted);
                    ScriptAutocompleteCandidate {
                        label: name.clone(),
                        insert_text: name.clone(),
                        detail,
                        create_entity: None,
                    }
                })
                .collect()
        }
        AutocompleteTrigger::CharacterExtension { prefix, .. } => {
            let needle = prefix.trim().trim_start_matches('(').to_uppercase();
            CHARACTER_EXTENSION_OPTIONS
                .iter()
                .filter(|(opt, _)| {
                    needle.is_empty() || opt.trim_start_matches('(').starts_with(&needle)
                })
                .map(|&(opt, desc)| ScriptAutocompleteCandidate {
                    label: opt.to_owned(),
                    insert_text: opt.to_owned(),
                    detail: Some(desc.to_owned()),
                    create_entity: None,
                })
                .collect()
        }
    }
}

fn build_entity_candidates(
    query: &str,
    snapshot: &EntityIndexSnapshot,
) -> Vec<ScriptAutocompleteCandidate> {
    let trimmed = query.trim();
    let needle = trimmed.to_lowercase();
    let mut prefix_hits = Vec::new();
    let mut sub_hits = Vec::new();

    for entity in &snapshot.entities {
        let low = entity.canonical_name.to_lowercase();
        let alias_prefix = entity
            .aliases
            .iter()
            .any(|a| a.to_lowercase().starts_with(&needle));
        let alias_sub = entity
            .aliases
            .iter()
            .any(|a| a.to_lowercase().contains(&needle));
        if needle.is_empty() || low.starts_with(&needle) || alias_prefix {
            prefix_hits.push(entity);
        } else if low.contains(&needle) || alias_sub {
            sub_hits.push(entity);
        }
    }
    prefix_hits.extend(sub_hits);
    prefix_hits.truncate(MAX_SCRIPT_CANDIDATES);

    let mut out: Vec<ScriptAutocompleteCandidate> = prefix_hits
        .into_iter()
        .map(|entity| {
            let total = entity.total_mentions();
            let detail = if total > 0 {
                format!("{} · {total}", entity.category.label())
            } else {
                entity.category.label().to_owned()
            };
            ScriptAutocompleteCandidate {
                label: entity.canonical_name.clone(),
                insert_text: format!("[[{}]]", entity.canonical_name),
                detail: Some(detail),
                create_entity: None,
            }
        })
        .collect();

    let exact_exists = !trimmed.is_empty()
        && snapshot
            .entities
            .iter()
            .any(|e| e.canonical_name.eq_ignore_ascii_case(trimmed));

    if !trimmed.is_empty() && !exact_exists {
        for cat in EntityCategory::ALL {
            let create_entity = (cat != EntityCategory::Character).then(|| EntityEntry {
                canonical_name: trimmed.to_owned(),
                category: cat,
                aliases: Vec::new(),
                case_sensitive: false,
            });
            out.push(ScriptAutocompleteCandidate {
                label: format!("Create as {}", cat.label()),
                insert_text: format!("[[{trimmed}]]"),
                detail: Some(trimmed.to_owned()),
                create_entity,
            });
        }
    }

    out
}

pub(super) fn replace_autocomplete_trigger_text(
    doc: &mut DocumentBuffer,
    tab: &mut crate::doc_widget::LiveTabModel,
    trigger: &AutocompleteTrigger,
    replacement: &str,
) {
    let b_idx = trigger
        .block_idx()
        .min(doc.block_count().saturating_sub(1));
    let b_len = doc.block_text_len(b_idx);
    let raw_range = trigger.raw_range();
    let start = DocPos::new(b_idx, raw_range.start.min(b_len));
    let end = DocPos::new(b_idx, raw_range.end.min(b_len));
    let cursor_before = tab.session.cursor;
    let out = doc.replace_range(start..end, replacement, cursor_before);
    tab.session.cursor = out.new_cursor;
    tab.session.clear_selection();
}

impl FolioApp {
    pub(super) fn open_or_update_unified_autocomplete(
        &mut self,
        pane_id: PaneId,
        trigger: AutocompleteTrigger,
        caret_rect: Rect,
    ) -> Task<Message> {
        if self.overlay.is_window_modal()
            || self.input.focused_editor_pane.load(Ordering::Acquire) == 0
        {
            self.overlay.close_autocomplete();
            return Task::none();
        }
        if matches!(trigger, AutocompleteTrigger::Slash { .. }) {
            return self.open_or_update_slash_autocomplete(pane_id, trigger, caret_rect);
        }
        if matches!(trigger, AutocompleteTrigger::Citation { .. }) {
            return self.open_or_update_citation_autocomplete(pane_id, trigger, caret_rect);
        }
        let snap = self.services.entity_cache.snapshot();
        let candidates = build_script_candidates(&trigger, &snap);
        if candidates.is_empty() {
            self.overlay.close_autocomplete();
            return Task::none();
        }
        let prev_selected = self
            .overlay
            .as_autocomplete()
            .filter(|prev| {
                std::mem::discriminant(&prev.trigger) == std::mem::discriminant(&trigger)
                    && prev.trigger.block_idx() == trigger.block_idx()
            })
            .map_or(0, |prev| prev.selected.min(candidates.len() - 1));
        self.open_overlay(ActiveOverlay::Autocomplete(Box::new(AutocompleteState {
            pane_id,
            trigger,
            caret_rect,
            payload: AutocompletePayload::Script { candidates },
            selected: prev_selected,
        })));
        Task::none()
    }

    pub(super) fn refresh_open_script_autocomplete(&mut self, doc_id: u64) {
        if !self.active_doc_id().is_some_and(|id| id.0 == doc_id) {
            return;
        }
        let Some(ac) = self.overlay.as_autocomplete_mut() else {
            return;
        };
        if !matches!(ac.payload, AutocompletePayload::Script { .. }) {
            return;
        }
        let snap = self.services.entity_cache.snapshot();
        let candidates = build_script_candidates(&ac.trigger, &snap);
        if candidates.is_empty() {
            self.overlay.close_autocomplete();
            return;
        }
        ac.selected = ac.selected.min(candidates.len() - 1);
        ac.payload = AutocompletePayload::Script { candidates };
    }

    pub(super) fn accept_script_autocomplete(
        &mut self,
        ac: AutocompleteState,
        item_idx: usize,
    ) -> Task<Message> {
        let AutocompletePayload::Script { candidates } = ac.payload else {
            return Task::none();
        };
        let Some(cand) = candidates.get(item_idx) else {
            return Task::none();
        };
        let Some(tab_entry) = self.workspace.active_tab_of(ac.pane_id).cloned() else {
            return Task::none();
        };
        let Some(tab) = self.tab_models.get_mut(&tab_entry.tab_id) else {
            return Task::none();
        };

        let is_scene_intro = matches!(ac.trigger, AutocompleteTrigger::SceneIntro { .. });
        let insert_text = cand.insert_text.clone();
        let create_entity = cand.create_entity.clone();
        let doc_handle = tab.doc.clone();
        let mut updated_metadata = false;
        let next_trigger = doc_handle.edit(EditOrigin::User, |doc| {
            if let Some(entry) = create_entity {
                let b_idx = ac
                    .trigger
                    .block_idx()
                    .min(doc.block_count().saturating_sub(1));
                let b_len = doc.block_text_len(b_idx);
                let raw_range = ac.trigger.raw_range();
                let start = raw_range.start.min(b_len);
                let end = raw_range.end.min(b_len).max(start);
                let mut next_meta = doc
                    .document_metadata()
                    .cloned()
                    .unwrap_or_else(DocumentMetadata::default);
                let _ = upsert_entity_in_metadata(&mut next_meta, None, entry);
                let out = doc.apply_text_replacements_and_upsert_metadata(
                    &[(b_idx, start..end, insert_text)],
                    Some(next_meta),
                    tab.session.cursor,
                );
                tab.session.cursor = out.new_cursor;
                tab.session.clear_selection();
                updated_metadata = true;
            } else {
                replace_autocomplete_trigger_text(doc, tab, &ac.trigger, &insert_text);
            }
            tab.active_word_ghost = None;
            if is_scene_intro {
                detect_active_autocomplete_trigger(doc, tab.session.cursor)
            } else {
                None
            }
        });

        if updated_metadata {
            self.sync_metadata_abstract_editors();
        }
        self.mark_document_dirty(tab_entry.doc_id);
        if let Some(trig @ AutocompleteTrigger::SceneLocation { .. }) = next_trigger {
            return self.open_or_update_unified_autocomplete(ac.pane_id, trig, ac.caret_rect);
        }
        Task::none()
    }

    pub(super) fn view_script_autocomplete<'a>(
        &'a self,
        ac: &'a AutocompleteState,
        candidates: &'a [ScriptAutocompleteCandidate],
    ) -> Element<'a, Message> {
        let p = self.active_theme().palette();
        let mut list = autocomplete_header(ac, p);

        for (idx, cand) in candidates.iter().enumerate() {
            let selected = idx == ac.selected;
            let mut row_inner = row![
                text(cand.label.as_str())
                    .size(12.5)
                    .wrapping(text::Wrapping::None)
                    .color(kit::rgba(if selected { p.accent } else { p.ink })),
                space::horizontal(),
            ]
            .spacing(8)
            .align_y(Alignment::Center);

            if let Some(ref detail) = cand.detail {
                row_inner = row_inner.push(
                    text(detail.as_str())
                        .size(10.5)
                        .wrapping(text::Wrapping::None)
                        .color(kit::rgba(p.muted_ink)),
                );
            }

            let row_btn = button(row_inner)
                .width(Length::Fill)
                .padding([5, 8])
                .style(move |_, status| kit::nav_item_style(selected, status, p))
                .on_press(Message::AcceptAutocompleteIndex(idx));
            list = list.push(
                container(row_btn)
                    .id(Id::from(format!("autocomplete-row-{idx}")))
                    .width(Length::Fill),
            );
        }

        let resp = self.responsive_metrics();
        autocomplete_shell(
            list,
            resp.clamp_popover_width(300.0),
            resp.clamp_popover_height(320.0, 48.0),
            p,
        )
    }
}

/// Builds the popup header (trigger label plus key hint) and its hairline.
pub(super) fn autocomplete_header<'a>(
    ac: &AutocompleteState,
    p: crate::theme::ThemePalette,
) -> iced::widget::Column<'a, Message> {
    column![
        row![
            text(ac.trigger.header_label())
                .size(11.0)
                .color(kit::rgba(p.muted_ink)),
            space::horizontal(),
            text("Tab / Enter")
                .size(10.0)
                .wrapping(text::Wrapping::None)
                .color(kit::rgba(p.muted_ink)),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
        kit::hairline_h(p.border),
    ]
    .spacing(4)
}

/// Wraps popup rows in the shared elevated surface with the stable popup widget id.
pub(super) fn autocomplete_shell<'a>(
    list: iced::widget::Column<'a, Message>,
    width: f32,
    max_height: f32,
    p: crate::theme::ThemePalette,
) -> Element<'a, Message> {
    container(iced::widget::scrollable(list).height(Length::Shrink))
        .id(Id::new(AUTOCOMPLETE_POPUP_ID))
        .width(Length::Fixed(width))
        .max_height(max_height)
        .padding(8)
        .style(move |_| kit::elevated_popover_surface(p))
        .into()
}
