//! UAX #14 CJK/Kinsoku word break classification, emergency overlong-token wrapping, and
//! logical-order BiDi/RTL line layout via Parley.

use crate::knuth_plass::{AlignmentMode, KpItem};
use crate::layout::{
    BoxPayload, CaretSpan, InlineObjPlacement, PositionedGlyph, PositionedInlineObject,
    PositionedLine, Rect, ShapedAtom, TypographyConfig, VarCoords,
};
use folio_core::RunStyle;
use parley::Layout;
use std::collections::HashMap;
use std::sync::Arc;

/// Emergency mid-token break penalty (below `INF_PENALTY = 10_000`, far above normal word/hyphen
/// penalties) so Knuth-Plass breaks inside indivisible tokens only when they exceed `measure_px`.
const EMERGENCY_TOKEN_BREAK_PENALTY: f32 = 5_000.0;

/// Returns `true` when `c` is a CJK ideograph, kana, Hangul syllable, or fullwidth symbol that
/// permits line breaks without inter-word spaces per UAX #14.
pub(crate) fn is_cjk_breakable_char(c: char) -> bool {
    matches!(
        c as u32,
        0x3000..=0x303F   // CJK Symbols and Punctuation
        | 0x3040..=0x309F // Hiragana
        | 0x30A0..=0x30FF // Katakana
        | 0x31F0..=0x31FF // Katakana Phonetic Extensions
        | 0x3400..=0x4DBF // CJK Unified Ideographs Extension A
        | 0x4E00..=0x9FFF // CJK Unified Ideographs
        | 0xAC00..=0xD7AF // Hangul Syllables
        | 0xF900..=0xFAFF // CJK Compatibility Ideographs
        | 0xFF01..=0xFF60 // Fullwidth Forms
        | 0xFF65..=0xFF9F // Halfwidth Katakana
        | 0x20000..=0x323AF // CJK Unified Ideographs Extensions B-G
    )
}

/// Kinsoku gyōtō-kinsoku: characters forbidden at the start of a wrapped line.
pub(crate) fn is_kinsoku_no_break_before(c: char) -> bool {
    matches!(
        c,
        '、' | '。'
            | '，'
            | '．'
            | '！'
            | '？'
            | '：'
            | '；'
            | '）'
            | '］'
            | '｝'
            | '」'
            | '』'
            | '】'
            | '》'
            | '〉'
            | '〕'
            | '〙'
            | '〛'
            | '”'
            | '’'
            | '・'
            | 'ー'
            | 'っ'
            | 'ゃ'
            | 'ゅ'
            | 'ょ'
            | 'ぁ'
            | 'ぃ'
            | 'ぅ'
            | 'ぇ'
            | 'ぉ'
            | 'ッ'
            | 'ャ'
            | 'ュ'
            | 'ョ'
            | 'ァ'
            | 'ィ'
            | 'ゥ'
            | 'ェ'
            | 'ォ'
            | '々'
            | '〆'
            | '…'
            | '—'
            | '.'
            | ','
            | '!'
            | '?'
            | ':'
            | ';'
            | ')'
            | ']'
            | '}'
    )
}

/// Kinsoku gyōmatsu-kinsoku: opening brackets/quotes forbidden at the end of a wrapped line.
pub(crate) fn is_kinsoku_no_break_after(c: char) -> bool {
    matches!(
        c,
        '（' | '［'
            | '｛'
            | '「'
            | '『'
            | '【'
            | '《'
            | '〈'
            | '〔'
            | '〘'
            | '〚'
            | '“'
            | '‘'
            | '('
            | '['
            | '{'
    )
}

/// Returns `true` when `word` contains any CJK breakable character (so English Liang hyphenation
/// should be skipped in favor of UAX #14 CJK/Kinsoku break opportunities).
pub(crate) fn token_has_cjk(word: &str) -> bool {
    word.chars().any(is_cjk_breakable_char)
}

