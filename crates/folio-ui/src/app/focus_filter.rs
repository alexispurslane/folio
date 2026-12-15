//! Ephemeral per-pane Focus Filter (Entity Focus Pass and Block Flag focus),
//! caret entity/speaker detection, turn-by-turn stepping, and quiet canvas stepper bar.

use super::{FolioApp, Message, WorkerEvent};
use crate::kit;
use crate::render_list::FocusFilter;
use crate::workspace::{DocId, PaneId};
use folio_core::{
    BlockData, BlockFlags, DocPos, DocumentBuffer, DocumentSnapshot, EntityFocusMatcher,
    EntityOccurrenceKind, EntityStats, ScriptElementKind, parse_entity_tags, parse_scene_heading,
};
use iced::widget::{Id, container, opaque, row, text};
use iced::{Alignment, Element, Length, Task};
use std::sync::Arc;

/// Stable semantic widget ID for the floating canvas Focus Filter stepper bar.
pub const FOCUS_FILTER_BAR_ID: &str = "focus-filter-bar";
/// Stable semantic widget ID for stepping to the previous matching turn.
pub const FOCUS_FILTER_PREV_ID: &str = "focus-filter-prev";
/// Stable semantic widget ID for stepping to the next matching turn.
pub const FOCUS_FILTER_NEXT_ID: &str = "focus-filter-next";
/// Stable semantic widget ID for clearing the active Focus Filter.
pub const FOCUS_FILTER_CLEAR_ID: &str = "focus-filter-clear";

/// Maximum blocks scanned synchronously when warming a cold entity fallback cache.
const COLD_ENTITY_FALLBACK_WINDOW_BLOCKS: usize = 8_192;

/// Maximum blocks scanned synchronously for `FocusFilter::Flags` before offloading off-thread.
const SYNC_FLAG_SCAN_MAX_BLOCKS: usize = 16_384;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct FocusTurn {
    start: usize,
    end: usize,
    jump_block: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BarUnit {
    Lines,
    Mentions,
    Blocks,
}

/// Precomputed sorted turns cached for the active pane's `FocusFilter` so `view()` and stepping
/// never scan the document on every frame.
#[derive(Debug, Clone)]
pub(crate) struct FocusFilterCache {
    pub(super) doc_id: DocId,
    pub(super) doc_version: u64,
    pub(super) filter: FocusFilter,
    pub(super) turns: Arc<[FocusTurn]>,
    pub(super) count: usize,
    pub(super) unit: BarUnit,
}

/// Returns the canonical uppercase speaker name for the dialogue turn containing `block_idx`
/// (`Character`, `Parenthetical`, or `Dialogue`), or `None` outside a dialogue turn.
pub(crate) fn speaker_at_block(doc: &DocumentBuffer, block_idx: usize) -> Option<String> {
    crate::render_list::speaker_turn_canonical_name(&doc.snapshot(), block_idx)
}

fn collect_entity_turns_sequential(
    doc: &DocumentBuffer,
    range: std::ops::Range<usize>,
    canonical_name: &str,
) -> (Vec<FocusTurn>, usize, BarUnit) {
    let trimmed = canonical_name.trim();
    if trimmed.is_empty() {
        return (Vec::new(), 0, BarUnit::Mentions);
    }
    let snap = doc.snapshot();
    let matcher = EntityFocusMatcher::from_snapshot(&snap, trimmed);
    let total = snap.block_count();
    let end = range.end.min(total);
    let mut turns = Vec::new();
    let mut dialogue_lines = 0usize;
    let mut has_non_speaker = false;
    let mut i = range.start.min(end);

    while i < end {
        let is_char = matches!(
            snap.block(i).data,
            BlockData::Script {
                kind: ScriptElementKind::Character,
                ..
            }
        );
        if is_char && matcher.matches_block(&snap, i) {
            let turn_start = i;
            let mut first_dialogue: Option<usize> = None;
            i += 1;
            while i < total {
                match snap.block(i).data {
                    BlockData::Script {
                        kind: ScriptElementKind::Dialogue,
                        ..
                    } => {
                        dialogue_lines += 1;
                        first_dialogue.get_or_insert(i);
                        i += 1;
                    }
                    BlockData::Script {
                        kind: ScriptElementKind::Parenthetical,
                        ..
                    } => {
                        i += 1;
                    }
                    _ => break,
                }
            }
            turns.push(FocusTurn {
                start: turn_start,
                end: i,
                jump_block: first_dialogue.unwrap_or(turn_start),
            });
            continue;
        }
        if matcher.matches_block(&snap, i) {
            has_non_speaker = true;
            turns.push(FocusTurn {
                start: i,
                end: i + 1,
                jump_block: i,
            });
        }
        i += 1;
    }

    if !has_non_speaker && !turns.is_empty() {
        let count = if dialogue_lines > 0 {
            dialogue_lines
        } else {
            turns.len()
        };
        (turns, count, BarUnit::Lines)
    } else {
        let count = turns.len();
        (turns, count, BarUnit::Mentions)
    }
}

fn collect_flag_block_indices(snap: &DocumentSnapshot, mask: BlockFlags) -> Vec<usize> {
    let mut indices = Vec::new();
    for (i, blk) in snap.iter_blocks(0..snap.block_count()).enumerate() {
        let mut flags = snap.block_flags(blk.id);
        if blk.omitted {
            flags = flags.with(BlockFlags::OMITTED);
        }
        if flags.intersects(mask) {
            indices.push(i);
        }
    }
    indices
}

fn flag_indices_to_turns(indices: &[usize]) -> Arc<[FocusTurn]> {
    Arc::from(
        indices
            .iter()
            .map(|&i| FocusTurn {
                start: i,
                end: i + 1,
                jump_block: i,
            })
            .collect::<Vec<_>>(),
    )
}

fn format_flag_filter_label(mask: BlockFlags) -> &'static str {
    if mask == BlockFlags::TODO {
        "Todo"
    } else if mask == BlockFlags::CRITIQUE {
        "Critique"
    } else if mask == BlockFlags::SYNOPSIS {
        "Synopsis"
    } else if mask == BlockFlags::OMITTED {
        "Omitted"
    } else if mask == BlockFlags::ALT {
        "Alt"
    } else {
        "Flagged"
    }
}

