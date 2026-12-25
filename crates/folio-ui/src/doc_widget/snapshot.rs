//! Immutable per-frame view snapshot passed into `DocumentWidget` and geometry updates pushed
//! back to `FolioApp::update` via `WorkerEvent`.

use super::LiveTabModel;
use crate::render_list::{
    BlockPartingMotion, FocusFilter, FrameCursorState, VisibleBlockRect, VisibleCitationRect,
    VisibleImageRect, VisibleLinkRect, VisibleMetadataRect, VisibleTransclusionRect,
    VisibleVideoRect,
};
use folio_core::SharedDocument;
use folio_spell::ActiveWordGhost;
use folio_typo::Rect;
use iced::keyboard;
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

/// Cached hover targets captured from `LiveTabModel` for read-only pointer hit-testing.
#[derive(Clone)]
pub struct HoverViewSnapshot {
    pub block: Option<(usize, crate::render_list::BlockInsertEdge)>,
    pub citation: Option<VisibleCitationRect>,
    pub link: Option<String>,
}

/// Last drawn viewport bounds, scroll state, and layout epochs captured from `LiveTabModel`.
#[derive(Clone, Copy)]
pub struct ViewportViewSnapshot {
    pub scroll_y: f64,
    pub last_drawn_scroll_y: f64,
    pub width: f32,
    pub height: f32,
    pub origin_x: f32,
    pub origin_y: f32,
    pub images_layout_epoch: u64,
    pub last_synced_images_epoch: u64,
    pub comment_anchors_sig: u64,
}

/// Cached visible media and metadata rectangles captured from `LiveTabModel`.
#[derive(Clone)]
pub struct VisibleMediaSnapshot {
    pub images: Arc<[VisibleImageRect]>,
    pub videos: Arc<[VisibleVideoRect]>,
    pub transclusions: Arc<[VisibleTransclusionRect]>,
    pub metadata: Option<VisibleMetadataRect>,
}

/// Lightweight immutable snapshot of one `LiveTabModel` passed into `DocumentWidget` during
/// `FolioApp::view()`.
///
/// Shares `visible_*` slices via O(1) `Arc<[T]>` clones and carries only `FrameCursorState`
/// instead of `EditorSession` / `KillRing` so `view()` never locks a mutex or clones vectors
/// on warm frames.
#[derive(Clone)]
pub struct DocumentViewSnapshot {
    pub tab_id: u64,
    pub doc_id: u64,
    pub doc: SharedDocument,
    pub cursor_state: FrameCursorState,
    pub viewport: ViewportViewSnapshot,
    pub hover: HoverViewSnapshot,
    pub media: VisibleMediaSnapshot,
    pub ime_preedit: Option<String>,
    pub shared_caret_rect: Arc<Mutex<Rect>>,
    pub last_selection_rect: Option<Rect>,
    pub last_selection_handles: Option<crate::render_list::SelectionHandleEndpoints>,
    pub word_ghost_rect: Option<Rect>,
    pub visible_blocks: Arc<[VisibleBlockRect]>,
    pub visible_citations: Arc<[VisibleCitationRect]>,
    pub visible_links: Arc<[VisibleLinkRect]>,
    pub selected_blocks: BTreeSet<usize>,
    pub active_word_ghost: Option<ActiveWordGhost>,
    pub focus_filter: FocusFilter,
    pub is_drag_selecting: bool,
    pub touch_selection_active: bool,
    pub touch_long_press_fired_seq: Option<u64>,
    pub pending_link_press_pos: Option<iced::Point>,
    pub current_modifiers: keyboard::Modifiers,
    pub has_pending_prefix: bool,
}

/// Geometry, overlay anchors, and optional typewriter scroll target produced by
/// `DocumentWidget::draw()` and applied to `LiveTabModel` inside `FolioApp::update()`.
#[derive(Debug, Clone, PartialEq)]
pub struct FrameGeometryUpdate {
    pub tab_id: u64,
    pub viewport_width: f32,
    pub viewport_height: f32,
    pub canvas_origin_x: f32,
    pub canvas_origin_y: f32,
    pub last_selection_rect: Option<Rect>,
    pub last_selection_handles: Option<crate::render_list::SelectionHandleEndpoints>,
    pub word_ghost_rect: Option<Rect>,
    pub visible_blocks: Arc<[VisibleBlockRect]>,
    pub applied_parting: Option<BlockPartingMotion>,
    pub visible_images: Arc<[VisibleImageRect]>,
    pub visible_videos: Arc<[VisibleVideoRect]>,
    pub visible_transclusions: Arc<[VisibleTransclusionRect]>,
    pub visible_metadata: Option<VisibleMetadataRect>,
    pub visible_citations: Arc<[VisibleCitationRect]>,
    pub visible_links: Arc<[VisibleLinkRect]>,
    pub comment_anchors_sig: u64,
    pub drawn_scroll_y: f64,
    pub typewriter_target_scroll_y: Option<f64>,
}

/// Read-only layout/draw notification pushed from `DocumentWidget` into `FolioApp`'s
/// `WorkerEvent` channel without mutating `LiveTabModel` in place.
#[derive(Debug, Clone, PartialEq)]
pub enum DocumentWidgetEvent {
    FrameGeometryReady(Box<FrameGeometryUpdate>),
    PaneViewportSized {
        tab_id: u64,
        width: f32,
        height: f32,
    },
}