/// Collects `(atom_split_idx, penalty)` boundaries inside a non-hyphenated token for both URL
/// punctuation breaks (`/` `-` `?` `&` `=`) and UAX #14 CJK/Kinsoku breaks.
pub(crate) fn collect_word_split_points(text: &str, word_atoms: &[ShapedAtom]) -> Vec<(usize, f32)> {
    let mut splits = Vec::new();
    for idx in 0..word_atoms.len().saturating_sub(1) {
        let Some(prev_slice) = text.get(word_atoms[idx].byte_range.clone()) else {
            continue;
        };
        let Some(next_slice) = text.get(word_atoms[idx + 1].byte_range.clone()) else {
            continue;
        };
        if matches!(prev_slice, "/" | "-" | "?" | "&" | "=") {
            splits.push((idx + 1, 60.0));
            continue;
        }
        let Some(prev_ch) = prev_slice.chars().last() else {
            continue;
        };
        let Some(next_ch) = next_slice.chars().next() else {
            continue;
        };
        if (is_cjk_breakable_char(prev_ch) || is_cjk_breakable_char(next_ch))
            && !is_kinsoku_no_break_after(prev_ch)
            && !is_kinsoku_no_break_before(next_ch)
        {
            splits.push((idx + 1, 0.0));
        }
    }
    splits
}

/// Emits `slice` as a single `KpItem::Box`, or splits it into per-atom boxes with high-penalty
/// emergency breaks (`5000.0`) when a single indivisible token exceeds `measure_px`.
pub(crate) fn emit_segment_with_emergency_wrap(
    slice: &[ShapedAtom],
    protrusions: (f32, f32),
    measure_px: f32,
    out: &mut Vec<KpItem<BoxPayload>>,
) {
    if slice.is_empty() {
        return;
    }
    let (left_protrusion, right_protrusion) = protrusions;
    let total_width: f32 = slice.iter().map(|a| a.advance).sum();
    if slice.len() > 1 && measure_px > 0.0 && total_width > measure_px {
        let last_idx = slice.len() - 1;
        for (idx, atom) in slice.iter().enumerate() {
            out.push(KpItem::Box {
                width: atom.advance,
                left_protrusion: if idx == 0 { left_protrusion } else { 0.0 },
                right_protrusion: if idx == last_idx { right_protrusion } else { 0.0 },
                payload: BoxPayload {
                    atoms: vec![atom.clone()],
                },
            });
            if idx < last_idx {
                out.push(KpItem::Penalty {
                    width: 0.0,
                    penalty: EMERGENCY_TOKEN_BREAK_PENALTY,
                    flagged: false,
                    right_protrusion: 0.0,
                });
            }
        }
        return;
    }
    out.push(KpItem::Box {
        width: total_width,
        left_protrusion,
        right_protrusion,
        payload: BoxPayload {
            atoms: slice.to_vec(),
        },
    });
}

/// Returns `true` if any shaped run in `layout` has an RTL BiDi embedding level.
pub(crate) fn has_rtl_run(layout: &Layout<RunStyle>) -> bool {
    layout
        .lines()
        .any(|line| line.runs().any(|run| run.is_rtl()))
}

fn is_strong_rtl_char(c: char) -> bool {
    matches!(
        c as u32,
        0x0590..=0x05FF   // Hebrew
        | 0x0600..=0x06FF // Arabic
        | 0x0750..=0x077F // Arabic Supplement
        | 0x08A0..=0x08FF // Arabic Extended-A
        | 0xFB1D..=0xFDFF // Hebrew & Arabic Presentation Forms-A
        | 0xFE70..=0xFEFF // Arabic Presentation Forms-B
    )
}

fn is_rtl_base_direction(text: &str) -> bool {
    for ch in text.chars() {
        if is_strong_rtl_char(ch) {
            return true;
        }
        if ch.is_alphabetic() {
            return false;
        }
    }
    false
}

/// Context for laying out one RTL/BiDi hard line using Parley's logical line breaker and UAX #9
/// per-line visual cluster reordering.
pub(crate) struct BidiHardLineCtx<'a> {
    pub(crate) hard_line: &'a str,
    pub(crate) hard_line_start: usize,
    pub(crate) inline_objs: &'a [InlineObjPlacement],
    pub(crate) config: &'a TypographyConfig,
    pub(crate) start_y: f32,
}

