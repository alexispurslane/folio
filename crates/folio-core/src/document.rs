//! Two-level persistent rope document model:
//! - Outer level: `BlockSumTree`, a copy-on-write B+ SumTree of typed Notion-style `Block`s
//!   giving O(1) multithreaded snapshots and O(log B) structural edits, height queries, and
//!   unmeasured-block jumps.
//! - Inner level: `ropey::Rope` inside every text-bearing `BlockData` variant with O(log N)
//!   keystrokes and incremental 1-character-boundary word-count updates even on 1 MB blocks.
//!
//! # Invariants (`DocumentBuffer::check_invariants`)
//!
//! - `BlockSumTree` satisfies all B+ tree balance and summary invariants.
//! - `tree.len() >= 1` (an empty document always holds one empty `Text` block).
//! - Every `Block` has a distinct non-zero `id`, finite non-negative height, and exact
//!   `word_count == count_words_rope(&block.data)`.

use crate::markdown::{CitationOccurrence, extract_block_citations};
use crate::sum_tree::{BlockRangeIter, BlockSumTree, BlockSummary};
use ropey::{Rope, RopeSlice};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::borrow::Cow;
use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Process-wide monotonic block generation counter so distinct `DocumentBuffer` instances
/// never collide inside shared shaping (`SharedBlockCache`) or spellcheck (`SharedSpellCache`)
/// caches when multiple documents are open across tabs or split panes.
static NEXT_GLOBAL_BLOCK_GEN: AtomicU64 = AtomicU64::new(1);

#[inline]
fn alloc_block_generation() -> u64 {
    NEXT_GLOBAL_BLOCK_GEN.fetch_add(1, Ordering::Relaxed)
}

/// Default logical line height (pixels) used to estimate unshaped paragraph heights.
const ESTIMATED_LINE_HEIGHT_PX: f32 = 29.0;
/// Approximate characters per line at a 68-character prose measure.
const ESTIMATED_CHARS_PER_LINE: usize = 68;
/// Vertical paragraph spacing (pixels) added to each estimated block.
const ESTIMATED_PARAGRAPH_GAP_PX: f32 = 14.0;

/// Schema version tag stored in `.folio` JSON files.
pub const FOLIO_FILE_VERSION: u32 = 1;

mod serde_rope {
    use super::*;

    pub fn serialize<S: Serializer>(rope: &Rope, serializer: S) -> Result<S::Ok, S::Error> {
        if let Some(s) = rope.slice(..).as_str() {
            serializer.serialize_str(s)
        } else {
            serializer.serialize_str(&rope.to_string())
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Rope, D::Error> {
        let s = String::deserialize(deserializer)?;
        Ok(Rope::from_str(&s))
    }
}

/// Selectable block type used by the hover `+` inserter, left gripper menu, and Markdown shortcuts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BlockType {
    Text,
    Heading1,
    Heading2,
    Heading3,
    Heading4,
    Heading5,
    Heading6,
    BulletItem,
    NumberedItem,
    Quote,
    Code,
    Latex,
    Image,
    Table,
    Divider,
    BibliographyEntry,
}

impl BlockType {
    /// Block types presented in the hover `+` inserter menu.
    pub fn insertable_all() -> &'static [Self] {
        &[
            Self::Text,
            Self::Heading1,
            Self::Heading2,
            Self::Heading3,
            Self::BulletItem,
            Self::NumberedItem,
            Self::Quote,
            Self::Code,
            Self::Latex,
            Self::Table,
            Self::Image,
            Self::Divider,
        ]
    }

    /// Block types presented in the gripper "Turn into" menu.
    pub fn convertible_all() -> &'static [Self] {
        &[
            Self::Text,
            Self::Heading1,
            Self::Heading2,
            Self::Heading3,
            Self::BulletItem,
            Self::NumberedItem,
            Self::Quote,
            Self::Code,
            Self::Latex,
            Self::Divider,
        ]
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Text => "Text",
            Self::Heading1 => "Heading 1",
            Self::Heading2 => "Heading 2",
            Self::Heading3 => "Heading 3",
            Self::Heading4 => "Heading 4",
            Self::Heading5 => "Heading 5",
            Self::Heading6 => "Heading 6",
            Self::BulletItem => "Bullet List",
            Self::NumberedItem => "Numbered List",
            Self::Quote => "Quote",
            Self::Code => "Code Block",
            Self::Latex => "LaTeX Math",
            Self::Image => "Image",
            Self::Table => "Table",
            Self::Divider => "Divider",
            Self::BibliographyEntry => "Bibliography Entry",
        }
    }

    pub fn short_badge(self) -> &'static str {
        match self {
            Self::Text => "T",
            Self::Heading1 => "H1",
            Self::Heading2 => "H2",
            Self::Heading3 => "H3",
            Self::Heading4 => "H4",
            Self::Heading5 => "H5",
            Self::Heading6 => "H6",
            Self::BulletItem => "•",
            Self::NumberedItem => "1.",
            Self::Quote => "❝",
            Self::Code => "</>",
            Self::Latex => "∑",
            Self::Image => "IMG",
            Self::Table => "TBL",
            Self::Divider => "—",
            Self::BibliographyEntry => "BIB",
        }
    }

    /// Creates a clean empty/default `BlockData` for this type.
    pub fn default_data(self) -> BlockData {
        match self {
            Self::Text => BlockData::Text { text: Rope::new() },
            Self::Heading1 => BlockData::Heading {
                level: 1,
                text: Rope::new(),
            },
            Self::Heading2 => BlockData::Heading {
                level: 2,
                text: Rope::new(),
            },
            Self::Heading3 => BlockData::Heading {
                level: 3,
                text: Rope::new(),
            },
            Self::Heading4 => BlockData::Heading {
                level: 4,
                text: Rope::new(),
            },
            Self::Heading5 => BlockData::Heading {
                level: 5,
                text: Rope::new(),
            },
            Self::Heading6 => BlockData::Heading {
                level: 6,
                text: Rope::new(),
            },
            Self::BulletItem => BlockData::BulletItem { text: Rope::new() },
            Self::NumberedItem => BlockData::NumberedItem { text: Rope::new() },
            Self::Quote => BlockData::Quote { text: Rope::new() },
            Self::Code => BlockData::Code {
                language: String::new(),
                code: Rope::new(),
            },
            Self::Latex => BlockData::Latex { tex: Rope::new() },
            Self::Image => BlockData::Image {
                alt: "Caption".to_owned(),
                path: String::new(),
                raw_edit: None,
            },
            Self::Table => BlockData::Table {
                headers: vec!["Column 1".to_owned(), "Column 2".to_owned()],
                rows: vec![vec![String::new(), String::new()]],
                raw_edit: None,
            },
            Self::Divider => BlockData::Divider,
            Self::BibliographyEntry => BlockData::BibliographyEntry {
                cite_key: String::new(),
                text: Rope::new(),
            },
        }
    }
}

/// Typed content owned by a single block in the vertical document list.
///
/// All text-bearing variants store a persistent `ropey::Rope` so intra-block edits remain
/// O(log N_block) and `Arc::make_mut` metadata updates never copy text bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BlockData {
    Text {
        #[serde(with = "serde_rope")]
        text: Rope,
    },
    Heading {
        level: u8,
        #[serde(with = "serde_rope")]
        text: Rope,
    },
    BulletItem {
        #[serde(with = "serde_rope")]
        text: Rope,
    },
    NumberedItem {
        #[serde(with = "serde_rope")]
        text: Rope,
    },
    Quote {
        #[serde(with = "serde_rope")]
        text: Rope,
    },
    Code {
        #[serde(default)]
        language: String,
        #[serde(with = "serde_rope")]
        code: Rope,
    },
    Latex {
        #[serde(with = "serde_rope")]
        tex: Rope,
    },
    Image {
        #[serde(default)]
        alt: String,
        #[serde(default)]
        path: String,
        #[serde(skip)]
        raw_edit: Option<Rope>,
    },
    Table {
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
        #[serde(skip)]
        raw_edit: Option<Rope>,
    },
    Divider,
    BibliographyEntry {
        #[serde(default)]
        cite_key: String,
        #[serde(default, with = "serde_rope")]
        text: Rope,
    },
}

impl BlockData {
    pub fn text(s: impl AsRef<str>) -> Self {
        Self::Text {
            text: Rope::from_str(s.as_ref()),
        }
    }

    pub fn heading(level: u8, s: impl AsRef<str>) -> Self {
        Self::Heading {
            level: level.clamp(1, 6),
            text: Rope::from_str(s.as_ref()),
        }
    }

    pub fn bullet_item(s: impl AsRef<str>) -> Self {
        Self::BulletItem {
            text: Rope::from_str(s.as_ref()),
        }
    }

    pub fn numbered_item(s: impl AsRef<str>) -> Self {
        Self::NumberedItem {
            text: Rope::from_str(s.as_ref()),
        }
    }

    pub fn quote(s: impl AsRef<str>) -> Self {
        Self::Quote {
            text: Rope::from_str(s.as_ref()),
        }
    }

    pub fn code(language: impl Into<String>, s: impl AsRef<str>) -> Self {
        Self::Code {
            language: language.into(),
            code: Rope::from_str(s.as_ref()),
        }
    }

    pub fn latex(s: impl AsRef<str>) -> Self {
        Self::Latex {
            tex: Rope::from_str(s.as_ref()),
        }
    }

    pub fn bibliography_entry(cite_key: impl Into<String>, text: impl AsRef<str>) -> Self {
        Self::BibliographyEntry {
            cite_key: cite_key.into(),
            text: Rope::from_str(text.as_ref()),
        }
    }

    pub fn block_type(&self) -> BlockType {
        match self {
            Self::Text { .. } => BlockType::Text,
            Self::Heading { level, .. } => match *level {
                1 => BlockType::Heading1,
                2 => BlockType::Heading2,
                3 => BlockType::Heading3,
                4 => BlockType::Heading4,
                5 => BlockType::Heading5,
                _ => BlockType::Heading6,
            },
            Self::BulletItem { .. } => BlockType::BulletItem,
            Self::NumberedItem { .. } => BlockType::NumberedItem,
            Self::Quote { .. } => BlockType::Quote,
            Self::Code { .. } => BlockType::Code,
            Self::Latex { .. } => BlockType::Latex,
            Self::Image { .. } => BlockType::Image,
            Self::Table { .. } => BlockType::Table,
            Self::Divider => BlockType::Divider,
            Self::BibliographyEntry { .. } => BlockType::BibliographyEntry,
        }
    }