fn format_unit_label(count: usize, unit: BarUnit) -> &'static str {
    match (count == 1, unit) {
        (true, BarUnit::Lines) => "line",
        (false, BarUnit::Lines) => "lines",
        (true, BarUnit::Mentions) => "mention",
        (false, BarUnit::Mentions) => "mentions",
        (true, BarUnit::Blocks) => "block",
        (false, BarUnit::Blocks) => "blocks",
    }
}

fn current_turn_index(turns: &[FocusTurn], cursor_block: usize) -> Option<usize> {
    let pos = turns.partition_point(|t| t.start <= cursor_block);
    let idx = pos.checked_sub(1)?;
    (cursor_block < turns[idx].end).then_some(idx)
}

fn next_turn_target(turns: &[FocusTurn], cursor_block: usize, delta: isize) -> Option<usize> {
    if turns.is_empty() {
        return None;
    }
    let idx = if let Some(cur) = current_turn_index(turns, cursor_block) {
        if delta >= 0 {
            (cur + 1) % turns.len()
        } else if cur == 0 {
            turns.len() - 1
        } else {
            cur - 1
        }
    } else if delta >= 0 {
        let next = turns.partition_point(|t| t.start <= cursor_block);
        if next < turns.len() { next } else { 0 }
    } else {
        let prev = turns.partition_point(|t| t.end <= cursor_block);
        prev.checked_sub(1).unwrap_or(turns.len() - 1)
    };
    Some(turns[idx].jump_block)
}

fn turn_jump_block_for_start(doc: &DocumentBuffer, start: usize) -> usize {
    let total = doc.block_count();
    if start >= total {
        return total.saturating_sub(1);
    }
    if !matches!(
        doc.block(start).data,
        BlockData::Script {
            kind: ScriptElementKind::Character,
            ..
        }
    ) {
        return start;
    }
    for (offset, blk) in doc.iter_blocks((start + 1)..total).enumerate() {
        match blk.data {
            BlockData::Script {
                kind: ScriptElementKind::Dialogue,
                ..
            } => return start + 1 + offset,
            BlockData::Script {
                kind: ScriptElementKind::Parenthetical,
                ..
            } => continue,
            _ => break,
        }
    }
    start
}

