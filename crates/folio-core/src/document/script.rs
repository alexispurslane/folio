//! Composable screenplay block kinds (`ScriptElementKind`) and pure screenplay text helpers.

use super::block::{Block, BlockData, BlockType};
use serde::{Deserialize, Serialize};
use std::ops::Range;
use std::sync::Arc;

/// Closed enum of all seven composable screenplay block kinds stored inside [`super::BlockData::Script`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScriptElementKind {
    SceneHeading,
    Action,
    Character,
    Parenthetical,
    Dialogue,
    Transition,
    Shot,
}

impl ScriptElementKind {
    /// All seven screenplay element kinds in canonical display order.
    pub const ALL: [Self; 7] = [
        Self::SceneHeading,
        Self::Action,
        Self::Character,
        Self::Parenthetical,
        Self::Dialogue,
        Self::Transition,
        Self::Shot,
    ];

    /// Canonical snake_case wire name used in `.folio` JSON and `<!-- folio:block ... -->`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SceneHeading => "scene_heading",
            Self::Action => "action",
            Self::Character => "character",
            Self::Parenthetical => "parenthetical",
            Self::Dialogue => "dialogue",
            Self::Transition => "transition",
            Self::Shot => "shot",
        }
    }

    /// Parses a case-insensitive snake_case element name back into [`Self`].
    pub fn from_str_name(name: &str) -> Option<Self> {
        if name.eq_ignore_ascii_case("scene_heading") {
            Some(Self::SceneHeading)
        } else if name.eq_ignore_ascii_case("action") {
            Some(Self::Action)
        } else if name.eq_ignore_ascii_case("character") {
            Some(Self::Character)
        } else if name.eq_ignore_ascii_case("parenthetical") {
            Some(Self::Parenthetical)
        } else if name.eq_ignore_ascii_case("dialogue") {
            Some(Self::Dialogue)
        } else if name.eq_ignore_ascii_case("transition") {
            Some(Self::Transition)
        } else if name.eq_ignore_ascii_case("shot") {
            Some(Self::Shot)
        } else {
            None
        }
    }

    /// Human-readable display label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::SceneHeading => "Scene Heading",
            Self::Action => "Action",
            Self::Character => "Character",
            Self::Parenthetical => "Parenthetical",
            Self::Dialogue => "Dialogue",
            Self::Transition => "Transition",
            Self::Shot => "Shot",
        }
    }

    /// Whether this screenplay element displays in uppercase by convention.
    pub const fn is_uppercase(self) -> bool {
        matches!(
            self,
            Self::SceneHeading | Self::Character | Self::Transition | Self::Shot
        )
    }

    /// Whether pagination keeps this element attached to the following block.
    pub const fn is_keep_with_next(self) -> bool {
        matches!(
            self,
            Self::SceneHeading | Self::Character | Self::Parenthetical | Self::Shot
        )
    }

    /// Corresponding [`BlockType`] variant.
    pub const fn block_type(self) -> BlockType {
        match self {
            Self::SceneHeading => BlockType::SceneHeading,
            Self::Action => BlockType::Action,
            Self::Character => BlockType::Character,
            Self::Parenthetical => BlockType::Parenthetical,
            Self::Dialogue => BlockType::Dialogue,
            Self::Transition => BlockType::Transition,
            Self::Shot => BlockType::Shot,
        }
    }
}

/// Matches case-insensitive screenplay scene-heading intro prefixes typed at column 0 of a
/// `Text` block (`INT. `, `EXT. `, `INT./EXT. `, `I/E. `), returning the canonical uppercased prefix.
pub(super) fn match_scene_heading_prefix(prefix: &str) -> Option<&'static str> {
    if prefix.eq_ignore_ascii_case("int. ") {
        Some("INT. ")
    } else if prefix.eq_ignore_ascii_case("ext. ") {
        Some("EXT. ")
    } else if prefix.eq_ignore_ascii_case("int./ext. ") {
        Some("INT./EXT. ")
    } else if prefix.eq_ignore_ascii_case("i/e. ") {
        Some("I/E. ")
    } else {
        None
    }
}

/// Contiguous left and right speaker turn ranges forming one paired Dual Dialogue unit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DualDialogueSpan {
    /// Left speaker turn (`Character { dual: false }` + 0 or more `Parenthetical`/`Dialogue`).
    pub left_range: Range<usize>,
    /// Right speaker turn (`Character { dual: true }` + 0 or more `Parenthetical`/`Dialogue`).
    /// Always satisfies `left_range.end == right_range.start`.
    pub right_range: Range<usize>,
}

impl DualDialogueSpan {
    /// Combined contiguous block range `left_range.start..right_range.end`.
    #[inline]
    pub fn full_range(&self) -> Range<usize> {
        self.left_range.start..self.right_range.end
    }

    /// Returns `true` when `idx` belongs to the left speaker turn.
    #[inline]
    pub fn is_left(&self, idx: usize) -> bool {
        self.left_range.contains(&idx)
    }

    /// Returns `true` when `idx` belongs to the right speaker turn.
    #[inline]
    pub fn is_right(&self, idx: usize) -> bool {
        self.right_range.contains(&idx)
    }

