//! Unified authoritative naive `ReferenceUiModel` for Layer 1 stateful PBT.
//!
//! Owns durable domain, workspace, and persisted state (`Vec<ModelBlock>`, recursive
//! `ModelLayout`, `BTreeMap`, `HashSet`, `ModelSearchState`) without mirroring ephemeral UI
//! microstate (selection, autocomplete flags, `preview_override`, modals, or kill-yank chains).

use crate::actions::SimDropZone;
use crate::fixtures::WELCOME_BLOCKS;
use crate::search_model::ModelSearchState;
use folio_cite::{
    BibliographyPlacement, BookmarkCitation, CitationStyle, LibraryFilter, MetadataUpdate,
    normalize_domain,
};
use folio_core::{
    AUTOSAVE_FLUSH_DELAY_MS, AUTOSAVE_IO_BUDGET_MS, BlockAnnotations, BlockComment, BlockFlags,
    BlockText, BlockType, DocPos, DocumentMetadata, KeymapMode, PublishedPostLink,
    SubstackDraftLink, TabSaveState,
};
use folio_integrations::atproto::PublicationFormat;
use folio_integrations::substack::SubstackPublication;
use folio_spell::normalize_word_entry;
use folio_ui::app::{
    LeftDrawer, RightDrawer, SearchPanelMode, SessionTarget, SessionTargetKind, TimerMode,
    TimerRunState,
};
use folio_ui::settings::{AppSettings, DocumentCitationSettings};
use folio_ui::{
    FocusDimmingMode, PaletteCommandId, PaletteUsageEntry, PaneRect, PanelTarget, SplitAxis,
    SystemAppearance,
};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ops::Range;
use std::path::PathBuf;

pub const INITIAL_MODEL_CLOCK_MS: u64 = 0;

#[derive(Debug, Clone)]
pub struct DiskFileContent {
    pub blocks: Vec<ModelBlock>,
    pub content_rev: u64,
    pub disk_sha256: String,
}

pub type DiskFileMap = BTreeMap<PathBuf, DiskFileContent>;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum AutosaveModelKey {
    Path(PathBuf),
    Untitled(String),
}

impl AutosaveModelKey {
    /// Normalizes a filesystem path into a canonical model key independently of production code
    /// so existing files, symlinks, and not-yet-written paths inside existing directories match.
    pub fn for_normalized_path(path: &std::path::Path) -> Self {
        if let Ok(canon) = std::fs::canonicalize(path) {
            return Self::Path(canon);
        }
        if let (Some(parent), Some(name)) = (path.parent(), path.file_name())
            && let Ok(canon_parent) = std::fs::canonicalize(parent)
        {
            return Self::Path(canon_parent.join(name));
        }
        Self::Path(path.to_path_buf())
    }
}

#[derive(Debug, Clone)]
pub struct AutosaveModelEntry {
    pub blocks: Vec<ModelBlock>,
    pub base_content_rev: Option<u64>,
}

