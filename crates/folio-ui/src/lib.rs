//! Folio Iced shell and direct wgpu document renderer.

pub mod app;
pub mod doc_map;
pub mod doc_widget;
pub mod font_preview;
pub mod icons;
pub mod kit;
pub mod match_review;
pub mod render_list;
pub mod search_worker;
pub mod settings;
pub mod spell_minimap;
pub mod theme;
pub mod wgpu_doc;
pub mod workspace;

pub use app::{FolioApp, LeftDrawer, RightDrawer, run};
pub use doc_map::{
    DocumentMapBacking, DocumentMapBlock, DocumentMapBlockKind, DocumentMapCamera, DocumentMapData,
    DocumentMapFrame, DocumentMapHit, DocumentMapItem, DocumentMapItemVisual, DocumentMapLayout,
    DocumentMapMatches, DocumentMapPill, DocumentMapSource, DocumentMapViewport,
    SCRUB_RAIL_GUTTER_W, SCRUB_RAIL_HIT_W, UnifiedDocumentMap, UnifiedDocumentMapHandlers,
    UnifiedDocumentMapView, VIRTUAL_WINDOW_BLOCK_THRESHOLD, WordPillLru, build_document_map,
    compute_document_map_layout, compute_viewport_camera_frame, focused_document_map_y,
    hit_test_document_map, scrub_rail_thumb_rect, scrub_rail_y_to_fraction,
};
pub use font_preview::{
    FontPreviewKey, FontPreviewViewport, RenderedFontPreview, render_font_preview_handle,
    render_font_preview_rgba,
};
pub use match_review::{
    DocumentMatchMinimap, MatchAnchor, MatchMinimapBlock, MatchMinimapBlockSpan, MatchMinimapData,
    MatchMinimapHit, MatchMinimapLayout, MatchMinimapPill, MatchMinimapView, MatchMinimapWord,
    MatchReviewColors, MatchReviewPanelSpec, build_match_minimap_from_doc,
    build_match_minimap_from_spell, compute_match_minimap_layout, focused_match_minimap_y,
    hit_test_match_minimap, view_match_review_panel,
};
pub use settings::{
    AppSettings, MAX_RECENT_FILES, OpenTypeSettings, PanelSettings, SETTINGS_SCHEMA_VERSION,
    default_settings_path,
};
pub use spell_minimap::{
    MinimapBlockSpan, MinimapHit, MinimapLayout, MinimapPill, MinimapSnapshot, SpellingMinimap,
    compute_minimap_layout, focused_issue_minimap_y, hit_test_minimap,
};

pub use doc_widget::{
    DocumentSignal, DocumentWidget, DocumentWidgetFlags, LiveTabModel, SharedRenderServices,
    UnclampedPin,
};
pub use render_list::{
    BlockQuadStyleKey, CachedBlockQuads, DocumentFrameParams, FocusDimmingMode,
    FrameRenderResources, GpuQuad, LocalCitationRect, PreparedDocumentFrame,
    SearchHighlightOverlay, SearchHighlightSpan, SpellFrameParams, UiBlockCache, VisibleBlockRect,
    VisibleCitationRect, VisibleImageRect, build_document_frame, citation_popup_rect,
    compute_image_display_rect, resolve_gripper_target,
};
pub use search_worker::{
    BlockMatchRun, ReadyReplaceAllBatch, ReplaceAllRequest, SYNC_SEARCH_BLOCK_THRESHOLD,
    SearchRequest, SearchSnapshotMeta, SearchWorker, SharedSearchCache,
};
pub use theme::{PaperTheme, ThemePalette};
pub use wgpu_doc::{DOCUMENT_SHADER_WGSL, DocumentPipeline, DocumentPrimitive, SharedGlyphAtlas};
pub use workspace::{
    DocId, DropZone, PaneId, PaneNode, PaneRect, SplitAxis, TabEntry, TabId, WorkspaceLayout,
};
