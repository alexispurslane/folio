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

/// Latest drawn hit-test geometry written synchronously by `DocumentWidget::draw()` so
/// scrolling updates block/citation/link rects without triggering redundant `FrameGeometryReady`
/// echo redraws.
#[derive(Debug, Clone, PartialEq)]
pub struct DrawnHitGeometry {
    pub visible_blocks: Arc<[VisibleBlockRect]>,
    pub visible_citations: Arc<[VisibleCitationRect]>,
    pub visible_links: Arc<[VisibleLinkRect]>,
    pub word_ghost_rect: Option<Rect>,
    pub applied_parting: Option<BlockPartingMotion>,
    pub drawn_scroll_y: f64,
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
    pub shared_drawn_geometry: Arc<Mutex<Option<DrawnHitGeometry>>>,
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

    fn fresh_drawn_geometry(&self) -> Option<DrawnHitGeometry> {
        let guard = self
            .shared_drawn_geometry
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard
            .as_ref()
            .filter(|d| (d.drawn_scroll_y - self.viewport.scroll_y).abs() <= 0.5)
            .cloned()
    }

    /// Returns the latest visible block rectangles matching the active scroll position.
    #[must_use]
    pub fn latest_visible_blocks(&self) -> Arc<[VisibleBlockRect]> {
        self.fresh_drawn_geometry()
            .map_or_else(|| Arc::clone(&self.visible_blocks), |d| d.visible_blocks)
    }

    /// Returns the latest visible citation rectangles matching the active scroll position.
    #[must_use]
    pub fn latest_visible_citations(&self) -> Arc<[VisibleCitationRect]> {
        self.fresh_drawn_geometry().map_or_else(
            || Arc::clone(&self.visible_citations),
            |d| d.visible_citations,
        )
    }

    /// Returns the latest visible link rectangles matching the active scroll position.
    #[must_use]
    pub fn latest_visible_links(&self) -> Arc<[VisibleLinkRect]> {
        self.fresh_drawn_geometry()
            .map_or_else(|| Arc::clone(&self.visible_links), |d| d.visible_links)
    }

    /// Returns `true` when freshly drawn geometry diverges from what `FolioApp::view()` already
    /// predicts for Iced overlays (viewport/origin, selection, images/videos/transclusions/metadata,
    /// comment anchors, typewriter scroll, initial boot, or active chrome anchor blocks).
    pub(super) fn needs_chrome_frame_geometry_event(
        &self,
        bounds: iced::Rectangle,
        drawn_blocks: &[VisibleBlockRect],
        prepared: &crate::render_list::PreparedDocumentFrame,
        sig_and_typewriter: (u64, bool),
    ) -> bool {
        let (comment_sig, has_typewriter_target) = sig_and_typewriter;
        let viewport_width = bounds.width.max(1.0);
        let viewport_height = bounds.height.max(1.0);
        if (self.viewport.width - viewport_width).abs() > 0.01
            || (self.viewport.height - viewport_height).abs() > 0.01
            || (self.viewport.origin_x - bounds.x).abs() > 0.01
            || (self.viewport.origin_y - bounds.y).abs() > 0.01
            || has_typewriter_target
            || (self.visible_blocks.is_empty() && !drawn_blocks.is_empty())
            || !opt_rect_approx_eq(self.last_selection_rect, prepared.selection_viewport_rect)
            || !opt_handles_approx_eq(self.last_selection_handles, prepared.selection_handles)
            || !opt_rect_approx_eq(self.word_ghost_rect, prepared.word_ghost_viewport_rect)
            || self.viewport.comment_anchors_sig != comment_sig
            || self.media_overlays_changed(prepared)
        {
            return true;
        }
        self.chrome_anchor_blocks_drifted(drawn_blocks)
    }

