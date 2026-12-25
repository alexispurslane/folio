//! Pure two-handed WordStar weapon-wheel keyboard grammar state, chord mapping, sentence
//! stepping, and whole-block selection promotion/demotion rules.

use folio_core::{DocumentBuffer, EditorSession, Key};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Dwell hold duration (ms) before the perimeter rails and light paper veil appear.
pub const WORDSTAR_DWELL_MS: u64 = 180;
/// Upward neighbor parting pocket height (logical px) while perimeter rails are revealed.
pub const WORDSTAR_PARTING_ABOVE_PX: f32 = 41.0;
/// Downward neighbor parting height (logical px) when only the Blue selection verbs rail is shown.
pub const WORDSTAR_PARTING_BELOW_SEL_ONLY_PX: f32 = 38.0;
/// Base downward neighbor parting pocket height (logical px) for the lower rail + always-on deck.
pub const WORDSTAR_PARTING_BELOW_BASE_PX: f32 = 80.0;
/// Extra downward parting height (logical px) when the blue Selection Verbs row is open.
pub const WORDSTAR_PARTING_BELOW_SEL_EXTRA_PX: f32 = 36.0;
/// Subtle paper veil opacity on light paper themes.
pub const WORDSTAR_PAPER_VEIL_ALPHA_LIGHT: f32 = 0.24;
/// Subtle paper veil opacity on dark / OLED paper themes.
pub const WORDSTAR_PAPER_VEIL_ALPHA_DARK: f32 = 0.28;

/// Stable Iced widget IDs for the WordStar perimeter rails and clickable Action Deck buttons.
pub const WORDSTAR_HUD_RAILS_ID: &str = "wordstar-hud-rails";
pub const WORDSTAR_RAIL_TOP_ID: &str = "wordstar-rail-top";
pub const WORDSTAR_RAIL_LEFT_ID: &str = "wordstar-rail-left";
pub const WORDSTAR_RAIL_RIGHT_ID: &str = "wordstar-rail-right";
pub const WORDSTAR_RAIL_LOWER_ID: &str = "wordstar-rail-lower";
pub const WORDSTAR_RAIL_SEL_ID: &str = "wordstar-rail-sel";
pub const WORDSTAR_RAIL_DECK_ID: &str = "wordstar-rail-deck";
pub const WORDSTAR_SLOT_BOLD_ID: &str = "wordstar-slot-bold";
pub const WORDSTAR_SLOT_ITALIC_ID: &str = "wordstar-slot-italic";
pub const WORDSTAR_SLOT_UNDERLINE_ID: &str = "wordstar-slot-underline";
pub const WORDSTAR_SLOT_STRIKE_ID: &str = "wordstar-slot-strike";
pub const WORDSTAR_SLOT_LINK_ID: &str = "wordstar-slot-link";
pub const WORDSTAR_SLOT_COPY_ID: &str = "wordstar-slot-copy";
pub const WORDSTAR_SLOT_CUT_ID: &str = "wordstar-slot-cut";
pub const WORDSTAR_SLOT_PASTE_ID: &str = "wordstar-slot-paste";
pub const WORDSTAR_SLOT_UNDO_ID: &str = "wordstar-slot-undo";
pub const WORDSTAR_SLOT_REDO_ID: &str = "wordstar-slot-redo";
pub const WORDSTAR_SLOT_MOVE_UP_ID: &str = "wordstar-slot-move-up";
pub const WORDSTAR_SLOT_MOVE_DOWN_ID: &str = "wordstar-slot-move-down";
pub const WORDSTAR_SLOT_DUPLICATE_ID: &str = "wordstar-slot-duplicate";
pub const WORDSTAR_SLOT_TURN_INTO_ID: &str = "wordstar-slot-turn-into";
pub const WORDSTAR_SLOT_INSERT_BELOW_ID: &str = "wordstar-slot-insert-below";

/// Active left-hand WordStar ring scope (persisted in `settings.json`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum WordStarRingMode {
    Minimal,
    #[default]
    Extended,
}

