use super::block_text::BlockText;
use super::markdown_blocks::{is_gfm_separator_row, split_pipe_row};
use super::md_escape::{
    bullet_looks_like_thematic_break, canonicalize_block_data, check_block_data_invariants,
    collapse_line_breaks_to_space, escape_image_alt, min_backtick_fence_len,
    parse_escaped_image_markdown, write_escaped_quote_markdown, write_escaped_table_cell,
    write_escaped_text_markdown,
};
use super::metadata::{DOCUMENT_METADATA_HEIGHT_PX, DocumentMetadata, write_yaml_frontmatter};
use super::script::ScriptElementKind;
use super::text_utils::{count_words_str, estimate_block_height_px};
use ropey::Rope;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::fmt::Write as _;
use std::ops::Range;

/// Default logical line height (pixels) used to estimate heading heights.
const ESTIMATED_HEADING_LINE_HEIGHT_PX: f32 = 29.0;

macro_rules! match_primary_block_text {
    ($this:expr) => {
        match $this {
            Self::Text { text }
            | Self::Heading { text, .. }
            | Self::BulletItem { text }
            | Self::NumberedItem { text }
            | Self::Quote { text }
            | Self::Callout { text, .. }
            | Self::BibliographyEntry { text, .. }
            | Self::Script { text, .. } => Some(text),
            Self::Code { code, .. } => Some(code),
            Self::Latex { tex } => Some(tex),
            Self::Image { .. }
            | Self::Video { .. }
            | Self::Transclusion { .. }
            | Self::Table { .. }
            | Self::Divider
            | Self::DocumentMetadata(_) => None,
        }
    };
}

/// GitHub Flavored Markdown (GFM) alert/callout variant (`> [!NOTE]` .. `> [!CAUTION]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CalloutKind {
    Note,
    Tip,
    Important,
    Warning,
    Caution,
}

impl CalloutKind {
    pub const ALL: [Self; 5] = [
        Self::Note,
        Self::Tip,
        Self::Important,
        Self::Warning,
        Self::Caution,
    ];

    /// Parses a GFM callout keyword (case-insensitive `NOTE`, `TIP`, `IMPORTANT`, `WARNING`, `CAUTION`).
    pub fn from_gfm_tag(tag: &str) -> Option<Self> {
        if tag.eq_ignore_ascii_case("note") {
            Some(Self::Note)
        } else if tag.eq_ignore_ascii_case("tip") {
            Some(Self::Tip)
        } else if tag.eq_ignore_ascii_case("important") {
            Some(Self::Important)
        } else if tag.eq_ignore_ascii_case("warning") {
            Some(Self::Warning)
        } else if tag.eq_ignore_ascii_case("caution") {
            Some(Self::Caution)
        } else {
            None
        }
    }

    pub const fn gfm_tag(self) -> &'static str {
        match self {
            Self::Note => "NOTE",
            Self::Tip => "TIP",
            Self::Important => "IMPORTANT",
            Self::Warning => "WARNING",
            Self::Caution => "CAUTION",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Note => "Note",
            Self::Tip => "Tip",
            Self::Important => "Important",
            Self::Warning => "Warning",
            Self::Caution => "Caution",
        }
    }

    pub const fn block_type(self) -> BlockType {
        match self {
            Self::Note => BlockType::CalloutNote,
            Self::Tip => BlockType::CalloutTip,
            Self::Important => BlockType::CalloutImportant,
            Self::Warning => BlockType::CalloutWarning,
            Self::Caution => BlockType::CalloutCaution,
        }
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
    CalloutNote,
    CalloutTip,
    CalloutImportant,
    CalloutWarning,
    CalloutCaution,
    Code,
    Latex,
    Image,
    Video,
    Transclusion,
    Table,
    Divider,
    DocumentMetadata,
    BibliographyEntry,
    SceneHeading,
    Action,
    Character,
    Parenthetical,
    Dialogue,
    Transition,
    Shot,
}

impl BlockType {
    /// Returns the `CalloutKind` when this block type is one of the 5 GFM callouts.
    pub const fn callout_kind(self) -> Option<CalloutKind> {
        match self {
            Self::CalloutNote => Some(CalloutKind::Note),
            Self::CalloutTip => Some(CalloutKind::Tip),
            Self::CalloutImportant => Some(CalloutKind::Important),
            Self::CalloutWarning => Some(CalloutKind::Warning),
            Self::CalloutCaution => Some(CalloutKind::Caution),
            _ => None,
        }
    }

