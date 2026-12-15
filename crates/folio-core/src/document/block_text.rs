//! Compact persistent UTF-8 block text (`Arc<str>` for blocks `<= 2,048` bytes, automatic
//! promotion to `ropey::Rope` above `2,048` bytes) preserving O(1) copy-on-write cloning and
//! O(log N) giant-block editing while cutting multi-million-word RAM usage by ~4x.

use super::text_utils::{
    count_word_transitions, count_words_rope, count_words_str, floor_char_boundary,
    next_char_boundary, prev_char_boundary, replace_rope_range_incremental,
    rope_floor_char_boundary, rope_has_non_whitespace, rope_next_char_boundary,
    rope_prev_char_boundary, rope_to_cow,
};
use ropey::Rope;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::borrow::Cow;
use std::fmt;
use std::ops::Range;
use std::sync::{Arc, OnceLock};

/// Byte threshold above which `BlockText` promotes from a contiguous `Arc<str>` to a
/// persistent `ropey::Rope` so large paragraphs and code blocks keep O(log N) edits.
pub const BLOCK_TEXT_ROPE_THRESHOLD: usize = 2_048;

fn empty_arc_str() -> Arc<str> {
    static EMPTY: OnceLock<Arc<str>> = OnceLock::new();
    Arc::clone(EMPTY.get_or_init(|| Arc::from("")))
}

#[derive(Debug, Clone)]
enum BlockTextRepr {
    Compact(Arc<str>),
    Rope(Rope),
}

/// Persistent UTF-8 text backing every text-bearing `BlockData` variant.
#[derive(Debug, Clone)]
pub struct BlockText {
    repr: BlockTextRepr,
}

impl Default for BlockText {
    fn default() -> Self {
        Self::new()
    }
}

impl PartialEq for BlockText {
    fn eq(&self, other: &Self) -> bool {
        match (&self.repr, &other.repr) {
            (BlockTextRepr::Compact(a), BlockTextRepr::Compact(b)) => a == b,
            (BlockTextRepr::Rope(a), BlockTextRepr::Rope(b)) => a == b,
            (BlockTextRepr::Compact(a), BlockTextRepr::Rope(b))
            | (BlockTextRepr::Rope(b), BlockTextRepr::Compact(a)) => {
                a.len() == b.len_bytes() && b.slice(..) == a.as_ref()
            }
        }
    }
}

impl Eq for BlockText {}

impl PartialEq<str> for BlockText {
    fn eq(&self, other: &str) -> bool {
        match &self.repr {
            BlockTextRepr::Compact(s) => s.as_ref() == other,
            BlockTextRepr::Rope(r) => r.len_bytes() == other.len() && r.slice(..) == other,
        }
    }
}

impl PartialEq<&str> for BlockText {
    fn eq(&self, other: &&str) -> bool {
        *self == **other
    }
}

impl PartialEq<String> for BlockText {
    fn eq(&self, other: &String) -> bool {
        *self == *other.as_str()
    }
}

impl fmt::Display for BlockText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.repr {
            BlockTextRepr::Compact(s) => f.write_str(s),
            BlockTextRepr::Rope(r) => {
                for chunk in r.chunks() {
                    f.write_str(chunk)?;
                }
                Ok(())
            }
        }
    }
}

impl Serialize for BlockText {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match &self.repr {
            BlockTextRepr::Compact(s) => serializer.serialize_str(s),
            BlockTextRepr::Rope(r) => {
                if let Some(s) = r.slice(..).as_str() {
                    serializer.serialize_str(s)
                } else {
                    serializer.serialize_str(&r.to_string())
                }
            }
        }
    }
}

impl<'de> Deserialize<'de> for BlockText {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Ok(Self::from(s))
    }
}

impl From<&str> for BlockText {
    fn from(s: &str) -> Self {
        Self::from_str_slice(s)
    }
}