/// Closed union of every left-hand motion and right-hand verb in the WordStar keyboard grammar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WordStarSlot {
    // Left-hand minimal diamond (E S D X)
    LineUp,
    LineDown,
    CharLeft,
    CharRight,
    // Left-hand extended ring (A F W Z R C)
    WordLeft,
    WordRight,
    SentencePrev,
    SentenceNext,
    BlockUp,
    BlockDown,
    // Right-hand selection verbs (blue; visible only while text or blocks are selected)
    SelBold,
    SelItalic,
    SelUnderline,
    SelStrikethrough,
    SelLink,
    SelCopy,
    SelCut,
    // Right-hand always-on edit/history verbs (quiet teal/neutral)
    EditPaste,
    EditUndo,
    EditRedo,
    // Right-hand always-on adaptive block verbs (quiet teal/neutral)
    BlockMoveUp,
    BlockMoveDown,
    BlockDuplicate,
    BlockTurnInto,
    BlockInsertBelow,
}

impl WordStarSlot {
    #[must_use]
    pub const fn is_motion(self) -> bool {
        matches!(
            self,
            Self::LineUp
                | Self::LineDown
                | Self::CharLeft
                | Self::CharRight
                | Self::WordLeft
                | Self::WordRight
                | Self::SentencePrev
                | Self::SentenceNext
                | Self::BlockUp
                | Self::BlockDown
        )
    }

    #[must_use]
    pub const fn is_extended_motion(self) -> bool {
        matches!(
            self,
            Self::WordLeft
                | Self::WordRight
                | Self::SentencePrev
                | Self::SentenceNext
                | Self::BlockUp
                | Self::BlockDown
        )
    }

    #[must_use]
    pub const fn is_selection_verb(self) -> bool {
        matches!(
            self,
            Self::SelBold
                | Self::SelItalic
                | Self::SelUnderline
                | Self::SelStrikethrough
                | Self::SelLink
                | Self::SelCopy
                | Self::SelCut
        )
    }

