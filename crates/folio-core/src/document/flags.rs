//! Extensible per-block flags (`BlockFlags`), flag-tagged margin comments (`BlockComment`
//! backed by `BlockText`), invariant-enforcing `BlockAnnotations`, and lossless structured
//! Markdown comment serialization (`<!-- folio:flags ... -->`, `<!-- folio:comment ... -->`).
//!
//! # Invariants (`BlockAnnotations::check_invariants`)
//!
//! - When `comments` is `Some(vec)`, `vec` is non-empty (no heap allocation when empty).
//! - Every `BlockComment` carries a non-empty `flags` bitset.
//! - Every `BlockComment`'s `flags` bitset is a subset of its owning block's `flags` bitset.

use super::block::{BlockData, DocPos};
use super::block_text::BlockText;
use super::md_escape::collapse_line_breaks_to_space;
use super::undo::{BlockUndoOp, UndoRecord};
use super::DocumentBuffer;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::borrow::Cow;
use std::fmt;
use std::sync::Arc;

/// Named flag kinds mapped onto stable bit positions inside [`BlockFlags`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockFlagKind {
    Todo,
    Critique,
    Synopsis,
    Omitted,
    Alt,
}

impl BlockFlagKind {
    /// All known flag kinds in canonical display and serialization order.
    pub const ALL: [Self; 5] = [
        Self::Todo,
        Self::Critique,
        Self::Synopsis,
        Self::Omitted,
        Self::Alt,
    ];

    /// Single-bit mask corresponding to this flag kind.
    pub const fn bit(self) -> u32 {
        match self {
            Self::Todo => 1 << 0,
            Self::Critique => 1 << 1,
            Self::Synopsis => 1 << 2,
            Self::Omitted => 1 << 3,
            Self::Alt => 1 << 4,
        }
    }

    /// Lowercase wire token used in `<!-- folio:flags ... -->` comments.
    pub const fn token(self) -> &'static str {
        match self {
            Self::Todo => "todo",
            Self::Critique => "critique",
            Self::Synopsis => "synopsis",
            Self::Omitted => "omitted",
            Self::Alt => "alt",
        }
    }

    /// Alias for [`Self::token`].
    pub const fn as_str(self) -> &'static str {
        self.token()
    }

    /// Human-readable label displayed in margin card eyebrows and menus.
    pub const fn display_label(self) -> &'static str {
        match self {
            Self::Todo => "Todo",
            Self::Critique => "Critique",
            Self::Synopsis => "Synopsis",
            Self::Omitted => "Omitted",
            Self::Alt => "Alt",
        }
    }

    /// Alias for [`Self::display_label`].
    pub const fn label(self) -> &'static str {
        self.display_label()
    }

    /// Parses a case-insensitive flag token back into a known [`BlockFlagKind`].
    pub fn from_token(token: &str) -> Option<Self> {
        if token.eq_ignore_ascii_case("todo") {
            Some(Self::Todo)
        } else if token.eq_ignore_ascii_case("critique") {
            Some(Self::Critique)
        } else if token.eq_ignore_ascii_case("synopsis") {
            Some(Self::Synopsis)
        } else if token.eq_ignore_ascii_case("omitted") {
            Some(Self::Omitted)
        } else if token.eq_ignore_ascii_case("alt") {
            Some(Self::Alt)
        } else {
            None
        }
    }

    /// Alias for [`Self::from_token`].
    pub fn from_str_name(name: &str) -> Option<Self> {
        Self::from_token(name)
    }
}

/// Compact 32-bit bitset stored on both a [`super::Block`] and each [`BlockComment`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct BlockFlags(u32);

impl BlockFlags {
    pub const EMPTY: Self = Self(0);
    pub const TODO: Self = Self(BlockFlagKind::Todo.bit());
    pub const CRITIQUE: Self = Self(BlockFlagKind::Critique.bit());
    pub const SYNOPSIS: Self = Self(BlockFlagKind::Synopsis.bit());
    pub const OMITTED: Self = Self(BlockFlagKind::Omitted.bit());
    pub const ALT: Self = Self(BlockFlagKind::Alt.bit());