impl From<String> for BlockText {
    fn from(s: String) -> Self {
        if s.is_empty() {
            Self::new()
        } else if s.len() <= BLOCK_TEXT_ROPE_THRESHOLD {
            Self {
                repr: BlockTextRepr::Compact(Arc::from(s)),
            }
        } else {
            Self {
                repr: BlockTextRepr::Rope(Rope::from_str(&s)),
            }
        }
    }
}

impl From<Rope> for BlockText {
    fn from(r: Rope) -> Self {
        let len = r.len_bytes();
        if len == 0 {
            Self::new()
        } else if len <= BLOCK_TEXT_ROPE_THRESHOLD / 2 {
            let cow = rope_to_cow(&r);
            Self {
                repr: BlockTextRepr::Compact(Arc::from(cow.as_ref())),
            }
        } else {
            Self {
                repr: BlockTextRepr::Rope(r),
            }
        }
    }
}

impl BlockText {
    /// Creates an empty `BlockText` sharing one process-wide `Arc<str>` with zero allocation.
    pub fn new() -> Self {
        Self {
            repr: BlockTextRepr::Compact(empty_arc_str()),
        }
    }

    /// Creates a `BlockText` from a `&str`, using `Arc<str>` up to `BLOCK_TEXT_ROPE_THRESHOLD`
    /// bytes and `ropey::Rope` above it.
    pub fn from_str_slice(s: &str) -> Self {
        if s.is_empty() {
            Self::new()
        } else if s.len() <= BLOCK_TEXT_ROPE_THRESHOLD {
            Self {
                repr: BlockTextRepr::Compact(Arc::from(s)),
            }
        } else {
            Self {
                repr: BlockTextRepr::Rope(Rope::from_str(s)),
            }
        }
    }

    /// Returns `true` when backed by compact `Arc<str>` rather than a multi-chunk `Rope`.
    pub fn is_compact(&self) -> bool {
        matches!(self.repr, BlockTextRepr::Compact(_))
    }

    /// O(1) UTF-8 byte length.
    pub fn len_bytes(&self) -> usize {
        match &self.repr {
            BlockTextRepr::Compact(s) => s.len(),
            BlockTextRepr::Rope(r) => r.len_bytes(),
        }
    }

    /// Returns the LF-delimited line count (`>= 1`) identically for `Compact` and `Rope`.
    pub fn len_lines(&self) -> usize {
        match &self.repr {
            BlockTextRepr::Compact(s) => 1 + s.bytes().filter(|&b| b == b'\n').count(),
            BlockTextRepr::Rope(r) => {
                1 + r
                    .chunks()
                    .map(|chunk| chunk.bytes().filter(|&b| b == b'\n').count())
                    .sum::<usize>()
            }
        }
    }