/// Push callback registered by `FolioApp` on `SharedRenderServices` to receive
/// `DocumentWidgetEvent`s from `DocumentWidget::layout()` and `DocumentWidget::draw()`.
pub type WidgetEventCallback = Arc<dyn Fn(DocumentWidgetEvent) + Send + Sync>;

impl DocumentViewSnapshot {
    /// Returns the most recently drawn viewport-local caret rectangle.
    pub fn current_caret_rect(&self) -> Rect {
        *self
            .shared_caret_rect
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }
}

impl LiveTabModel {
    /// Captures a lightweight immutable `DocumentViewSnapshot` for `DocumentWidget` in O(1)
    /// for all cached visible-geometry slices.
    pub fn view_snapshot(&self, tab_id: u64) -> DocumentViewSnapshot {
        DocumentViewSnapshot {
            tab_id,
            doc_id: self.doc_id,
            doc: self.doc.clone(),
            cursor_state: FrameCursorState::from_session(&self.session)
                .with_touch_handles(self.touch_selection_active),
            viewport: ViewportViewSnapshot {
                scroll_y: self.scroll_y,
                last_drawn_scroll_y: self.last_drawn_scroll_y,
                width: self.last_viewport_width,
                height: self.last_viewport_height,
                origin_x: self.canvas_origin_x,
                origin_y: self.canvas_origin_y,
                images_layout_epoch: self.images_layout_epoch,
                last_synced_images_epoch: self.last_synced_images_epoch,
                comment_anchors_sig: self.last_comment_anchors_sig,
            },
            hover: HoverViewSnapshot {
                block: self.hovered_block,
                citation: self.hovered_citation.clone(),
                link: self.hovered_link.clone(),
            },
            media: VisibleMediaSnapshot {
                images: Arc::clone(&self.visible_images),
                videos: Arc::clone(&self.visible_videos),
                transclusions: Arc::clone(&self.visible_transclusions),
                metadata: self.visible_metadata,
            },
            ime_preedit: self.ime_preedit.clone(),
            shared_caret_rect: Arc::clone(&self.shared_caret_rect),
            last_selection_rect: self.last_selection_rect,
            last_selection_handles: self.last_selection_handles,
            word_ghost_rect: self.word_ghost_rect,
            visible_blocks: Arc::clone(&self.visible_blocks),
            visible_citations: Arc::clone(&self.visible_citations),
            visible_links: Arc::clone(&self.visible_links),
            selected_blocks: self.selected_blocks.clone(),
            active_word_ghost: self.active_word_ghost.clone(),
            focus_filter: self.focus_filter.clone(),
            is_drag_selecting: self.drag_selection.is_some(),
            touch_selection_active: self.touch_selection_active,
            touch_long_press_fired_seq: self.touch_long_press_fired_seq,
            pending_link_press_pos: self.pending_canvas_click.as_ref().map(|(_, p)| *p),
            current_modifiers: self.current_modifiers,
            has_pending_prefix: self.keymap.pending_prefix().is_some(),
        }
    }

    /// Applies one `FrameGeometryUpdate` emitted by `DocumentWidget::draw()`.
    ///
    /// Returns `true` when `images_layout_epoch` advanced because selection or overlay anchors
    /// changed.
    pub fn apply_frame_geometry(&mut self, geom: FrameGeometryUpdate) -> bool {
        let initial_epoch = self.images_layout_epoch;
        self.last_viewport_width = geom.viewport_width;
        self.last_viewport_height = geom.viewport_height;
        self.canvas_origin_x = geom.canvas_origin_x;
        self.canvas_origin_y = geom.canvas_origin_y;
        if self.last_selection_rect != geom.last_selection_rect {
            self.last_selection_rect = geom.last_selection_rect;
            self.images_layout_epoch = self.images_layout_epoch.wrapping_add(1);
        }
        self.last_selection_handles = geom.last_selection_handles;
        self.word_ghost_rect = geom.word_ghost_rect;
        self.last_selection_rect_for = self.session.selection();
        self.visible_blocks = geom.visible_blocks;
        self.last_applied_parting = geom.applied_parting;
        self.visible_citations = geom.visible_citations;
        self.visible_links = geom.visible_links;
        if self.visible_images != geom.visible_images
            || self.visible_videos != geom.visible_videos
            || self.visible_transclusions != geom.visible_transclusions
            || self.visible_metadata != geom.visible_metadata
            || self.last_comment_anchors_sig != geom.comment_anchors_sig
        {
            self.visible_images = geom.visible_images;
            self.visible_videos = geom.visible_videos;
            self.visible_transclusions = geom.visible_transclusions;
            self.visible_metadata = geom.visible_metadata;
            self.last_comment_anchors_sig = geom.comment_anchors_sig;
            self.images_layout_epoch = self.images_layout_epoch.wrapping_add(1);
        }
        self.last_drawn_scroll_y = geom.drawn_scroll_y;
        if let Some(target_y) = geom.typewriter_target_scroll_y {
            self.scroll_y = target_y;
        }
        self.images_layout_epoch != initial_epoch
    }
}