/// Computes caret X coordinate for `display_byte` on a visual `line` supporting LTR, RTL, and
/// mixed BiDi `CaretSpan` ordering.
pub(crate) fn caret_x_on_line(line: &PositionedLine, display_byte: usize) -> f32 {
    if line.caret_spans.is_empty() {
        return line.x_origin - line.left_hang_px;
    }
    let mut exact_end_x: Option<f32> = None;
    let mut best_after: Option<(usize, f32)> = None;
    let mut min_span: Option<(usize, f32)> = None;
    let mut max_span: Option<(usize, f32)> = None;

    for span in &line.caret_spans {
        let s = span.display_byte_range.start;
        let e = span.display_byte_range.end;
        let leading_x = if span.is_rtl { span.x_end } else { span.x_start };
        let trailing_x = if span.is_rtl { span.x_start } else { span.x_end };

        if display_byte >= s && display_byte < e {
            let len = (e - s).max(1) as f32;
            let frac = (display_byte - s) as f32 / len;
            return if span.is_rtl {
                span.x_end - (span.x_end - span.x_start) * frac
            } else {
                span.x_start + (span.x_end - span.x_start) * frac
            };
        }
        if display_byte == e {
            exact_end_x = Some(trailing_x);
        } else if display_byte < s && best_after.is_none_or(|(best_s, _)| s < best_s) {
            best_after = Some((s, leading_x));
        }
        if min_span.is_none_or(|(ms, _)| s < ms) {
            min_span = Some((s, leading_x));
        }
        if max_span.is_none_or(|(me, _)| e >= me) {
            max_span = Some((e, trailing_x));
        }
    }

    if let Some(x) = exact_end_x {
        return x;
    }
    if let Some((_, x)) = best_after {
        return x;
    }
    if display_byte <= line.display_byte_range.start
        && let Some((_, x)) = min_span
    {
        return x;
    }
    max_span.map_or(line.x_origin - line.left_hang_px, |(_, x)| x)
}

/// Maps a visual X coordinate on `line` to the nearest logical display byte across LTR, RTL, and
/// mixed BiDi spans.
pub(crate) fn display_byte_on_line(line: &PositionedLine, x: f32) -> usize {
    let Some(first) = line.caret_spans.first() else {
        return line.display_byte_range.start;
    };
    if x < first.x_start {
        return if first.is_rtl {
            first.display_byte_range.end
        } else {
            first.display_byte_range.start
        };
    }
    for span in &line.caret_spans {
        if x <= span.x_end {
            let mid = (span.x_start + span.x_end) * 0.5;
            return if span.is_rtl {
                if x < mid {
                    span.display_byte_range.end
                } else {
                    span.display_byte_range.start
                }
            } else if x < mid {
                span.display_byte_range.start
            } else {
                span.display_byte_range.end
            };
        }
    }
    let last = line.caret_spans.last().expect("non-empty caret_spans");
    if last.is_rtl {
        last.display_byte_range.start
    } else {
        last.display_byte_range.end
    }
}

struct BidiLinePlacement {
    line_idx: usize,
    rtl_base: bool,
    y_cursor: f32,
}

/// Breaks a BiDi/RTL hard line in logical order via Parley and builds `PositionedLine`s with
/// exact per-line visual glyph positions, ascending logical `display_byte_range`, and directional
/// `CaretSpan`s.
pub(crate) fn layout_bidi_hard_line(
    layout: &mut Layout<RunStyle>,
    blob_cache: &mut HashMap<usize, Arc<Vec<u8>>>,
    ctx: &BidiHardLineCtx<'_>,
) -> Vec<PositionedLine> {
    let measure = ctx.config.measure_px.max(1.0);
    layout.break_all_lines(Some(measure));
    let rtl_base = is_rtl_base_direction(ctx.hard_line);
    let mut y_cursor = ctx.start_y;
    let mut out = Vec::new();

    for (line_idx, pline) in layout.lines().enumerate() {
        let built = build_bidi_positioned_line(
            &pline,
            BidiLinePlacement {
                line_idx,
                rtl_base,
                y_cursor,
            },
            blob_cache,
            ctx,
        );
        y_cursor += built.line_height;
        out.push(built);
    }

    out
}

