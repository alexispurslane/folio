//! Self-contained paginated Screenplay PDF 1.4 exporter.
//!
//! Produces standard 12 pt Courier (10 CPI = 7.2 pt/char, 12 pt line height, 1.5 in left
//! margin, 1.0 in top/bottom/right margins, 55 lines/page on US Letter) PDF 1.4 files with
//! optional title page, top-right page numbering starting on body page `2.`, strict
//! keep-with-next, automatic `(MORE)` and `(CONT'D)` dialogue splits, same-speaker
//! `(CONT'D)` after intervening action, side-by-side Dual Dialogue columns, inline bold /
//! italic / underline rendering, and automatic omission of `Omitted` blocks and annotations.

use crate::screenplay::script_display_text;
use folio_core::{BlockData, BlockFlags, DocumentBuffer, ScriptElementKind, TitlePageMeta};
use std::fmt::Write as _;

const FONT_SIZE_PT: f32 = 12.0;
const CHAR_WIDTH_PT: f32 = 7.2;
const LINE_HEIGHT_PT: f32 = 12.0;
const LEFT_MARGIN_PT: f32 = 108.0;
const TOP_MARGIN_PT: f32 = 72.0;
const RIGHT_MARGIN_PT: f32 = 72.0;
const BOTTOM_MARGIN_PT: f32 = 72.0;

const CHARACTER_X_PT: f32 = 266.4;
const PARENTHETICAL_X_PT: f32 = 223.2;
const DIALOGUE_X_PT: f32 = 180.0;
const DUAL_GAP_PT: f32 = 14.4;

const STYLE_BOLD: u8 = 1 << 0;
const STYLE_ITALIC: u8 = 1 << 1;
const STYLE_UNDERLINE: u8 = 1 << 2;

/// Target physical paper size for paginated screenplay PDF output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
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

/// Configuration options for [`export_screenplay_pdf`].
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

/// Binary PDF 1.4 artifact and page metadata produced by [`export_screenplay_pdf`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenplayPdfOutput {
    pub bytes: Vec<u8>,
    pub page_count: usize,
    pub has_title_page: bool,
}

/// Exports `doc` into a spec-compliant paginated Screenplay PDF 1.4 byte buffer.
pub fn export_screenplay_pdf(
    doc: &DocumentBuffer,
    opts: &ScreenplayPdfOptions,
) -> ScreenplayPdfOutput {
    let spec = PageLayoutSpec::new(opts.paper);
    let title_page_cmds = opts
        .include_title_page
        .then(|| doc.title_page().filter(|tp| !tp.is_empty()))
        .flatten()
        .map(|tp| build_title_page(spec, tp));

    let units = build_pagination_units(doc, spec, opts.auto_contd);
    let mut paginator = PdfPaginator::new(spec);
    paginator.paginate_units(&units);
    let body_pages = paginator.finish();

    let has_title_page = title_page_cmds.is_some();
    let page_count = usize::from(has_title_page) + body_pages.len();
    let bytes = encode_pdf_1_4(spec, title_page_cmds.as_deref(), &body_pages);

    ScreenplayPdfOutput {
        bytes,
        page_count,
        has_title_page,
    }
}

#[derive(Debug, Clone, Copy)]
struct PageLayoutSpec {
    width_pt: f32,
    height_pt: f32,
    lines_per_page: usize,
    right_edge_x: f32,
    body_chars: usize,
    char_chars: usize,
    paren_chars: usize,
    dialogue_chars: usize,
    dual_col_chars: usize,
    dual_right_x: f32,
}

