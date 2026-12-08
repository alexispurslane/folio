//! Print-grade typography engine: HarfRust shaping, Parley layout, Knuth-Plass
//! optimal line breaking, Liang hyphenation, hanging punctuation, and background
//! height convergence.

pub mod convergence;
pub mod fonts;
pub mod knuth_plass;
pub mod layout;

pub use convergence::{HeightConvergenceWorker, MeasuredBlockHeight};
pub use fonts::{ArticleFont, FontLibrary, LoadedFontFace};
pub use knuth_plass::{
    AlignmentMode, BrokenLine, KpItem, break_lines_greedy, break_lines_knuth_plass,
    hyphenate_word_en_us, optical_protrusion_factors,
};
pub use layout::{
    ParagraphLayoutEngine, PositionedGlyph, PositionedInlineObject, PositionedLine,
    PositionedParagraph, Rect, TypographyConfig,
};
