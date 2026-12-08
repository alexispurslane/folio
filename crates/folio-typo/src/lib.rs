//! Print-grade typography engine: HarfRust shaping, Parley layout, Knuth-Plass
//! optimal line breaking, Liang hyphenation, hanging punctuation, OpenType MATH
//! equation layout, Skrifa/Zeno 1/4-pixel subpixel glyph atlas, and background
//! height convergence.

pub mod atlas;
pub mod convergence;
pub mod fonts;
pub mod knuth_plass;
pub mod layout;
pub mod math;

pub use atlas::{AtlasDirtyRegion, AtlasGlyph, GlyphAtlas, GlyphKey, RasterMode};
pub use convergence::{HeightConvergenceWorker, MeasuredBlockHeight};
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
