//! Custom Iced `Widget` hosting the direct `wgpu` `DocumentPrimitive`.
//!
//! Handles click-drag selection (char, double-click word, triple-click block, Shift+click),
//! visual wrapped-line vertical navigation, hover block tracking for the Notion-style left
//! drag gripper & bottom `+` inserter, right-click context menus, external OS clipboard sync,
//! auto-scroll, and IME input on the hot path without rebuilding Iced's view tree per keystroke.

pub mod ime_diff;
pub mod touch;

mod geometry;
mod input;
mod keystroke;
mod pointer;
mod snapshot;
mod unclamped_pin;

pub use geometry::hit_test_word_ghost;
pub use ime_diff::{
    SurroundingSnapshot, SurroundingTextDelta, SurroundingTextareaEvent,
    compute_surrounding_text_delta, diff_textarea_surrounding, utf8_byte_to_utf16_offset,
    utf16_offset_to_utf8_byte,
};
pub use pointer::{BlockPromotionScope, SelectionRangeOutcome, classify_selection_range};
pub use snapshot::{
    DocumentViewSnapshot, DocumentWidgetEvent, FrameGeometryUpdate, WidgetEventCallback,
};
pub use touch::{
    SelectionHandleKind, TOUCH_FLING_MAX_VELOCITY_PX_PER_SEC, TOUCH_FLING_MIN_VELOCITY_PX_PER_SEC,
    TOUCH_HANDLE_HIT_SIZE_PX, TOUCH_HANDLE_KNOB_DIAMETER_PX, TOUCH_HANDLE_STEM_DROP_PX,
    TOUCH_LONG_PRESS_MS, TOUCH_MULTI_TAP_MS, TOUCH_MULTI_TAP_RADIUS_PX, TOUCH_SLOP_PX,
    hit_test_selection_handle, selection_handle_hit_rect, selection_handle_knob_center,
};
pub use unclamped_pin::UnclampedPin;

pub(crate) use geometry::{
    HitTestPoint, check_trigger, is_buffer_mutating_command, selected_blocks_to_markdown,
};
pub(crate) use keystroke::{
    KeyStrokeClipboard, KeyStrokeEnv, KeyStrokeResult, accept_active_word_ghost_in_tab,
    execute_key_stroke, insert_literal_text_at_cursor, insert_typed_text_at_cursor,
};
pub(crate) use pointer::{
    LeftReleaseOutcome, PointerDragEvent, PointerEnv, TouchHandleDragEndOutcome, apply_drag_move,
    apply_ime_event, apply_left_press, apply_right_press, apply_touch_handle_drag_move,
    apply_touch_handle_drag_start, apply_touch_long_press, apply_touch_tap, apply_wheel_scroll,
    compute_surrounding_delete_range, finish_drag_selection, finish_touch_handle_drag,
};

use crate::app::AutocompleteTrigger;
use crate::render_list::{
    CanvasMotionParams, CitationFrameCtx, DOCUMENT_TOP_PADDING_PX, DocumentFrameParams,
    FocusDimmingMode, FocusFilter, FrameRenderResources, FrameSharedOverrides, PaneSurface,
    SearchHighlightOverlay, SpellFrameParams, TransclusionFrameParams, UiBlockCache,
    VisibleBlockRect, VisibleCitationRect, VisibleImageRect, VisibleLinkRect, VisibleMetadataRect,
    VisibleTransclusionRect, VisibleVideoRect, build_document_frame_from_snapshot_shared,
};
#[cfg(not(target_arch = "wasm32"))]
use crate::cpu_doc::{AtlasSnapshot, CpuDocumentCache, CpuDrawParams, draw_document_cpu};
#[cfg(target_arch = "wasm32")]
use crate::cpu_doc::{AtlasSnapshot, CpuDocumentCache};
use crate::search_worker::{SearchWorker, SharedSearchCache};
use crate::theme::PaperTheme;
use crate::wgpu_doc::{DocumentPrimitive, SharedGlyphAtlas};
use arc_swap::ArcSwap;
use folio_cite::{CitationWorker, SharedCitationCache};
use folio_core::{
    DocPos, DocumentBuffer, DocumentIndexHub, DocumentSnapshot, EditorCommand, EditorSession,
    KeyPrefix, KeymapDispatcher, KeymapMode, SharedDocument, TreeWriteback, resolve_citation_label,
};
use folio_spell::{
    ActiveWordGhost, CheckContext, SharedSpellCache, SpellDictionary, SpellWorker, WordGhostInput,
    predict_word_ghost, word_ending_at,
};
use folio_typo::{
    HeightConvergenceWorker, MathLayoutEngine, ParagraphLayoutEngine, RasterMode, Rect,
    TypographyConfig,
};
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::widget::operation::{Focusable, Operation};
use iced::advanced::widget::tree::{self, Tree};
use iced::advanced::{Clipboard, Shell, Widget};
use iced::keyboard;
use iced::mouse;
use iced::widget::Id;
use iced::{Element, Event, Length, Rectangle, Size};
use iced_wgpu::primitive::Renderer as PrimitiveRenderer;
use input::UpdateContext;
use std::collections::{BTreeSet, HashMap};
use std::ops::Range;
use std::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use crate::platform::Instant;

/// Typed IME event forwarded from `DocumentWidget::update` into `FolioApp::update`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocumentImeEvent {
    Preedit(Option<String>),
    Commit(String),
    ReplaceSurrounding {
        delete_before_chars: usize,
        delete_after_chars: usize,
        text: String,
    },
    Closed,
}

