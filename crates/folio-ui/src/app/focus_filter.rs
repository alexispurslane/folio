//! Ephemeral per-pane Focus Filter (Entity Focus Pass and Block Flag focus),
//! caret entity/speaker detection, turn-by-turn stepping, and quiet canvas stepper bar.

use super::{FolioApp, Message};
use crate::kit;
use crate::render_list::FocusFilter;
use crate::workspace::PaneId;
use folio_core::{
    BlockData, BlockFlags, DocPos, DocumentBuffer, EntityFocusMatcher, EntityOccurrenceKind,
    ScriptElementKind, parse_entity_tags, parse_scene_heading,
};
use iced::widget::{Id, container, opaque, row, text};
use iced::{Alignment, Element, Length, Task};

/// Stable semantic widget ID for the floating canvas Focus Filter stepper bar.
pub const FOCUS_FILTER_BAR_ID: &str = "focus-filter-bar";
/// Stable semantic widget ID for stepping to the previous matching turn.
pub const FOCUS_FILTER_PREV_ID: &str = "focus-filter-prev";
/// Stable semantic widget ID for stepping to the next matching turn.
pub const FOCUS_FILTER_NEXT_ID: &str = "focus-filter-next";
/// Stable semantic widget ID for clearing the active Focus Filter.
pub const FOCUS_FILTER_CLEAR_ID: &str = "focus-filter-clear";