fn is_pure_script_speaker(entity: &EntityStats) -> bool {
    entity.script_character.is_some()
        && entity.prose_hits.is_empty()
        && entity
            .declared_occurrences
            .iter()
            .all(|o| o.kind == EntityOccurrenceKind::ScriptCharacter)
}

fn is_own_dialogue_continuation(
    doc: &DocumentBuffer,
    entity: &EntityStats,
    block_idx: usize,
) -> bool {
    let Some(ch) = &entity.script_character else {
        return false;
    };
    if block_idx >= doc.block_count()
        || matches!(
            doc.block(block_idx).data,
            BlockData::Script {
                kind: ScriptElementKind::Character,
                ..
            }
        )
    {
        return false;
    }
    speaker_at_block(doc, block_idx).as_deref() == Some(ch.canonical_name.as_str())
}

fn current_entity_turn_idx(
    doc: &DocumentBuffer,
    entity: &EntityStats,
    turn_starts: &[usize],
    cur_block: usize,
) -> Option<usize> {
    if let Some(ch) = &entity.script_character
        && speaker_at_block(doc, cur_block).as_deref() == Some(ch.canonical_name.as_str())
    {
        let pos = ch.character_block_indices.partition_point(|&b| b <= cur_block);
        if let Some(char_block) = pos.checked_sub(1).map(|i| ch.character_block_indices[i])
            && let Ok(idx) = turn_starts.binary_search(&char_block)
        {
            return Some(idx);
        }
        return turn_starts
            .partition_point(|&b| b <= cur_block)
            .checked_sub(1);
    }
    turn_starts.binary_search(&cur_block).ok()
}

fn next_entity_turn_jump(
    doc: &DocumentBuffer,
    entity: &EntityStats,
    cur_block: usize,
    delta: isize,
) -> Option<usize> {
    let turn_starts: &[usize] = if is_pure_script_speaker(entity)
        && let Some(ch) = &entity.script_character
    {
        &ch.character_block_indices
    } else {
        &entity.turn_blocks
    };
    if turn_starts.is_empty() {
        return None;
    }
    let len = turn_starts.len();
    let step = |idx: usize| -> usize {
        if delta >= 0 {
            (idx + 1) % len
        } else if idx == 0 {
            len - 1
        } else {
            idx - 1
        }
    };
    let mut target_idx =
        if let Some(cur) = current_entity_turn_idx(doc, entity, turn_starts, cur_block) {
            step(cur)
        } else if delta >= 0 {
            let pos = turn_starts.partition_point(|&b| b <= cur_block);
            if pos < len { pos } else { 0 }
        } else {
            let pos = turn_starts.partition_point(|&b| b < cur_block);
            pos.checked_sub(1).unwrap_or(len - 1)
        };
    for _ in 0..len {
        if !is_own_dialogue_continuation(doc, entity, turn_starts[target_idx]) {
            break;
        }
        target_idx = step(target_idx);
    }
    Some(turn_jump_block_for_start(doc, turn_starts[target_idx]))
}

