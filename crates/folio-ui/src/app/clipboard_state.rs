//! Single-owner clipboard semantic tracker (`ClipboardTracker`, `ClipboardKind`) and block-paste
//! payload resolution for Folio's desktop, mobile, and web shells.

use super::{ActiveOverlay, BlockPickerMode, FolioApp, InsertPickerState, Message};
use crate::workspace::PaneId;
use folio_core::{BlockData, BlockType, DocumentBuffer};
use iced::{Task, clipboard};

/// Semantic classification of the current clipboard contents known to Folio.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ClipboardKind {
    #[default]
    Empty,
    Text,
    Blocks {
        count: usize,
    },
    /// OS clipboard changed outside Folio (or before first read on mobile/web where eager reading
    /// would trigger OS privacy banners). Treated as non-whole-block text on floating bubbles.
    ExternalUnknown,
}

impl ClipboardKind {
    /// Returns `true` when inline text Paste actions should be shown on floating bubbles.
    #[must_use]
    pub const fn shows_inline_paste(self) -> bool {
        matches!(self, Self::Text | Self::ExternalUnknown)
    }

    /// Returns `true` when whole-block Paste-below actions should be shown.
    #[must_use]
    pub const fn shows_paste_blocks_below(self) -> bool {
        matches!(self, Self::Blocks { .. })
    }
}

/// Structured blocks and Markdown captured by a Folio block Copy or Cut for lossless pasting.
#[derive(Debug, Clone)]
pub(super) struct CopiedBlocksClipboard {
    pub(super) blocks: Vec<BlockData>,
    pub(super) markdown: String,
}

/// Resolved paste payload for `InsertPicker` or whole-block paste commands.
#[derive(Debug, Clone)]
pub(super) enum InsertPastePayload {
    StructuredBlocks {
        blocks: Vec<BlockData>,
        label: String,
    },
    ClipboardMarkdown {
        text: String,
        label: String,
    },
    DeferredExternalClipboard {
        label: &'static str,
    },
}

impl InsertPastePayload {
    #[must_use]
    pub(super) fn label(&self) -> &str {
        match self {
            Self::StructuredBlocks { label, .. } | Self::ClipboardMarkdown { label, .. } => label,
            Self::DeferredExternalClipboard { label } => label,
        }
    }

    pub(super) fn into_blocks(self) -> Vec<BlockData> {
        match self {
            Self::StructuredBlocks { blocks, .. } => blocks,
            Self::ClipboardMarkdown { text, .. } => folio_core::parse_markdown_to_blocks(&text),
            Self::DeferredExternalClipboard { .. } => Vec::new(),
        }
    }
}

/// Returns `true` when `block_type` accepts inline text insertion from the focused-block bubble.
#[must_use]
pub const fn block_type_accepts_inline_paste(block_type: BlockType) -> bool {
    !matches!(
        block_type,
        BlockType::Divider
            | BlockType::Image
            | BlockType::Video
            | BlockType::DocumentMetadata
            | BlockType::Transclusion
            | BlockType::BibliographyEntry
    )
}

/// Resolves the mutually exclusive paste slot (`BlocksBelow`, `InlineText`, or `None`) shared
/// by Bubble A (focused single block) and Bubble B (whole-block selection).
pub(super) fn resolve_block_bubble_paste(
    clip_kind: ClipboardKind,
    inline_paste_allowed: bool,
    pane_id: PaneId,
    insert_at: usize,
) -> (
    crate::kit::BlockBubblePasteFootprint,
    crate::kit::BlockBubblePasteAction<Message>,
) {
    if let ClipboardKind::Blocks { count } = clip_kind {
        (
            crate::kit::BlockBubblePasteFootprint::BlocksBelow { count },
            crate::kit::BlockBubblePasteAction::BlocksBelow {
                count,
                on_press: Message::PasteBlocksBelow(pane_id, insert_at),
            },
        )
    } else if clip_kind.shows_inline_paste() && inline_paste_allowed {
        (
            crate::kit::BlockBubblePasteFootprint::InlineText,
            crate::kit::BlockBubblePasteAction::InlineText(Message::ContextPaste),
        )
    } else {
        (
            crate::kit::BlockBubblePasteFootprint::None,
            crate::kit::BlockBubblePasteAction::None,
        )
    }
}