    /// Returns the `ScriptElementKind` when this block type is one of the 7 screenplay kinds.
    pub const fn script_kind(self) -> Option<ScriptElementKind> {
        match self {
            Self::SceneHeading => Some(ScriptElementKind::SceneHeading),
            Self::Action => Some(ScriptElementKind::Action),
            Self::Character => Some(ScriptElementKind::Character),
            Self::Parenthetical => Some(ScriptElementKind::Parenthetical),
            Self::Dialogue => Some(ScriptElementKind::Dialogue),
            Self::Transition => Some(ScriptElementKind::Transition),
            Self::Shot => Some(ScriptElementKind::Shot),
            _ => None,
        }
    }

    /// Block types presented in the hover `+` inserter menu.
    pub fn insertable_all() -> &'static [Self] {
        &[
            Self::Text,
            Self::Heading1,
            Self::Heading2,
            Self::Heading3,
            Self::Heading4,
            Self::Heading5,
            Self::Heading6,
            Self::BulletItem,
            Self::NumberedItem,
            Self::Quote,
            Self::Code,
            Self::Latex,
            Self::Table,
            Self::Image,
            Self::Video,
            Self::Transclusion,
            Self::Divider,
            Self::DocumentMetadata,
            Self::CalloutNote,
            Self::CalloutTip,
            Self::CalloutImportant,
            Self::CalloutWarning,
            Self::CalloutCaution,
            Self::SceneHeading,
            Self::Action,
            Self::Character,
            Self::Parenthetical,
            Self::Dialogue,
            Self::Transition,
            Self::Shot,
        ]
    }

    /// Block types presented in the gripper "Turn into" menu.
    pub fn convertible_all() -> &'static [Self] {
        const ALL: [BlockType; 25] = [
            BlockType::Text,
            BlockType::Heading1,
            BlockType::Heading2,
            BlockType::Heading3,
            BlockType::Heading4,
            BlockType::Heading5,
            BlockType::Heading6,
            BlockType::BulletItem,
            BlockType::NumberedItem,
            BlockType::Quote,
            BlockType::Code,
            BlockType::Latex,
            BlockType::Divider,
            BlockType::CalloutNote,
            BlockType::CalloutTip,
            BlockType::CalloutImportant,
            BlockType::CalloutWarning,
            BlockType::CalloutCaution,
            BlockType::SceneHeading,
            BlockType::Action,
            BlockType::Character,
            BlockType::Parenthetical,
            BlockType::Dialogue,
            BlockType::Transition,
            BlockType::Shot,
        ];
        &ALL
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
            Self::CalloutNote => "Note Callout",
            Self::CalloutTip => "Tip Callout",
            Self::CalloutImportant => "Important Callout",
            Self::CalloutWarning => "Warning Callout",
            Self::CalloutCaution => "Caution Callout",
            Self::Code => "Code Block",
            Self::Latex => "LaTeX Math",
            Self::Image => "Image",
            Self::Video => "Video",
            Self::Transclusion => "Transclusion",
            Self::Table => "Table",
            Self::Divider => "Divider",
            Self::DocumentMetadata => "Metadata",
            Self::BibliographyEntry => "Bibliography Entry",
            Self::SceneHeading => "Scene Heading",
            Self::Action => "Action",
            Self::Character => "Character",
            Self::Parenthetical => "Parenthetical",
            Self::Dialogue => "Dialogue",
            Self::Transition => "Transition",
            Self::Shot => "Shot",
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
            Self::CalloutNote => "NOTE",
            Self::CalloutTip => "TIP",
            Self::CalloutImportant => "IMP",
            Self::CalloutWarning => "WARN",
            Self::CalloutCaution => "CAUT",
            Self::Code => "</>",
            Self::Latex => "∑",
            Self::Image => "IMG",
            Self::Video => "VID",
            Self::Transclusion => "DOC",
            Self::Table => "TBL",
            Self::Divider => "—",
            Self::DocumentMetadata => "META",
            Self::BibliographyEntry => "BIB",
            Self::SceneHeading => "SH",
            Self::Action => "ACT",
            Self::Character => "CHR",
            Self::Parenthetical => "PAR",
            Self::Dialogue => "DLG",
            Self::Transition => "TRN",
            Self::Shot => "SHT",
        }
    }

    /// Creates a clean empty/default `BlockData` for this type.
    pub fn default_data(self) -> BlockData {
        match self {
            Self::Text => BlockData::Text {
                text: BlockText::new(),
            },
            Self::Heading1 => BlockData::Heading {
                level: 1,
                text: BlockText::new(),
            },
            Self::Heading2 => BlockData::Heading {
                level: 2,
                text: BlockText::new(),
            },
            Self::Heading3 => BlockData::Heading {
                level: 3,
                text: BlockText::new(),
            },
            Self::Heading4 => BlockData::Heading {
                level: 4,
                text: BlockText::new(),
            },
            Self::Heading5 => BlockData::Heading {
                level: 5,
                text: BlockText::new(),
            },
            Self::Heading6 => BlockData::Heading {
                level: 6,
                text: BlockText::new(),
            },
            Self::BulletItem => BlockData::BulletItem {
                text: BlockText::new(),
            },
            Self::NumberedItem => BlockData::NumberedItem {
                text: BlockText::new(),
            },
            Self::Quote => BlockData::Quote {
                text: BlockText::new(),
            },
            Self::CalloutNote => BlockData::Callout {
                kind: CalloutKind::Note,
                text: BlockText::new(),
            },
            Self::CalloutTip => BlockData::Callout {
                kind: CalloutKind::Tip,
                text: BlockText::new(),
            },
            Self::CalloutImportant => BlockData::Callout {
                kind: CalloutKind::Important,
                text: BlockText::new(),
            },
            Self::CalloutWarning => BlockData::Callout {
                kind: CalloutKind::Warning,
                text: BlockText::new(),
            },
            Self::CalloutCaution => BlockData::Callout {
                kind: CalloutKind::Caution,
                text: BlockText::new(),
            },
            Self::Code => BlockData::Code {
                language: String::new(),
                code: BlockText::new(),
            },
            Self::Latex => BlockData::Latex {
                tex: BlockText::new(),
            },
            Self::Image => BlockData::Image {
                alt: "Caption".to_owned(),
                path: String::new(),
                raw_edit: None,
            },
            Self::Video => BlockData::Video {
                caption: "Video".to_owned(),
                path: "video.mp4".to_owned(),
                raw_edit: None,
            },
            Self::Transclusion => BlockData::Transclusion {
                target: String::new(),
            },
            Self::Table => BlockData::Table {
                headers: vec!["Column 1".to_owned(), "Column 2".to_owned()],
                rows: vec![vec![String::new(), String::new()]],
                raw_edit: None,
            },
            Self::Divider => BlockData::Divider,
            Self::DocumentMetadata => BlockData::DocumentMetadata(Box::default()),
            Self::BibliographyEntry => BlockData::BibliographyEntry {
                cite_key: String::new(),
                text: BlockText::new(),
            },
            Self::SceneHeading
            | Self::Action
            | Self::Character
            | Self::Parenthetical
            | Self::Dialogue
            | Self::Transition
            | Self::Shot => BlockData::Script {
                kind: self.script_kind().expect("script kind"),
                text: BlockText::new(),
                dual: false,
            },
        }
    }
}

