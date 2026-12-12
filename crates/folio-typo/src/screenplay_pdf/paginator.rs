//! Screenplay pagination engine: block collection, inline Markdown parsing, fixed-column
//! Courier monospace wrapping, keep-with-next, `(MORE)`/`(CONT'D)` dialogue splits, Dual
//! Dialogue layout, and title page construction.

use super::{
    BOTTOM_MARGIN_PT, CHAR_WIDTH_PT, CHARACTER_X_PT, DIALOGUE_X_PT, DrawCmd, LEFT_MARGIN_PT,
    LINE_HEIGHT_PT, LineSource, PARENTHETICAL_X_PT, PageBreakAnchor, PageLayoutSpec, STYLE_BOLD,
    STYLE_ITALIC, STYLE_UNDERLINE, StyledSegment, WrappedLine,
};
use crate::screenplay::script_display_text;
use folio_core::{
    Block, BlockData, BlockFlags, DocumentBuffer, DocumentMetadata, DocumentSnapshot,
    EvalCancelToken, ScriptElementKind,
};
use std::ops::Range;

/// Read-only sequential block reader shared by both `&DocumentBuffer` (PDF export) and
/// `&DocumentSnapshot` (off-thread canvas page-break map), eliminating parallel paginators.
pub(super) trait PdfBlockSource {
    fn block_count(&self) -> usize;
    fn for_each_block_in(&self, range: Range<usize>, f: impl FnMut(usize, &Block));
    fn block_flags_for(&self, block_id: u64) -> BlockFlags;
}

macro_rules! impl_pdf_block_source {
    ($ty:ty) => {
        impl PdfBlockSource for $ty {
            fn block_count(&self) -> usize {
                <$ty>::block_count(self)
            }

            fn for_each_block_in(&self, range: Range<usize>, mut f: impl FnMut(usize, &Block)) {
                let start = range.start;
                for (rel, block) in self.iter_blocks(range).enumerate() {
                    f(start + rel, block);
                }
            }

            fn block_flags_for(&self, block_id: u64) -> BlockFlags {
                self.block_flags(block_id)
            }
        }
    };
}

impl_pdf_block_source!(DocumentBuffer);
impl_pdf_block_source!(DocumentSnapshot);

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
) -> Vec<RawPdfBlock> {
    let mut out = Vec::with_capacity(range.len());
    doc.for_each_block_in(range, |block_idx, block| {
        if block.omitted || doc.block_flags_for(block.id).contains(BlockFlags::OMITTED) {
            return;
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
    });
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
        for line in wrap_styled_segments_with_source(&segs, max_chars, Some(blk.block_idx)) {
            out.push(TurnLine {
                kind: blk.kind,
                line,
            });
        }
    }
    out
}

pub(super) fn build_pagination_units<S: PdfBlockSource>(
    doc: &S,
    spec: PageLayoutSpec,
    auto_contd: bool,
) -> Vec<PaginationUnit> {
    build_pagination_units_in_range(doc, 0..doc.block_count(), spec, auto_contd, false)
}

pub(super) fn build_pagination_units_in_range<S: PdfBlockSource>(
    doc: &S,
    range: Range<usize>,
    spec: PageLayoutSpec,
    auto_contd: bool,
    script_only: bool,
) -> Vec<PaginationUnit> {
    let blocks = collect_visible_blocks_in_range(doc, range, script_only);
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
                // Consume at least the cue plus one body line so prepending a `(CONT'D)` cue
                // strictly shrinks the remaining slice and guarantees termination.
                Some(avail.saturating_sub(1).max(2).min(slice.len()))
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

pub(super) fn build_title_page(spec: PageLayoutSpec, meta: &DocumentMetadata) -> Vec<DrawCmd> {
    let mut cmds = Vec::new();
    let mut y = spec.height_pt * 0.62;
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

    if let Some(contact) = meta.effective_contact() {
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
    if !meta.draft.trim().is_empty() {
        right_meta.push(meta.draft.trim());
    }
    if !meta.date.trim().is_empty() {
        right_meta.push(meta.date.trim());
    }
    if !right_meta.is_empty() {
        let mut ry =
            BOTTOM_MARGIN_PT + (right_meta.len().saturating_sub(1) as f32) * LINE_HEIGHT_PT;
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
            chars.push((ch, seg.style));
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
