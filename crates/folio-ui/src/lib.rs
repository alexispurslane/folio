//! Folio Iced shell and direct wgpu document renderer.

#[cfg(target_os = "android")]
pub mod android_shell;
pub mod app;
pub mod block_picker;
pub mod command_palette;
pub mod cpu_doc;
pub mod doc_map;
pub mod doc_widget;
pub mod file_sync_worker;
pub mod font_preview;
pub mod icons;
#[cfg(target_os = "ios")]
pub mod ios_shell;
pub mod kinetic_scrollable;
pub mod kit;
pub mod match_review;
pub mod motion;
pub mod motion_widgets;
pub mod platform;
pub mod popover_dropdown;
pub mod render_list;
pub mod responsive;
pub mod search_worker;
pub mod settings;
pub mod text_field;
pub mod theme;
pub mod transclusion_worker;
pub mod unicode_picker;
pub mod video_player;
#[cfg(target_arch = "wasm32")]
pub mod wasm_shell;
pub mod wgpu_doc;
pub mod wordstar_grammar;
pub mod workspace;

pub use app::{
    CliAction, FolioApp, LeftDrawer, RightDrawer, WorkerEvent, parse_cli_args, run, run_with_paths,
};
pub use command_palette::{
    PALETTE_MAX_RESULTS, PaletteCommandId, PaletteCommandSpec, PaletteContext, PaletteHotkey,
    PaletteMatch, PaletteMessage, PaletteNavKey, PaletteUsageEntry, PanelTarget,
    PublishAvailability, command_to_message, command_unavailable_reason, rank_palette_commands,
    record_palette_usage,
};
pub use doc_map::{
    DocumentMapBacking, DocumentMapBlock, DocumentMapBlockKind, DocumentMapCamera, DocumentMapData,
    DocumentMapFrame, DocumentMapHit, DocumentMapItem, DocumentMapItemVisual, DocumentMapLayout,
    DocumentMapMatches, DocumentMapPill, DocumentMapSource, DocumentMapTouchPanMode,
    DocumentMapViewport, UnifiedDocumentMap, UnifiedDocumentMapHandlers, UnifiedDocumentMapView,
    VIEWPORT_HANDLE_HIT_W, VIRTUAL_WINDOW_BLOCK_THRESHOLD, WordPillLru, build_document_map,
    build_document_map_with_secondary, classify_document_map_touch_pan,
    compute_document_map_layout, compute_viewport_camera_frame, focused_document_map_y,
    hit_test_document_map, viewport_handle_drag_to_fraction, viewport_handle_hit_rect,
};
pub use file_sync_worker::{
    DiskSubscriberView, ExternalDiskConflictEvent, FileSyncDecision, FileSyncSubscription,
    FileSyncWorker, MAX_SYNC_FILE_BYTES, TransclusionFileSub, classify_disk_change,
};
pub use font_preview::{
    FontPreviewCache, FontPreviewKey, FontPreviewViewport, RenderedFontPreview,
    render_font_preview_rgba,
};
pub use match_review::{
    MatchAnchor, MatchMinimapWord, MatchReviewColors, MatchReviewPanelSpec,
    view_match_review_panel,
};
pub use platform::{MobileAppDirs, PlatformHostCallbacks, SafeInsets};
pub use popover_dropdown::{
    POPOVER_CHEVRON_DOWN_ID, POPOVER_OPEN_HEADER_ID, POPOVER_SELECTED_CHECK_ID, PopoverDropdown,
    PopoverOption, PopoverTriggerConfig, PopoverTriggerStyle, clamp_popover_rect,
    open_popover_dropdown, step_dropdown_index,
};
pub use responsive::{
    ANDROID_MIN_TOUCH_TARGET_DP, ChromeInputMode, ChromeTier, ChromeTouchDensity,
    MAX_CHROME_TOUCH_SCALE, OverlayDrawerSide, ResponsiveMetrics, SidebarPlacement,
    compute_chrome_touch_scale,
};
pub use settings::{
    AppSettings, CanvasGuideSettings, ConfirmationSettings, FocusChromeSettings,
    IntegrationSettings, MAX_RECENT_FILES, OpenTypeSettings, PanelSettings,
    PublishIntegrationSettings, SETTINGS_SCHEMA_VERSION, UpdateSettings, WritingBehaviorSettings,
    default_settings_path,
};