/// Typed content owned by a single block in the vertical document list.
///
/// All text-bearing variants store a persistent `BlockText` (compact `Arc<str>` up to 2 KiB,
/// automatic `ropey::Rope` promotion above) so normal blocks stay compact, giant blocks keep
/// O(log N_block) edits, and `Arc::make_mut` metadata updates never copy text bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BlockData {
    Text {
        text: BlockText,
    },
    Heading {
        level: u8,
        text: BlockText,
    },
    BulletItem {
        text: BlockText,
    },
    NumberedItem {
        text: BlockText,
    },
    Quote {
        text: BlockText,
    },
    Callout {
        kind: CalloutKind,
        text: BlockText,
    },
    Code {
        #[serde(default)]
        language: String,
        code: BlockText,
    },
    Latex {
        tex: BlockText,
    },
    Image {
        #[serde(default)]
        alt: String,
        #[serde(default)]
        path: String,
        #[serde(skip)]
        raw_edit: Option<BlockText>,
    },
    Video {
        #[serde(default)]
        caption: String,
        #[serde(default)]
        path: String,
        #[serde(skip)]
        raw_edit: Option<BlockText>,
    },
    Transclusion {
        #[serde(default)]
        target: String,
    },
    Table {
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
        #[serde(skip)]
        raw_edit: Option<BlockText>,
    },
    Divider,
    DocumentMetadata(Box<DocumentMetadata>),
    BibliographyEntry {
        #[serde(default)]
        cite_key: String,
        #[serde(default)]
        text: BlockText,
    },
    Script {
        kind: ScriptElementKind,
        text: BlockText,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        dual: bool,
    },
}

impl BlockData {
    pub fn text(s: impl AsRef<str>) -> Self {
        Self::Text {
            text: BlockText::from_str_slice(s.as_ref()),
        }
    }

    pub fn heading(level: u8, s: impl AsRef<str>) -> Self {
        Self::Heading {
            level: level.clamp(1, 6),
            text: BlockText::from_str_slice(s.as_ref()),
        }
    }