/// Formats `"Copied block"` / `"Copied N blocks"` (and `"Cut"`, `"Paste"`, `"Pasted"`).
#[must_use]
pub(super) fn block_action_toast(verb: &str, count: usize) -> String {
    if count == 1 {
        format!("{verb} block")
    } else {
        format!("{verb} {count} blocks")
    }
}

/// Formats `"Pasted block below"` / `"Pasted N blocks below"` (and `"Paste block below"`).
#[must_use]
pub(super) fn block_action_below_label(verb: &str, count: usize) -> String {
    if count == 1 {
        format!("{verb} block below")
    } else {
        format!("{verb} {count} blocks below")
    }
}

/// Single authoritative tracker of Folio's clipboard semantic kind, structured block payload,
/// last OS clipboard write, and monotonic async focus-probe sequence counter.
#[derive(Debug, Default)]
pub struct ClipboardTracker {
    kind: ClipboardKind,
    copied_blocks: Option<CopiedBlocksClipboard>,
    last_written_text: Option<String>,
    read_seq: u64,
}

impl ClipboardTracker {
    /// Creates an empty [`ClipboardTracker`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the authoritative semantic kind of the clipboard.
    #[must_use]
    pub const fn kind(&self) -> ClipboardKind {
        self.kind
    }

    /// Verifies internal coherence between `kind`, `copied_blocks`, and `last_written_text`.
    pub fn check_invariants(&self) {
        match self.kind {
            ClipboardKind::Empty | ClipboardKind::ExternalUnknown => {
                debug_assert!(self.copied_blocks.is_none());
                debug_assert!(self.last_written_text.is_none());
            }
            ClipboardKind::Text => {
                debug_assert!(self.copied_blocks.is_none());
            }
            ClipboardKind::Blocks { count } => {
                debug_assert!(count > 0);
                debug_assert!(
                    self.copied_blocks
                        .as_ref()
                        .is_some_and(|c| c.blocks.len() == count)
                );
            }
        }
    }

    /// Records an in-app inline text copy or cut.
    pub fn record_text_copy(&mut self, text: &str) {
        self.read_seq = self.read_seq.wrapping_add(1);
        if text.is_empty() {
            return;
        }
        self.kind = ClipboardKind::Text;
        self.copied_blocks = None;
        self.last_written_text = Some(text.to_owned());
        self.check_invariants();
    }

    /// Records an in-app whole-block copy or cut.
    pub fn record_blocks_copy(&mut self, blocks: Vec<BlockData>, markdown: String) {
        self.read_seq = self.read_seq.wrapping_add(1);
        if blocks.is_empty() {
            return;
        }
        self.kind = ClipboardKind::Blocks {
            count: blocks.len(),
        };
        self.last_written_text = Some(markdown.clone());
        self.copied_blocks = Some(CopiedBlocksClipboard { blocks, markdown });
        self.check_invariants();
    }

    /// Allocates the next monotonic sequence number for an async desktop focus probe.
    pub fn begin_focus_probe(&mut self) -> u64 {
        self.read_seq = self.read_seq.wrapping_add(1);
        self.read_seq
    }

    /// Reconciles an async desktop focus probe response, dropping stale `seq` values when a newer
    /// in-app copy/cut or probe ran while the OS read was in flight.
    pub fn reconcile_focus_probe(&mut self, seq: u64, os_text: Option<&str>) {
        if seq != self.read_seq {
            return;
        }
        self.apply_observed_os_text(os_text);
    }

    /// Reconciles an explicit synchronous/picker OS clipboard read.
    pub fn reconcile_external_read(&mut self, os_text: Option<&str>) {
        self.read_seq = self.read_seq.wrapping_add(1);
        self.apply_observed_os_text(os_text);
    }