    /// Borrows `&str` in O(1) when stored contiguously, or collects rope chunks otherwise.
    pub fn as_cow(&self) -> Cow<'_, str> {
        match &self.repr {
            BlockTextRepr::Compact(s) => Cow::Borrowed(s),
            BlockTextRepr::Rope(r) => rope_to_cow(r),
        }
    }

    /// Borrows the underlying `Rope` when already promoted, or converts compact text to `Rope`.
    pub fn to_rope_cow(&self) -> Cow<'_, Rope> {
        match &self.repr {
            BlockTextRepr::Compact(s) => Cow::Owned(Rope::from_str(s)),
            BlockTextRepr::Rope(r) => Cow::Borrowed(r),
        }
    }

    /// Returns `true` if this text contains at least one non-whitespace Unicode scalar value.
    pub fn has_non_whitespace(&self) -> bool {
        match &self.repr {
            BlockTextRepr::Compact(s) => {
                if s.is_ascii() {
                    s.bytes().any(|b| !b.is_ascii_whitespace() && b != 0x0B)
                } else {
                    s.chars().any(|c| !c.is_whitespace())
                }
            }
            BlockTextRepr::Rope(r) => rope_has_non_whitespace(r),
        }
    }

    /// Counts whitespace-delimited words in the text.
    pub fn count_words(&self) -> usize {
        match &self.repr {
            BlockTextRepr::Compact(s) => count_words_str(s),
            BlockTextRepr::Rope(r) => count_words_rope(r.slice(..)),
        }
    }

    /// Zero-allocation check for whether this text contains the citation opener `"[@"`.
    pub fn contains_citation_start(&self) -> bool {
        self.contains_two_ascii_bytes(b'[', b'@')
    }

    /// Zero-allocation check for whether this text contains the entity tag opener `"[["`.
    pub fn contains_entity_tag_start(&self) -> bool {
        self.contains_two_ascii_bytes(b'[', b'[')
    }

    fn contains_two_ascii_bytes(&self, first: u8, second: u8) -> bool {
        let needle = [first, second];
        let needle_str = std::str::from_utf8(&needle).unwrap_or("");
        match &self.repr {
            BlockTextRepr::Compact(s) => s.contains(needle_str),
            BlockTextRepr::Rope(r) => {
                let mut prev_first = false;
                for chunk in r.chunks() {
                    let bytes = chunk.as_bytes();
                    if prev_first && bytes.first() == Some(&second) {
                        return true;
                    }
                    if chunk.contains(needle_str) {
                        return true;
                    }
                    prev_first = bytes.last() == Some(&first);
                }
                false
            }
        }
    }

    /// Appends the entire text into `out` without allocating an intermediate `String`.
    pub fn write_to(&self, out: &mut String) {
        match &self.repr {
            BlockTextRepr::Compact(s) => out.push_str(s),
            BlockTextRepr::Rope(r) => {
                for chunk in r.chunks() {
                    out.push_str(chunk);
                }
            }
        }
    }

    /// Floors `byte_idx` to the nearest valid UTF-8 char boundary `<= byte_idx`.
    pub fn floor_char_boundary(&self, byte_idx: usize) -> usize {
        match &self.repr {
            BlockTextRepr::Compact(s) => floor_char_boundary(s, byte_idx),
            BlockTextRepr::Rope(r) => rope_floor_char_boundary(r, byte_idx),
        }
    }

    /// Steps backward one UTF-8 scalar value from `byte_idx`.
    pub fn prev_char_boundary(&self, byte_idx: usize) -> usize {
        match &self.repr {
            BlockTextRepr::Compact(s) => prev_char_boundary(s, byte_idx),
            BlockTextRepr::Rope(r) => rope_prev_char_boundary(r, byte_idx),
        }
    }

    /// Steps forward one UTF-8 scalar value from `byte_idx`.
    pub fn next_char_boundary(&self, byte_idx: usize) -> usize {
        match &self.repr {
            BlockTextRepr::Compact(s) => next_char_boundary(s, byte_idx),
            BlockTextRepr::Rope(r) => rope_next_char_boundary(r, byte_idx),
        }
    }

    /// Returns a cloned UTF-8 slice for `range` (clamped and char-boundary aligned).
    pub fn slice_string(&self, range: Range<usize>) -> String {
        let len = self.len_bytes();
        let start = self.floor_char_boundary(range.start.min(len));
        let end = self.floor_char_boundary(range.end.min(len)).max(start);
        match &self.repr {
            BlockTextRepr::Compact(s) => s[start..end].to_owned(),
            BlockTextRepr::Rope(r) => r.byte_slice(start..end).to_string(),
        }
    }

    /// Returns a `BlockText` covering `range` (clamped and char-boundary aligned).
    pub fn byte_slice(&self, range: Range<usize>) -> Self {
        let len = self.len_bytes();
        let start = self.floor_char_boundary(range.start.min(len));
        let end = self.floor_char_boundary(range.end.min(len)).max(start);
        match &self.repr {
            BlockTextRepr::Compact(s) => Self::from_str_slice(&s[start..end]),
            BlockTextRepr::Rope(r) => Self::from(Rope::from(r.byte_slice(start..end))),
        }
    }

    /// Splits this text at `byte_idx` (floored to a UTF-8 char boundary).
    pub fn split_at_byte(&self, byte_idx: usize) -> (Self, Self) {
        let split = self.floor_char_boundary(byte_idx.min(self.len_bytes()));
        match &self.repr {
            BlockTextRepr::Compact(s) => (
                Self::from_str_slice(&s[..split]),
                Self::from_str_slice(&s[split..]),
            ),
            BlockTextRepr::Rope(r) => {
                let mut left = r.clone();
                let split_char = left.byte_to_char(split);
                let right = left.split_off(split_char);
                (Self::from(left), Self::from(right))
            }
        }
    }

    /// Concatenates `left` and `right`, staying compact below `BLOCK_TEXT_ROPE_THRESHOLD`
    /// and using O(log N) rope append above it.
    pub fn concat(left: &Self, right: &Self) -> Self {
        if left.len_bytes() == 0 {
            return right.clone();
        }
        if right.len_bytes() == 0 {
            return left.clone();
        }
        let total = left.len_bytes() + right.len_bytes();
        if total <= BLOCK_TEXT_ROPE_THRESHOLD {
            let mut out = String::with_capacity(total);
            left.write_to(&mut out);
            right.write_to(&mut out);
            return Self::from(out);
        }
        let mut merged = left.to_rope_cow().into_owned();
        merged.append(right.to_rope_cow().into_owned());
        Self::from(merged)
    }

    /// Appends a `&str` suffix onto `self`, promoting to `Rope` if the result exceeds
    /// `BLOCK_TEXT_ROPE_THRESHOLD`.
    pub fn push_str(&mut self, suffix: &str) {
        if suffix.is_empty() {
            return;
        }
        let end = self.len_bytes();
        let _ = self.replace_range_incremental(end..end, suffix);
    }

    /// Replaces `byte_range` with `replacement`, returning `(removed_text, exact_word_delta)`
    /// and automatically promoting from `Compact` to `Rope` when exceeding
    /// `BLOCK_TEXT_ROPE_THRESHOLD`.
    pub fn replace_range_incremental(
        &mut self,
        byte_range: Range<usize>,
        replacement: &str,
    ) -> (String, isize) {
        match &mut self.repr {
            BlockTextRepr::Rope(rope) => {
                replace_rope_range_incremental(rope, byte_range, replacement)
            }
            BlockTextRepr::Compact(arc) => {
                let len = arc.len();
                let start_b = floor_char_boundary(arc, byte_range.start.min(len));
                let end_b = floor_char_boundary(arc, byte_range.end.min(len)).max(start_b);
                let new_len = len - (end_b - start_b) + replacement.len();
                if new_len > BLOCK_TEXT_ROPE_THRESHOLD {
                    let mut rope = Rope::from_str(arc);
                    let res =
                        replace_rope_range_incremental(&mut rope, start_b..end_b, replacement);
                    self.repr = BlockTextRepr::Rope(rope);
                    return res;
                }
                let prev_is_word = arc[..start_b]
                    .chars()
                    .next_back()
                    .is_some_and(|c| !c.is_whitespace());
                let next_is_word = arc[end_b..]
                    .chars()
                    .next()
                    .is_some_and(|c| !c.is_whitespace());
                let removed = arc[start_b..end_b].to_owned();
                let before_transitions =
                    count_word_transitions(prev_is_word, removed.chars(), next_is_word);
                let after_transitions =
                    count_word_transitions(prev_is_word, replacement.chars(), next_is_word);
                let word_delta = after_transitions - before_transitions;

                if new_len == 0 {
                    *arc = empty_arc_str();
                } else {
                    let mut next = String::with_capacity(new_len);
                    next.push_str(&arc[..start_b]);
                    next.push_str(replacement);
                    next.push_str(&arc[end_b..]);
                    *arc = Arc::from(next);
                }
                (removed, word_delta)
            }
        }
    }
}