    pub const fn from_bits(bits: u32) -> Self {
        Self(bits)
    }

    pub const fn from_kind(kind: BlockFlagKind) -> Self {
        Self(kind.bit())
    }

    pub const fn bits(self) -> u32 {
        self.0
    }

    pub const fn is_empty(&self) -> bool {
        self.0 == 0
    }

    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    pub const fn intersects(self, other: Self) -> bool {
        (self.0 & other.0) != 0
    }

    pub const fn with(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn without(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }

    pub fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }

    pub fn remove(&mut self, other: Self) {
        self.0 &= !other.0;
    }

    pub fn toggle(&mut self, other: Self) {
        self.0 ^= other.0;
    }

    /// Iterates known [`BlockFlagKind`] values set in this bitset in canonical order.
    pub fn iter_kinds(self) -> impl Iterator<Item = BlockFlagKind> {
        BlockFlagKind::ALL
            .into_iter()
            .filter(move |k| self.contains(Self::from_kind(*k)))
    }

    fn collect_bit_names(
        self,
        format_bit: impl Fn(Option<BlockFlagKind>, u32) -> String,
    ) -> Vec<String> {
        let mut parts: Vec<String> = Vec::new();
        for bit in 0..32u32 {
            let mask = 1u32 << bit;
            if (self.0 & mask) == 0 {
                continue;
            }
            let kind = BlockFlagKind::ALL.into_iter().find(|k| k.bit() == mask);
            parts.push(format_bit(kind, bit));
        }
        parts
    }

    /// Formats all set bits as a deterministic comma-separated token list (such as `"todo,critique"`).
    pub fn format_tokens(self) -> String {
        self.collect_bit_names(|kind, bit| {
            kind.map_or_else(|| format!("bit{bit}"), |k| k.token().to_owned())
        })
        .join(",")
    }

    /// Parses a comma-separated list of flag tokens (`"todo"`, `"critique"`, `"bit5"`, ...).
    ///
    /// Returns `None` if empty or if any token is unrecognized.
    pub fn parse_tokens(raw: &str) -> Option<Self> {
        let mut bits = 0u32;
        for part in raw.split(',') {
            let tok = part.trim();
            if tok.is_empty() {
                return None;
            }
            if let Some(kind) = BlockFlagKind::from_token(tok) {
                bits |= kind.bit();
            } else if let Some(rest) = tok.strip_prefix("bit")
                && let Ok(bit_idx) = rest.parse::<u32>()
                && bit_idx < 32
            {
                bits |= 1u32 << bit_idx;
            } else {
                return None;
            }
        }
        (bits != 0).then_some(Self(bits))
    }

    /// Formats human-readable labels separated by `" · "` for margin card headers.
    pub fn display_labels(self) -> String {
        self.collect_bit_names(|kind, bit| {
            kind.map_or_else(|| format!("Flag {bit}"), |k| k.display_label().to_owned())
        })
        .join(" · ")
    }
}

impl Serialize for BlockFlags {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let tokens = self.collect_bit_names(|kind, bit| {
            kind.map_or_else(|| format!("bit{bit}"), |k| k.token().to_owned())
        });
        tokens.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for BlockFlags {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum WireFlags {
            Tokens(Vec<String>),
            Bits(u32),
        }
        match WireFlags::deserialize(deserializer)? {
            WireFlags::Bits(bits) => Ok(Self(bits)),
            WireFlags::Tokens(list) => {
                if list.is_empty() {
                    return Ok(Self::EMPTY);
                }
                let joined = list.join(",");
                Self::parse_tokens(&joined)
                    .ok_or_else(|| serde::de::Error::custom(format!("unknown block flags: {joined}")))
            }
        }
    }
}

impl fmt::Display for BlockFlags {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.format_tokens())
    }
}