    fn apply_observed_os_text(&mut self, os_text: Option<&str>) {
        match os_text.filter(|s| !s.is_empty()) {
            None => {
                // `iced::clipboard::read()` collapses transient Wayland seat/focus/offer read
                // failures into `None`. Only clear external clipboard state (`last_written_text`
                // is `None`); keep Folio's own in-app copy intact until the OS reports different
                // text or explicit mobile empty-clipboard metadata arrives.
                if self.last_written_text.is_none() {
                    self.kind = ClipboardKind::Empty;
                    self.copied_blocks = None;
                }
            }
            Some(t) if self.last_written_text.as_deref() == Some(t) => {}
            Some(_) => {
                self.kind = ClipboardKind::Text;
                self.copied_blocks = None;
                self.last_written_text = None;
            }
        }
        self.check_invariants();
    }

    /// Updates clipboard kind from privacy-safe platform metadata (Android/iOS/Web) without
    /// reading clipboard text or triggering OS paste-access banners.
    pub fn on_platform_clipboard_meta(&mut self, has_text: bool, external_changed: bool) {
        self.read_seq = self.read_seq.wrapping_add(1);
        if !has_text {
            self.kind = ClipboardKind::Empty;
            self.copied_blocks = None;
            self.last_written_text = None;
        } else if external_changed || self.kind == ClipboardKind::Empty {
            self.kind = ClipboardKind::ExternalUnknown;
            self.copied_blocks = None;
            self.last_written_text = None;
        }
        self.check_invariants();
    }

    /// Reconciles an explicit user-triggered inline Paste clipboard read. Transitions
    /// `ExternalUnknown -> Empty` if the OS clipboard turned out empty so stale Paste buttons hide.
    pub fn on_inline_paste_read(&mut self, os_text: Option<&str>) {
        match os_text.filter(|s| !s.is_empty()) {
            None => {
                if self.kind == ClipboardKind::ExternalUnknown {
                    self.read_seq = self.read_seq.wrapping_add(1);
                    self.kind = ClipboardKind::Empty;
                    self.copied_blocks = None;
                    self.last_written_text = None;
                }
            }
            Some(t) => {
                self.read_seq = self.read_seq.wrapping_add(1);
                if self.last_written_text.as_deref() != Some(t) {
                    self.kind = ClipboardKind::Text;
                    self.copied_blocks = None;
                    self.last_written_text = None;
                }
            }
        }
        self.check_invariants();
    }

    /// Resolves structured whole blocks for floating bubbles, `BlockMenu`, and smart `Ctrl+V`.
    /// Never falls back to parsing raw text clipboard as blocks.
    pub(super) fn resolve_paste_blocks_only(&self) -> Option<InsertPastePayload> {
        if !self.kind.shows_paste_blocks_below() {
            return None;
        }
        let copied = self.copied_blocks.as_ref()?;
        (!copied.blocks.is_empty()).then(|| InsertPastePayload::StructuredBlocks {
            label: block_action_toast("Paste", copied.blocks.len()),
            blocks: copied.blocks.clone(),
        })
    }

    /// Resolves the paste payload offered inside `InsertPicker` (`+` dialog), including explicit
    /// Markdown parsing on desktop and deferred external read on mobile/web.
    pub(super) fn resolve_insert_picker_paste(
        &self,
        picker_clipboard_text: Option<&str>,
    ) -> Option<InsertPastePayload> {
        let ext = picker_clipboard_text.filter(|s| !s.trim().is_empty());
        if self.kind.shows_paste_blocks_below()
            && let Some(ref c) = self.copied_blocks
            && !c.blocks.is_empty()
            && ext.is_none_or(|clip| clip.trim() == c.markdown.trim())
        {
            return Some(InsertPastePayload::StructuredBlocks {
                label: block_action_toast("Paste", c.blocks.len()),
                blocks: c.blocks.clone(),
            });
        }
        if let Some(clip) = ext {
            let parsed = folio_core::parse_markdown_to_blocks(clip);
            if !parsed.is_empty() {
                return Some(InsertPastePayload::ClipboardMarkdown {
                    label: block_action_toast("Paste", parsed.len()),
                    text: clip.to_owned(),
                });
            }
        }
        if self.kind == ClipboardKind::ExternalUnknown {
            return Some(InsertPastePayload::DeferredExternalClipboard {
                label: "Paste clipboard as blocks",
            });
        }
        None
    }

