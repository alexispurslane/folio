//! Folio Iced shell and direct wgpu document renderer.

pub mod doc_widget;
pub mod render_list;
pub mod theme;
pub mod wgpu_doc;

pub use doc_widget::{DocumentSignal, DocumentWidget, LiveTabModel, SharedRenderServices};
pub use render_list::{
    DocumentFrameParams, FocusDimmingMode, GpuQuad, PreparedDocumentFrame, build_document_frame,
};
pub use theme::{PaperTheme, ThemePalette};
pub use wgpu_doc::{DOCUMENT_SHADER_WGSL, DocumentPipeline, DocumentPrimitive, SharedGlyphAtlas};