/// Cross-boundary events emitted from `DocumentWidget::update` up to `FolioApp::update`,
/// which is the sole mutator of document and editor state.
#[derive(Debug, Clone)]
pub enum DocumentSignal {
    Focused {
        pane_id: u64,
    },
    Blurred {
        pane_id: u64,
    },
    HoverChanged {
        pane_id: u64,
        hovered: Option<crate::render_list::HoveredBlock>,
        pointer_window_y: f32,
    },
    CitationHoverChanged {
        pane_id: u64,
        hovered: Option<VisibleCitationRect>,
    },
    LinkHoverChanged {
        pane_id: u64,
        target: Option<String>,
    },
    LinkActivated {
        pane_id: u64,
        target: String,
    },
    EntityActivated {
        pane_id: u64,
        entity_name: String,
    },
    BlockDragMoved {
        pane_id: u64,
        window_y: f32,
        from_touch: bool,
    },
    BlockSelectionMenuRequested {
        pane_id: u64,
        anchor_block: usize,
    },
    ViewportChanged {
        pane_id: u64,
        width: f32,
        height: f32,
    },
    ContextMenuRequested {
        pane_id: u64,
        window_x: f32,
        window_y: f32,
        has_selection: bool,
        click_pos: DocPos,
    },
    AppCommand {
        pane_id: u64,
        command: EditorCommand,
    },
    CitationTriggerChanged {
        pane_id: u64,
        trigger: Option<AutocompleteTrigger>,
        caret_rect: Rect,
    },
    AcceptCitationAutocomplete {
        pane_id: u64,
    },
    CloseAutocomplete {
        pane_id: u64,
    },
    AutocompleteMove {
        pane_id: u64,
        delta: isize,
    },
    DocumentMutated {
        pane_id: u64,
        doc_id: u64,
        version: u64,
        word_count: usize,
        block_count: usize,
    },
    StatusChanged {
        pane_id: u64,
        prefix: Option<KeyPrefix>,
        isearch_query: Option<String>,
    },
    KeyStroke {
        pane_id: u64,
        stroke: folio_core::KeyStroke,
        external_clipboard: Option<String>,
    },
    AcceptWordGhost {
        pane_id: u64,
    },
    Ime {
        pane_id: u64,
        event: DocumentImeEvent,
    },
    ModifiersChanged {
        pane_id: u64,
        modifiers: keyboard::Modifiers,
    },
    WindowUnfocused {
        pane_id: u64,
    },
    WheelScrolled {
        pane_id: u64,
        delta: mouse::ScrollDelta,
        viewport_height: f32,
    },
    LeftPressed {
        pane_id: u64,
        local_x: f32,
        local_y: f32,
        viewport_width: f32,
    },
    PointerDragged {
        pane_id: u64,
        local_x: f32,
        local_y: f32,
        viewport_width: f32,
        viewport_height: f32,
        window_pos: iced::Point,
    },
    LeftReleased {
        pane_id: u64,
    },
    RightPressed {
        pane_id: u64,
        local_x: f32,
        local_y: f32,
        window_x: f32,
        window_y: f32,
        viewport_width: f32,
    },
    TouchHoldStarted {
        pane_id: u64,
        seq: u64,
        local_x: f32,
        local_y: f32,
        window_x: f32,
        window_y: f32,
        viewport_width: f32,
    },
    TouchHoldCancelled {
        pane_id: u64,
        seq: u64,
    },
    TouchTapped {
        pane_id: u64,
        local_x: f32,
        local_y: f32,
        viewport_width: f32,
        tap_streak: u8,
    },
    TouchFlingStarted {
        pane_id: u64,
        velocity_px_per_sec: f32,
        viewport_height: f32,
    },
    TouchHandleDragStarted {
        pane_id: u64,
        which: SelectionHandleKind,
    },
    TouchHandleDragged {
        pane_id: u64,
        which: SelectionHandleKind,
        local_x: f32,
        local_y: f32,
        viewport_width: f32,
        viewport_height: f32,
    },
    TouchHandleDragEnded {
        pane_id: u64,
    },
}

#[derive(Debug, Clone)]
pub(super) enum SelectionDragMode {
    Char(DocPos),
    Word { block: usize, anchor: Range<usize> },
    Block { anchor_block: usize },
}

#[derive(Debug, Clone)]
pub(super) enum PendingCanvasClick {
    Link(VisibleLinkRect),
    WordGhost,
}

/// Per-tab document and editor state owned directly by `FolioApp` and mutated exclusively
/// inside `FolioApp::update()`.
pub struct LiveTabModel {
    pub doc_id: u64,
    pub doc: SharedDocument,
    pub session: EditorSession,
    pub keymap: KeymapDispatcher,
    pub scroll_y: f64,
    pub last_viewport_width: f32,
    pub last_viewport_height: f32,
    pub canvas_origin_x: f32,
    pub canvas_origin_y: f32,
    pub last_pointer_window_y: f32,
    pub ime_preedit: Option<String>,
    pub shared_caret_rect: Arc<Mutex<Rect>>,
    pub last_selection_rect: Option<Rect>,
    /// Exact selection range that `last_selection_rect` was measured for on the last drawn frame.
    pub(crate) last_selection_rect_for: Option<Range<DocPos>>,
    pub last_selection_handles: Option<crate::render_list::SelectionHandleEndpoints>,
    pub touch_selection_active: bool,
    pub(super) touch_handle_anchor: Option<DocPos>,
    pub(super) touch_long_press_fired_seq: Option<u64>,
    pub visible_blocks: Arc<[VisibleBlockRect]>,
    /// Exact [`BlockPartingMotion`] applied when `visible_blocks` was last drawn (used to
    /// recover unparted rest Y coordinates for smooth HUD frame glides).
    pub last_applied_parting: Option<crate::render_list::BlockPartingMotion>,
    pub visible_images: Arc<[VisibleImageRect]>,
    pub visible_videos: Arc<[VisibleVideoRect]>,
    pub visible_transclusions: Arc<[VisibleTransclusionRect]>,
    pub visible_metadata: Option<VisibleMetadataRect>,
    pub visible_citations: Arc<[VisibleCitationRect]>,
    pub visible_links: Arc<[VisibleLinkRect]>,
    pub images_layout_epoch: u64,
    pub last_synced_images_epoch: u64,
    pub last_comment_anchors_sig: u64,
    pub last_drawn_scroll_y: f64,
    pub selected_blocks: BTreeSet<usize>,
    pub hovered_block: Option<(usize, crate::render_list::BlockInsertEdge)>,
    pub hovered_citation: Option<VisibleCitationRect>,
    pub hovered_link: Option<String>,
    pub active_word_ghost: Option<ActiveWordGhost>,
    pub word_ghost_rect: Option<Rect>,
    pub focus_filter: FocusFilter,
    pub(super) drag_selection: Option<SelectionDragMode>,
    pub(super) pending_canvas_click: Option<(PendingCanvasClick, iced::Point)>,
    pub(super) last_click_time: Option<Instant>,
    pub(super) last_click_pos: (f32, f32),
    pub(super) click_streak: u8,
    pub(crate) current_modifiers: keyboard::Modifiers,
    pub(super) preferred_visual_x: Option<f32>,
    pub(crate) block_selection_anchor: Option<usize>,
    /// Ephemeral: `true` after the user scrolled this tab by hand while the typewriter
    /// preference was on. While `true`, this tab behaves as if typewriter scroll were off.
    /// The next keyboard editor stroke dispatched to this tab clears it.
    pub typewriter_suspended: bool,
}