    /// Resolves an async clipboard read initiated from `InsertPicker`'s deferred external-paste row.
    pub(super) fn resolve_deferred_blocks_read(
        &mut self,
        os_text: Option<&str>,
    ) -> Option<InsertPastePayload> {
        if let Some(raw) = os_text.filter(|s| !s.trim().is_empty()) {
            self.reconcile_external_read(Some(raw));
            if let Some(structured) = self.resolve_paste_blocks_only() {
                return Some(structured);
            }
            let parsed = folio_core::parse_markdown_to_blocks(raw);
            return (!parsed.is_empty()).then(|| InsertPastePayload::ClipboardMarkdown {
                label: block_action_toast("Paste", parsed.len()),
                text: raw.to_owned(),
            });
        }
        if self.kind == ClipboardKind::ExternalUnknown {
            self.reconcile_external_read(None);
        }
        self.resolve_paste_blocks_only()
    }
}

impl FolioApp {
    /// Initiates a desktop-only OS clipboard probe on window focus/open to detect external copies
    /// without ever triggering mobile/web OS paste-access banners.
    pub(super) fn handle_window_focused(&mut self) -> Task<Message> {
        if !crate::platform::supports_silent_clipboard_probe() {
            return Task::none();
        }
        let seq = self.clipboard.begin_focus_probe();
        clipboard::read().map(move |text| Message::ClipboardFocusProbeReady(seq, text))
    }

    /// Reconciles an async desktop focus probe result against `self.clipboard`.
    pub(super) fn handle_clipboard_focus_probe_ready(
        &mut self,
        seq: u64,
        text: Option<String>,
    ) -> Task<Message> {
        self.clipboard.reconcile_focus_probe(seq, text.as_deref());
        Task::none()
    }

    /// Applies privacy-safe Android/iOS/Web clipboard presence/change metadata.
    pub(super) fn handle_platform_clipboard_meta_changed(
        &mut self,
        has_text: bool,
        external_changed: bool,
    ) -> Task<Message> {
        self.clipboard
            .on_platform_clipboard_meta(has_text, external_changed);
        Task::none()
    }

    pub(super) fn handle_insert_picker_clipboard_loaded(
        &mut self,
        text: Option<String>,
    ) -> Task<Message> {
        self.clipboard.reconcile_external_read(text.as_deref());
        if let ActiveOverlay::InsertPicker(picker) = &mut self.overlay
            && picker.is_insert()
        {
            picker.clipboard_text = text.filter(|s| !s.trim().is_empty());
        }
        Task::none()
    }

    /// Returns `true` when floating block action bubbles (`Bubble A` / `Bubble B`) are active
    /// (compact viewports or touch input) and already expose Copy, Cut, Delete, and
    /// Paste-blocks-below, so popup sheets (`BlockMenu`, `InsertPicker`) omit those duplicates.
    pub(super) fn block_bubble_exposes_actions(&self, _pane_id: PaneId) -> bool {
        self.uses_active_block_handle()
    }

    /// Single authority resolving whether `InsertPicker` offers pasting structured blocks from
    /// an in-app Copy/Cut, Markdown parsed from external clipboard text, or a deferred mobile read.
    pub(super) fn resolve_insert_picker_paste(
        &self,
        picker: &InsertPickerState,
    ) -> Option<InsertPastePayload> {
        if !picker.is_insert() {
            return None;
        }
        if self.block_bubble_exposes_actions(picker.pane_id)
            && self.clipboard.kind().shows_paste_blocks_below()
        {
            return None;
        }
        self.clipboard
            .resolve_insert_picker_paste(picker.clipboard_text.as_deref())
    }