/// Normalizes an optional comment author label into a clean single-line string,
/// collapsing internal whitespace, stripping leading `@` sigils, and returning `None`
/// when empty.
pub fn normalize_comment_author(raw: &str) -> Option<String> {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed
        .trim_start_matches(|c: char| c == '@' || c.is_whitespace())
        .trim_end();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// One flag-tagged comment turn associated with a block.
///
/// `flags` specifies which flag bit(s) on the block this comment corresponds to, `author`
/// holds an optional normalized speaker label (omitted from JSON and Markdown when `None`),
/// and `text` uses [`BlockText`] (`Arc<str>` up to 2,048 bytes, promoted to `ropey::Rope`
/// above that).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockComment {
    pub flags: BlockFlags,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    pub text: BlockText,
}

fn normalize_comment_text(text: BlockText) -> BlockText {
    let cow = text.as_cow();
    match super::md_escape::normalize_crlf_to_lf(&cow) {
        std::borrow::Cow::Borrowed(_) => text,
        std::borrow::Cow::Owned(clean) => BlockText::from(clean),
    }
}

impl BlockComment {
    pub fn new(flags: BlockFlags, text: impl Into<BlockText>) -> Self {
        Self {
            flags,
            author: None,
            text: normalize_comment_text(text.into()),
        }
    }

    pub fn with_author(
        flags: BlockFlags,
        author: Option<&str>,
        text: impl Into<BlockText>,
    ) -> Self {
        Self {
            flags,
            author: author.and_then(normalize_comment_author),
            text: normalize_comment_text(text.into()),
        }
    }
}

/// One chronological comment chain grouped by distinct [`BlockFlags`] bitset on a block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommentChainRef<'a> {
    pub flags: BlockFlags,
    /// `(comment_idx, &BlockComment)` entries in chronological order inside the block.
    pub entries: Vec<(usize, &'a BlockComment)>,
}

/// Groups a slice of block comments into chronological chains keyed by distinct [`BlockFlags`]
/// bitset, preserving first-seen order of each flag bitset.
pub fn group_comment_chains(comments: &[BlockComment]) -> Vec<CommentChainRef<'_>> {
    let mut chains: Vec<CommentChainRef<'_>> = Vec::new();
    for (idx, comment) in comments.iter().enumerate() {
        if let Some(existing) = chains.iter_mut().find(|c| c.flags == comment.flags) {
            existing.entries.push((idx, comment));
        } else {
            chains.push(CommentChainRef {
                flags: comment.flags,
                entries: vec![(idx, comment)],
            });
        }
    }
    chains
}

/// Sparse per-block flag bitset and flag-tagged comment collection stored in
/// `DocumentBuffer`'s `BlockId`-keyed annotation store.
///
/// Unannotated blocks pay zero heap allocation (`comments == None`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BlockAnnotations {
    flags: BlockFlags,
    comments: Option<Box<[BlockComment]>>,
}

impl BlockAnnotations {
    /// Empty canonical annotations reference returned for unannotated blocks.
    pub const EMPTY: Self = Self {
        flags: BlockFlags::EMPTY,
        comments: None,
    };

    /// Constructs normalized annotations from loaded parts, dropping empty-flag comments and
    /// ensuring the block's `flags` bitset includes every comment's `flags`.
    pub fn from_parts(mut flags: BlockFlags, comments: Vec<BlockComment>) -> Self {
        let mut kept: Vec<BlockComment> = Vec::new();
        for mut c in comments {
            if c.flags.is_empty() {
                continue;
            }
            c.author = c.author.as_deref().and_then(normalize_comment_author);
            c.text = normalize_comment_text(c.text);
            flags.insert(c.flags);
            kept.push(c);
        }
        Self {
            flags,
            comments: (!kept.is_empty()).then(|| kept.into_boxed_slice()),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.flags.is_empty() && self.comments.is_none()
    }

    pub fn flags(&self) -> BlockFlags {
        self.flags
    }

    pub fn has_flag(&self, flag: BlockFlags) -> bool {
        !flag.is_empty() && self.flags.contains(flag)
    }

    pub fn comments(&self) -> &[BlockComment] {
        self.comments.as_deref().unwrap_or(&[])
    }

    /// Groups attached comments into one chronological chain per distinct flag bitset.
    pub fn chains(&self) -> Vec<CommentChainRef<'_>> {
        group_comment_chains(self.comments())
    }