    fn media_overlays_changed(&self, prepared: &crate::render_list::PreparedDocumentFrame) -> bool {
        let imgs_eq = keyed_rects_approx_eq(
            self.media.images.as_ref(),
            &prepared.image_rects,
            |r| (r.block_idx, r.path.as_str()),
            |r| Rect { x: r.x, y: r.y, width: r.width, height: r.height },
        );
        let vids_eq = keyed_rects_approx_eq(
            self.media.videos.as_ref(),
            &prepared.video_rects,
            |r| (r.block_idx, r.path.as_str()),
            |r| Rect { x: r.x, y: r.y, width: r.width, height: r.height },
        );
        let trans_eq = keyed_rects_approx_eq(
            self.media.transclusions.as_ref(),
            &prepared.transclusion_rects,
            |r| (r.block_idx, r.span_end, r.target.as_str(), r.needs_attention),
            |r| Rect { x: r.x, y: r.y, width: r.width, height: r.height },
        );
        let meta_eq = match (self.media.metadata, prepared.metadata_rect) {
            (None, None) => true,
            (Some(a), Some(b)) => {
                a.block_idx == b.block_idx
                    && a.block_id == b.block_id
                    && rect_approx_eq(
                        Rect { x: a.x, y: a.y, width: a.width, height: a.height },
                        Rect { x: b.x, y: b.y, width: b.width, height: b.height },
                    )
            }
            _ => false,
        };
        !(imgs_eq && vids_eq && trans_eq && meta_eq)
    }

    fn chrome_anchor_blocks_drifted(&self, drawn_blocks: &[VisibleBlockRect]) -> bool {
        let prev = self.visible_blocks.as_ref();
        let candidates = [
            Some(self.cursor_state.cursor.block),
            self.hover.block.map(|(idx, _)| idx),
            self.selected_blocks.iter().next().copied(),
            self.selected_blocks.iter().next_back().copied(),
        ];
        candidates
            .into_iter()
            .flatten()
            .any(|idx| anchor_block_drifted(prev, drawn_blocks, idx))
    }
}

fn rect_approx_eq(a: Rect, b: Rect) -> bool {
    (a.x - b.x).abs() <= 0.5
        && (a.y - b.y).abs() <= 0.5
        && (a.width - b.width).abs() <= 0.5
        && (a.height - b.height).abs() <= 0.5
}

fn opt_rect_approx_eq(a: Option<Rect>, b: Option<Rect>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => rect_approx_eq(x, y),
        _ => false,
    }
}

fn opt_handles_approx_eq(
    a: Option<crate::render_list::SelectionHandleEndpoints>,
    b: Option<crate::render_list::SelectionHandleEndpoints>,
) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => {
            rect_approx_eq(x.start_caret, y.start_caret)
                && rect_approx_eq(x.end_caret, y.end_caret)
        }
        _ => false,
    }
}

fn keyed_rects_approx_eq<'a, T, K: PartialEq>(
    a: &'a [T],
    b: &'a [T],
    key: impl Fn(&'a T) -> K,
    rect: impl Fn(&T) -> Rect,
) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(x, y)| key(x) == key(y) && rect_approx_eq(rect(x), rect(y)))
}

fn anchor_block_drifted(
    prev: &[VisibleBlockRect],
    next: &[VisibleBlockRect],
    block_idx: usize,
) -> bool {
    let a = prev.iter().copied().find(|b| b.block_idx == block_idx);
    let b = next.iter().copied().find(|b| b.block_idx == block_idx);
    match (a, b) {
        (None, None) => false,
        (Some(pa), Some(pb)) => !(pa.block_idx == pb.block_idx
            && pa.block_type == pb.block_type
            && (pa.x - pb.x).abs() <= 0.5
            && (pa.y - pb.y).abs() <= 0.5
            && (pa.width - pb.width).abs() <= 0.5
            && (pa.height - pb.height).abs() <= 0.5
            && (pa.grip_y - pb.grip_y).abs() <= 0.5),
        _ => true,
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
            shared_drawn_geometry: Arc::clone(&self.shared_drawn_geometry),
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

    /// Synchronizes `visible_blocks`, `visible_citations`, `visible_links`, `word_ghost_rect`,
    /// `last_applied_parting`, and `last_drawn_scroll_y` from the latest synchronous draw when
    /// it matches `self.scroll_y` within `0.5 px`.
    pub fn sync_from_shared_drawn_geometry(&mut self) {
        let drawn = self
            .shared_drawn_geometry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let Some(drawn) = drawn else {
            return;
        };
        if (drawn.drawn_scroll_y - self.scroll_y).abs() > 0.5 {
            return;
        }
        self.visible_blocks = drawn.visible_blocks;
        self.visible_citations = drawn.visible_citations;
        self.visible_links = drawn.visible_links;
        self.word_ghost_rect = drawn.word_ghost_rect;
        self.last_applied_parting = drawn.applied_parting;
        self.last_drawn_scroll_y = drawn.drawn_scroll_y;
    }

    /// Clears cached synchronous draw hit-test geometry (used when tests seed rects manually).
    pub fn clear_shared_drawn_geometry(&mut self) {
        *self
            .shared_drawn_geometry
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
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