    pub(super) fn resolve_insert_picker_paste_for_submit(
        &self,
        picker: &InsertPickerState,
    ) -> Option<(usize, InsertPastePayload)> {
        let BlockPickerMode::Insert { insert_at } = picker.mode else {
            return None;
        };
        let payload = self.resolve_insert_picker_paste(picker)?;
        let q = picker.query.trim().to_ascii_lowercase();
        let matched = !q.is_empty()
            && ("paste blocks".contains(&q)
                || payload.label().to_ascii_lowercase().contains(&q));
        matched.then_some((insert_at, payload))
    }

    pub(super) fn handle_paste_blocks_below(
        &mut self,
        pane_id: PaneId,
        insert_at: usize,
    ) -> Task<Message> {
        self.overlay.close_block_menu();
        let Some(payload) = self.clipboard.resolve_paste_blocks_only() else {
            if let Some(tab_id) = self.workspace.active_tab_of(pane_id).map(|e| e.tab_id)
                && let Some(tab) = self.tab_models.get_mut(&tab_id)
            {
                tab.clear_block_selection();
            }
            return self.focus_editor();
        };
        self.commit_paste_blocks_payload(pane_id, insert_at, payload, true)
    }

    pub(super) fn handle_paste_blocks_below_ready(
        &mut self,
        pane_id: PaneId,
        insert_at: usize,
        text: Option<String>,
    ) -> Task<Message> {
        let Some(payload) = self.clipboard.resolve_deferred_blocks_read(text.as_deref()) else {
            self.status_toast = "Clipboard is empty".into();
            return self.focus_editor();
        };
        self.commit_paste_blocks_payload(pane_id, insert_at, payload, false)
    }

    pub(super) fn handle_insert_picker_paste_blocks(
        &mut self,
        pane_id: PaneId,
        insert_at: usize,
    ) -> Task<Message> {
        let payload = match self.overlay.as_insert_picker() {
            Some(picker) => self.resolve_insert_picker_paste(picker),
            None => self.clipboard.resolve_paste_blocks_only(),
        };
        self.overlay.close_insert_picker();
        let Some(payload) = payload else {
            return self.focus_editor();
        };
        if matches!(payload, InsertPastePayload::DeferredExternalClipboard { .. }) {
            return Task::batch([
                self.focus_editor(),
                clipboard::read()
                    .map(move |text| Message::PasteBlocksBelowReady(pane_id, insert_at, text)),
            ]);
        }
        self.commit_paste_blocks_payload(pane_id, insert_at, payload, false)
    }

    pub(super) fn commit_paste_blocks_payload(
        &mut self,
        pane_id: PaneId,
        insert_at: usize,
        payload: InsertPastePayload,
        suffix_below: bool,
    ) -> Task<Message> {
        let focus_task = self.focus_editor();
        let blocks = payload.into_blocks();
        if blocks.is_empty() {
            return focus_task;
        }
        let mut inserted_range: Option<(usize, usize)> = None;
        let mut inserted_meta = false;
        let edit_task = self.edit_pane_doc_and_refresh(pane_id, |tab, doc| {
            let prev_block = tab.session.cursor.block;
            if prev_block < doc.block_count() {
                doc.commit_transient_edit(prev_block);
            }
            let before_count = doc.block_count();
            let out = doc.insert_blocks(insert_at, blocks, tab.session.cursor);
            let added = doc.block_count().saturating_sub(before_count);
            if added > 0 {
                let first = out.dirty_blocks.start;
                let last = (first + added - 1).min(doc.block_count().saturating_sub(1));
                inserted_range = Some((first, last));
                inserted_meta = first == 0 && doc.has_metadata_block();
                tab.session.cursor = out.new_cursor;
                tab.session.clear_selection();
                tab.clear_block_selection();
                if inserted_meta {
                    tab.visible_metadata = None;
                    tab.images_layout_epoch = tab.images_layout_epoch.wrapping_add(1);
                }
                tab.scroll_caret_into_view(doc);
            }
        });
        if let Some((first_block, last_block)) = inserted_range {
            if inserted_meta {
                self.sync_metadata_abstract_editors();
            }
            self.motion.trigger_range_flash(
                pane_id.0,
                crate::render_list::FlashScope::WholeBlocks {
                    first_block,
                    last_block,
                },
                crate::render_list::FlashKind::ActionChange,
            );
            let count = last_block - first_block + 1;
            self.status_toast = if suffix_below {
                block_action_below_label("Pasted", count)
            } else {
                block_action_toast("Pasted", count)
            };
        }
        Task::batch([focus_task, edit_task])
    }