    fn edit_comments(&mut self, f: impl FnOnce(&mut Vec<BlockComment>)) {
        let mut vec = self
            .comments
            .take()
            .map(Vec::from)
            .unwrap_or_default();
        f(&mut vec);
        self.comments = (!vec.is_empty()).then(|| vec.into_boxed_slice());
    }

    /// Sets `flag` bit(s) on the block (allowing a bare flag with zero comments).
    pub fn set_flag(&mut self, flag: BlockFlags) {
        self.flags.insert(flag);
    }

    /// Clears `flag` bit(s) from the block, removes those bit(s) from every attached comment,
    /// and drops any comment whose remaining bitset is empty.
    pub fn clear_flag(&mut self, flag: BlockFlags) {
        self.flags.remove(flag);
        if self.comments.is_some() {
            self.edit_comments(|vec| {
                vec.retain_mut(|c| {
                    c.flags.remove(flag);
                    !c.flags.is_empty()
                });
            });
        }
    }

    /// Toggles `flag` on the block, returning `true` if `flag` is now set.
    pub fn toggle_flag(&mut self, flag: BlockFlags) -> bool {
        if self.has_flag(flag) {
            self.clear_flag(flag);
            false
        } else {
            self.set_flag(flag);
            true
        }
    }

    /// Appends a flag-tagged comment, automatically setting its `flags` on the block.
    ///
    /// Ignores comments with an empty flag bitset so invariants always hold.
    pub fn push_comment(&mut self, mut comment: BlockComment) {
        if comment.flags.is_empty() {
            return;
        }
        comment.author = comment.author.as_deref().and_then(normalize_comment_author);
        comment.text = normalize_comment_text(comment.text);
        self.flags.insert(comment.flags);
        self.edit_comments(|vec| vec.push(comment));
    }

    /// Updates the first comment matching `flags` (or inserts one if absent).
    ///
    /// If `text` has only whitespace, removes any existing comment with exact `flags` while
    /// keeping `flags` set on the block.
    pub fn upsert_comment(&mut self, flags: BlockFlags, text: impl Into<BlockText>) {
        if flags.is_empty() {
            return;
        }
        let body = normalize_comment_text(text.into());
        self.flags.insert(flags);
        if !body.has_non_whitespace() {
            if self.comments.is_some() {
                self.edit_comments(|vec| vec.retain(|c| c.flags != flags));
            }
            return;
        }
        self.edit_comments(|vec| {
            if let Some(existing) = vec.iter_mut().find(|c| c.flags == flags) {
                existing.text = body;
            } else {
                vec.push(BlockComment::new(flags, body));
            }
        });
    }

    /// Replaces the text of comment `idx`, returning `true` if `idx` existed.
    ///
    /// Removes the comment if the new text contains no non-whitespace characters.
    pub fn update_comment_text(&mut self, idx: usize, text: impl Into<BlockText>) -> bool {
        let Some(existing_author) = self.comments().get(idx).and_then(|c| c.author.clone()) else {
            return self.update_comment(idx, None, text);
        };
        self.update_comment(idx, Some(existing_author.as_str()), text)
    }

    /// Replaces both author and text of comment `idx`, returning `true` if `idx` existed.
    ///
    /// Removes the comment if the new text contains no non-whitespace characters.
    pub fn update_comment(
        &mut self,
        idx: usize,
        author: Option<&str>,
        text: impl Into<BlockText>,
    ) -> bool {
        if idx >= self.comments().len() {
            return false;
        }
        let body = normalize_comment_text(text.into());
        let norm_author = author.and_then(normalize_comment_author);
        self.edit_comments(|vec| {
            if !body.has_non_whitespace() {
                vec.remove(idx);
            } else {
                vec[idx].author = norm_author;
                vec[idx].text = body;
            }
        });
        true
    }

    /// Removes comment `idx`, keeping the block's flags intact.
    pub fn remove_comment(&mut self, idx: usize) -> Option<BlockComment> {
        if idx >= self.comments().len() {
            return None;
        }
        let mut removed = None;
        self.edit_comments(|vec| {
            removed = Some(vec.remove(idx));
        });
        removed
    }