    #[must_use]
    pub const fn key_cap(self) -> &'static str {
        match self {
            Self::LineUp => "E",
            Self::LineDown => "X",
            Self::CharLeft => "S",
            Self::CharRight => "D",
            Self::WordLeft => "A",
            Self::WordRight => "F",
            Self::SentencePrev => "W",
            Self::SentenceNext => "Z",
            Self::BlockUp => "R",
            Self::BlockDown => "C",
            Self::SelBold => "B",
            Self::SelItalic => "I",
            Self::SelUnderline => "U",
            Self::SelStrikethrough => "H",
            Self::SelLink => "K",
            Self::SelCopy => "Y",
            Self::SelCut => "⌫",
            Self::EditPaste => "P",
            Self::EditUndo => ",",
            Self::EditRedo => ".",
            Self::BlockMoveUp => "O",
            Self::BlockMoveDown => "L",
            Self::BlockDuplicate => "J",
            Self::BlockTurnInto => "/",
            Self::BlockInsertBelow => "N",
        }
    }

    #[must_use]
    pub const fn widget_id(self) -> Option<&'static str> {
        match self {
            Self::SelBold => Some(WORDSTAR_SLOT_BOLD_ID),
            Self::SelItalic => Some(WORDSTAR_SLOT_ITALIC_ID),
            Self::SelUnderline => Some(WORDSTAR_SLOT_UNDERLINE_ID),
            Self::SelStrikethrough => Some(WORDSTAR_SLOT_STRIKE_ID),
            Self::SelLink => Some(WORDSTAR_SLOT_LINK_ID),
            Self::SelCopy => Some(WORDSTAR_SLOT_COPY_ID),
            Self::SelCut => Some(WORDSTAR_SLOT_CUT_ID),
            Self::EditPaste => Some(WORDSTAR_SLOT_PASTE_ID),
            Self::EditUndo => Some(WORDSTAR_SLOT_UNDO_ID),
            Self::EditRedo => Some(WORDSTAR_SLOT_REDO_ID),
            Self::BlockMoveUp => Some(WORDSTAR_SLOT_MOVE_UP_ID),
            Self::BlockMoveDown => Some(WORDSTAR_SLOT_MOVE_DOWN_ID),
            Self::BlockDuplicate => Some(WORDSTAR_SLOT_DUPLICATE_ID),
            Self::BlockTurnInto => Some(WORDSTAR_SLOT_TURN_INTO_ID),
            Self::BlockInsertBelow => Some(WORDSTAR_SLOT_INSERT_BELOW_ID),
            _ => None,
        }
    }

    #[must_use]
    pub fn label(self, select: bool, selected_block_count: usize) -> String {
        if selected_block_count > 1 {
            match self {
                Self::SelCut => return format!("Del {selected_block_count}"),
                Self::BlockMoveUp => return format!("↑ {selected_block_count} Blks"),
                Self::BlockMoveDown => return format!("↓ {selected_block_count} Blks"),
                Self::BlockDuplicate => return format!("Dup {selected_block_count}"),
                Self::BlockTurnInto => return format!("Type ({selected_block_count})…"),
                _ => {}
            }
        } else if selected_block_count == 1 && self == Self::SelCut {
            return "Del Blk".to_owned();
        }
        let text = match (self, select) {
            (Self::LineUp, false) => "↑ Line",
            (Self::LineUp, true) => "Sel ↑ Line",
            (Self::LineDown, false) => "↓ Line",
            (Self::LineDown, true) => "Sel ↓ Line",
            (Self::CharLeft, false) => "← Ch",
            (Self::CharLeft, true) => "Sel ←",
            (Self::CharRight, false) => "→ Ch",
            (Self::CharRight, true) => "Sel →",
            (Self::WordLeft, false) => "← Wd",
            (Self::WordLeft, true) => "Sel Wd",
            (Self::WordRight, false) => "→ Wd",
            (Self::WordRight, true) => "Sel Wd",
            (Self::SentencePrev, false) => "« Sent",
            (Self::SentencePrev, true) => "Sel « Snt",
            (Self::SentenceNext, false) => "Sent »",
            (Self::SentenceNext, true) => "Sel Snt »",
            (Self::BlockUp, false) => "↑ Blk",
            (Self::BlockUp, true) => "Sel ↑ Blk",
            (Self::BlockDown, false) => "↓ Blk",
            (Self::BlockDown, true) => "Sel ↓ Blk",
            (Self::SelBold, _) => "Bold",
            (Self::SelItalic, _) => "Italic",
            (Self::SelUnderline, _) => "Underline",
            (Self::SelStrikethrough, _) => "Strike",
            (Self::SelLink, _) => "Link",
            (Self::SelCopy, _) => "Copy",
            (Self::SelCut, _) => "Cut",
            (Self::EditPaste, _) => "Paste",
            (Self::EditUndo, _) => "Undo",
            (Self::EditRedo, _) => "Redo",
            (Self::BlockMoveUp, _) => "↑ Blk",
            (Self::BlockMoveDown, _) => "↓ Blk",
            (Self::BlockDuplicate, _) => "Dup",
            (Self::BlockTurnInto, _) => "Type…",
            (Self::BlockInsertBelow, _) => "New…",
        };
        text.to_owned()
    }
}

/// Exhaustive outcome of stepping by one sentence inside a single block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SentenceStepOutcome {
    Moved(usize),
    CrossPrevBlock,
    CrossNextBlock,
    AtEndOfBlock(usize),
}

