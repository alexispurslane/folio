//! Pure single-block inline Markdown formatting and link operations powering the
//! Notion-style floating selection formatting toolbar.

use super::block::DocPos;
use super::{DocumentBuffer, EditOutcome};
use std::ops::Range;

/// Inline formatting toggle offered on highlighted prose text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InlineFormatKind {
    Bold,
    Italic,
    Underline,
    Strikethrough,
}

impl InlineFormatKind {
    const fn bit(self) -> u8 {
        match self {
            Self::Bold => 0x01,
            Self::Italic => 0x02,
            Self::Underline => 0x04,
            Self::Strikethrough => 0x08,
        }
    }

    /// Returns the `(opening, closing)` inline Markdown delimiters for this style.
    pub const fn delimiters(self) -> (&'static str, &'static str) {
        match self {
            Self::Bold => ("**", "**"),
            Self::Italic => ("*", "*"),
            Self::Underline => ("<u>", "</u>"),
            Self::Strikethrough => ("~~", "~~"),
        }
    }
}

/// Active inline styles detected around a single-block text selection.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ActiveInlineFormats {
    pub flags: u8,
    pub link_url: Option<String>,
}

impl ActiveInlineFormats {
    pub const fn has(&self, kind: InlineFormatKind) -> bool {
        (self.flags & kind.bit()) != 0
    }

    pub const fn is_bold(&self) -> bool {
        self.has(InlineFormatKind::Bold)
    }

    pub const fn is_italic(&self) -> bool {
        self.has(InlineFormatKind::Italic)
    }

    pub const fn is_underline(&self) -> bool {
        self.has(InlineFormatKind::Underline)
    }