    /// Merges flags and comments from `other` into `self` (used when merging adjacent blocks).
    pub fn merge_from(&mut self, other: &Self) {
        if other.is_empty() {
            return;
        }
        self.flags.insert(other.flags);
        for c in other.comments() {
            self.push_comment(c.clone());
        }
    }

    /// Asserts all internal invariants on demand (called by `DocumentBuffer::check_invariants`).
    pub fn check_invariants(&self) {
        if let Some(slice) = self.comments.as_ref() {
            assert!(
                !slice.is_empty(),
                "BlockAnnotations must not hold an empty boxed comment slice"
            );
            for (i, c) in slice.iter().enumerate() {
                assert!(
                    !c.flags.is_empty(),
                    "BlockComment {i} must carry at least one flag bit"
                );
                assert!(
                    self.flags.contains(c.flags),
                    "BlockComment {i} flags ({}) must be a subset of block flags ({})",
                    c.flags,
                    self.flags
                );
                assert!(
                    !c.text.as_cow().contains('\r'),
                    "BlockComment {i} text must use LF line endings only"
                );
                if let Some(ref author) = c.author {
                    assert!(
                        !author.is_empty()
                            && author.trim() == author
                            && !author.contains('\n')
                            && !author.starts_with('@'),
                        "BlockComment {i} author ({author:?}) must be normalized"
                    );
                }
            }
        }
    }
}

/// Paired block payload and annotations produced by Markdown parsing and splice operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnnotatedBlock {
    pub data: BlockData,
    pub annotations: BlockAnnotations,
}

impl AnnotatedBlock {
    pub fn plain(data: BlockData) -> Self {
        Self {
            data,
            annotations: BlockAnnotations::default(),
        }
    }

    pub fn annotated(data: BlockData, annotations: BlockAnnotations) -> Self {
        Self { data, annotations }
    }
}

fn transform_comment_closers(input: &str, escape: bool) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'-' && i + 1 < bytes.len() && bytes[i + 1] == b'-' {
            let mut k = i + 2;
            while k < bytes.len() && bytes[k] == b'\\' {
                k += 1;
            }
            if k < bytes.len() && bytes[k] == b'>' && (escape || k > i + 2) {
                if escape {
                    out.push_str(&input[i..k]);
                    out.push('\\');
                } else {
                    out.push_str(&input[i..k - 1]);
                }
                out.push('>');
                i = k + 1;
                continue;
            }
        }
        let ch = input[i..].chars().next().expect("valid utf8");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Reversibly escapes every HTML comment closer (`-->`) in a comment body by inserting one
/// backslash before `>` in any `--\*>` run. Plain strings without `-->` are returned unchanged.
pub fn escape_folio_comment_body(input: &str) -> String {
    transform_comment_closers(input, true)
}

/// Inverse of [`escape_folio_comment_body`]: removes one backslash before `>` in any `--\\+>` run.
pub fn unescape_folio_comment_body(input: &str) -> String {
    transform_comment_closers(input, false)
}

/// Emits structured `<!-- folio:flags ... -->` and `<!-- folio:comment ... -->` lines directly
/// ahead of a block in Markdown output (emitting nothing when `annotations` is empty).
pub fn write_block_annotations_markdown(annotations: &BlockAnnotations, out: &mut String) {
    if annotations.is_empty() {
        return;
    }
    if !annotations.flags().is_empty() {
        out.push_str("<!-- folio:flags ");
        out.push_str(&annotations.flags().format_tokens());
        out.push_str(" -->\n");
    }
    for comment in annotations.comments() {
        let tokens = comment.flags.format_tokens();
        let escaped_author = comment.author.as_deref().map(escape_folio_comment_body);
        let raw = comment.text.as_cow();
        let escaped = escape_folio_comment_body(&raw);
        let author_safe_single = escaped_author.as_deref().is_none_or(|a| !a.contains(':'));
        if !escaped.contains('\n')
            && !escaped.is_empty()
            && escaped.trim() == escaped
            && author_safe_single
        {
            out.push_str("<!-- folio:comment ");
            out.push_str(&tokens);
            if let Some(ref author) = escaped_author {
                out.push_str(" @");
                out.push_str(author);
            }
            out.push_str(": ");
            out.push_str(&escaped);
            out.push_str(" -->\n");
        } else {
            out.push_str("<!-- folio:comment ");
            out.push_str(&tokens);
            if let Some(ref author) = escaped_author {
                out.push_str(" @");
                out.push_str(author);
            }
            out.push('\n');
            out.push_str(&escaped);
            out.push_str("\n-->\n");
        }
    }
}

