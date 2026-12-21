//! Edit-stable reflow for the block being edited.
//!
//! Knuth-Plass chooses all breaks of a paragraph together, so one keystroke can move words
//! between lines anywhere in it, including above the caret. While one *lineage* (one block,
//! identified by the caller) is edited, the engine remembers its previous layout. A new layout
//! keeps every break that begins a line at or before the first changed display byte, and
//! optimizes only the lines after it. The lines above the edit therefore never move. When a
//! different lineage is laid out, the memory is replaced, and the next layout of the old block
//! is the ordinary history-free one.

use super::{BoxPayload, ParagraphLayoutEngine, PositionedParagraph, ShapedAtom, TypographyConfig};
use crate::knuth_plass::KpItem;
use folio_core::{DisplayProjection, StyledRun};
use std::sync::Arc;

/// Maximum number of documents with concurrent edit-stable slots (covers split views).
const STABLE_SLOT_LIMIT: usize = 16;

/// The last layout produced for the edited block in one document, with the inputs that produced it.
pub(super) struct StableSlot {
    doc_id: u64,
    block_id: u64,
    display_text: String,
    runs: Vec<StyledRun>,
    config: TypographyConfig,
    layout: Arc<PositionedParagraph>,
}

impl ParagraphLayoutEngine {
    /// Lays out the block being edited. `lineage` is `(doc_id, block_id)`: each document keeps
    /// one active block slot, so split panes viewing different documents do not clobber each
    /// other, while moving the caret to another block in the same document replaces its slot and
    /// settles the previous block back to the history-free layout.
    pub fn layout_projection_edit_stable(
        &mut self,
        projection: &DisplayProjection,
        config: &TypographyConfig,
        lineage: (u64, u64),
    ) -> Arc<PositionedParagraph> {
        if self.seen_font_epoch != self.fonts.font_epoch() {
            self.clear_caches();
        }
        let (doc_id, block_id) = lineage;
        let existing_idx = self.stable_slots.iter().position(|s| s.doc_id == doc_id);
        let frozen = match existing_idx.map(|i| &self.stable_slots[i]) {
            Some(slot) if slot.block_id == block_id && slot.config == *config => {
                if slot.display_text == projection.display_text && slot.runs == projection.runs {
                    return Arc::clone(&slot.layout);
                }
                frozen_line_starts(slot, projection)
            }
            _ => Vec::new(),
        };
        let laid = if frozen.is_empty() {
            self.layout_projection_cached(projection, config)
        } else {
            Arc::new(self.layout_projection_frozen(projection, config, &frozen))
        };
        let next = StableSlot {
            doc_id,
            block_id,
            display_text: projection.display_text.clone(),
            runs: projection.runs.clone(),
            config: config.clone(),
            layout: Arc::clone(&laid),
        };
        if let Some(idx) = existing_idx {
            self.stable_slots[idx] = next;
        } else {
            if self.stable_slots.len() >= STABLE_SLOT_LIMIT {
                self.stable_slots.remove(0);
            }
            self.stable_slots.push(next);
        }
        laid
    }
}

/// Starts of the previous layout's lines (after the first) that begin at or before the first
/// display byte where `projection` differs from the slot's text or styled runs. Starts of hard
/// lines (right after `\n`) are left out because they are always breaks.
fn frozen_line_starts(slot: &StableSlot, projection: &DisplayProjection) -> Vec<usize> {
    let text_same = slot
        .display_text
        .bytes()
        .zip(projection.display_text.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    let runs_same = slot
        .runs
        .iter()
        .zip(projection.runs.iter())
        .find(|(a, b)| a != b)
        .map_or(usize::MAX, |(a, b)| first_styling_difference(a, b));
    let shorter_runs_end = if slot.runs.len() == projection.runs.len() {
        usize::MAX
    } else {
        let common = slot.runs.len().min(projection.runs.len());
        slot.runs
            .get(common)
            .or_else(|| projection.runs.get(common))
            .map_or(usize::MAX, |r| r.display_range.start)
    };
    let changed_at = text_same.min(runs_same).min(shorter_runs_end);
    let text = slot.display_text.as_bytes();
    slot.layout
        .lines
        .iter()
        .skip(1)
        .map(|line| line.display_byte_range.start)
        .take_while(|&start| start <= changed_at)
        .filter(|&start| start > 0 && text.get(start - 1) != Some(&b'\n'))
        .collect()
}

/// The first display byte at which two differing runs style the text differently. A run that
/// only grew or shrank at its end (typing at the end of a styled span) differs from its end on.
fn first_styling_difference(a: &StyledRun, b: &StyledRun) -> usize {
    let (ra, rb) = (&a.display_range, &b.display_range);
    if ra.start != rb.start || a.style != b.style || a.object != b.object {
        ra.start.min(rb.start)
    } else {
        ra.end.min(rb.end)
    }
}

/// Maps the frozen line starts that fall inside the current hard line (`<= hard_line_end`) to
/// Knuth-Plass breakpoint item indices in `out`. A break is found when a legal breakpoint is
/// followed by a box whose first byte is the frozen start. Returns the frozen starts left for
/// later hard lines, or an empty slice once a start cannot be mapped, so only a prefix of the
/// frozen breaks is ever kept.
pub(super) fn forced_break_items<'f>(
    items: &[KpItem<BoxPayload>],
    atoms: &[ShapedAtom],
    frozen: &'f [usize],
    hard_line_end: usize,
    out: &mut Vec<usize>,
) -> &'f [usize] {
    out.clear();
    let in_line = frozen.partition_point(|&s| s <= hard_line_end);
    let mut want = frozen[..in_line].iter().copied().peekable();
    for (i, item) in items.iter().enumerate() {
        let Some(&target) = want.peek() else {
            break;
        };
        let legal = match *item {
            KpItem::Glue { .. } => i > 0 && matches!(items[i - 1], KpItem::Box { .. }),
            KpItem::Penalty { penalty, .. } => penalty > -10_000.0 && penalty < 10_000.0,
            KpItem::Box { .. } => false,
        };
        if !legal {
            continue;
        }
        let next_box_start = items[i + 1..].iter().find_map(|it| match it {
            KpItem::Box { payload, .. } => atoms
                .get(payload.atom_start as usize)
                .map(|a| a.byte_range.start),
            _ => None,
        });
        match next_box_start {
            Some(start) if start == target => {
                out.push(i);
                want.next();
            }
            Some(start) if start < target => {}
            _ => break,
        }
    }
    if want.peek().is_some() {
        return &[];
    }
    &frozen[in_line..]
}
