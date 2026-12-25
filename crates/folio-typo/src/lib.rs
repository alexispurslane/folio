//! Print-grade typography engine: HarfRust shaping, Parley layout, Knuth-Plass
//! optimal line breaking, Liang hyphenation, hanging punctuation, OpenType MATH
//! equation layout, Skrifa/Zeno 1/4-pixel subpixel glyph atlas, shared three-state
//! progressive block cache, and background height convergence.

pub mod atlas;
pub mod block_cache;
pub mod block_raster;
mod colr;
pub mod convergence;
pub mod fonts;
pub mod good_rag;
pub mod knuth_plass;
pub mod layout;
mod layout_assemble;
mod layout_breaks;
#[cfg(target_os = "linux")]
pub mod linux_fonts;
pub mod math;
pub mod optical_margin;
pub mod screenplay;
pub mod screenplay_pdf;

pub use atlas::{
    AtlasDirtyRegion, AtlasGlyph, GlyphAtlas, GlyphKey, GlyphRequest, RasterMode, blob_font_id,
};
pub use block_cache::{
    BULLET_INDENT_PX, BlockCacheKey, BlockCacheLookup, BlockCacheStage, BlockCacheStats,
    CALLOUT_BLOCK_GAP_PX, CALLOUT_BOTTOM_PAD_PX, CALLOUT_HEADER_H_PX, CALLOUT_PAD_X_PX,
    DEFAULT_FULL_LIMIT, DEFAULT_SHAPED_LIMIT, DESKTOP_HORIZONTAL_MARGIN_PX, FullBlockPayload,
    MOBILE_HORIZONTAL_MARGIN_PX, NUMBERED_INDENT_PX, QUOTE_INDENT_PX, SharedBlockCache,
    callout_total_height, clamped_frame_typography, effective_block_typography,
    effective_quote_indent_px, hash_typography_config, measured_prose_block_height,
    responsive_centered_margin_x, responsive_horizontal_margin_px,
};
pub use block_raster::{
    BlockRasterOptions, RenderedBlockPng, rasterize_math_png, rasterize_styled_table_png,
    rasterize_table_png,
};
pub use convergence::{
    CONVERGENCE_LARGE_DOC_RADIUS, CitationLabelsProvider, ConvergenceJob, ConvergenceScope,
    HEIGHT_WRITEBACK_BATCH_SIZE, HeightConvergenceWorker, MeasuredBlockHeight,
};
pub use fonts::{ArticleFont, CourierPrimePdfFonts, FontBytes, FontLibrary, LoadedFontFace};
pub use good_rag::{
    RAG_TRACKING_LIMIT_EM, RAG_WORD_SPACE_LIMIT, RagInputs, RagParagraph, break_lines_good_rag,
    rag_break_cost,
};
#[cfg(target_os = "linux")]
pub use linux_fonts::{
    FallbackCandidate, FontDiscoveryEnv, LinuxFallbackCacheOutcome, ParsedLinuxFontConfig,
    default_linux_font_cache_path, load_linux_system_fonts, load_linux_system_fonts_with_cache,
    parse_linux_font_config, rank_emoji_families, rank_script_fallbacks,
};
pub use knuth_plass::{
    AlignmentMode, BrokenLine, HeadingAlignment, KpItem, break_lines_greedy,
    break_lines_knuth_plass, break_lines_knuth_plass_frozen_prefix,
    break_lines_knuth_plass_with_indent, hyphenate_word_en_us, optical_protrusion_factors,
};
pub use layout::{
    BaseFontSlant, CaretSpan, ParagraphLayoutEngine, PositionedGlyph, PositionedInlineObject,
    PositionedLine, PositionedParagraph, Rect, TypographyConfig, VarCoords,
};
pub use math::{MathGlyph, MathLayout, MathLayoutEngine, MathRule};
pub use optical_margin::{
    FontOpticalProfile, GRID_NARROW_LETTER_RATIO, GlyphMarginMetrics, INNER_GAP_TAPER_LIMIT_EM,
    MarginReference, OpticalFaceRef, OpticalMarginCache, compute_margin_protrusion_em,
};
pub use screenplay::{
    DualColumnMetrics, DualDialoguePair, DualDialogueRun, SCREENPLAY_LINE_HEIGHT_MULT,
    SCREENPLAY_LINES_PER_PAGE, ScreenplayBlockMetrics, detect_dual_dialogue_pair,
    dual_dialogue_block_tree_height, dual_dialogue_column_typography, dual_dialogue_pair_at,
    format_eighths_of_page, screenplay_page_body_height_px, script_block_height,
    script_block_typography, script_display_text, script_vertical_spacing_lines,
};
pub use screenplay_pdf::{
    PageBreakAnchor, PaginationPublishedCallback, PaperSize, ScreenplayPageBreakMap,
    ScreenplayPaginationWorker, ScreenplayPdfOptions, ScreenplayPdfOutput, ScreenplayRunPages,
    compute_screenplay_page_breaks, export_screenplay_pdf, export_screenplay_pdf_with_fonts,
};