    pub const fn is_strikethrough(&self) -> bool {
        self.has(InlineFormatKind::Strikethrough)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum WrapperLayer {
    Format {
        kind: InlineFormatKind,
        open: Range<usize>,
        close: Range<usize>,
    },
    Link {
        open_bracket: Range<usize>,
        close_url: Range<usize>,
        url_range: Range<usize>,
    },
}

struct PeeledSelection {
    inner: Range<usize>,
    outer: Range<usize>,
    layers: Vec<WrapperLayer>,
}

fn count_left_stars(bytes: &[u8], pos: usize) -> usize {
    bytes[..pos].iter().rev().take_while(|&&b| b == b'*').count()
}

fn count_right_stars(bytes: &[u8], pos: usize) -> usize {
    bytes[pos..].iter().take_while(|&&b| b == b'*').count()
}

fn try_peel_inward(text: &str, range: Range<usize>) -> Option<(WrapperLayer, Range<usize>)> {
    let slice = text.get(range.clone())?;
    let len = slice.len();
    if len > 7
        && slice.get(..3).is_some_and(|s| s.eq_ignore_ascii_case("<u>"))
        && slice
            .get(len - 4..)
            .is_some_and(|s| s.eq_ignore_ascii_case("</u>"))
    {
        return Some((
            WrapperLayer::Format {
                kind: InlineFormatKind::Underline,
                open: range.start..(range.start + 3),
                close: (range.end - 4)..range.end,
            },
            (range.start + 3)..(range.end - 4),
        ));
    }
    if len > 4 && slice.starts_with("~~") && slice.ends_with("~~") {
        return Some((
            WrapperLayer::Format {
                kind: InlineFormatKind::Strikethrough,
                open: range.start..(range.start + 2),
                close: (range.end - 2)..range.end,
            },
            (range.start + 2)..(range.end - 2),
        ));
    }
    let bytes = slice.as_bytes();
    let ls = bytes.iter().take_while(|&&b| b == b'*').count();
    let rs = bytes.iter().rev().take_while(|&&b| b == b'*').count();
    let stars = ls.min(rs);
    if stars >= 2 && len > 4 {
        return Some((
            WrapperLayer::Format {
                kind: InlineFormatKind::Bold,
                open: range.start..(range.start + 2),
                close: (range.end - 2)..range.end,
            },
            (range.start + 2)..(range.end - 2),
        ));
    }
    if stars == 1 && len > 2 {
        return Some((
            WrapperLayer::Format {
                kind: InlineFormatKind::Italic,
                open: range.start..(range.start + 1),
                close: (range.end - 1)..range.end,
            },
            (range.start + 1)..(range.end - 1),
        ));
    }
    if slice.starts_with('[')
        && slice.ends_with(')')
        && let Some(mid_rel) = slice[1..].find(']')
        && mid_rel > 0
        && !slice[1..1 + mid_rel].contains('\n')
    {
        let mid = 1 + mid_rel;
        if slice.as_bytes().get(mid + 1) == Some(&b'(') {
            let label_end = range.start + mid;
            let url_start = label_end + 2;
            let url_end = range.end - 1;
            if crate::markdown::find_link_destination_end(text.as_bytes(), url_start)
                == Some(url_end)
            {
                return Some((
                    WrapperLayer::Link {
                        open_bracket: range.start..(range.start + 1),
                        close_url: label_end..range.end,
                        url_range: url_start..url_end,
                    },
                    (range.start + 1)..label_end,
                ));
            }
        }
    }
    None
}

fn try_peel_outward(text: &str, range: Range<usize>) -> Option<(WrapperLayer, Range<usize>)> {
    let before = text.get(..range.start)?;
    let after = text.get(range.end..)?;
    if before
        .len()
        .checked_sub(3)
        .and_then(|s| before.get(s..))
        .is_some_and(|s| s.eq_ignore_ascii_case("<u>"))
        && after
            .get(..4)
            .is_some_and(|s| s.eq_ignore_ascii_case("</u>"))
    {
        return Some((
            WrapperLayer::Format {
                kind: InlineFormatKind::Underline,
                open: (range.start - 3)..range.start,
                close: range.end..(range.end + 4),
            },
            (range.start - 3)..(range.end + 4),
        ));
    }
    if before.ends_with("~~") && after.starts_with("~~") {
        return Some((
            WrapperLayer::Format {
                kind: InlineFormatKind::Strikethrough,
                open: (range.start - 2)..range.start,
                close: range.end..(range.end + 2),
            },
            (range.start - 2)..(range.end + 2),
        ));
    }
    let bytes = text.as_bytes();
    let stars = count_left_stars(bytes, range.start).min(count_right_stars(bytes, range.end));
    if stars >= 2 {
        return Some((
            WrapperLayer::Format {
                kind: InlineFormatKind::Bold,
                open: (range.start - 2)..range.start,
                close: range.end..(range.end + 2),
            },
            (range.start - 2)..(range.end + 2),
        ));
    }
    if stars == 1 {
        return Some((
            WrapperLayer::Format {
                kind: InlineFormatKind::Italic,
                open: (range.start - 1)..range.start,
                close: range.end..(range.end + 1),
            },
            (range.start - 1)..(range.end + 1),
        ));
    }
    if before.ends_with('[')
        && !text[range.clone()].contains([']', '\n'])
        && after.starts_with("](")
        && let Some(url_end) =
            crate::markdown::find_link_destination_end(text.as_bytes(), range.end + 2)
    {
        let url_start = range.end + 2;
        let close_end = url_end + 1;
        return Some((
            WrapperLayer::Link {
                open_bracket: (range.start - 1)..range.start,
                close_url: range.end..close_end,
                url_range: url_start..url_end,
            },
            (range.start - 1)..close_end,
        ));
    }
    None
}

fn peel_selection(text: &str, raw_range: Range<usize>) -> PeeledSelection {
    let mut inner = raw_range.clone();
    let mut layers = Vec::new();
    while let Some((layer, next_inner)) = try_peel_inward(text, inner.clone()) {
        debug_assert!(
            next_inner.start <= next_inner.end,
            "try_peel_inward returned inverted range {next_inner:?}"
        );
        layers.push(layer);
        inner = next_inner;
    }
    let mut outer = raw_range;
    while let Some((layer, next_outer)) = try_peel_outward(text, outer.clone()) {
        layers.push(layer);
        outer = next_outer;
    }
    PeeledSelection {
        inner,
        outer,
        layers,
    }
}

fn rebuild_without_delimiters(
    text: &str,
    outer: &Range<usize>,
    open: &Range<usize>,
    close: &Range<usize>,
) -> String {
    let mut rebuilt = String::with_capacity(outer.len());
    rebuilt.push_str(&text[outer.start..open.start]);
    rebuilt.push_str(&text[open.end..close.start]);
    rebuilt.push_str(&text[close.end..outer.end]);
    rebuilt
}

fn sanitize_inline_link_url(url: &str) -> String {
    let trimmed = url.trim();
    let mut out = String::with_capacity(trimmed.len());
    for ch in trimmed.chars() {
        match ch {
            '\r' | '\n' => {}
            '(' => out.push_str("%28"),
            ')' => out.push_str("%29"),
            c => out.push(c),
        }
    }
    out
}

fn normalize_single_block_range(doc: &DocumentBuffer, range: Range<DocPos>) -> Option<(usize, Range<usize>)> {
    let a = doc.clamp_pos(range.start);
    let b = doc.clamp_pos(range.end);
    let (start, end) = if a <= b { (a, b) } else { (b, a) };
    if start.block != end.block || start.offset >= end.offset {
        return None;
    }
    if !doc.block(start.block).data.supports_inline_markdown() {
        return None;
    }
    Some((start.block, start.offset..end.offset))
}

impl DocumentBuffer {
    /// Inspects active inline styles and link URL wrapping a single-block prose selection.
    pub fn active_inline_formats(&self, range: Range<DocPos>) -> ActiveInlineFormats {
        let Some((block_idx, byte_range)) = normalize_single_block_range(self, range) else {
            return ActiveInlineFormats::default();
        };
        let text = self.block(block_idx).data.editable_text();
        let peeled = peel_selection(&text, byte_range);
        let mut out = ActiveInlineFormats::default();
        for layer in &peeled.layers {
            match layer {
                WrapperLayer::Format { kind, .. } => out.flags |= kind.bit(),
                WrapperLayer::Link { url_range, .. } => {
                    out.link_url
                        .get_or_insert_with(|| text[url_range.clone()].to_owned());
                }
            }
        }
        out
    }

    fn apply_inline_edit(
        &mut self,
        range: Range<DocPos>,
        cursor_before: DocPos,
        plan: impl FnOnce(&str, PeeledSelection) -> Option<(Range<usize>, String, Range<usize>)>,
    ) -> (EditOutcome, Range<DocPos>) {
        let noop = |buf: &Self, sel: Range<DocPos>| {
            (
                EditOutcome {
                    version: buf.version,
                    dirty_blocks: 0..0,
                    new_cursor: buf.clamp_pos(cursor_before),
                },
                sel,
            )
        };
        let Some((block_idx, byte_range)) = normalize_single_block_range(self, range.clone()) else {
            return noop(self, range);
        };
        let text = self.block(block_idx).data.editable_text().into_owned();
        let peeled = peel_selection(&text, byte_range);
        let fallback_sel =
            DocPos::new(block_idx, peeled.inner.start)..DocPos::new(block_idx, peeled.inner.end);
        let Some((replace_span, replacement, new_inner)) = plan(&text, peeled) else {
            return noop(self, fallback_sel);
        };
        let doc_span =
            DocPos::new(block_idx, replace_span.start)..DocPos::new(block_idx, replace_span.end);
        let outcome = self.replace_range(doc_span, &replacement, cursor_before);
        let new_sel = DocPos::new(block_idx, new_inner.start)..DocPos::new(block_idx, new_inner.end);
        (outcome, new_sel)
    }

    /// Toggles `kind` around a single-block prose selection as one atomic undoable edit,
    /// returning `(outcome, updated_selection)` with the inner text kept selected.
    pub fn toggle_inline_format(
        &mut self,
        range: Range<DocPos>,
        kind: InlineFormatKind,
        cursor_before: DocPos,
    ) -> (EditOutcome, Range<DocPos>) {
        self.apply_inline_edit(range, cursor_before, |text, peeled| {
            let existing = peeled.layers.iter().find_map(|l| match l {
                WrapperLayer::Format {
                    kind: k,
                    open,
                    close,
                } if *k == kind => Some((open.clone(), close.clone())),
                _ => None,
            });
            if let Some((open, close)) = existing {
                let outer = peeled.outer;
                let rebuilt = rebuild_without_delimiters(text, &outer, &open, &close);
                let new_start = peeled.inner.start - open.len();
                let new_end = new_start + peeled.inner.len();
                Some((outer, rebuilt, new_start..new_end))
            } else {
                let (open, close) = kind.delimiters();
                let inner = peeled.inner;
                let mut wrapped = String::with_capacity(open.len() + inner.len() + close.len());
                wrapped.push_str(open);
                wrapped.push_str(&text[inner.clone()]);
                wrapped.push_str(close);
                let new_start = inner.start + open.len();
                let new_end = new_start + inner.len();
                Some((inner, wrapped, new_start..new_end))
            }
        })
    }

    /// Applies, updates, or removes (when `url.trim().is_empty()`) an inline Markdown link
    /// around a single-block prose selection as one atomic undoable edit, keeping the label selected.
    pub fn apply_inline_link(
        &mut self,
        range: Range<DocPos>,
        url: &str,
        cursor_before: DocPos,
    ) -> (EditOutcome, Range<DocPos>) {
        let clean_url = sanitize_inline_link_url(url);
        self.apply_inline_edit(range, cursor_before, |text, peeled| {
            let existing = peeled.layers.iter().find_map(|l| match l {
                WrapperLayer::Link {
                    open_bracket,
                    close_url,
                    url_range,
                } => Some((open_bracket.clone(), close_url.clone(), url_range.clone())),
                _ => None,
            });
            match existing {
                Some((open_b, close_u, _)) if clean_url.is_empty() => {
                    let outer = peeled.outer;
                    let rebuilt = rebuild_without_delimiters(text, &outer, &open_b, &close_u);
                    let new_start = peeled.inner.start - open_b.len();
                    let new_end = new_start + peeled.inner.len();
                    Some((outer, rebuilt, new_start..new_end))
                }
                Some((_, _, url_r)) => Some((url_r, clean_url, peeled.inner)),
                None if clean_url.is_empty() => None,
                None => {
                    let outer = peeled.outer;
                    let mut wrapped = String::with_capacity(outer.len() + clean_url.len() + 4);
                    wrapped.push('[');
                    wrapped.push_str(&text[outer.clone()]);
                    wrapped.push_str("](");
                    wrapped.push_str(&clean_url);
                    wrapped.push(')');
                    let new_start = peeled.inner.start + 1;
                    let new_end = new_start + peeled.inner.len();
                    Some((outer, wrapped, new_start..new_end))
                }
            }
        })
    }
}