impl LiveTabModel {
    pub fn new(doc_id: u64, doc: SharedDocument, mode: KeymapMode) -> Self {
        let initial_caret = Rect {
            x: 48.0,
            y: DOCUMENT_TOP_PADDING_PX,
            width: 2.0,
            height: 28.0,
        };
        Self {
            doc_id,
            doc,
            session: EditorSession::new(),
            keymap: KeymapDispatcher::new(mode),
            scroll_y: 0.0,
            last_viewport_width: 1200.0,
            last_viewport_height: 800.0,
            canvas_origin_x: 0.0,
            canvas_origin_y: 0.0,
            last_pointer_window_y: 0.0,
            ime_preedit: None,
            shared_caret_rect: Arc::new(Mutex::new(initial_caret)),
            last_selection_rect: None,
            last_selection_rect_for: None,
            last_selection_handles: None,
            touch_selection_active: false,
            touch_handle_anchor: None,
            touch_long_press_fired_seq: None,
            visible_blocks: Arc::from([]),
            last_applied_parting: None,
            visible_images: Arc::from([]),
            visible_videos: Arc::from([]),
            visible_transclusions: Arc::from([]),
            visible_metadata: None,
            visible_citations: Arc::from([]),
            visible_links: Arc::from([]),
            images_layout_epoch: 0,
            last_synced_images_epoch: 0,
            last_comment_anchors_sig: 0,
            last_drawn_scroll_y: 0.0,
            selected_blocks: BTreeSet::new(),
            hovered_block: None,
            hovered_citation: None,
            hovered_link: None,
            active_word_ghost: None,
            word_ghost_rect: None,
            focus_filter: FocusFilter::None,
            drag_selection: None,
            pending_canvas_click: None,
            last_click_time: None,
            last_click_pos: (0.0, 0.0),
            click_streak: 0,
            current_modifiers: keyboard::Modifiers::empty(),
            preferred_visual_x: None,
            block_selection_anchor: None,
            typewriter_suspended: false,
        }
    }

    /// Single owner of the question "does typewriter centering apply to this tab right now?".
    /// `preference_on` is the persisted `AppSettings.typewriter_scroll` value.
    pub(crate) const fn typewriter_engaged(&self, preference_on: bool) -> bool {
        preference_on && !self.typewriter_suspended
    }

    /// Ends a typewriter suspension so the next frame re-centers on the caret.
    pub(crate) fn resume_typewriter(&mut self) {
        self.typewriter_suspended = false;
    }

    /// Returns the active editable block's text and UTF-8/UTF-16 selection offsets for
    /// soft-keyboard surrounding-text IME synchronization.
    pub fn surrounding_snapshot(&self) -> SurroundingSnapshot {
        self.doc.read(|doc| {
            let cur = doc.clamp_pos(self.session.cursor);
            let block_text = doc.block_text(cur.block).into_owned();
            let clamp = |raw: usize| {
                let mut b = raw.min(block_text.len());
                while b > 0 && !block_text.is_char_boundary(b) {
                    b -= 1;
                }
                b
            };
            let (sel_start, sel_end) = match self.session.selection() {
                Some(sel) if sel.start.block == cur.block && sel.end.block == cur.block => {
                    (clamp(sel.start.offset), clamp(sel.end.offset))
                }
                _ => {
                    let c = clamp(cur.offset);
                    (c, c)
                }
            };
            SurroundingSnapshot {
                selection_utf16: utf8_byte_to_utf16_offset(&block_text, sel_start)
                    ..utf8_byte_to_utf16_offset(&block_text, sel_end),
                selection_utf8: sel_start..sel_end,
                block_text,
                has_prev_block: cur.block > 0,
            }
        })
    }

    pub fn is_drag_selecting(&self) -> bool {
        self.drag_selection.is_some()
    }

