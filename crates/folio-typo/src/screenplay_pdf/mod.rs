//! Self-contained paginated Screenplay PDF 1.4 exporter.
//!
//! Produces standard 12 pt Courier Prime (10 CPI = 7.2 pt/char, 12 pt line height, 1.5 in left
//! margin, 1.0 in top/bottom/right margins, 55 lines/page on US Letter) PDF 1.4 files with
//! optional title page, embedded TrueType Courier Prime faces, top-right page numbering, strict
//! keep-with-next, automatic `(MORE)` and `(CONT'D)` dialogue splits, same-speaker `(CONT'D)`
//! after intervening action, side-by-side Dual Dialogue columns, inline bold / italic / underline
//! rendering, and automatic omission of `Omitted` blocks and annotations.

mod paginator;
mod pdf_encode;

use crate::fonts::CourierPrimePdfFonts;
use folio_core::DocumentBuffer;

pub(crate) const FONT_SIZE_PT: f32 = 12.0;
pub(crate) const CHAR_WIDTH_PT: f32 = 7.2;
pub(crate) const LINE_HEIGHT_PT: f32 = 12.0;
pub(crate) const LEFT_MARGIN_PT: f32 = 108.0;
pub(crate) const TOP_MARGIN_PT: f32 = 72.0;
pub(crate) const RIGHT_MARGIN_PT: f32 = 72.0;
pub(crate) const BOTTOM_MARGIN_PT: f32 = 72.0;

pub(crate) const CHARACTER_X_PT: f32 = 266.4;
pub(crate) const PARENTHETICAL_X_PT: f32 = 223.2;
pub(crate) const DIALOGUE_X_PT: f32 = 180.0;
pub(crate) const DUAL_GAP_PT: f32 = 14.4;

pub(crate) const STYLE_BOLD: u8 = 1 << 0;
pub(crate) const STYLE_ITALIC: u8 = 1 << 1;
pub(crate) const STYLE_UNDERLINE: u8 = 1 << 2;

/// Target physical paper size for paginated screenplay PDF output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PaperSize {
    /// US Letter (`8.5 x 11 in` = `612.0 x 792.0 pt`).
    #[default]
    UsLetter,
    /// ISO A4 (`210 x 297 mm` = `595.28 x 841.89 pt`).
    A4,
}

impl PaperSize {
    /// Page `(width_pt, height_pt)` in PostScript points (`1 in = 72 pt`).
    pub const fn dimensions_pt(self) -> (f32, f32) {
        match self {
            Self::UsLetter => (612.0, 792.0),
            Self::A4 => (595.28, 841.89),
        }
    }
}

/// Configuration options for [`export_screenplay_pdf`] and [`export_screenplay_pdf_with_fonts`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenplayPdfOptions {
    pub paper: PaperSize,
    pub include_title_page: bool,
    pub auto_contd: bool,
}

impl Default for ScreenplayPdfOptions {
    fn default() -> Self {
        Self {
            paper: PaperSize::UsLetter,
            include_title_page: true,
            auto_contd: true,
        }
    }
}

/// Binary PDF 1.4 artifact and page metadata produced by [`export_screenplay_pdf`] and
/// [`export_screenplay_pdf_with_fonts`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenplayPdfOutput {
    pub bytes: Vec<u8>,
    pub page_count: usize,
    pub has_title_page: bool,
}

/// Exports `doc` into a spec-compliant paginated Screenplay PDF 1.4 byte buffer using
/// Standard-14 Courier font references. Prefer [`export_screenplay_pdf_with_fonts`] when
/// bundled Courier Prime TrueType bytes are available.
pub fn export_screenplay_pdf(
    doc: &DocumentBuffer,
    opts: &ScreenplayPdfOptions,
) -> ScreenplayPdfOutput {
    export_screenplay_pdf_with_fonts(doc, opts, None)
}