/// Maps a `Ctrl`-modified key into a [`WordStarSlot`], enforcing Minimal vs Extended ring scope
/// and hiding selection-only verbs when `has_selection` is false.
pub fn map_wordstar_chord(
    ring: WordStarRingMode,
    has_selection: bool,
    key: &Key,
) -> Option<WordStarSlot> {
    let extended = ring == WordStarRingMode::Extended;
    match key {
        Key::Backspace if has_selection => Some(WordStarSlot::SelCut),
        Key::Char(ch) => match ch.to_ascii_lowercase() {
            // Left-hand WordStar motion/selection diamond
            'e' => Some(WordStarSlot::LineUp),
            'x' => Some(WordStarSlot::LineDown),
            's' => Some(WordStarSlot::CharLeft),
            'd' => Some(WordStarSlot::CharRight),
            'a' if extended => Some(WordStarSlot::WordLeft),
            'f' if extended => Some(WordStarSlot::WordRight),
            'w' if extended => Some(WordStarSlot::SentencePrev),
            'z' if extended => Some(WordStarSlot::SentenceNext),
            'r' if extended => Some(WordStarSlot::BlockUp),
            'c' if extended => Some(WordStarSlot::BlockDown),
            // Right-hand selection verbs (blue; only when text or whole block(s) selected)
            'b' if has_selection => Some(WordStarSlot::SelBold),
            'i' if has_selection => Some(WordStarSlot::SelItalic),
            'u' if has_selection => Some(WordStarSlot::SelUnderline),
            'h' if has_selection => Some(WordStarSlot::SelStrikethrough),
            'k' if has_selection => Some(WordStarSlot::SelLink),
            'y' if has_selection => Some(WordStarSlot::SelCopy),
            // Right-hand always-on edit/history verbs
            'p' => Some(WordStarSlot::EditPaste),
            ',' | '<' => Some(WordStarSlot::EditUndo),
            '.' | '>' => Some(WordStarSlot::EditRedo),
            // Right-hand always-on adaptive block verbs
            'o' => Some(WordStarSlot::BlockMoveUp),
            'l' => Some(WordStarSlot::BlockMoveDown),
            'j' => Some(WordStarSlot::BlockDuplicate),
            '/' | '?' => Some(WordStarSlot::BlockTurnInto),
            'n' => Some(WordStarSlot::BlockInsertBelow),
            _ => None,
        },
        _ => None,
    }
}

const ABBREVIATIONS: &[&str] = &[
    "mr.", "mrs.", "ms.", "dr.", "prof.", "st.", "jr.", "sr.", "vs.", "etc.", "fig.", "no.",
    "e.g.", "i.e.", "al.",
];

fn ends_with_abbreviation(prefix: &str) -> bool {
    let trimmed = prefix.trim_end_matches(['"', '\'', ')', ']', '\u{201d}', '\u{2019}']);
    let token = trimmed
        .rsplit(|c: char| c.is_whitespace() || c == '(' || c == '[' || c == '"' || c == '\'')
        .next()
        .unwrap_or("");
    let lower = token.to_ascii_lowercase();
    ABBREVIATIONS.iter().any(|&abbr| lower == abbr)
}

/// Returns sorted byte offsets of sentence starts `(start, trimmed_end)` within `text`.
fn collect_sentence_spans(text: &str) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let len = text.len();
    let mut spans = Vec::new();
    let mut start = 0usize;
    while start < len && text[start..].starts_with(char::is_whitespace) {
        start += text[start..].chars().next().map_or(1, char::len_utf8);
    }
    if start >= len {
        return spans;
    }

    let mut idx = start;
    while idx < len {
        let ch = text[idx..].chars().next().unwrap_or('\0');
        let next = idx + ch.len_utf8();
        if matches!(ch, '.' | '!' | '?') {
            let mut end = next;
            while end < len {
                let c2 = text[end..].chars().next().unwrap_or('\0');
                if matches!(c2, '"' | '\'' | ')' | ']' | '\u{201d}' | '\u{2019}') {
                    end += c2.len_utf8();
                } else {
                    break;
                }
            }
            let at_boundary = end >= len
                || text[end..]
                    .chars()
                    .next()
                    .is_some_and(char::is_whitespace);
            if at_boundary && !(ch == '.' && ends_with_abbreviation(&text[..next])) {
                spans.push((start, end));
                let mut next_start = end;
                while next_start < len && bytes[next_start].is_ascii_whitespace() {
                    next_start += 1;
                }
                while next_start < len && text[next_start..].starts_with(char::is_whitespace) {
                    next_start += text[next_start..].chars().next().map_or(1, char::len_utf8);
                }
                start = next_start;
                idx = next_start;
                continue;
            }
        }
        idx = next;
    }
    if start < len {
        let trimmed_end = text[start..].trim_end().len() + start;
        spans.push((start, trimmed_end.max(start)));
    }
    spans
}

