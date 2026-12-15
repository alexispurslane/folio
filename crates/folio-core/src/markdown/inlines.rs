use super::entity_tags::try_parse_entity_tag_at;
use super::{CitationToken, InlineKind, InlineSpan};
use std::ops::Range;

/// Zero-allocation monotonic forward-search cursor guaranteeing O(N) total scan cost across
/// repeated unclosed or trailing-closer openers.
#[derive(Clone, Copy, Default)]
pub(crate) struct ForwardPos {
    /// `0` = unsearched, `pos + 1` = cached byte/line offset `pos`, `usize::MAX` = none left.
    encoded: usize,
}

impl ForwardPos {
    #[inline]
    pub(crate) fn next_from(
        &mut self,
        start: usize,
        find: impl FnOnce(usize) -> Option<usize>,
    ) -> Option<usize> {
        if self.encoded == usize::MAX {
            return None;
        }
        if self.encoded > 0 {
            let cached = self.encoded - 1;
            if cached >= start {
                return Some(cached);
            }
        }
        match find(start) {
            Some(found) => {
                self.encoded = found + 1;
                Some(found)
            }
            None => {
                self.encoded = usize::MAX;
                None
            }
        }
    }
}

/// Finds the first ASCII case-insensitive occurrence of `needle` inside `haystack[start..]`,
/// returning its absolute byte offset in `haystack`.
pub(crate) fn find_ascii_ci_from(haystack: &str, start: usize, needle: &[u8]) -> Option<usize> {
    let bytes = haystack.as_bytes();
    if needle.is_empty() || start + needle.len() > bytes.len() {
        return None;
    }
    let first_lo = needle[0].to_ascii_lowercase();
    let first_hi = needle[0].to_ascii_uppercase();
    let end = bytes.len() - needle.len();
    let mut idx = start;
    while idx <= end {
        let b = bytes[idx];
        if (b == first_lo || b == first_hi)
            && bytes[idx..idx + needle.len()].eq_ignore_ascii_case(needle)
        {
            return Some(idx);
        }
        idx += 1;
    }
    None
}

#[derive(Default)]
struct InlineCursors {
    close_u: ForwardPos,
    close_bracket: ForwardPos,
    close_paren: ForwardPos,
    close_tilde: ForwardPos,
    close_gt: ForwardPos,
    close_emph: [ForwardPos; 6],
    no_close_ticks_mask: u64,
    no_close_dollar_before: usize,
}

/// Single-pass linear inline Markdown scanner supporting code spans, inline LaTeX math,
/// images, Pandoc citations, footnote references, links, bold, italic, and strikethrough.
pub fn parse_inlines(text: &str, start_offset: usize) -> Vec<InlineSpan> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut i = start_offset.min(len);
    let mut spans = Vec::new();
    let mut cursors = InlineCursors::default();

    while i < len {
        match bytes[i] {
            b'\\' => {
                i += 1;
                if i < len {
                    i += text[i..].chars().next().map_or(1, char::len_utf8);
                }
            }
            b'`' => {
                let tick_count = bytes[i..].iter().take_while(|&&b| b == b'`').count();
                if let Some(span) = try_parse_code_span(bytes, i, tick_count, &mut cursors) {
                    i = span.raw_range.end;
                    spans.push(span);
                } else {
                    i += tick_count;
                }
            }
            b'$' if bytes.get(i + 1) != Some(&b'$') => {
                if let Some(span) = try_parse_math_span(text, bytes, i, &mut cursors) {
                    i = span.raw_range.end;
                    spans.push(span);
                } else {
                    i += 1;
                }
            }
            b'!' if bytes.get(i + 1) == Some(&b'[') => {
                if let Some((alt_range, url_range, raw_end)) =
                    parse_bracket_paren(text, i + 1, &mut cursors)
                {
                    spans.push(InlineSpan {
                        raw_range: i..raw_end,
                        content_range: alt_range.clone(),
                        kind: InlineKind::Image {
                            alt: text[alt_range].to_owned(),
                            path: text[url_range].to_owned(),
                        },
                    });
                    i = raw_end;
                } else {
                    i += 1;
                }
            }
            b'[' => {
                if let Some(span) = try_parse_bracket_span(text, bytes, i, &mut cursors) {
                    i = span.raw_range.end;
                    spans.push(span);
                } else {
                    i += 1;
                }
            }
            b'~' if bytes.get(i + 1) == Some(&b'~') => {
                let content_start = i + 2;
                let close = cursors
                    .close_tilde
                    .next_from(content_start, |s| text[s..].find("~~").map(|r| s + r));
                if let Some(content_end) = close
                    && content_end > content_start
                {
                    spans.push(InlineSpan {
                        raw_range: i..(content_end + 2),
                        content_range: content_start..content_end,
                        kind: InlineKind::Strikethrough,
                    });
                    i = content_end + 2;
                } else {
                    i += 2;
                }
            }
            b'<' => {
                if let Some(span) = try_parse_underline_span(text, i, &mut cursors)
                    .or_else(|| try_parse_angle_autolink(text, i, &mut cursors))
                {
                    i = span.raw_range.end;
                    spans.push(span);
                } else {
                    i += 1;
                }
            }
            b'h' | b'H' | b'f' | b'F' => {
                if let Some(span) = try_parse_bare_autolink(text, bytes, i) {
                    i = span.raw_range.end;
                    spans.push(span);
                } else {
                    i += 1;
                }
            }
            b'*' | b'_' => {
                let (span, advance) = try_parse_emphasis_span(text, bytes, i, &mut cursors);
                if let Some(span) = span {
                    i = span.raw_range.end;
                    spans.push(span);
                } else {
                    i += advance;
                }
            }
            _ => {
                i += text[i..].chars().next().map_or(1, char::len_utf8);
            }
        }
    }

    spans
}