/// Returns `true` when `trimmed` begins a structured Folio annotation comment line.
pub(super) fn is_folio_annotation_line(trimmed: &str) -> bool {
    trimmed.starts_with("<!-- folio:flags ") || trimmed.starts_with("<!-- folio:comment ")
}

/// Returns `true` when `trimmed` opens a multi-line `<!-- folio:comment ...` block without closing
/// on the same line.
pub(super) fn is_multiline_folio_comment_open(trimmed: &str) -> bool {
    trimmed.starts_with("<!-- folio:comment ") && !trimmed.ends_with("-->")
}

/// Parses and consumes all contiguous leading `<!-- folio:flags ... -->` and
/// `<!-- folio:comment ... -->` directives starting at `lines[*i]`.
pub(super) fn consume_leading_annotations(lines: &[&str], i: &mut usize) -> BlockAnnotations {
    let mut ann = BlockAnnotations::default();
    while *i < lines.len() {
        let trimmed = lines[*i].trim();
        if let Some(flags) = parse_folio_flags_line(trimmed) {
            ann.set_flag(flags);
            *i += 1;
            continue;
        }
        if let Some(comment) = try_consume_folio_comment(lines, i) {
            ann.push_comment(comment);
            continue;
        }
        break;
    }
    ann
}

fn parse_folio_flags_line(trimmed: &str) -> Option<BlockFlags> {
    let inner = trimmed
        .strip_prefix("<!-- folio:flags ")?
        .strip_suffix("-->")?
        .trim();
    BlockFlags::parse_tokens(inner)
}

fn parse_folio_comment_header(header: &str) -> Option<(BlockFlags, Option<String>)> {
    if let Some((flag_part, author_part)) = header.split_once(" @") {
        let flags = BlockFlags::parse_tokens(flag_part.trim())?;
        let author = normalize_comment_author(&unescape_folio_comment_body(author_part));
        Some((flags, author))
    } else {
        Some((BlockFlags::parse_tokens(header.trim())?, None))
    }
}

fn try_consume_folio_comment(lines: &[&str], i: &mut usize) -> Option<BlockComment> {
    let trimmed = lines[*i].trim();
    let after_prefix = trimmed.strip_prefix("<!-- folio:comment ")?;

    // Single-line form: `<!-- folio:comment <tokens>[ @<author>]: <body> -->`
    if let Some(inner) = after_prefix.strip_suffix("-->") {
        let colon = inner.find(':')?;
        let (flags, author) = parse_folio_comment_header(inner[..colon].trim())?;
        let raw_body = &inner[colon + 1..];
        let after_lead = raw_body.strip_prefix(' ').unwrap_or(raw_body);
        let body = after_lead.strip_suffix(' ').unwrap_or(after_lead);
        *i += 1;
        return Some(BlockComment::with_author(
            flags,
            author.as_deref(),
            unescape_folio_comment_body(body),
        ));
    }

    // Multi-line form: `<!-- folio:comment <tokens>[ @<author>]\n<body>\n-->`
    let (flags, author) = parse_folio_comment_header(after_prefix.trim())?;
    let body_start = *i + 1;
    let mut close_idx = body_start;
    while close_idx < lines.len() && lines[close_idx].trim() != "-->" {
        close_idx += 1;
    }
    if close_idx >= lines.len() {
        return None;
    }
    let joined = lines[body_start..close_idx].join("\n");
    *i = close_idx + 1;
    Some(BlockComment::with_author(
        flags,
        author.as_deref(),
        unescape_folio_comment_body(&joined),
    ))
}