impl PageLayoutSpec {
    fn new(paper: PaperSize) -> Self {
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
    fn row_y(self, row: usize) -> f32 {
        (self.height_pt - TOP_MARGIN_PT) - (row as f32) * LINE_HEIGHT_PT
    }

    #[inline]
    fn header_y(self) -> f32 {
        self.height_pt - 36.0
    }
}

#[derive(Debug, Clone)]
struct StyledSegment {
    text: String,
    style: u8,
}

#[derive(Debug, Clone)]
struct WrappedLine {
    segments: Vec<StyledSegment>,
    char_count: usize,
}

impl WrappedLine {
    fn plain(text: String, style: u8) -> Self {
        let char_count = text.chars().count();
        Self {
            segments: vec![StyledSegment { text, style }],
            char_count,
        }
    }
}

#[derive(Debug, Clone)]
struct DrawCmd {
    x: f32,
    y: f32,
    segments: Vec<StyledSegment>,
}

#[derive(Debug, Clone)]
struct RawPdfBlock {
    kind: ScriptElementKind,
    text: String,
    dual: bool,
    base_style: u8,
}

#[derive(Debug, Clone)]
struct TurnLine {
    kind: ScriptElementKind,
    line: WrappedLine,
}

#[derive(Debug, Clone)]
enum PaginationUnit {
    HeadingLike {
        kind: ScriptElementKind,
        lines: Vec<WrappedLine>,
    },
    Action {
        lines: Vec<WrappedLine>,
    },
    Transition {
        lines: Vec<WrappedLine>,
    },
    DialogueTurn {
        cue_base: String,
        lines: Vec<TurnLine>,
    },
    DualDialogue {
        left_lines: Vec<TurnLine>,
        right_lines: Vec<TurnLine>,
    },
}

fn collect_visible_blocks(doc: &DocumentBuffer) -> Vec<RawPdfBlock> {
    let mut out = Vec::with_capacity(doc.block_count());
    for block in doc.iter_blocks(0..doc.block_count()) {
        if block.omitted || doc.block_flags(block.id).contains(BlockFlags::OMITTED) {
            continue;
        }
        match &block.data {
            BlockData::Script { kind, text, dual } => {
                let raw = text.to_string();
                let display = script_display_text(*kind, &raw).into_owned();
                let base_style = if *kind == ScriptElementKind::SceneHeading {
                    STYLE_BOLD
                } else {
                    0
                };
                out.push(RawPdfBlock {
                    kind: *kind,
                    text: display,
                    dual: *dual && *kind == ScriptElementKind::Character,
                    base_style,
                });
            }
            BlockData::Heading { text, .. } => {
                out.push(RawPdfBlock {
                    kind: ScriptElementKind::SceneHeading,
                    text: text.to_string().to_uppercase(),
                    dual: false,
                    base_style: STYLE_BOLD,
                });
            }
            BlockData::Text { text }
            | BlockData::Quote { text }
            | BlockData::BulletItem { text }
            | BlockData::NumberedItem { text }
            | BlockData::Callout { text, .. } => {
                let s = text.to_string();
                if !s.trim().is_empty() {
                    out.push(RawPdfBlock {
                        kind: ScriptElementKind::Action,
                        text: s,
                        dual: false,
                        base_style: 0,
                    });
                }
            }
            BlockData::Code { .. }
            | BlockData::Latex { .. }
            | BlockData::Table { .. }
            | BlockData::Image { .. }
            | BlockData::Video { .. }
            | BlockData::Divider
            | BlockData::DocumentMetadata(_)
            | BlockData::BibliographyEntry { .. } => {}
        }
    }
    out
}

fn is_dialogue_body_kind(kind: ScriptElementKind) -> bool {
    matches!(
        kind,
        ScriptElementKind::Parenthetical | ScriptElementKind::Dialogue
    )
}

fn canonical_character_name(raw: &str) -> String {
    let mut s = raw.trim().to_uppercase();
    while s.ends_with(')')
        && let Some(open) = s.rfind('(')
    {
        s.truncate(open);
        s = s.trim_end().to_owned();
    }
    s
}

fn has_contd_suffix(text: &str) -> bool {
    let upper = text.to_ascii_uppercase();
    upper.contains("(CONT'D)") || upper.contains("(CONTD)")
}

fn append_contd_if_missing(cue: &str) -> String {
    if has_contd_suffix(cue) {
        cue.to_owned()
    } else {
        format!("{} (CONT'D)", cue.trim_end())
    }
}

fn wrap_turn_lines(
    blocks: &[RawPdfBlock],
    char_width: usize,
    paren_width: usize,
    dial_width: usize,
) -> Vec<TurnLine> {
    let mut out = Vec::new();
    for blk in blocks {
        let max_chars = match blk.kind {
            ScriptElementKind::Character => char_width,
            ScriptElementKind::Parenthetical => paren_width,
            _ => dial_width,
        };
        let segs = parse_pdf_inlines(&blk.text, blk.base_style);
        for line in wrap_styled_segments(&segs, max_chars) {
            out.push(TurnLine {
                kind: blk.kind,
                line,
            });
        }
    }
    out
}

fn build_pagination_units(
    doc: &DocumentBuffer,
    spec: PageLayoutSpec,
    auto_contd: bool,
) -> Vec<PaginationUnit> {
    let blocks = collect_visible_blocks(doc);
    let mut units = Vec::with_capacity(blocks.len());
    let mut last_speaker: Option<String> = None;
    let mut intervening_action = false;
    let mut i = 0usize;

    while i < blocks.len() {
        let blk = &blocks[i];
        match blk.kind {
            ScriptElementKind::SceneHeading => {
                last_speaker = None;
                intervening_action = false;
                let segs = parse_pdf_inlines(&blk.text, blk.base_style);
                units.push(PaginationUnit::HeadingLike {
                    kind: ScriptElementKind::SceneHeading,
                    lines: wrap_styled_segments(&segs, spec.body_chars),
                });
                i += 1;
            }
            ScriptElementKind::Shot => {
                if last_speaker.is_some() {
                    intervening_action = true;
                }
                let segs = parse_pdf_inlines(&blk.text, blk.base_style);
                units.push(PaginationUnit::HeadingLike {
                    kind: ScriptElementKind::Shot,
                    lines: wrap_styled_segments(&segs, spec.body_chars),
                });
                i += 1;
            }
            ScriptElementKind::Transition => {
                last_speaker = None;
                intervening_action = false;
                let segs = parse_pdf_inlines(&blk.text, blk.base_style);
                units.push(PaginationUnit::Transition {
                    lines: wrap_styled_segments(&segs, spec.body_chars),
                });
                i += 1;
            }
            ScriptElementKind::Action => {
                if last_speaker.is_some() {
                    intervening_action = true;
                }
                let segs = parse_pdf_inlines(&blk.text, blk.base_style);
                units.push(PaginationUnit::Action {
                    lines: wrap_styled_segments(&segs, spec.body_chars),
                });
                i += 1;
            }
            ScriptElementKind::Character => {
                let mut left_end = i + 1;
                while left_end < blocks.len() && is_dialogue_body_kind(blocks[left_end].kind) {
                    left_end += 1;
                }
                let is_dual_pair = !blk.dual
                    && left_end < blocks.len()
                    && blocks[left_end].kind == ScriptElementKind::Character
                    && blocks[left_end].dual;

                if is_dual_pair {
                    let mut right_end = left_end + 1;
                    while right_end < blocks.len()
                        && is_dialogue_body_kind(blocks[right_end].kind)
                    {
                        right_end += 1;
                    }
                    let col_char_w = spec.dual_col_chars.saturating_sub(6).max(12);
                    let col_paren_w = spec.dual_col_chars.saturating_sub(6).max(12);
                    let left_lines = wrap_turn_lines(
                        &blocks[i..left_end],
                        col_char_w,
                        col_paren_w,
                        spec.dual_col_chars,
                    );
                    let right_lines = wrap_turn_lines(
                        &blocks[left_end..right_end],
                        col_char_w,
                        col_paren_w,
                        spec.dual_col_chars,
                    );
                    units.push(PaginationUnit::DualDialogue {
                        left_lines,
                        right_lines,
                    });
                    last_speaker = None;
                    intervening_action = false;
                    i = right_end;
                } else {
                    let mut turn_blocks = blocks[i..left_end].to_vec();
                    let canon = canonical_character_name(&turn_blocks[0].text);
                    if auto_contd
                        && intervening_action
                        && !canon.is_empty()
                        && last_speaker.as_deref() == Some(canon.as_str())
                    {
                        turn_blocks[0].text = append_contd_if_missing(&turn_blocks[0].text);
                    }
                    let cue_base = turn_blocks[0].text.trim().to_owned();
                    let lines = wrap_turn_lines(
                        &turn_blocks,
                        spec.char_chars,
                        spec.paren_chars,
                        spec.dialogue_chars,
                    );
                    units.push(PaginationUnit::DialogueTurn { cue_base, lines });
                    if !canon.is_empty() {
                        last_speaker = Some(canon);
                    }
                    intervening_action = false;
                    i = left_end;
                }
            }
            ScriptElementKind::Parenthetical | ScriptElementKind::Dialogue => {
                // Orphan parenthetical or dialogue without a preceding Character cue.
                let lines = wrap_turn_lines(
                    &blocks[i..i + 1],
                    spec.char_chars,
                    spec.paren_chars,
                    spec.dialogue_chars,
                );
                units.push(PaginationUnit::DialogueTurn {
                    cue_base: String::new(),
                    lines,
                });
                i += 1;
            }
        }
    }

    units
}

fn next_unit_keep_lines(next: Option<&PaginationUnit>) -> usize {
    let Some(unit) = next else {
        return 0;
    };
    match unit {
        PaginationUnit::HeadingLike { kind, lines } => {
            let gap = if *kind == ScriptElementKind::SceneHeading {
                2
            } else {
                1
            };
            gap + lines.len().min(2)
        }
        PaginationUnit::Action { lines } | PaginationUnit::Transition { lines } => {
            1 + lines.len().min(2)
        }
        PaginationUnit::DialogueTurn { lines, .. } => {
            let char_n = lines
                .iter()
                .take_while(|l| l.kind == ScriptElementKind::Character)
                .count();
            let body_n = lines.len().saturating_sub(char_n);
            1 + char_n + body_n.min(2)
        }
        PaginationUnit::DualDialogue {
            left_lines,
            right_lines,
        } => 1 + left_lines.len().max(right_lines.len()).min(3),
    }
}

struct PdfPaginator {
    spec: PageLayoutSpec,
    pages: Vec<Vec<DrawCmd>>,
    cur_page: Vec<DrawCmd>,
    row: usize,
}

impl PdfPaginator {
    fn new(spec: PageLayoutSpec) -> Self {
        Self {
            spec,
            pages: Vec::new(),
            cur_page: Vec::new(),
            row: 0,
        }
    }