fn try_parse_underline_span(
    text: &str,
    i: usize,
    cursors: &mut InlineCursors,
) -> Option<InlineSpan> {
    let open = text.get(i..i + 3)?;
    if !open.eq_ignore_ascii_case("<u>") {
        return None;
    }
    let content_start = i + 3;
    let content_end = cursors
        .close_u
        .next_from(content_start, |s| find_ascii_ci_from(text, s, b"</u>"))?;
    if content_end == content_start {
        return None;
    }
    Some(InlineSpan {
        raw_range: i..(content_end + 4),
        content_range: content_start..content_end,
        kind: InlineKind::Underline,
    })
}

fn try_parse_angle_autolink(
    text: &str,
    i: usize,
    cursors: &mut InlineCursors,
) -> Option<InlineSpan> {
    let bytes = text.as_bytes();
    let content_start = i + 1;
    let close_pos = cursors
        .close_gt
        .next_from(content_start, |s| text[s..].find('>').map(|r| s + r))?;
    if close_pos == content_start {
        return None;
    }
    // Scan forward stopping at the first `<` or ASCII whitespace so `"<<<...>"` stays O(N).
    let mut j = content_start;
    while j < close_pos {
        let b = bytes[j];
        if b == b'<' || b.is_ascii_whitespace() {
            return None;
        }
        j += 1;
    }
    let inner = &text[content_start..close_pos];
    let valid_scheme = ["https://", "http://", "file:", "mailto:"].iter().any(|p| {
        inner
            .get(..p.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(p))
            && inner.len() > p.len()
    });
    if !valid_scheme {
        return None;
    }
    Some(InlineSpan {
        raw_range: i..(close_pos + 1),
        content_range: content_start..close_pos,
        kind: InlineKind::Link {
            url: inner.to_owned(),
        },
    })
}

fn try_parse_bare_autolink(text: &str, bytes: &[u8], i: usize) -> Option<InlineSpan> {
    if text[..i]
        .chars()
        .next_back()
        .is_some_and(char::is_alphanumeric)
    {
        return None;
    }
    let rest = &text[i..];
    let prefix_len = ["https://", "http://", "file://"].iter().find_map(|p| {
        rest.get(..p.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(p))
            .then_some(p.len())
    })?;
    let mut end = i + prefix_len;
    while end < bytes.len()
        && !bytes[end].is_ascii_whitespace()
        && !matches!(bytes[end], b'<' | b'>' | b'"' | b'\'')
    {
        end += 1;
    }
    let trimmed_end = trim_bare_url_end(text, i, end);
    if trimmed_end <= i + prefix_len {
        return None;
    }
    Some(InlineSpan {
        raw_range: i..trimmed_end,
        content_range: i..trimmed_end,
        kind: InlineKind::Link {
            url: text[i..trimmed_end].to_owned(),
        },
    })
}

fn trim_bare_url_end(text: &str, start: usize, mut end: usize) -> usize {
    let bytes = text.as_bytes();
    while let Some(&last) = bytes[start..end].last() {
        if matches!(last, b'.' | b',' | b'!' | b'?' | b':' | b';' | b'\'' | b'"') {
            end -= 1;
            continue;
        }
        let unmatched_closer = match last {
            b')' => count_byte(&bytes[start..end], b')') > count_byte(&bytes[start..end], b'('),
            b']' => count_byte(&bytes[start..end], b']') > count_byte(&bytes[start..end], b'['),
            b'}' => count_byte(&bytes[start..end], b'}') > count_byte(&bytes[start..end], b'{'),
            _ => false,
        };
        if unmatched_closer {
            end -= 1;
            continue;
        }
        break;
    }
    end
}

