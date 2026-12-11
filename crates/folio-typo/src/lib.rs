//! Print-grade typography engine: HarfRust shaping, Parley layout, Knuth-Plass
//! optimal line breaking, Liang hyphenation, hanging punctuation, OpenType MATH
//! equation layout, Skrifa/Zeno 1/4-pixel subpixel glyph atlas, shared three-state
//! progressive block cache, and background height convergence.

pub mod atlas;
pub mod block_cache;
pub mod convergence;
pub mod fonts;
pub mod knuth_plass;
pub mod layout;
pub mod math;
pub mod optical_margin;

pub use atlas::{AtlasDirtyRegion, AtlasGlyph, GlyphAtlas, GlyphKey, GlyphRequest, RasterMode};
pub use block_cache::{
    BULLET_INDENT_PX, BlockCacheKey, BlockCacheLookup, BlockCacheStage, BlockCacheStats,
    CALLOUT_BLOCK_GAP_PX, CALLOUT_BOTTOM_PAD_PX, CALLOUT_HEADER_H_PX, CALLOUT_PAD_X_PX,
    DEFAULT_FULL_LIMIT, DEFAULT_SHAPED_LIMIT, FullBlockPayload, NUMBERED_INDENT_PX,
    QUOTE_INDENT_PX, SharedBlockCache, TODO_BLOCK_GAP_PX, TODO_BOTTOM_PAD_PX, TODO_BOX_MIN_H_PX,
    TODO_NOTE_Y_PX, TODO_PAD_X_PX, callout_total_height, clamped_frame_typography,
    effective_block_typography, hash_typography_config, measured_prose_block_height,
    todo_total_height,
};
pub use convergence::{
    CONVERGENCE_LARGE_DOC_RADIUS, CitationLabelsProvider, ConvergenceJob, ConvergenceScope,
    HEIGHT_WRITEBACK_BATCH_SIZE, HeightConvergenceWorker, MeasuredBlockHeight,
};
pub use fonts::{ArticleFont, FontLibrary, LoadedFontFace};
pub use knuth_plass::{
    AlignmentMode, BrokenLine, KpItem, break_lines_greedy, break_lines_knuth_plass,
    hyphenate_word_en_us, optical_protrusion_factors,
};
pub use layout::{
    CaretSpan, ParagraphLayoutEngine, PositionedGlyph, PositionedInlineObject, PositionedLine,
    PositionedParagraph, Rect, TypographyConfig, VarCoords,
};
pub use math::{MathGlyph, MathLayout, MathLayoutEngine, MathRule};
pub use optical_margin::{
    FontOpticalProfile, GRID_NARROW_LETTER_RATIO, GlyphMarginMetrics, INNER_GAP_TAPER_LIMIT_EM,
    MarginReference, OpticalFaceRef, OpticalMarginCache, compute_margin_protrusion_em,
};
