//! Surrounding-text UTF-8/UTF-16 diff engine for mobile IME autocorrect, predictive bar
//! replacements, swipe-to-type commits, and hold-backspace deletion.

use std::ops::Range;

/// Current editable block's surrounding text and selection offsets mirrored to a soft-keyboard IME.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SurroundingSnapshot {
    pub block_text: String,
    pub selection_utf8: Range<usize>,
    pub selection_utf16: Range<usize>,
    pub has_prev_block: bool,
}

/// Atomic character-granular replacement relative to the active cursor or selection.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SurroundingTextDelta {
    pub delete_before_chars: usize,
    pub delete_after_chars: usize,
    pub insert_text: String,
}

impl SurroundingTextDelta {
    /// Returns `true` when this delta deletes zero characters and inserts nothing.
    pub fn is_noop(&self) -> bool {
        self.delete_before_chars == 0 && self.delete_after_chars == 0 && self.insert_text.is_empty()
    }
}

/// Classified update derived from comparing a browser/mobile `<textarea>` value against the
/// last [`SurroundingSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SurroundingTextareaEvent {
    NoChange,
    BackspaceAtBlockStart,
    InsertWithNewline(SurroundingTextDelta),
    ReplaceSurrounding(SurroundingTextDelta),
}

fn clamp_char_boundary(s: &str, raw_byte: usize) -> usize {
    let mut b = raw_byte.min(s.len());
    while b > 0 && !s.is_char_boundary(b) {
        b -= 1;
    }
    b
}

/// Converts a UTF-8 byte offset in `s` (clamped down to a valid character boundary) to a UTF-16
/// code-unit offset.
pub fn utf8_byte_to_utf16_offset(s: &str, byte_offset: usize) -> usize {
    let clamped = clamp_char_boundary(s, byte_offset);
    s[..clamped].chars().map(char::len_utf16).sum()
}

/// Converts a UTF-16 code-unit offset in `s` to a valid UTF-8 character boundary byte offset.
/// Offsets falling inside a surrogate pair snap down to the start of that scalar value.
pub fn utf16_offset_to_utf8_byte(s: &str, utf16_offset: usize) -> usize {
    let mut units = 0usize;
    for (byte_idx, ch) in s.char_indices() {
        let next_units = units + ch.len_utf16();
        if utf16_offset < next_units {
            return byte_idx;
        }
        units = next_units;
    }
    s.len()
}

fn common_prefix_bytes(a: &str, b: &str) -> usize {
    let mut bytes = 0usize;
    for (ca, cb) in a.chars().zip(b.chars()) {
        if ca != cb {
            break;
        }
        bytes += ca.len_utf8();
    }
    bytes
}

fn common_suffix_bytes(a: &str, b: &str) -> usize {
    let mut bytes = 0usize;
    for (ca, cb) in a.chars().rev().zip(b.chars().rev()) {
        if ca != cb {
            break;
        }
        bytes += ca.len_utf8();
    }
    bytes
}

/// Computes the minimal [`SurroundingTextDelta`] transforming `(prev_text, prev_selection_utf16)`
/// into `(new_text, new_cursor_utf16)` using Unicode scalar counts around the previous selection.
pub fn compute_surrounding_text_delta(
    prev_text: &str,
    prev_selection_utf16: Range<usize>,
    new_text: &str,
    new_cursor_utf16: usize,
) -> SurroundingTextDelta {
    let sel_start_u16 = prev_selection_utf16.start.min(prev_selection_utf16.end);
    let sel_end_u16 = prev_selection_utf16.start.max(prev_selection_utf16.end);
    let sel_lo = utf16_offset_to_utf8_byte(prev_text, sel_start_u16);
    let sel_hi = utf16_offset_to_utf8_byte(prev_text, sel_end_u16);
    let new_cur = utf16_offset_to_utf8_byte(new_text, new_cursor_utf16);

    if prev_text == new_text && sel_lo == sel_hi {
        return SurroundingTextDelta::default();
    }

    let prev_before = &prev_text[..sel_lo];
    let prev_after = &prev_text[sel_hi..];
    let new_before = &new_text[..new_cur];
    let new_after = &new_text[new_cur..];

    let prefix_bytes = common_prefix_bytes(prev_before, new_before);
    let suffix_bytes = common_suffix_bytes(prev_after, new_after);
    let insert_end = new_text.len() - suffix_bytes;

    SurroundingTextDelta {
        delete_before_chars: prev_before[prefix_bytes..].chars().count(),
        delete_after_chars: prev_after[..prev_after.len() - suffix_bytes].chars().count(),
        insert_text: new_text[prefix_bytes..insert_end].to_owned(),
    }
}

/// Diffs an updated mobile `<textarea>` value (with optional leading sentinel `\n` when
/// `snapshot.has_prev_block` is `true`) against `snapshot`.
pub fn diff_textarea_surrounding(
    snapshot: &SurroundingSnapshot,
    new_textarea_value: &str,
    new_cursor_utf16: usize,
) -> SurroundingTextareaEvent {
    let delta = if snapshot.has_prev_block {
        if !new_textarea_value.starts_with('\n')
            && snapshot.selection_utf16 == (0..0)
            && new_textarea_value == snapshot.block_text
            && new_cursor_utf16 == 0
        {
            return SurroundingTextareaEvent::BackspaceAtBlockStart;
        }
        if let Some(stripped) = new_textarea_value.strip_prefix('\n') {
            compute_surrounding_text_delta(
                &snapshot.block_text,
                snapshot.selection_utf16.clone(),
                stripped,
                new_cursor_utf16.saturating_sub(1),
            )
        } else {
            compute_surrounding_text_delta(
                &snapshot.block_text,
                snapshot.selection_utf16.clone(),
                new_textarea_value,
                new_cursor_utf16,
            )
        }
    } else {
        compute_surrounding_text_delta(
            &snapshot.block_text,
            snapshot.selection_utf16.clone(),
            new_textarea_value,
            new_cursor_utf16,
        )
    };

    if delta.is_noop() {
        SurroundingTextareaEvent::NoChange
    } else if delta.insert_text.contains('\n') {
        SurroundingTextareaEvent::InsertWithNewline(delta)
    } else {
        SurroundingTextareaEvent::ReplaceSurrounding(delta)
    }
}