fn count_byte(slice: &[u8], target: u8) -> usize {
    slice.iter().filter(|&&b| b == target).count()
}

fn try_parse_code_span(
    bytes: &[u8],
    i: usize,
    tick_count: usize,
    cursors: &mut InlineCursors,
) -> Option<InlineSpan> {
    if tick_count < 64 && (cursors.no_close_ticks_mask & (1u64 << tick_count)) != 0 {
        return None;
    }
    let content_start = i + tick_count;
    let Some(close_rel) = find_closing_ticks(bytes, content_start, tick_count) else {
        if tick_count < 64 {
            cursors.no_close_ticks_mask |= 1u64 << tick_count;
        }
        return None;
    };
    let content_end = content_start + close_rel;
    Some(InlineSpan {
        raw_range: i..(content_end + tick_count),
        content_range: content_start..content_end,
        kind: InlineKind::Code,
    })
}

fn try_parse_math_span(
    text: &str,
    bytes: &[u8],
    i: usize,
    cursors: &mut InlineCursors,
) -> Option<InlineSpan> {
    let content_start = i + 1;
    if content_start >= bytes.len()
        || bytes[content_start].is_ascii_whitespace()
        || content_start < cursors.no_close_dollar_before
    {
        return None;
    }
    let rel = match find_closing_dollar_or_stop(bytes, content_start) {
        Ok(rel) => rel,
        Err(stop_pos) => {
            cursors.no_close_dollar_before = cursors.no_close_dollar_before.max(stop_pos);
            return None;
        }
    };
    if rel == 0 {
        return None;
    }
    let content_end = content_start + rel;
    Some(InlineSpan {
        raw_range: i..(content_end + 1),
        content_range: content_start..content_end,
        kind: InlineKind::InlineMath {
            tex: text[content_start..content_end].to_owned(),
        },
    })
}

fn try_parse_bracket_span(
    text: &str,
    bytes: &[u8],
    i: usize,
    cursors: &mut InlineCursors,
) -> Option<InlineSpan> {
    // Entity tag: `[[Target]]` or `[[Target|Display]]`
    if bytes.get(i + 1) == Some(&b'[')
        && let Some(tag) = try_parse_entity_tag_at(text, i)
    {
        return Some(InlineSpan {
            raw_range: tag.raw_range,
            content_range: tag.display_range,
            kind: InlineKind::EntityTag {
                target_name: text[tag.target_range].to_owned(),
            },
        });
    }

    // Pandoc citation: `[@key]` / `[@key, p. 42; @b]`
    if bytes.get(i + 1) == Some(&b'@')
        && let Some(content_end) = cursors
            .close_bracket
            .next_from(i + 1, |s| text[s..].find(']').map(|r| s + r))
    {
        let content_start = i + 1;
        if let Some(items) = parse_citation_items(&text[content_start..content_end]) {
            return Some(InlineSpan {
                raw_range: i..(content_end + 1),
                content_range: content_start..content_end,
                kind: InlineKind::Citation { items },
            });
        }
    }

    // Footnote reference: `[^label]` (not followed by `:`)
    if bytes.get(i + 1) == Some(&b'^')
        && let Some(content_end) = cursors
            .close_bracket
            .next_from(i + 2, |s| text[s..].find(']').map(|r| s + r))
    {
        let content_start = i + 2;
        let raw_end = content_end + 1;
        if bytes.get(raw_end) != Some(&b':')
            && content_start < content_end
            && !text[content_start..content_end].contains(char::is_whitespace)
        {
            return Some(InlineSpan {
                raw_range: i..raw_end,
                content_range: content_start..content_end,
                kind: InlineKind::FootnoteRef {
                    label: text[content_start..content_end].to_owned(),
                },
            });
        }
    }

    // Standard Markdown link: `[label](url)`
    let (label_range, url_range, raw_end) = parse_bracket_paren(text, i, cursors)?;
    Some(InlineSpan {
        raw_range: i..raw_end,
        content_range: label_range,
        kind: InlineKind::Link {
            url: text[url_range].to_owned(),
        },
    })
}