/// Exports `doc` into a spec-compliant paginated Screenplay PDF 1.4 byte buffer, embedding
/// each used Courier Prime TrueType face when `fonts` supplies its TTF bytes.
pub fn export_screenplay_pdf_with_fonts(
    doc: &DocumentBuffer,
    opts: &ScreenplayPdfOptions,
    fonts: Option<&CourierPrimePdfFonts>,
) -> ScreenplayPdfOutput {
    let spec = PageLayoutSpec::new(opts.paper);
    let title_page_cmds = opts
        .include_title_page
        .then(|| doc.document_metadata().filter(|meta| !meta.is_empty()))
        .flatten()
        .map(|meta| paginator::build_title_page(spec, meta));

    let units = paginator::build_pagination_units(doc, spec, opts.auto_contd);
    let mut paginator = paginator::PdfPaginator::new(spec);
    paginator.paginate_units(&units);
    let body_pages = paginator.finish();

    let has_title_page = title_page_cmds.is_some();
    let page_count = usize::from(has_title_page) + body_pages.len();
    let bytes = pdf_encode::encode_pdf_1_4(spec, title_page_cmds.as_deref(), &body_pages, fonts);

    ScreenplayPdfOutput {
        bytes,
        page_count,
        has_title_page,
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct PageLayoutSpec {
    pub(crate) width_pt: f32,
    pub(crate) height_pt: f32,
    pub(crate) lines_per_page: usize,
    pub(crate) right_edge_x: f32,
    pub(crate) body_chars: usize,
    pub(crate) char_chars: usize,
    pub(crate) paren_chars: usize,
    pub(crate) dialogue_chars: usize,
    pub(crate) dual_col_chars: usize,
    pub(crate) dual_right_x: f32,
}

impl PageLayoutSpec {
    pub(crate) fn new(paper: PaperSize) -> Self {
        let (width_pt, height_pt) = paper.dimensions_pt();
        let usable_h = (height_pt - TOP_MARGIN_PT - BOTTOM_MARGIN_PT).max(LINE_HEIGHT_PT);
        let lines_per_page = (usable_h / LINE_HEIGHT_PT).floor() as usize + 1;
        let right_edge_x = width_pt - RIGHT_MARGIN_PT;
        let body_w = (right_edge_x - LEFT_MARGIN_PT).max(120.0);
        let body_chars = ((body_w / CHAR_WIDTH_PT).round() as usize).max(20);
        let char_w = (right_edge_x - CHARACTER_X_PT).max(120.0);
        let char_chars = ((char_w / CHAR_WIDTH_PT).round() as usize).max(16);
        let dual_col_w = ((body_w - DUAL_GAP_PT) * 0.5).max(100.0);
        let dual_col_chars = ((dual_col_w / CHAR_WIDTH_PT).floor() as usize).max(14);
        let dual_right_x = LEFT_MARGIN_PT + dual_col_w + DUAL_GAP_PT;

        Self {
            width_pt,
            height_pt,
            lines_per_page,
            right_edge_x,
            body_chars,
            char_chars,
            paren_chars: 25,
            dialogue_chars: 35,
            dual_col_chars,
            dual_right_x,
        }
    }

    #[inline]
    pub(crate) fn row_y(self, row: usize) -> f32 {
        (self.height_pt - TOP_MARGIN_PT) - (row as f32) * LINE_HEIGHT_PT
    }

    #[inline]
    pub(crate) fn header_y(self) -> f32 {
        self.height_pt - 36.0
    }
}

#[derive(Debug, Clone)]
pub(crate) struct StyledSegment {
    pub(crate) text: String,
    pub(crate) style: u8,
}

#[derive(Debug, Clone)]
pub(crate) struct WrappedLine {
    pub(crate) segments: Vec<StyledSegment>,
    pub(crate) char_count: usize,
}

impl WrappedLine {
    pub(crate) fn plain(text: String, style: u8) -> Self {
        let char_count = text.chars().count();
        Self {
            segments: vec![StyledSegment { text, style }],
            char_count,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct DrawCmd {
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) segments: Vec<StyledSegment>,
}