    pub fn supports_inline_markdown(&self) -> bool {
        matches!(
            self,
            Self::Text { .. }
                | Self::Heading { .. }
                | Self::BulletItem { .. }
                | Self::NumberedItem { .. }
                | Self::Quote { .. }
        )
    }

    pub fn allows_internal_newlines(&self) -> bool {
        matches!(
            self,
            Self::Code { .. } | Self::Latex { .. } | Self::Table { .. }
        )
    }

    /// Returns whether this block counts as a non-empty content block for status-bar stats.
    pub fn is_non_empty(&self) -> bool {
        match self {
            Self::Divider => true,
            Self::Table { headers, rows, .. } => !headers.is_empty() || !rows.is_empty(),
            Self::Image { path, alt, .. } => !path.is_empty() || !alt.is_empty(),
            Self::Text { text }
            | Self::Heading { text, .. }
            | Self::BulletItem { text }
            | Self::NumberedItem { text }
            | Self::Quote { text }
            | Self::BibliographyEntry { text, .. } => rope_has_non_whitespace(text),
            Self::Code { code, .. } => rope_has_non_whitespace(code),
            Self::Latex { tex } => rope_has_non_whitespace(tex),
        }
    }

    /// Borrows the inner `Rope` directly in O(1) for rope-backed blocks (zero text copy).
    pub fn editable_rope(&self) -> Cow<'_, Rope> {
        match self {
            Self::Text { text }
            | Self::Heading { text, .. }
            | Self::BulletItem { text }
            | Self::NumberedItem { text }
            | Self::Quote { text }
            | Self::BibliographyEntry { text, .. } => Cow::Borrowed(text),
            Self::Code { code, .. } => Cow::Borrowed(code),
            Self::Latex { tex } => Cow::Borrowed(tex),
            Self::Image {
                alt,
                path,
                raw_edit,
            } => {
                if let Some(raw) = raw_edit {
                    Cow::Borrowed(raw)
                } else {
                    Cow::Owned(Rope::from_str(&format!("![{alt}]({path})")))
                }
            }
            Self::Table {
                headers,
                rows,
                raw_edit,
            } => {
                if let Some(raw) = raw_edit {
                    Cow::Borrowed(raw)
                } else {
                    Cow::Owned(Rope::from_str(&format_table_editable(headers, rows)))
                }
            }
            Self::Divider => Cow::Owned(Rope::new()),
        }
    }

    /// Returns a `&str` borrow when the block fits in a single rope chunk, or allocates if split.
    pub fn editable_text(&self) -> Cow<'_, str> {
        match self {
            Self::Text { text }
            | Self::Heading { text, .. }
            | Self::BulletItem { text }
            | Self::NumberedItem { text }
            | Self::Quote { text }
            | Self::BibliographyEntry { text, .. } => rope_to_cow(text),
            Self::Code { code, .. } => rope_to_cow(code),
            Self::Latex { tex } => rope_to_cow(tex),
            Self::Image {
                alt,
                path,
                raw_edit,
            } => {
                if let Some(raw) = raw_edit {
                    rope_to_cow(raw)
                } else {
                    Cow::Owned(format!("![{alt}]({path})"))
                }
            }
            Self::Table {
                headers,
                rows,
                raw_edit,
            } => {
                if let Some(raw) = raw_edit {
                    rope_to_cow(raw)
                } else {
                    Cow::Owned(format_table_editable(headers, rows))
                }
            }
            Self::Divider => Cow::Borrowed(""),
        }
    }

    /// O(1) UTF-8 byte length of the editable text.
    /// Zero-allocation check for whether this block's editable rope contains `"[@"`.
    pub fn contains_citation_start(&self) -> bool {
        let rope = self.editable_rope();
        let mut prev_lbracket = false;
        for chunk in rope.chunks() {
            let bytes = chunk.as_bytes();
            if prev_lbracket && bytes.first() == Some(&b'@') {
                return true;
            }
            if chunk.contains("[@") {
                return true;
            }
            prev_lbracket = bytes.last() == Some(&b'[');
        }
        false
    }

    pub fn editable_len(&self) -> usize {
        match self {
            Self::Text { text }
            | Self::Heading { text, .. }
            | Self::BulletItem { text }
            | Self::NumberedItem { text }
            | Self::Quote { text }
            | Self::BibliographyEntry { text, .. } => text.len_bytes(),
            Self::Code { code, .. } => code.len_bytes(),
            Self::Latex { tex } => tex.len_bytes(),
            Self::Image {
                alt,
                path,
                raw_edit,
            } => {
                if let Some(raw) = raw_edit {
                    raw.len_bytes()
                } else {
                    alt.len() + path.len() + 5
                }
            }
            Self::Table {
                headers,
                rows,
                raw_edit,
            } => {
                if let Some(raw) = raw_edit {
                    raw.len_bytes()
                } else {
                    format_table_editable(headers, rows).len()
                }
            }
            Self::Divider => 0,
        }
    }

    /// Replaces `byte_range` in O(log N_block) on the inner `Rope` and returns
    /// `(removed_text, exact_word_count_delta)` without rescanning the block.
    pub fn replace_editable_range_incremental(
        &mut self,
        byte_range: Range<usize>,
        replacement: &str,
    ) -> (String, Option<isize>) {
        match self {
            Self::Text { text }
            | Self::Heading { text, .. }
            | Self::BulletItem { text }
            | Self::NumberedItem { text }
            | Self::Quote { text }
            | Self::BibliographyEntry { text, .. } => {
                let (rem, delta) = replace_rope_range_incremental(text, byte_range, replacement);
                (rem, Some(delta))
            }
            Self::Code { code, .. } => {
                let (rem, delta) = replace_rope_range_incremental(code, byte_range, replacement);
                (rem, Some(delta))
            }
            Self::Latex { tex } => {
                let (rem, delta) = replace_rope_range_incremental(tex, byte_range, replacement);
                (rem, Some(delta))
            }
            Self::Image {
                alt,
                path,
                raw_edit,
            } => {
                let buf =
                    raw_edit.get_or_insert_with(|| Rope::from_str(&format!("![{alt}]({path})")));
                let (rem, _) = replace_rope_range_incremental(buf, byte_range, replacement);
                let s = buf.to_string();
                if let Some((new_alt, new_path)) = parse_image_markdown(&s) {
                    *alt = new_alt;
                    *path = new_path;
                }
                (rem, None)
            }
            Self::Table {
                headers,
                rows,
                raw_edit,
            } => {
                let buf = raw_edit
                    .get_or_insert_with(|| Rope::from_str(&format_table_editable(headers, rows)));
                let (rem, _) = replace_rope_range_incremental(buf, byte_range, replacement);
                let s = buf.to_string();
                if let Some((new_h, new_r)) = parse_table_editable(&s) {
                    *headers = new_h;
                    *rows = new_r;
                }
                (rem, None)
            }
            Self::Divider => (String::new(), Some(0)),
        }
    }

    pub fn commit_transient_edit(&mut self) {
        match self {
            Self::Image {
                alt,
                path,
                raw_edit,
            } => {
                if let Some(raw) = raw_edit.take() {
                    let s = raw.to_string();
                    if let Some((new_alt, new_path)) = parse_image_markdown(&s) {
                        *alt = new_alt;
                        *path = new_path;
                    }
                }
            }
            Self::Table {
                headers,
                rows,
                raw_edit,
            } => {
                if let Some(raw) = raw_edit.take() {
                    let s = raw.to_string();
                    if let Some((new_h, new_r)) = parse_table_editable(&s) {
                        *headers = new_h;
                        *rows = new_r;
                    }
                }
            }
            _ => {}
        }
    }

    /// Converts this block to `target` in O(1) by sharing the persistent inner `Rope`.
    pub fn converted_to(&self, target: BlockType) -> Self {
        let rope = self.editable_rope().into_owned();
        make_block_with_rope(target, self, rope)
    }

    pub fn count_words(&self) -> usize {
        match self {
            Self::Divider => 0,
            Self::Table { headers, rows, .. } => {
                let h: usize = headers.iter().map(|c| count_words_str(c)).sum();
                let r: usize = rows
                    .iter()
                    .flat_map(|row| row.iter())
                    .map(|c| count_words_str(c))
                    .sum();
                h + r
            }
            Self::Text { text }
            | Self::Heading { text, .. }
            | Self::BulletItem { text }
            | Self::NumberedItem { text }
            | Self::Quote { text } => count_words_rope(text.slice(..)),
            Self::Code { code, .. } => count_words_rope(code.slice(..)),
            Self::Latex { tex } => count_words_rope(tex.slice(..)),
            Self::BibliographyEntry { text, .. } => count_words_rope(text.slice(..)),
            Self::Image { .. } => count_words_str(&self.editable_text()),
        }
    }

    pub fn to_markdown(&self, numbered_ordinal: usize) -> String {
        match self {
            Self::Text { text } => text.to_string(),
            Self::Heading { level, text } => {
                let hashes = "#".repeat((*level).clamp(1, 6) as usize);
                format!("{hashes} {text}")
            }
            Self::BulletItem { text } => format!("- {text}"),
            Self::NumberedItem { text } => format!("{numbered_ordinal}. {text}"),
            Self::Quote { text } => text
                .to_string()
                .lines()
                .map(|l| format!("> {l}"))
                .collect::<Vec<_>>()
                .join("\n"),
            Self::Code { language, code } => {
                if code.len_bytes() == 0 {
                    format!("```{language}\n```")
                } else {
                    format!("```{language}\n{code}\n```")
                }
            }
            Self::Latex { tex } => {
                let s = tex.to_string();
                if s.contains('\n') || s.is_empty() {
                    format!("$$\n{s}\n$$")
                } else {
                    format!("$${s}$$")
                }
            }
            Self::Image { alt, path, .. } => format!("![{alt}]({path})"),
            Self::Table { headers, rows, .. } => format_table_markdown(headers, rows),
            Self::Divider => "---".to_owned(),
            Self::BibliographyEntry { text, .. } => text.to_string(),
        }
    }

    pub fn estimate_height_px(&self) -> f32 {
        match self {
            Self::Divider => 28.0,
            Self::Latex { tex } => {
                let lines = tex.len_lines().max(1) as f32;
                (lines * 28.0 + 36.0).max(56.0)
            }
            Self::Image { .. } => 140.0,
            Self::Table { rows, .. } => ((rows.len() + 1) as f32) * 34.0 + 24.0,
            Self::Code { code, .. } => {
                let lines = code.len_lines().max(1) as f32;
                lines * 24.0 + 36.0
            }
            Self::Heading { level, text } => {
                let scale = match *level {
                    1 => 1.85,
                    2 => 1.45,
                    3 => 1.25,
                    _ => 1.10,
                };
                let lines = (text.len_bytes() / 48).max(1) as f32;
                lines * ESTIMATED_LINE_HEIGHT_PX * scale + 28.0
            }
            _ => estimate_block_height_px(self.editable_len()),
        }
    }
}

