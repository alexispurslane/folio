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
mod ttf_subset;
mod worker;

pub use worker::{PaginationPublishedCallback, ScreenplayPaginationWorker};

use crate::fonts::CourierPrimePdfFonts;
use folio_core::{DocumentBuffer, DocumentSnapshot, EvalCancelToken};
use std::ops::Range;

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
pub(crate) const STYLE_STRIKETHROUGH: u8 = 1 << 3;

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
    /// Whether to print `"1."` in the top-right header of body page 1.
    /// Set to `false` for WGA/Nicholl/Fountain convention (numbering starts at `"2."`).
    pub show_first_page_number: bool,
}

impl Default for ScreenplayPdfOptions {
    fn default() -> Self {
        Self {
            paper: PaperSize::UsLetter,
            include_title_page: true,
            auto_contd: true,
            show_first_page_number: true,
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

/// One export-accurate PDF page transition inside a maximal contiguous screenplay run.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageBreakAnchor {
    /// Block index in the document where exported PDF body page `page_num` begins.
    pub block_idx: usize,
    /// Fractional vertical offset within `block_idx` (`0.0` at block start, or
    /// `pdf_line_idx / pdf_line_count` when an Action or Dialogue block splits mid-block).
    pub line_fraction: f32,
    /// 1-based exported PDF body page number beginning at this anchor (always `>= 2`).
    pub page_num: usize,
    /// Inclusive start block index of the maximal contiguous `BlockData::Script` run.
    pub run_start: usize,
    /// Exclusive end block index of the maximal contiguous `BlockData::Script` run.
    pub run_end: usize,
}

/// Exact exported PDF body page count for one maximal contiguous `BlockData::Script` run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenplayRunPages {
    pub run_start: usize,
    pub run_end: usize,
    pub body_pages: usize,
}

/// Export-accurate PDF page-break anchors and run totals computed across all maximal
/// contiguous `BlockData::Script` runs in a [`DocumentSnapshot`].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ScreenplayPageBreakMap {
    pub paper: PaperSize,
    /// Anchors sorted by `(block_idx, line_fraction)` across all contiguous screenplay runs.
    pub anchors: Vec<PageBreakAnchor>,
    /// Ordered maximal contiguous `BlockData::Script` runs with exact PDF body page counts.
    pub runs: Vec<ScreenplayRunPages>,
    /// Sum of exact exported PDF body pages across all contiguous screenplay runs.
    pub total_body_pages: usize,
}

impl ScreenplayPageBreakMap {
    /// Returns `true` when the document contains no contiguous screenplay runs.
    pub fn is_empty(&self) -> bool {
        self.anchors.is_empty() && self.runs.is_empty()
    }

    /// Binary-searches all page-break anchors landing on `block_idx` in `O(log P)`.
    pub fn anchors_for_block(&self, block_idx: usize) -> &[PageBreakAnchor] {
        self.anchors_in_range(block_idx..block_idx.saturating_add(1))
    }

    /// Binary-searches all page-break anchors with `block_idx` in `range` in `O(log P)`.
    pub fn anchors_in_range(&self, range: Range<usize>) -> &[PageBreakAnchor] {
        let start = self
            .anchors
            .partition_point(|a| a.block_idx < range.start);
        let end = self.anchors.partition_point(|a| a.block_idx < range.end);
        &self.anchors[start..end]
    }

    /// Returns `true` when `block_idx` falls inside any detected contiguous screenplay run.
    pub fn contains_block_in_run(&self, block_idx: usize) -> bool {
        let idx = self.runs.partition_point(|r| r.run_end <= block_idx);
        self.runs
            .get(idx)
            .is_some_and(|r| block_idx >= r.run_start && block_idx < r.run_end)
    }
}