fn build_bidi_positioned_line(
    pline: &parley::Line<'_, RunStyle>,
    place: BidiLinePlacement,
    blob_cache: &mut HashMap<usize, Arc<Vec<u8>>>,
    ctx: &BidiHardLineCtx<'_>,
) -> PositionedLine {
    let BidiLinePlacement {
        line_idx,
        rtl_base,
        y_cursor,
    } = place;
    let mut max_font_size = ctx.config.font_size_px;
    let mut max_inline_h = 0.0_f32;
    let mut glyphs = Vec::new();
    let mut inline_boxes = Vec::new();
    let mut caret_spans = Vec::new();
    let mut x = 0.0_f32;
    let mut min_byte: Option<usize> = None;
    let mut max_byte = ctx.hard_line_start;

    for run in pline.runs() {
        let is_rtl = run.is_rtl();
        let font_data_ref = run.font();
        let ptr = font_data_ref.data.as_ref().as_ptr() as usize;
        let font_arc = blob_cache
            .entry(ptr)
            .or_insert_with(|| Arc::new(font_data_ref.data.as_ref().to_vec()))
            .clone();
        let font_index = font_data_ref.index;
        let font_size = run.font_size();
        max_font_size = max_font_size.max(font_size);
        let normalized_coords: VarCoords = run
            .normalized_coords()
            .iter()
            .map(|c| c.to_bits())
            .collect();

        for cluster in run.visual_clusters() {
            let raw_range = cluster.text_range();
            let abs_range = (raw_range.start + ctx.hard_line_start)
                ..(raw_range.end + ctx.hard_line_start);
            min_byte = Some(min_byte.map_or(abs_range.start, |cur| cur.min(abs_range.start)));
            max_byte = max_byte.max(abs_range.end);

            let style = cluster.style().brush;
            let slice = ctx.hard_line.get(raw_range.clone()).unwrap_or("");
            let is_space = !slice.is_empty() && slice.chars().all(char::is_whitespace);
            let inline_obj = ctx
                .inline_objs
                .iter()
                .find(|(idx, _, _, _)| *idx == raw_range.start)
                .map(|(_, obj, w, h)| (obj.clone(), *w, *h));

            if let Some((obj, w, h)) = inline_obj {
                max_inline_h = max_inline_h.max(h);
                inline_boxes.push(PositionedInlineObject {
                    rect: Rect {
                        x,
                        y: 0.0,
                        width: w,
                        height: h,
                    },
                    baseline_y: 0.0,
                    object: obj,
                    display_byte_range: abs_range.clone(),
                });
                caret_spans.push(CaretSpan {
                    x_start: x,
                    x_end: x + w,
                    display_byte_range: abs_range,
                    is_rtl,
                });
                x += w;
                continue;
            }

            if is_space {
                let space_w = cluster.advance().max(font_size * 0.25);
                caret_spans.push(CaretSpan {
                    x_start: x,
                    x_end: x + space_w,
                    display_byte_range: abs_range,
                    is_rtl,
                });
                x += space_w;
                continue;
            }

            let mut gx = x;
            for g in cluster.glyphs() {
                glyphs.push(PositionedGlyph {
                    font_data: Arc::clone(&font_arc),
                    font_index,
                    font_size,
                    normalized_coords,
                    glyph_id: g.id,
                    x: gx + g.x,
                    y: -g.y,
                    advance: g.advance,
                    style,
                    display_byte_range: abs_range.clone(),
                });
                gx += g.advance;
            }
            let adv = cluster.advance();
            let span_w = if adv > 0.0 { adv } else { (gx - x).max(0.0) };
            caret_spans.push(CaretSpan {
                x_start: x,
                x_end: x + span_w,
                display_byte_range: abs_range,
                is_rtl,
            });
            x += adv;
        }
    }

    let line_width = x;
    let line_height = (max_font_size * ctx.config.line_height_mult).max(max_inline_h + 6.0);
    let baseline_y = y_cursor + line_height * 0.74;
    let line_indent = if line_idx > 0 {
        ctx.config.hanging_indent_px.max(0.0)
    } else {
        0.0
    };
    let x_origin = match ctx.config.alignment {
        AlignmentMode::Centered => ((ctx.config.measure_px - line_width) * 0.5).max(0.0),
        AlignmentMode::RaggedRight | AlignmentMode::Justified if rtl_base => {
            (ctx.config.measure_px - line_width).max(0.0)
        }
        AlignmentMode::RaggedRight | AlignmentMode::Justified => line_indent,
    };

    for g in &mut glyphs {
        g.x += x_origin;
        g.y += baseline_y;
    }
    for ib in &mut inline_boxes {
        ib.rect.x += x_origin;
        ib.rect.y = baseline_y - ib.rect.height * 0.8;
        ib.baseline_y = baseline_y;
    }
    for cs in &mut caret_spans {
        cs.x_start += x_origin;
        cs.x_end += x_origin;
    }

    let parley_range = pline.text_range();
    let line_start = min_byte
        .unwrap_or(ctx.hard_line_start + parley_range.start)
        .min(ctx.hard_line_start + parley_range.start);
    let line_end = max_byte.max(ctx.hard_line_start + parley_range.end);

    PositionedLine {
        y_top: y_cursor,
        baseline_y,
        line_height,
        x_origin,
        width: line_width,
        left_hang_px: 0.0,
        right_hang_px: 0.0,
        ends_with_hyphen: false,
        display_byte_range: line_start..line_end,
        glyphs,
        inline_boxes,
        caret_spans,
    }
}
