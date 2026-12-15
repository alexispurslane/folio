//! Screenplay pagination engine: block collection, inline Markdown parsing, fixed-column
//! Courier monospace wrapping, keep-with-next, `(MORE)`/`(CONT'D)` dialogue splits, Dual
//! Dialogue layout, and title page construction.

use super::{
    BOTTOM_MARGIN_PT, CHAR_WIDTH_PT, CHARACTER_X_PT, DIALOGUE_X_PT, DrawCmd, LEFT_MARGIN_PT,
    LINE_HEIGHT_PT, LineSource, PARENTHETICAL_X_PT, PageBreakAnchor, PageLayoutSpec, STYLE_BOLD,
    STYLE_ITALIC, STYLE_STRIKETHROUGH, STYLE_UNDERLINE, StyledSegment, WrappedLine,
};
use crate::screenplay::{script_display_text, script_vertical_spacing_lines};
use folio_core::{
    Block, BlockData, BlockFlags, DocumentBuffer, DocumentMetadata, DocumentSnapshot,
    EvalCancelToken, InlineKind, InlineSpan, ScriptElementKind, parse_inlines,
};
use std::ops::Range;

/// Read-only sequential block reader shared by both `&DocumentBuffer` (PDF export) and
/// `&DocumentSnapshot` (off-thread canvas page-break map), eliminating parallel paginators.
pub(super) trait PdfBlockSource {
    fn block_count(&self) -> usize;
    fn try_for_each_block_in(&self, range: Range<usize>, f: impl FnMut(usize, &Block) -> bool) -> bool;
    fn block_flags_for(&self, block_id: u64) -> BlockFlags;
}

macro_rules! impl_pdf_block_source {
    ($ty:ty) => {
        impl PdfBlockSource for $ty {
            fn block_count(&self) -> usize {
                <$ty>::block_count(self)
            }

            fn try_for_each_block_in(
                &self,
                range: Range<usize>,
                mut f: impl FnMut(usize, &Block) -> bool,
            ) -> bool {
                let start = range.start;
                for (rel, block) in self.iter_blocks(range).enumerate() {
                    if !f(start + rel, block) {
                        return false;
                    }
                }
                true
            }

            fn block_flags_for(&self, block_id: u64) -> BlockFlags {
                self.block_flags(block_id)
            }
        }
    };
}

impl_pdf_block_source!(DocumentBuffer);
impl_pdf_block_source!(DocumentSnapshot);

#[derive(Debug, Clone, Copy)]
pub(super) struct UnitBuildConfig {
    pub(super) spec: PageLayoutSpec,
    pub(super) auto_contd: bool,
    pub(super) script_only: bool,
}

#[derive(Debug, Clone)]
struct RawPdfBlock {
    block_idx: usize,
    kind: ScriptElementKind,
    text: String,
    dual: bool,
    base_style: u8,
}

#[derive(Debug, Clone)]
pub(super) struct TurnLine {
    kind: ScriptElementKind,
    line: WrappedLine,
}

#[derive(Debug, Clone)]
pub(super) enum PaginationUnit {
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
        left_cue: String,
        right_cue: String,
        left_lines: Vec<TurnLine>,
        right_lines: Vec<TurnLine>,
    },
}

/// Detects all maximal contiguous runs of `BlockData::Script` blocks in `doc`.
///
/// Omitted script blocks remain inside a run without splitting it; any non-script block
/// ends the current run. Returns `None` if `cancel` triggers mid-scan.
pub(super) fn detect_contiguous_script_runs(
    doc: &DocumentSnapshot,
    cancel: &EvalCancelToken,
) -> Option<Vec<Range<usize>>> {
    let total = doc.block_count();
    let mut runs = Vec::new();
    let mut active_start: Option<usize> = None;

    for (idx, block) in doc.iter_blocks(0..total).enumerate() {
        if (idx & 255) == 0 && cancel.is_cancelled() {
            return None;
        }
        if matches!(block.data, BlockData::Script { .. }) {
            if active_start.is_none() {
                active_start = Some(idx);
            }
        } else if let Some(start) = active_start.take() {
            runs.push(start..idx);
        }
    }
    if let Some(start) = active_start {
        runs.push(start..total);
    }
    Some(runs)
}