/// Pre-crash durability snapshot of one open document used to prove the `<= 1_000 ms` bound.
#[derive(Debug, Clone)]
pub struct PreCrashDocDurability {
    pub key: AutosaveModelKey,
    pub untitled_slot: Option<String>,
    pub oldest_unautosaved_ms: Option<u64>,
    pub autosave_always_on_since_dirty: bool,
    pub committed_history: Vec<(u64, Vec<ModelBlock>)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelBlock {
    pub uid: u64,
    pub kind: BlockType,
    pub text: String,
    pub dual: bool,
    pub annotations: BlockAnnotations,
    pub metadata: Option<DocumentMetadata>,
    /// True when this block was materialized from a resolved transclusion target.
    pub transcluded: bool,
}

fn canonicalize_model_latex(tex: &str) -> String {
    let lf = tex.replace("\r\n", "\n").replace('\r', "\n");
    lf.split('\n')
        .map(|line| {
            if line.trim() == "$$" {
                line.replacen("$$", r"\$\$", 1)
            } else {
                line.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

impl ModelBlock {
    pub fn with_uid(uid: u64, kind: BlockType, text: impl Into<String>) -> Self {
        let mut blk = Self {
            uid,
            kind,
            text: text.into(),
            dual: false,
            annotations: BlockAnnotations::default(),
            metadata: (kind == BlockType::DocumentMetadata).then(DocumentMetadata::default),
            transcluded: false,
        };
        blk.canonicalize();
        blk
    }

    /// Canonicalizes this block's body text and `dual` flag to match `DocumentBuffer`'s
    /// `canonicalize_block_data` without modifying margin comments in `self.annotations`.
    pub fn canonicalize(&mut self) {
        if self.kind != BlockType::Character {
            self.dual = false;
        }
        match self.kind {
            BlockType::Divider => self.text.clear(),
            BlockType::Code => {
                if self.text.contains('\r') {
                    self.text = self.text.replace("\r\n", "\n").replace('\r', "\n");
                }
            }
            BlockType::Latex => {
                if self.text.contains('\r')
                    || self.text.split('\n').any(|line| line.trim() == "$$")
                {
                    self.text = canonicalize_model_latex(&self.text);
                }
            }
            BlockType::Image
            | BlockType::Video
            | BlockType::Transclusion
            | BlockType::Table
            | BlockType::DocumentMetadata => {}
            _ => {
                if self.text.contains(['\r', '\n']) {
                    self.text = self.text.replace("\r\n", " ").replace(['\r', '\n'], " ");
                }
            }
        }
    }

    pub fn with_metadata(uid: u64, meta: DocumentMetadata) -> Self {
        Self {
            uid,
            kind: BlockType::DocumentMetadata,
            text: String::new(),
            dual: false,
            annotations: BlockAnnotations::default(),
            metadata: Some(meta),
            transcluded: false,
        }
    }

    pub fn with_dual(mut self, dual: bool) -> Self {
        self.dual = dual && self.kind == BlockType::Character;
        self
    }

    pub fn with_annotations(mut self, annotations: BlockAnnotations) -> Self {
        self.annotations = annotations;
        self
    }

    pub fn is_script_block(&self) -> bool {
        self.kind.script_kind().is_some()
    }

    pub fn is_text_bearing(&self) -> bool {
        !matches!(
            self.kind,
            BlockType::Divider
                | BlockType::DocumentMetadata
                | BlockType::Table
                | BlockType::Image
                | BlockType::Video
                | BlockType::Transclusion
        )
    }

    pub fn from_pairs(pairs: &[(BlockType, &str)]) -> Vec<Self> {
        pairs
            .iter()
            .enumerate()
            .map(|(i, &(k, t))| Self::with_uid((i + 1) as u64, k, t))
            .collect()
    }

    pub fn allows_internal_newlines(&self) -> bool {
        matches!(
            self.kind,
            BlockType::Code | BlockType::Latex | BlockType::Table
        )
    }

    pub fn contains_entity_tag_start(&self) -> bool {
        self.supports_inline_markdown()
            && self.kind != BlockType::BibliographyEntry
            && self.text.contains("[[")
    }

    pub fn supports_inline_markdown(&self) -> bool {
        matches!(
            self.kind,
            BlockType::Text
                | BlockType::Heading1
                | BlockType::Heading2
                | BlockType::Heading3
                | BlockType::Heading4
                | BlockType::Heading5
                | BlockType::Heading6
                | BlockType::BulletItem
                | BlockType::NumberedItem
                | BlockType::Quote
                | BlockType::CalloutNote
                | BlockType::CalloutTip
                | BlockType::CalloutImportant
                | BlockType::CalloutWarning
                | BlockType::CalloutCaution
                | BlockType::BibliographyEntry
                | BlockType::SceneHeading
                | BlockType::Action
                | BlockType::Character
                | BlockType::Parenthetical
                | BlockType::Dialogue
                | BlockType::Transition
                | BlockType::Shot
        )
    }

    pub fn is_text_editable(&self) -> bool {
        !matches!(
            self.kind,
            BlockType::Divider
                | BlockType::DocumentMetadata
                | BlockType::Table
                | BlockType::Image
                | BlockType::Video
                | BlockType::Transclusion
                | BlockType::BibliographyEntry
        )
    }

    pub fn heading_level(&self) -> Option<u8> {
        match self.kind {
            BlockType::Heading1 => Some(1),
            BlockType::Heading2 => Some(2),
            BlockType::Heading3 => Some(3),
            BlockType::Heading4 => Some(4),
            BlockType::Heading5 => Some(5),
            BlockType::Heading6 => Some(6),
            _ => None,
        }
    }

    pub fn word_count(&self) -> usize {
        if self.transcluded {
            return 0;
        }
        match self.kind {
            BlockType::Divider | BlockType::DocumentMetadata | BlockType::Transclusion => 0,
            BlockType::Table => self
                .text
                .lines()
                .flat_map(|line| line.trim().trim_matches('|').split('|'))
                .map(|cell| cell.split_whitespace().count())
                .sum(),
            _ => self.text.split_whitespace().count(),
        }
    }

    pub fn is_non_empty(&self) -> bool {
        if self.transcluded {
            return false;
        }
        match self.kind {
            BlockType::Divider
            | BlockType::DocumentMetadata
            | BlockType::Table
            | BlockType::Transclusion => true,
            BlockType::Image => {
                // Image editable text is `![alt](path)`.
                self.text != "![]()"
            }
            BlockType::Video => self.text != "<video src=\"\" controls></video>",
            _ => !self.text.trim().is_empty(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ModelUndoEntry {
    pub before: Vec<ModelBlock>,
}

#[derive(Debug, Clone)]
pub struct ModelDoc {
    pub title: String,
    pub path: Option<PathBuf>,
    pub dirty: bool,
    pub save_state: TabSaveState,
    pub base_content_rev: Option<u64>,
    pub base_sha256: Option<String>,
    pub reload_epoch: u64,
    pub untitled_slot: Option<String>,
    pub oldest_unautosaved_ms: Option<u64>,
    pub autosave_retry_after_ms: Option<u64>,
    pub autosave_consecutive_failures: u32,
    pub autosave_always_on_since_dirty: bool,
    pub mutation_seq: u64,
    pub last_word_count: usize,
    pub committed_history: Vec<(u64, Vec<ModelBlock>)>,
    pub blocks: Vec<ModelBlock>,
    pub next_uid: u64,
    pub undo_log: Vec<ModelUndoEntry>,
    pub undo_cursor: Option<usize>,
    pub redo_indices: Vec<usize>,
    pub collapsed_headings: BTreeSet<u64>,
    pub citation_style: CitationStyle,
    pub placement: BibliographyPlacement,
    pub has_custom_citations: bool,
    pub published_posts: BTreeMap<String, PublishedPostLink>,
    pub substack_drafts: BTreeMap<String, SubstackDraftLink>,
}

/// Naive model representation of a document's durable sidecar file on disk.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModelSidecar {
    pub published_posts: BTreeMap<String, PublishedPostLink>,
    pub substack_drafts: BTreeMap<String, SubstackDraftLink>,
}

impl ModelSidecar {
    pub fn is_empty(&self) -> bool {
        self.published_posts.is_empty() && self.substack_drafts.is_empty()
    }
}

impl ModelDoc {
    pub fn new(
        title: String,
        path: Option<PathBuf>,
        mut blocks: Vec<ModelBlock>,
        cite_cfg: DocumentCitationSettings,
        has_custom_citations: bool,
    ) -> Self {
        let mut uid = 1u64;
        for b in &mut blocks {
            b.uid = uid;
            b.dual = b.dual && b.kind == BlockType::Character;
            uid += 1;
        }
        let last_word_count = blocks.iter().map(ModelBlock::word_count).sum();
        Self {
            title,
            path,
            dirty: false,
            save_state: TabSaveState::Clean,
            base_content_rev: None,
            base_sha256: None,
            reload_epoch: 0,
            untitled_slot: None,
            oldest_unautosaved_ms: None,
            autosave_retry_after_ms: None,
            autosave_consecutive_failures: 0,
            autosave_always_on_since_dirty: true,
            mutation_seq: 0,
            last_word_count,
            committed_history: Vec::new(),
            blocks,
            next_uid: uid,
            undo_log: Vec::new(),
            undo_cursor: None,
            redo_indices: Vec::new(),
            collapsed_headings: BTreeSet::new(),
            citation_style: cite_cfg.citation_style,
            placement: cite_cfg.placement,
            has_custom_citations,
            published_posts: BTreeMap::new(),
            substack_drafts: BTreeMap::new(),
        }
    }

    /// Replaces document blocks from a clean external disk reload, clearing undo/redo and
    /// collapsed headings and advancing `reload_epoch` so `DocBlockIdBijection` re-learns fresh IDs.
    pub fn replace_blocks_from_external_reload(
        &mut self,
        mut blocks: Vec<ModelBlock>,
        rev: u64,
        disk_sha256: String,
    ) {
        let mut uid = 1u64;
        for b in &mut blocks {
            b.uid = uid;
            b.dual = b.dual && b.kind == BlockType::Character;
            uid += 1;
        }
        self.blocks = blocks;
        self.next_uid = uid;
        self.dirty = false;
        self.save_state = TabSaveState::Clean;
        self.base_content_rev = Some(rev);
        self.base_sha256 = Some(disk_sha256);
        self.reload_epoch = self.reload_epoch.wrapping_add(1);
        self.oldest_unautosaved_ms = None;
        self.autosave_retry_after_ms = None;
        self.autosave_consecutive_failures = 0;
        self.autosave_always_on_since_dirty = true;
        self.committed_history.clear();
        self.undo_log.clear();
        self.undo_cursor = None;
        self.redo_indices.clear();
        self.collapsed_headings.clear();
        self.last_word_count = self.blocks.iter().map(ModelBlock::word_count).sum();
    }

    pub fn autosave_deadline_ms(&self) -> Option<u64> {
        if self.save_state != TabSaveState::Dirty {
            return None;
        }
        let base = self
            .oldest_unautosaved_ms?
            .saturating_add(AUTOSAVE_FLUSH_DELAY_MS);
        Some(match self.autosave_retry_after_ms {
            Some(retry_ms) => base.max(retry_ms),
            None => base,
        })
    }

    pub fn has_script_blocks(&self) -> bool {
        self.blocks.iter().any(ModelBlock::is_script_block)
    }

    pub fn script_block_count(&self) -> usize {
        self.blocks.iter().filter(|b| b.is_script_block()).count()
    }

    pub fn entity_tag_block_count(&self) -> usize {
        self.blocks
            .iter()
            .filter(|b| b.contains_entity_tag_start())
            .count()
    }

    pub fn scene_heading_count(&self) -> usize {
        self.blocks
            .iter()
            .filter(|b| b.kind == BlockType::SceneHeading)
            .count()
    }

    pub fn alloc_uid(&mut self) -> u64 {
        let u = self.next_uid;
        self.next_uid += 1;
        u
    }

    pub fn empty_text_block(&mut self) -> ModelBlock {
        let uid = self.alloc_uid();
        ModelBlock::with_uid(uid, BlockType::Text, "")
    }

    pub fn blocks_view(&self) -> Vec<(BlockType, String)> {
        self.blocks
            .iter()
            .map(|b| (b.kind, b.text.clone()))
            .collect()
    }

    pub fn blocks_annotations(&self) -> Vec<BlockAnnotations> {
        self.blocks.iter().map(|b| b.annotations.clone()).collect()
    }

    pub fn toggle_block_flag(&mut self, block_idx: usize, flag: BlockFlags) -> bool {
        if block_idx >= self.blocks.len() || flag.is_empty() {
            return false;
        }
        let before = self.blocks.clone();
        let now_set = self.blocks[block_idx].annotations.toggle_flag(flag);
        self.record_mutation(before);
        now_set
    }

    pub fn push_block_comment(
        &mut self,
        block_idx: usize,
        flags: BlockFlags,
        author: Option<&str>,
        text: &str,
    ) -> bool {
        if block_idx >= self.blocks.len()
            || flags.is_empty()
            || !text.chars().any(|c| !c.is_whitespace())
        {
            return false;
        }
        let allows_newlines = matches!(
            self.blocks[block_idx].kind,
            BlockType::Code | BlockType::Latex | BlockType::Table
        );
        let normalized = if flags.contains(BlockFlags::ALT) && !allows_newlines {
            text.replace("\r\n", " ").replace(['\n', '\r'], " ")
        } else {
            text.to_owned()
        };
        let before = self.blocks.clone();
        self.blocks[block_idx]
            .annotations
            .push_comment(folio_core::BlockComment::with_author(
                flags,
                author,
                normalized,
            ));
        if self.blocks[block_idx].annotations == before[block_idx].annotations {
            return false;
        }
        self.record_mutation(before);
        true
    }

    pub fn replace_block_comment(
        &mut self,
        block_idx: usize,
        comment_idx: usize,
        author: Option<&str>,
        text: &str,
    ) -> bool {
        if block_idx >= self.blocks.len() {
            return false;
        }
        let is_alt = self.blocks[block_idx]
            .annotations
            .comments()
            .get(comment_idx)
            .is_some_and(|c| c.flags.contains(BlockFlags::ALT));
        let allows_newlines = matches!(
            self.blocks[block_idx].kind,
            BlockType::Code | BlockType::Latex | BlockType::Table
        );
        let normalized = if is_alt && !allows_newlines {
            text.replace("\r\n", " ").replace(['\n', '\r'], " ")
        } else {
            text.to_owned()
        };
        let before = self.blocks.clone();
        if !self.blocks[block_idx]
            .annotations
            .update_comment(comment_idx, author, normalized)
        {
            return false;
        }
        if self.blocks[block_idx].annotations == before[block_idx].annotations {
            return false;
        }
        self.record_mutation(before);
        true
    }

    pub fn remove_block_comment(&mut self, block_idx: usize, comment_idx: usize) -> bool {
        if block_idx >= self.blocks.len() {
            return false;
        }
        let before = self.blocks.clone();
        let Some(removed) = self.blocks[block_idx]
            .annotations
            .remove_comment(comment_idx)
        else {
            return false;
        };
        if removed.flags.contains(BlockFlags::ALT)
            && !self.blocks[block_idx]
                .annotations
                .comments()
                .iter()
                .any(|c| c.flags.contains(BlockFlags::ALT))
        {
            self.blocks[block_idx]
                .annotations
                .clear_flag(BlockFlags::ALT);
        }
        self.record_mutation(before);
        true
    }

    pub fn clamp_pos(&self, pos: DocPos) -> DocPos {
        if self.blocks.is_empty() {
            return DocPos::ZERO;
        }
        let b = pos.block.min(self.blocks.len() - 1);
        let text = &self.blocks[b].text;
        let mut off = pos.offset.min(text.len());
        while off > 0 && !text.is_char_boundary(off) {
            off -= 1;
        }
        DocPos::new(b, off)
    }

    pub fn record_mutation(&mut self, before: Vec<ModelBlock>) {
        for blk in &mut self.blocks {
            blk.canonicalize();
        }
        self.undo_cursor = None;
        self.redo_indices.clear();
        self.undo_log.push(ModelUndoEntry { before });
        self.dirty = true;
        self.save_state = TabSaveState::Dirty;
        self.mutation_seq = self.mutation_seq.saturating_add(1);
    }

    pub fn break_undo_chain(&mut self) {
        self.undo_cursor = None;
        self.redo_indices.clear();
    }

    /// Updates an existing `Transclusion` block's target path while preserving its `uid` and annotations.
    pub fn set_transclusion_target(&mut self, block_idx: usize, target: &str) -> bool {
        if block_idx >= self.blocks.len() {
            return false;
        }
        let before = self.blocks.clone();
        let uid = self.blocks[block_idx].uid;
        let ann = self.blocks[block_idx].annotations.clone();
        let clean = target
            .replace("\r\n", " ")
            .replace(['\r', '\n'], " ")
            .replace("]]", "");
        let formatted = format!("![[{}]]", clean.trim());
        self.blocks[block_idx] =
            ModelBlock::with_uid(uid, BlockType::Transclusion, formatted).with_annotations(ann);
        self.record_mutation(before);
        true
    }

    pub fn type_in_block(
        &mut self,
        block_idx: usize,
        byte_offset: usize,
        snippet: &str,
    ) -> Option<(u64, Range<usize>)> {
        if block_idx >= self.blocks.len() || !self.blocks[block_idx].is_text_editable() {
            return None;
        }
        let before = self.blocks.clone();
        let off = byte_offset.min(self.blocks[block_idx].text.len());
        let uid = self.blocks[block_idx].uid;
        self.blocks[block_idx].text.insert_str(off, snippet);
        self.record_mutation(before);
        Some((uid, off..off))
    }

    pub fn replace_single_block_range(
        &mut self,
        block_idx: usize,
        range: Range<usize>,
        replacement: &str,
    ) -> Option<u64> {
        if block_idx >= self.blocks.len() || range.end > self.blocks[block_idx].text.len() {
            return None;
        }
        let before = self.blocks.clone();
        let uid = self.blocks[block_idx].uid;
        self.blocks[block_idx]
            .text
            .replace_range(range, replacement);
        self.record_mutation(before);
        Some(uid)
    }

    pub fn ime_replace_surrounding(
        &mut self,
        block_idx: usize,
        sel_range: Range<usize>,
        delete_chars: (usize, usize),
        text: &str,
    ) -> Option<(u64, Range<usize>, usize)> {
        let (delete_before_chars, delete_after_chars) = delete_chars;
        if block_idx >= self.blocks.len() || !self.blocks[block_idx].is_text_editable() {
            return None;
        }
        let cur_text = &self.blocks[block_idx].text;
        let clamp_boundary = |raw: usize| {
            let mut b = raw.min(cur_text.len());
            while b > 0 && !cur_text.is_char_boundary(b) {
                b -= 1;
            }
            b
        };
        let lo = clamp_boundary(sel_range.start.min(sel_range.end));
        let hi = clamp_boundary(sel_range.start.max(sel_range.end));

        let before_chars: Vec<char> = cur_text[..lo].chars().collect();
        let after_chars: Vec<char> = cur_text[hi..].chars().collect();
        let keep_before = before_chars.len().saturating_sub(delete_before_chars);
        let skip_after = delete_after_chars.min(after_chars.len());

        let prefix: String = before_chars[..keep_before].iter().collect();
        let suffix: String = after_chars[skip_after..].iter().collect();
        let del_start_byte = prefix.len();
        let del_end_byte = cur_text.len() - suffix.len();
        if del_start_byte == del_end_byte && text.is_empty() {
            return None;
        }

        let before = self.blocks.clone();
        let uid = self.blocks[block_idx].uid;
        let mut updated = String::with_capacity(prefix.len() + text.len() + suffix.len());
        updated.push_str(&prefix);
        updated.push_str(text);
        updated.push_str(&suffix);
        self.blocks[block_idx].text = updated;
        self.record_mutation(before);
        Some((uid, del_start_byte..del_end_byte, text.len()))
    }

    pub fn press_enter(&mut self, block_idx: usize, byte_offset: usize) -> DocPos {
        if block_idx >= self.blocks.len() || self.blocks[block_idx].kind == BlockType::Table {
            return self.clamp_pos(DocPos::new(block_idx, byte_offset));
        }
        let before = self.blocks.clone();
        let cur = self.blocks[block_idx].clone();
        let off = byte_offset.min(cur.text.len());

        if cur.allows_internal_newlines() {
            self.blocks[block_idx].text.insert(off, '\n');
            self.record_mutation(before);
            return DocPos::new(block_idx, off + 1);
        }
        if cur.is_script_block() {
            return self.press_enter_script(block_idx, cur, off, before);
        }
        if let Some(pos) = self.try_enter_markdown_trigger(block_idx, &cur, before.clone()) {
            return pos;
        }
        if matches!(
            cur.kind,
            BlockType::BulletItem
                | BlockType::NumberedItem
                | BlockType::Quote
                | BlockType::CalloutNote
                | BlockType::CalloutTip
                | BlockType::CalloutImportant
                | BlockType::CalloutWarning
                | BlockType::CalloutCaution
        ) && cur.text.is_empty()
        {
            self.blocks[block_idx] =
                ModelBlock::with_uid(cur.uid, BlockType::Text, "").with_annotations(cur.annotations);
            self.record_mutation(before);
            return DocPos::new(block_idx, 0);
        }
        if matches!(
            cur.kind,
            BlockType::Divider
                | BlockType::DocumentMetadata
                | BlockType::Image
                | BlockType::Video
                | BlockType::Transclusion
                | BlockType::BibliographyEntry
        ) {
            let empty = self.empty_text_block();
            self.blocks.insert(block_idx + 1, empty);
            self.record_mutation(before);
            return DocPos::new(block_idx + 1, 0);
        }
        if off == 0 && !cur.text.is_empty() {
            let before_kind = match cur.kind {
                BlockType::BulletItem => BlockType::BulletItem,
                BlockType::NumberedItem => BlockType::NumberedItem,
                _ => BlockType::Text,
            };
            let uid = self.alloc_uid();
            self.blocks
                .insert(block_idx, ModelBlock::with_uid(uid, before_kind, ""));
            self.record_mutation(before);
            return DocPos::new(block_idx + 1, 0);
        }

        let (left, right) = cur.text.split_at(off);
        let next_kind = match cur.kind {
            BlockType::BulletItem => BlockType::BulletItem,
            BlockType::NumberedItem => BlockType::NumberedItem,
            BlockType::Quote => BlockType::Quote,
            _ => BlockType::Text,
        };
        let u2 = self.alloc_uid();
        self.blocks.splice(
            block_idx..=block_idx,
            [
                ModelBlock::with_uid(cur.uid, cur.kind, left).with_annotations(cur.annotations),
                ModelBlock::with_uid(u2, next_kind, right),
            ],
        );
        self.record_mutation(before);
        DocPos::new(block_idx + 1, 0)
    }

    fn press_enter_script(
        &mut self,
        block_idx: usize,
        cur: ModelBlock,
        off: usize,
        before: Vec<ModelBlock>,
    ) -> DocPos {
        match cur.kind {
            BlockType::SceneHeading | BlockType::Shot => {
                self.split_script_block((block_idx, off), cur, BlockType::Action, before)
            }
            BlockType::Transition => {
                self.split_script_block((block_idx, off), cur, BlockType::SceneHeading, before)
            }
            BlockType::Action => {
                if naive_is_auto_transition(&cur.text) {
                    let u2 = self.alloc_uid();
                    let upper = cur.text.trim().to_uppercase();
                    self.blocks.splice(
                        block_idx..=block_idx,
                        [
                            ModelBlock::with_uid(cur.uid, BlockType::Transition, upper)
                                .with_annotations(cur.annotations),
                            ModelBlock::with_uid(u2, BlockType::SceneHeading, ""),
                        ],
                    );
                    self.record_mutation(before);
                    return DocPos::new(block_idx + 1, 0);
                }
                self.split_script_block((block_idx, off), cur, BlockType::Action, before)
            }
            BlockType::Character => {
                if cur.text.trim().is_empty() {
                    self.blocks[block_idx] = ModelBlock::with_uid(cur.uid, BlockType::Action, "")
                        .with_annotations(cur.annotations);
                    self.record_mutation(before);
                    return DocPos::new(block_idx, 0);
                }
                self.split_script_block((block_idx, off), cur, BlockType::Dialogue, before)
            }
            BlockType::Dialogue => {
                if let Some(pair) = self.dual_dialogue_pair_at(block_idx) {
                    return self.press_enter_dual_dialogue((block_idx, off), cur, pair, before);
                }
                if cur.text.is_empty() || off >= cur.text.len() {
                    let u2 = self.alloc_uid();
                    self.blocks
                        .insert(block_idx + 1, ModelBlock::with_uid(u2, BlockType::Action, ""));
                    self.record_mutation(before);
                    return DocPos::new(block_idx + 1, 0);
                }
                self.split_script_block((block_idx, off), cur, BlockType::Dialogue, before)
            }
            BlockType::Parenthetical => {
                let u2 = self.alloc_uid();
                self.blocks
                    .insert(block_idx + 1, ModelBlock::with_uid(u2, BlockType::Dialogue, ""));
                self.record_mutation(before);
                DocPos::new(block_idx + 1, 0)
            }
            _ => DocPos::new(block_idx, off),
        }
    }

    fn press_enter_dual_dialogue(
        &mut self,
        (block_idx, off): (usize, usize),
        cur: ModelBlock,
        pair: (std::ops::Range<usize>, std::ops::Range<usize>),
        before: Vec<ModelBlock>,
    ) -> DocPos {
        let (left_range, right_range) = pair;
        if cur.text.is_empty() {
            if right_range.contains(&block_idx) && block_idx + 1 == right_range.end {
                self.blocks[block_idx] = ModelBlock::with_uid(cur.uid, BlockType::Action, "")
                    .with_annotations(cur.annotations);
                self.record_mutation(before);
                return DocPos::new(block_idx, 0);
            }
            if left_range.contains(&block_idx) {
                let left_body_count = left_range.len().saturating_sub(1);
                let right_off = usize::from(right_range.len() >= 2);
                if left_body_count >= 2 {
                    self.blocks.remove(block_idx);
                    self.record_mutation(before);
                    return DocPos::new((right_range.start - 1) + right_off, 0);
                }
                return DocPos::new(right_range.start + right_off, 0);
            }
            self.blocks.remove(block_idx);
            self.record_mutation(before);
            return DocPos::new(block_idx, 0);
        }
        if off >= cur.text.len() {
            let u2 = self.alloc_uid();
            self.blocks.insert(
                block_idx + 1,
                ModelBlock::with_uid(u2, BlockType::Dialogue, ""),
            );
            self.record_mutation(before);
            return DocPos::new(block_idx + 1, 0);
        }
        self.split_script_block((block_idx, off), cur, BlockType::Dialogue, before)
    }

    fn split_script_block(
        &mut self,
        (block_idx, off): (usize, usize),
        cur: ModelBlock,
        next_kind: BlockType,
        before: Vec<ModelBlock>,
    ) -> DocPos {
        let (left, right) = cur.text.split_at(off);
        let u2 = self.alloc_uid();
        self.blocks.splice(
            block_idx..=block_idx,
            [
                ModelBlock::with_uid(cur.uid, cur.kind, left)
                    .with_dual(cur.dual)
                    .with_annotations(cur.annotations),
                ModelBlock::with_uid(u2, next_kind, right),
            ],
        );
        self.record_mutation(before);
        DocPos::new(block_idx + 1, 0)
    }

    pub fn convert_block_to_divider_with_next_text(&mut self, block_idx: usize) -> DocPos {
        if block_idx >= self.blocks.len() {
            return self.clamp_pos(DocPos::new(block_idx, 0));
        }
        let before = self.blocks.clone();
        let cur = self.blocks[block_idx].clone();
        let u2 = self.alloc_uid();
        self.blocks.splice(
            block_idx..=block_idx,
            [
                ModelBlock::with_uid(cur.uid, BlockType::Divider, "")
                    .with_annotations(cur.annotations),
                ModelBlock::with_uid(u2, BlockType::Text, ""),
            ],
        );
        self.record_mutation(before);
        DocPos::new(block_idx + 1, 0)
    }

    fn try_enter_markdown_trigger(
        &mut self,
        block_idx: usize,
        cur: &ModelBlock,
        before: Vec<ModelBlock>,
    ) -> Option<DocPos> {
        if cur.kind != BlockType::Text || cur.text.len() > 64 {
            return None;
        }
        let trimmed = cur.text.trim();
        if matches!(trimmed, "---" | "***" | "___") {
            let u2 = self.alloc_uid();
            self.blocks.splice(
                block_idx..=block_idx,
                [
                    ModelBlock::with_uid(cur.uid, BlockType::Divider, "")
                        .with_annotations(cur.annotations.clone()),
                    ModelBlock::with_uid(u2, BlockType::Text, ""),
                ],
            );
            self.record_mutation(before);
            return Some(DocPos::new(block_idx + 1, 0));
        }
        if trimmed == "$$" {
            self.blocks[block_idx] = ModelBlock::with_uid(cur.uid, BlockType::Latex, "")
                .with_annotations(cur.annotations.clone());
            self.record_mutation(before);
            return Some(DocPos::new(block_idx, 0));
        }
        if let Some(rest) = trimmed.strip_prefix("```")
            && !rest.contains('`')
        {
            self.blocks[block_idx] = ModelBlock::with_uid(cur.uid, BlockType::Code, "")
                .with_annotations(cur.annotations.clone());
            self.record_mutation(before);
            return Some(DocPos::new(block_idx, 0));
        }
        None
    }

    pub fn press_backspace(&mut self, block_idx: usize, byte_offset: usize) -> Option<DocPos> {
        if block_idx >= self.blocks.len() || self.blocks[block_idx].kind == BlockType::Table {
            return None;
        }
        let cur = self.blocks[block_idx].clone();
        let off = byte_offset.min(cur.text.len());
        if off > 0 {
            let before = self.blocks.clone();
            let prev = cur.text[..off]
                .char_indices()
                .next_back()
                .map_or(0, |(i, _)| i);
            self.blocks[block_idx].text.drain(prev..off);
            self.record_mutation(before);
            return Some(DocPos::new(block_idx, prev));
        }
        self.press_backspace_at_start(block_idx, cur)
    }

    fn press_backspace_at_start(&mut self, block_idx: usize, cur: ModelBlock) -> Option<DocPos> {
        if cur.is_script_block() && cur.text.is_empty() {
            let downgraded = match cur.kind {
                BlockType::Parenthetical => BlockType::Dialogue,
                BlockType::Dialogue => BlockType::Character,
                BlockType::Character | BlockType::Transition | BlockType::Shot => BlockType::Action,
                BlockType::Action | BlockType::SceneHeading => BlockType::Text,
                _ => BlockType::Text,
            };
            let before = self.blocks.clone();
            self.blocks[block_idx] =
                ModelBlock::with_uid(cur.uid, downgraded, "").with_annotations(cur.annotations);
            self.record_mutation(before);
            return Some(DocPos::new(block_idx, 0));
        }
        if matches!(
            cur.kind,
            BlockType::Heading1
                | BlockType::Heading2
                | BlockType::Heading3
                | BlockType::Heading4
                | BlockType::Heading5
                | BlockType::Heading6
                | BlockType::BulletItem
                | BlockType::NumberedItem
                | BlockType::Quote
                | BlockType::CalloutNote
                | BlockType::CalloutTip
                | BlockType::CalloutImportant
                | BlockType::CalloutWarning
                | BlockType::CalloutCaution
        ) {
            let before = self.blocks.clone();
            self.blocks[block_idx] = ModelBlock::with_uid(cur.uid, BlockType::Text, cur.text)
                .with_annotations(cur.annotations);
            self.record_mutation(before);
            return Some(DocPos::new(block_idx, 0));
        }
        if matches!(cur.kind, BlockType::Code | BlockType::Latex) && !cur.text.is_empty() {
            let before = self.blocks.clone();
            let orig_uid = cur.uid;
            let orig_ann = cur.annotations;
            let split_lines: Vec<ModelBlock> = cur
                .text
                .split('\n')
                .enumerate()
                .map(|(i, line)| {
                    if i == 0 {
                        ModelBlock::with_uid(orig_uid, BlockType::Text, line)
                            .with_annotations(orig_ann.clone())
                    } else {
                        let u = self.alloc_uid();
                        ModelBlock::with_uid(u, BlockType::Text, line)
                    }
                })
                .collect();
            self.blocks.splice(block_idx..=block_idx, split_lines);
            self.record_mutation(before);
            return Some(DocPos::new(block_idx, 0));
        }
        if matches!(
            cur.kind,
            BlockType::Divider
                | BlockType::DocumentMetadata
                | BlockType::Image
                | BlockType::Video
                | BlockType::Transclusion
        )
            || (matches!(cur.kind, BlockType::Code | BlockType::Latex) && cur.text.is_empty())
        {
            let before = self.blocks.clone();
            let target = if self.blocks.len() == 1 {
                self.blocks[0] = ModelBlock::with_uid(cur.uid, BlockType::Text, "")
                    .with_annotations(cur.annotations);
                DocPos::ZERO
            } else {
                self.blocks.remove(block_idx);
                let tb = block_idx.saturating_sub(1);
                let toff = if block_idx > 0 {
                    self.blocks[tb].text.len()
                } else {
                    0
                };
                DocPos::new(tb, toff)
            };
            self.record_mutation(before);
            return Some(target);
        }
        self.merge_with_prev_on_backspace(block_idx, cur)
    }

    fn merge_with_prev_on_backspace(
        &mut self,
        block_idx: usize,
        cur: ModelBlock,
    ) -> Option<DocPos> {
        if block_idx == 0 {
            return None;
        }
        let prev = self.blocks[block_idx - 1].clone();
        if prev.kind == BlockType::Divider || (prev.kind == BlockType::Text && prev.text.is_empty())
        {
            let before = self.blocks.clone();
            self.blocks.remove(block_idx - 1);
            self.record_mutation(before);
            return Some(DocPos::new(block_idx - 1, 0));
        }
        if !prev.supports_inline_markdown() {
            if cur.text.is_empty() {
                let before = self.blocks.clone();
                let prev_end = prev.text.len();
                self.blocks.remove(block_idx);
                self.record_mutation(before);
                return Some(DocPos::new(block_idx - 1, prev_end));
            }
            return None;
        }
        let before = self.blocks.clone();
        let join_off = prev.text.len();
        let mut merged = prev.text;
        merged.push_str(&cur.text);
        let mut merged_ann = prev.annotations;
        merged_ann.merge_from(&cur.annotations);
        self.blocks.splice(
            (block_idx - 1)..=block_idx,
            [ModelBlock::with_uid(prev.uid, prev.kind, merged)
                .with_dual(prev.dual)
                .with_annotations(merged_ann)],
        );
        self.record_mutation(before);
        Some(DocPos::new(block_idx - 1, join_off))
    }

    pub fn metadata_block_index(&self) -> Option<usize> {
        self.blocks
            .iter()
            .position(|b| b.kind == BlockType::DocumentMetadata)
    }

    pub fn has_metadata_block(&self) -> bool {
        self.metadata_block_index().is_some()
    }

    pub fn metadata_snapshot(&self) -> Option<(usize, DocumentMetadata)> {
        let idx = self.metadata_block_index()?;
        let meta = self.blocks[idx].metadata.clone().unwrap_or_default();
        Some((idx, meta))
    }

    pub fn infer_metadata(
        &self,
        author: &folio_ui::settings::AuthorProfile,
        today_ymd: &str,
    ) -> DocumentMetadata {
        let mut first_h1: Option<String> = None;
        let mut first_any: Option<String> = None;
        for b in &self.blocks {
            if let Some(lvl) = b.heading_level() {
                let t = b.text.trim();
                if t.is_empty() {
                    continue;
                }
                if lvl == 1 && first_h1.is_none() {
                    first_h1 = Some(t.to_owned());
                }
                if first_any.is_none() {
                    first_any = Some(t.to_owned());
                }
            }
        }
        let title = first_h1
            .or(first_any)
            .or_else(|| {
                self.path
                    .as_deref()
                    .and_then(|p| p.file_stem())
                    .and_then(|s| s.to_str())
                    .map(|stem| {
                        stem.replace(['-', '_'], " ")
                            .split_whitespace()
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
            })
            .unwrap_or_default();
        DocumentMetadata {
            title,
            subtitle: String::new(),
            author: author.name.trim().to_owned(),
            affiliation: author.affiliation.trim().to_owned(),
            email: author.email.trim().to_owned(),
            orcid: author.orcid.trim().to_owned(),
            website: author.website.trim().to_owned(),
            date: today_ymd.trim().to_owned(),
            abstract_text: String::new(),
            keywords: String::new(),
            credit: if self.script_block_count() > 0 {
                "Written by".to_owned()
            } else {
                String::new()
            },
            draft: String::new(),
            contact: String::new(),
            ..DocumentMetadata::default()
        }
    }

    pub fn insert_metadata_block_at(
        &mut self,
        _insert_idx: usize,
        meta: DocumentMetadata,
    ) -> Option<DocPos> {
        if self.has_metadata_block() {
            return None;
        }
        let before = self.blocks.clone();
        let uid = self.alloc_uid();
        self.blocks.insert(0, ModelBlock::with_metadata(uid, meta));
        self.record_mutation(before);
        Some(DocPos::ZERO)
    }

    pub fn update_metadata_block(&mut self, next: DocumentMetadata) -> bool {
        let Some(idx) = self.metadata_block_index() else {
            return false;
        };
        if self.blocks[idx].metadata.as_ref() == Some(&next) {
            return false;
        }
        let before = self.blocks.clone();
        self.blocks[idx].metadata = Some(next);
        self.record_mutation(before);
        true
    }

    pub fn insert_block(&mut self, after_block: usize, kind: BlockType, text: &str) -> DocPos {
        self.insert_block_at(after_block + 1, kind, text)
    }

    pub fn insert_block_at(&mut self, insert_at: usize, kind: BlockType, text: &str) -> DocPos {
        let before = self.blocks.clone();
        let min_idx = usize::from(self.has_metadata_block());
        let idx = insert_at.clamp(min_idx, self.blocks.len());
        let uid = self.alloc_uid();
        self.blocks
            .insert(idx, ModelBlock::with_uid(uid, kind, text));
        self.record_mutation(before);
        DocPos::new(idx, 0)
    }

    pub fn convert_block(&mut self, block_idx: usize, target: BlockType) {
        if block_idx >= self.blocks.len()
            || target == BlockType::DocumentMetadata
            || self.blocks[block_idx].kind == BlockType::DocumentMetadata
        {
            return;
        }
        if target.script_kind().is_some()
            && self.blocks[block_idx].kind == target
            && (target == BlockType::Character || !self.blocks[block_idx].dual)
        {
            return;
        }
        let before = self.blocks.clone();
        let uid = self.blocks[block_idx].uid;
        let next_text = self.blocks[block_idx].text.clone();
        let ann = self.blocks[block_idx].annotations.clone();
        self.blocks[block_idx] =
            ModelBlock::with_uid(uid, target, next_text).with_annotations(ann);
        self.record_mutation(before);
    }

    /// Converts all selected `indices` to `target` in ONE atomic step, preserving every block's
    /// durable `uid` and `annotations`.
    pub fn convert_blocks(&mut self, indices: &[usize], target: BlockType) -> Vec<u64> {
        let mut sorted: Vec<usize> = indices
            .iter()
            .copied()
            .filter(|&i| i < self.blocks.len())
            .collect();
        sorted.sort_unstable();
        sorted.dedup();
        if sorted.is_empty() || target == BlockType::DocumentMetadata {
            return Vec::new();
        }
        let before = self.blocks.clone();
        let mut touched_uids = Vec::with_capacity(sorted.len());
        let first = sorted[0];
        let last = sorted[sorted.len() - 1];
        let selected: HashSet<usize> = sorted.into_iter().collect();
        for i in first..=last {
            if selected.contains(&i) && self.blocks[i].kind != BlockType::DocumentMetadata {
                let b = &mut self.blocks[i];
                touched_uids.push(b.uid);
                let keep_dual = b.dual
                    && b.kind == BlockType::Character
                    && target == BlockType::Character;
                b.kind = target;
                b.dual = keep_dual;
                b.canonicalize();
            }
        }
        if selected.len() == 1 && touched_uids.is_empty() {
            return touched_uids;
        }
        self.record_mutation(before);
        touched_uids
    }

    /// Destructively replaces all targeted `indices` (single or multi-block, contiguous or
    /// non-contiguous) with one singleton empty `DocumentMetadata` block locked at index `0` in
    /// ONE atomic undoable step, preserving untouched blocks and their `uid`s/annotations.
    pub fn replace_blocks_with_metadata(&mut self, indices: &[usize]) -> bool {
        if self.has_metadata_block() {
            return false;
        }
        let mut sorted: Vec<usize> = indices
            .iter()
            .copied()
            .filter(|&i| i < self.blocks.len())
            .collect();
        sorted.sort_unstable();
        sorted.dedup();
        if sorted.is_empty() {
            return false;
        }
        let before = self.blocks.clone();
        let last = sorted[sorted.len() - 1];
        let selected: HashSet<usize> = sorted.into_iter().collect();
        let uid = self.alloc_uid();
        let mut replacement = Vec::with_capacity(last + 2);
        replacement.push(ModelBlock::with_metadata(uid, DocumentMetadata::default()));
        for i in 0..=last {
            if !selected.contains(&i) {
                replacement.push(self.blocks[i].clone());
            }
        }
        self.blocks.splice(0..=last, replacement);
        self.record_mutation(before);
        true
    }

    pub fn duplicate_block(&mut self, block_idx: usize) {
        if block_idx >= self.blocks.len()
            || self.blocks[block_idx].kind == BlockType::DocumentMetadata
        {
            return;
        }
        let before = self.blocks.clone();
        let uid = self.alloc_uid();
        let copy = ModelBlock::with_uid(
            uid,
            self.blocks[block_idx].kind,
            self.blocks[block_idx].text.clone(),
        )
        .with_dual(self.blocks[block_idx].dual);
        self.blocks.insert(block_idx + 1, copy);
        self.record_mutation(before);
    }

    /// Mirrors `DocumentBuffer::smart_tab` on screenplay blocks, preserving `uid` and `annotations`.
    pub fn smart_tab(&mut self, block_idx: usize) -> Option<u64> {
        let cur = self.blocks.get(block_idx)?;
        let (next_kind, next_text) = match cur.kind {
            BlockType::Action if cur.text.is_empty() => (BlockType::Character, ""),
            BlockType::Character if cur.text.is_empty() => (BlockType::Action, ""),
            BlockType::Dialogue if cur.text.is_empty() => (BlockType::Parenthetical, "()"),
            BlockType::Parenthetical if cur.text.is_empty() || cur.text == "()" => {
                (BlockType::Dialogue, "")
            }
            _ => return None,
        };
        let before = self.blocks.clone();
        let uid = cur.uid;
        let ann = cur.annotations.clone();
        self.blocks[block_idx] =
            ModelBlock::with_uid(uid, next_kind, next_text).with_annotations(ann);
        self.record_mutation(before);
        Some(uid)
    }

    /// Mirrors `DocumentBuffer::toggle_dual_dialogue`, flipping `dual` on the owning `Character`
    /// block while preserving `uid` and `annotations`.
    pub fn toggle_dual_dialogue(&mut self, block_idx: usize) -> Option<usize> {
        let char_idx = self.find_owning_character_block(block_idx)?;
        let before = self.blocks.clone();
        self.blocks[char_idx].dual = !self.blocks[char_idx].dual;
        self.record_mutation(before);
        Some(char_idx)
    }

    fn dual_dialogue_pair_at(
        &self,
        block_idx: usize,
    ) -> Option<(std::ops::Range<usize>, std::ops::Range<usize>)> {
        let turn_start = self.find_owning_character_block(block_idx)?;
        let is_dual = self.blocks[turn_start].dual;
        let scan_end = |char_idx: usize| -> usize {
            let mut end = char_idx + 1;
            while end < self.blocks.len()
                && matches!(
                    self.blocks[end].kind,
                    BlockType::Parenthetical | BlockType::Dialogue
                )
            {
                end += 1;
            }
            end
        };
        let turn_end = scan_end(turn_start);
        if is_dual {
            let left_start = (turn_start > 0)
                .then(|| self.find_owning_character_block(turn_start - 1))
                .flatten()?;
            if self.blocks[left_start].dual {
                return None;
            }
            Some((left_start..turn_start, turn_start..turn_end))
        } else {
            let right = self.blocks.get(turn_end)?;
            if right.kind != BlockType::Character || !right.dual {
                return None;
            }
            let right_end = scan_end(turn_end);
            Some((turn_start..turn_end, turn_end..right_end))
        }
    }

    fn find_owning_character_block(&self, block_idx: usize) -> Option<usize> {
        match self.blocks.get(block_idx)?.kind {
            BlockType::Character => Some(block_idx),
            BlockType::Parenthetical | BlockType::Dialogue => {
                let mut i = block_idx;
                while i > 0 {
                    i -= 1;
                    match self.blocks[i].kind {
                        BlockType::Character => return Some(i),
                        BlockType::Parenthetical | BlockType::Dialogue => {}
                        _ => return None,
                    }
                }
                None
            }
            _ => None,
        }
    }

    /// Mirrors `DocumentBuffer::add_alt`, preserving `uid` and recording one undo entry.
    pub fn add_alt(&mut self, block_idx: usize) -> bool {
        let Some(blk) = self.blocks.get(block_idx) else {
            return false;
        };
        if !blk.is_text_bearing() {
            return false;
        }
        let before = self.blocks.clone();
        let current = self.blocks[block_idx].text.clone();
        self.blocks[block_idx]
            .annotations
            .push_comment(BlockComment::new(BlockFlags::ALT, current));
        if self.blocks[block_idx].annotations == before[block_idx].annotations {
            return false;
        }
        self.record_mutation(before);
        true
    }

    /// Mirrors `DocumentBuffer::cycle_alt`, rotating active text and `ALT` comments in one undo
    /// entry while conserving the multiset of text variants and preserving `uid`.
    pub fn cycle_alt(&mut self, block_idx: usize, forward: bool) -> bool {
        let Some(blk) = self.blocks.get(block_idx) else {
            return false;
        };
        if !blk.is_text_bearing() {
            return false;
        }
        let alt_indices: Vec<usize> = blk
            .annotations
            .comments()
            .iter()
            .enumerate()
            .filter_map(|(i, c)| c.flags.contains(BlockFlags::ALT).then_some(i))
            .collect();
        if alt_indices.is_empty() {
            return false;
        }
        let before = self.blocks.clone();
        let mut active = BlockText::from(self.blocks[block_idx].text.as_str());
        let mut comments: Vec<BlockComment> = self.blocks[block_idx].annotations.comments().to_vec();
        if forward {
            std::mem::swap(&mut active, &mut comments[alt_indices[0]].text);
            for pair in alt_indices.windows(2) {
                let (a, b) = (pair[0], pair[1]);
                let (left, right) = comments.split_at_mut(b);
                std::mem::swap(&mut left[a].text, &mut right[0].text);
            }
        } else {
            let last = alt_indices.len() - 1;
            std::mem::swap(&mut active, &mut comments[alt_indices[last]].text);
            for pair in alt_indices.windows(2).rev() {
                let (a, b) = (pair[0], pair[1]);
                let (left, right) = comments.split_at_mut(b);
                std::mem::swap(&mut left[a].text, &mut right[0].text);
            }
        }
        let flags = self.blocks[block_idx].annotations.flags();
        self.blocks[block_idx].text = active.to_string();
        self.blocks[block_idx].annotations = BlockAnnotations::from_parts(flags, comments);
        self.record_mutation(before);
        true
    }

    /// Mirrors `DocumentBuffer::apply_text_replacements` in ONE atomic undoable step.
    pub fn apply_text_replacements(
        &mut self,
        replacements: &[(usize, Range<usize>, String)],
    ) -> Vec<(u64, Range<usize>, usize)> {
        self.apply_text_replacements_and_upsert_metadata(replacements, None)
    }

    /// Mirrors `DocumentBuffer::apply_text_replacements_and_upsert_metadata` in ONE atomic
    /// undoable step: applies reverse-ordered text replacements and optionally updates or
    /// auto-inserts the singleton `DocumentMetadata` block at index `0`.
    pub fn apply_text_replacements_and_upsert_metadata(
        &mut self,
        replacements: &[(usize, Range<usize>, String)],
        next_meta: Option<DocumentMetadata>,
    ) -> Vec<(u64, Range<usize>, usize)> {
        if replacements.is_empty() && next_meta.is_none() {
            return Vec::new();
        }
        let before = self.blocks.clone();
        let mut applied = Vec::new();
        for (block_idx, range, replacement) in replacements {
            let b = *block_idx;
            if b >= self.blocks.len()
                || range.start > range.end
                || range.end > self.blocks[b].text.len()
            {
                continue;
            }
            let uid = self.blocks[b].uid;
            self.blocks[b].text.replace_range(range.clone(), replacement);
            applied.push((uid, range.clone(), replacement.len()));
        }
        let mut mutated = !applied.is_empty();
        if let Some(meta) = next_meta {
            if let Some(idx) = self.metadata_block_index() {
                if self.blocks[idx].metadata.as_ref() != Some(&meta) {
                    self.blocks[idx].metadata = Some(meta);
                    mutated = true;
                }
            } else {
                let uid = self.alloc_uid();
                self.blocks.insert(0, ModelBlock::with_metadata(uid, meta));
                mutated = true;
            }
        }
        if mutated {
            self.record_mutation(before);
        }
        applied
    }

    /// Computes the contiguous Outline section range for a Markdown heading (`1..=6`) or
    /// screenplay `SceneHeading` (`rank 7`) landmark.
    pub fn outline_section_range(&self, landmark_idx: usize) -> Option<Range<usize>> {
        let blk = self.blocks.get(landmark_idx)?;
        let rank = if let Some(lvl) = blk.heading_level() {
            lvl
        } else if blk.kind == BlockType::SceneHeading {
            7
        } else {
            return None;
        };
        let mut end = landmark_idx + 1;
        while end < self.blocks.len() {
            let next = &self.blocks[end];
            if let Some(nl) = next.heading_level()
                && nl <= rank
            {
                break;
            }
            if rank >= 7 && next.kind == BlockType::SceneHeading {
                break;
            }
            end += 1;
        }
        Some(landmark_idx..end)
    }

    pub fn delete_blocks(&mut self, indices: &[usize]) -> DocPos {
        let mut sorted: Vec<usize> = indices
            .iter()
            .copied()
            .filter(|&i| i < self.blocks.len())
            .collect();
        sorted.sort_unstable();
        sorted.dedup();
        if sorted.is_empty() {
            return DocPos::ZERO;
        }
        let before = self.blocks.clone();
        if sorted.len() >= self.blocks.len() {
            let empty = self.empty_text_block();
            self.blocks = vec![empty];
            self.record_mutation(before);
            return DocPos::ZERO;
        }
        let first = sorted[0];
        let selected: HashSet<usize> = sorted.into_iter().collect();
        let mut kept = Vec::with_capacity(self.blocks.len() - selected.len());
        for (i, b) in self.blocks.drain(..).enumerate() {
            if !selected.contains(&i) {
                kept.push(b);
            }
        }
        self.blocks = kept;
        self.record_mutation(before);
        DocPos::new(first.min(self.blocks.len() - 1), 0)
    }

    pub fn move_block(&mut self, from: usize, to: usize) -> bool {
        let len = self.blocks.len();
        if from >= len || len <= 1 {
            return false;
        }
        let has_meta = self.has_metadata_block();
        if has_meta && from == 0 {
            return false;
        }
        let min_target = usize::from(has_meta);
        let target = to.clamp(min_target, len - 1);
        if from == target {
            return false;
        }
        let before = self.blocks.clone();
        let item = self.blocks.remove(from);
        self.blocks.insert(target, item);
        self.record_mutation(before);
        true
    }

    /// Reorders an arbitrary (contiguous or non-contiguous) subset of blocks `indices` to gap
    /// `target_gap` (`0..=blocks.len()`), preserving every moved and intervening block's durable
    /// `uid` and `annotations`.
    pub fn move_blocks(&mut self, indices: &[usize], target_gap: usize) -> bool {
        let len = self.blocks.len();
        let has_meta = self.has_metadata_block();
        let mut sorted: Vec<usize> = indices
            .iter()
            .copied()
            .filter(|&i| i < len && (!has_meta || i != 0))
            .collect();
        sorted.sort_unstable();
        sorted.dedup();
        if sorted.is_empty() || len <= 1 {
            return false;
        }
        let gap = target_gap.clamp(usize::from(has_meta), len);
        if sorted.len() == 1 {
            let from = sorted[0];
            if gap == from || gap == from + 1 {
                return false;
            }
            let target = if gap > from + 1 { gap - 1 } else { gap };
            return self.move_block(from, target);
        }
        let selected: HashSet<usize> = sorted.iter().copied().collect();
        let min_span = sorted[0].min(gap);
        let max_span_excl = (sorted[sorted.len() - 1] + 1).max(gap).min(len);
        if min_span >= max_span_excl {
            return false;
        }
        let mut before_gap = Vec::new();
        let mut moved = Vec::with_capacity(sorted.len());
        let mut after_gap = Vec::new();
        for i in min_span..max_span_excl {
            if selected.contains(&i) {
                moved.push(i);
            } else if i < gap {
                before_gap.push(i);
            } else {
                after_gap.push(i);
            }
        }
        let mut order = Vec::with_capacity(max_span_excl - min_span);
        order.extend(before_gap);
        order.extend(moved);
        order.extend(after_gap);
        if order.iter().enumerate().all(|(dst, &src)| src == min_span + dst) {
            return false;
        }
        let before = self.blocks.clone();
        let reordered: Vec<ModelBlock> = order.into_iter().map(|i| before[i].clone()).collect();
        self.blocks.splice(min_span..max_span_excl, reordered);
        self.record_mutation(before);
        true
    }

    pub fn move_block_range(&mut self, range: Range<usize>, target_gap: usize) -> Option<usize> {
        let count = self.blocks.len();
        let has_meta = self.has_metadata_block();
        let start = range.start.min(count);
        let end = range.end.min(count).max(start);
        let span = end - start;
        if has_meta && start == 0 {
            return None;
        }
        let gap = target_gap.clamp(usize::from(has_meta), count);
        if span == 0 || count <= span || (gap >= start && gap <= end) {
            return None;
        }
        let to_start = if gap > end { gap - span } else { gap };
        let before = self.blocks.clone();
        let moved: Vec<ModelBlock> = self.blocks.drain(start..end).collect();
        for (offset, blk) in moved.into_iter().enumerate() {
            self.blocks.insert(to_start + offset, blk);
        }
        self.record_mutation(before);
        Some(to_start)
    }

    pub fn can_undo(&self) -> bool {
        self.undo_cursor.unwrap_or(self.undo_log.len()) > 0
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_indices.is_empty()
    }

    pub fn undo(&mut self) -> bool {
        if self.undo_log.is_empty() {
            return false;
        }
        let idx = match self.undo_cursor {
            Some(0) => return false,
            Some(c) => c - 1,
            None => self.undo_log.len() - 1,
        };
        let target = self.undo_log[idx].before.clone();
        let prev = std::mem::replace(&mut self.blocks, target);
        self.undo_cursor = Some(idx);
        self.undo_log.push(ModelUndoEntry { before: prev });
        let inv_idx = self.undo_log.len() - 1;
        self.redo_indices.push(inv_idx);
        self.dirty = true;
        self.save_state = TabSaveState::Dirty;
        self.mutation_seq = self.mutation_seq.saturating_add(1);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(inv_idx) = self.redo_indices.pop() else {
            return false;
        };
        let Some(target) = self.undo_log.get(inv_idx).map(|e| e.before.clone()) else {
            return false;
        };
        let prev = std::mem::replace(&mut self.blocks, target);
        self.undo_log.push(ModelUndoEntry { before: prev });
        if let Some(ref mut c) = self.undo_cursor {
            *c = (*c + 1).min(self.undo_log.len());
        }
        self.dirty = true;
        self.save_state = TabSaveState::Dirty;
        self.mutation_seq = self.mutation_seq.saturating_add(1);
        true
    }
}

/// Independent binary split-layout model tracking leaf tab IDs and `[0, 1]^2` `PaneRect`s.
#[derive(Debug, Clone)]
pub enum ModelLayout {
    Leaf {
        id: usize,
        tabs: Vec<usize>,
        active_tab: usize,
    },
    Split {
        axis: SplitAxis,
        first: Box<ModelLayout>,
        second: Box<ModelLayout>,
    },
}

#[derive(Debug, Clone)]
pub struct ModelPaneSummary {
    pub id: usize,
    pub rect: PaneRect,
    pub tabs: Vec<usize>,
    pub active_tab: usize,
}

impl ModelLayout {
    fn collect_panes(&self, area: PaneRect, out: &mut Vec<ModelPaneSummary>) {
        match self {
            Self::Leaf {
                id,
                tabs,
                active_tab,
            } => out.push(ModelPaneSummary {
                id: *id,
                rect: area,
                tabs: tabs.clone(),
                active_tab: *active_tab,
            }),
            Self::Split {
                axis,
                first,
                second,
            } => {
                let (a, b) = match axis {
                    SplitAxis::Vertical => {
                        let half_w = area.width * 0.5;
                        (
                            PaneRect {
                                x: area.x,
                                y: area.y,
                                width: half_w,
                                height: area.height,
                            },
                            PaneRect {
                                x: area.x + half_w,
                                y: area.y,
                                width: area.width - half_w,
                                height: area.height,
                            },
                        )
                    }
                    SplitAxis::Horizontal => {
                        let half_h = area.height * 0.5;
                        (
                            PaneRect {
                                x: area.x,
                                y: area.y,
                                width: area.width,
                                height: half_h,
                            },
                            PaneRect {
                                x: area.x,
                                y: area.y + half_h,
                                width: area.width,
                                height: area.height - half_h,
                            },
                        )
                    }
                };
                first.collect_panes(a, out);
                second.collect_panes(b, out);
            }
        }
    }

    pub fn panes(&self) -> Vec<ModelPaneSummary> {
        let mut out = Vec::new();
        self.collect_panes(PaneRect::FULL, &mut out);
        out
    }

    pub fn leaf_count(&self) -> usize {
        match self {
            Self::Leaf { .. } => 1,
            Self::Split { first, second, .. } => first.leaf_count() + second.leaf_count(),
        }
    }

    pub fn first_leaf_id(&self) -> usize {
        match self {
            Self::Leaf { id, .. } => *id,
            Self::Split { first, .. } => first.first_leaf_id(),
        }
    }

    pub fn find_leaf(&self, target_id: usize) -> Option<(&[usize], usize)> {
        match self {
            Self::Leaf {
                id,
                tabs,
                active_tab,
            } if *id == target_id => Some((tabs, *active_tab)),
            Self::Leaf { .. } => None,
            Self::Split { first, second, .. } => first
                .find_leaf(target_id)
                .or_else(|| second.find_leaf(target_id)),
        }
    }

    pub fn find_leaf_mut(&mut self, target_id: usize) -> Option<(&mut Vec<usize>, &mut usize)> {
        match self {
            Self::Leaf {
                id,
                tabs,
                active_tab,
            } if *id == target_id => Some((tabs, active_tab)),
            Self::Leaf { .. } => None,
            Self::Split { first, second, .. } => first
                .find_leaf_mut(target_id)
                .or_else(|| second.find_leaf_mut(target_id)),
        }
    }

    pub fn split_leaf(
        &mut self,
        target_id: usize,
        axis: SplitAxis,
        place_first: bool,
        new_leaf: ModelLayout,
    ) -> bool {
        match self {
            Self::Leaf { id, .. } if *id == target_id => {
                let placeholder = Self::Leaf {
                    id: 0,
                    tabs: Vec::new(),
                    active_tab: 0,
                };
                let existing = std::mem::replace(self, placeholder);
                *self = if place_first {
                    Self::Split {
                        axis,
                        first: Box::new(new_leaf),
                        second: Box::new(existing),
                    }
                } else {
                    Self::Split {
                        axis,
                        first: Box::new(existing),
                        second: Box::new(new_leaf),
                    }
                };
                true
            }
            Self::Leaf { .. } => false,
            Self::Split { first, second, .. } => {
                if first.split_leaf(target_id, axis, place_first, new_leaf.clone()) {
                    true
                } else {
                    second.split_leaf(target_id, axis, place_first, new_leaf)
                }
            }
        }
    }

    pub fn remove_leaf(self, target_id: usize) -> Option<Self> {
        match self {
            Self::Leaf { id, .. } if id == target_id => None,
            leaf @ Self::Leaf { .. } => Some(leaf),
            Self::Split {
                axis,
                first,
                second,
            } => match (first.remove_leaf(target_id), second.remove_leaf(target_id)) {
                (Some(f), Some(s)) => Some(Self::Split {
                    axis,
                    first: Box::new(f),
                    second: Box::new(s),
                }),
                (Some(only), None) | (None, Some(only)) => Some(only),
                (None, None) => None,
            },
        }
    }

    pub fn clone_leaf(&self, target_id: usize) -> Option<Self> {
        match self {
            Self::Leaf { id, .. } if *id == target_id => Some(self.clone()),
            Self::Leaf { .. } => None,
            Self::Split { first, second, .. } => first
                .clone_leaf(target_id)
                .or_else(|| second.clone_leaf(target_id)),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ExpectedPaneView {
    pub rect: PaneRect,
    pub tabs: Vec<(String, bool)>,
    pub tab_save_states: Vec<TabSaveState>,
    pub active_tab: usize,
}

pub const INITIAL_PALETTE_CLOCK_SECS: u64 = 1_700_000_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelScannedPublication {
    pub at_uri: String,
    pub name: String,
    pub url: String,
    pub detected_format: PublicationFormat,
    pub format_inferred_by_fallback: bool,
    pub format_override: Option<PublicationFormat>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelAtprotoAccount {
    pub did: String,
    pub handle: String,
    pub publications: Vec<ModelScannedPublication>,
}

/// One authoritative naive specification of Folio's durable domain, workspace, and persisted state.
#[derive(Debug, Clone)]
pub struct ReferenceUiModel {
    pub docs: BTreeMap<usize, ModelDoc>,
    pub next_doc_id: usize,
    pub tab_docs: BTreeMap<usize, usize>,
    pub next_tab_id: usize,
    pub layout: ModelLayout,
    pub next_pane_id: usize,
    pub focused_pane_id: usize,

    pub settings: AppSettings,
    pub system_appearance: SystemAppearance,
    pub saved_workbench_panels: (bool, bool),
    pub disk_files: DiskFileMap,
    pub next_disk_rev: u64,
    pub disk_conflicts: BTreeMap<AutosaveModelKey, String>,
    pub dismissed_conflict_hashes: BTreeMap<AutosaveModelKey, String>,
    pub clock_ms: u64,
    pub autosave_files: BTreeMap<AutosaveModelKey, AutosaveModelEntry>,
    pub sidecar_files: BTreeMap<AutosaveModelKey, ModelSidecar>,
    pub autosave_io_failing: bool,
    pub autosave_retry_after_ms: Option<u64>,

    pub search: ModelSearchState,
    pub library_filter: LibraryFilter,
    pub palette_clock_secs: u64,
    pub personal_words: HashSet<String>,
    pub session_ignored: HashSet<String>,
    pub citation_library: BTreeMap<String, BookmarkCitation>,
    pub firefox_sync_signed_in: bool,
    pub atproto_session: Option<ModelAtprotoAccount>,
    pub substack_publications: Vec<SubstackPublication>,
    pub app_update: ModelAppUpdateState,
    pub session_timer: ModelSessionTimer,
    pub motion_instant_mode: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ModelUpdatePhase {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(String),
    Downloading {
        tag: String,
        downloaded: u64,
        total: Option<u64>,
    },
    ReadyToRestart(String),
    Error,
}

#[derive(Debug, Clone, Default)]
pub struct ModelAppUpdateState {
    pub configured: bool,
    pub writable: bool,
    pub phase: ModelUpdatePhase,
    pub check_seq: u64,
    pub install_seq: u64,
}

impl ModelAppUpdateState {
    pub fn phase_name(&self) -> &'static str {
        match self.phase {
            ModelUpdatePhase::Idle => "idle",
            ModelUpdatePhase::Checking => "checking",
            ModelUpdatePhase::UpToDate => "up_to_date",
            ModelUpdatePhase::Available(_) => "available",
            ModelUpdatePhase::Downloading { .. } => "downloading",
            ModelUpdatePhase::ReadyToRestart(_) => "ready_to_restart",
            ModelUpdatePhase::Error => "error",
        }
    }

    pub fn should_auto_check(&self, settings: &AppSettings) -> bool {
        self.configured && settings.integrations.updates.auto_check_updates
    }

    pub fn should_show_indicator(&self, settings: &AppSettings) -> bool {
        match &self.phase {
            ModelUpdatePhase::Available(tag) => {
                settings
                    .integrations
                    .updates
                    .skipped_update_version
                    .as_deref()
                    != Some(tag.as_str())
            }
            ModelUpdatePhase::Downloading { .. } | ModelUpdatePhase::ReadyToRestart(_) => true,
            ModelUpdatePhase::Idle
            | ModelUpdatePhase::Checking
            | ModelUpdatePhase::UpToDate
            | ModelUpdatePhase::Error => false,
        }
    }

    pub fn is_ready_to_restart(&self) -> bool {
        matches!(self.phase, ModelUpdatePhase::ReadyToRestart(_))
    }

    pub fn configure(&mut self, enabled: bool, writable: bool) {
        self.configured = enabled;
        self.writable = enabled && writable;
        self.phase = ModelUpdatePhase::Idle;
        self.check_seq = 0;
        self.install_seq = 0;
    }

    pub fn start_check(&mut self, manual: bool) -> bool {
        if !self.configured {
            return false;
        }
        if matches!(
            self.phase,
            ModelUpdatePhase::Checking
                | ModelUpdatePhase::Downloading { .. }
                | ModelUpdatePhase::ReadyToRestart(_)
        ) {
            return false;
        }
        self.check_seq = self.check_seq.saturating_add(1);
        if manual {
            self.phase = ModelUpdatePhase::Checking;
        }
        true
    }

    pub fn finish_check(
        &mut self,
        seq: u64,
        manual: bool,
        outcome: Result<Option<String>, ()>,
        settings: &mut AppSettings,
    ) {
        if seq != self.check_seq {
            return;
        }
        match outcome {
            Ok(None) => {
                if manual || matches!(self.phase, ModelUpdatePhase::Checking) {
                    self.phase = ModelUpdatePhase::UpToDate;
                }
            }
            Ok(Some(tag)) => {
                if manual
                    && settings
                        .integrations
                        .updates
                        .skipped_update_version
                        .as_deref()
                        == Some(tag.as_str())
                {
                    settings.integrations.updates.skipped_update_version = None;
                }
                self.phase = ModelUpdatePhase::Available(tag);
            }
            Err(()) => {
                if manual {
                    self.phase = ModelUpdatePhase::Error;
                }
            }
        }
    }

    pub fn start_install(&mut self, total: Option<u64>) -> Option<u64> {
        if !self.configured {
            return None;
        }
        let tag = match &self.phase {
            ModelUpdatePhase::Available(tag) => tag.clone(),
            _ => return None,
        };
        if !self.writable {
            self.phase = ModelUpdatePhase::Error;
            return None;
        }
        self.install_seq = self.install_seq.saturating_add(1);
        let seq = self.install_seq;
        self.phase = ModelUpdatePhase::Downloading {
            tag,
            downloaded: 0,
            total,
        };
        Some(seq)
    }

    pub fn progress_install(&mut self, seq: u64, downloaded: u64, total: Option<u64>) {
        if seq == self.install_seq
            && let ModelUpdatePhase::Downloading {
                downloaded: ref mut cur,
                total: ref mut tot,
                ..
            } = self.phase
        {
            *cur = downloaded;
            *tot = total;
        }
    }

    pub fn cancel_install(&mut self) {
        self.install_seq = self.install_seq.saturating_add(1);
        let prev = std::mem::take(&mut self.phase);
        self.phase = match prev {
            ModelUpdatePhase::Downloading { tag, .. } => ModelUpdatePhase::Available(tag),
            other => other,
        };
    }

    pub fn finish_install(&mut self, seq: u64, tag: String, ok: bool) {
        if seq != self.install_seq {
            return;
        }
        self.phase = if ok {
            ModelUpdatePhase::ReadyToRestart(tag)
        } else {
            ModelUpdatePhase::Error
        };
    }

    pub fn skip_available(&mut self, settings: &mut AppSettings) {
        if let ModelUpdatePhase::Available(ref tag) = self.phase {
            settings.integrations.updates.skipped_update_version = Some(tag.clone());
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ModelSessionTimer {
    pub mode: TimerMode,
    pub run_state: TimerRunState,
    pub elapsed_secs: u64,
    pub net_words_added: i64,
    pub target: Option<SessionTarget>,
    pub target_kind: SessionTargetKind,
    pub target_input: String,
}

impl ModelSessionTimer {
    pub fn is_ticking(&self) -> bool {
        self.run_state == TimerRunState::Running
    }

    pub fn remaining_secs(&self) -> Option<u64> {
        match self.mode {
            TimerMode::Stopwatch => None,
            TimerMode::Countdown { remaining_secs, .. } => Some(remaining_secs),
        }
    }

    pub fn record_word_delta(&mut self, delta: i64) {
        self.net_words_added = self.net_words_added.saturating_add(delta);
    }

    pub fn toggle_start_pause(&mut self) {
        match self.run_state {
            TimerRunState::Running => self.run_state = TimerRunState::Paused,
            TimerRunState::Paused => self.run_state = TimerRunState::Running,
            TimerRunState::Idle => {
                if let TimerMode::Countdown {
                    total_secs,
                    ref mut remaining_secs,
                } = self.mode
                    && *remaining_secs == 0
                {
                    *remaining_secs = total_secs;
                }
                self.run_state = TimerRunState::Running;
            }
        }
    }

    pub fn start_countdown_minutes(&mut self, minutes: u32) {
        let clamped = minutes.clamp(1, 999);
        let total = u64::from(clamped) * 60;
        self.mode = TimerMode::Countdown {
            total_secs: total,
            remaining_secs: total,
        };
        self.run_state = TimerRunState::Running;
    }

    pub fn reset_clock(&mut self) {
        self.run_state = TimerRunState::Idle;
        self.elapsed_secs = 0;
        self.mode = TimerMode::Stopwatch;
    }

    pub fn tick(&mut self) {
        if self.run_state != TimerRunState::Running {
            return;
        }
        self.elapsed_secs = self.elapsed_secs.saturating_add(1);
        if let TimerMode::Countdown {
            ref mut remaining_secs,
            ..
        } = self.mode
        {
            *remaining_secs = remaining_secs.saturating_sub(1);
            if *remaining_secs == 0 {
                self.run_state = TimerRunState::Idle;
            }
        }
    }

    pub fn apply_target(&mut self, kind: SessionTargetKind, goal: u32) {
        self.target_kind = kind;
        self.target_input = goal.to_string();
        if goal > 0 {
            self.target = Some(match kind {
                SessionTargetKind::Words => SessionTarget::Words(goal),
                SessionTargetKind::Pages => SessionTarget::Pages(goal),
            });
        }
    }

    pub fn clear_target(&mut self) {
        self.target = None;
        self.target_input.clear();
    }

    pub fn reset_stats(&mut self) {
        self.net_words_added = 0;
    }
}

/// Bundled persistent state passed into `ReferenceUiModel::boot_with_autosaves`.
pub struct ModelBootState {
    pub settings: AppSettings,
    pub disk_files: DiskFileMap,
    pub autosave_files: BTreeMap<AutosaveModelKey, AutosaveModelEntry>,
    pub sidecar_files: BTreeMap<AutosaveModelKey, ModelSidecar>,
    pub clock_ms: u64,
    pub next_disk_rev: u64,
    pub personal_words: HashSet<String>,
    pub citation_library: BTreeMap<String, BookmarkCitation>,
    pub firefox_sync_signed_in: bool,
    pub atproto_session: Option<ModelAtprotoAccount>,
    pub substack_publications: Vec<SubstackPublication>,
    pub cli_path: Option<PathBuf>,
}

fn push_materialized_transclusion_blocks(
    mat_blocks: &mut Vec<ModelBlock>,
    blk: &ModelBlock,
    children: &[(BlockType, String)],
) {
    if children.is_empty() {
        let mut empty = ModelBlock::with_uid(blk.uid, BlockType::Text, "");
        empty.transcluded = true;
        empty.annotations = blk.annotations.clone();
        mat_blocks.push(empty);
        return;
    }
    for (i, (ck, ct)) in children.iter().enumerate() {
        let uid = if i == 0 { blk.uid } else { 0 };
        let mut mb = ModelBlock::with_uid(uid, *ck, ct.clone());
        mb.transcluded = true;
        if i == 0 {
            mb.annotations = blk.annotations.clone();
        }
        mat_blocks.push(mb);
    }
}

impl ReferenceUiModel {
    pub fn boot(
        initial_settings: AppSettings,
        disk_files: DiskFileMap,
        personal_words: HashSet<String>,
        citation_library: BTreeMap<String, BookmarkCitation>,
        cli_path: Option<PathBuf>,
    ) -> Self {
        Self::boot_with_autosaves(ModelBootState {
            settings: initial_settings,
            disk_files,
            autosave_files: BTreeMap::new(),
            sidecar_files: BTreeMap::new(),
            clock_ms: INITIAL_MODEL_CLOCK_MS,
            next_disk_rev: 2,
            personal_words,
            citation_library,
            firefox_sync_signed_in: false,
            atproto_session: None,
            substack_publications: Vec::new(),
            cli_path,
        })
    }

    pub fn boot_with_autosaves(boot: ModelBootState) -> Self {
        let ModelBootState {
            settings: initial_settings,
            disk_files,
            mut autosave_files,
            sidecar_files,
            clock_ms,
            next_disk_rev,
            personal_words,
            citation_library,
            firefox_sync_signed_in,
            atproto_session,
            substack_publications,
            cli_path,
        } = boot;
        let mut settings = initial_settings.sanitized();
        let mut docs = BTreeMap::new();
        let mut tab_docs = BTreeMap::new();
        let mut root_tabs = Vec::new();
        let mut next_doc_id = 1usize;
        let mut next_tab_id = 1usize;

        let recovered_untitled = sorted_recovered_untitled(&autosave_files);

        if let Some(p) = cli_path.clone() {
            let name = p
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("Untitled.md")
                .to_owned();
            let disk_entry = disk_files.get(&p);
            let disk_rev = disk_entry.map(|d| d.content_rev);
            let disk_sha = disk_entry.map(|d| d.disk_sha256.clone());
            let (blocks, restored) = resolve_boot_path_blocks(&p, disk_entry, &mut autosave_files);
            let has_custom = settings.document_citations.contains_key(&p);
            let cite_cfg = settings.citation_settings_for_path(Some(&p));
            settings.record_recent_file(p.clone());
            let mut doc = ModelDoc::new(name, Some(p.clone()), blocks, cite_cfg, has_custom);
            doc.base_content_rev = disk_rev;
            doc.base_sha256 = disk_sha;
            let loaded_sidecar = sidecar_files
                .get(&AutosaveModelKey::for_normalized_path(&p))
                .cloned()
                .unwrap_or_default();
            doc.published_posts = loaded_sidecar.published_posts;
            doc.substack_drafts = loaded_sidecar.substack_drafts;
            if restored {
                doc.dirty = true;
                doc.save_state = TabSaveState::Autosaved;
            }
            let did = next_doc_id;
            next_doc_id += 1;
            let tid = next_tab_id;
            next_tab_id += 1;
            docs.insert(did, doc);
            tab_docs.insert(tid, did);
            root_tabs.push(tid);
        } else if recovered_untitled.is_empty() {
            let cite_cfg = settings.citation_settings_for_path(None);
            let doc = ModelDoc::new(
                "Welcome.md".to_owned(),
                None,
                ModelBlock::from_pairs(WELCOME_BLOCKS),
                cite_cfg,
                false,
            );
            let did = next_doc_id;
            next_doc_id += 1;
            let tid = next_tab_id;
            next_tab_id += 1;
            docs.insert(did, doc);
            tab_docs.insert(tid, did);
            root_tabs.push(tid);
        }

        for (slot, entry) in recovered_untitled {
            let cite_cfg = settings.citation_settings_for_path(None);
            let mut doc = ModelDoc::new(
                format!("Untitled-{slot}.md"),
                None,
                entry.blocks,
                cite_cfg,
                false,
            );
            doc.untitled_slot = Some(slot.clone());
            let loaded_sidecar = sidecar_files
                .get(&AutosaveModelKey::Untitled(slot))
                .cloned()
                .unwrap_or_default();
            doc.published_posts = loaded_sidecar.published_posts;
            doc.substack_drafts = loaded_sidecar.substack_drafts;
            doc.dirty = true;
            doc.save_state = TabSaveState::Autosaved;
            let did = next_doc_id;
            next_doc_id += 1;
            let tid = next_tab_id;
            next_tab_id += 1;
            docs.insert(did, doc);
            tab_docs.insert(tid, did);
            root_tabs.push(tid);
        }

        Self {
            docs,
            next_doc_id,
            tab_docs,
            next_tab_id,
            layout: ModelLayout::Leaf {
                id: 1,
                tabs: root_tabs,
                active_tab: 0,
            },
            next_pane_id: 2,
            focused_pane_id: 1,
            settings,
            system_appearance: SystemAppearance::Light,
            saved_workbench_panels: (true, true),
            disk_files,
            next_disk_rev,
            disk_conflicts: BTreeMap::new(),
            dismissed_conflict_hashes: BTreeMap::new(),
            clock_ms,
            autosave_files,
            sidecar_files,
            autosave_io_failing: false,
            autosave_retry_after_ms: None,
            search: ModelSearchState::default(),
            library_filter: LibraryFilter::All,
            palette_clock_secs: INITIAL_PALETTE_CLOCK_SECS,
            personal_words,
            session_ignored: HashSet::new(),
            citation_library,
            firefox_sync_signed_in,
            atproto_session,
            substack_publications,
            app_update: ModelAppUpdateState::default(),
            session_timer: ModelSessionTimer::default(),
            motion_instant_mode: true,
        }
    }

    fn alloc_pane_id(&mut self) -> usize {
        let id = self.next_pane_id;
        self.next_pane_id += 1;
        id
    }

    fn alloc_tab_id(&mut self, doc_id: usize) -> usize {
        let tid = self.next_tab_id;
        self.next_tab_id += 1;
        self.tab_docs.insert(tid, doc_id);
        tid
    }

    pub fn active_tab_id(&self) -> usize {
        let (tabs, active) = self
            .layout
            .find_leaf(self.focused_pane_id)
            .expect("focused model pane exists");
        tabs[active]
    }

    pub fn active_doc_id(&self) -> usize {
        self.tab_docs[&self.active_tab_id()]
    }

    pub fn active_doc(&self) -> &ModelDoc {
        &self.docs[&self.active_doc_id()]
    }

    pub fn active_doc_mut(&mut self) -> &mut ModelDoc {
        let id = self.active_doc_id();
        self.docs.get_mut(&id).expect("active model doc exists")
    }

    /// Returns all `doc_id`s currently open in at least one live workspace tab.
    pub fn live_open_doc_ids(&self) -> BTreeSet<usize> {
        self.layout
            .panes()
            .into_iter()
            .flat_map(|p| p.tabs)
            .filter_map(|tab_id| self.tab_docs.get(&tab_id).copied())
            .collect()
    }

    /// Updates a disk file's modeled content after an external file mutation.
    pub fn update_disk_file(
        &mut self,
        path: PathBuf,
        blocks: Vec<ModelBlock>,
        disk_sha256: String,
    ) {
        self.external_disk_modify(path, blocks, disk_sha256);
    }

    /// Independent naive single-level transclusion oracle for the active document.
    ///
    /// Resolves each `BlockType::Transclusion` block against any open live document first
    /// (Pathway 2: `TransclusionSyncWorker`), falling back to saved `self.disk_files` when
    /// closed (Pathway 1: `FileSyncWorker`). Rejects any target that contains a
    /// `BlockType::Transclusion` block with `TransclusionStatus::NestedTransclusion`.
    pub fn expected_active_doc_materialized(
        &self,
        expected_full_blocks: &[ModelBlock],
    ) -> (
        Vec<ModelBlock>,
        Vec<(usize, folio_ui::app::TransclusionExpansionSnapshot)>,
    ) {
        let active = self.active_doc();
        let base_dir = active.path.as_deref().and_then(std::path::Path::parent);
        let mut mat_blocks = Vec::with_capacity(expected_full_blocks.len());
        let mut transclusions = Vec::new();
        for blk in expected_full_blocks {
            if blk.kind != BlockType::Transclusion {
                mat_blocks.push(blk.clone());
                continue;
            }
            let span_start = mat_blocks.len();
            let target =
                folio_core::parse_transclusion_markdown(blk.text.trim()).unwrap_or_default();
            let resolved = self.resolve_model_transclusion_target(&target, base_dir);
            match &resolved {
                Ok(children) => push_materialized_transclusion_blocks(&mut mat_blocks, blk, children),
                Err(_) => mat_blocks.push(blk.clone()),
            }
            transclusions.push((span_start, resolved));
        }
        (mat_blocks, transclusions)
    }

    /// Maps a logical parent block index in `self.active_doc().blocks` to its materialized
    /// `BlockSumTree` index in `DocumentBuffer`.
    pub fn logical_to_tree_block_idx(&self, logical_idx: usize) -> usize {
        let active = self.active_doc();
        let base_dir = active.path.as_deref().and_then(std::path::Path::parent);
        let mut tree_idx = 0usize;
        for blk in active.blocks.iter().take(logical_idx) {
            if blk.kind == BlockType::Transclusion {
                let target =
                    folio_core::parse_transclusion_markdown(blk.text.trim()).unwrap_or_default();
                let span_len = match self.resolve_model_transclusion_target(&target, base_dir) {
                    Ok(children) => children.len().max(1),
                    Err(_) => 1,
                };
                tree_idx += span_len;
            } else {
                tree_idx += 1;
            }
        }
        tree_idx
    }

    /// Maps a logical insertion/drag gap (`0..=active_doc().blocks.len()`) to its materialized
    /// `BlockSumTree` gap index.
    pub fn logical_to_tree_gap_idx(&self, logical_gap: usize) -> usize {
        self.logical_to_tree_block_idx(logical_gap)
    }

    /// Maps a logical parent block index in `self.active_doc().blocks` to its full materialized
    /// `BlockSumTree` span (`start..end`). Non-transclusion blocks have length `1`.
    pub fn logical_to_tree_block_span(&self, logical_idx: usize) -> std::ops::Range<usize> {
        let start = self.logical_to_tree_block_idx(logical_idx);
        let end = self.logical_to_tree_block_idx(logical_idx + 1);
        start..end.max(start + 1)
    }

    /// Maps a materialized `BlockSumTree` index back to its logical index in
    /// `self.active_doc().blocks`, returning `None` for interior materialized transclusion blocks.
    pub fn tree_to_logical_block_idx(&self, tree_idx: usize) -> Option<usize> {
        let active = self.active_doc();
        let base_dir = active.path.as_deref().and_then(std::path::Path::parent);
        let mut cur = 0usize;
        for (logical_idx, blk) in active.blocks.iter().enumerate() {
            if blk.kind == BlockType::Transclusion {
                let target =
                    folio_core::parse_transclusion_markdown(blk.text.trim()).unwrap_or_default();
                let span_len = match self.resolve_model_transclusion_target(&target, base_dir) {
                    Ok(children) => children.len().max(1),
                    Err(_) => 1,
                };
                if tree_idx >= cur && tree_idx < cur + span_len {
                    return None;
                }
                cur += span_len;
            } else {
                if tree_idx == cur {
                    return Some(logical_idx);
                }
                cur += 1;
            }
        }
        None
    }

    fn resolve_model_transclusion_target(
        &self,
        target: &str,
        base_dir: Option<&std::path::Path>,
    ) -> Result<Vec<(BlockType, String)>, folio_core::TransclusionStatus> {
        let trimmed = target.trim();
        if trimmed.is_empty() {
            return Err(folio_core::TransclusionStatus::Unconfigured);
        }
        let Some(resolved_path) = folio_core::resolve_transclusion_path(trimmed, base_dir) else {
            return Err(folio_core::TransclusionStatus::Missing {
                target: trimmed.to_owned(),
            });
        };
        let target_key = AutosaveModelKey::for_normalized_path(&resolved_path);

        let open_doc_blocks: Option<&[ModelBlock]> = self
            .live_open_doc_ids()
            .into_iter()
            .filter_map(|id| self.docs.get(&id))
            .find(|d| {
                d.path
                    .as_deref()
                    .is_some_and(|p| AutosaveModelKey::for_normalized_path(p) == target_key)
            })
            .map(|d| d.blocks.as_slice());

        let target_blocks: Option<&[ModelBlock]> = open_doc_blocks.or_else(|| {
            self.disk_files
                .iter()
                .find(|(p, _)| AutosaveModelKey::for_normalized_path(p) == target_key)
                .map(|(_, content)| content.blocks.as_slice())
        });

        let Some(blocks) = target_blocks else {
            return Err(folio_core::TransclusionStatus::Missing {
                target: trimmed.to_owned(),
            });
        };
        if blocks.iter().any(|b| b.kind == BlockType::Transclusion) {
            return Err(folio_core::TransclusionStatus::NestedTransclusion {
                target: trimmed.to_owned(),
            });
        }
        let mut expanded: Vec<(BlockType, String)> = blocks
            .iter()
            .filter(|b| b.kind != BlockType::DocumentMetadata)
            .take(folio_core::DEFAULT_MAX_TRANSCLUSION_BLOCKS)
            .map(|b| (b.kind, b.text.clone()))
            .collect();
        if expanded.is_empty() {
            expanded.push((BlockType::Text, String::new()));
        }
        Ok(expanded)
    }

    pub fn pane_id_at_dfs(&self, dfs_idx: usize) -> Option<usize> {
        self.layout.panes().get(dfs_idx).map(|p| p.id)
    }

    fn prune_closed_tabs(&mut self) {
        let live: HashSet<usize> = self
            .layout
            .panes()
            .into_iter()
            .flat_map(|p| p.tabs)
            .collect();
        let mut removed_docs = HashSet::new();
        self.tab_docs.retain(|tid, &mut doc_id| {
            if live.contains(tid) {
                true
            } else {
                removed_docs.insert(doc_id);
                false
            }
        });
        for doc_id in removed_docs {
            let still_open = self.tab_docs.values().any(|&d| d == doc_id);
            if !still_open {
                self.search.remove_doc_ignores(doc_id);
                self.docs.remove(&doc_id);
            }
        }
        self.prune_stale_disk_conflicts();
    }

    fn prune_stale_disk_conflicts(&mut self) {
        let live_keys: BTreeSet<AutosaveModelKey> = self
            .live_open_doc_ids()
            .into_iter()
            .filter_map(|id| self.docs.get(&id))
            .filter_map(|d| d.path.as_deref())
            .map(AutosaveModelKey::for_normalized_path)
            .collect();
        self.disk_conflicts.retain(|k, _| live_keys.contains(k));
        self.dismissed_conflict_hashes
            .retain(|k, _| live_keys.contains(k));
    }

    pub fn sync_search_after_context_change(&mut self, keep_index: Option<usize>) {
        let doc_id = self.active_doc_id();
        let has_script = self.active_doc().has_script_blocks();
        let scope_reset = self.search.reset_script_only_scope_if_prose(has_script);
        let eff_keep = if scope_reset { Some(0) } else { keep_index };
        let (blocks, _) = crate::oracles::expected_reconciled_blocks_and_authors(self);
        let live_uids: HashSet<u64> = blocks.iter().map(|b| b.uid).collect();
        self.search.retain_live_uids(doc_id, &live_uids);
        if (self.settings.panels.outline_open
            && self.settings.left_drawer_tab == LeftDrawer::Search)
            || !self.search.pattern.is_empty()
        {
            self.search
                .sync_focus_on_blocks(doc_id, &blocks, eff_keep);
        }
    }

    pub fn new_tab(&mut self) {
        let id = self.next_doc_id;
        self.next_doc_id += 1;
        let title = format!("Untitled-{id}.md");
        self.docs.insert(
            id,
            ModelDoc::new(
                title,
                None,
                vec![ModelBlock::with_uid(1, BlockType::Heading1, "Untitled")],
                DocumentCitationSettings {
                    citation_style: self.settings.citation_style,
                    placement: self.settings.placement,
                },
                false,
            ),
        );
        let tid = self.alloc_tab_id(id);
        if let Some((tabs, active)) = self.layout.find_leaf_mut(self.focused_pane_id) {
            tabs.push(tid);
            *active = tabs.len() - 1;
        }
        self.sync_search_after_context_change(self.search.focused_idx);
    }

    pub fn open_file(&mut self, path: PathBuf) {
        if let Some((pid, idx)) = self.find_open_tab_for_path(&path) {
            if let Some((tabs, active)) = self.layout.find_leaf_mut(pid)
                && idx < tabs.len()
            {
                *active = idx;
                self.focused_pane_id = pid;
                self.settings.record_recent_file(path);
                self.sync_search_after_context_change(self.search.focused_idx);
            }
            return;
        }
        let id = self.next_doc_id;
        self.next_doc_id += 1;
        let title = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Document.md")
            .to_owned();
        let disk_entry = self.disk_files.get(&path).cloned();
        let disk_rev = disk_entry.as_ref().map(|d| d.content_rev);
        let disk_sha = disk_entry.as_ref().map(|d| d.disk_sha256.clone());
        let auto_key = AutosaveModelKey::Path(path.clone());
        let (blocks, restored) = if let Some(auto) = self.autosave_files.get(&auto_key).cloned() {
            if disk_rev.is_none() || auto.base_content_rev == disk_rev {
                (auto.blocks, true)
            } else {
                self.autosave_files.remove(&auto_key);
                (
                    disk_entry.map_or_else(
                        || vec![ModelBlock::with_uid(1, BlockType::Text, "")],
                        |c| c.blocks,
                    ),
                    false,
                )
            }
        } else {
            (
                disk_entry.map_or_else(
                    || vec![ModelBlock::with_uid(1, BlockType::Text, "")],
                    |c| c.blocks,
                ),
                false,
            )
        };
        let has_custom = self.settings.document_citations.contains_key(&path);
        let cite_cfg = self.settings.citation_settings_for_path(Some(&path));
        let mut doc = ModelDoc::new(title, Some(path.clone()), blocks, cite_cfg, has_custom);
        doc.base_content_rev = disk_rev;
        doc.base_sha256 = disk_sha;
        let loaded_sidecar = self
            .sidecar_files
            .get(&AutosaveModelKey::for_normalized_path(&path))
            .cloned()
            .unwrap_or_default();
        doc.published_posts = loaded_sidecar.published_posts;
        doc.substack_drafts = loaded_sidecar.substack_drafts;
        if restored {
            doc.dirty = true;
            doc.save_state = TabSaveState::Autosaved;
        }
        self.docs.insert(id, doc);
        let tid = self.alloc_tab_id(id);
        if let Some((tabs, active)) = self.layout.find_leaf_mut(self.focused_pane_id) {
            tabs.push(tid);
            *active = tabs.len() - 1;
        }
        self.settings.record_recent_file(path);
        self.sync_search_after_context_change(self.search.focused_idx);
    }

    /// Mirrors `FolioApp::open_local_link_path`: focuses an existing open tab matching the
    /// canonical target path (preferring the currently focused pane, then other panes in DFS
    /// order), or opens a new tab in the focused pane if no tab currently holds that file.
    pub fn open_or_focus_local_link(&mut self, path: PathBuf) {
        if let Some((pid, idx)) = self.find_open_tab_for_path(&path) {
            if let Some((tabs, active)) = self.layout.find_leaf_mut(pid)
                && idx < tabs.len()
            {
                *active = idx;
                self.focused_pane_id = pid;
                self.sync_search_after_context_change(self.search.focused_idx);
            }
            return;
        }
        self.open_file(path);
    }

    fn find_open_tab_for_path(&self, path: &std::path::Path) -> Option<(usize, usize)> {
        let target_canon = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let panes = self.layout.panes();
        let ordered = panes
            .iter()
            .filter(|p| p.id == self.focused_pane_id)
            .chain(panes.iter().filter(|p| p.id != self.focused_pane_id));
        for pane in ordered {
            for (idx, tid) in pane.tabs.iter().enumerate() {
                let open_path = self
                    .tab_docs
                    .get(tid)
                    .and_then(|id| self.docs.get(id))
                    .and_then(|doc| doc.path.as_deref());
                let Some(open_path) = open_path else {
                    continue;
                };
                let open_canon =
                    std::fs::canonicalize(open_path).unwrap_or_else(|_| open_path.to_path_buf());
                if open_canon == target_canon {
                    return Some((pane.id, idx));
                }
            }
        }
        None
    }

    pub fn select_tab(&mut self, pane_dfs_idx: usize, tab_idx: usize) {
        let Some(pid) = self.pane_id_at_dfs(pane_dfs_idx) else {
            return;
        };
        if let Some((tabs, active)) = self.layout.find_leaf_mut(pid)
            && tab_idx < tabs.len()
        {
            *active = tab_idx;
            self.focused_pane_id = pid;
            self.sync_search_after_context_change(self.search.focused_idx);
        }
    }

    pub fn close_tab(&mut self, pane_dfs_idx: usize, tab_idx: usize) {
        let Some(pid) = self.pane_id_at_dfs(pane_dfs_idx) else {
            return;
        };
        let pane_count = self.layout.leaf_count();
        let Some((tabs_len, _)) = self.layout.find_leaf(pid).map(|(t, a)| (t.len(), a)) else {
            return;
        };
        if tab_idx >= tabs_len || (pane_count == 1 && tabs_len == 1) {
            return;
        }
        if let Some((tabs, active)) = self.layout.find_leaf_mut(pid) {
            tabs.remove(tab_idx);
            if !tabs.is_empty() {
                *active = (*active).min(tabs.len() - 1);
            }
        }
        if tabs_len == 1 {
            self.remove_pane_by_id(pid);
        }
        self.prune_closed_tabs();
        self.sync_search_after_context_change(self.search.focused_idx);
    }

    fn remove_pane_by_id(&mut self, pid: usize) {
        let placeholder = ModelLayout::Leaf {
            id: 0,
            tabs: Vec::new(),
            active_tab: 0,
        };
        let old = std::mem::replace(&mut self.layout, placeholder);
        if let Some(next_layout) = old.remove_leaf(pid) {
            self.layout = next_layout;
            if self.focused_pane_id == pid {
                self.focused_pane_id = self.layout.first_leaf_id();
            }
        }
    }

    fn reorder_tab_in_pane(&mut self, from_pid: usize, from_tab: usize, slot: usize) {
        if let Some((tabs, active)) = self.layout.find_leaf_mut(from_pid) {
            let tab = tabs.remove(from_tab);
            let raw_slot = if slot > from_tab { slot - 1 } else { slot };
            let insert_at = raw_slot.min(tabs.len());
            tabs.insert(insert_at, tab);
            *active = insert_at;
        }
        self.focused_pane_id = from_pid;
    }

    pub fn drag_tab(
        &mut self,
        from_pane_dfs: usize,
        from_tab: usize,
        to_pane_dfs: usize,
        zone: SimDropZone,
    ) {
        let Some(from_pid) = self.pane_id_at_dfs(from_pane_dfs) else {
            return;
        };
        let Some(to_pid) = self.pane_id_at_dfs(to_pane_dfs) else {
            return;
        };
        let Some(from_len) = self.layout.find_leaf(from_pid).map(|(t, _)| t.len()) else {
            return;
        };
        if from_tab >= from_len {
            return;
        }
        if let Some((_, active)) = self.layout.find_leaf_mut(from_pid) {
            *active = from_tab;
        }
        self.focused_pane_id = from_pid;
        self.sync_search_after_context_change(self.search.focused_idx);
        if self.layout.leaf_count() == 1 && from_len <= 1 {
            return;
        }
        if from_pid == to_pid {
            match zone {
                SimDropZone::Center => return,
                SimDropZone::TabSlot(slot) => {
                    self.reorder_tab_in_pane(from_pid, from_tab, slot);
                    return;
                }
                _ if from_len <= 1 => return,
                _ => {}
            }
        }
        let dragged_tab = {
            let (tabs, active) = self
                .layout
                .find_leaf_mut(from_pid)
                .expect("from_pid exists");
            let t = tabs.remove(from_tab);
            if !tabs.is_empty() {
                *active = (*active).min(tabs.len() - 1);
            }
            t
        };
        let target_focus = self.place_dragged_tab(to_pid, dragged_tab, zone);
        if from_pid != target_focus
            && self
                .layout
                .find_leaf(from_pid)
                .is_some_and(|(tabs, _)| tabs.is_empty())
        {
            self.remove_pane_by_id(from_pid);
        }
        self.focused_pane_id = target_focus;
        self.sync_search_after_context_change(self.search.focused_idx);
    }

    fn place_dragged_tab(&mut self, to_pid: usize, dragged_tab: usize, zone: SimDropZone) -> usize {
        match zone {
            SimDropZone::Center => {
                if let Some((tabs, active)) = self.layout.find_leaf_mut(to_pid) {
                    tabs.push(dragged_tab);
                    *active = tabs.len() - 1;
                }
                to_pid
            }
            SimDropZone::TabSlot(slot) => {
                if let Some((tabs, active)) = self.layout.find_leaf_mut(to_pid) {
                    let idx = slot.min(tabs.len());
                    tabs.insert(idx, dragged_tab);
                    *active = idx;
                }
                to_pid
            }
            SimDropZone::Left | SimDropZone::Right | SimDropZone::Top | SimDropZone::Bottom => {
                let (axis, place_first) = match zone {
                    SimDropZone::Left => (SplitAxis::Vertical, true),
                    SimDropZone::Right => (SplitAxis::Vertical, false),
                    SimDropZone::Top => (SplitAxis::Horizontal, true),
                    SimDropZone::Bottom => (SplitAxis::Horizontal, false),
                    _ => unreachable!(),
                };
                let new_id = self.alloc_pane_id();
                let new_leaf = ModelLayout::Leaf {
                    id: new_id,
                    tabs: vec![dragged_tab],
                    active_tab: 0,
                };
                self.layout.split_leaf(to_pid, axis, place_first, new_leaf);
                new_id
            }
        }
    }

    pub fn split_focused_keyboard(&mut self, vertical: bool) {
        let doc_id = self.active_doc_id();
        let new_tab_id = self.alloc_tab_id(doc_id);
        let axis = if vertical {
            SplitAxis::Vertical
        } else {
            SplitAxis::Horizontal
        };
        let new_id = self.alloc_pane_id();
        let new_leaf = ModelLayout::Leaf {
            id: new_id,
            tabs: vec![new_tab_id],
            active_tab: 0,
        };
        self.layout
            .split_leaf(self.focused_pane_id, axis, false, new_leaf);
        self.focused_pane_id = new_id;
    }

    pub fn focus_next_pane(&mut self) {
        let panes = self.layout.panes();
        let cur_idx = panes
            .iter()
            .position(|p| p.id == self.focused_pane_id)
            .unwrap_or(0);
        let next_id = panes[(cur_idx + 1) % panes.len()].id;
        if next_id != self.focused_pane_id {
            self.focused_pane_id = next_id;
            self.sync_search_after_context_change(self.search.focused_idx);
        }
    }

    pub fn focus_pane(&mut self, pane_dfs_idx: usize) {
        if let Some(pid) = self.pane_id_at_dfs(pane_dfs_idx) {
            let changed = self.focused_pane_id != pid;
            self.focused_pane_id = pid;
            if changed {
                self.sync_search_after_context_change(self.search.focused_idx);
            }
        }
    }

    pub fn next_tab_in_focused_pane(&mut self) {
        if let Some((tabs, active)) = self.layout.find_leaf_mut(self.focused_pane_id)
            && tabs.len() > 1
        {
            *active = (*active + 1) % tabs.len();
            self.sync_search_after_context_change(self.search.focused_idx);
        }
    }

    pub fn close_current_pane(&mut self) {
        if self.layout.leaf_count() <= 1 {
            return;
        }
        self.remove_pane_by_id(self.focused_pane_id);
        self.prune_closed_tabs();
        self.sync_search_after_context_change(self.search.focused_idx);
    }

    pub fn keep_only_current_pane(&mut self) {
        if let Some(leaf) = self.layout.clone_leaf(self.focused_pane_id) {
            self.layout = leaf;
            self.prune_closed_tabs();
            self.sync_search_after_context_change(self.search.focused_idx);
        }
    }

    pub fn save_active_to(&mut self, path: PathBuf) {
        let doc_id = self.active_doc_id();
        self.save_doc_to(doc_id, path);
    }

    pub fn save_doc_to(&mut self, doc_id: usize, path: PathBuf) {
        let new_title = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Document.md")
            .to_owned();
        let new_rev = self.next_disk_rev;
        self.next_disk_rev += 1;
        let old_auto_key = self.docs.get(&doc_id).and_then(|d| {
            if let Some(ref p) = d.path {
                Some(AutosaveModelKey::Path(p.clone()))
            } else {
                d.untitled_slot
                    .as_ref()
                    .map(|s| AutosaveModelKey::Untitled(s.clone()))
            }
        });
        let old_sidecar_key = self.docs.get(&doc_id).and_then(|d| {
            if let Some(ref p) = d.path {
                Some(AutosaveModelKey::for_normalized_path(p))
            } else {
                d.untitled_slot
                    .as_ref()
                    .map(|s| AutosaveModelKey::Untitled(s.clone()))
            }
        });
        let target_canon =
            std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        let live_open_ids: BTreeSet<usize> = self.tab_docs.values().copied().collect();
        let conflicting: Vec<usize> = live_open_ids
            .into_iter()
            .filter(|&other_id| {
                other_id != doc_id
                    && self
                        .docs
                        .get(&other_id)
                        .and_then(|d| d.path.as_deref())
                        .is_some_and(|p| {
                            std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
                                == target_canon
                        })
            })
            .collect();
        let existing_path_auto = self
            .autosave_files
            .get(&AutosaveModelKey::Path(path.clone()))
            .cloned();
        for other_id in conflicting {
            let is_dirty = self.docs.get(&other_id).is_some_and(|d| d.dirty);
            let has_sidecar = self
                .docs
                .get(&other_id)
                .is_some_and(|d| !d.published_posts.is_empty() || !d.substack_drafts.is_empty());
            let new_slot = (is_dirty || has_sidecar).then(|| self.alloc_free_untitled_slot());
            let mut other_sidecar = ModelSidecar::default();
            if let Some(other) = self.docs.get_mut(&other_id) {
                other.path = None;
                other.base_content_rev = None;
                other.untitled_slot = new_slot.clone();
                other_sidecar = ModelSidecar {
                    published_posts: other.published_posts.clone(),
                    substack_drafts: other.substack_drafts.clone(),
                };
            }
            if is_dirty
                && let (Some(slot), Some(entry)) = (new_slot.as_ref(), existing_path_auto.clone())
            {
                self.autosave_files
                    .insert(AutosaveModelKey::Untitled(slot.clone()), entry);
            }
            if !other_sidecar.is_empty()
                && let Some(slot) = new_slot
            {
                self.sidecar_files
                    .insert(AutosaveModelKey::Untitled(slot), other_sidecar);
            }
        }
        if let Some(k) = old_auto_key {
            self.autosave_files.remove(&k);
        }
        self.autosave_files
            .remove(&AutosaveModelKey::Path(path.clone()));
        let Some((blocks, custom_cfg, doc_sidecar, saved_sha)) =
            self.docs.get_mut(&doc_id).map(|doc| {
                let saved_sha = if doc.dirty {
                    format!("model-saved-{new_rev}")
                } else {
                    doc.base_sha256
                        .clone()
                        .unwrap_or_else(|| format!("model-saved-{new_rev}"))
                };
                doc.path = Some(path.clone());
                doc.untitled_slot = None;
                doc.title = new_title;
                doc.dirty = false;
                doc.save_state = TabSaveState::Clean;
                doc.base_content_rev = Some(new_rev);
                doc.base_sha256 = Some(saved_sha.clone());
                doc.oldest_unautosaved_ms = None;
                doc.autosave_retry_after_ms = None;
                doc.autosave_consecutive_failures = 0;
                doc.autosave_always_on_since_dirty = true;
                doc.committed_history.clear();
                let cfg = doc
                    .has_custom_citations
                    .then_some(DocumentCitationSettings {
                        citation_style: doc.citation_style,
                        placement: doc.placement,
                    });
                let sidecar = ModelSidecar {
                    published_posts: doc.published_posts.clone(),
                    substack_drafts: doc.substack_drafts.clone(),
                };
                (doc.blocks.clone(), cfg, sidecar, saved_sha)
            })
        else {
            return;
        };
        let new_sidecar_key = AutosaveModelKey::for_normalized_path(&path);
        self.disk_conflicts.remove(&new_sidecar_key);
        self.dismissed_conflict_hashes.remove(&new_sidecar_key);
        self.prune_stale_disk_conflicts();
        if doc_sidecar.is_empty() {
            self.sidecar_files.remove(&new_sidecar_key);
        } else {
            self.sidecar_files.insert(new_sidecar_key.clone(), doc_sidecar);
        }
        if let Some(prev) = old_sidecar_key
            && matches!(prev, AutosaveModelKey::Untitled(_))
            && prev != new_sidecar_key
        {
            self.sidecar_files.remove(&prev);
        }
        self.disk_files.insert(
            path.clone(),
            DiskFileContent {
                blocks,
                content_rev: new_rev,
                disk_sha256: saved_sha,
            },
        );
        if let Some(cfg) = custom_cfg {
            self.settings
                .set_document_citation_settings(path.clone(), cfg);
        }
        self.clear_retry_backoff_if_no_overdue_doc();
        self.settings.record_recent_file(path);
    }

    pub fn doc_mutation_seqs(&self) -> BTreeMap<usize, u64> {
        self.docs
            .iter()
            .map(|(&id, d)| (id, d.mutation_seq))
            .collect()
    }

    fn alloc_free_untitled_slot(&self) -> String {
        let mut max_n = 0u64;
        for doc in self.docs.values() {
            if let Some(ref slot) = doc.untitled_slot
                && let Ok(n) = slot.parse::<u64>()
            {
                max_n = max_n.max(n);
            }
        }
        for key in self.autosave_files.keys().chain(self.sidecar_files.keys()) {
            if let AutosaveModelKey::Untitled(slot) = key
                && let Ok(n) = slot.parse::<u64>()
            {
                max_n = max_n.max(n);
            }
        }
        (max_n + 1).to_string()
    }

    pub fn record_published_post(&mut self, doc_id: usize, link: PublishedPostLink) {
        if !self.docs.contains_key(&doc_id) {
            return;
        }
        let needs_slot = self
            .docs
            .get(&doc_id)
            .is_some_and(|d| d.path.is_none() && d.untitled_slot.is_none());
        let allocated = needs_slot.then(|| self.alloc_free_untitled_slot());
        let Some(doc) = self.docs.get_mut(&doc_id) else {
            return;
        };
        if let Some(slot) = allocated {
            doc.untitled_slot = Some(slot);
        }
        doc.published_posts
            .insert(link.publication_uri.clone(), link);
        let key = if let Some(ref p) = doc.path {
            AutosaveModelKey::for_normalized_path(p)
        } else if let Some(ref slot) = doc.untitled_slot {
            AutosaveModelKey::Untitled(slot.clone())
        } else {
            return;
        };
        let sidecar = ModelSidecar {
            published_posts: doc.published_posts.clone(),
            substack_drafts: doc.substack_drafts.clone(),
        };
        self.sidecar_files.insert(key, sidecar);
    }

    pub fn record_substack_draft(&mut self, doc_id: usize, link: SubstackDraftLink) {
        if !self.docs.contains_key(&doc_id) {
            return;
        }
        let needs_slot = self
            .docs
            .get(&doc_id)
            .is_some_and(|d| d.path.is_none() && d.untitled_slot.is_none());
        let allocated = needs_slot.then(|| self.alloc_free_untitled_slot());
        let Some(doc) = self.docs.get_mut(&doc_id) else {
            return;
        };
        if let Some(slot) = allocated {
            doc.untitled_slot = Some(slot);
        }
        doc.substack_drafts
            .insert(link.publication_url.clone(), link);
        let key = if let Some(ref p) = doc.path {
            AutosaveModelKey::for_normalized_path(p)
        } else if let Some(ref slot) = doc.untitled_slot {
            AutosaveModelKey::Untitled(slot.clone())
        } else {
            return;
        };
        let sidecar = ModelSidecar {
            published_posts: doc.published_posts.clone(),
            substack_drafts: doc.substack_drafts.clone(),
        };
        self.sidecar_files.insert(key, sidecar);
    }

    pub fn sync_edited_docs_after_step(&mut self, prev_seqs: &BTreeMap<usize, u64>) {
        let edited_ids: Vec<usize> = self
            .docs
            .iter()
            .filter_map(|(&id, doc)| {
                let prev = prev_seqs.get(&id).copied().unwrap_or(0);
                (doc.mutation_seq > prev).then_some(id)
            })
            .collect();
        let now_ms = self.clock_ms;
        let autosave_on = self.settings.writing.autosave_enabled;
        let mut total_word_delta = 0i64;
        for id in edited_ids {
            let needs_slot = self
                .docs
                .get(&id)
                .is_some_and(|d| d.path.is_none() && d.untitled_slot.is_none());
            let allocated = needs_slot.then(|| self.alloc_free_untitled_slot());
            if let Some(doc) = self.docs.get_mut(&id) {
                if let Some(slot) = allocated {
                    doc.untitled_slot = Some(slot);
                }
                let new_words: usize = doc.blocks.iter().map(ModelBlock::word_count).sum();
                total_word_delta = total_word_delta
                    .saturating_add(new_words as i64 - doc.last_word_count as i64);
                doc.last_word_count = new_words;
                doc.dirty = true;
                doc.save_state = TabSaveState::Dirty;
                if doc.oldest_unautosaved_ms.is_none() {
                    doc.oldest_unautosaved_ms = Some(now_ms);
                    doc.autosave_retry_after_ms = None;
                    doc.autosave_consecutive_failures = 0;
                    doc.autosave_always_on_since_dirty = autosave_on;
                } else if !autosave_on {
                    doc.autosave_always_on_since_dirty = false;
                }
                doc.committed_history.push((now_ms, doc.blocks.clone()));
            }
        }
        if total_word_delta != 0 {
            self.session_timer.record_word_delta(total_word_delta);
        }
    }

    pub fn remove_substack_publication(&mut self, id: &str) {
        self.substack_publications.retain(|p| p.id != id);
    }

    pub fn flush_due_autosaves(&mut self) {
        if !self.settings.writing.autosave_enabled {
            return;
        }
        let open_doc_ids: BTreeSet<usize> = self.tab_docs.values().copied().collect();
        let now_ms = self.clock_ms;
        self.autosave_retry_after_ms = None;
        let mut to_flush = Vec::new();
        for &doc_id in &open_doc_ids {
            if let Some(doc) = self.docs.get(&doc_id)
                && doc.autosave_deadline_ms().is_some_and(|dl| now_ms >= dl)
            {
                to_flush.push(doc_id);
            }
        }
        let mut any_failed = false;
        for doc_id in to_flush {
            let needs_slot = self
                .docs
                .get(&doc_id)
                .is_some_and(|d| d.path.is_none() && d.untitled_slot.is_none());
            let allocated = needs_slot.then(|| self.alloc_free_untitled_slot());
            if let Some(doc) = self.docs.get_mut(&doc_id) {
                if let Some(slot) = allocated {
                    doc.untitled_slot = Some(slot);
                }
                if self.autosave_io_failing {
                    doc.autosave_always_on_since_dirty = false;
                    doc.autosave_consecutive_failures =
                        doc.autosave_consecutive_failures.saturating_add(1);
                    let shift = doc.autosave_consecutive_failures.saturating_sub(1).min(30);
                    let backoff = AUTOSAVE_IO_BUDGET_MS
                        .saturating_mul(1u64 << shift)
                        .min(30_000);
                    doc.autosave_retry_after_ms = Some(now_ms.saturating_add(backoff));
                    any_failed = true;
                    continue;
                }
                let key = if let Some(ref p) = doc.path {
                    AutosaveModelKey::Path(p.clone())
                } else if let Some(ref slot) = doc.untitled_slot {
                    AutosaveModelKey::Untitled(slot.clone())
                } else {
                    continue;
                };
                self.autosave_files.insert(
                    key,
                    AutosaveModelEntry {
                        blocks: doc.blocks.clone(),
                        base_content_rev: doc.base_content_rev,
                    },
                );
                doc.save_state = TabSaveState::Autosaved;
                doc.oldest_unautosaved_ms = None;
                doc.autosave_retry_after_ms = None;
                doc.autosave_consecutive_failures = 0;
                doc.autosave_always_on_since_dirty = true;
            }
        }
        if any_failed {
            self.autosave_retry_after_ms = Some(now_ms.saturating_add(AUTOSAVE_IO_BUDGET_MS));
        }
    }

    pub fn advance_clock_ms(&mut self, delta_ms: u64) {
        let end = self.clock_ms.saturating_add(delta_ms);
        while let Some(next_deadline) = self.earliest_autosave_deadline_ms() {
            if next_deadline > end {
                break;
            }
            self.clock_ms = next_deadline;
            self.flush_due_autosaves();
        }
        self.clock_ms = end;
    }

    pub fn set_autosave_io_failing(&mut self, failing: bool) {
        self.autosave_io_failing = failing;
    }

    fn clear_retry_backoff_if_no_overdue_doc(&mut self) {
        let now_ms = self.clock_ms;
        let open_doc_ids: BTreeSet<usize> = self.tab_docs.values().copied().collect();
        let any_overdue = open_doc_ids.iter().any(|id| {
            self.docs
                .get(id)
                .is_some_and(|d| d.autosave_deadline_ms().is_some_and(|dl| now_ms >= dl))
        });
        if !any_overdue {
            self.autosave_retry_after_ms = None;
        }
    }

    pub fn set_autosave_enabled(&mut self, enabled: bool) {
        self.settings.writing.autosave_enabled = enabled;
        if !enabled {
            for doc in self.docs.values_mut() {
                if doc.save_state == TabSaveState::Dirty {
                    doc.autosave_always_on_since_dirty = false;
                }
            }
        } else {
            self.flush_due_autosaves();
        }
    }

    pub fn external_disk_modify(
        &mut self,
        path: PathBuf,
        blocks: Vec<ModelBlock>,
        disk_sha256: String,
    ) {
        let rev = self.next_disk_rev;
        self.next_disk_rev += 1;
        let key = AutosaveModelKey::for_normalized_path(&path);
        self.disk_files.insert(
            path,
            DiskFileContent {
                blocks: blocks.clone(),
                content_rev: rev,
                disk_sha256: disk_sha256.clone(),
            },
        );

        let matching_open_ids: Vec<usize> = self
            .live_open_doc_ids()
            .into_iter()
            .filter(|id| {
                self.docs.get(id).and_then(|d| d.path.as_deref()).is_some_and(
                    |p| AutosaveModelKey::for_normalized_path(p) == key,
                )
            })
            .collect();

        let mut any_reloaded = false;
        let mut any_dirty_conflict = false;
        for doc_id in matching_open_ids {
            let Some(doc) = self.docs.get_mut(&doc_id) else {
                continue;
            };
            if doc.base_sha256.as_deref() == Some(disk_sha256.as_str()) {
                continue;
            }
            if doc.dirty {
                any_dirty_conflict = true;
            } else {
                doc.replace_blocks_from_external_reload(blocks.clone(), rev, disk_sha256.clone());
                self.search.remove_doc_ignores(doc_id);
                any_reloaded = true;
            }
        }
        if any_reloaded {
            self.disk_conflicts.remove(&key);
            self.dismissed_conflict_hashes.remove(&key);
            self.sync_search_after_context_change(self.search.focused_idx);
        } else if any_dirty_conflict
            && self.dismissed_conflict_hashes.get(&key).map(String::as_str)
                != Some(disk_sha256.as_str())
        {
            self.disk_conflicts.insert(key, disk_sha256);
        }
    }

    pub fn resolve_disk_conflict(&mut self, canon_path: &std::path::Path, reload: bool) {
        let key = AutosaveModelKey::for_normalized_path(canon_path);
        let Some(conflict_sha) = self.disk_conflicts.remove(&key) else {
            return;
        };
        if !reload {
            self.dismissed_conflict_hashes.insert(key, conflict_sha);
            return;
        }
        self.dismissed_conflict_hashes.remove(&key);
        let disk_entry = self
            .disk_files
            .iter()
            .find(|(p, _)| AutosaveModelKey::for_normalized_path(p) == key)
            .map(|(p, c)| (p.clone(), c.clone()));
        let Some((disk_path, entry)) = disk_entry else {
            return;
        };
        self.autosave_files.remove(&AutosaveModelKey::Path(disk_path));
        self.autosave_files.remove(&key);
        let matching_open_ids: Vec<usize> = self
            .live_open_doc_ids()
            .into_iter()
            .filter(|id| {
                self.docs.get(id).and_then(|d| d.path.as_deref()).is_some_and(
                    |p| AutosaveModelKey::for_normalized_path(p) == key,
                )
            })
            .collect();
        for doc_id in matching_open_ids {
            if let Some(doc) = self.docs.get_mut(&doc_id) {
                doc.replace_blocks_from_external_reload(
                    entry.blocks.clone(),
                    entry.content_rev,
                    entry.disk_sha256.clone(),
                );
                self.search.remove_doc_ignores(doc_id);
            }
        }
        self.clear_retry_backoff_if_no_overdue_doc();
        self.sync_search_after_context_change(self.search.focused_idx);
    }

    pub fn expected_disk_conflict_keys(&self) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = self
            .disk_conflicts
            .keys()
            .filter_map(|k| match k {
                AutosaveModelKey::Path(p) => Some(p.clone()),
                AutosaveModelKey::Untitled(_) => None,
            })
            .collect();
        out.sort();
        out
    }

    pub fn tab_doc_id_at(&self, pane_dfs_idx: usize, tab_idx: usize) -> Option<usize> {
        let pid = self.pane_id_at_dfs(pane_dfs_idx)?;
        let (tabs, _) = self.layout.find_leaf(pid)?;
        let tid = *tabs.get(tab_idx)?;
        self.tab_docs.get(&tid).copied()
    }

    pub fn would_close_tab_prompt(&self, pane_dfs_idx: usize, tab_idx: usize) -> bool {
        let Some(pid) = self.pane_id_at_dfs(pane_dfs_idx) else {
            return false;
        };
        let pane_count = self.layout.leaf_count();
        let Some((tabs, _)) = self.layout.find_leaf(pid) else {
            return false;
        };
        if tab_idx >= tabs.len() || (pane_count == 1 && tabs.len() == 1) {
            return false;
        }
        let tid = tabs[tab_idx];
        let Some(&doc_id) = self.tab_docs.get(&tid) else {
            return false;
        };
        let ref_count = self.tab_docs.values().filter(|&&d| d == doc_id).count();
        ref_count == 1 && self.docs.get(&doc_id).is_some_and(|d| d.dirty)
    }

    pub fn open_dirty_doc_ids(&self) -> Vec<usize> {
        self.dirty_docs_closed_by_panes(|_| false)
    }

    pub fn dirty_docs_closed_by_close_pane(&self) -> Vec<usize> {
        if self.layout.leaf_count() <= 1 {
            return Vec::new();
        }
        let target = self.focused_pane_id;
        self.dirty_docs_closed_by_panes(|pid| pid != target)
    }

    pub fn dirty_docs_closed_by_keep_only_pane(&self) -> Vec<usize> {
        if self.layout.leaf_count() <= 1 {
            return Vec::new();
        }
        let keep = self.focused_pane_id;
        self.dirty_docs_closed_by_panes(|pid| pid == keep)
    }

    fn dirty_docs_closed_by_panes(&self, keep_pane: impl Fn(usize) -> bool) -> Vec<usize> {
        let surviving: HashSet<usize> = self
            .layout
            .panes()
            .into_iter()
            .filter(|pane| keep_pane(pane.id))
            .flat_map(|pane| pane.tabs)
            .filter_map(|tid| self.tab_docs.get(&tid).copied())
            .collect();
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for pane in self.layout.panes() {
            if keep_pane(pane.id) {
                continue;
            }
            for tid in pane.tabs {
                if let Some(&doc_id) = self.tab_docs.get(&tid)
                    && !surviving.contains(&doc_id)
                    && seen.insert(doc_id)
                    && self.docs.get(&doc_id).is_some_and(|d| d.dirty)
                {
                    out.push(doc_id);
                }
            }
        }
        out
    }

    pub fn discard_autosave_for_doc(&mut self, doc_id: usize) {
        if let Some(doc) = self.docs.get_mut(&doc_id) {
            if let Some(ref p) = doc.path {
                self.autosave_files
                    .remove(&AutosaveModelKey::Path(p.clone()));
            } else {
                if let Some(ref slot) = doc.untitled_slot {
                    self.autosave_files
                        .remove(&AutosaveModelKey::Untitled(slot.clone()));
                    self.sidecar_files
                        .remove(&AutosaveModelKey::Untitled(slot.clone()));
                }
                doc.published_posts.clear();
                doc.substack_drafts.clear();
            }
            doc.dirty = false;
            doc.save_state = TabSaveState::Clean;
            doc.oldest_unautosaved_ms = None;
            doc.autosave_retry_after_ms = None;
            doc.autosave_consecutive_failures = 0;
            doc.committed_history.clear();
        }
        self.clear_retry_backoff_if_no_overdue_doc();
    }

    pub fn earliest_autosave_deadline_ms(&self) -> Option<u64> {
        if !self.settings.writing.autosave_enabled {
            return None;
        }
        let open_doc_ids: BTreeSet<usize> = self.tab_docs.values().copied().collect();
        let min_deadline = open_doc_ids
            .iter()
            .filter_map(|id| self.docs.get(id)?.autosave_deadline_ms())
            .min()?;
        Some(match self.autosave_retry_after_ms {
            Some(retry_ms) => min_deadline.max(retry_ms),
            None => min_deadline,
        })
    }

    pub fn has_pending_autosave(&self) -> bool {
        let open_doc_ids: BTreeSet<usize> = self.tab_docs.values().copied().collect();
        open_doc_ids.iter().any(|id| {
            self.docs
                .get(id)
                .is_some_and(|d| d.save_state == TabSaveState::Dirty)
        })
    }

    pub fn pre_crash_durability_snapshot(&self) -> Vec<PreCrashDocDurability> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for pane in self.layout.panes() {
            for tid in pane.tabs {
                let Some(&doc_id) = self.tab_docs.get(&tid) else {
                    continue;
                };
                if !seen.insert(doc_id) {
                    continue;
                }
                let Some(doc) = self.docs.get(&doc_id) else {
                    continue;
                };
                let Some(key) = (if let Some(ref p) = doc.path {
                    Some(AutosaveModelKey::Path(p.clone()))
                } else {
                    doc.untitled_slot
                        .as_ref()
                        .map(|s| AutosaveModelKey::Untitled(s.clone()))
                }) else {
                    continue;
                };
                out.push(PreCrashDocDurability {
                    key,
                    untitled_slot: doc.untitled_slot.clone(),
                    oldest_unautosaved_ms: doc.oldest_unautosaved_ms,
                    autosave_always_on_since_dirty: doc.autosave_always_on_since_dirty,
                    committed_history: doc.committed_history.clone(),
                });
            }
        }
        out
    }

    pub fn set_keymap_mode(&mut self, mode: KeymapMode) {
        self.settings.keymap_mode = mode;
    }

    pub fn add_personal_word(&mut self, word: &str) {
        let norm = normalize_word_entry(word);
        if !norm.is_empty() {
            self.personal_words.insert(norm);
        }
    }

    pub fn ignore_word_in_session(&mut self, word: &str) {
        let norm = normalize_word_entry(word);
        if !norm.is_empty() {
            self.session_ignored.insert(norm.to_lowercase());
            self.session_ignored.insert(norm);
        }
    }

    pub fn patch_citation_metadata(&mut self, cite_key: &str, patch: &MetadataUpdate) {
        if let Some(entry) = self.citation_library.get_mut(cite_key) {
            if let Some(ref t) = patch.title {
                entry.title = t.clone();
            }
            if let Some(ref authors) = patch.authors {
                entry.authors = authors.clone();
            }
            if let Some(enriched) = patch.enriched {
                entry.enriched = enriched;
            }
        }
    }

    pub fn forget_url(&mut self, url: &str) {
        self.citation_library.retain(|_, c| c.url != url);
    }

    pub fn forget_domain(&mut self, url_or_domain: &str) {
        let dom = normalize_domain(url_or_domain);
        self.citation_library
            .retain(|_, c| !folio_cite::domain_matches(&c.domain(), &dom));
    }

    pub fn expected_panes_view(&self) -> Vec<ExpectedPaneView> {
        self.layout
            .panes()
            .into_iter()
            .map(|p| {
                let mut tabs = Vec::with_capacity(p.tabs.len());
                let mut tab_save_states = Vec::with_capacity(p.tabs.len());
                for tid in &p.tabs {
                    let doc_id = self.tab_docs[tid];
                    let d = &self.docs[&doc_id];
                    tabs.push((d.title.clone(), d.dirty));
                    tab_save_states.push(d.save_state);
                }
                ExpectedPaneView {
                    rect: p.rect,
                    tabs,
                    tab_save_states,
                    active_tab: p.active_tab,
                }
            })
            .collect()
    }

    pub fn focused_pane_dfs_idx(&self) -> usize {
        self.layout
            .panes()
            .iter()
            .position(|p| p.id == self.focused_pane_id)
            .expect("focused model pane in layout")
    }

    pub fn set_left_drawer(&mut self, drawer: LeftDrawer) {
        self.settings.panels.outline_open = true;
        self.settings.left_drawer_tab = drawer;
        if drawer == LeftDrawer::Search && self.search.focused_idx.is_none() {
            self.sync_search_after_context_change(None);
        }
    }

    pub fn open_search_panel(&mut self, replace: bool) {
        self.search.mode = if replace {
            SearchPanelMode::Replace
        } else {
            SearchPanelMode::Find
        };
        self.settings.panels.outline_open = true;
        self.settings.left_drawer_tab = LeftDrawer::Search;
        self.sync_search_after_context_change(self.search.focused_idx);
    }

    pub fn set_right_drawer(&mut self, drawer: RightDrawer) {
        self.settings.panels.right_panel_open = true;
        self.settings.right_drawer_tab = drawer;
    }

    pub fn set_show_page_breaks(&mut self, enabled: bool) {
        self.settings.canvas_guides.show_page_breaks = enabled;
    }

    pub fn set_show_script_page_breaks(&mut self, enabled: bool) {
        self.settings.canvas_guides.show_script_page_breaks = enabled;
    }

    pub fn toggle_page_breaks(&mut self) {
        self.settings.canvas_guides.show_page_breaks =
            !self.settings.canvas_guides.show_page_breaks;
    }

    pub fn focused_pane_tab_count(&self) -> usize {
        self.layout
            .find_leaf(self.focused_pane_id)
            .map_or(0, |(tabs, _)| tabs.len())
    }

    pub fn set_library_filter(&mut self, filter: LibraryFilter) {
        self.library_filter = filter;
    }

    pub fn set_hide_status_bar_in_focus(&mut self, enabled: bool) {
        self.settings.focus_chrome.hide_status_bar_in_focus = enabled;
    }

    pub fn set_show_status_bar(&mut self, enabled: bool) {
        self.settings.show_status_bar = enabled;
    }

    pub fn cycle_focus_dimming(&mut self) {
        self.settings.focus_dimming = match self.settings.focus_dimming {
            FocusDimmingMode::Off => FocusDimmingMode::Paragraph,
            FocusDimmingMode::Paragraph => FocusDimmingMode::Sentence,
            FocusDimmingMode::Sentence => FocusDimmingMode::Off,
        };
    }

    pub fn step_font_size(&mut self, delta: f32) {
        self.settings.font_size_px = (self.settings.font_size_px + delta).clamp(12.0, 28.0);
    }

    pub fn advance_palette_clock_hours(&mut self, hours: u64) {
        self.palette_clock_secs = self
            .palette_clock_secs
            .saturating_add(hours.saturating_mul(3600));
    }

    pub fn record_palette_usage(&mut self, id: PaletteCommandId) {
        let key = id.spec().key.to_owned();
        let entry = self
            .settings
            .command_palette_usage
            .entry(key)
            .or_insert(PaletteUsageEntry {
                count: 0,
                last_used_secs: 0,
            });
        entry.count = entry.count.saturating_add(1);
        entry.last_used_secs = self.palette_clock_secs;
    }

    pub fn record_block_type_usage(&mut self, bt: BlockType) {
        folio_ui::block_picker::record_block_type_usage(
            &mut self.settings.block_type_usage,
            bt,
            self.palette_clock_secs,
        );
    }

    pub fn is_atproto_publish_available(&self) -> bool {
        self.atproto_session.is_some()
            && self.settings.integrations.publishing.atproto_publishing_enabled
    }

    pub fn is_substack_publish_available(&self) -> bool {
        !self.substack_publications.is_empty()
            && self
                .settings
                .integrations
                .publishing
                .substack_publishing_enabled
    }

    pub fn is_publish_available(&self) -> bool {
        self.is_atproto_publish_available() || self.is_substack_publish_available()
    }

    pub fn is_firefox_sync_timer_active(&self) -> bool {
        self.firefox_sync_signed_in && self.settings.integrations.firefox_sync_enabled
    }

    pub fn expected_initial_checked_publications(&self) -> BTreeSet<String> {
        let mut live_ids = BTreeSet::new();
        if self.is_atproto_publish_available()
            && let Some(ref session) = self.atproto_session
        {
            for p in &session.publications {
                live_ids.insert(p.at_uri.clone());
            }
        }
        if self.is_substack_publish_available() {
            for p in &self.substack_publications {
                live_ids.insert(p.id.clone());
            }
        }
        let intersection: BTreeSet<String> = self
            .settings
            .integrations
            .default_publish_publications
            .iter()
            .filter(|u| live_ids.contains(*u))
            .cloned()
            .collect();
        if intersection.is_empty() {
            live_ids
        } else {
            intersection
        }
    }

    pub fn set_local_firefox_archive_enabled(&mut self, enabled: bool) {
        self.settings.integrations.local_firefox_archive_enabled = enabled;
    }

    pub fn set_local_chrome_archive_enabled(&mut self, enabled: bool) {
        self.settings.integrations.local_chrome_archive_enabled = enabled;
    }

    pub fn set_auto_check_updates(&mut self, enabled: bool) {
        self.settings.integrations.updates.auto_check_updates = enabled;
    }

    pub fn set_firefox_sync_enabled(&mut self, enabled: bool) {
        self.settings.integrations.firefox_sync_enabled = enabled;
    }

    pub fn set_atproto_publishing_enabled(&mut self, enabled: bool) {
        self.settings.integrations.publishing.atproto_publishing_enabled = enabled;
    }

    pub fn set_substack_publishing_enabled(&mut self, enabled: bool) {
        self.settings.integrations.publishing.substack_publishing_enabled = enabled;
    }

    pub fn set_default_publish_publications(&mut self, uris: Vec<String>) {
        self.settings.integrations.default_publish_publications = uris;
        self.settings.integrations = self.settings.integrations.clone().sanitized();
    }

    pub fn set_publication_format_override(&mut self, uri: &str, format: PublicationFormat) {
        if let Some(ref mut session) = self.atproto_session
            && let Some(pub_rec) = session.publications.iter_mut().find(|p| p.at_uri == uri)
        {
            pub_rec.format_override = Some(format);
        }
    }

    pub fn toggle_workbench(&mut self) {
        if self.settings.panels.outline_open || self.settings.panels.right_panel_open {
            self.saved_workbench_panels = (
                self.settings.panels.outline_open,
                self.settings.panels.right_panel_open,
            );
            self.settings.panels.outline_open = false;
            self.settings.panels.right_panel_open = false;
        } else {
            let (left, right) = if self.saved_workbench_panels == (false, false) {
                (true, true)
            } else {
                self.saved_workbench_panels
            };
            self.settings.panels.outline_open = left;
            self.settings.panels.right_panel_open = right;
            if self.settings.panels.outline_open
                && self.settings.left_drawer_tab == LeftDrawer::Search
                && self.search.focused_idx.is_none()
            {
                self.sync_search_after_context_change(None);
            }
        }
    }

    pub fn toggle_palette_panel(&mut self, target: PanelTarget) {
        match target {
            PanelTarget::Outline => self.toggle_left_drawer_target(LeftDrawer::Outline),
            PanelTarget::Spelling => self.toggle_left_drawer_target(LeftDrawer::Spelling),
            PanelTarget::Search => self.toggle_search_drawer_mode(SearchPanelMode::Find),
            PanelTarget::Replace => self.toggle_search_drawer_mode(SearchPanelMode::Replace),
            PanelTarget::Citations => {
                self.toggle_right_drawer_target(RightDrawer::DocumentCitations);
            }
            PanelTarget::Library => self.toggle_library_filter_target(LibraryFilter::All),
            PanelTarget::Bookmarks => self.toggle_library_filter_target(LibraryFilter::Bookmarks),
            PanelTarget::History => self.toggle_library_filter_target(LibraryFilter::History),
            PanelTarget::Entities => {
                self.toggle_right_drawer_target(RightDrawer::Entities);
            }
        }
    }

    fn toggle_left_drawer_target(&mut self, drawer: LeftDrawer) {
        if self.settings.panels.outline_open && self.settings.left_drawer_tab == drawer {
            self.settings.panels.outline_open = false;
        } else {
            self.set_left_drawer(drawer);
        }
    }

    fn toggle_search_drawer_mode(&mut self, mode: SearchPanelMode) {
        if self.settings.panels.outline_open
            && self.settings.left_drawer_tab == LeftDrawer::Search
            && self.search.mode == mode
        {
            self.settings.panels.outline_open = false;
        } else {
            self.open_search_panel(mode == SearchPanelMode::Replace);
        }
    }

    fn toggle_right_drawer_target(&mut self, drawer: RightDrawer) {
        if self.settings.panels.right_panel_open && self.settings.right_drawer_tab == drawer {
            self.settings.panels.right_panel_open = false;
        } else {
            self.set_right_drawer(drawer);
        }
    }

    fn toggle_library_filter_target(&mut self, filter: LibraryFilter) {
        if self.settings.panels.right_panel_open
            && self.settings.right_drawer_tab == RightDrawer::AllBookmarks
            && self.library_filter == filter
        {
            self.settings.panels.right_panel_open = false;
        } else {
            self.set_right_drawer(RightDrawer::AllBookmarks);
            self.library_filter = filter;
        }
    }
}

pub type SmartTypedEdit = (Range<usize>, usize);

impl ModelDoc {
    /// Extracts text across a single-block or cross-block selection (`start..end`),
    /// matching `DocumentBuffer::extract_range_text` for editable blocks.
    pub fn extract_range_text(&self, range: Range<DocPos>) -> String {
        if range.start >= range.end || range.end.block >= self.blocks.len() {
            return String::new();
        }
        if range.start.block == range.end.block {
            let text = &self.blocks[range.start.block].text;
            let s = range.start.offset.min(text.len());
            let e = range.end.offset.min(text.len());
            return text[s..e].to_owned();
        }
        let mut out = String::new();
        let first = &self.blocks[range.start.block].text;
        out.push_str(&first[range.start.offset.min(first.len())..]);
        for idx in (range.start.block + 1)..range.end.block {
            out.push_str("\n\n");
            let b = &self.blocks[idx];
            out.push_str(&b.text);
        }
        out.push_str("\n\n");
        let last = &self.blocks[range.end.block].text;
        out.push_str(&last[..range.end.offset.min(last.len())]);
        out
    }

    /// Replaces a single-block or cross-block selection with a single-line replacement string
    /// (empty for cut/delete), preserving `start.block`'s durable `uid` and annotations.
    pub fn replace_selection_no_newlines(&mut self, range: Range<DocPos>, replacement: &str) {
        if range.start >= range.end || range.end.block >= self.blocks.len() {
            return;
        }
        if range.start.block == range.end.block {
            self.replace_single_block_range(
                range.start.block,
                range.start.offset..range.end.offset,
                replacement,
            );
            return;
        }
        let before = self.blocks.clone();
        let start_b = range.start.block;
        let end_b = range.end.block;
        let head = self.blocks[start_b].text[..range.start.offset.min(self.blocks[start_b].text.len())]
            .to_owned();
        let tail = self.blocks[end_b].text[range.end.offset.min(self.blocks[end_b].text.len())..]
            .to_owned();
        let mut merged = String::with_capacity(head.len() + replacement.len() + tail.len());
        merged.push_str(&head);
        merged.push_str(replacement);
        merged.push_str(&tail);
        if self.blocks[start_b].kind == BlockType::Divider {
            self.blocks[start_b].kind = BlockType::Text;
        }
        self.blocks[start_b].text = merged;
        self.blocks[start_b].canonicalize();
        for removed in self.blocks.drain((start_b + 1)..=end_b) {
            self.collapsed_headings.remove(&removed.uid);
        }
        self.record_mutation(before);
    }

    /// Independent naive model of character-by-character typing with optional smart quotes
    /// and en/em-dash conversion (`"` -> `“`/`”`, `'` -> `‘`/`’`, `--` -> `–`, `–-` -> `—`).
    /// Returns `(block_uid, per_char_edits)` where each edit is `(replaced_byte_range, new_len)`.
    pub fn type_smart_snippet(
        &mut self,
        block_idx: usize,
        offset: usize,
        snippet: &str,
        smart_quotes: bool,
    ) -> Option<(u64, Vec<SmartTypedEdit>)> {
        if block_idx >= self.blocks.len() || !self.blocks[block_idx].is_text_editable() {
            return None;
        }
        let kind = self.blocks[block_idx].kind;
        let supports_smart = matches!(
            kind,
            BlockType::Text
                | BlockType::Heading1
                | BlockType::Heading2
                | BlockType::Heading3
                | BlockType::Heading4
                | BlockType::Heading5
                | BlockType::Heading6
                | BlockType::Quote
                | BlockType::CalloutNote
                | BlockType::CalloutTip
                | BlockType::CalloutImportant
                | BlockType::CalloutWarning
                | BlockType::CalloutCaution
                | BlockType::BulletItem
                | BlockType::NumberedItem
                | BlockType::Table
                | BlockType::SceneHeading
                | BlockType::Action
                | BlockType::Character
                | BlockType::Parenthetical
                | BlockType::Dialogue
                | BlockType::Transition
                | BlockType::Shot
        );
        let auto_upper = matches!(
            kind,
            BlockType::SceneHeading
                | BlockType::Character
                | BlockType::Transition
                | BlockType::Shot
        );
        let mut cur = offset.min(self.blocks[block_idx].text.len());
        let mut edits = Vec::new();
        for ch in snippet.chars() {
            let before = self.blocks.clone();
            let in_protected = naive_in_protected_inline_span(&self.blocks[block_idx].text[..cur]);
            let raw_str = if auto_upper && !in_protected {
                ch.to_uppercase().to_string()
            } else {
                ch.to_string()
            };
            let smart_hit = (smart_quotes
                && supports_smart
                && !in_protected
                && matches!(ch, '\'' | '"' | '-'))
            .then(|| naive_smart_replacement(&self.blocks[block_idx].text[..cur], ch))
            .flatten();
            if let Some((back, repl)) = smart_hit {
                let start = cur.saturating_sub(back);
                self.blocks[block_idx].text.replace_range(start..cur, repl);
                edits.push((start..cur, repl.len()));
                cur = start + repl.len();
            } else {
                self.blocks[block_idx].text.insert_str(cur, &raw_str);
                edits.push((cur..cur, raw_str.len()));
                cur += raw_str.len();
            }
            self.blocks[block_idx].canonicalize();
            self.record_mutation(before);
        }
        let uid = self.blocks[block_idx].uid;
        Some((uid, edits))
    }
}

fn naive_smart_replacement(prefix: &str, ch: char) -> Option<(usize, &'static str)> {
    let opens = prefix.chars().last().is_none_or(|prev| {
        prev.is_whitespace()
            || matches!(
                prev,
                '(' | '[' | '{' | '<' | '\u{2018}' | '\u{201c}' | '\u{2013}' | '\u{2014}'
            )
    });
    match ch {
        '\'' => Some((0, if opens { "\u{2018}" } else { "\u{2019}" })),
        '"' => Some((0, if opens { "\u{201c}" } else { "\u{201d}" })),
        '-' => {
            if prefix.ends_with('\u{2013}') {
                Some(('\u{2013}'.len_utf8(), "\u{2014}"))
            } else if prefix.ends_with('-') && !prefix.ends_with("--") {
                Some((1, "\u{2013}"))
            } else {
                None
            }
        }
        _ => None,
    }
}

fn naive_in_protected_inline_span(prefix: &str) -> bool {
    let bytes = prefix.as_bytes();
    let mut backslashes = 0usize;
    for &b in bytes.iter().rev() {
        if b == b'\\' {
            backslashes += 1;
        } else {
            break;
        }
    }
    if !backslashes.is_multiple_of(2) {
        return true;
    }
    let backticks = prefix.chars().filter(|&c| c == '`').count();
    if !backticks.is_multiple_of(2) {
        return true;
    }
    let dollars = prefix.chars().filter(|&c| c == '$').count();
    if !dollars.is_multiple_of(2) {
        return true;
    }
    if let Some(link_open) = prefix.rfind("](")
        && !prefix[link_open + 2..].contains(')')
    {
        return true;
    }
    if let Some(open_bracket) = prefix.rfind('[')
        && let Some(rest) = prefix[open_bracket..].strip_prefix("[@")
        && !rest.contains(']')
    {
        return true;
    }
    if let Some(lt) = prefix.rfind('<')
        && !prefix[lt + 1..].contains('>')
        && !prefix[lt + 1..].contains(char::is_whitespace)
    {
        return true;
    }
    false
}

fn resolve_boot_path_blocks(
    path: &std::path::Path,
    disk_entry: Option<&DiskFileContent>,
    autosave_files: &mut BTreeMap<AutosaveModelKey, AutosaveModelEntry>,
) -> (Vec<ModelBlock>, bool) {
    let disk_rev = disk_entry.map(|d| d.content_rev);
    let auto_key = AutosaveModelKey::Path(path.to_path_buf());
    if let Some(auto) = autosave_files.get(&auto_key).cloned() {
        if disk_rev.is_none() || auto.base_content_rev == disk_rev {
            return (auto.blocks, true);
        }
        autosave_files.remove(&auto_key);
    }
    let blocks = disk_entry.map_or_else(
        || vec![ModelBlock::with_uid(1, BlockType::Text, "")],
        |c| c.blocks.clone(),
    );
    (blocks, false)
}

fn sorted_recovered_untitled(
    autosave_files: &BTreeMap<AutosaveModelKey, AutosaveModelEntry>,
) -> Vec<(String, AutosaveModelEntry)> {
    let mut recovered: Vec<(String, AutosaveModelEntry)> = autosave_files
        .iter()
        .filter_map(|(k, v)| match k {
            AutosaveModelKey::Untitled(slot) => Some((slot.clone(), v.clone())),
            AutosaveModelKey::Path(_) => None,
        })
        .collect();
    recovered.sort_by(|a, b| {
        let na = a.0.parse::<u64>().ok();
        let nb = b.0.parse::<u64>().ok();
        na.cmp(&nb).then_with(|| a.0.cmp(&b.0))
    });
    recovered
}

fn naive_is_uppercase_transition(line: &str) -> bool {
    let trimmed = line.trim();
    !trimmed.is_empty()
        && trimmed.ends_with("TO:")
        && trimmed.chars().any(char::is_alphabetic)
        && !trimmed.chars().any(char::is_lowercase)
}

fn naive_is_auto_transition(line: &str) -> bool {
    if naive_is_uppercase_transition(line) {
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