/// Steps by one sentence inside `text` from `offset`, skipping common abbreviations (`Dr.`,
/// `Mr.`, `Mrs.`, `Ms.`, `Prof.`, `e.g.`, `i.e.`, `Fig.`, `vs.`).
pub fn step_sentence_offset(
    text: &str,
    offset: usize,
    forward: bool,
    select: bool,
) -> SentenceStepOutcome {
    let mut off = offset.min(text.len());
    while off > 0 && !text.is_char_boundary(off) {
        off -= 1;
    }
    let spans = collect_sentence_spans(text);
    if spans.is_empty() {
        return if forward {
            SentenceStepOutcome::CrossNextBlock
        } else {
            SentenceStepOutcome::CrossPrevBlock
        };
    }

    if forward {
        if select {
            for &(_, end) in &spans {
                if end > off {
                    return SentenceStepOutcome::Moved(end);
                }
            }
            let last_end = spans.last().map_or(text.len(), |&(_, e)| e);
            if off < last_end {
                return SentenceStepOutcome::AtEndOfBlock(last_end);
            }
            return SentenceStepOutcome::CrossNextBlock;
        }
        for &(start, _) in &spans {
            if start > off {
                return SentenceStepOutcome::Moved(start);
            }
        }
        let last_end = spans.last().map_or(text.len(), |&(_, e)| e);
        if off < last_end {
            SentenceStepOutcome::AtEndOfBlock(last_end)
        } else {
            SentenceStepOutcome::CrossNextBlock
        }
    } else {
        for &(start, _) in spans.iter().rev() {
            if start < off {
                return SentenceStepOutcome::Moved(start);
            }
        }
        if off > 0 {
            SentenceStepOutcome::Moved(0)
        } else {
            SentenceStepOutcome::CrossPrevBlock
        }
    }
}

/// Synchronizes `selected_blocks` with `session.selection()` via the shared
/// [`crate::doc_widget::classify_selection_range`] authority: promotes when every intersecting
/// block has all of its text selected and demotes back to inline when any block is partial.
pub fn sync_whole_block_selection_promotion(
    doc: &DocumentBuffer,
    session: &EditorSession,
    selected_blocks: &mut BTreeSet<usize>,
) {
    let Some(sel) = session.selection() else {
        return;
    };
    let count = doc.block_count();
    if sel.end.block >= count {
        selected_blocks.clear();
        return;
    }
    match crate::doc_widget::classify_selection_range(
        sel.start,
        sel.end,
        crate::doc_widget::BlockPromotionScope::SingleOrMultiBlock,
        |b| doc.block_text_len(b),
    ) {
        crate::doc_widget::SelectionRangeOutcome::WholeBlocks { first, last, .. } => {
            selected_blocks.clear();
            for idx in first..=last {
                selected_blocks.insert(idx);
            }
        }
        crate::doc_widget::SelectionRangeOutcome::Collapsed(_)
        | crate::doc_widget::SelectionRangeOutcome::Inline { .. } => {
            selected_blocks.clear();
        }
    }
}

/// Ephemeral WordStar perimeter-rail HUD microstate (never mirrored in `ReferenceUiModel`).
#[derive(Debug, Clone, Default)]
pub struct WordStarHudState {
    pub ctrl_held: bool,
    pub revealed: bool,
    pub dwell_epoch: u64,
    pub last_fired: Option<WordStarSlot>,
}

impl WordStarHudState {
    /// Updates `Ctrl` hold state. Returns `Some(epoch)` when a new `180 ms` dwell timer must arm.
    pub fn on_ctrl_changed(&mut self, held: bool) -> Option<u64> {
        if held == self.ctrl_held {
            return None;
        }
        self.ctrl_held = held;
        if held {
            self.revealed = false;
            self.dwell_epoch = self.dwell_epoch.wrapping_add(1).max(1);
            Some(self.dwell_epoch)
        } else {
            self.revealed = false;
            self.last_fired = None;
            None
        }
    }

    /// Reveals the perimeter rails when the matching dwell epoch expires while `Ctrl` stays held.
    pub fn on_dwell_timeout(&mut self, epoch: u64) {
        if self.ctrl_held && self.dwell_epoch == epoch {
            self.revealed = true;
        }
    }

    pub fn dismiss(&mut self) {
        self.ctrl_held = false;
        self.revealed = false;
        self.last_fired = None;
    }

    #[must_use]
    pub fn armed_dwell_epoch(&self) -> Option<u64> {
        (self.ctrl_held && !self.revealed).then_some(self.dwell_epoch)
    }

    #[must_use]
    pub fn is_visible(&self) -> bool {
        self.ctrl_held && self.revealed
    }
}