/// Computes export-accurate PDF page-break anchors for every maximal contiguous run of
/// `BlockData::Script` blocks in `doc` using the shared [`PdfPaginator`] engine.
pub fn compute_screenplay_page_breaks(
    doc: &DocumentSnapshot,
    opts: &ScreenplayPdfOptions,
) -> ScreenplayPageBreakMap {
    compute_screenplay_page_breaks_cancellable(doc, opts, &EvalCancelToken::never())
        .unwrap_or_else(|| ScreenplayPageBreakMap {
            paper: opts.paper,
            ..ScreenplayPageBreakMap::default()
        })
}

pub(crate) fn compute_screenplay_page_breaks_cancellable(
    doc: &DocumentSnapshot,
    opts: &ScreenplayPdfOptions,
    cancel: &EvalCancelToken,
) -> Option<ScreenplayPageBreakMap> {
    if doc.script_block_count() == 0 {
        return Some(ScreenplayPageBreakMap {
            paper: opts.paper,
            ..ScreenplayPageBreakMap::default()
        });
    }
    let runs_ranges = paginator::detect_contiguous_script_runs(doc, cancel)?;
    let spec = PageLayoutSpec::new(opts.paper);
    let mut anchors = Vec::new();
    let mut runs = Vec::with_capacity(runs_ranges.len());
    let mut total_body_pages = 0usize;

    for run in runs_ranges {
        if cancel.is_cancelled() {
            return None;
        }
        let units = paginator::build_pagination_units_in_range(
            doc,
            run.clone(),
            paginator::UnitBuildConfig {
                spec,
                auto_contd: opts.auto_contd,
                script_only: true,
            },
            cancel,
        )?;
        if units.is_empty() {
            runs.push(ScreenplayRunPages {
                run_start: run.start,
                run_end: run.end,
                body_pages: 0,
            });
            continue;
        }
        let mut pag = paginator::PdfPaginator::for_page_breaks(spec, run.start, run.end);
        if !pag.paginate_units_cancellable(&units, cancel) {
            return None;
        }
        let (body_pages, run_anchors) = pag.finish_anchors();
        runs.push(ScreenplayRunPages {
            run_start: run.start,
            run_end: run.end,
            body_pages,
        });
        total_body_pages += body_pages;
        anchors.extend(run_anchors);
    }

    Some(ScreenplayPageBreakMap {
        paper: opts.paper,
        anchors,
        runs,
        total_body_pages,
    })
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
    let mut paginator = paginator::PdfPaginator::for_pdf_export(spec);
    paginator.paginate_units(&units);
    let body_pages = paginator.finish_draw_cmds();

    let has_title_page = title_page_cmds.is_some();
    let page_count = usize::from(has_title_page) + body_pages.len();
    let bytes = pdf_encode::encode_pdf_1_4(
        spec,
        title_page_cmds.as_deref(),
        &body_pages,
        fonts,
        opts.show_first_page_number,
    );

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
        let body_chars = (((body_w / CHAR_WIDTH_PT) + 1e-4).floor() as usize).max(20);
        let char_w = (right_edge_x - CHARACTER_X_PT).max(120.0);
        let char_chars = (((char_w / CHAR_WIDTH_PT) + 1e-4).floor() as usize).max(16);
        let dual_col_w = ((body_w - DUAL_GAP_PT) * 0.5).max(100.0);
        let dual_col_chars = (((dual_col_w / CHAR_WIDTH_PT) + 1e-4).floor() as usize).max(14);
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LineSource {
    pub(crate) block_idx: usize,
    pub(crate) line_idx_in_block: usize,
    pub(crate) line_count_in_block: usize,
}

#[derive(Debug, Clone)]
pub(crate) struct WrappedLine {
    pub(crate) segments: Vec<StyledSegment>,
    pub(crate) char_count: usize,
    pub(crate) source: Option<LineSource>,
}

impl WrappedLine {
    pub(crate) fn plain(text: String, style: u8) -> Self {
        let char_count = text.chars().count();
        Self {
            segments: vec![StyledSegment { text, style }],
            char_count,
            source: None,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct DrawCmd {
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) segments: Vec<StyledSegment>,
}