    pub fn current_caret_rect(&self) -> Rect {
        *self
            .shared_caret_rect
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// Returns the half-open block index range currently visible in the viewport, or a window
    /// around the cursor before the first rendered frame populates `visible_blocks`.
    pub fn visible_block_range(&self, doc: &DocumentBuffer) -> Range<usize> {
        let total = doc.block_count();
        if let (Some(first), Some(last)) = (self.visible_blocks.first(), self.visible_blocks.last())
        {
            first.block_idx..(last.block_idx + 1).min(total)
        } else {
            let cur = doc.clamp_pos(self.session.cursor).block;
            cur.saturating_sub(10)..(cur + 30).min(total)
        }
    }

    /// Computes reading/editing progress through the document as `0..=100`.
    pub fn progress_percent(&self) -> u8 {
        self.doc.read(|doc| {
            let max_scroll =
                (doc.total_height() - f64::from(self.last_viewport_height) + 96.0).max(0.0);
            if max_scroll > 24.0 {
                return ((self.scroll_y / max_scroll).clamp(0.0, 1.0) * 100.0).round() as u8;
            }
            let n = doc.block_count();
            if n > 1 {
                let frac = self.session.cursor.block as f64 / (n - 1) as f64;
                return (frac.clamp(0.0, 1.0) * 100.0).round() as u8;
            }
            let len = doc.block_text_len(0);
            if len == 0 {
                0
            } else {
                ((self.session.cursor.offset.min(len) as f64 / len as f64) * 100.0).round() as u8
            }
        })
    }

    /// Computes the drop insertion index and horizontal indicator Y coordinate for gripper drag,
    /// grouping Dual Dialogue pairs into one visual row span so drops never snap inside a pair.
    pub fn compute_block_drop_target(&self, local_y: f32, total_blocks: usize) -> (usize, f32) {
        if self.visible_blocks.is_empty() {
            return (0, DOCUMENT_TOP_PADDING_PX);
        }
        let snap = self.doc.snapshot();
        let mut i = 0;
        let mut last_end_idx = 0usize;
        let mut last_bottom_y = DOCUMENT_TOP_PADDING_PX;

        while i < self.visible_blocks.len() {
            let br = self.visible_blocks[i];
            let (start_idx, end_idx, top_y, bottom_y) = if br.block_idx < snap.block_count()
                && let Some(pair) = folio_typo::dual_dialogue_pair_at(&snap, br.block_idx)
            {
                let full = pair.full_range();
                let mut top = br.y;
                let mut bot = br.y + br.height;
                let mut j = i + 1;
                while j < self.visible_blocks.len()
                    && full.contains(&self.visible_blocks[j].block_idx)
                {
                    let r = self.visible_blocks[j];
                    top = top.min(r.y);
                    bot = bot.max(r.y + r.height);
                    j += 1;
                }
                i = j;
                (full.start, full.end, top, bot)
            } else {
                i += 1;
                (br.block_idx, br.block_idx + 1, br.y, br.y + br.height)
            };

            let mid_y = (top_y + bottom_y) * 0.5;
            if local_y < mid_y {
                return (start_idx, top_y - 2.0);
            }
            last_end_idx = end_idx;
            last_bottom_y = bottom_y;
        }

        let idx = last_end_idx.min(total_blocks);
        (idx, last_bottom_y - 6.0)
    }

    /// Ensures the caret remains comfortably inside `[DOCUMENT_TOP_PADDING_PX, viewport_height - 56.0]`.
    pub fn scroll_caret_into_view(&mut self, doc: &DocumentBuffer) {
        let top_pad = f64::from(DOCUMENT_TOP_PADDING_PX);
        let block_y = doc.block_y_offset(self.session.cursor.block) + top_pad;
        let block_h = f64::from(doc.block(self.session.cursor.block).height());
        let vh = f64::from(self.last_viewport_height.max(120.0));
        let top_margin = top_pad;
        let bot_margin = 56.0;

        if block_y - self.scroll_y < top_margin {
            self.scroll_y = (block_y - top_margin).max(0.0);
        } else if (block_y + block_h.min(vh * 0.5)) - self.scroll_y > vh - bot_margin {
            let target = (block_y + block_h.min(vh * 0.5)) - (vh - bot_margin);
            let max_scroll = (doc.total_height() - vh + 200.0).max(0.0);
            self.scroll_y = target.clamp(0.0, max_scroll);
        }
    }
}

/// Shared rendering services, central `DocumentIndexHub`, and subscribed background workers.
pub struct SharedRenderServices {
    pub index_hub: Arc<DocumentIndexHub>,
    pub layout: Mutex<ParagraphLayoutEngine>,
    pub math: Option<MathLayoutEngine>,
    pub atlas: SharedGlyphAtlas,
    pub cpu_doc_cache: Mutex<CpuDocumentCache>,
    pub block_cache: Arc<UiBlockCache>,
    pub citation_cache: Arc<SharedCitationCache>,
    pub citation_worker: Arc<CitationWorker>,
    pub height_worker: Arc<HeightConvergenceWorker>,
    pub doc_usage_tags: Arc<RwLock<HashMap<u64, String>>>,
    pub image_dimensions: ArcSwap<HashMap<String, (u32, u32)>>,
    pub file_sync_worker: Arc<crate::file_sync_worker::FileSyncWorker>,
    pub transclusion_worker: Arc<crate::transclusion_worker::TransclusionWorker>,
    pub observed_scale: Arc<AtomicU32>,
    pub spell_dict: Arc<SpellDictionary>,
    pub spell_cache: Arc<SharedSpellCache>,
    pub spell_worker: Arc<SpellWorker>,
    pub ghost_min_chars: AtomicU8,
    pub search_cache: Arc<SharedSearchCache>,
    pub search_worker: Arc<SearchWorker>,
    pub entity_cache: Arc<folio_core::SharedEntityIndexCache>,
    pub entity_worker: Arc<folio_core::EntityIndexWorker>,
    pub screenplay_pagination_worker: Arc<folio_typo::ScreenplayPaginationWorker>,
    pub search_highlights: ArcSwap<SearchHighlightOverlay>,
    pub on_widget_event: RwLock<Option<WidgetEventCallback>>,
}

impl SharedRenderServices {
    /// Registers a push callback notified when `DocumentWidget::layout()` or `draw()` emits a
    /// `DocumentWidgetEvent`.
    pub fn set_on_widget_event(&self, cb: WidgetEventCallback) {
        if let Ok(mut guard) = self.on_widget_event.write() {
            *guard = Some(cb);
        }
    }

    /// Fires the registered widget-event push callback (if any).
    pub fn notify_widget_event(&self, event: DocumentWidgetEvent) {
        let cb = self.on_widget_event.read().ok().and_then(|g| g.clone());
        if let Some(cb) = cb {
            cb(event);
        }
    }

    /// Verifies invariants of all shared shaping, spellcheck, and search caches on demand.
    pub fn check_invariants(&self) {
        self.block_cache.check_invariants();
        self.spell_cache.check_invariants();
        self.search_cache.check_invariants();
        self.entity_cache.check_invariants();
    }

    /// Returns the resolved inline citation label map for `doc_id` (empty if none formatted yet).
    pub fn citation_labels_for_doc(&self, doc_id: u64) -> Arc<HashMap<String, String>> {
        self.citation_cache.inline_labels_for_doc(doc_id)
    }