pub use doc_widget::{
    DocumentImeEvent, DocumentSignal, DocumentViewSnapshot, DocumentWidget, DocumentWidgetEvent,
    DocumentWidgetFlags, FrameGeometryUpdate, LiveTabModel, SelectionHandleKind,
    SelectionRangeOutcome, SharedRenderServices, SurroundingSnapshot, SurroundingTextDelta,
    SurroundingTextareaEvent, UnclampedPin, WidgetEventCallback, classify_selection_range,
};
pub use render_list::{
    BLOCK_INSERT_BOTTOM_BUTTON_ID, BLOCK_INSERT_TOP_BUTTON_ID, BlockInsertEdge, BlockPartingMotion,
    BlockQuadStyleKey, CachedBlockQuads, CanvasMotionParams, CanvasRangeFlash, CitationFrameCtx,
    DOCUMENT_TOP_PADDING_PX, DocumentFrameParams, DragGhostFrameParams, EasingBlockGap, FlashKind,
    FlashScope, FocusDimmingMode, FocusFilter, FrameCursorState, FrameRenderResources, GpuQuad,
    HoveredBlock, LocalCitationRect, LocalLinkRect, MAX_CANVAS_RANGE_FLASHES, MAX_PARTING_GAPS,
    PANE_HEADER_SLOT_HEIGHT_PX, PaneSurface, PreparedDocumentFrame, SearchHighlightOverlay,
    SearchHighlightSpan, SelectionHandleEndpoints, SpellFrameParams, TransclusionFrameParams,
    UiBlockCache,
    VisibleBlockRect, VisibleCitationRect, VisibleImageRect, VisibleLinkKind, VisibleLinkRect,
    VisibleMetadataRect, VisibleTransclusionRect, VisibleVideoRect, block_matches_focus_filter,
    build_document_frame, build_document_frame_from_snapshot, build_document_frame_with_citations,
    citation_popup_rect, compute_image_display_rect, flash_yellow_color, resolve_flash_bg,
    resolve_gripper_target,
};
pub use search_worker::{
    BlockMatchRun, ReadyReplaceAllBatch, ReplaceAllRequest, SYNC_SEARCH_BLOCK_THRESHOLD,
    SearchRequest, SearchSnapshot, SearchSnapshotMeta, SearchWorker, SharedSearchCache,
};
pub use theme::{PaperTheme, SystemAppearance, ThemePalette, ThemePreference};
pub use transclusion_worker::{
    ParentTransclusionSlot, TransclusionDocRegistration, TransclusionSyncWorker,
    TransclusionWorker,
};
pub use unicode_picker::{
    UNICODE_PICKER_GRID_COLS, UNICODE_PICKER_POPUP_ID, UNICODE_PICKER_SEARCH_ID, UnicodeCategory,
    UnicodeEntry, UnicodeMatch, UnicodePickerAction, parse_hex_codepoint, rank_unicode_entries,
    step_unicode_grid,
};
pub use wgpu_doc::{DOCUMENT_SHADER_WGSL, DocumentPipeline, DocumentPrimitive, SharedGlyphAtlas};
pub use wordstar_grammar::{
    WORDSTAR_DWELL_MS, WORDSTAR_HUD_RAILS_ID, WORDSTAR_PAPER_VEIL_ALPHA_DARK,
    WORDSTAR_PAPER_VEIL_ALPHA_LIGHT, WORDSTAR_PARTING_ABOVE_PX, WORDSTAR_PARTING_BELOW_BASE_PX,
    WORDSTAR_PARTING_BELOW_SEL_EXTRA_PX, WORDSTAR_PARTING_BELOW_SEL_ONLY_PX, WORDSTAR_RAIL_DECK_ID,
    WORDSTAR_RAIL_LEFT_ID, WORDSTAR_RAIL_LOWER_ID, WORDSTAR_RAIL_RIGHT_ID, WORDSTAR_RAIL_SEL_ID,
    WORDSTAR_RAIL_TOP_ID, WORDSTAR_SLOT_BOLD_ID, WORDSTAR_SLOT_COPY_ID, WORDSTAR_SLOT_CUT_ID,
    WORDSTAR_SLOT_DUPLICATE_ID, WORDSTAR_SLOT_INSERT_BELOW_ID, WORDSTAR_SLOT_ITALIC_ID,
    WORDSTAR_SLOT_LINK_ID,
    WORDSTAR_SLOT_MOVE_DOWN_ID, WORDSTAR_SLOT_MOVE_UP_ID, WORDSTAR_SLOT_PASTE_ID,
    WORDSTAR_SLOT_REDO_ID, WORDSTAR_SLOT_STRIKE_ID, WORDSTAR_SLOT_TURN_INTO_ID,
    WORDSTAR_SLOT_UNDERLINE_ID, WORDSTAR_SLOT_UNDO_ID, SentenceStepOutcome, WordStarHudState,
    WordStarRingMode, WordStarSlot, map_wordstar_chord, step_sentence_offset,
    sync_whole_block_selection_promotion,
};
pub use workspace::{
    DocId, DropZone, PaneEdgeSeams, PaneId, PaneNode, PaneRect, SplitAxis, TabEntry, TabId,
    WorkspaceLayout,
};