    fn finish(mut self) -> Vec<Vec<DrawCmd>> {
        if !self.cur_page.is_empty() || self.pages.is_empty() {
            self.pages.push(self.cur_page);
        }
        self.pages
    }

    fn start_new_page(&mut self) {
        let completed = std::mem::take(&mut self.cur_page);
        self.pages.push(completed);
        self.row = 0;
    }

    fn emit_line_at(&mut self, x: f32, row: usize, line: &WrappedLine) {
        self.cur_page.push(DrawCmd {
            x,
            y: self.spec.row_y(row),
            segments: line.segments.clone(),
        });
    }

    fn paginate_units(&mut self, units: &[PaginationUnit]) {
        for (idx, unit) in units.iter().enumerate() {
            match unit {
                PaginationUnit::HeadingLike { kind, lines } => {
                    let keep_after = next_unit_keep_lines(units.get(idx + 1));
                    self.paginate_heading_like(*kind, lines, keep_after);
                }
                PaginationUnit::Action { lines } => self.paginate_action(lines),
                PaginationUnit::Transition { lines } => self.paginate_transition(lines),
                PaginationUnit::DialogueTurn { cue_base, lines } => {
                    self.paginate_dialogue_turn(cue_base, lines);
                }
                PaginationUnit::DualDialogue {
                    left_lines,
                    right_lines,
                } => self.paginate_dual_dialogue(left_lines, right_lines),
            }
        }
    }

