//! Folio Iced shell and direct wgpu document renderer.

pub mod app;
pub mod doc_widget;
pub mod render_list;
pub mod settings;
pub mod theme;
pub mod wgpu_doc;
pub mod workspace;

pub use app::{FolioApp, run};
pub use settings::{AppSettings, SETTINGS_SCHEMA_VERSION, default_settings_path};

pub use doc_widget::{
    DocumentSignal, DocumentWidget, LiveTabModel, SharedRenderServices, UnclampedPin,
};
pub use render_list::{
    BlockQuadStyleKey, CachedBlockQuads, DocumentFrameParams, FocusDimmingMode, GpuQuad,
    LocalCitationRect, PreparedDocumentFrame, SpellFrameParams, UiBlockCache, VisibleBlockRect,
    VisibleCitationRect, VisibleImageRect, build_document_frame, citation_popup_rect,
    compute_image_display_rect, resolve_gripper_target,
};
pub use theme::{PaperTheme, ThemePalette};
pub use wgpu_doc::{DOCUMENT_SHADER_WGSL, DocumentPipeline, DocumentPrimitive, SharedGlyphAtlas};
pub use workspace::{DocId, DropZone, PaneId, PaneNode, SplitAxis, TabEntry, TabId, WorkspaceLayout};