/// Maximum blocks scanned around the cursor when computing live stepper badge counts in `view()`.
const VIEW_SCAN_WINDOW_BLOCKS: usize = 8_192;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FocusTurn {
    start: usize,
    end: usize,
    jump_block: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BarUnit {
    Lines,
    Mentions,
    Blocks,
}

/// Returns the canonical uppercase speaker name for the dialogue turn containing `block_idx`
/// (`Character`, `Parenthetical`, or `Dialogue`), or `None` outside a dialogue turn.
pub(crate) fn speaker_at_block(doc: &DocumentBuffer, block_idx: usize) -> Option<String> {
    crate::render_list::speaker_turn_canonical_name(&doc.snapshot(), block_idx)
}

fn collect_turns_in_range(
    doc: &DocumentBuffer,
    range: std::ops::Range<usize>,
    filter: &FocusFilter,
) -> (Vec<FocusTurn>, usize, BarUnit) {
    match filter {
        FocusFilter::None => (Vec::new(), 0, BarUnit::Blocks),
        FocusFilter::Entity { canonical_name } => {
            collect_entity_turns(doc, range, canonical_name)
        }
        FocusFilter::Flags(mask) => {
            let (turns, count) = collect_flag_turns(doc, range, *mask);
            (turns, count, BarUnit::Blocks)
        }
    }
}

fn collect_entity_turns(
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

fn collect_flag_turns(
    doc: &DocumentBuffer,
    range: std::ops::Range<usize>,
    mask: BlockFlags,
) -> (Vec<FocusTurn>, usize) {
    let total = doc.block_count();
    let end = range.end.min(total);
    let mut turns = Vec::new();
    for i in range.start.min(end)..end {
        let blk = doc.block(i);
        let mut flags = doc.block_flags(blk.id);
        if blk.omitted {
            flags = flags.with(BlockFlags::OMITTED);
        }
        if flags.intersects(mask) {
            turns.push(FocusTurn {
                start: i,
                end: i + 1,
                jump_block: i,
            });
        }
    }
    let count = turns.len();
    (turns, count)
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
    turns
        .iter()
        .position(|t| t.start <= cursor_block && cursor_block < t.end)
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
        turns
            .iter()
            .position(|t| t.start > cursor_block)
            .unwrap_or(0)
    } else {
        turns
            .iter()
            .rposition(|t| t.end <= cursor_block)
            .unwrap_or(turns.len() - 1)
    };
    Some(turns[idx].jump_block)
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
        if snap.doc_id == doc_id {
            for entity in &snap.entities {
                if entity.prose_hits.iter().any(|h| {
                    h.block_idx == cur_block
                        && cur_offset >= h.range.start
                        && cur_offset <= h.range.end
                }) {
                    return Some(entity.canonical_name.clone());
                }
            }
        }
        None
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
                if let FocusFilter::Entity { canonical_name } = normalized {
                    self.status_toast = format!("Focusing {canonical_name}");
                }
                self.focus_editor()
            }
            Message::ClearFocusFilter => {
                if let Some(tab) = self.active_tab_model_mut() {
                    tab.focus_filter = FocusFilter::None;
                }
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
        let Some(tab) = self.active_tab_model_mut() else {
            return;
        };
        if tab.focus_filter.is_none() {
            return;
        }
        let filter = tab.focus_filter.clone();
        let cur_block = tab.session.cursor.block;
        let doc_handle = tab.doc.clone();
        let target = doc_handle.read(|doc| {
            let (turns, _, _) = collect_turns_in_range(doc, 0..doc.block_count(), &filter);
            let jump = next_turn_target(&turns, cur_block, delta)?;
            let vh = f64::from(tab.last_viewport_height.max(160.0));
            let max_scroll = (doc.total_height() - vh + 200.0).max(0.0);
            let target_y = (doc.block_y_offset(jump) - vh * 0.28).clamp(0.0, max_scroll);
            Some((doc.clamp_pos(DocPos::new(jump, 0)), target_y))
        });
        if let Some((pos, scroll_y)) = target {
            tab.session.cursor = pos;
            tab.session.clear_selection();
            tab.session.reset_kill_yank_chain();
            tab.active_word_ghost = None;
            tab.scroll_y = scroll_y;
        }
    }

    /// Quiet floating top-center stepper bar mounted over the focused pane only while a
    /// `FocusFilter` (`Entity` or `Flags`) is active.
    pub(super) fn view_pane_focus_filter_bar<'a>(
        &'a self,
        pane_id: PaneId,
        active_tab: Option<&'a crate::doc_widget::LiveTabModel>,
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

        let unit_label = format_unit_label(count, unit);
        let summary_label = match filter {
            FocusFilter::Entity { canonical_name } => {
                format!("{canonical_name} ({count} {unit_label})")
            }
            FocusFilter::Flags(mask) => {
                format!(
                    "{} ({count} {unit_label})",
                    format_flag_filter_label(*mask)
                )
            }
            FocusFilter::None => String::new(),
        };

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

        let bar_inner = row![
            text(summary_label)
                .size(12.0)
                .wrapping(text::Wrapping::None)
                .color(kit::rgba(p.ink)),
            stepper,
            clear_chip,
        ]
        .spacing(10)
        .align_y(Alignment::Center);

        let pill = container(bar_inner)
            .id(Id::new(FOCUS_FILTER_BAR_ID))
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
        if snap.doc_id != tab.doc_id
            || self.services.entity_worker.has_pending_work()
            || self.services.entity_cache.revision() == 0
        {
            return None;
        }
        let Some(entity) = snap.find_entity(canonical_name) else {
            return Some((0, 0, 0, BarUnit::Mentions));
        };
        let pure_script_speaker = entity.script_character.is_some()
            && entity.prose_hits.is_empty()
            && entity
                .declared_occurrences
                .iter()
                .all(|o| o.kind == EntityOccurrenceKind::ScriptCharacter);
        if pure_script_speaker && let Some(ch) = &entity.script_character {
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

        let mut turn_blocks: Vec<usize> = entity
            .declared_occurrences
            .iter()
            .map(|o| o.block_idx)
            .chain(entity.prose_hits.iter().map(|h| h.block_idx))
            .collect();
        turn_blocks.sort_unstable();
        turn_blocks.dedup();
        let turns = turn_blocks.len();
        let count = (entity.declared_occurrences.len() + entity.prose_hits.len()).max(turns);
        if turns == 0 {
            return Some((0, 0, 0, BarUnit::Mentions));
        }
        let cur_1based = turn_blocks
            .binary_search(&cur_block)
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
        let (turns, count, unit) = tab.doc.read(|doc| {
            let total = doc.block_count();
            let range = if total <= VIEW_SCAN_WINDOW_BLOCKS {
                0..total
            } else {
                let half = VIEW_SCAN_WINDOW_BLOCKS / 2;
                let lo = cur_block.saturating_sub(half);
                lo..(lo + VIEW_SCAN_WINDOW_BLOCKS).min(total)
            };
            collect_turns_in_range(doc, range, filter)
        });
        let total_turns = turns.len();
        let current_1based = if total_turns == 0 {
            0
        } else {
            current_turn_index(&turns, cur_block).map_or(1, |idx| idx + 1)
        };
        (total_turns, current_1based, count, unit)
    }
}