/// Exact position inside a typed block document: `(block_idx, byte_offset_within_block)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct DocPos {
    pub block: usize,
    pub offset: usize,
}

impl DocPos {
    pub const ZERO: Self = Self {
        block: 0,
        offset: 0,
    };

    pub const fn new(block: usize, offset: usize) -> Self {
        Self { block, offset }
    }
}

/// Whether a block's height in logical pixels is estimated or measured by typography.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum HeightState {
    Estimated(f32),
    Measured(f32),
}

impl HeightState {
    pub fn pixels(self) -> f32 {
        match self {
            Self::Estimated(px) | Self::Measured(px) => px,
        }
    }

    pub fn is_measured(self) -> bool {
        matches!(self, Self::Measured(_))
    }
}

/// One typed block stored inside `BlockSumTree`.
#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    pub id: u64,
    pub data: BlockData,
    pub word_count: usize,
    pub citations: Vec<CitationOccurrence>,
    pub height_state: HeightState,
    pub generation: u64,
}

impl Block {
    pub fn height(&self) -> f32 {
        self.height_state.pixels()
    }
}

/// Result returned after any mutating document operation or undo/redo step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditOutcome {
    pub version: u64,
    pub dirty_blocks: Range<usize>,
    pub new_cursor: DocPos,
}

/// O(1) lock-free immutable document snapshot backed by `BlockSumTree` (single `Arc::clone`).
#[derive(Debug, Clone)]
pub struct DocumentSnapshot {
    pub version: u64,
    tree: BlockSumTree,
}

impl DocumentSnapshot {
    pub fn block_count(&self) -> usize {
        self.tree.len()
    }

    pub fn block(&self, idx: usize) -> &Block {
        self.tree.get(idx).expect("snapshot block index in bounds")
    }

    pub fn iter_blocks(&self, range: Range<usize>) -> BlockRangeIter<'_> {
        self.tree.iter_range(range)
    }

    pub fn summary(&self) -> BlockSummary {
        self.tree.summary()
    }

    /// Jumps to the next block at or after `start_idx` whose height is not yet measured in O(log B).
    pub fn next_unmeasured_from(&self, start_idx: usize) -> Option<usize> {
        self.tree.next_unmeasured_from(start_idx)
    }

    /// O(1) count of inline citation occurrences across the entire document.
    pub fn citation_count(&self) -> usize {
        self.tree.summary().citation_count
    }

    /// O(C log B) extraction of all inline citations in exact document order via SumTree pruning.
    pub fn collect_citations(&self) -> Vec<CitationOccurrence> {
        self.tree.collect_citations()
    }

    /// O(1) count of derived `BibliographyEntry` blocks currently in the document.
    pub fn bibliography_entry_count(&self) -> usize {
        self.tree.summary().bibliography_entry_count
    }

    /// O(E log B) ascending block indices of all `BibliographyEntry` blocks via SumTree pruning.
    pub fn bibliography_entry_indices(&self) -> Vec<usize> {
        self.tree.bibliography_entry_indices()
    }
}

/// On-disk JSON envelope for `.folio` documents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolioDocumentFile {
    pub format: String,
    pub version: u32,
    pub blocks: Vec<FolioBlockRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolioBlockRecord {
    pub id: u64,
    #[serde(flatten)]
    pub data: BlockData,
}

/// One reversible operation recorded on the append-only lossless Emacs undo log.
#[derive(Debug, Clone)]
enum BlockUndoOp {
    EditText {
        block_idx: usize,
        byte_start: usize,
        removed: String,
        inserted: String,
    },
    SpliceBlocks {
        start: usize,
        removed: Vec<BlockData>,
        inserted: Vec<BlockData>,
    },
    MoveBlock {
        from: usize,
        to: usize,
    },
}

#[derive(Debug, Clone)]
struct UndoRecord {
    op: BlockUndoOp,
    cursor_before: DocPos,
    cursor_after: DocPos,
}

/// Authoritative two-level persistent rope document (`BlockSumTree` of `Block`s with inner
/// `ropey::Rope` text) plus lossless Emacs append-only undo log.
#[derive(Debug, Clone)]
pub struct DocumentBuffer {
    tree: BlockSumTree,
    version: u64,
    next_id: u64,
    undo_log: Vec<UndoRecord>,
    undo_cursor: Option<usize>,
    redo_indices: Vec<usize>,
}

impl DocumentBuffer {
    /// Bulk-builds a `DocumentBuffer` from typed `BlockData` items in O(B) time.
    pub fn from_blocks(raw_blocks: Vec<BlockData>) -> Self {
        let list = if raw_blocks.is_empty() {
            vec![BlockData::Text { text: Rope::new() }]
        } else {
            raw_blocks
        };

        let mut next_id = 1u64;
        let mut nodes = Vec::with_capacity(list.len());

        for data in list {
            let word_count = data.count_words();
            let citations = extract_block_citations(&data);
            let est = data.estimate_height_px();
            nodes.push(Arc::new(Block {
                id: next_id,
                data,
                word_count,
                citations,
                height_state: HeightState::Estimated(est),
                generation: alloc_block_generation(),
            }));
            next_id += 1;
        }

        Self {
            tree: BlockSumTree::from_blocks(nodes),
            version: 1,
            next_id,
            undo_log: Vec::new(),
            undo_cursor: None,
            redo_indices: Vec::new(),
        }
    }

    /// Parses standard Markdown text into a typed two-level persistent block document.
    pub fn from_markdown(md: &str) -> Self {
        Self::from_blocks(parse_markdown_to_blocks(md))
    }

    /// Loads a native `.folio` JSON document preserving every typed block and ID 1:1.
    pub fn from_folio_json(json_str: &str) -> Result<Self, serde_json::Error> {
        let parsed: FolioDocumentFile = serde_json::from_str(json_str)?;
        let mut next_id = 1u64;
        let mut nodes = Vec::with_capacity(parsed.blocks.len().max(1));
        let mut used_ids = HashSet::new();

        let records = if parsed.blocks.is_empty() {
            vec![FolioBlockRecord {
                id: 1,
                data: BlockData::Text { text: Rope::new() },
            }]
        } else {
            parsed.blocks
        };

        for rec in records {
            let id = if rec.id != 0 && used_ids.insert(rec.id) {
                rec.id
            } else {
                while !used_ids.insert(next_id) {
                    next_id += 1;
                }
                next_id
            };
            next_id = next_id.max(id + 1);
            let word_count = rec.data.count_words();
            let citations = extract_block_citations(&rec.data);
            let est = rec.data.estimate_height_px();
            nodes.push(Arc::new(Block {
                id,
                data: rec.data,
                word_count,
                citations,
                height_state: HeightState::Estimated(est),
                generation: alloc_block_generation(),
            }));
        }

        Ok(Self {
            tree: BlockSumTree::from_blocks(nodes),
            version: 1,
            next_id,
            undo_log: Vec::new(),
            undo_cursor: None,
            redo_indices: Vec::new(),
        })
    }

    /// Serializes the document to native `.folio` pretty JSON preserving all typed blocks 1:1.
    pub fn to_folio_json(&self) -> Result<String, serde_json::Error> {
        let file = FolioDocumentFile {
            format: "folio".to_owned(),
            version: FOLIO_FILE_VERSION,
            blocks: self
                .iter_blocks(0..self.block_count())
                .map(|b| FolioBlockRecord {
                    id: b.id,
                    data: b.data.clone(),
                })
                .collect(),
        };
        serde_json::to_string_pretty(&file)
    }

    /// Exports the entire document to clean portable Markdown (`.md`).
    pub fn to_markdown(&self) -> String {
        let mut out = String::new();
        let mut numbered_ordinal = 0usize;
        for (idx, b) in self.iter_blocks(0..self.block_count()).enumerate() {
            if matches!(b.data, BlockData::NumberedItem { .. }) {
                numbered_ordinal += 1;
            } else {
                numbered_ordinal = 0;
            }
            if idx > 0 {
                out.push_str("\n\n");
            }
            out.push_str(&b.data.to_markdown(numbered_ordinal));
        }
        out
    }

    pub fn text(&self) -> String {
        self.to_markdown()
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn block_count(&self) -> usize {
        self.tree.len()
    }

    pub fn block(&self, idx: usize) -> &Block {
        self.tree.get(idx).expect("block index in bounds")
    }

    pub fn iter_blocks(&self, range: Range<usize>) -> BlockRangeIter<'_> {
        self.tree.iter_range(range)
    }

    pub fn summary(&self) -> BlockSummary {
        self.tree.summary()
    }

    pub fn total_words(&self) -> usize {
        self.tree.total_words()
    }

    pub fn non_empty_block_count(&self) -> usize {
        self.tree.non_empty_blocks()
    }

    pub fn total_height(&self) -> f64 {
        self.tree.total_height()
    }

    pub fn block_y_offset(&self, block_idx: usize) -> f64 {
        self.tree.y_offset_of(block_idx)
    }

    pub fn visible_blocks(&self, scroll_y: f64, viewport_height: f64) -> Range<usize> {
        self.tree.visible_block_range(scroll_y, viewport_height)
    }

    pub fn block_at_y(&self, y: f64) -> usize {
        self.tree.block_at_y(y)
    }

    pub fn next_unmeasured_from(&self, start_idx: usize) -> Option<usize> {
        self.tree.next_unmeasured_from(start_idx)
    }

    /// O(1) count of inline citation occurrences across the entire document.
    pub fn citation_count(&self) -> usize {
        self.tree.summary().citation_count
    }

    /// O(C log B) extraction of all inline citations in exact document order via SumTree pruning.
    pub fn collect_citations(&self) -> Vec<CitationOccurrence> {
        self.tree.collect_citations()
    }

    /// O(1) count of derived `BibliographyEntry` blocks currently in the document.
    pub fn bibliography_entry_count(&self) -> usize {
        self.tree.summary().bibliography_entry_count
    }