    /// Computes an inline completion or autocorrect ghost for the word directly behind the caret.
    pub fn predict_active_ghost(
        &self,
        doc: &DocumentBuffer,
        session: &EditorSession,
        enabled: bool,
    ) -> Option<ActiveWordGhost> {
        if !enabled || self.spell_dict.is_empty() || session.selection().is_some() {
            return None;
        }
        let pos = doc.clamp_pos(session.cursor);
        let block = doc.block(pos.block);
        let (prev_word, cur_word) = word_ending_at(&block.data, pos.offset)?;
        let personal = self.spell_worker.personal();
        let ignore = self.spell_worker.session_ignore();
        let authors = self.spell_worker.cited_authors();
        let ctx = CheckContext {
            personal: &personal,
            session_ignore: &ignore,
            cited_authors: &authors,
        };
        let ngrams = self.spell_cache.ngrams();
        predict_word_ghost(
            WordGhostInput {
                block: pos.block,
                prev_word: prev_word.as_deref(),
                typed_word: &cur_word,
                min_chars: usize::from(self.ghost_min_chars.load(Ordering::Acquire)),
            },
            &self.spell_dict,
            &ngrams,
            &ctx,
        )
    }
}

/// Compact bitmask of boolean UI and interaction flags passed into `DocumentWidget`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct DocumentWidgetFlags(u16);

impl DocumentWidgetFlags {
    pub const NONE: Self = Self(0);
    pub const FOCUSED: Self = Self(1 << 0);
    pub const ACCEPTS_KEYBOARD: Self = Self(1 << 1);
    pub const AUTOCOMPLETE_OPEN: Self = Self(1 << 2);
    pub const BLOCK_MENU_OPEN: Self = Self(1 << 3);
    pub const BLOCK_DRAG_PENDING: Self = Self(1 << 4);
    pub const SPELLCHECK_ENABLED: Self = Self(1 << 5);
    pub const TYPEWRITER_SCROLL: Self = Self(1 << 6);
    pub const RECESSED_SURFACE: Self = Self(1 << 7);
    pub const SHOW_PAGE_BREAKS: Self = Self(1 << 8);
    pub const HEIGHT_AUTHORITY: Self = Self(1 << 9);

    pub const fn bits(&self) -> u16 {
        self.0
    }

    pub const fn with_focused(self, enabled: bool) -> Self {
        self.with_flag(Self::FOCUSED, enabled)
    }

    pub const fn with_accepts_keyboard(self, enabled: bool) -> Self {
        self.with_flag(Self::ACCEPTS_KEYBOARD, enabled)
    }

    pub const fn with_autocomplete_open(self, enabled: bool) -> Self {
        self.with_flag(Self::AUTOCOMPLETE_OPEN, enabled)
    }

    pub const fn with_block_menu_open(self, enabled: bool) -> Self {
        self.with_flag(Self::BLOCK_MENU_OPEN, enabled)
    }

    pub const fn with_block_drag_pending(self, enabled: bool) -> Self {
        self.with_flag(Self::BLOCK_DRAG_PENDING, enabled)
    }

    pub const fn with_spellcheck_enabled(self, enabled: bool) -> Self {
        self.with_flag(Self::SPELLCHECK_ENABLED, enabled)
    }

    pub const fn with_typewriter_scroll(self, enabled: bool) -> Self {
        self.with_flag(Self::TYPEWRITER_SCROLL, enabled)
    }

    pub const fn with_recessed_surface(self, enabled: bool) -> Self {
        self.with_flag(Self::RECESSED_SURFACE, enabled)
    }

    pub const fn with_show_page_breaks(self, enabled: bool) -> Self {
        self.with_flag(Self::SHOW_PAGE_BREAKS, enabled)
    }

    pub const fn with_height_authority(self, enabled: bool) -> Self {
        self.with_flag(Self::HEIGHT_AUTHORITY, enabled)
    }

    const fn with_flag(self, flag: Self, enabled: bool) -> Self {
        if enabled {
            Self(self.0 | flag.0)
        } else {
            Self(self.0 & !flag.0)
        }
    }

    pub const fn is_focused(&self) -> bool {
        (self.0 & Self::FOCUSED.0) != 0
    }

    pub const fn is_accepts_keyboard(&self) -> bool {
        (self.0 & Self::ACCEPTS_KEYBOARD.0) != 0
    }

    pub const fn is_autocomplete_open(&self) -> bool {
        (self.0 & Self::AUTOCOMPLETE_OPEN.0) != 0
    }

    pub const fn is_block_menu_open(&self) -> bool {
        (self.0 & Self::BLOCK_MENU_OPEN.0) != 0
    }

    pub const fn is_block_drag_pending(&self) -> bool {
        (self.0 & Self::BLOCK_DRAG_PENDING.0) != 0
    }

    pub const fn is_spellcheck_enabled(&self) -> bool {
        (self.0 & Self::SPELLCHECK_ENABLED.0) != 0
    }

    pub const fn is_typewriter_scroll(&self) -> bool {
        (self.0 & Self::TYPEWRITER_SCROLL.0) != 0
    }

    pub const fn is_recessed_surface(&self) -> bool {
        (self.0 & Self::RECESSED_SURFACE.0) != 0
    }

    pub const fn is_show_page_breaks(&self) -> bool {
        (self.0 & Self::SHOW_PAGE_BREAKS.0) != 0
    }

    pub const fn is_height_authority(&self) -> bool {
        (self.0 & Self::HEIGHT_AUTHORITY.0) != 0
    }
}

impl std::ops::BitOr for DocumentWidgetFlags {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

impl std::ops::BitOrAssign for DocumentWidgetFlags {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

/// Custom Iced widget rendering a two-level typed-block document via direct `wgpu` `Primitive`.
///
/// Participates in Iced's native [`Focusable`] protocol through a shared atomic focused-pane ID
/// (`0` = blurred, `pane_id` = focused) so clicks and `operation::focus` coordinate symmetrically
/// with every Iced `TextInput` without losing focus across sidebar toggles or pane splits.
pub struct DocumentWidget<Message> {
    pub pane_id: u64,
    pub flags: DocumentWidgetFlags,
    pub focused_editor_pane: Arc<AtomicU64>,
    pub block_drag_active: Option<usize>,
    pub drop_indicator: Option<crate::render_list::DropIndicator>,
    pub focused_spell_issue: Option<(usize, Range<usize>)>,
    pub view: DocumentViewSnapshot,
    pub services: Arc<SharedRenderServices>,
    pub theme: PaperTheme,
    pub typo: TypographyConfig,
    pub raster_mode: RasterMode,
    pub focus_dimming: FocusDimmingMode,
    pub metadata_card_height_px: f32,
    pub screenplay_page_breaks: Option<Arc<folio_typo::ScreenplayPageBreakMap>>,
    pub motion: CanvasMotionParams,
    pub on_signal: Box<dyn Fn(DocumentSignal) -> Message>,
}

impl<Message> DocumentWidget<Message> {
    /// Stable Iced focus widget [`Id`] registered in [`Widget::operate`] for `pane_id`.
    pub fn focus_id(pane_id: u64) -> Id {
        Id::from(format!("doc-pane-{pane_id}"))
    }

