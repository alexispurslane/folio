use ropey::{Rope, RopeSlice};
use std::borrow::Cow;
use std::ops::Range;

/// Default logical line height (pixels) used to estimate unshaped paragraph heights.
const ESTIMATED_LINE_HEIGHT_PX: f32 = 29.0;
/// Approximate characters per line at a 68-character prose measure.
const ESTIMATED_CHARS_PER_LINE: usize = 68;
/// Vertical paragraph spacing (pixels) added to each estimated block.
const ESTIMATED_PARAGRAPH_GAP_PX: f32 = 14.0;

pub fn estimate_block_height_px(byte_len: usize) -> f32 {
    let lines = (byte_len / ESTIMATED_CHARS_PER_LINE).max(1) as f32;
    lines * ESTIMATED_LINE_HEIGHT_PX + ESTIMATED_PARAGRAPH_GAP_PX
}

pub fn count_words_str(s: &str) -> usize {
    if s.is_ascii() {
        let mut words = 0usize;
        let mut in_word = false;
        for &b in s.as_bytes() {
            let ws = b.is_ascii_whitespace() || b == 0x0B;
            if !ws && !in_word {
                words += 1;
            }
            in_word = !ws;
        }
        return words;
    }
    let mut words = 0usize;
    let mut in_word = false;
    for ch in s.chars() {
        if ch.is_whitespace() {
            in_word = false;
        } else if !in_word {
            in_word = true;
            words += 1;
        }
    }
    words
}

pub fn count_words_rope(slice: RopeSlice<'_>) -> usize {
    let mut words = 0usize;
    let mut in_word = false;
    for chunk in slice.chunks() {
        for ch in chunk.chars() {
            if ch.is_whitespace() {
                in_word = false;
            } else if !in_word {
                in_word = true;
                words += 1;
            }
        }
    }
    words
}

pub(super) fn rope_has_non_whitespace(rope: &Rope) -> bool {
    for chunk in rope.chunks() {
        if chunk.chars().any(|c| !c.is_whitespace()) {
            return true;
        }
    }
    false
}

pub(super) fn rope_to_cow(rope: &Rope) -> Cow<'_, str> {
    match rope.slice(..).as_str() {
        Some(s) => Cow::Borrowed(s),
        None => Cow::Owned(rope.to_string()),
    }
}

/// Counts `(!word -> word)` boundary transitions across `(prev_is_word, chars, next_is_word)`.
pub(super) fn count_word_transitions(
    prev_is_word: bool,
    chars: impl Iterator<Item = char>,
    next_is_word: bool,
) -> isize {
    let mut count = 0isize;
    let mut in_word = prev_is_word;
    for ch in chars {
        let w = !ch.is_whitespace();
        if w && !in_word {
            count += 1;
        }
        in_word = w;
    }
    if next_is_word && !in_word {
        count += 1;
    }
    count
}

/// Replaces `byte_range` inside `rope` in O(log N + |removed| + |inserted|) and computes the
/// exact word-count delta by inspecting only the 1-character boundary neighbors.
pub(super) fn replace_rope_range_incremental(
    rope: &mut Rope,
    byte_range: Range<usize>,
    replacement: &str,
) -> (String, isize) {
    let len = rope.len_bytes();
    let start_b = rope_floor_char_boundary(rope, byte_range.start.min(len));
    let end_b = rope_floor_char_boundary(rope, byte_range.end.min(len)).max(start_b);
    let start_c = rope.byte_to_char(start_b);
    let end_c = rope.byte_to_char(end_b);

    let prev_is_word = start_c > 0 && !rope.char(start_c - 1).is_whitespace();
    let next_is_word = end_c < rope.len_chars() && !rope.char(end_c).is_whitespace();

    let removed = if start_c < end_c {
        rope.slice(start_c..end_c).to_string()
    } else {
        String::new()
    };

    let before_transitions = count_word_transitions(prev_is_word, removed.chars(), next_is_word);
    let after_transitions = count_word_transitions(prev_is_word, replacement.chars(), next_is_word);
    let word_delta = after_transitions - before_transitions;

    if start_c < end_c {
        rope.remove(start_c..end_c);
    }
    if !replacement.is_empty() {
        rope.insert(start_c, replacement);
    }

    (removed, word_delta)
}

pub fn rope_floor_char_boundary(rope: &Rope, byte_idx: usize) -> usize {
    let clamped = byte_idx.min(rope.len_bytes());
    let ch = rope.byte_to_char(clamped);
    let aligned = rope.char_to_byte(ch);
    if aligned > clamped && ch > 0 {
        rope.char_to_byte(ch - 1)
    } else {
        aligned
    }
}

pub fn rope_prev_char_boundary(rope: &Rope, byte_idx: usize) -> usize {
    let aligned = rope_floor_char_boundary(rope, byte_idx);
    if aligned == 0 {
        return 0;
    }
    let ch = rope.byte_to_char(aligned);
    rope.char_to_byte(ch.saturating_sub(1))
}

pub fn rope_next_char_boundary(rope: &Rope, byte_idx: usize) -> usize {
    let aligned = rope_floor_char_boundary(rope, byte_idx);
    if aligned >= rope.len_bytes() {
        return rope.len_bytes();
    }
    let ch = rope.byte_to_char(aligned);
    rope.char_to_byte((ch + 1).min(rope.len_chars()))
}

pub fn floor_char_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

pub fn prev_char_boundary(s: &str, idx: usize) -> usize {
    let mut p = floor_char_boundary(s, idx);
    if p == 0 {
        return 0;
    }
    p -= 1;
    while p > 0 && !s.is_char_boundary(p) {
        p -= 1;
    }
    p
}

pub fn next_char_boundary(s: &str, idx: usize) -> usize {
    let p = floor_char_boundary(s, idx);
    if p >= s.len() {
        return s.len();
    }
    s[p..]
        .chars()
        .next()
        .map_or(s.len(), |ch| p + ch.len_utf8())
}
