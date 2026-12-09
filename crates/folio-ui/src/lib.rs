//! Folio Iced shell and direct wgpu document renderer.

pub mod app;
pub mod doc_widget;
pub mod font_preview;
pub mod icons;
pub mod render_list;
pub mod settings;
pub mod spell_minimap;
pub mod theme;
pub mod wgpu_doc;
pub mod workspace;

pub use app::{FolioApp, run};
pub use font_preview::{
    FontPreviewKey, FontPreviewViewport, RenderedFontPreview, render_font_preview_handle,
    render_font_preview_rgba,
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
    FrameRenderResources, GpuQuad, LocalCitationRect, PreparedDocumentFrame, SpellFrameParams,
    UiBlockCache, VisibleBlockRect, VisibleCitationRect, VisibleImageRect, build_document_frame,
    citation_popup_rect, compute_image_display_rect, resolve_gripper_target,
};
pub use theme::{PaperTheme, ThemePalette};
pub use wgpu_doc::{DOCUMENT_SHADER_WGSL, DocumentPipeline, DocumentPrimitive, SharedGlyphAtlas};
pub use workspace::{
    DocId, DropZone, PaneId, PaneNode, PaneRect, SplitAxis, TabEntry, TabId, WorkspaceLayout,
};