    pub fn bullet_item(s: impl AsRef<str>) -> Self {
        Self::BulletItem {
            text: BlockText::from_str_slice(s.as_ref()),
        }
    }

    pub fn numbered_item(s: impl AsRef<str>) -> Self {
        Self::NumberedItem {
            text: BlockText::from_str_slice(s.as_ref()),
        }
    }

    pub fn quote(s: impl AsRef<str>) -> Self {
        Self::Quote {
            text: BlockText::from_str_slice(s.as_ref()),
        }
    }

    pub fn callout(kind: CalloutKind, s: impl AsRef<str>) -> Self {
        Self::Callout {
            kind,
            text: BlockText::from_str_slice(s.as_ref()),
        }
    }

    pub fn code(language: impl Into<String>, s: impl AsRef<str>) -> Self {
        Self::Code {
            language: language.into(),
            code: BlockText::from_str_slice(s.as_ref()),
        }
    }

    pub fn latex(s: impl AsRef<str>) -> Self {
        Self::Latex {
            tex: BlockText::from_str_slice(s.as_ref()),
        }
    }

    pub fn transclusion(target: impl Into<String>) -> Self {
        Self::Transclusion {
            target: target.into(),
        }
    }

    pub fn document_metadata(meta: DocumentMetadata) -> Self {
        Self::DocumentMetadata(Box::new(meta))
    }

    pub fn bibliography_entry(cite_key: impl Into<String>, text: impl AsRef<str>) -> Self {
        Self::BibliographyEntry {
            cite_key: cite_key.into(),
            text: BlockText::from_str_slice(text.as_ref()),
        }
    }

    pub fn script(kind: ScriptElementKind, s: impl AsRef<str>) -> Self {
        Self::Script {
            kind,
            text: BlockText::from_str_slice(s.as_ref()),
            dual: false,
        }
    }

    pub fn script_dual_character(s: impl AsRef<str>) -> Self {
        Self::Script {
            kind: ScriptElementKind::Character,
            text: BlockText::from_str_slice(s.as_ref()),
            dual: true,
        }
    }

    pub const fn is_script(&self) -> bool {
        matches!(self, Self::Script { .. })
    }

    pub const fn script_kind(&self) -> Option<ScriptElementKind> {
        match self {
            Self::Script { kind, .. } => Some(*kind),
            _ => None,
        }
    }

    pub const fn is_dual_character(&self) -> bool {
        matches!(
            self,
            Self::Script {
                kind: ScriptElementKind::Character,
                dual: true,
                ..
            }
        )
    }

    pub fn is_text_bearing(&self) -> bool {
        self.primary_block_text().is_some()
    }

    pub fn canonicalize(&mut self) {
        canonicalize_block_data(self);
    }

    pub fn check_invariants(&self) {
        check_block_data_invariants(self);
    }

    pub fn sanitize_script_dual(&mut self) {
        if let Self::Script { kind, dual, .. } = self
            && *kind != ScriptElementKind::Character
        {
            *dual = false;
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
            Self::Callout { kind, .. } => kind.block_type(),
            Self::Code { .. } => BlockType::Code,
            Self::Latex { .. } => BlockType::Latex,
            Self::Image { .. } => BlockType::Image,
            Self::Video { .. } => BlockType::Video,
            Self::Transclusion { .. } => BlockType::Transclusion,
            Self::Table { .. } => BlockType::Table,
            Self::Divider => BlockType::Divider,
            Self::DocumentMetadata(_) => BlockType::DocumentMetadata,
            Self::BibliographyEntry { .. } => BlockType::BibliographyEntry,
            Self::Script { kind, .. } => kind.block_type(),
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
                | Self::Callout { .. }
                | Self::Script { .. }
        )
    }

    pub fn allows_internal_newlines(&self) -> bool {
        matches!(
            self,
            Self::Code { .. } | Self::Latex { .. } | Self::Table { .. }
        )
    }

    pub(super) fn primary_block_text(&self) -> Option<&BlockText> {
        match_primary_block_text!(self)
    }

    pub(super) fn primary_block_text_mut(&mut self) -> Option<&mut BlockText> {
        match_primary_block_text!(self)
    }

    /// Returns whether this block counts as a non-empty content block for status-bar stats.
    pub fn is_non_empty(&self) -> bool {
        match self {
            Self::Divider | Self::DocumentMetadata(_) | Self::Transclusion { .. } => true,
            Self::Table { headers, rows, .. } => !headers.is_empty() || !rows.is_empty(),
            Self::Image { path, alt, .. } => !path.is_empty() || !alt.is_empty(),
            Self::Video { path, caption, .. } => !path.is_empty() || !caption.is_empty(),
            _ => self
                .primary_block_text()
                .is_some_and(BlockText::has_non_whitespace),
        }
    }