    fn paginate_heading_like(
        &mut self,
        kind: ScriptElementKind,
        lines: &[WrappedLine],
        keep_after: usize,
    ) {
        let lead = if self.row == 0 {
            0
        } else if kind == ScriptElementKind::SceneHeading {
            2
        } else {
            1
        };
        let required = lead + lines.len() + keep_after;
        if self.row > 0 && self.row + required > self.spec.lines_per_page {
            self.start_new_page();
        } else {
            self.row += lead;
        }
        for line in lines {
            if self.row >= self.spec.lines_per_page {
                self.start_new_page();
            }
            self.emit_line_at(LEFT_MARGIN_PT, self.row, line);
            self.row += 1;
        }
    }

    fn paginate_transition(&mut self, lines: &[WrappedLine]) {
        let lead = usize::from(self.row > 0);
        if self.row > 0 && self.row + lead + lines.len() > self.spec.lines_per_page {
            self.start_new_page();
        } else {
            self.row += lead;
        }
        for line in lines {
            if self.row >= self.spec.lines_per_page {
                self.start_new_page();
            }
            let x = (self.spec.right_edge_x - (line.char_count as f32) * CHAR_WIDTH_PT)
                .max(LEFT_MARGIN_PT);
            self.emit_line_at(x, self.row, line);
            self.row += 1;
        }
    }

    fn paginate_action(&mut self, lines: &[WrappedLine]) {
        if lines.is_empty() {
            return;
        }
        let mut cursor = 0usize;
        while cursor < lines.len() {
            let lead = usize::from(self.row > 0 && cursor == 0);
            let remaining = &lines[cursor..];
            let avail = self.spec.lines_per_page.saturating_sub(self.row + lead);
            if remaining.len() <= avail {
                self.row += lead;
                for line in remaining {
                    self.emit_line_at(LEFT_MARGIN_PT, self.row, line);
                    self.row += 1;
                }
                return;
            }
            // Keep short action blocks whole and prevent 1-line orphans or widows.
            let can_split = avail >= 2 && remaining.len() >= 4;
            if can_split {
                let take = avail.min(remaining.len() - 2);
                self.row += lead;
                for line in &remaining[..take] {
                    self.emit_line_at(LEFT_MARGIN_PT, self.row, line);
                    self.row += 1;
                }
                cursor += take;
                self.start_new_page();
            } else if self.row > 0 {
                self.start_new_page();
            } else {
                let take = avail.max(1).min(remaining.len());
                for line in &remaining[..take] {
                    self.emit_line_at(LEFT_MARGIN_PT, self.row, line);
                    self.row += 1;
                }
                cursor += take;
                if cursor < lines.len() {
                    self.start_new_page();
                }
            }
        }
    }

    fn emit_turn_line(&mut self, tl: &TurnLine) {
        let x = match tl.kind {
            ScriptElementKind::Character => CHARACTER_X_PT,
            ScriptElementKind::Parenthetical => PARENTHETICAL_X_PT,
            _ => DIALOGUE_X_PT,
        };
        self.emit_line_at(x, self.row, &tl.line);
        self.row += 1;
    }

    fn paginate_dialogue_turn(&mut self, cue_base: &str, lines: &[TurnLine]) {
        if lines.is_empty() {
            return;
        }
        let mut slice: Vec<TurnLine> = lines.to_vec();
        let mut is_first_chunk = true;

        loop {
            let lead = usize::from(self.row > 0 && is_first_chunk);
            let avail = self.spec.lines_per_page.saturating_sub(self.row + lead);
            if slice.len() <= avail {
                self.row += lead;
                for tl in &slice {
                    self.emit_turn_line(tl);
                }
                return;
            }

            let split_at = if let Some(clean) = find_clean_dialogue_split(&slice, avail) {
                Some(clean)
            } else if self.row > 0 {
                self.start_new_page();
                continue;
            } else {
                Some(avail.saturating_sub(1).max(1).min(slice.len()))
            };

            if let Some(take) = split_at {
                self.row += lead;
                for tl in &slice[..take] {
                    self.emit_turn_line(tl);
                }
                if take >= slice.len() {
                    return;
                }
                self.emit_line_at(
                    CHARACTER_X_PT,
                    self.row,
                    &WrappedLine::plain(String::from("(MORE)"), 0),
                );
                self.start_new_page();
                slice = build_continuation_chunk(cue_base, &slice[take..]);
                is_first_chunk = false;
            }
        }
    }