    /// Returns `true` when this pane holds Iced keyboard focus and no modal overlay blocks input.
    pub(super) fn is_keyboard_focused(&self) -> bool {
        self.flags.is_accepts_keyboard()
            && self.focused_editor_pane.load(Ordering::Acquire) == self.pane_id
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum PendingFocus {
    #[default]
    None,
    Focused,
    Blurred,
}

pub(super) struct DocWidgetState {
    pub(super) pane_id: u64,
    pub(super) tab_id: u64,
    pub(super) focused_editor_pane: Arc<AtomicU64>,
    pub(super) last_pointer_window_pos: iced::Point,
    pub(super) left_button_down: bool,
    pub(super) left_press_local: Option<iced::Point>,
    pub(super) pending_focus: PendingFocus,
    pub(super) pending_modifiers: Option<keyboard::Modifiers>,
    pub(super) last_reported_viewport: Option<(f32, f32)>,
    pub(in crate::doc_widget) touch: touch::TouchGestureState,
}

impl Focusable for DocWidgetState {
    fn is_focused(&self) -> bool {
        self.focused_editor_pane.load(Ordering::Acquire) == self.pane_id
    }

    fn focus(&mut self) {
        self.focused_editor_pane
            .store(self.pane_id, Ordering::Release);
    }

    fn unfocus(&mut self) {
        let _ = self.focused_editor_pane.compare_exchange(
            self.pane_id,
            0,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }
}

impl<Message, Theme> Widget<Message, Theme, iced::Renderer> for DocumentWidget<Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<DocWidgetState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(DocWidgetState {
            pane_id: self.pane_id,
            tab_id: self.view.tab_id,
            focused_editor_pane: Arc::clone(&self.focused_editor_pane),
            last_pointer_window_pos: iced::Point::ORIGIN,
            left_button_down: false,
            left_press_local: None,
            pending_focus: PendingFocus::None,
            pending_modifiers: None,
            last_reported_viewport: None,
            touch: touch::TouchGestureState::default(),
        })
    }

    fn diff(&self, tree: &mut Tree) {
        let state = tree.state.downcast_mut::<DocWidgetState>();
        state.pane_id = self.pane_id;
        if state.tab_id != self.view.tab_id {
            state.tab_id = self.view.tab_id;
            state.last_reported_viewport = None;
        } else if state.last_reported_viewport.is_some_and(|(w, h)| {
            (w - self.view.viewport.width).abs() <= 0.5
                && (h - self.view.viewport.height).abs() <= 0.5
        }) {
            state.last_reported_viewport = None;
        }
        state.pending_focus = PendingFocus::None;
        state.pending_modifiers = None;
        if !Arc::ptr_eq(&state.focused_editor_pane, &self.focused_editor_pane) {
            state.focused_editor_pane = Arc::clone(&self.focused_editor_pane);
        }
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        _renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        let state = tree.state.downcast_mut::<DocWidgetState>();
        let id = Self::focus_id(self.pane_id);
        operation.focusable(Some(&id), layout.bounds(), state);
    }

    fn size(&self) -> Size<Length> {
        Size {
            width: Length::Fill,
            height: Length::Fill,
        }
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        _renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let node = layout::atomic(limits, Length::Fill, Length::Fill);
        let sz = node.size();
        if sz.width > 1.0 && sz.height > 1.0 {
            let state = tree.state.downcast_mut::<DocWidgetState>();
            let view_differs = (self.view.viewport.width - sz.width).abs() > 0.5
                || (self.view.viewport.height - sz.height).abs() > 0.5;
            let already_reported = state.last_reported_viewport.is_some_and(|(w, h)| {
                (w - sz.width).abs() <= 0.5 && (h - sz.height).abs() <= 0.5
            });
            if view_differs && !already_reported {
                state.last_reported_viewport = Some((sz.width, sz.height));
                self.services
                    .notify_widget_event(DocumentWidgetEvent::PaneViewportSized {
                        tab_id: self.view.tab_id,
                        width: sz.width,
                        height: sz.height,
                    });
            }
        }
        node
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<DocWidgetState>();
        let mut ctx = UpdateContext {
            state,
            bounds: layout.bounds(),
            cursor,
            clipboard,
            shell,
        };
        self.handle_update_event(event, &mut ctx);
    }

    fn mouse_interaction(
        &self,
        _tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        if self.block_drag_active.is_some() {
            if self.drop_indicator.is_some_and(|d| d.invalid) {
                return mouse::Interaction::NotAllowed;
            }
            return mouse::Interaction::Grabbing;
        }
        if let Some(pos) = cursor.position_in(layout.bounds()) {
            let over_ghost = !self.view.is_drag_selecting
                && self.view.active_word_ghost.is_some()
                && self
                    .view
                    .word_ghost_rect
                    .is_some_and(|r| geometry::hit_test_word_ghost(r, pos, false));
            let over_link = !self.view.is_drag_selecting
                && geometry::find_hovered_link(&self.view.visible_links, pos).is_some();
            if over_ghost || over_link {
                return mouse::Interaction::Pointer;
            }
            mouse::Interaction::Text
        } else {
            mouse::Interaction::default()
        }
    }

    fn draw(
        &self,
        _tree: &Tree,
        renderer: &mut iced::Renderer,
        _theme: &Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let Ok(mut layout_engine) = self.services.layout.lock() else {
            return;
        };
        let Ok(mut atlas) = self.services.atlas.0.lock() else {
            return;
        };
        let doc_id = self.view.doc_id;
        let labels = self.services.citation_labels_for_doc(doc_id);
        let labels_epoch = self.services.citation_cache.labels_epoch();
        let img_dims_guard = self.services.image_dimensions.load();

        #[cfg(not(target_arch = "wasm32"))]
        let scale_factor = match renderer {
            iced::Renderer::Secondary(tiny_skia_renderer)
                if tiny_skia_renderer.has_observed_scale() =>
            {
                let observed = tiny_skia_renderer.scale_factor().clamp(0.5, 4.0);
                self.services
                    .observed_scale
                    .store(observed.to_bits(), Ordering::Relaxed);
                observed
            }
            _ => f32::from_bits(self.services.observed_scale.load(Ordering::Relaxed))
                .clamp(0.5, 4.0),
        };
        #[cfg(target_arch = "wasm32")]
        let scale_factor =
            f32::from_bits(self.services.observed_scale.load(Ordering::Relaxed)).clamp(0.5, 4.0);
        let snap = self.view.doc.snapshot();
        let search_ov = self.services.search_highlights.load_full();
        let search_highlights = search_ov
            .matches_snapshot(doc_id, snap.version)
            .then_some(search_ov);
        let viewport_width = bounds.width.max(1.0);
        let viewport_height = bounds.height.max(1.0);
        let params = DocumentFrameParams {
            viewport_width,
            viewport_height,
            scroll_y: self.view.viewport.scroll_y,
            scale_factor,
            theme: self.theme,
            surface: if self.flags.is_recessed_surface() {
                PaneSurface::Recessed
            } else {
                PaneSurface::Paper
            },
            typo: self.typo.clone(),
            raster_mode: self.raster_mode,
            focus_dimming: self.focus_dimming,
            focus_filter: self.view.focus_filter.clone(),
            typewriter_scroll: self.flags.is_typewriter_scroll(),
            show_page_breaks: self.flags.is_show_page_breaks(),
            ime_preedit: self.view.ime_preedit.clone(),
            show_caret: self.is_keyboard_focused(),
            drop_indicator: self.drop_indicator,
            dragging_block: self.block_drag_active,
            selected_blocks: self.view.selected_blocks.clone(),
            image_dimensions: HashMap::new(),
            labels_epoch,
            spell: SpellFrameParams {
                cache: Some(Arc::clone(&self.services.spell_cache)),
                dict_epoch: self.services.spell_worker.dict_epoch(),
                enabled: self.flags.is_spellcheck_enabled(),
                focused_issue: self.focused_spell_issue.clone(),
                active_ghost: if self.is_keyboard_focused() && !self.flags.is_autocomplete_open() {
                    self.view.active_word_ghost.clone()
                } else {
                    None
                },
            },
            search_highlights,
            metadata_card_height_px: self.metadata_card_height_px,
            screenplay_page_breaks: self.screenplay_page_breaks.clone(),
            motion: self.motion,
            transclusion: TransclusionFrameParams {
                doc_id,
                hovered_block: self.view.hover.block.map(|(idx, _)| idx),
            },
        };

        let entity_focus_matcher = match &self.view.focus_filter {
            FocusFilter::Entity { canonical_name } => Some(
                self.services
                    .cached_entity_focus_matcher(doc_id, &snap, canonical_name),
            ),
            _ => None,
        };
        let mut prepared = build_document_frame_from_snapshot_shared(
            &snap,
            &self.view.cursor_state,
            FrameRenderResources {
                layout_engine: &mut layout_engine,
                math_engine: self.services.math.as_ref(),
                atlas: &mut atlas,
                block_cache: &self.services.block_cache,
            },
            (
                &params,
                FrameSharedOverrides {
                    image_dimensions: Some(&img_dims_guard),
                    entity_focus_matcher,
                },
            ),
            CitationFrameCtx {
                doc_id,
                cache: Some(&self.services.citation_cache),
                resolve: |items: &[folio_core::CitationToken]| {
                    resolve_citation_label(items, &labels)
                },
            },
        );
        #[cfg(not(target_arch = "wasm32"))]
        let cpu_atlas_snapshot = matches!(renderer, iced::Renderer::Secondary(_))
            .then(|| AtlasSnapshot::from_atlas(&atlas));
        #[cfg(target_arch = "wasm32")]
        let cpu_atlas_snapshot: Option<AtlasSnapshot> = None;
        drop(atlas);
        drop(layout_engine);

        if self.services.index_hub.active_doc_id() == doc_id {
            self.services
                .index_hub
                .set_active_viewport(prepared.visible_blocks.clone());
        }

        let prepared_quads = std::mem::take(&mut prepared.quads);
        let drawn_scroll_y = self.sync_frame_geometry_and_heights(&snap, bounds, prepared);

        self.submit_frame_to_renderer(
            renderer,
            FrameSubmitGeometry {
                bounds,
                scale_factor,
                #[cfg(not(target_arch = "wasm32"))]
                scroll_y: drawn_scroll_y,
            },
            prepared_quads,
            cpu_atlas_snapshot,
        );
        #[cfg(target_arch = "wasm32")]
        let _ = drawn_scroll_y;
    }
}

#[derive(Clone, Copy)]
struct FrameSubmitGeometry {
    bounds: Rectangle,
    scale_factor: f32,
    #[cfg(not(target_arch = "wasm32"))]
    scroll_y: f64,
}

impl<Message> DocumentWidget<Message> {
    fn sync_frame_geometry_and_heights(
        &self,
        snap: &folio_core::DocumentSnapshot,
        bounds: Rectangle,
        prepared: crate::render_list::PreparedDocumentFrame,
    ) -> f64 {
        let doc_id = self.view.doc_id;
        let viewport_width = bounds.width.max(1.0);
        let viewport_height = bounds.height.max(1.0);
        let comment_sig = compute_comment_anchors_sig(snap, &prepared.block_rects);
        let typewriter_target_scroll_y = (self.flags.is_typewriter_scroll()
            && (prepared.target_scroll_y - self.view.viewport.scroll_y).abs() > 0.01)
            .then_some(prepared.target_scroll_y);
        let drawn_scroll_y = prepared.target_scroll_y;

        *self
            .view
            .shared_caret_rect
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = prepared.caret_viewport_rect;

        let geometry_changed = (self.view.viewport.width - viewport_width).abs() > 0.01
            || (self.view.viewport.height - viewport_height).abs() > 0.01
            || (self.view.viewport.origin_x - bounds.x).abs() > 0.01
            || (self.view.viewport.origin_y - bounds.y).abs() > 0.01
            || self.view.last_selection_rect != prepared.selection_viewport_rect
            || self.view.last_selection_handles != prepared.selection_handles
            || self.view.word_ghost_rect != prepared.word_ghost_viewport_rect
            || self.view.visible_blocks.as_ref() != prepared.block_rects.as_slice()
            || self.view.media.images.as_ref() != prepared.image_rects.as_slice()
            || self.view.media.videos.as_ref() != prepared.video_rects.as_slice()
            || self.view.media.transclusions.as_ref() != prepared.transclusion_rects.as_slice()
            || self.view.media.metadata != prepared.metadata_rect
            || self.view.visible_citations.as_ref() != prepared.citation_rects.as_slice()
            || self.view.visible_links.as_ref() != prepared.link_rects.as_slice()
            || self.view.viewport.comment_anchors_sig != comment_sig
            || (self.view.viewport.last_drawn_scroll_y - drawn_scroll_y).abs() > 0.01
            || typewriter_target_scroll_y.is_some();

        if self.flags.is_height_authority() && !prepared.measured_heights.is_empty() {
            let height_changed = prepared.measured_heights.iter().any(|entry| {
                entry.block_idx < snap.block_count()
                    && (snap.block(entry.block_idx).height() - entry.height_px).abs() >= 0.01
            });
            let wb = TreeWriteback::heights(doc_id, snap, None, prepared.measured_heights);
            if height_changed {
                let _ = self.services.index_hub.writeback_sender().send(wb);
            } else {
                let _ = self.view.doc.apply_writeback(wb);
            }
        }
        if geometry_changed {
            self.services
                .notify_widget_event(DocumentWidgetEvent::FrameGeometryReady(Box::new(
                    FrameGeometryUpdate {
                        tab_id: self.view.tab_id,
                        viewport_width,
                        viewport_height,
                        canvas_origin_x: bounds.x,
                        canvas_origin_y: bounds.y,
                        last_selection_rect: prepared.selection_viewport_rect,
                        last_selection_handles: prepared.selection_handles,
                        word_ghost_rect: prepared.word_ghost_viewport_rect,
                        visible_blocks: Arc::from(prepared.block_rects),
                        applied_parting: self.motion.block_parting,
                        visible_images: Arc::from(prepared.image_rects),
                        visible_videos: Arc::from(prepared.video_rects),
                        visible_transclusions: Arc::from(prepared.transclusion_rects),
                        visible_metadata: prepared.metadata_rect,
                        visible_citations: Arc::from(prepared.citation_rects),
                        visible_links: Arc::from(prepared.link_rects),
                        comment_anchors_sig: comment_sig,
                        drawn_scroll_y,
                        typewriter_target_scroll_y,
                    },
                )));
        }
        drawn_scroll_y
    }