impl FolioApp {
    fn resolve_entity_focus_name(&self, doc_id: u64, raw: &str) -> Option<String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let snap = self.services.entity_cache.snapshot();
        if snap.doc_id == doc_id
            && let Some(entity) = snap.find_entity(trimmed)
        {
            return Some(entity.canonical_name.clone());
        }
        Some(trimmed.to_owned())
    }

    fn detect_entity_at_caret(&self) -> Option<String> {
        let tab = self.active_tab_model()?;
        let cur_block = tab.session.cursor.block;
        let cur_offset = tab.session.cursor.offset;
        let doc_id = tab.doc_id;
        let local_name = tab.doc.read(|doc| {
            if cur_block >= doc.block_count() {
                return None;
            }
            if let Some(speaker) = speaker_at_block(doc, cur_block) {
                return Some(speaker);
            }
            let data = &doc.block(cur_block).data;
            let raw = data.editable_text();
            if matches!(
                data,
                BlockData::Script {
                    kind: ScriptElementKind::SceneHeading,
                    ..
                }
            ) {
                let (_, loc, _) = parse_scene_heading(&raw);
                if !loc.is_empty() {
                    return Some(loc);
                }
            }
            parse_entity_tags(&raw)
                .into_iter()
                .find(|tag| cur_offset >= tag.raw_range.start && cur_offset <= tag.raw_range.end)
                .and_then(|tag| raw.get(tag.target_range))
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_owned)
        });
        if let Some(name) = local_name {
            return self.resolve_entity_focus_name(doc_id, &name);
        }
        let snap = self.services.entity_cache.snapshot();
        if snap.doc_id != doc_id {
            return None;
        }
        snap.entities.iter().find_map(|entity| {
            let start = entity.prose_hits.partition_point(|h| h.block_idx < cur_block);
            entity.prose_hits[start..]
                .iter()
                .take_while(|h| h.block_idx == cur_block)
                .any(|h| cur_offset >= h.range.start && cur_offset <= h.range.end)
                .then(|| entity.canonical_name.clone())
        })
    }

    /// Recomputes or dispatches off-thread turn extraction for the active tab's `FocusFilter`
    /// whenever the filter or document changes, so `view()` never scans document blocks.
    pub(super) fn refresh_active_focus_filter_cache(&mut self) {
        let Some((doc_id, doc_handle, filter, cur_block)) = self.active_tab_model().map(|tab| {
            (
                DocId(tab.doc_id),
                tab.doc.clone(),
                tab.focus_filter.clone(),
                tab.session.cursor.block,
            )
        }) else {
            self.media.focus_filter_cache = None;
            self.media.focus_filter_in_flight = None;
            return;
        };

        match &filter {
            FocusFilter::None => {
                self.media.focus_filter_cache = None;
                self.media.focus_filter_in_flight = None;
            }
            FocusFilter::Entity { canonical_name } => {
                let snap = self.services.entity_cache.snapshot();
                if snap.doc_id == doc_id.0 && self.services.entity_cache.revision() > 0 {
                    self.media.focus_filter_cache = None;
                    self.media.focus_filter_in_flight = None;
                    return;
                }
                let doc_version = doc_handle.read(DocumentBuffer::version);
                if self.media.focus_filter_cache.as_ref().is_some_and(|c| {
                    c.doc_id == doc_id && c.doc_version == doc_version && c.filter == filter
                }) {
                    return;
                }
                let (turns, count, unit) = doc_handle.read(|doc| {
                    let total = doc.block_count();
                    let range = if total <= COLD_ENTITY_FALLBACK_WINDOW_BLOCKS {
                        0..total
                    } else {
                        let half = COLD_ENTITY_FALLBACK_WINDOW_BLOCKS / 2;
                        let lo = cur_block.saturating_sub(half);
                        lo..(lo + COLD_ENTITY_FALLBACK_WINDOW_BLOCKS).min(total)
                    };
                    collect_entity_turns_sequential(doc, range, canonical_name)
                });
                self.media.focus_filter_cache = Some(FocusFilterCache {
                    doc_id,
                    doc_version,
                    filter,
                    turns: Arc::from(turns),
                    count,
                    unit,
                });
            }
            FocusFilter::Flags(mask) => {
                let snap = doc_handle.snapshot();
                let doc_version = snap.version;
                if self.media.focus_filter_cache.as_ref().is_some_and(|c| {
                    c.doc_id == doc_id && c.doc_version == doc_version && c.filter == filter
                }) {
                    return;
                }
                if snap.block_count() <= SYNC_FLAG_SCAN_MAX_BLOCKS {
                    let indices = collect_flag_block_indices(&snap, *mask);
                    let count = indices.len();
                    self.media.focus_filter_in_flight = None;
                    self.media.focus_filter_cache = Some(FocusFilterCache {
                        doc_id,
                        doc_version,
                        filter,
                        turns: flag_indices_to_turns(&indices),
                        count,
                        unit: BarUnit::Blocks,
                    });
                    return;
                }
                self.media.focus_filter_seq = self.media.focus_filter_seq.wrapping_add(1).max(1);
                let seq = self.media.focus_filter_seq;
                self.media.focus_filter_in_flight = Some(seq);
                let mask_val = *mask;
                let tx = self.worker_events_tx.clone();
                if std::thread::Builder::new()
                    .name("folio-flag-focus".into())
                    .spawn(move || {
                        let indices = collect_flag_block_indices(&snap, mask_val);
                        let _ = tx.send(WorkerEvent::FocusFilterTurnsReady {
                            seq,
                            doc_id: doc_id.0,
                            doc_version,
                            mask_bits: mask_val.bits(),
                            turns: Arc::from(indices),
                        });
                    })
                    .is_err()
                {
                    self.media.focus_filter_in_flight = None;
                }
            }
        }
    }
}