    /// Borrows the persistent `BlockText` directly in O(1) for text-bearing blocks.
    pub fn editable_block_text(&self) -> Cow<'_, BlockText> {
        if let Some(bt) = self.primary_block_text() {
            return Cow::Borrowed(bt);
        }
        match self {
            Self::Image {
                alt,
                path,
                raw_edit,
            } => raw_edit.as_ref().map_or_else(
                || Cow::Owned(BlockText::from(format_image_markdown(alt, path))),
                Cow::Borrowed,
            ),
            Self::Video {
                caption,
                path,
                raw_edit,
            } => raw_edit.as_ref().map_or_else(
                || Cow::Owned(BlockText::from(super::video_md::format_video_markdown(
                    caption, path,
                ))),
                Cow::Borrowed,
            ),
            Self::Transclusion { target } => Cow::Owned(BlockText::from(
                super::transclusion::format_transclusion_markdown(target),
            )),
            Self::Table {
                headers,
                rows,
                raw_edit,
            } => raw_edit.as_ref().map_or_else(
                || Cow::Owned(BlockText::from(format_table_editable(headers, rows))),
                Cow::Borrowed,
            ),
            _ => Cow::Owned(BlockText::new()),
        }
    }

    /// Borrows or constructs a `Rope` view of the editable text (O(1) for promoted blocks).
    pub fn editable_rope(&self) -> Cow<'_, Rope> {
        if let Some(bt) = self.primary_block_text() {
            return bt.to_rope_cow();
        }
        match self {
            Self::Image {
                alt,
                path,
                raw_edit,
            } => raw_edit.as_ref().map_or_else(
                || Cow::Owned(Rope::from_str(&format_image_markdown(alt, path))),
                BlockText::to_rope_cow,
            ),
            Self::Video {
                caption,
                path,
                raw_edit,
            } => raw_edit.as_ref().map_or_else(
                || {
                    Cow::Owned(Rope::from_str(&super::video_md::format_video_markdown(
                        caption, path,
                    )))
                },
                BlockText::to_rope_cow,
            ),
            Self::Transclusion { target } => Cow::Owned(Rope::from_str(
                &super::transclusion::format_transclusion_markdown(target),
            )),
            Self::Table {
                headers,
                rows,
                raw_edit,
            } => raw_edit.as_ref().map_or_else(
                || Cow::Owned(Rope::from_str(&format_table_editable(headers, rows))),
                BlockText::to_rope_cow,
            ),
            _ => Cow::Owned(Rope::new()),
        }
    }

    /// Returns a `&str` borrow in O(1) when stored contiguously, or allocates if split across rope chunks.
    pub fn editable_text(&self) -> Cow<'_, str> {
        if let Some(bt) = self.primary_block_text() {
            return bt.as_cow();
        }
        match self {
            Self::Image {
                alt,
                path,
                raw_edit,
            } => raw_edit.as_ref().map_or_else(
                || Cow::Owned(format_image_markdown(alt, path)),
                BlockText::as_cow,
            ),
            Self::Video {
                caption,
                path,
                raw_edit,
            } => raw_edit.as_ref().map_or_else(
                || Cow::Owned(super::video_md::format_video_markdown(caption, path)),
                BlockText::as_cow,
            ),
            Self::Transclusion { target } => Cow::Owned(
                super::transclusion::format_transclusion_markdown(target),
            ),
            Self::Table {
                headers,
                rows,
                raw_edit,
            } => raw_edit.as_ref().map_or_else(
                || Cow::Owned(format_table_editable(headers, rows)),
                BlockText::as_cow,
            ),
            _ => Cow::Borrowed(""),
        }
    }

    /// Floors `byte_idx` to a valid UTF-8 char boundary inside this block's editable text.
    pub fn floor_char_boundary(&self, byte_idx: usize) -> usize {
        self.editable_block_text().floor_char_boundary(byte_idx)
    }

    /// Zero-allocation check for whether this block's editable text contains `"[@"`.
    pub fn contains_citation_start(&self) -> bool {
        if matches!(self, Self::Transclusion { .. }) {
            return false;
        }
        if let Some(bt) = self.primary_block_text() {
            return bt.contains_citation_start();
        }
        self.editable_text().contains("[@")
    }

    /// Zero-allocation check for whether this block's editable text contains `"[["`.
    pub fn contains_entity_tag_start(&self) -> bool {
        if !self.supports_inline_markdown() {
            return false;
        }
        self.primary_block_text()
            .is_some_and(BlockText::contains_entity_tag_start)
    }

    /// O(1) UTF-8 byte length of the editable text.
    pub fn editable_len(&self) -> usize {
        if let Some(bt) = self.primary_block_text() {
            return bt.len_bytes();
        }
        match self {
            Self::Image {
                alt,
                path,
                raw_edit,
            } => raw_edit.as_ref().map_or_else(
                || escape_image_alt(alt).len() + path.len() + 5,
                BlockText::len_bytes,
            ),
            Self::Video {
                caption,
                path,
                raw_edit,
            } => raw_edit.as_ref().map_or_else(
                || super::video_md::format_video_markdown(caption, path).len(),
                BlockText::len_bytes,
            ),
            Self::Transclusion { target } => target.len() + 5,
            Self::Table {
                headers,
                rows,
                raw_edit,
            } => raw_edit.as_ref().map_or_else(
                || format_table_editable(headers, rows).len(),
                BlockText::len_bytes,
            ),
            _ => 0,
        }
    }

    /// Replaces `byte_range` on the inner `BlockText` and returns `(removed_text, exact_word_delta)`
    /// without rescanning the block.
    pub fn replace_editable_range_incremental(
        &mut self,
        byte_range: Range<usize>,
        replacement: &str,
    ) -> (String, Option<isize>) {
        if let Some(bt) = self.primary_block_text_mut() {
            let (rem, delta) = bt.replace_range_incremental(byte_range, replacement);
            return (rem, Some(delta));
        }
        match self {
            Self::Image {
                alt,
                path,
                raw_edit,
            } => {
                let buf = raw_edit
                    .get_or_insert_with(|| BlockText::from(format_image_markdown(alt, path)));
                let (rem, _) = buf.replace_range_incremental(byte_range, replacement);
                let s = buf.as_cow();
                if let Some((new_alt, new_path)) = parse_image_markdown(&s) {
                    let clean_alt = collapse_line_breaks_to_space(&new_alt);
                    let clean_path = collapse_line_breaks_to_space(&new_path);
                    if !super::video_md::is_video_path(&clean_path) {
                        *alt = clean_alt.into_owned();
                        *path = clean_path.into_owned();
                    }
                }
                (rem, None)
            }
            Self::Video {
                caption,
                path,
                raw_edit,
            } => {
                let buf = raw_edit.get_or_insert_with(|| {
                    BlockText::from(super::video_md::format_video_markdown(caption, path))
                });
                let (rem, _) = buf.replace_range_incremental(byte_range, replacement);
                let s = buf.as_cow();
                if let Some((new_cap, new_path)) = super::video_md::parse_video_markdown(&s) {
                    *caption = collapse_line_breaks_to_space(&new_cap).into_owned();
                    *path = collapse_line_breaks_to_space(&new_path).into_owned();
                }
                (rem, None)
            }
            Self::Table {
                headers,
                rows,
                raw_edit,
            } => {
                let buf = raw_edit
                    .get_or_insert_with(|| BlockText::from(format_table_editable(headers, rows)));
                let (rem, _) = buf.replace_range_incremental(byte_range, replacement);
                let s = buf.as_cow();
                if let Some((new_h, new_r)) = parse_table_editable(&s) {
                    *headers = new_h;
                    *rows = new_r;
                }
                (rem, None)
            }
            _ => (String::new(), Some(0)),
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
            Self::Video {
                caption,
                path,
                raw_edit,
            } => {
                if let Some(raw) = raw_edit.take() {
                    let s = raw.to_string();
                    if let Some((new_cap, new_path)) = super::video_md::parse_video_markdown(&s) {
                        *caption = new_cap;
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
        self.canonicalize();
    }

    /// Converts this block to `target` in O(1) by sharing the persistent inner `BlockText`.
    pub fn converted_to(&self, target: BlockType) -> Self {
        let text = self.editable_block_text().into_owned();
        make_block_with_text(target, self, text)
    }

    pub fn count_words(&self) -> usize {
        match self {
            Self::Divider | Self::DocumentMetadata(_) | Self::Transclusion { .. } => 0,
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
            | Self::Quote { text }
            | Self::Callout { text, .. } => text.count_words(),
            Self::Code { code, .. } => code.count_words(),
            Self::Latex { tex } => tex.count_words(),
            Self::BibliographyEntry { text, .. } | Self::Script { text, .. } => text.count_words(),
            Self::Image { .. } | Self::Video { .. } => count_words_str(&self.editable_text()),
        }
    }

    /// Appends clean portable Markdown for this block directly into `out` without allocating a
    /// temporary `String` per block.
    pub fn write_markdown(&self, numbered_ordinal: usize, out: &mut String) {
        match self {
            Self::Text { text } => {
                let cow = text.as_cow();
                write_escaped_text_markdown(&cow, out);
            }
            Self::BibliographyEntry { cite_key, text } => {
                super::script_md::write_bib_block_markdown(cite_key, text, out);
            }
            Self::Heading { level, text } => {
                for _ in 0..(*level).clamp(1, 6) {
                    out.push('#');
                }
                out.push(' ');
                text.write_to(out);
            }
            Self::BulletItem { text } => {
                let cow = text.as_cow();
                if bullet_looks_like_thematic_break(&cow) {
                    out.push_str("+ ");
                } else {
                    out.push_str("- ");
                }
                out.push_str(&cow);
            }
            Self::NumberedItem { text } => {
                let _ = write!(out, "{numbered_ordinal}. ");
                text.write_to(out);
            }
            Self::Quote { text } => {
                let cow = text.as_cow();
                write_escaped_quote_markdown(&cow, out);
            }
            Self::Callout { kind, text } => {
                out.push_str("> [!");
                out.push_str(kind.gfm_tag());
                out.push(']');
                let cow = text.as_cow();
                if !cow.is_empty() {
                    out.push_str("\n> ");
                    out.push_str(&cow);
                }
            }
            Self::Code { language, code } => {
                let cow = code.as_cow();
                let fence_len = min_backtick_fence_len(&cow);
                for _ in 0..fence_len {
                    out.push('`');
                }
                out.push_str(language);
                out.push('\n');
                if !cow.is_empty() {
                    out.push_str(&cow);
                    out.push('\n');
                }
                for _ in 0..fence_len {
                    out.push('`');
                }
            }
            Self::Latex { tex } => {
                let cow = tex.as_cow();
                if cow.is_empty() {
                    out.push_str("$$\n$$");
                } else if cow.contains('\n') || cow.trim() != cow.as_ref() || cow.contains("$$") {
                    out.push_str("$$\n");
                    out.push_str(&cow);
                    out.push_str("\n$$");
                } else {
                    out.push_str("$$");
                    out.push_str(&cow);
                    out.push_str("$$");
                }
            }
            Self::Image { alt, path, .. } => {
                out.push_str("![");
                out.push_str(&escape_image_alt(alt));
                out.push_str("](");
                out.push_str(path);
                out.push(')');
            }
            Self::Video { caption, path, .. } => {
                out.push_str(&super::video_md::format_video_markdown(caption, path));
            }
            Self::Transclusion { target } => {
                out.push_str(&super::transclusion::format_transclusion_markdown(target));
            }
            Self::Table { headers, rows, .. } => write_table_markdown(headers, rows, out),
            Self::Divider => out.push_str("---"),
            Self::DocumentMetadata(meta) => write_yaml_frontmatter(meta, out),
            Self::Script { kind, text, dual } => {
                super::script_md::write_script_block_markdown(*kind, text, *dual, out);
            }
        }
    }

    pub fn to_markdown(&self, numbered_ordinal: usize) -> String {
        let mut out = String::with_capacity(self.editable_len().saturating_add(16));
        self.write_markdown(numbered_ordinal, &mut out);
        out
    }

    pub fn estimate_height_px(&self) -> f32 {
        match self {
            Self::Divider => 28.0,
            Self::DocumentMetadata(_) => DOCUMENT_METADATA_HEIGHT_PX,
            Self::Latex { tex } => {
                let lines = tex.len_lines().max(1) as f32;
                (lines * 28.0 + 36.0).max(56.0)
            }
            Self::Image { .. } => 140.0,
            Self::Video { .. } => 220.0,
            Self::Transclusion { .. } => 80.0,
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
                lines * ESTIMATED_HEADING_LINE_HEIGHT_PX * scale + 28.0
            }
            Self::Callout { text, .. } => estimate_block_height_px(text.len_bytes()) + 48.0,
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
    pub height_state: HeightState,
    pub generation: u64,
    pub omitted: bool,
    /// When `Some(tid)`, this block belongs to the materialized transclusion slot `tid`.
    /// `None` means a normal block owned directly by this document.
    pub transclusion_id: Option<u64>,
}

impl Block {
    pub fn height(&self) -> f32 {
        self.height_state.pixels()
    }
}

pub(super) fn make_block_with_text(
    target: BlockType,
    existing: &BlockData,
    text: BlockText,
) -> BlockData {
    let mut data = match target {
        BlockType::Text => BlockData::Text { text },
        BlockType::Heading1 => BlockData::Heading { level: 1, text },
        BlockType::Heading2 => BlockData::Heading { level: 2, text },
        BlockType::Heading3 => BlockData::Heading { level: 3, text },
        BlockType::Heading4 => BlockData::Heading { level: 4, text },
        BlockType::Heading5 => BlockData::Heading { level: 5, text },
        BlockType::Heading6 => BlockData::Heading { level: 6, text },
        BlockType::BulletItem => BlockData::BulletItem { text },
        BlockType::NumberedItem => BlockData::NumberedItem { text },
        BlockType::Quote => BlockData::Quote { text },
        BlockType::CalloutNote => BlockData::Callout {
            kind: CalloutKind::Note,
            text,
        },
        BlockType::CalloutTip => BlockData::Callout {
            kind: CalloutKind::Tip,
            text,
        },
        BlockType::CalloutImportant => BlockData::Callout {
            kind: CalloutKind::Important,
            text,
        },
        BlockType::CalloutWarning => BlockData::Callout {
            kind: CalloutKind::Warning,
            text,
        },
        BlockType::CalloutCaution => BlockData::Callout {
            kind: CalloutKind::Caution,
            text,
        },
        BlockType::Code => BlockData::Code {
            language: match existing {
                BlockData::Code { language, .. } => language.clone(),
                _ => String::new(),
            },
            code: text,
        },
        BlockType::Latex => BlockData::Latex { tex: text },
        BlockType::Image => {
            let s = text.to_string();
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
        BlockType::Video => {
            let s = text.to_string();
            if let Some((caption, path)) = super::video_md::parse_video_markdown(&s) {
                BlockData::Video {
                    caption,
                    path,
                    raw_edit: None,
                }
            } else {
                let fallback_path = match existing {
                    BlockData::Video { path, .. } if !path.trim().is_empty() => path.clone(),
                    _ => "video.mp4".to_owned(),
                };
                BlockData::Video {
                    caption: if s.is_empty() {
                        "Video".to_owned()
                    } else {
                        s
                    },
                    path: fallback_path,
                    raw_edit: None,
                }
            }
        }
        BlockType::Transclusion => {
            let s = text.to_string();
            let target = super::transclusion::parse_transclusion_markdown(&s).unwrap_or(s);
            BlockData::Transclusion { target }
        }
        BlockType::Table => {
            let s = text.to_string();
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
        BlockType::DocumentMetadata => match existing {
            BlockData::DocumentMetadata(meta) => BlockData::DocumentMetadata(meta.clone()),
            _ => BlockData::DocumentMetadata(Box::default()),
        },
        BlockType::BibliographyEntry => BlockData::BibliographyEntry {
            cite_key: match existing {
                BlockData::BibliographyEntry { cite_key, .. } => cite_key.clone(),
                _ => String::new(),
            },
            text,
        },
        BlockType::SceneHeading
        | BlockType::Action
        | BlockType::Character
        | BlockType::Parenthetical
        | BlockType::Dialogue
        | BlockType::Transition
        | BlockType::Shot => BlockData::Script {
            kind: target.script_kind().expect("script kind"),
            text,
            dual: matches!(
                (existing, target),
                (
                    BlockData::Script {
                        kind: ScriptElementKind::Character,
                        dual: true,
                        ..
                    },
                    BlockType::Character
                )
            ),
        },
    };
    data.canonicalize();
    data
}

fn format_image_markdown(alt: &str, path: &str) -> String {
    format!("![{}]({path})", escape_image_alt(alt))
}

fn format_table_editable(headers: &[String], rows: &[Vec<String>]) -> String {
    let mut out = String::new();
    write_pipe_row(headers, &mut out);
    for row in rows {
        out.push('\n');
        write_pipe_row(row, &mut out);
    }
    out
}

fn write_table_markdown(headers: &[String], rows: &[Vec<String>], out: &mut String) {
    write_pipe_row(headers, out);
    out.push_str("\n| ");
    let cols = headers.len().max(1);
    for col in 0..cols {
        if col > 0 {
            out.push_str(" | ");
        }
        out.push_str("---");
    }
    out.push_str(" |");
    for row in rows {
        out.push('\n');
        write_pipe_row(row, out);
    }
}

fn write_pipe_row(cells: &[String], out: &mut String) {
    out.push_str("| ");
    for (idx, cell) in cells.iter().enumerate() {
        if idx > 0 {
            out.push_str(" | ");
        }
        write_escaped_table_cell(cell, out);
    }
    out.push_str(" |");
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

pub(super) fn parse_image_markdown(raw: &str) -> Option<(String, String)> {
    parse_escaped_image_markdown(raw)
}