    fn submit_frame_to_renderer(
        &self,
        renderer: &mut iced::Renderer,
        geom: FrameSubmitGeometry,
        quads: Vec<crate::render_list::GpuQuad>,
        cpu_atlas_snapshot: Option<AtlasSnapshot>,
    ) {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = cpu_atlas_snapshot;
            renderer.draw_primitive(
                geom.bounds,
                DocumentPrimitive {
                    pane_id: self.pane_id,
                    scale_factor: geom.scale_factor,
                    observed_scale: Arc::clone(&self.services.observed_scale),
                    quads: Arc::from(quads),
                    atlas: self.services.atlas.clone(),
                    atlas_generation: 0,
                },
            );
        }
        #[cfg(not(target_arch = "wasm32"))]
        match renderer {
            iced::Renderer::Primary(wgpu_renderer) => {
                wgpu_renderer.draw_primitive(
                    geom.bounds,
                    DocumentPrimitive {
                        pane_id: self.pane_id,
                        scale_factor: geom.scale_factor,
                        observed_scale: Arc::clone(&self.services.observed_scale),
                        quads: Arc::from(quads),
                        atlas: self.services.atlas.clone(),
                        atlas_generation: 0,
                    },
                );
            }
            iced::Renderer::Secondary(tiny_skia_renderer) => {
                let atlas_snap = cpu_atlas_snapshot.or_else(|| {
                    self.services
                        .atlas
                        .0
                        .lock()
                        .ok()
                        .map(|atlas| AtlasSnapshot::from_atlas(&atlas))
                });
                if let (Some(atlas_snap), Ok(mut cpu_cache)) =
                    (atlas_snap, self.services.cpu_doc_cache.lock())
                {
                    draw_document_cpu(
                        tiny_skia_renderer,
                        &mut cpu_cache,
                        CpuDrawParams {
                            pane_id: self.pane_id,
                            bounds: geom.bounds,
                            scale_factor: geom.scale_factor,
                            scroll_y: geom.scroll_y,
                            quads: &quads,
                            atlas: &atlas_snap,
                        },
                    );
                }
            }
        }
    }
}

fn compute_comment_anchors_sig(
    doc: &DocumentSnapshot,
    block_rects: &[VisibleBlockRect],
) -> u64 {
    let mut h: u64 = 0;
    let total = doc.block_count();
    for br in block_rects {
        if br.block_idx >= total {
            continue;
        }
        let b = doc.block(br.block_idx);
        let ann = doc.block_annotations_or_empty(b.id);
        if ann.comments().is_empty() {
            continue;
        }
        h = h
            .wrapping_mul(0x9E37_79B9_7F4A_7C15)
            .wrapping_add(b.id)
            .wrapping_add(doc.version())
            .wrapping_add(ann.comments().len() as u64)
            .wrapping_add(u64::from(br.y.round().to_bits()))
            .wrapping_add(u64::from((br.x + br.width).round().to_bits()));
    }
    h
}

impl<'a, Message: 'a, Theme: 'a> From<DocumentWidget<Message>>
    for Element<'a, Message, Theme, iced::Renderer>
{
    fn from(w: DocumentWidget<Message>) -> Self {
        Self::new(w)
    }
}