    fn capture_blocks_for_clipboard(
        &mut self,
        pane_id: PaneId,
        block_idx: usize,
    ) -> Option<(Vec<BlockData>, String, usize)> {
        let tab_id = self.workspace.active_tab_of(pane_id).map(|e| e.tab_id)?;
        let (blocks, markdown, count) = self.tab_models.get(&tab_id).and_then(|tab| {
            let targets: Vec<usize> = if tab.selected_blocks.is_empty() {
                vec![block_idx]
            } else {
                tab.selected_blocks.iter().copied().collect()
            };
            let (blocks, md) = tab.doc.read(|doc| capture_blocks_from_doc(doc, &targets));
            if blocks.is_empty() && md.is_empty() {
                return None;
            }
            let count = if !blocks.is_empty() {
                blocks.len()
            } else {
                targets.len()
            };
            Some((blocks, md, count))
        })?;
        self.clipboard
            .record_blocks_copy(blocks.clone(), markdown.clone());
        Some((blocks, markdown, count))
    }

    pub(super) fn handle_block_menu_copy(
        &mut self,
        pane_id: PaneId,
        block_idx: usize,
    ) -> Task<Message> {
        let clear_selection = self.overlay.is_block_menu();
        self.overlay.close_block_menu();
        let focus_task = self.focus_editor();
        let captured = self.capture_blocks_for_clipboard(pane_id, block_idx);
        if clear_selection
            && let Some(tab_id) = self.workspace.active_tab_of(pane_id).map(|e| e.tab_id)
            && let Some(tab) = self.tab_models.get_mut(&tab_id)
        {
            tab.clear_block_selection();
        }
        if let Some((_, md, count)) = captured {
            self.status_toast = block_action_toast("Copied", count);
            return Task::batch([focus_task, clipboard::write(md)]);
        }
        focus_task
    }

    pub(super) fn handle_block_menu_cut(
        &mut self,
        pane_id: PaneId,
        block_idx: usize,
    ) -> Task<Message> {
        self.overlay.close_block_menu();
        self.clear_block_hover();
        let captured = self.capture_blocks_for_clipboard(pane_id, block_idx);
        let focus_task = self.focus_editor();
        let delete_task = self.apply_block_menu_op(pane_id, block_idx, true, |doc, targets, cur| {
            doc.delete_blocks(targets, cur).new_cursor
        });
        if let Some((_, md, count)) = captured {
            self.status_toast = block_action_toast("Cut", count);
            return Task::batch([focus_task, delete_task, clipboard::write(md)]);
        }
        Task::batch([focus_task, delete_task])
    }
}

/// Captures copyable structured blocks and Markdown for `targets` (skipping `DocumentMetadata`,
/// `BibliographyEntry`, and transcluded blocks).
pub(crate) fn capture_blocks_from_doc(
    doc: &DocumentBuffer,
    targets: &[usize],
) -> (Vec<BlockData>, String) {
    let mut captured = Vec::with_capacity(targets.len());
    for &i in targets {
        if i >= doc.block_count() {
            continue;
        }
        let blk = doc.block(i);
        if blk.transclusion_id.is_none()
            && !matches!(
                blk.data,
                BlockData::DocumentMetadata(_)
                    | BlockData::BibliographyEntry { .. }
                    | BlockData::Transclusion { .. }
            )
        {
            captured.push(blk.data.clone());
        }
    }
    let md = crate::doc_widget::selected_blocks_to_markdown(doc, targets);
    (captured, md)
}