fn collect_visible_blocks_in_range<S: PdfBlockSource>(
    doc: &S,
    range: Range<usize>,
    script_only: bool,
    cancel: &EvalCancelToken,
) -> Option<Vec<RawPdfBlock>> {
    let mut out = Vec::with_capacity(range.len());
    let mut seen = 0usize;
    let completed = doc.try_for_each_block_in(range, |block_idx, block| {
        if (seen & 255) == 0 && cancel.is_cancelled() {
            return false;
        }
        seen += 1;
        if block.omitted || doc.block_flags_for(block.id).contains(BlockFlags::OMITTED) {
            return true;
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
                    block_idx,
                    kind: *kind,
                    text: display,
                    dual: *dual && *kind == ScriptElementKind::Character,
                    base_style,
                });
            }
            BlockData::Heading { text, .. } if !script_only => {
                out.push(RawPdfBlock {
                    block_idx,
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
            | BlockData::Callout { text, .. }
                if !script_only =>
            {
                let s = text.to_string();
                if !s.trim().is_empty() {
                    out.push(RawPdfBlock {
                        block_idx,
                        kind: ScriptElementKind::Action,
                        text: s,
                        dual: false,
                        base_style: 0,
                    });
                }
            }
            _ => {}
        }
        true
    });
    completed.then_some(out)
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
        for line in wrap_styled_segments_with_source(&segs, max_chars, Some(blk.block_idx)) {
            out.push(TurnLine {
                kind: blk.kind,
                line,
            });
        }
    }
    out
}

fn build_dual_dialogue_unit(
    left_blocks: &[RawPdfBlock],
    right_blocks: &[RawPdfBlock],
    spec: PageLayoutSpec,
) -> PaginationUnit {
    let col_char_w = spec.dual_col_chars.saturating_sub(6).max(12);
    let col_paren_w = spec.dual_col_chars.saturating_sub(6).max(12);
    let left_cue = left_blocks[0].text.trim().to_owned();
    let right_cue = right_blocks[0].text.trim().to_owned();
    let left_lines = wrap_turn_lines(left_blocks, col_char_w, col_paren_w, spec.dual_col_chars);
    let right_lines = wrap_turn_lines(right_blocks, col_char_w, col_paren_w, spec.dual_col_chars);
    PaginationUnit::DualDialogue {
        left_cue,
        right_cue,
        left_lines,
        right_lines,
    }
}

pub(super) fn build_pagination_units<S: PdfBlockSource>(
    doc: &S,
    spec: PageLayoutSpec,
    auto_contd: bool,
) -> Vec<PaginationUnit> {
    build_pagination_units_in_range(
        doc,
        0..doc.block_count(),
        UnitBuildConfig {
            spec,
            auto_contd,
            script_only: false,
        },
        &EvalCancelToken::never(),
    )
    .unwrap_or_default()
}