impl DocumentBuffer {
    /// Applies an undoable mutation to `block_idx`'s [`BlockAnnotations`], returning `true`
    /// if the annotations changed.
    pub fn mutate_block_annotations(
        &mut self,
        block_idx: usize,
        cursor_before: DocPos,
        mutate: impl FnOnce(&mut BlockAnnotations),
    ) -> bool {
        if block_idx >= self.block_count() {
            return false;
        }
        let blk = self.block(block_idx);
        let block_id = blk.transclusion_id.unwrap_or(blk.id);
        let hint = if blk.transclusion_id.is_some() {
            None
        } else {
            Some(block_idx)
        };
        self.mutate_block_annotations_by_id(block_id, hint, cursor_before, mutate)
    }

    /// Applies an undoable mutation to durable `block_id`'s [`BlockAnnotations`] without
    /// rebuilding `BlockSumTree` nodes or bumping layout `generation`. Returns `true` if
    /// the annotations changed.
    pub fn mutate_block_annotations_by_id(
        &mut self,
        block_id: u64,
        hint_idx: Option<usize>,
        cursor_before: DocPos,
        mutate: impl FnOnce(&mut BlockAnnotations),
    ) -> bool {
        let Some(block_idx) = self.block_index_by_id(block_id, hint_idx) else {
            return false;
        };
        let (block_id, block_idx) = if let Some(tid) = self.block(block_idx).transclusion_id
            && tid != block_id
        {
            let Some(head_idx) = self.block_index_by_id(tid, None) else {
                return false;
            };
            (tid, head_idx)
        } else {
            (block_id, block_idx)
        };
        let before = self.block_annotations_or_empty(block_id).clone();
        let mut after = before.clone();
        mutate(&mut after);
        if after == before {
            return false;
        }
        after.check_invariants();
        let cursor_before = self.clamp_pos(cursor_before);
        self.undo_cursor = None;
        self.redo_indices.clear();
        let prev_omitted = before.flags().contains(BlockFlags::OMITTED);
        let next_omitted = after.flags().contains(BlockFlags::OMITTED);
        self.set_stored_annotations(block_id, after);
        let is_materialized_child = self.block(block_idx).transclusion_id.is_some()
            && !matches!(self.block(block_idx).data, BlockData::Transclusion { .. });
        if prev_omitted != next_omitted && !is_materialized_child {
            self.sync_block_omitted_mirror(block_idx, next_omitted);
        }
        self.record_mutation(block_idx, 1, 1);
        self.undo_log.push(UndoRecord {
            op: BlockUndoOp::UpdateBlockAnnotations { block_id, before },
            cursor_before,
            cursor_after: cursor_before,
        });
        true
    }

    /// Sets `flag` bit(s) on `block_idx` as one undoable step. Returns `true` if state changed.
    pub fn set_block_flag(
        &mut self,
        block_idx: usize,
        flag: BlockFlags,
        cursor_before: DocPos,
    ) -> bool {
        self.mutate_block_annotations(block_idx, cursor_before, |ann| ann.set_flag(flag))
    }

    /// Clears `flag` bit(s) on `block_idx` (and strips/prunes matching comments) as one undoable step.
    pub fn clear_block_flag(
        &mut self,
        block_idx: usize,
        flag: BlockFlags,
        cursor_before: DocPos,
    ) -> bool {
        self.mutate_block_annotations(block_idx, cursor_before, |ann| ann.clear_flag(flag))
    }

    /// Toggles `flag` on `block_idx` as one undoable step, returning `true` if `flag` is now set.
    pub fn toggle_block_flag(
        &mut self,
        block_idx: usize,
        flag: BlockFlags,
        cursor_before: DocPos,
    ) -> bool {
        let mut now_set = false;
        let _ = self.mutate_block_annotations(block_idx, cursor_before, |ann| {
            now_set = ann.toggle_flag(flag);
        });
        now_set
    }

    /// Inserts or updates the comment tagged with `flags` on `block_idx` as one undoable step.
    pub fn upsert_block_comment(
        &mut self,
        block_idx: usize,
        flags: BlockFlags,
        text: impl Into<BlockText>,
        cursor_before: DocPos,
    ) -> bool {
        let body = text.into();
        self.mutate_block_annotations(block_idx, cursor_before, |ann| {
            ann.upsert_comment(flags, body);
        })
    }