    /// O(E log B) ascending block indices of all `BibliographyEntry` blocks via SumTree pruning.
    pub fn bibliography_entry_indices(&self) -> Vec<usize> {
        self.tree.bibliography_entry_indices()
    }

    /// Splices derived blocks (such as reconciled bibliography entries) without recording an undo
    /// step, because derived blocks stay automatically in sync with prose undo and redo.
    pub fn replace_blocks_without_undo(
        &mut self,
        start: usize,
        remove_count: usize,
        inserted: &[BlockData],
    ) {
        let _ = self.apply_splice_blocks(start, remove_count, inserted);
    }

    /// Computes the 1-based ordinal for a `NumberedItem` at `block_idx` from contiguous neighbors.
    pub fn numbered_ordinal(&self, block_idx: usize) -> usize {
        if block_idx >= self.block_count()
            || !matches!(self.block(block_idx).data, BlockData::NumberedItem { .. })
        {
            return 0;
        }
        let mut ord = 1usize;
        let mut i = block_idx;
        while i > 0 && matches!(self.block(i - 1).data, BlockData::NumberedItem { .. }) {
            ord += 1;
            i -= 1;
        }
        ord
    }

    pub fn block_rope(&self, block_idx: usize) -> Cow<'_, Rope> {
        self.block(block_idx).data.editable_rope()
    }

    pub fn block_text(&self, block_idx: usize) -> Cow<'_, str> {
        self.block(block_idx).data.editable_text()
    }

    pub fn block_text_len(&self, block_idx: usize) -> usize {
        self.block(block_idx).data.editable_len()
    }

    pub fn end_pos(&self) -> DocPos {
        let last = self.block_count().saturating_sub(1);
        DocPos::new(last, self.block_text_len(last))
    }

    pub fn clamp_pos(&self, pos: DocPos) -> DocPos {
        let b = pos.block.min(self.block_count().saturating_sub(1));
        let rope = self.block_rope(b);
        let off = rope_floor_char_boundary(&rope, pos.offset.min(rope.len_bytes()));
        DocPos::new(b, off)
    }

    /// Commits transient raw-edit text on `block_idx` when focus leaves a `Table` or `Image`.
    pub fn commit_transient_edit(&mut self, block_idx: usize) {
        if block_idx >= self.block_count() {
            return;
        }
        let needs_commit = matches!(
            self.block(block_idx).data,
            BlockData::Table {
                raw_edit: Some(_),
                ..
            } | BlockData::Image {
                raw_edit: Some(_),
                ..
            }
        );
        if needs_commit {
            let next_gen = alloc_block_generation();
            self.tree.update_at(block_idx, |b| {
                b.data.commit_transient_edit();
                b.word_count = b.data.count_words();
                let est = b.data.estimate_height_px();
                b.height_state = HeightState::Estimated(est);
                b.generation = next_gen;
            });
        }
    }

    /// Creates an O(1) lock-free immutable snapshot via a single root `Arc::clone`.
    pub fn snapshot(&self) -> DocumentSnapshot {
        DocumentSnapshot {
            version: self.version,
            tree: self.tree.clone(),
        }
    }

    /// Applies a measured pixel height in O(log B) without copying block text bytes,
    /// even when background threads hold live `DocumentSnapshot`s.
    pub fn apply_measured_height(
        &mut self,
        block_idx: usize,
        generation: u64,
        height_px: f32,
    ) -> bool {
        if block_idx >= self.block_count() || !height_px.is_finite() || height_px < 0.0 {
            return false;
        }
        let cur = self.block(block_idx);
        if cur.generation != generation {
            return false;
        }
        if (cur.height() - height_px).abs() < 0.01 && cur.height_state.is_measured() {
            return true;
        }
        self.tree.update_at(block_idx, |b| {
            b.height_state = HeightState::Measured(height_px);
        });
        true
    }

    /// Extracts plain/Markdown text spanning `start..end` across one or multiple blocks.
    pub fn extract_range_text(&self, range: Range<DocPos>) -> String {
        let start = self.clamp_pos(range.start);
        let end = self.clamp_pos(range.end);
        if start >= end {
            return String::new();
        }
        if start.block == end.block {
            let r = self.block_rope(start.block);
            return r.byte_slice(start.offset..end.offset).to_string();
        }
        let mut out = String::new();
        let first = self.block_rope(start.block);
        out.push_str(&first.byte_slice(start.offset..).to_string());
        for (rel_i, b) in self.iter_blocks((start.block + 1)..end.block).enumerate() {
            let idx = start.block + 1 + rel_i;
            out.push_str("\n\n");
            let ord = self.numbered_ordinal(idx);
            out.push_str(&b.data.to_markdown(ord));
        }
        out.push_str("\n\n");
        let last = self.block_rope(end.block);
        out.push_str(&last.byte_slice(..end.offset).to_string());
        out
    }

    /// Inserts UTF-8 text at `pos`.
    pub fn insert_text(&mut self, pos: DocPos, text: &str) -> EditOutcome {
        self.replace_range(pos..pos, text, pos)
    }

    /// Replaces `range` (single-block or cross-block) with `replacement` in O(log B + log N_block).
    pub fn replace_range(
        &mut self,
        range: Range<DocPos>,
        replacement: &str,
        cursor_before: DocPos,
    ) -> EditOutcome {
        let start = self.clamp_pos(range.start);
        let end = self.clamp_pos(range.end);
        let (start, end) = if start <= end {
            (start, end)
        } else {
            (end, start)
        };
        let cursor_before = self.clamp_pos(cursor_before);

        self.undo_cursor = None;
        self.redo_indices.clear();

        // Fast path: single-block O(log B + log N_block) edit on inner Rope with incremental word delta.
        let allows_nl = self.block(start.block).data.allows_internal_newlines();
        let is_divider = matches!(self.block(start.block).data, BlockData::Divider);
        if start.block == end.block && !is_divider && (!replacement.contains('\n') || allows_nl) {
            let removed = self.apply_edit_text(start.block, start.offset..end.offset, replacement);
            let cursor_after = DocPos::new(start.block, start.offset + replacement.len());
            self.undo_log.push(UndoRecord {
                op: BlockUndoOp::EditText {
                    block_idx: start.block,
                    byte_start: start.offset,
                    removed,
                    inserted: replacement.to_owned(),
                },
                cursor_before,
                cursor_after,
            });
            return EditOutcome {
                version: self.version,
                dirty_blocks: start.block..(start.block + 1),
                new_cursor: cursor_after,
            };
        }

        // Structural path: single-block divider replacement, multi-line paste, or cross-block replace.
        let removed_blocks: Vec<BlockData> = self
            .iter_blocks(start.block..(end.block + 1))
            .map(|b| b.data.clone())
            .collect();

        let start_data = self.block(start.block).data.clone();
        let head_rope = {
            let r = start_data.editable_rope();
            Rope::from(r.byte_slice(..start.offset))
        };
        let tail_rope = {
            let r = self.block_rope(end.block);
            Rope::from(r.byte_slice(end.offset..))
        };
        let start_type = if matches!(start_data, BlockData::Divider) {
            BlockType::Text
        } else {
            start_data.block_type()
        };

        let mut inserted_blocks: Vec<BlockData> = Vec::new();
        let cursor_after: DocPos = if !replacement.contains('\n') {
            let mut merged = head_rope;
            let ins_char = merged.len_chars();
            merged.insert(ins_char, replacement);
            let caret_off = merged.len_bytes();
            merged.append(tail_rope);
            let first = if matches!(start_data, BlockData::Divider) {
                BlockData::Text { text: merged }
            } else {
                make_block_with_rope(start_type, &start_data, merged)
            };
            inserted_blocks.push(first);
            DocPos::new(start.block, caret_off)
        } else {
            let lines: Vec<&str> = replacement.split('\n').collect();
            let mut first_rope = head_rope;
            let c0 = first_rope.len_chars();
            first_rope.insert(c0, lines[0]);
            inserted_blocks.push(make_block_with_rope(start_type, &start_data, first_rope));

            for &mid in &lines[1..lines.len() - 1] {
                if mid.trim().is_empty() {
                    continue;
                }
                inserted_blocks.push(parse_single_line_or_text(mid));
            }

            let last_piece = lines[lines.len() - 1];
            let last_caret = last_piece.len();
            let mut last_rope = Rope::from_str(last_piece);
            last_rope.append(tail_rope);
            let next_kind = if matches!(
                start_type,
                BlockType::BulletItem | BlockType::NumberedItem | BlockType::Quote
            ) {
                start_type
            } else {
                BlockType::Text
            };
            inserted_blocks.push(make_block_with_rope(next_kind, &start_data, last_rope));
            DocPos::new(start.block + inserted_blocks.len() - 1, last_caret)
        };

        let dirty = self.apply_splice_blocks(start.block, removed_blocks.len(), &inserted_blocks);
        self.undo_log.push(UndoRecord {
            op: BlockUndoOp::SpliceBlocks {
                start: start.block,
                removed: removed_blocks,
                inserted: inserted_blocks,
            },
            cursor_before,
            cursor_after,
        });

        EditOutcome {
            version: self.version,
            dirty_blocks: dirty,
            new_cursor: cursor_after,
        }
    }

    /// Notion-style smart `Enter` in O(log B + log N_block).
    pub fn smart_enter(&mut self, pos: DocPos, selection: Option<Range<DocPos>>) -> EditOutcome {
        let pos = if let Some(sel) = selection {
            self.replace_range(sel, "", pos).new_cursor
        } else {
            self.clamp_pos(pos)
        };

        let block_idx = pos.block;
        let data = self.block(block_idx).data.clone();

        if data.allows_internal_newlines() {
            return self.replace_range(pos..pos, "\n", pos);
        }

        // Check Markdown block-trigger shortcuts on Enter (`---`, `$$`, ```lang) in Text blocks.
        if let BlockData::Text { ref text } = data
            && text.len_bytes() <= 64
        {
            let owned = text.to_string();
            let trimmed = owned.trim();
            if trimmed == "---" || trimmed == "***" || trimmed == "___" {
                return self.splice_with_undo(
                    block_idx,
                    1,
                    vec![BlockData::Divider, BlockData::Text { text: Rope::new() }],
                    pos,
                    DocPos::new(block_idx + 1, 0),
                );
            }
            if trimmed == "$$" {
                return self.splice_with_undo(
                    block_idx,
                    1,
                    vec![BlockData::Latex { tex: Rope::new() }],
                    pos,
                    DocPos::new(block_idx, 0),
                );
            }
            if let Some(rest) = trimmed.strip_prefix("```")
                && !rest.contains('`')
            {
                return self.splice_with_undo(
                    block_idx,
                    1,
                    vec![BlockData::Code {
                        language: rest.trim().to_owned(),
                        code: Rope::new(),
                    }],
                    pos,
                    DocPos::new(block_idx, 0),
                );
            }
        }

        if matches!(
            data,
            BlockData::BulletItem { ref text }
                | BlockData::NumberedItem { ref text }
                | BlockData::Quote { ref text }
                if text.len_bytes() == 0
        ) {
            return self.splice_with_undo(
                block_idx,
                1,
                vec![BlockData::Text { text: Rope::new() }],
                pos,
                DocPos::new(block_idx, 0),
            );
        }

        if matches!(
            data,
            BlockData::Divider | BlockData::Image { .. } | BlockData::BibliographyEntry { .. }
        ) {
            return self.splice_with_undo(
                block_idx + 1,
                0,
                vec![BlockData::Text { text: Rope::new() }],
                pos,
                DocPos::new(block_idx + 1, 0),
            );
        }

        let cur_type = data.block_type();
        let len_bytes = data.editable_len();

        // Enter at offset 0 of a NON-EMPTY block inserts a blank block BEFORE it and pushes it down.
        if pos.offset == 0 && len_bytes > 0 {
            let before_data = match cur_type {
                BlockType::BulletItem => BlockData::BulletItem { text: Rope::new() },
                BlockType::NumberedItem => BlockData::NumberedItem { text: Rope::new() },
                _ => BlockData::Text { text: Rope::new() },
            };
            return self.splice_with_undo(
                block_idx,
                0,
                vec![before_data],
                pos,
                DocPos::new(block_idx + 1, 0),
            );
        }

        // Split the inner Rope in O(log N_block) and create the guessed next block below.
        let mut left_rope = data.editable_rope().into_owned();
        let split_char = left_rope.byte_to_char(pos.offset.min(left_rope.len_bytes()));
        let right_rope = left_rope.split_off(split_char);

        let first_block = make_block_with_rope(cur_type, &data, left_rope);
        let next_type = match cur_type {
            BlockType::BulletItem => BlockType::BulletItem,
            BlockType::NumberedItem => BlockType::NumberedItem,
            BlockType::Quote => BlockType::Quote,
            _ => BlockType::Text,
        };
        let second_block = make_block_with_rope(next_type, &data, right_rope);

        self.splice_with_undo(
            block_idx,
            1,
            vec![first_block, second_block],
            pos,
            DocPos::new(block_idx + 1, 0),
        )
    }

    pub fn exit_block_below(&mut self, pos: DocPos) -> EditOutcome {
        let pos = self.clamp_pos(pos);
        self.commit_transient_edit(pos.block);
        self.splice_with_undo(
            pos.block + 1,
            0,
            vec![BlockData::Text { text: Rope::new() }],
            pos,
            DocPos::new(pos.block + 1, 0),
        )
    }

    /// Notion-style smart `Backspace` in O(log B + log N_block).
    pub fn smart_backspace(
        &mut self,
        pos: DocPos,
        selection: Option<Range<DocPos>>,
    ) -> EditOutcome {
        if let Some(sel) = selection {
            return self.replace_range(sel, "", pos);
        }
        let pos = self.clamp_pos(pos);
        let b_idx = pos.block;
        let data = self.block(b_idx).data.clone();

        if pos.offset > 0 {
            let rope = data.editable_rope();
            let prev = rope_prev_char_boundary(&rope, pos.offset);
            return self.replace_range(DocPos::new(b_idx, prev)..pos, "", pos);
        }

        if matches!(
            data,
            BlockData::Heading { .. }
                | BlockData::BulletItem { .. }
                | BlockData::NumberedItem { .. }
                | BlockData::Quote { .. }
        ) {
            let plain = data.editable_rope().into_owned();
            return self.splice_with_undo(
                b_idx,
                1,
                vec![BlockData::Text { text: plain }],
                pos,
                DocPos::new(b_idx, 0),
            );
        }

        // Backspace at offset 0 of a non-empty Code or LaTeX block downgrades it to Text
        // (preserving all content, splitting multi-line blocks cleanly into Text paragraphs)
        // instead of destroying it into the previous block.
        if matches!(data, BlockData::Code { ref code, .. } if code.len_bytes() > 0)
            || matches!(data, BlockData::Latex { ref tex } if tex.len_bytes() > 0)
        {
            let raw = data.editable_text().into_owned();
            let text_blocks: Vec<BlockData> = raw
                .split('\n')
                .map(|line| BlockData::Text {
                    text: Rope::from_str(line),
                })
                .collect();
            return self.splice_with_undo(b_idx, 1, text_blocks, pos, DocPos::new(b_idx, 0));
        }

        if matches!(data, BlockData::Divider | BlockData::Image { .. })
            || matches!(data, BlockData::Code { ref code, .. } if code.len_bytes() == 0)
            || matches!(data, BlockData::Latex { ref tex } if tex.len_bytes() == 0)
        {
            if self.block_count() == 1 {
                return self.splice_with_undo(
                    0,
                    1,
                    vec![BlockData::Text { text: Rope::new() }],
                    pos,
                    DocPos::ZERO,
                );
            }
            let target_block = b_idx.saturating_sub(1);
            let target_off = if b_idx > 0 {
                self.block_text_len(target_block)
            } else {
                0
            };
            return self.splice_with_undo(
                b_idx,
                1,
                Vec::new(),
                pos,
                DocPos::new(target_block, target_off),
            );
        }

        if b_idx == 0 {
            return EditOutcome {
                version: self.version,
                dirty_blocks: 0..0,
                new_cursor: pos,
            };
        }

        let prev_data = self.block(b_idx - 1).data.clone();
        if matches!(prev_data, BlockData::Divider)
            || matches!(prev_data, BlockData::Text { ref text } if text.len_bytes() == 0)
        {
            return self.splice_with_undo(b_idx - 1, 1, Vec::new(), pos, DocPos::new(b_idx - 1, 0));
        }

        let cur_rope = data.editable_rope().into_owned();
        if !prev_data.supports_inline_markdown() {
            let prev_end = prev_data.editable_len();
            if cur_rope.len_bytes() == 0 {
                return self.splice_with_undo(
                    b_idx,
                    1,
                    Vec::new(),
                    pos,
                    DocPos::new(b_idx - 1, prev_end),
                );
            }
            // Do not merge prose into a preceding Code/LaTeX/Table/Image block or unexpectedly
            // jump the caret into it while the current block still holds text.
            return EditOutcome {
                version: self.version,
                dirty_blocks: b_idx..b_idx,
                new_cursor: pos,
            };
        }

        let mut merged = prev_data.editable_rope().into_owned();
        let join_offset = merged.len_bytes();
        merged.append(cur_rope);
        let merged_block = make_block_with_rope(prev_data.block_type(), &prev_data, merged);
        self.splice_with_undo(
            b_idx - 1,
            2,
            vec![merged_block],
            pos,
            DocPos::new(b_idx - 1, join_offset),
        )
    }

    /// Forward delete (`Delete` / `C-d`) in O(log B + log N_block).
    pub fn smart_delete_forward(
        &mut self,
        pos: DocPos,
        selection: Option<Range<DocPos>>,
    ) -> EditOutcome {
        if let Some(sel) = selection {
            return self.replace_range(sel, "", pos);
        }
        let pos = self.clamp_pos(pos);
        let b_idx = pos.block;
        if matches!(
            self.block(b_idx).data,
            BlockData::Divider | BlockData::Image { .. }
        ) {
            return self.delete_block(b_idx, pos);
        }
        let len = self.block_text_len(b_idx);

        if pos.offset < len {
            let rope = self.block_rope(b_idx);
            let next = rope_next_char_boundary(&rope, pos.offset);
            return self.replace_range(pos..DocPos::new(b_idx, next), "", pos);
        }

        if b_idx + 1 >= self.block_count() {
            return EditOutcome {
                version: self.version,
                dirty_blocks: b_idx..b_idx,
                new_cursor: pos,
            };
        }

        let next_data = self.block(b_idx + 1).data.clone();
        if matches!(next_data, BlockData::Divider)
            || matches!(next_data, BlockData::Text { ref text } if text.len_bytes() == 0)
        {
            return self.splice_with_undo(b_idx + 1, 1, Vec::new(), pos, pos);
        }

        let cur_data = self.block(b_idx).data.clone();
        if cur_data.supports_inline_markdown() && next_data.supports_inline_markdown() {
            let mut merged = cur_data.editable_rope().into_owned();
            merged.append(next_data.editable_rope().into_owned());
            let merged_block = make_block_with_rope(cur_data.block_type(), &cur_data, merged);
            return self.splice_with_undo(b_idx, 2, vec![merged_block], pos, pos);
        }

        EditOutcome {
            version: self.version,
            dirty_blocks: b_idx..b_idx,
            new_cursor: pos,
        }
    }

    /// Auto-converts Markdown block prefixes (`# `..`###### `, `- `, `* `, `+ `, `1. `, `> `)
    /// at the start of a `Text` block immediately after typing a space.
    pub fn try_markdown_prefix_shortcut(&mut self, pos: DocPos) -> Option<EditOutcome> {
        let pos = self.clamp_pos(pos);
        if pos.offset > 10 {
            return None;
        }
        let BlockData::Text { ref text } = self.block(pos.block).data else {
            return None;
        };
        let prefix = text.byte_slice(..pos.offset).to_string();
        let (target, strip_len) = match prefix.as_str() {
            "# " => (BlockType::Heading1, 2),
            "## " => (BlockType::Heading2, 3),
            "### " => (BlockType::Heading3, 4),
            "#### " => (BlockType::Heading4, 5),
            "##### " => (BlockType::Heading5, 6),
            "###### " => (BlockType::Heading6, 7),
            "- " | "* " | "+ " => (BlockType::BulletItem, 2),
            "> " => (BlockType::Quote, 2),
            _ => {
                if let Some(num) = prefix.strip_suffix(". ")
                    && !num.is_empty()
                    && num.bytes().all(|b| b.is_ascii_digit())
                {
                    (BlockType::NumberedItem, prefix.len())
                } else {
                    return None;
                }
            }
        };

        let mut remainder = text.clone();
        let strip_chars = remainder.byte_to_char(strip_len);
        remainder.remove(0..strip_chars);
        let converted = make_block_with_rope(target, &target.default_data(), remainder);
        Some(self.splice_with_undo(
            pos.block,
            1,
            vec![converted],
            pos,
            DocPos::new(pos.block, 0),
        ))
    }

    pub fn insert_block(
        &mut self,
        insert_idx: usize,
        data: BlockData,
        cursor_before: DocPos,
    ) -> EditOutcome {
        let idx = insert_idx.min(self.block_count());
        let cursor_before = self.clamp_pos(cursor_before);
        self.splice_with_undo(idx, 0, vec![data], cursor_before, DocPos::new(idx, 0))
    }

    pub fn delete_block(&mut self, block_idx: usize, cursor_before: DocPos) -> EditOutcome {
        if block_idx >= self.block_count() {
            return EditOutcome {
                version: self.version,
                dirty_blocks: 0..0,
                new_cursor: self.clamp_pos(cursor_before),
            };
        }
        let cursor_before = self.clamp_pos(cursor_before);
        if self.block_count() == 1 {
            return self.splice_with_undo(
                0,
                1,
                vec![BlockData::Text { text: Rope::new() }],
                cursor_before,
                DocPos::ZERO,
            );
        }
        let next_b = block_idx.min(self.block_count() - 2);
        self.splice_with_undo(
            block_idx,
            1,
            Vec::new(),
            cursor_before,
            DocPos::new(next_b, 0),
        )
    }

    pub fn duplicate_block(&mut self, block_idx: usize, cursor_before: DocPos) -> EditOutcome {
        if block_idx >= self.block_count() {
            return EditOutcome {
                version: self.version,
                dirty_blocks: 0..0,
                new_cursor: self.clamp_pos(cursor_before),
            };
        }
        let cloned = self.block(block_idx).data.clone();
        self.insert_block(block_idx + 1, cloned, cursor_before)
    }

    pub fn convert_block_type(
        &mut self,
        block_idx: usize,
        target: BlockType,
        cursor_before: DocPos,
    ) -> EditOutcome {
        if block_idx >= self.block_count() {
            return EditOutcome {
                version: self.version,
                dirty_blocks: 0..0,
                new_cursor: self.clamp_pos(cursor_before),
            };
        }
        let converted = self.block(block_idx).data.converted_to(target);
        let new_len = converted.editable_len();
        let new_off = cursor_before.offset.min(new_len);
        self.splice_with_undo(
            block_idx,
            1,
            vec![converted],
            self.clamp_pos(cursor_before),
            DocPos::new(block_idx, new_off),
        )
    }

    /// Reorders block `from` to index `to` in O(log B) time.
    pub fn move_block(&mut self, from: usize, to: usize, cursor_before: DocPos) -> EditOutcome {
        let len = self.block_count();
        if from >= len || len <= 1 {
            return EditOutcome {
                version: self.version,
                dirty_blocks: 0..0,
                new_cursor: self.clamp_pos(cursor_before),
            };
        }
        let target = to.min(len - 1);
        if from == target {
            return EditOutcome {
                version: self.version,
                dirty_blocks: 0..0,
                new_cursor: self.clamp_pos(cursor_before),
            };
        }
        let cursor_before = self.clamp_pos(cursor_before);
        self.undo_cursor = None;
        self.redo_indices.clear();

        self.tree.move_block(from, target);
        self.version += 1;
        let cursor_after = DocPos::new(target, 0);
        self.undo_log.push(UndoRecord {
            op: BlockUndoOp::MoveBlock { from, to: target },
            cursor_before,
            cursor_after,
        });

        let lo = from.min(target);
        let hi = from.max(target) + 1;
        EditOutcome {
            version: self.version,
            dirty_blocks: lo..hi,
            new_cursor: cursor_after,
        }
    }

    /// Updates an existing `Image` block's file path and caption as one undoable step.
    pub fn set_image_block(
        &mut self,
        block_idx: usize,
        path: String,
        alt: String,
        cursor_before: DocPos,
    ) -> EditOutcome {
        if block_idx >= self.block_count() {
            return EditOutcome {
                version: self.version,
                dirty_blocks: 0..0,
                new_cursor: self.clamp_pos(cursor_before),
            };
        }
        self.splice_with_undo(
            block_idx,
            1,
            vec![BlockData::Image {
                alt,
                path,
                raw_edit: None,
            }],
            self.clamp_pos(cursor_before),
            DocPos::new(block_idx, 0),
        )
    }

    /// Converts all blocks in `indices` (contiguous or non-contiguous) to `target` in ONE
    /// atomic undoable operation.
    pub fn convert_blocks_type(
        &mut self,
        indices: &[usize],
        target: BlockType,
        cursor_before: DocPos,
    ) -> EditOutcome {
        let sorted = self.normalize_block_indices(indices);
        if sorted.is_empty() {
            return EditOutcome {
                version: self.version,
                dirty_blocks: 0..0,
                new_cursor: self.clamp_pos(cursor_before),
            };
        }
        let first = sorted[0];
        let last = sorted[sorted.len() - 1];
        let selected: HashSet<usize> = sorted.iter().copied().collect();
        let replacement: Vec<BlockData> = (first..=last)
            .map(|i| {
                let d = &self.block(i).data;
                if selected.contains(&i) {
                    d.converted_to(target)
                } else {
                    d.clone()
                }
            })
            .collect();
        self.splice_with_undo(
            first,
            last - first + 1,
            replacement,
            self.clamp_pos(cursor_before),
            DocPos::new(first, 0),
        )
    }

    /// Deletes all blocks in `indices` (contiguous or non-contiguous) in ONE atomic undoable step.
    pub fn delete_blocks(&mut self, indices: &[usize], cursor_before: DocPos) -> EditOutcome {
        let sorted = self.normalize_block_indices(indices);
        if sorted.is_empty() {
            return EditOutcome {
                version: self.version,
                dirty_blocks: 0..0,
                new_cursor: self.clamp_pos(cursor_before),
            };
        }
        let cursor_before = self.clamp_pos(cursor_before);
        if sorted.len() >= self.block_count() {
            return self.splice_with_undo(
                0,
                self.block_count(),
                vec![BlockData::Text { text: Rope::new() }],
                cursor_before,
                DocPos::ZERO,
            );
        }
        let first = sorted[0];
        let last = sorted[sorted.len() - 1];
        let selected: HashSet<usize> = sorted.iter().copied().collect();
        let kept: Vec<BlockData> = (first..=last)
            .filter(|i| !selected.contains(i))
            .map(|i| self.block(i).data.clone())
            .collect();
        let next_count = self.block_count() - sorted.len();
        let next_b = first.min(next_count.saturating_sub(1));
        self.splice_with_undo(
            first,
            last - first + 1,
            kept,
            cursor_before,
            DocPos::new(next_b, 0),
        )
    }

    /// Duplicates all blocks in `indices`, inserting the copies right after the last selected
    /// block in ONE atomic undoable step.
    pub fn duplicate_blocks(&mut self, indices: &[usize], cursor_before: DocPos) -> EditOutcome {
        let sorted = self.normalize_block_indices(indices);
        if sorted.is_empty() {
            return EditOutcome {
                version: self.version,
                dirty_blocks: 0..0,
                new_cursor: self.clamp_pos(cursor_before),
            };
        }
        let insert_at = sorted[sorted.len() - 1] + 1;
        let copies: Vec<BlockData> = sorted.iter().map(|&i| self.block(i).data.clone()).collect();
        self.splice_with_undo(
            insert_at,
            0,
            copies,
            self.clamp_pos(cursor_before),
            DocPos::new(insert_at, 0),
        )
    }

    /// Moves a group of selected blocks `indices` to gap index `target_gap` (`0..=block_count()`)
    /// preserving their relative order, in ONE atomic undoable step.
    pub fn move_blocks(
        &mut self,
        indices: &[usize],
        target_gap: usize,
        cursor_before: DocPos,
    ) -> EditOutcome {
        let sorted = self.normalize_block_indices(indices);
        let len = self.block_count();
        if sorted.is_empty() || len <= 1 {
            return EditOutcome {
                version: self.version,
                dirty_blocks: 0..0,
                new_cursor: self.clamp_pos(cursor_before),
            };
        }
        let gap = target_gap.min(len);
        if sorted.len() == 1 {
            let from = sorted[0];
            if gap == from || gap == from + 1 {
                return EditOutcome {
                    version: self.version,
                    dirty_blocks: 0..0,
                    new_cursor: self.clamp_pos(cursor_before),
                };
            }
            let target = if gap > from + 1 { gap - 1 } else { gap };
            return self.move_block(from, target, cursor_before);
        }

        let selected: HashSet<usize> = sorted.iter().copied().collect();
        let min_span = sorted[0].min(gap);
        let max_span_excl = (sorted[sorted.len() - 1] + 1).max(gap).min(len);
        if min_span >= max_span_excl {
            return EditOutcome {
                version: self.version,
                dirty_blocks: 0..0,
                new_cursor: self.clamp_pos(cursor_before),
            };
        }

        let mut moved_items = Vec::with_capacity(sorted.len());
        let mut before_gap = Vec::new();
        let mut after_gap = Vec::new();
        for i in min_span..max_span_excl {
            let d = self.block(i).data.clone();
            if selected.contains(&i) {
                moved_items.push(d);
            } else if i < gap {
                before_gap.push(d);
            } else {
                after_gap.push(d);
            }
        }
        let new_first = min_span + before_gap.len();
        let mut rebuilt = Vec::with_capacity(max_span_excl - min_span);
        rebuilt.extend(before_gap);
        rebuilt.extend(moved_items);
        rebuilt.extend(after_gap);

        self.splice_with_undo(
            min_span,
            max_span_excl - min_span,
            rebuilt,
            self.clamp_pos(cursor_before),
            DocPos::new(new_first, 0),
        )
    }

    fn normalize_block_indices(&self, indices: &[usize]) -> Vec<usize> {
        let len = self.block_count();
        let mut sorted: Vec<usize> = indices.iter().copied().filter(|&i| i < len).collect();
        sorted.sort_unstable();
        sorted.dedup();
        sorted
    }

    pub fn break_undo_chain(&mut self) {
        self.undo_cursor = None;
        self.redo_indices.clear();
    }

    pub fn undo_log_len(&self) -> usize {
        self.undo_log.len()
    }

    /// Lossless Emacs undo: applies the inverse of `undo_log[idx]` and appends that inverse
    /// to `undo_log` so branching history is never destroyed.
    pub fn undo(&mut self) -> Option<EditOutcome> {
        if self.undo_log.is_empty() {
            return None;
        }
        let idx = match self.undo_cursor {
            Some(0) => return None,
            Some(c) => c - 1,
            None => self.undo_log.len() - 1,
        };
        let rec = self.undo_log[idx].clone();
        self.undo_cursor = Some(idx);

        let (inv_op, dirty) = self.apply_inverse(&rec.op);
        let new_cursor = self.clamp_pos(rec.cursor_before);
        self.undo_log.push(UndoRecord {
            op: inv_op,
            cursor_before: rec.cursor_after,
            cursor_after: new_cursor,
        });
        let inv_idx = self.undo_log.len() - 1;
        self.redo_indices.push(inv_idx);

        Some(EditOutcome {
            version: self.version,
            dirty_blocks: dirty,
            new_cursor,
        })
    }

    /// Explicit CUA redo reversing the most recent undo in the active undo chain.
    pub fn redo(&mut self) -> Option<EditOutcome> {
        let inv_idx = self.redo_indices.pop()?;
        let rec = self.undo_log.get(inv_idx)?.clone();
        let (re_op, dirty) = self.apply_inverse(&rec.op);
        let new_cursor = self.clamp_pos(rec.cursor_before);
        self.undo_log.push(UndoRecord {
            op: re_op,
            cursor_before: rec.cursor_after,
            cursor_after: new_cursor,
        });
        if let Some(ref mut c) = self.undo_cursor {
            *c = (*c + 1).min(self.undo_log.len());
        }
        Some(EditOutcome {
            version: self.version,
            dirty_blocks: dirty,
            new_cursor,
        })
    }

    /// Verifies all `BlockSumTree`, block ID, height, and exact word-count invariants on demand.
    pub fn check_invariants(&self) {
        assert!(
            self.block_count() >= 1,
            "document must hold at least one block"
        );
        self.tree.check_invariants();

        let mut word_sum = 0usize;
        let mut seen_ids = HashSet::with_capacity(self.block_count());
        for (i, b) in self.iter_blocks(0..self.block_count()).enumerate() {
            assert!(b.id != 0, "block {i} has zero id");
            assert!(seen_ids.insert(b.id), "duplicate block id {} at {i}", b.id);
            let actual_words = b.data.count_words();
            assert_eq!(
                b.word_count, actual_words,
                "word_count mismatch at block {i}: stored {}, actual {actual_words}",
                b.word_count
            );
            word_sum += actual_words;
        }
        assert_eq!(
            self.total_words(),
            word_sum,
            "root total_words {} != exact sum {word_sum}",
            self.total_words()
        );
    }

    // -------------------------------------------------------------------------
    // Internal low-level O(log B) primitives
    // -------------------------------------------------------------------------

    fn splice_with_undo(
        &mut self,
        start: usize,
        remove_count: usize,
        inserted: Vec<BlockData>,
        cursor_before: DocPos,
        cursor_after: DocPos,
    ) -> EditOutcome {
        self.undo_cursor = None;
        self.redo_indices.clear();

        let end = (start + remove_count).min(self.block_count());
        let removed: Vec<BlockData> = self
            .iter_blocks(start..end)
            .map(|b| b.data.clone())
            .collect();

        let dirty = self.apply_splice_blocks(start, removed.len(), &inserted);
        let clamped_after = self.clamp_pos(cursor_after);
        self.undo_log.push(UndoRecord {
            op: BlockUndoOp::SpliceBlocks {
                start,
                removed,
                inserted,
            },
            cursor_before,
            cursor_after: clamped_after,
        });

        EditOutcome {
            version: self.version,
            dirty_blocks: dirty,
            new_cursor: clamped_after,
        }
    }

    fn apply_edit_text(
        &mut self,
        block_idx: usize,
        byte_range: Range<usize>,
        replacement: &str,
    ) -> String {
        let next_gen = alloc_block_generation();
        let removed = self
            .tree
            .update_at(block_idx, |b| {
                let (rem, delta) = b
                    .data
                    .replace_editable_range_incremental(byte_range, replacement);
                b.word_count = match delta {
                    Some(d) => (b.word_count as isize + d).max(0) as usize,
                    None => b.data.count_words(),
                };
                b.citations = extract_block_citations(&b.data);
                // Keep the previous measured height as the initial estimate while marking
                // the block stale so lower blocks never bounce down/up on a keystroke frame.
                let prev_h = b.height().max(16.0);
                b.height_state = HeightState::Estimated(prev_h);
                b.generation = next_gen;
                rem
            })
            .expect("block index in bounds");
        self.version += 1;
        removed
    }

    fn apply_splice_blocks(
        &mut self,
        start: usize,
        remove_count: usize,
        inserted: &[BlockData],
    ) -> Range<usize> {
        let end = (start + remove_count).min(self.block_count());
        let mut new_nodes = Vec::with_capacity(inserted.len());
        for data in inserted {
            let word_count = data.count_words();
            let citations = extract_block_citations(data);
            let est = data.estimate_height_px();
            let id = self.next_id;
            self.next_id += 1;
            let generation = alloc_block_generation();
            new_nodes.push(Arc::new(Block {
                id,
                data: data.clone(),
                word_count,
                citations,
                height_state: HeightState::Estimated(est),
                generation,
            }));
        }

        self.tree.splice(start..end, new_nodes);

        if self.tree.is_empty() {
            let data = BlockData::Text { text: Rope::new() };
            let est = data.estimate_height_px();
            let id = self.next_id;
            self.next_id += 1;
            let generation = alloc_block_generation();
            self.tree.insert(
                0,
                Arc::new(Block {
                    id,
                    data,
                    word_count: 0,
                    citations: Vec::new(),
                    height_state: HeightState::Estimated(est),
                    generation,
                }),
            );
        }

        self.version += 1;
        start..(start + inserted.len().max(1)).min(self.block_count())
    }

    fn apply_inverse(&mut self, op: &BlockUndoOp) -> (BlockUndoOp, Range<usize>) {
        match op {
            BlockUndoOp::EditText {
                block_idx,
                byte_start,
                removed,
                inserted,
            } => {
                let b = (*block_idx).min(self.block_count().saturating_sub(1));
                let cur_len = self.block_text_len(b);
                let s = (*byte_start).min(cur_len);
                let e = (s + inserted.len()).min(cur_len);
                let actually_removed = self.apply_edit_text(b, s..e, removed);
                (
                    BlockUndoOp::EditText {
                        block_idx: b,
                        byte_start: s,
                        removed: actually_removed,
                        inserted: removed.clone(),
                    },
                    b..(b + 1),
                )
            }
            BlockUndoOp::SpliceBlocks {
                start,
                removed,
                inserted,
            } => {
                let s = (*start).min(self.block_count());
                let dirty = self.apply_splice_blocks(s, inserted.len(), removed);
                (
                    BlockUndoOp::SpliceBlocks {
                        start: s,
                        removed: inserted.clone(),
                        inserted: removed.clone(),
                    },
                    dirty,
                )
            }
            BlockUndoOp::MoveBlock { from, to } => {
                let len = self.block_count();
                let cur_from = (*to).min(len.saturating_sub(1));
                let cur_to = (*from).min(len.saturating_sub(1));
                self.tree.move_block(cur_from, cur_to);
                self.version += 1;
                let lo = cur_from.min(cur_to);
                let hi = (cur_from.max(cur_to) + 1).min(self.block_count());
                (
                    BlockUndoOp::MoveBlock {
                        from: cur_from,
                        to: cur_to,
                    },
                    lo..hi,
                )
            }
        }
    }
}