pub(super) struct FocusFilterTurnsReadyPayload {
    pub(super) seq: u64,
    pub(super) doc_id: u64,
    pub(super) doc_version: u64,
    pub(super) mask_bits: u32,
    pub(super) turns: Arc<[usize]>,
}

impl FolioApp {
    pub(super) fn handle_focus_filter_turns_ready(
        &mut self,
        payload: FocusFilterTurnsReadyPayload,
    ) -> Task<Message> {
        let FocusFilterTurnsReadyPayload {
            seq,
            doc_id,
            doc_version,
            mask_bits,
            turns,
        } = payload;
        if self.media.focus_filter_in_flight == Some(seq) {
            self.media.focus_filter_in_flight = None;
        }
        if seq != self.media.focus_filter_seq {
            return Task::none();
        }
        let filter = FocusFilter::Flags(BlockFlags::from_bits(mask_bits));
        let count = turns.len();
        self.media.focus_filter_cache = Some(FocusFilterCache {
            doc_id: DocId(doc_id),
            doc_version,
            filter,
            turns: flag_indices_to_turns(&turns),
            count,
            unit: BarUnit::Blocks,
        });
        Task::none()
    }

    pub(super) fn update_focus_filter(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::SetFocusFilter(filter) => {
                let doc_id = self.active_tab_model().map_or(0, |t| t.doc_id);
                let normalized = match filter {
                    FocusFilter::Entity { canonical_name } => {
                        match self.resolve_entity_focus_name(doc_id, &canonical_name) {
                            Some(name) => FocusFilter::Entity {
                                canonical_name: name,
                            },
                            None => FocusFilter::None,
                        }
                    }
                    FocusFilter::Flags(mask) if mask.is_empty() => FocusFilter::None,
                    other => other,
                };
                if let Some(tab) = self.active_tab_model_mut() {
                    tab.focus_filter = normalized.clone();
                }
                self.refresh_active_focus_filter_cache();
                if let FocusFilter::Entity { canonical_name } = normalized {
                    self.status_toast = format!("Focusing {canonical_name}");
                }
                self.focus_editor()
            }
            Message::ClearFocusFilter => {
                if let Some(tab) = self.active_tab_model_mut() {
                    tab.focus_filter = FocusFilter::None;
                }
                self.media.focus_filter_cache = None;
                self.media.focus_filter_in_flight = None;
                self.status_toast = "Cleared focus filter".into();
                self.focus_editor()
            }
            Message::FocusEntityAtCaret => {
                let Some(canonical_name) = self.detect_entity_at_caret() else {
                    self.status_toast =
                        "Place caret on a Character, Dialogue, Scene Heading, or [[Entity]] to focus"
                            .into();
                    return self.focus_editor();
                };
                if let Some(tab) = self.active_tab_model_mut() {
                    tab.focus_filter = FocusFilter::Entity {
                        canonical_name: canonical_name.clone(),
                    };
                }
                self.refresh_active_focus_filter_cache();
                self.status_toast = format!("Focusing {canonical_name}");
                self.focus_editor()
            }
            Message::StepFocusFilter(delta) => {
                self.step_active_focus_filter(delta);
                self.focus_editor()
            }
            _ => Task::none(),
        }
    }

    fn step_active_focus_filter(&mut self, delta: isize) {
        let Some((doc_id, filter, cur_block, doc_handle, last_vp_h)) =
            self.active_tab_model().map(|tab| {
                (
                    tab.doc_id,
                    tab.focus_filter.clone(),
                    tab.session.cursor.block,
                    tab.doc.clone(),
                    tab.last_viewport_height,
                )
            })
        else {
            return;
        };
        if filter.is_none() {
            return;
        }
        let jump_block = match &filter {
            FocusFilter::None => None,
            FocusFilter::Entity { canonical_name } => {
                let snap = self.services.entity_cache.snapshot();
                if snap.doc_id == doc_id && self.services.entity_cache.revision() > 0 {
                    snap.find_entity(canonical_name).and_then(|entity| {
                        doc_handle.read(|doc| next_entity_turn_jump(doc, entity, cur_block, delta))
                    })
                } else {
                    self.refresh_active_focus_filter_cache();
                    self.media
                        .focus_filter_cache
                        .as_ref()
                        .filter(|c| c.doc_id == DocId(doc_id) && c.filter == filter)
                        .and_then(|c| next_turn_target(&c.turns, cur_block, delta))
                }
            }
            FocusFilter::Flags(_) => {
                self.refresh_active_focus_filter_cache();
                self.media
                    .focus_filter_cache
                    .as_ref()
                    .filter(|c| c.doc_id == DocId(doc_id) && c.filter == filter)
                    .and_then(|c| next_turn_target(&c.turns, cur_block, delta))
            }
        };
        let Some(jump) = jump_block else {
            return;
        };
        let target = doc_handle.read(|doc| {
            let vh = f64::from(last_vp_h.max(160.0));
            let max_scroll = (doc.total_height() - vh + 200.0).max(0.0);
            let target_y = (doc.block_y_offset(jump) - vh * 0.28).clamp(0.0, max_scroll);
            (doc.clamp_pos(DocPos::new(jump, 0)), target_y)
        });
        let Some(tab_id) = self
            .workspace
            .active_tab_of(self.workspace.focused_pane)
            .map(|t| t.tab_id)
        else {
            return;
        };
        if let Some(tab) = self.tab_models.get_mut(&tab_id) {
            tab.session.cursor = target.0;
            tab.session.clear_selection();
            tab.session.reset_kill_yank_chain();
            tab.active_word_ghost = None;
        }
        self.jump_active_pane_to_scroll(tab_id, target.1, false);
    }

    /// Quiet floating stepper bar mounted over the focused pane while a `FocusFilter` (`Entity`
    /// or `Flags`) is active, truncating the label and stacking into two compact rows in narrow
    /// split panes (`vp_w < 300 px`) so `Prev`, `Next`, and `Clear` never clip.
    pub(super) fn view_pane_focus_filter_bar<'a>(
        &'a self,
        pane_id: PaneId,
        active_tab: Option<&'a crate::doc_widget::LiveTabModel>,
        vp_w: f32,
    ) -> Option<Element<'a, Message>> {
        if self.workspace.focused_pane != pane_id {
            return None;
        }
        let tab = active_tab?;
        if tab.focus_filter.is_none() {
            return None;
        }
        let p = self.settings.theme.palette();
        let filter = &tab.focus_filter;
        let cur_block = tab.session.cursor.block;
        let (total_turns, current_1based, count, unit) =
            self.focus_filter_bar_counts(tab, filter, cur_block);

        let max_pill_w = (vp_w - 24.0).max(180.0);
        let stacked = vp_w < 300.0;
        let include_unit = vp_w >= 340.0;
        let unit_label = format_unit_label(count, unit);
        let base_name = match filter {
            FocusFilter::Entity { canonical_name } => canonical_name.as_str(),
            FocusFilter::Flags(mask) => format_flag_filter_label(*mask),
            FocusFilter::None => "",
        };
        let counter_chars = format!("{current_1based} / {total_turns}").len() as f32;
        let fixed_chrome_px = 148.0 + counter_chars * 7.2;
        let label_budget_px = if stacked {
            (max_pill_w - 20.0).max(80.0)
        } else {
            (max_pill_w - fixed_chrome_px).max(48.0)
        };
        let summary_label = format_focus_filter_summary(
            base_name,
            count,
            unit_label,
            label_budget_px,
            include_unit,
        );

        let stepper = kit::match_stepper_with_ids(
            (current_1based, total_turns),
            (Message::StepFocusFilter(-1), Message::StepFocusFilter(1)),
            (FOCUS_FILTER_PREV_ID, FOCUS_FILTER_NEXT_ID),
            p,
        );
        let clear_chip = kit::with_id(
            FOCUS_FILTER_CLEAR_ID,
            kit::accent_chip("Clear", Message::ClearFocusFilter, p),
        );
        let summary_text = text(summary_label)
            .size(12.0)
            .wrapping(text::Wrapping::None)
            .color(kit::rgba(p.ink));

        let bar_inner: Element<'_, Message> = if stacked {
            iced::widget::column![
                summary_text,
                row![stepper, clear_chip]
                    .spacing(8)
                    .align_y(Alignment::Center),
            ]
            .spacing(4)
            .align_x(Alignment::Center)
            .into()
        } else {
            row![summary_text, stepper, clear_chip]
                .spacing(8)
                .align_y(Alignment::Center)
                .into()
        };

        let pill = container(bar_inner)
            .id(Id::new(FOCUS_FILTER_BAR_ID))
            .max_width(max_pill_w)
            .padding([5, 10])
            .style(move |_| kit::elevated_popover_surface(p));

        Some(
            container(opaque(pill))
                .width(Length::Fill)
                .height(Length::Fill)
                .padding([12, 12])
                .align_x(Alignment::Center)
                .align_y(Alignment::End)
                .into(),
        )
    }

    fn cached_entity_bar_counts(
        &self,
        tab: &crate::doc_widget::LiveTabModel,
        canonical_name: &str,
        cur_block: usize,
    ) -> Option<(usize, usize, usize, BarUnit)> {
        let snap = self.services.entity_cache.snapshot();
        if snap.doc_id != tab.doc_id || self.services.entity_cache.revision() == 0 {
            return None;
        }
        let Some(entity) = snap.find_entity(canonical_name) else {
            return Some((0, 0, 0, BarUnit::Mentions));
        };
        if is_pure_script_speaker(entity)
            && let Some(ch) = &entity.script_character
        {
            let turns = ch.character_block_indices.len();
            let count = if ch.line_count > 0 {
                ch.line_count
            } else {
                turns
            };
            if turns == 0 {
                return Some((0, 0, count, BarUnit::Lines));
            }
            let on_speaker = tab.doc.read(|doc| {
                speaker_at_block(doc, cur_block).as_deref() == Some(ch.canonical_name.as_str())
            });
            let cur_1based = if on_speaker {
                ch.character_block_indices
                    .partition_point(|&i| i <= cur_block)
                    .clamp(1, turns)
            } else {
                1
            };
            return Some((turns, cur_1based, count, BarUnit::Lines));
        }

        let turn_blocks = &entity.turn_blocks;
        let turns = turn_blocks.len();
        let count = entity.total_mentions().max(turns);
        if turns == 0 {
            return Some((0, 0, 0, BarUnit::Mentions));
        }
        let cur_1based = tab
            .doc
            .read(|doc| current_entity_turn_idx(doc, entity, turn_blocks, cur_block))
            .map_or(1, |idx| idx + 1);
        Some((turns, cur_1based, count, BarUnit::Mentions))
    }

    fn focus_filter_bar_counts(
        &self,
        tab: &crate::doc_widget::LiveTabModel,
        filter: &FocusFilter,
        cur_block: usize,
    ) -> (usize, usize, usize, BarUnit) {
        if let FocusFilter::Entity { canonical_name } = filter
            && let Some(cached) = self.cached_entity_bar_counts(tab, canonical_name, cur_block)
        {
            return cached;
        }
        if let Some(cache) = self
            .media
            .focus_filter_cache
            .as_ref()
            .filter(|c| c.doc_id == DocId(tab.doc_id) && &c.filter == filter)
        {
            let total_turns = cache.turns.len();
            let current_1based = if total_turns == 0 {
                0
            } else {
                current_turn_index(&cache.turns, cur_block).map_or(1, |idx| idx + 1)
            };
            return (total_turns, current_1based, cache.count, cache.unit);
        }
        let unit = match filter {
            FocusFilter::Entity { .. } => BarUnit::Mentions,
            FocusFilter::Flags(_) | FocusFilter::None => BarUnit::Blocks,
        };
        (0, 0, 0, unit)
    }
}

fn format_focus_filter_summary(
    base_name: &str,
    count: usize,
    unit_label: &str,
    max_text_px: f32,
    include_unit: bool,
) -> String {
    let suffix = if include_unit {
        format!(" ({count} {unit_label})")
    } else {
        format!(" ({count})")
    };
    let suffix_px = suffix.chars().count() as f32 * 6.8;
    let name_px = (max_text_px - suffix_px).max(28.0);
    let max_chars = (name_px / 7.2).floor().max(4.0) as usize;
    let display_name = truncate_with_ellipsis(base_name, max_chars);
    format!("{display_name}{suffix}")
}

fn truncate_with_ellipsis(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_owned();
    }
    let keep = max_chars.saturating_sub(1);
    let mut out: String = s.chars().take(keep).collect();
    while out.ends_with(' ') {
        out.pop();
    }
    out.push('…');
    out
}