    fn paginate_dual_dialogue(&mut self, left: &[TurnLine], right: &[TurnLine]) {
        let total = left.len().max(right.len());
        if total == 0 {
            return;
        }
        let lead = usize::from(self.row > 0);
        if self.row > 0 && self.row + lead + total > self.spec.lines_per_page {
            self.start_new_page();
        } else {
            self.row += lead;
        }
        for idx in 0..total {
            if self.row >= self.spec.lines_per_page {
                self.start_new_page();
            }
            if let Some(l) = left.get(idx) {
                let lx = LEFT_MARGIN_PT + dual_inner_offset_pt(l.kind);
                self.emit_line_at(lx, self.row, &l.line);
            }
            if let Some(r) = right.get(idx) {
                let rx = self.spec.dual_right_x + dual_inner_offset_pt(r.kind);
                self.emit_line_at(rx, self.row, &r.line);
            }
            self.row += 1;
        }
    }
}

fn build_continuation_chunk(cue_base: &str, remaining: &[TurnLine]) -> Vec<TurnLine> {
    let mut next_chunk = Vec::with_capacity(remaining.len() + 1);
    if !cue_base.is_empty() {
        next_chunk.push(TurnLine {
            kind: ScriptElementKind::Character,
            line: WrappedLine::plain(append_contd_if_missing(cue_base), 0),
        });
    }
    next_chunk.extend_from_slice(remaining);
    next_chunk
}

#[inline]
fn dual_inner_offset_pt(kind: ScriptElementKind) -> f32 {
    match kind {
        ScriptElementKind::Character => 6.0 * CHAR_WIDTH_PT,
        ScriptElementKind::Parenthetical => 3.0 * CHAR_WIDTH_PT,
        _ => 0.0,
    }
}

/// Finds the largest index `split_at` inside a dialogue turn that fits `split_at + 1 <= avail`
/// (reserving 1 line for `(MORE)`), never splits before `Character` or directly after a
/// `Parenthetical`, and keeps at least 2 `Dialogue` lines before and 2 `Dialogue` lines after.
fn find_clean_dialogue_split(lines: &[TurnLine], avail: usize) -> Option<usize> {
    if avail < 4 || lines.len() < 4 {
        return None;
    }
    let max_split = (avail - 1).min(lines.len().saturating_sub(2));
    for split_at in (1..=max_split).rev() {
        let prev = &lines[split_at - 1];
        let next = &lines[split_at];
        if prev.kind != ScriptElementKind::Dialogue || next.kind != ScriptElementKind::Dialogue {
            continue;
        }
        let dial_before = lines[..split_at]
            .iter()
            .filter(|l| l.kind == ScriptElementKind::Dialogue)
            .count();
        let dial_after = lines[split_at..]
            .iter()
            .filter(|l| l.kind == ScriptElementKind::Dialogue)
            .count();
        if dial_before >= 2 && dial_after >= 2 {
            return Some(split_at);
        }
    }
    None
}

fn build_title_page(spec: PageLayoutSpec, tp: &TitlePageMeta) -> Vec<DrawCmd> {
    let mut cmds = Vec::new();
    let mut y = spec.height_pt * 0.62;
    let centered_fields: [(Option<&str>, u8, bool); 4] = [
        (tp.title.as_deref(), STYLE_BOLD | STYLE_UNDERLINE, true),
        (tp.subtitle.as_deref(), 0, false),
        (tp.credit.as_deref(), 0, false),
        (tp.author.as_deref(), 0, false),
    ];
    for (idx, (field, style, uppercase)) in centered_fields.into_iter().enumerate() {
        let Some(raw) = field.map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let owned;
        let text = if uppercase {
            owned = raw.to_uppercase();
            owned.as_str()
        } else {
            raw
        };
        let segs = parse_pdf_inlines(text, style);
        for line in wrap_styled_segments(&segs, spec.body_chars) {
            let x = ((spec.width_pt - (line.char_count as f32) * CHAR_WIDTH_PT) * 0.5)
                .max(LEFT_MARGIN_PT);
            cmds.push(DrawCmd {
                x,
                y,
                segments: line.segments,
            });
            y -= LINE_HEIGHT_PT;
        }
        if idx < 3 {
            y -= LINE_HEIGHT_PT;
        }
    }

    if let Some(contact) = tp.contact.as_deref().filter(|s| !s.trim().is_empty()) {
        let lines: Vec<&str> = contact.lines().collect();
        let mut cy = BOTTOM_MARGIN_PT + (lines.len().saturating_sub(1) as f32) * LINE_HEIGHT_PT;
        for line in lines {
            cmds.push(DrawCmd {
                x: LEFT_MARGIN_PT,
                y: cy,
                segments: vec![StyledSegment {
                    text: line.trim().to_owned(),
                    style: 0,
                }],
            });
            cy -= LINE_HEIGHT_PT;
        }
    }

    let mut right_meta: Vec<&str> = Vec::new();
    if let Some(draft) = tp.draft.as_deref().filter(|s| !s.trim().is_empty()) {
        right_meta.push(draft.trim());
    }
    if let Some(date) = tp.date.as_deref().filter(|s| !s.trim().is_empty()) {
        right_meta.push(date.trim());
    }
    if !right_meta.is_empty() {
        let mut ry = BOTTOM_MARGIN_PT + (right_meta.len().saturating_sub(1) as f32) * LINE_HEIGHT_PT;
        for line in right_meta {
            let chars = line.chars().count();
            let rx = (spec.right_edge_x - (chars as f32) * CHAR_WIDTH_PT).max(LEFT_MARGIN_PT);
            cmds.push(DrawCmd {
                x: rx,
                y: ry,
                segments: vec![StyledSegment {
                    text: line.to_owned(),
                    style: 0,
                }],
            });
            ry -= LINE_HEIGHT_PT;
        }
    }

    cmds
}

/// Parses inline Markdown/Fountain spans (`***bold italic***`, `**bold**`, `*italic*`,
/// `_underline_`, `<u>underline</u>`, `~~strike~~`, `[label](url)`) into styled plain-text
/// segments with raw Markdown markers stripped.
fn parse_pdf_inlines(text: &str, base_style: u8) -> Vec<StyledSegment> {
    let mut out = Vec::new();
    parse_inlines_into(text, base_style, &mut out);
    if out.is_empty() {
        out.push(StyledSegment {
            text: String::new(),
            style: base_style,
        });
    }
    out
}

fn push_styled_slice(out: &mut Vec<StyledSegment>, s: &str, style: u8) {
    if s.is_empty() {
        return;
    }
    if let Some(last) = out.last_mut()
        && last.style == style
    {
        last.text.push_str(s);
        return;
    }
    out.push(StyledSegment {
        text: s.to_owned(),
        style,
    });
}

fn find_delimited_span(text: &str, i: usize, marker: &str) -> Option<(usize, usize)> {
    let content_start = i + marker.len();
    let rest = text.get(content_start..)?;
    let bytes = rest.as_bytes();
    if bytes.is_empty() || bytes[0].is_ascii_whitespace() {
        return None;
    }
    let rel = rest.find(marker)?;
    if rel == 0 || bytes[rel - 1].is_ascii_whitespace() {
        return None;
    }
    Some((content_start, content_start + rel))
}

fn find_html_underline(text: &str, i: usize) -> Option<(usize, usize, usize)> {
    let open = text.get(i..i + 3)?;
    if !open.eq_ignore_ascii_case("<u>") {
        return None;
    }
    let content_start = i + 3;
    let rest = text.get(content_start..)?;
    for j in 0..=rest.len().saturating_sub(4) {
        if rest
            .get(j..j + 4)
            .is_some_and(|s| s.eq_ignore_ascii_case("</u>"))
        {
            return (j > 0).then_some((content_start, content_start + j, content_start + j + 4));
        }
    }
    None
}

fn find_markdown_link(text: &str, i: usize) -> Option<(usize, usize, usize)> {
    let rest = text.get(i + 1..)?;
    let close_bracket = rest.find(']')?;
    let label_start = i + 1;
    let label_end = label_start + close_bracket;
    if text.as_bytes().get(label_end + 1) != Some(&b'(') {
        return None;
    }
    let url_start = label_end + 2;
    let close_paren = text.get(url_start..)?.find(')')?;
    Some((label_start, label_end, url_start + close_paren + 1))
}

fn match_inline_at(text: &str, i: usize) -> Option<(usize, usize, usize, u8)> {
    let bytes = text.as_bytes();
    match bytes[i] {
        b'*' => {
            let run = bytes[i..].iter().take_while(|&&b| b == b'*').count().min(3);
            let (marker, add) = match run {
                3 => ("***", STYLE_BOLD | STYLE_ITALIC),
                2 => ("**", STYLE_BOLD),
                _ => ("*", STYLE_ITALIC),
            };
            let (cs, ce) = find_delimited_span(text, i, marker)?;
            Some((cs, ce, ce + marker.len(), add))
        }
        b'_' => {
            let (cs, ce) = find_delimited_span(text, i, "_")?;
            Some((cs, ce, ce + 1, STYLE_UNDERLINE))
        }
        b'<' => {
            let (cs, ce, end) = find_html_underline(text, i)?;
            Some((cs, ce, end, STYLE_UNDERLINE))
        }
        b'~' if bytes.get(i + 1) == Some(&b'~') => {
            let (cs, ce) = find_delimited_span(text, i, "~~")?;
            Some((cs, ce, ce + 2, 0))
        }
        b'[' => {
            let (ls, le, end) = find_markdown_link(text, i)?;
            Some((ls, le, end, 0))
        }
        _ => None,
    }
}

fn parse_inlines_into(text: &str, style: u8, out: &mut Vec<StyledSegment>) {
    let len = text.len();
    let mut i = 0usize;
    let mut lit_start = 0usize;

    while i < len {
        if let Some((cs, ce, end, add_style)) = match_inline_at(text, i) {
            push_styled_slice(out, &text[lit_start..i], style);
            parse_inlines_into(&text[cs..ce], style | add_style, out);
            lit_start = end;
            i = end;
        } else {
            i += text[i..].chars().next().map_or(1, char::len_utf8);
        }
    }

    if lit_start < len {
        push_styled_slice(out, &text[lit_start..], style);
    }
}

/// Word-wraps styled segments into fixed-column monospace lines (`<= max_chars` characters).
fn wrap_styled_segments(segments: &[StyledSegment], max_chars: usize) -> Vec<WrappedLine> {
    let limit = max_chars.max(1);
    let mut chars: Vec<(char, u8)> = Vec::new();
    for seg in segments {
        for ch in seg.text.chars() {
            chars.push((ch, seg.style));
        }
    }
    if chars.is_empty() {
        return vec![WrappedLine {
            segments: Vec::new(),
            char_count: 0,
        }];
    }

    let mut lines = Vec::new();
    let mut start = 0usize;
    while start < chars.len() {
        // Explicit hard newline breaks.
        if let Some(nl_rel) = chars[start..].iter().position(|&(c, _)| c == '\n') {
            let nl_idx = start + nl_rel;
            wrap_hard_slice(&chars[start..nl_idx], limit, &mut lines);
            start = nl_idx + 1;
            if start == chars.len() {
                lines.push(WrappedLine {
                    segments: Vec::new(),
                    char_count: 0,
                });
            }
        } else {
            wrap_hard_slice(&chars[start..], limit, &mut lines);
            break;
        }
    }
    lines
}

fn wrap_hard_slice(slice: &[(char, u8)], limit: usize, out: &mut Vec<WrappedLine>) {
    if slice.is_empty() {
        out.push(WrappedLine {
            segments: Vec::new(),
            char_count: 0,
        });
        return;
    }

    let mut pos = 0usize;
    while pos < slice.len() {
        if slice.len() - pos <= limit {
            out.push(build_wrapped_line(&slice[pos..]));
            return;
        }
        let window_end = pos + limit;
        // Prefer breaking at the last space within or immediately at the line limit.
        let break_at = if slice.get(window_end).is_some_and(|&(c, _)| c == ' ') {
            Some(window_end)
        } else {
            (pos..window_end).rev().find(|&k| slice[k].0 == ' ')
        };

        if let Some(space_idx) = break_at {
            out.push(build_wrapped_line(&slice[pos..space_idx]));
            pos = space_idx + 1;
            while pos < slice.len() && slice[pos].0 == ' ' {
                pos += 1;
            }
        } else {
            out.push(build_wrapped_line(&slice[pos..window_end]));
            pos = window_end;
        }
    }
}

fn build_wrapped_line(slice: &[(char, u8)]) -> WrappedLine {
    let mut segments: Vec<StyledSegment> = Vec::new();
    for &(ch, style) in slice {
        if let Some(last) = segments.last_mut()
            && last.style == style
        {
            last.text.push(ch);
        } else {
            segments.push(StyledSegment {
                text: ch.to_string(),
                style,
            });
        }
    }
    WrappedLine {
        segments,
        char_count: slice.len(),
    }
}

fn font_resource_for_style(style: u8) -> &'static str {
    match (style & STYLE_BOLD != 0, style & STYLE_ITALIC != 0) {
        (false, false) => "/F1",
        (true, false) => "/F2",
        (false, true) => "/F3",
        (true, true) => "/F4",
    }
}