// =============================================================================
// Inner Rope & Incremental Word-Count Helpers
// =============================================================================

pub fn estimate_block_height_px(byte_len: usize) -> f32 {
    let lines = (byte_len / ESTIMATED_CHARS_PER_LINE).max(1) as f32;
    lines * ESTIMATED_LINE_HEIGHT_PX + ESTIMATED_PARAGRAPH_GAP_PX
}

pub fn count_words_str(s: &str) -> usize {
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

fn rope_has_non_whitespace(rope: &Rope) -> bool {
    for chunk in rope.chunks() {
        if chunk.chars().any(|c| !c.is_whitespace()) {
            return true;
        }
    }
    false
}

fn rope_to_cow(rope: &Rope) -> Cow<'_, str> {
    match rope.slice(..).as_str() {
        Some(s) => Cow::Borrowed(s),
        None => Cow::Owned(rope.to_string()),
    }
}

/// Counts `(!word -> word)` boundary transitions across `(prev_is_word, chars, next_is_word)`.
fn count_word_transitions(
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
fn replace_rope_range_incremental(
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

fn make_block_with_rope(target: BlockType, existing: &BlockData, rope: Rope) -> BlockData {
    match target {
        BlockType::Text => BlockData::Text { text: rope },
        BlockType::Heading1 => BlockData::Heading {
            level: 1,
            text: rope,
        },
        BlockType::Heading2 => BlockData::Heading {
            level: 2,
            text: rope,
        },
        BlockType::Heading3 => BlockData::Heading {
            level: 3,
            text: rope,
        },
        BlockType::Heading4 => BlockData::Heading {
            level: 4,
            text: rope,
        },
        BlockType::Heading5 => BlockData::Heading {
            level: 5,
            text: rope,
        },
        BlockType::Heading6 => BlockData::Heading {
            level: 6,
            text: rope,
        },
        BlockType::BulletItem => BlockData::BulletItem { text: rope },
        BlockType::NumberedItem => BlockData::NumberedItem { text: rope },
        BlockType::Quote => BlockData::Quote { text: rope },
        BlockType::Code => BlockData::Code {
            language: match existing {
                BlockData::Code { language, .. } => language.clone(),
                _ => String::new(),
            },
            code: rope,
        },
        BlockType::Latex => BlockData::Latex { tex: rope },
        BlockType::Image => {
            let s = rope.to_string();
            if let Some((alt, path)) = parse_image_markdown(&s) {
                BlockData::Image {
                    alt,
                    path,
                    raw_edit: None,
                }
            } else {
                BlockData::Image {
                    alt: if s.is_empty() {
                        "Caption".to_owned()
                    } else {
                        s
                    },
                    path: String::new(),
                    raw_edit: None,
                }
            }
        }
        BlockType::Table => {
            let s = rope.to_string();
            if let Some((headers, rows)) = parse_table_editable(&s) {
                BlockData::Table {
                    headers,
                    rows,
                    raw_edit: None,
                }
            } else {
                BlockType::Table.default_data()
            }
        }
        BlockType::Divider => BlockData::Divider,
        BlockType::BibliographyEntry => BlockData::BibliographyEntry {
            cite_key: match existing {
                BlockData::BibliographyEntry { cite_key, .. } => cite_key.clone(),
                _ => String::new(),
            },
            text: rope,
        },
    }
}

fn format_table_editable(headers: &[String], rows: &[Vec<String>]) -> String {
    let mut lines = Vec::with_capacity(rows.len() + 1);
    lines.push(format!("| {} |", headers.join(" | ")));
    for row in rows {
        lines.push(format!("| {} |", row.join(" | ")));
    }
    lines.join("\n")
}

fn format_table_markdown(headers: &[String], rows: &[Vec<String>]) -> String {
    let mut lines = Vec::with_capacity(rows.len() + 2);
    lines.push(format!("| {} |", headers.join(" | ")));
    let sep = vec!["---"; headers.len().max(1)].join(" | ");
    lines.push(format!("| {sep} |"));
    for row in rows {
        lines.push(format!("| {} |", row.join(" | ")));
    }
    lines.join("\n")
}

fn parse_table_editable(raw: &str) -> Option<(Vec<String>, Vec<Vec<String>>)> {
    let lines: Vec<&str> = raw.lines().filter(|l| !l.trim().is_empty()).collect();
    if lines.is_empty() {
        return None;
    }
    let headers = split_pipe_row(lines[0]);
    if headers.is_empty() {
        return None;
    }
    let cols = headers.len();
    let mut rows = Vec::new();
    for (idx, line) in lines.iter().enumerate().skip(1) {
        if idx == 1 && is_gfm_separator_row(line) {
            continue;
        }
        let mut cells = split_pipe_row(line);
        cells.resize(cols, String::new());
        rows.push(cells);
    }
    Some((headers, rows))
}

fn parse_image_markdown(raw: &str) -> Option<(String, String)> {
    let trimmed = raw.trim();
    let rest = trimmed.strip_prefix("![")?;
    let close_bracket = rest.find("](")?;
    let alt = rest[..close_bracket].to_owned();
    let after = &rest[close_bracket + 2..];
    let path = after.strip_suffix(')')?.to_owned();
    Some((alt, path))
}

fn split_pipe_row(line: &str) -> Vec<String> {
    let mut trimmed = line.trim();
    if let Some(stripped) = trimmed.strip_prefix('|') {
        trimmed = stripped;
    }
    if let Some(stripped) = trimmed.strip_suffix('|') {
        trimmed = stripped;
    }
    trimmed.split('|').map(|c| c.trim().to_owned()).collect()
}

fn is_gfm_separator_row(line: &str) -> bool {
    let cells = split_pipe_row(line);
    !cells.is_empty()
        && cells.iter().all(|c| {
            let t = c.trim();
            !t.is_empty()
                && t.bytes().all(|b| matches!(b, b'-' | b':'))
                && t.bytes().any(|b| b == b'-')
        })
}

fn parse_single_line_or_text(line: &str) -> BlockData {
    let trimmed = line.trim();
    if let Some((lvl, body)) = strip_heading_prefix(trimmed) {
        return BlockData::heading(lvl, body);
    }
    if let Some(body) = strip_bullet_prefix(trimmed) {
        return BlockData::bullet_item(body);
    }
    if let Some(body) = strip_numbered_prefix(trimmed) {
        return BlockData::numbered_item(body);
    }
    if let Some(body) = trimmed.strip_prefix("> ") {
        return BlockData::quote(body);
    }
    if let Some((alt, path)) = parse_image_markdown(trimmed) {
        return BlockData::Image {
            alt,
            path,
            raw_edit: None,
        };
    }
    if trimmed == "---" || trimmed == "***" || trimmed == "___" {
        return BlockData::Divider;
    }
    BlockData::text(line)
}

/// Parses a full Markdown document into clean typed Notion-style `BlockData` blocks.
pub fn parse_markdown_to_blocks(md: &str) -> Vec<BlockData> {
    let lines: Vec<&str> = md.lines().collect();
    if lines.is_empty() {
        return vec![BlockData::Text { text: Rope::new() }];
    }

    let mut out: Vec<BlockData> = Vec::new();
    let mut i = 0usize;

    while i < lines.len() {
        let raw = lines[i];
        let trimmed = raw.trim();

        if trimmed.is_empty() {
            i += 1;
            continue;
        }

        if trimmed.starts_with(crate::markdown::BIBLIOGRAPHY_START) {
            // Skip legacy HTML comment bibliography wrapper blocks; derived bibliography
            // entries are reconciled automatically from inline prose citations on load.
            i += 1;
            while i < lines.len()
                && !lines[i]
                    .trim()
                    .starts_with(crate::markdown::BIBLIOGRAPHY_END)
            {
                i += 1;
            }
            if i < lines.len() {
                i += 1;
            }
            continue;
        }

        if let Some((ch, fence_len, lang)) = parse_fence_open(trimmed) {
            i += 1;
            let code_start = i;
            while i < lines.len() && !is_fence_close(lines[i].trim(), ch, fence_len) {
                i += 1;
            }
            let code = lines[code_start..i].join("\n");
            if i < lines.len() {
                i += 1;
            }
            out.push(BlockData::code(lang, code));
            continue;
        }

        if let Some(inner) = trimmed
            .strip_prefix("$$")
            .and_then(|s| s.strip_suffix("$$"))
            && trimmed.len() >= 4
        {
            out.push(BlockData::latex(inner.trim()));
            i += 1;
            continue;
        }

        if trimmed == "$$" {
            i += 1;
            let tex_start = i;
            while i < lines.len() && lines[i].trim() != "$$" {
                i += 1;
            }
            let tex = lines[tex_start..i].join("\n").trim().to_owned();
            if i < lines.len() {
                i += 1;
            }
            out.push(BlockData::latex(tex));
            continue;
        }

        if is_thematic_break(trimmed) {
            out.push(BlockData::Divider);
            i += 1;
            continue;
        }

        if let Some((level, text)) = strip_heading_prefix(trimmed) {
            out.push(BlockData::heading(level, text));
            i += 1;
            continue;
        }

        if i + 1 < lines.len() && raw.contains('|') && is_gfm_separator_row(lines[i + 1]) {
            let headers = split_pipe_row(raw);
            let cols = headers.len().max(1);
            i += 2;
            let mut rows = Vec::new();
            while i < lines.len() && lines[i].contains('|') && !lines[i].trim().is_empty() {
                let mut cells = split_pipe_row(lines[i]);
                cells.resize(cols, String::new());
                rows.push(cells);
                i += 1;
            }
            out.push(BlockData::Table {
                headers,
                rows,
                raw_edit: None,
            });
            continue;
        }

        if let Some((alt, path)) = parse_image_markdown(trimmed) {
            out.push(BlockData::Image {
                alt,
                path,
                raw_edit: None,
            });
            i += 1;
            continue;
        }

        if let Some(body) = strip_bullet_prefix(trimmed) {
            out.push(BlockData::bullet_item(body));
            i += 1;
            continue;
        }

        if let Some(body) = strip_numbered_prefix(trimmed) {
            out.push(BlockData::numbered_item(body));
            i += 1;
            continue;
        }

        if trimmed.starts_with('>') {
            let mut q_lines = Vec::new();
            while i < lines.len() && lines[i].trim().starts_with('>') {
                let t = lines[i].trim();
                let body = t
                    .strip_prefix("> ")
                    .or_else(|| t.strip_prefix('>'))
                    .unwrap_or(t);
                q_lines.push(body);
                i += 1;
            }
            out.push(BlockData::quote(q_lines.join(" ")));
            continue;
        }

        let mut para = Vec::new();
        while i < lines.len() {
            let l = lines[i];
            let t = l.trim();
            if t.is_empty()
                || parse_fence_open(t).is_some()
                || t == "$$"
                || (t.starts_with("$$") && t.ends_with("$$") && t.len() >= 4)
                || is_thematic_break(t)
                || strip_heading_prefix(t).is_some()
                || strip_bullet_prefix(t).is_some()
                || strip_numbered_prefix(t).is_some()
                || t.starts_with('>')
                || (i + 1 < lines.len() && l.contains('|') && is_gfm_separator_row(lines[i + 1]))
            {
                break;
            }
            para.push(l);
            i += 1;
        }
        out.push(BlockData::text(para.join(" ")));
    }

    if out.is_empty() {
        out.push(BlockData::Text { text: Rope::new() });
    }
    out
}

fn strip_heading_prefix(s: &str) -> Option<(u8, &str)> {
    let hashes = s.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = &s[hashes..];
    if let Some(after) = rest.strip_prefix(' ') {
        Some((hashes as u8, after.trim_end()))
    } else if rest.is_empty() {
        Some((hashes as u8, ""))
    } else {
        None
    }
}

fn strip_bullet_prefix(s: &str) -> Option<&str> {
    s.strip_prefix("- ")
        .or_else(|| s.strip_prefix("* "))
        .or_else(|| s.strip_prefix("+ "))
}

fn strip_numbered_prefix(s: &str) -> Option<&str> {
    let digits = s.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 || digits > 6 {
        return None;
    }
    s[digits..].strip_prefix(". ")
}

fn is_thematic_break(trimmed: &str) -> bool {
    let bytes: Vec<u8> = trimmed
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    bytes.len() >= 3
        && matches!(bytes[0], b'-' | b'*' | b'_')
        && bytes.iter().all(|&b| b == bytes[0])
}

fn parse_fence_open(trimmed: &str) -> Option<(u8, usize, String)> {
    let bytes = trimmed.as_bytes();
    let first = *bytes.first()?;
    if first != b'`' && first != b'~' {
        return None;
    }
    let count = bytes.iter().take_while(|&&b| b == first).count();
    if count < 3 {
        return None;
    }
    let info = trimmed[count..].trim();
    if first == b'`' && info.contains('`') {
        return None;
    }
    Some((first, count, info.to_owned()))
}

fn is_fence_close(trimmed: &str, ch: u8, open_len: usize) -> bool {
    let bytes = trimmed.as_bytes();
    bytes.len() >= open_len && bytes.iter().all(|&b| b == ch)
}
