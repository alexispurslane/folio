use super::entity_tags::try_parse_entity_tag_at;
use super::{CitationToken, InlineKind, InlineSpan};
use std::ops::Range;

/// Single-pass linear inline Markdown scanner supporting code spans, inline LaTeX math,
/// images, Pandoc citations, footnote references, links, bold, italic, and strikethrough.
pub fn parse_inlines(text: &str, start_offset: usize) -> Vec<InlineSpan> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut i = start_offset.min(len);
    let mut spans = Vec::new();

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
                if let Some(span) = try_parse_code_span(bytes, i, tick_count) {
                    i = span.raw_range.end;
                    spans.push(span);
                } else {
                    i += tick_count;
                }
            }
            b'$' if bytes.get(i + 1) != Some(&b'$') => {
                if let Some(span) = try_parse_math_span(text, bytes, i) {
                    i = span.raw_range.end;
                    spans.push(span);
                } else {
                    i += 1;
                }
            }
            b'!' if bytes.get(i + 1) == Some(&b'[') => {
                if let Some((alt_range, url_range, raw_end)) = parse_bracket_paren(text, i + 1) {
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
                if let Some(span) = try_parse_bracket_span(text, bytes, i) {
                    i = span.raw_range.end;
                    spans.push(span);
                } else {
                    i += 1;
                }
            }
            b'~' if bytes.get(i + 1) == Some(&b'~') => {
                if let Some(rel) = text[i + 2..].find("~~")
                    && rel > 0
                {
                    let content_start = i + 2;
                    let content_end = content_start + rel;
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
                if let Some(span) =
                    try_parse_underline_span(text, i).or_else(|| try_parse_angle_autolink(text, i))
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
                let (span, advance) = try_parse_emphasis_span(text, bytes, i);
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

fn try_parse_underline_span(text: &str, i: usize) -> Option<InlineSpan> {
    let open = text.get(i..i + 3)?;
    if !open.eq_ignore_ascii_case("<u>") {
        return None;
    }
    let content_start = i + 3;
    let rest = &text[content_start..];
    for j in 0..=rest.len().saturating_sub(4) {
        if rest
            .get(j..j + 4)
            .is_some_and(|s| s.eq_ignore_ascii_case("</u>"))
        {
            if j == 0 {
                return None;
            }
            let content_end = content_start + j;
            return Some(InlineSpan {
                raw_range: i..(content_end + 4),
                content_range: content_start..content_end,
                kind: InlineKind::Underline,
            });
        }
    }
    None
}

fn try_parse_angle_autolink(text: &str, i: usize) -> Option<InlineSpan> {
    let rest = text.get(i + 1..)?;
    let close_rel = rest.find('>')?;
    let inner = &rest[..close_rel];
    if inner.is_empty()
        || inner.contains('<')
        || inner.bytes().any(|b| b.is_ascii_whitespace())
    {
        return None;
    }
    let valid_scheme = ["https://", "http://", "file:", "mailto:"].iter().any(|p| {
        inner
            .get(..p.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(p))
            && inner.len() > p.len()
    });
    if !valid_scheme {
        return None;
    }
    let content_start = i + 1;
    let content_end = content_start + close_rel;
    Some(InlineSpan {
        raw_range: i..(content_end + 1),
        content_range: content_start..content_end,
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

fn try_parse_code_span(bytes: &[u8], i: usize, tick_count: usize) -> Option<InlineSpan> {
    let content_start = i + tick_count;
    let close_rel = find_closing_ticks(bytes, content_start, tick_count)?;
    let content_end = content_start + close_rel;
    Some(InlineSpan {
        raw_range: i..(content_end + tick_count),
        content_range: content_start..content_end,
        kind: InlineKind::Code,
    })
}

fn try_parse_math_span(text: &str, bytes: &[u8], i: usize) -> Option<InlineSpan> {
    let content_start = i + 1;
    if content_start >= bytes.len() || bytes[content_start].is_ascii_whitespace() {
        return None;
    }
    let rel = find_closing_dollar(bytes, content_start)?;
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

fn try_parse_bracket_span(text: &str, bytes: &[u8], i: usize) -> Option<InlineSpan> {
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
        && let Some(close_rel) = text[i + 1..].find(']')
    {
        let content_start = i + 1;
        let content_end = content_start + close_rel;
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
        && let Some(close_rel) = text[i + 2..].find(']')
    {
        let content_start = i + 2;
        let content_end = content_start + close_rel;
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
    let (label_range, url_range, raw_end) = parse_bracket_paren(text, i)?;
    Some(InlineSpan {
        raw_range: i..raw_end,
        content_range: label_range,
        kind: InlineKind::Link {
            url: text[url_range].to_owned(),
        },
    })
}

fn try_parse_emphasis_span(text: &str, bytes: &[u8], i: usize) -> (Option<InlineSpan>, usize) {
    let delim = bytes[i];
    let run_len = bytes[i..]
        .iter()
        .take_while(|&&b| b == delim)
        .count()
        .min(3);
    let marker = std::str::from_utf8(&bytes[i..i + run_len]).unwrap_or("");
    let content_start = i + run_len;
    if content_start < bytes.len()
        && !bytes[content_start].is_ascii_whitespace()
        && let Some(rel) = text[content_start..].find(marker)
        && rel > 0
        && !bytes[content_start + rel - 1].is_ascii_whitespace()
    {
        let content_end = content_start + rel;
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

fn find_closing_dollar(bytes: &[u8], start: usize) -> Option<usize> {
    let mut j = start;
    while j < bytes.len() {
        if bytes[j] == b'\\' {
            j += 2;
            continue;
        }
        if bytes[j] == b'\n' {
            return None;
        }
        if bytes[j] == b'$' && !bytes[j - 1].is_ascii_whitespace() {
            return Some(j - start);
        }
        j += 1;
    }
    None
}

fn parse_bracket_paren(
    text: &str,
    open_bracket: usize,
) -> Option<(Range<usize>, Range<usize>, usize)> {
    let close_bracket = open_bracket + 1 + text[open_bracket + 1..].find(']')?;
    if text.as_bytes().get(close_bracket + 1) != Some(&b'(') {
        return None;
    }
    let url_start = close_bracket + 2;
    let url_end = url_start + text[url_start..].find(')')?;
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
        if key_part.is_empty() || key_part.contains(char::is_whitespace) {
            return None;
        }
        items.push(CitationToken {
            key: key_part.to_owned(),
            locator,
        });
    }
    if items.is_empty() { None } else { Some(items) }
}