fn write_pdf_escaped_winansi(s: &str, out: &mut String) {
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '(' => out.push_str("\\("),
            ')' => out.push_str("\\)"),
            '\x20'..='\x7E' => out.push(ch),
            '\u{2018}' => out.push_str("\\221"),
            '\u{2019}' => out.push_str("\\222"),
            '\u{201C}' => out.push_str("\\223"),
            '\u{201D}' => out.push_str("\\224"),
            '\u{2013}' => out.push_str("\\226"),
            '\u{2014}' => out.push_str("\\227"),
            '\u{2026}' => out.push_str("\\205"),
            '\u{00A0}'..='\u{00FF}' => {
                let b = ch as u8;
                let _ = write!(out, "\\{b:03o}");
            }
            _ => out.push('?'),
        }
    }
}

fn render_page_stream(
    spec: PageLayoutSpec,
    cmds: &[DrawCmd],
    page_number_header: Option<usize>,
) -> String {
    let mut stream = String::with_capacity(cmds.len() * 64 + 64);

    if let Some(num) = page_number_header {
        let label = format!("{num}.");
        let x = (spec.right_edge_x - (label.len() as f32) * CHAR_WIDTH_PT).max(LEFT_MARGIN_PT);
        let y = spec.header_y();
        let _ = writeln!(stream, "BT");
        let _ = writeln!(stream, "/F1 {FONT_SIZE_PT} Tf");
        let _ = writeln!(stream, "1 0 0 1 {x:.2} {y:.2} Tm");
        stream.push('(');
        write_pdf_escaped_winansi(&label, &mut stream);
        stream.push_str(") Tj\nET\n");
    }

    for cmd in cmds {
        let mut cursor_x = cmd.x;
        let mut underlines: Vec<(f32, f32)> = Vec::new();
        let has_text = cmd.segments.iter().any(|s| !s.text.is_empty());
        if !has_text {
            continue;
        }
        stream.push_str("BT\n");
        for seg in &cmd.segments {
            if seg.text.is_empty() {
                continue;
            }
            let seg_w = (seg.text.chars().count() as f32) * CHAR_WIDTH_PT;
            let font = font_resource_for_style(seg.style);
            let _ = writeln!(stream, "{font} {FONT_SIZE_PT} Tf");
            let _ = writeln!(stream, "1 0 0 1 {cursor_x:.2} {:.2} Tm", cmd.y);
            stream.push('(');
            write_pdf_escaped_winansi(&seg.text, &mut stream);
            stream.push_str(") Tj\n");
            if seg.style & STYLE_UNDERLINE != 0 {
                underlines.push((cursor_x, cursor_x + seg_w));
            }
            cursor_x += seg_w;
        }
        stream.push_str("ET\n");
        if !underlines.is_empty() {
            let uy = cmd.y - 1.8;
            stream.push_str("0.6 w\n");
            for (x1, x2) in underlines {
                let _ = writeln!(stream, "{x1:.2} {uy:.2} m {x2:.2} {uy:.2} l S");
            }
        }
    }

    stream
}