    /// Appends a flag-tagged comment on `block_idx` as one undoable step.
    pub fn add_block_comment(
        &mut self,
        block_idx: usize,
        flags: BlockFlags,
        text: impl Into<BlockText>,
        cursor_before: DocPos,
    ) -> bool {
        self.push_block_comment(block_idx, BlockComment::new(flags, text), cursor_before)
    }

    /// Appends a full [`BlockComment`] turn (including optional author) on `block_idx` as
    /// one undoable step. Ignores empty/whitespace-only text without mutating the document.
    pub fn push_block_comment(
        &mut self,
        block_idx: usize,
        mut comment: BlockComment,
        cursor_before: DocPos,
    ) -> bool {
        if comment.flags.is_empty() || !comment.text.has_non_whitespace() {
            return false;
        }
        if block_idx < self.block_count()
            && comment.flags.contains(BlockFlags::ALT)
            && !self.block(block_idx).data.allows_internal_newlines()
        {
            let raw = comment.text.as_cow();
            if let Cow::Owned(clean) = collapse_line_breaks_to_space(&raw) {
                comment.text = BlockText::from(clean);
            }
        }
        self.mutate_block_annotations(block_idx, cursor_before, |ann| {
            ann.push_comment(comment);
        })
    }

    /// Updates comment `comment_idx`'s text on `block_idx` as one undoable step.
    pub fn update_block_comment(
        &mut self,
        block_idx: usize,
        comment_idx: usize,
        text: impl Into<BlockText>,
        cursor_before: DocPos,
    ) -> bool {
        let mut body = text.into();
        if block_idx < self.block_count()
            && !self.block(block_idx).data.allows_internal_newlines()
            && self
                .block_annotations_at(block_idx)
                .comments()
                .get(comment_idx)
                .is_some_and(|c| c.flags.contains(BlockFlags::ALT))
        {
            let raw = body.as_cow();
            if let Cow::Owned(clean) = collapse_line_breaks_to_space(&raw) {
                body = BlockText::from(clean);
            }
        }
        self.mutate_block_annotations(block_idx, cursor_before, |ann| {
            let _ = ann.update_comment_text(comment_idx, body);
        })
    }

    /// Updates both author and text of comment `comment_idx` on `block_idx` from `updated`
    /// as one undoable step (removing the turn when `updated.text` has only whitespace).
    pub fn replace_block_comment(
        &mut self,
        block_idx: usize,
        comment_idx: usize,
        mut updated: BlockComment,
        cursor_before: DocPos,
    ) -> bool {
        let is_alt = updated.flags.contains(BlockFlags::ALT)
            || (block_idx < self.block_count()
                && self
                    .block_annotations_at(block_idx)
                    .comments()
                    .get(comment_idx)
                    .is_some_and(|c| c.flags.contains(BlockFlags::ALT)));
        if block_idx < self.block_count()
            && is_alt
            && !self.block(block_idx).data.allows_internal_newlines()
        {
            let raw = updated.text.as_cow();
            if let Cow::Owned(clean) = collapse_line_breaks_to_space(&raw) {
                updated.text = BlockText::from(clean);
            }
        }
        self.mutate_block_annotations(block_idx, cursor_before, |ann| {
            let _ = ann.update_comment(comment_idx, updated.author.as_deref(), updated.text);
        })
    }

    /// Removes comment `comment_idx` from `block_idx` as one undoable step.
    pub fn remove_block_comment(
        &mut self,
        block_idx: usize,
        comment_idx: usize,
        cursor_before: DocPos,
    ) -> bool {
        self.mutate_block_annotations(block_idx, cursor_before, |ann| {
            let _ = ann.remove_comment(comment_idx);
        })
    }

    pub(super) fn set_stored_annotations(&mut self, block_id: u64, next: BlockAnnotations) {
        if next.is_empty() {
            if self.annotations.contains_key(&block_id) {
                Arc::make_mut(&mut self.annotations).remove(&block_id);
            }
        } else {
            Arc::make_mut(&mut self.annotations).insert(block_id, next);
        }
    }
}