    /// Returns `true` when `idx` belongs to either turn of this Dual Dialogue pair.
    #[inline]
    pub fn contains(&self, idx: usize) -> bool {
        self.left_range.start <= idx && idx < self.right_range.end
    }
}

fn is_dialogue_body(data: &BlockData) -> bool {
    matches!(
        data,
        BlockData::Script {
            kind: ScriptElementKind::Parenthetical | ScriptElementKind::Dialogue,
            ..
        }
    )
}

fn character_dual_flag(data: &BlockData) -> Option<bool> {
    match data {
        BlockData::Script {
            kind: ScriptElementKind::Character,
            dual,
            ..
        } => Some(*dual),
        _ => None,
    }
}

fn find_turn_start<'a>(
    len: usize,
    get: &impl Fn(usize) -> &'a Block,
    idx: usize,
) -> Option<(usize, bool)> {
    if idx >= len {
        return None;
    }
    let data = &get(idx).data;
    if let Some(dual) = character_dual_flag(data) {
        return Some((idx, dual));
    }
    if !is_dialogue_body(data) {
        return None;
    }
    let mut cur = idx;
    while cur > 0 {
        cur -= 1;
        let prev = &get(cur).data;
        if let Some(dual) = character_dual_flag(prev) {
            return Some((cur, dual));
        }
        if !is_dialogue_body(prev) {
            return None;
        }
    }
    None
}

fn scan_turn_end<'a>(len: usize, get: &impl Fn(usize) -> &'a Block, char_idx: usize) -> usize {
    let mut end = char_idx + 1;
    while end < len && is_dialogue_body(&get(end).data) {
        end += 1;
    }
    end
}

pub(super) fn detect_dual_dialogue_with<'a>(
    len: usize,
    get: impl Fn(usize) -> &'a Block,
    idx: usize,
) -> Option<DualDialogueSpan> {
    let (turn_start, is_dual) = find_turn_start(len, &get, idx)?;
    let turn_end = scan_turn_end(len, &get, turn_start);

    if is_dual {
        if turn_start == 0 {
            return None;
        }
        let (left_start, left_is_dual) = find_turn_start(len, &get, turn_start - 1)?;
        if left_is_dual {
            return None;
        }
        Some(DualDialogueSpan {
            left_range: left_start..turn_start,
            right_range: turn_start..turn_end,
        })
    } else {
        if turn_end >= len || character_dual_flag(&get(turn_end).data) != Some(true) {
            return None;
        }
        let right_end = scan_turn_end(len, &get, turn_end);
        Some(DualDialogueSpan {
            left_range: turn_start..turn_end,
            right_range: turn_end..right_end,
        })
    }
}

/// Detects whether `blocks[idx]` belongs to a valid Dual Dialogue pair, returning both the
/// left (`Character { dual: false }` + body) and right (`Character { dual: true }` + body)
/// ranges. Returns `None` for unpaired `Character { dual: true }` blocks.
pub fn detect_dual_dialogue_pair(blocks: &[Arc<Block>], idx: usize) -> Option<DualDialogueSpan> {
    detect_dual_dialogue_with(blocks.len(), |i| blocks[i].as_ref(), idx)
}

/// Returns `true` when `line` is non-empty, contains no lowercase characters, and ends with `TO:`
/// after trimming (for example `CUT TO:`, `DISSOLVE TO:`, `SMASH CUT TO:`).
pub(super) fn is_uppercase_transition(line: &str) -> bool {
    let trimmed = line.trim();
    !trimmed.is_empty()
        && trimmed.ends_with("TO:")
        && trimmed.chars().any(char::is_alphabetic)
        && !trimmed.chars().any(char::is_lowercase)
}

/// Returns `true` when an `Action` block line should promote to a `Transition` on `Enter`:
/// either [`is_uppercase_transition`] holds, or the trimmed line ends with ASCII case-insensitive
/// `"to:"` preceded by a short phrase (at most 4 words, no sentence-ending `.`/`!`/`?`,
/// non-alphanumeric boundary before `"to:"`) containing whole-word `"cut"` (ASCII case-insensitive).
pub fn is_auto_transition(line: &str) -> bool {
    if is_uppercase_transition(line) {
        return true;
    }
    let trimmed = line.trim();
    if trimmed.len() < 3 {
        return false;
    }
    let tail_start = trimmed.len() - 3;
    if !trimmed.is_char_boundary(tail_start) || !trimmed[tail_start..].eq_ignore_ascii_case("to:") {
        return false;
    }
    let prefix = &trimmed[..tail_start];
    if prefix.chars().last().is_none_or(char::is_alphanumeric) {
        return false;
    }
    if prefix.chars().any(|c| matches!(c, '.' | '!' | '?')) {
        return false;
    }
    let word_count = prefix.split_whitespace().count();
    if word_count == 0 || word_count > 4 {
        return false;
    }
    prefix
        .split(|c: char| !c.is_alphanumeric())
        .any(|w| w.eq_ignore_ascii_case("cut"))
}