fn try_parse_emphasis_span(
    text: &str,
    bytes: &[u8],
    i: usize,
    cursors: &mut InlineCursors,
) -> (Option<InlineSpan>, usize) {
    let delim = bytes[i];
    let run_len = bytes[i..]
        .iter()
        .take_while(|&&b| b == delim)
        .count()
        .min(3);
    let marker = std::str::from_utf8(&bytes[i..i + run_len]).unwrap_or("");
    let content_start = i + run_len;
    let slot = (usize::from(delim == b'_') * 3) + (run_len - 1);
    if content_start < bytes.len()
        && !bytes[content_start].is_ascii_whitespace()
        && let Some(content_end) = cursors.close_emph[slot]
            .next_from(content_start, |s| text[s..].find(marker).map(|r| s + r))
        && content_end > content_start
        && !bytes[content_end - 1].is_ascii_whitespace()
    {
        let kind = match run_len {
            3 => InlineKind::StrongEmphasis,
            2 => InlineKind::Strong,
            _ => InlineKind::Emphasis,
        };
        let span = InlineSpan {
            raw_range: i..(content_end + run_len),
            content_range: content_start..content_end,
            kind,
        };
        return (Some(span), run_len);
    }
    (None, run_len)
}

pub(super) fn find_closing_ticks(bytes: &[u8], start: usize, count: usize) -> Option<usize> {
    let mut j = start;
    while j < bytes.len() {
        if bytes[j] == b'`' {
            let run = bytes[j..].iter().take_while(|&&b| b == b'`').count();
            if run == count {
                return Some(j - start);
            }
            j += run;
        } else {
            j += 1;
        }
    }
    None
}

fn find_closing_dollar_or_stop(bytes: &[u8], start: usize) -> Result<usize, usize> {
    let mut j = start;
    while j < bytes.len() {
        if bytes[j] == b'\\' {
            j += 2;
            continue;
        }
        if bytes[j] == b'\n' {
            return Err(j);
        }
        if bytes[j] == b'$' && !bytes[j - 1].is_ascii_whitespace() {
            return Ok(j - start);
        }
        j += 1;
    }
    Err(bytes.len())
}

/// Scans a Markdown link destination starting at `url_start` (immediately after `](`) and
/// returns the byte offset of the matching closing `)` (never crossing `\n` or `\r`).
///
/// Supports `<...>` angle-bracketed destinations as well as bare destinations with balanced
/// parentheses up to nesting depth 32 and backslash-escaped `(` / `)`.
pub(crate) fn find_link_destination_end(bytes: &[u8], url_start: usize) -> Option<usize> {
    if bytes.get(url_start) == Some(&b'<') {
        let mut j = url_start + 1;
        while j < bytes.len() {
            match bytes[j] {
                b'\n' | b'\r' | b'<' => return None,
                b'>' => return (bytes.get(j + 1) == Some(&b')')).then_some(j + 1),
                _ => j += 1,
            }
        }
        return None;
    }

    let mut j = url_start;
    let mut depth = 0usize;
    while j < bytes.len() {
        match bytes[j] {
            b'\\' if j + 1 < bytes.len() => j += 2,
            b'\n' | b'\r' => return None,
            b'(' => {
                depth += 1;
                if depth > 32 {
                    return None;
                }
                j += 1;
            }
            b')' => {
                if depth == 0 {
                    return Some(j);
                }
                depth -= 1;
                j += 1;
            }
            _ => j += 1,
        }
    }
    None
}

fn parse_bracket_paren(
    text: &str,
    open_bracket: usize,
    cursors: &mut InlineCursors,
) -> Option<(Range<usize>, Range<usize>, usize)> {
    let close_bracket = cursors
        .close_bracket
        .next_from(open_bracket + 1, |s| text[s..].find(']').map(|r| s + r))?;
    if text.as_bytes().get(close_bracket + 1) != Some(&b'(') {
        return None;
    }
    let url_start = close_bracket + 2;
    let first_close = cursors
        .close_paren
        .next_from(url_start, |s| text[s..].find(')').map(|r| s + r))?;
    let url_end = if !text[url_start..first_close].contains(['(', '<', '\\', '\n', '\r']) {
        first_close
    } else {
        find_link_destination_end(text.as_bytes(), url_start)?
    };
    Some((
        (open_bracket + 1)..close_bracket,
        url_start..url_end,
        url_end + 1,
    ))
}

fn parse_citation_items(inner: &str) -> Option<Vec<CitationToken>> {
    let mut items = Vec::new();
    for part in inner.split(';') {
        let p = part.trim();
        let after_at = p.strip_prefix('@')?;
        let (key_part, locator) = match after_at.split_once(',') {
            Some((k, loc)) => {
                let loc = loc.trim();
                (k.trim(), (!loc.is_empty()).then(|| loc.to_owned()))
            }
            None => (after_at.trim(), None),
        };
        if key_part.is_empty() || key_part.contains(|c: char| c.is_whitespace() || c == '[') {
            return None;
        }
        items.push(CitationToken {
            key: key_part.to_owned(),
            locator,
        });
    }
    if items.is_empty() { None } else { Some(items) }
}