fn format_dim(val: f32) -> String {
    if (val - val.round()).abs() < 1e-4 {
        format!("{}", val.round() as i32)
    } else {
        format!("{val:.2}")
    }
}

fn encode_pdf_1_4(
    spec: PageLayoutSpec,
    title_page: Option<&[DrawCmd]>,
    body_pages: &[Vec<DrawCmd>],
) -> Vec<u8> {
    let mut rendered_streams: Vec<String> =
        Vec::with_capacity(usize::from(title_page.is_some()) + body_pages.len());
    if let Some(tp_cmds) = title_page {
        rendered_streams.push(render_page_stream(spec, tp_cmds, None));
    }
    for (body_idx, cmds) in body_pages.iter().enumerate() {
        let header_num = (body_idx >= 1).then_some(body_idx + 1);
        rendered_streams.push(render_page_stream(spec, cmds, header_num));
    }

    let total_pages = rendered_streams.len();
    let total_objects = 6 + total_pages * 2;
    let mut out: Vec<u8> = Vec::with_capacity(total_pages * 2048 + 1024);
    let mut offsets: Vec<usize> = vec![0; total_objects + 1];

    // PDF 1.4 header with binary comment marker.
    out.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");

    // 1: Catalog
    offsets[1] = out.len();
    out.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");

    // 2: Pages
    offsets[2] = out.len();
    let mut kids = String::with_capacity(total_pages * 8);
    for p in 0..total_pages {
        let page_obj = 7 + p * 2 + 1;
        let _ = write!(kids, "{page_obj} 0 R ");
    }
    let pages_obj = format!(
        "2 0 obj\n<< /Type /Pages /Kids [ {kids}] /Count {total_pages} >>\nendobj\n"
    );
    out.extend_from_slice(pages_obj.as_bytes());

    // 3..=6: Standard Type1 Courier family fonts.
    let fonts = [
        (3, "Courier"),
        (4, "Courier-Bold"),
        (5, "Courier-Oblique"),
        (6, "Courier-BoldOblique"),
    ];
    for (id, base_font) in fonts {
        offsets[id] = out.len();
        let obj = format!(
            "{id} 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /{base_font} /Encoding /WinAnsiEncoding >>\nendobj\n"
        );
        out.extend_from_slice(obj.as_bytes());
    }

    let w_str = format_dim(spec.width_pt);
    let h_str = format_dim(spec.height_pt);

    for (p, stream) in rendered_streams.iter().enumerate() {
        let stream_id = 7 + p * 2;
        let page_id = stream_id + 1;

        offsets[stream_id] = out.len();
        let s_head = format!(
            "{stream_id} 0 obj\n<< /Length {} >>\nstream\n",
            stream.len()
        );
        out.extend_from_slice(s_head.as_bytes());
        out.extend_from_slice(stream.as_bytes());
        out.extend_from_slice(b"\nendstream\nendobj\n");

        offsets[page_id] = out.len();
        let p_obj = format!(
            "{page_id} 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w_str} {h_str}] /Resources << /Font << /F1 3 0 R /F2 4 0 R /F3 5 0 R /F4 6 0 R >> >> /Contents {stream_id} 0 R >>\nendobj\n"
        );
        out.extend_from_slice(p_obj.as_bytes());
    }

    let xref_offset = out.len();
    let xref_head = format!("xref\n0 {}\n0000000000 65535 f \n", total_objects + 1);
    out.extend_from_slice(xref_head.as_bytes());
    for &off in &offsets[1..] {
        let entry = format!("{off:010} 00000 n \n");
        out.extend_from_slice(entry.as_bytes());
    }

    let trailer = format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
        total_objects + 1
    );
    out.extend_from_slice(trailer.as_bytes());
    out
}