pub(super) fn build_pagination_units_in_range<S: PdfBlockSource>(
    doc: &S,
    range: Range<usize>,
    cfg: UnitBuildConfig,
    cancel: &EvalCancelToken,
) -> Option<Vec<PaginationUnit>> {
    let spec = cfg.spec;
    let auto_contd = cfg.auto_contd;
    let blocks = collect_visible_blocks_in_range(doc, range, cfg.script_only, cancel)?;
    let mut units = Vec::with_capacity(blocks.len());
    let mut last_speaker: Option<String> = None;
    let mut intervening_action = false;
    let mut i = 0usize;

    while i < blocks.len() {
        if (i & 255) == 0 && cancel.is_cancelled() {
            return None;
        }
        let blk = &blocks[i];
        match blk.kind {
            ScriptElementKind::SceneHeading => {
                last_speaker = None;
                intervening_action = false;
                let segs = parse_pdf_inlines(&blk.text, blk.base_style);
                units.push(PaginationUnit::HeadingLike {
                    kind: ScriptElementKind::SceneHeading,
                    lines: wrap_styled_segments_with_source(
                        &segs,
                        spec.body_chars,
                        Some(blk.block_idx),
                    ),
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
                    lines: wrap_styled_segments_with_source(
                        &segs,
                        spec.body_chars,
                        Some(blk.block_idx),
                    ),
                });
                i += 1;
            }
            ScriptElementKind::Transition => {
                last_speaker = None;
                intervening_action = false;
                let segs = parse_pdf_inlines(&blk.text, blk.base_style);
                units.push(PaginationUnit::Transition {
                    lines: wrap_styled_segments_with_source(
                        &segs,
                        spec.body_chars,
                        Some(blk.block_idx),
                    ),
                });
                i += 1;
            }
            ScriptElementKind::Action => {
                if last_speaker.is_some() {
                    intervening_action = true;
                }
                let segs = parse_pdf_inlines(&blk.text, blk.base_style);
                units.push(PaginationUnit::Action {
                    lines: wrap_styled_segments_with_source(
                        &segs,
                        spec.body_chars,
                        Some(blk.block_idx),
                    ),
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
                    units.push(build_dual_dialogue_unit(
                        &blocks[i..left_end],
                        &blocks[left_end..right_end],
                        spec,
                    ));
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

    Some(units)
}

fn following_transition_rows(units: &[PaginationUnit], idx: usize, max_lines: usize) -> usize {
    match units.get(idx + 1) {
        Some(PaginationUnit::Transition { lines }) if !lines.is_empty() => {
            let rows = 1 + lines.len();
            if rows < max_lines { rows } else { 0 }
        }
        _ => 0,
    }
}

/// Computes the exact minimum rows (including leading blank lines) required to keep
/// `units[start_idx]` (and any chained headings or bound trailing transitions) from
/// jumping to a new page and orphaning the preceding heading.
fn min_keep_lines(units: &[PaginationUnit], start_idx: usize, max_lines: usize) -> usize {
    let mut total = 0usize;
    let mut idx = start_idx;
    while let Some(unit) = units.get(idx) {
        let tr_after = following_transition_rows(units, idx, max_lines);
        let add = match unit {
            PaginationUnit::HeadingLike { kind, lines } => {
                let gap = script_vertical_spacing_lines(*kind).0 as usize;
                total = total.saturating_add(gap + lines.len());
                if total >= max_lines {
                    return max_lines;
                }
                idx += 1;
                continue;
            }
            PaginationUnit::Transition { lines } => {
                if lines.is_empty() {
                    0
                } else {
                    1 + lines.len()
                }
            }
            PaginationUnit::Action { lines } => {
                if lines.is_empty() {
                    0
                } else if lines.len() <= 3 {
                    1 + lines.len() + tr_after
                } else {
                    1 + 2
                }
            }
            PaginationUnit::DialogueTurn { lines, .. } => {
                if lines.is_empty() {
                    0
                } else if let Some(split_at) = first_clean_dialogue_split(lines) {
                    1 + (split_at + 1).max(4).min(lines.len())
                } else {
                    1 + lines.len() + tr_after
                }
            }
            PaginationUnit::DualDialogue {
                left_lines,
                right_lines,
                ..
            } => {
                let tall = left_lines.len().max(right_lines.len());
                if tall == 0 {
                    0
                } else if tall <= max_lines {
                    1 + tall + tr_after
                } else {
                    1 + tall
                }
            }
        };
        return total.saturating_add(add).min(max_lines);
    }
    total.min(max_lines)
}

enum PaginatorSink {
    DrawCmds {
        pages: Vec<Vec<DrawCmd>>,
        cur_page: Vec<DrawCmd>,
    },
    Anchors {
        completed_pages: usize,
        run_start: usize,
        run_end: usize,
        pending_break_page: Option<usize>,
        anchors: Vec<PageBreakAnchor>,
    },
}

pub(super) struct PdfPaginator {
    spec: PageLayoutSpec,
    sink: PaginatorSink,
    cur_page_has_lines: bool,
    row: usize,
}

impl PdfPaginator {
    pub(super) fn for_pdf_export(spec: PageLayoutSpec) -> Self {
        Self {
            spec,
            sink: PaginatorSink::DrawCmds {
                pages: Vec::new(),
                cur_page: Vec::new(),
            },
            cur_page_has_lines: false,
            row: 0,
        }
    }

    pub(super) fn for_page_breaks(spec: PageLayoutSpec, run_start: usize, run_end: usize) -> Self {
        Self {
            spec,
            sink: PaginatorSink::Anchors {
                completed_pages: 0,
                run_start,
                run_end,
                pending_break_page: None,
                anchors: Vec::new(),
            },
            cur_page_has_lines: false,
            row: 0,
        }
    }

    pub(super) fn finish_draw_cmds(self) -> Vec<Vec<DrawCmd>> {
        match self.sink {
            PaginatorSink::DrawCmds {
                mut pages,
                cur_page,
            } => {
                if self.cur_page_has_lines || pages.is_empty() {
                    pages.push(cur_page);
                }
                pages
            }
            PaginatorSink::Anchors { .. } => Vec::new(),
        }
    }

    pub(super) fn finish_anchors(self) -> (usize, Vec<PageBreakAnchor>) {
        match self.sink {
            PaginatorSink::Anchors {
                completed_pages,
                anchors,
                ..
            } => {
                let total_pages = completed_pages
                    + usize::from(self.cur_page_has_lines || completed_pages == 0);
                (total_pages, anchors)
            }
            PaginatorSink::DrawCmds { .. } => (0, Vec::new()),
        }
    }

    fn start_new_page(&mut self) {
        match &mut self.sink {
            PaginatorSink::DrawCmds { pages, cur_page } => {
                let completed = std::mem::take(cur_page);
                pages.push(completed);
            }
            PaginatorSink::Anchors {
                completed_pages,
                pending_break_page,
                ..
            } => {
                *completed_pages += 1;
                *pending_break_page = Some(*completed_pages + 1);
            }
        }
        self.cur_page_has_lines = false;
        self.row = 0;
    }

    fn emit_line_at(&mut self, x: f32, row: usize, line: &WrappedLine) {
        self.cur_page_has_lines = true;
        match &mut self.sink {
            PaginatorSink::DrawCmds { cur_page, .. } => {
                cur_page.push(DrawCmd {
                    x,
                    y: self.spec.row_y(row),
                    segments: line.segments.clone(),
                });
            }
            PaginatorSink::Anchors {
                run_start,
                run_end,
                pending_break_page,
                anchors,
                ..
            } => {
                if let Some(src) = line.source
                    && let Some(page_num) = pending_break_page.take()
                {
                    let line_fraction =
                        if src.line_idx_in_block == 0 || src.line_count_in_block <= 1 {
                            0.0
                        } else {
                            src.line_idx_in_block as f32 / src.line_count_in_block as f32
                        };
                    anchors.push(PageBreakAnchor {
                        block_idx: src.block_idx,
                        line_fraction,
                        page_num,
                        run_start: *run_start,
                        run_end: *run_end,
                    });
                }
            }
        }
    }

    pub(super) fn paginate_units(&mut self, units: &[PaginationUnit]) {
        let _ = self.paginate_units_cancellable(units, &EvalCancelToken::never());
    }

    pub(super) fn paginate_units_cancellable(
        &mut self,
        units: &[PaginationUnit],
        cancel: &EvalCancelToken,
    ) -> bool {
        for (idx, unit) in units.iter().enumerate() {
            if (idx & 255) == 0 && cancel.is_cancelled() {
                return false;
            }
            let follow_tr = following_transition_rows(units, idx, self.spec.lines_per_page);
            match unit {
                PaginationUnit::HeadingLike { kind, lines } => {
                    let keep_after = min_keep_lines(units, idx + 1, self.spec.lines_per_page);
                    self.paginate_heading_like(*kind, lines, keep_after);
                }
                PaginationUnit::Action { lines } => self.paginate_action(lines, follow_tr),
                PaginationUnit::Transition { lines } => self.paginate_transition(lines),
                PaginationUnit::DialogueTurn { cue_base, lines } => {
                    self.paginate_dialogue_turn(cue_base, lines, follow_tr);
                }
                PaginationUnit::DualDialogue {
                    left_cue,
                    right_cue,
                    left_lines,
                    right_lines,
                } => self.paginate_dual_dialogue(
                    DualDialogueRef {
                        left_cue,
                        right_cue,
                        left: left_lines,
                        right: right_lines,
                    },
                    follow_tr,
                ),
            }
        }
        true
    }

    fn paginate_heading_like(
        &mut self,
        kind: ScriptElementKind,
        lines: &[WrappedLine],
        keep_after: usize,
    ) {
        let lead = if self.row == 0 {
            0
        } else {
            script_vertical_spacing_lines(kind).0 as usize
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

    fn paginate_action(&mut self, lines: &[WrappedLine], follow_tr: usize) {
        if lines.is_empty() {
            return;
        }
        let mut cursor = 0usize;
        while cursor < lines.len() {
            let lead = usize::from(self.row > 0 && cursor == 0);
            let remaining = &lines[cursor..];
            let avail = self.spec.lines_per_page.saturating_sub(self.row + lead);
            if remaining.len() + follow_tr <= avail {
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
            } else if remaining.len() <= avail {
                for line in remaining {
                    self.emit_line_at(LEFT_MARGIN_PT, self.row, line);
                    self.row += 1;
                }
                return;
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

    fn paginate_dialogue_turn(&mut self, cue_base: &str, lines: &[TurnLine], follow_tr: usize) {
        if lines.is_empty() {
            return;
        }
        let mut slice: Vec<TurnLine> = lines.to_vec();
        let mut is_first_chunk = true;

        loop {
            let lead = usize::from(self.row > 0 && is_first_chunk);
            let avail = self.spec.lines_per_page.saturating_sub(self.row + lead);
            if slice.len() + follow_tr <= avail {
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
            } else if slice.len() <= avail {
                for tl in &slice {
                    self.emit_turn_line(tl);
                }
                return;
            } else {
                Some(choose_forced_dialogue_split(&slice, avail))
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
                slice = build_continuation_chunk(
                    cue_base,
                    self.spec.char_chars,
                    &slice[take..],
                    take.saturating_sub(1),
                );
                is_first_chunk = false;
            }
        }
    }

    fn emit_dual_pair_rows(&mut self, left: &[TurnLine], right: &[TurnLine], count: usize) {
        for idx in 0..count {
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

    fn paginate_dual_dialogue(&mut self, dual: DualDialogueRef<'_>, follow_tr: usize) {
        let total = dual.left.len().max(dual.right.len());
        if total == 0 {
            return;
        }
        let lead = usize::from(self.row > 0);
        if self.row > 0 && self.row + lead + total + follow_tr > self.spec.lines_per_page {
            self.start_new_page();
        } else {
            self.row += lead;
        }

        let avail = self.spec.lines_per_page.saturating_sub(self.row);
        if total <= avail {
            self.emit_dual_pair_rows(dual.left, dual.right, total);
            return;
        }

        let col_char_w = self.spec.dual_col_chars.saturating_sub(6).max(12);
        let mut left_slice = dual.left.to_vec();
        let mut right_slice = dual.right.to_vec();
        let more_line = WrappedLine::plain(String::from("(MORE)"), 0);

        loop {
            let cur_avail = self.spec.lines_per_page.saturating_sub(self.row);
            let rem_total = left_slice.len().max(right_slice.len());
            if rem_total == 0 {
                return;
            }
            if rem_total <= cur_avail {
                self.emit_dual_pair_rows(&left_slice, &right_slice, rem_total);
                return;
            }

            let left_take = choose_dual_column_take(&left_slice, cur_avail);
            let right_take = choose_dual_column_take(&right_slice, cur_avail);
            let rows_emitted = left_take.max(right_take);
            self.emit_dual_pair_rows(&left_slice, &right_slice, rows_emitted);

            let left_more = left_take < left_slice.len();
            let right_more = right_take < right_slice.len();
            if left_more {
                let lx = LEFT_MARGIN_PT + dual_inner_offset_pt(ScriptElementKind::Character);
                self.emit_line_at(lx, self.row, &more_line);
            }
            if right_more {
                let rx =
                    self.spec.dual_right_x + dual_inner_offset_pt(ScriptElementKind::Character);
                self.emit_line_at(rx, self.row, &more_line);
            }
            self.start_new_page();

            left_slice = if left_more {
                build_continuation_chunk(
                    dual.left_cue,
                    col_char_w,
                    &left_slice[left_take..],
                    left_take.saturating_sub(1),
                )
            } else {
                Vec::new()
            };
            right_slice = if right_more {
                build_continuation_chunk(
                    dual.right_cue,
                    col_char_w,
                    &right_slice[right_take..],
                    right_take.saturating_sub(1),
                )
            } else {
                Vec::new()
            };
        }
    }
}

struct DualDialogueRef<'a> {
    left_cue: &'a str,
    right_cue: &'a str,
    left: &'a [TurnLine],
    right: &'a [TurnLine],
}

fn choose_dual_column_take(slice: &[TurnLine], avail: usize) -> usize {
    let body_avail = avail.saturating_sub(1).max(1);
    if slice.len() <= body_avail {
        slice.len()
    } else {
        find_clean_dialogue_split(slice, avail)
            .unwrap_or_else(|| choose_forced_dialogue_split(slice, avail))
    }
}

fn build_continuation_chunk(
    cue_base: &str,
    char_chars: usize,
    remaining: &[TurnLine],
    max_cue_lines: usize,
) -> Vec<TurnLine> {
    let mut next_chunk = Vec::with_capacity(remaining.len() + 2);
    if !cue_base.is_empty() && max_cue_lines > 0 {
        let cue_text = append_contd_if_missing(cue_base);
        let segs = parse_pdf_inlines(&cue_text, 0);
        for line in wrap_styled_segments(&segs, char_chars)
            .into_iter()
            .take(max_cue_lines)
        {
            next_chunk.push(TurnLine {
                kind: ScriptElementKind::Character,
                line,
            });
        }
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

fn is_clean_dialogue_split_at(lines: &[TurnLine], split_at: usize) -> bool {
    if split_at == 0 || split_at >= lines.len() {
        return false;
    }
    let prev = &lines[split_at - 1];
    let next = &lines[split_at];
    if prev.kind != ScriptElementKind::Dialogue
        || !matches!(
            next.kind,
            ScriptElementKind::Dialogue | ScriptElementKind::Parenthetical
        )
    {
        return false;
    }
    let dial_before = lines[..split_at]
        .iter()
        .filter(|l| l.kind == ScriptElementKind::Dialogue)
        .count();
    let dial_after = lines[split_at..]
        .iter()
        .filter(|l| l.kind == ScriptElementKind::Dialogue)
        .count();
    dial_before >= 2 && dial_after >= 2
}

/// Finds the largest index `split_at` inside a dialogue turn that fits `split_at + 1 <= avail`
/// (reserving 1 line for `(MORE)`), permits clean splits before `Dialogue` or `Parenthetical`
/// (never directly after `Character` or `Parenthetical`), and keeps at least 2 `Dialogue` lines
/// before and 2 `Dialogue` lines after.
fn find_clean_dialogue_split(lines: &[TurnLine], avail: usize) -> Option<usize> {
    if avail < 4 || lines.len() < 4 {
        return None;
    }
    let max_split = (avail - 1).min(lines.len().saturating_sub(2));
    (1..=max_split)
        .rev()
        .find(|&split_at| is_clean_dialogue_split_at(lines, split_at))
}

fn first_clean_dialogue_split(lines: &[TurnLine]) -> Option<usize> {
    if lines.len() < 4 {
        return None;
    }
    let max_split = lines.len().saturating_sub(2);
    (1..=max_split).find(|&split_at| is_clean_dialogue_split_at(lines, split_at))
}

fn choose_forced_dialogue_split(slice: &[TurnLine], avail: usize) -> usize {
    let char_n = slice
        .iter()
        .take_while(|l| l.kind == ScriptElementKind::Character)
        .count();
    let min_take = (char_n + 1).max(2);
    let mut take = avail.saturating_sub(1).max(min_take).min(slice.len());
    if take < slice.len()
        && slice[take - 1].kind == ScriptElementKind::Parenthetical
        && let Some(back) = (min_take..take)
            .rev()
            .find(|&k| slice[k - 1].kind == ScriptElementKind::Dialogue)
    {
        take = back;
    }
    take
}

fn wrap_title_footer_lines(
    raw_fields: &[&str],
    col_chars: usize,
    max_lines: usize,
) -> Vec<WrappedLine> {
    let mut out = Vec::new();
    for &field in raw_fields {
        let trimmed_field = field.trim();
        if trimmed_field.is_empty() {
            continue;
        }
        for raw_line in trimmed_field.lines() {
            let trimmed = raw_line.trim();
            if trimmed.is_empty() {
                out.push(WrappedLine::plain(String::new(), 0));
            } else {
                let segs = [StyledSegment {
                    text: trimmed.to_owned(),
                    style: 0,
                }];
                out.extend(wrap_styled_segments(&segs, col_chars));
            }
        }
    }
    out.truncate(max_lines);
    out
}

pub(super) fn build_title_page(spec: PageLayoutSpec, meta: &DocumentMetadata) -> Vec<DrawCmd> {
    let mut cmds = Vec::new();
    let footer_col_chars = (spec.body_chars / 2).saturating_sub(2).max(1);
    let max_footer_lines = (spec.lines_per_page / 2).max(1);

    let left_lines = meta
        .effective_contact()
        .map(|c| wrap_title_footer_lines(&[c.as_str()], footer_col_chars, max_footer_lines))
        .unwrap_or_default();
    let right_lines = wrap_title_footer_lines(
        &[meta.draft.as_str(), meta.date.as_str()],
        footer_col_chars,
        max_footer_lines,
    );

    let footer_line_count = left_lines.len().max(right_lines.len());
    let min_centered_bottom_y = if footer_line_count > 0 {
        let footer_top_y =
            BOTTOM_MARGIN_PT + (footer_line_count.saturating_sub(1) as f32) * LINE_HEIGHT_PT;
        footer_top_y + 2.0 * LINE_HEIGHT_PT
    } else {
        BOTTOM_MARGIN_PT
    };

    let mut centered: Vec<(usize, WrappedLine)> = Vec::new();
    let mut row_offset = 0usize;
    let centered_fields: [(&str, u8, bool); 4] = [
        (&meta.title, STYLE_BOLD | STYLE_UNDERLINE, true),
        (&meta.subtitle, 0, false),
        (&meta.credit, 0, false),
        (&meta.author, 0, false),
    ];
    for (idx, (field, style, uppercase)) in centered_fields.into_iter().enumerate() {
        let raw = field.trim();
        if raw.is_empty() {
            continue;
        }
        if !centered.is_empty() && idx > 0 {
            row_offset += 1;
        }
        let owned;
        let text = if uppercase {
            owned = raw.to_uppercase();
            owned.as_str()
        } else {
            raw
        };
        let segs = parse_pdf_inlines(text, style);
        for line in wrap_styled_segments(&segs, spec.body_chars) {
            centered.push((row_offset, line));
            row_offset += 1;
        }
    }

    let last_offset = centered.last().map_or(0, |(off, _)| *off);
    let needed_start_y = min_centered_bottom_y + (last_offset as f32) * LINE_HEIGHT_PT;
    let start_y = (spec.height_pt * 0.62)
        .max(needed_start_y)
        .min(spec.row_y(0));
    for (off, line) in centered {
        let y = start_y - (off as f32) * LINE_HEIGHT_PT;
        if y < min_centered_bottom_y - 0.1 {
            break;
        }
        let x = ((spec.width_pt - (line.char_count as f32) * CHAR_WIDTH_PT) * 0.5)
            .max(LEFT_MARGIN_PT);
        cmds.push(DrawCmd {
            x,
            y,
            segments: line.segments,
        });
    }

    if !left_lines.is_empty() {
        let mut cy =
            BOTTOM_MARGIN_PT + (left_lines.len().saturating_sub(1) as f32) * LINE_HEIGHT_PT;
        for line in left_lines {
            cmds.push(DrawCmd {
                x: LEFT_MARGIN_PT,
                y: cy,
                segments: line.segments,
            });
            cy -= LINE_HEIGHT_PT;
        }
    }

    if !right_lines.is_empty() {
        let mut ry =
            BOTTOM_MARGIN_PT + (right_lines.len().saturating_sub(1) as f32) * LINE_HEIGHT_PT;
        for line in right_lines {
            let rx = (spec.right_edge_x - (line.char_count as f32) * CHAR_WIDTH_PT)
                .max(LEFT_MARGIN_PT);
            cmds.push(DrawCmd {
                x: rx,
                y: ry,
                segments: line.segments,
            });
            ry -= LINE_HEIGHT_PT;
        }
    }

    cmds
}

const MAX_INLINE_NESTING_DEPTH: usize = 12;

/// Parses inline Markdown/Fountain spans (`***bold italic***`, `**bold**`, `*italic*`,
/// `_underline_`, `<u>underline</u>`, `~~strike~~`, `[label](url)`) using `folio_core::parse_inlines`
/// into styled plain-text segments with raw Markdown markers stripped.
fn parse_pdf_inlines(text: &str, base_style: u8) -> Vec<StyledSegment> {
    let mut out = Vec::new();
    parse_inlines_into(text, base_style, 0, &mut out);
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

fn is_intraword_underscore(text: &str, range: &Range<usize>) -> bool {
    if text.as_bytes().get(range.start) != Some(&b'_') {
        return false;
    }
    let prev_alnum = text[..range.start]
        .chars()
        .next_back()
        .is_some_and(char::is_alphanumeric);
    let next_alnum = text[range.end..]
        .chars()
        .next()
        .is_some_and(char::is_alphanumeric);
    prev_alnum || next_alnum
}

fn emit_inline_span(
    text: &str,
    span: &InlineSpan,
    style: u8,
    depth: usize,
    out: &mut Vec<StyledSegment>,
) {
    let content = &text[span.content_range.clone()];
    let is_underscore = text.as_bytes().get(span.raw_range.start) == Some(&b'_');
    match &span.kind {
        InlineKind::Strong | InlineKind::Emphasis | InlineKind::StrongEmphasis
            if is_intraword_underscore(text, &span.raw_range) =>
        {
            push_styled_slice(out, &text[span.raw_range.clone()], style);
        }
        InlineKind::Strong => {
            parse_inlines_into(content, style | STYLE_BOLD, depth + 1, out);
        }
        InlineKind::Emphasis => {
            let add = if is_underscore {
                STYLE_UNDERLINE
            } else {
                STYLE_ITALIC
            };
            parse_inlines_into(content, style | add, depth + 1, out);
        }
        InlineKind::StrongEmphasis => {
            parse_inlines_into(content, style | STYLE_BOLD | STYLE_ITALIC, depth + 1, out);
        }
        InlineKind::Underline => {
            parse_inlines_into(content, style | STYLE_UNDERLINE, depth + 1, out);
        }
        InlineKind::Strikethrough => {
            parse_inlines_into(content, style | STYLE_STRIKETHROUGH, depth + 1, out);
        }
        InlineKind::Link { .. } if text.as_bytes().get(span.raw_range.start) == Some(&b'[') => {
            parse_inlines_into(content, style, depth + 1, out);
        }
        InlineKind::Link { .. }
        | InlineKind::Code
        | InlineKind::EntityTag { .. }
        | InlineKind::Image { .. } => {
            push_styled_slice(out, content, style);
        }
        InlineKind::Citation { .. }
        | InlineKind::FootnoteRef { .. }
        | InlineKind::InlineMath { .. } => {
            push_styled_slice(out, &text[span.raw_range.clone()], style);
        }
    }
}

fn parse_inlines_into(text: &str, style: u8, depth: usize, out: &mut Vec<StyledSegment>) {
    if text.is_empty() {
        return;
    }
    if depth >= MAX_INLINE_NESTING_DEPTH {
        push_styled_slice(out, text, style);
        return;
    }
    let spans = parse_inlines(text, 0);
    if spans.is_empty() {
        push_styled_slice(out, text, style);
        return;
    }
    let mut cursor = 0usize;
    for span in &spans {
        if span.raw_range.start < cursor || span.raw_range.end > text.len() {
            continue;
        }
        push_styled_slice(out, &text[cursor..span.raw_range.start], style);
        emit_inline_span(text, span, style, depth, out);
        cursor = span.raw_range.end;
    }
    if cursor < text.len() {
        push_styled_slice(out, &text[cursor..], style);
    }
}

/// Word-wraps styled segments into fixed-column monospace lines (`<= max_chars` characters),
/// tagging every resulting line with its source `(block_idx, line_idx_in_block, line_count_in_block)`.
fn wrap_styled_segments_with_source(
    segments: &[StyledSegment],
    max_chars: usize,
    block_idx: Option<usize>,
) -> Vec<WrappedLine> {
    let mut lines = wrap_styled_segments(segments, max_chars);
    if let Some(b_idx) = block_idx {
        let total = lines.len();
        for (line_idx, line) in lines.iter_mut().enumerate() {
            line.source = Some(LineSource {
                block_idx: b_idx,
                line_idx_in_block: line_idx,
                line_count_in_block: total,
            });
        }
    }
    lines
}

/// Word-wraps styled segments into fixed-column monospace lines (`<= max_chars` characters).
fn wrap_styled_segments(segments: &[StyledSegment], max_chars: usize) -> Vec<WrappedLine> {
    let limit = max_chars.max(1);
    let mut chars: Vec<(char, u8)> = Vec::new();
    for seg in segments {
        for ch in seg.text.chars() {
            match ch {
                '\r' => {}
                '\t' => {
                    for _ in 0..4 {
                        chars.push((' ', seg.style));
                    }
                }
                _ => chars.push((ch, seg.style)),
            }
        }
    }
    if chars.is_empty() {
        return vec![WrappedLine {
            segments: Vec::new(),
            char_count: 0,
            source: None,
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
                    source: None,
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
            source: None,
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
        source: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    #[test]
    fn typo17_single_run_unit_build_and_pagination_respect_cancel_token() {
        let mut blocks = Vec::with_capacity(600);
        for i in 0..600 {
            blocks.push(BlockData::script(
                ScriptElementKind::Action,
                format!("Single-run beat {i} verifies mid-loop cancellation."),
            ));
        }
        let doc = DocumentBuffer::from_blocks(blocks);
        let snap = doc.snapshot();
        let spec = PageLayoutSpec::new(super::super::PaperSize::UsLetter);

        let seq = Arc::new(AtomicU64::new(2));
        let cancelled = EvalCancelToken::when_neq(Arc::clone(&seq), 1);
        assert!(
            build_pagination_units_in_range(
                &snap,
                0..snap.block_count(),
                UnitBuildConfig {
                    spec,
                    auto_contd: true,
                    script_only: true,
                },
                &cancelled,
            )
            .is_none(),
            "build_pagination_units_in_range must abort when cancel token triggers"
        );

        let units = build_pagination_units_in_range(
            &snap,
            0..snap.block_count(),
            UnitBuildConfig {
                spec,
                auto_contd: true,
                script_only: true,
            },
            &EvalCancelToken::never(),
        )
        .expect("uncancelled build must succeed");
        let mut pag = PdfPaginator::for_page_breaks(spec, 0, snap.block_count());
        assert!(
            !pag.paginate_units_cancellable(&units, &cancelled),
            "paginate_units_cancellable must abort when cancel token triggers"
        );
        seq.store(1, Ordering::Release);
        let mut pag_ok = PdfPaginator::for_page_breaks(spec, 0, snap.block_count());
        assert!(pag_ok.paginate_units_cancellable(&units, &cancelled));
    }
}
