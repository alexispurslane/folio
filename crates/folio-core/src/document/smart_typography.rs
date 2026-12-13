//! Contextual smart single/double quotes and en-dash/em-dash conversion for live typing.

use crate::BlockData;

const LEFT_SINGLE_QUOTE: &str = "\u{2018}";
const RIGHT_SINGLE_QUOTE: &str = "\u{2019}";
const LEFT_DOUBLE_QUOTE: &str = "\u{201c}";
const RIGHT_DOUBLE_QUOTE: &str = "\u{201d}";
const EN_DASH: &str = "\u{2013}";
const EM_DASH: &str = "\u{2014}";

/// Automatic replacement applied to a single typed ASCII punctuation character.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SmartReplacement {
    /// Number of bytes immediately before the insertion offset to replace alongside the typed char.
    pub replace_back_bytes: usize,
    /// Typographic UTF-8 string to insert in place of the replaced range plus typed char.
    pub replacement: &'static str,
    /// Straight ASCII text restored when pressing Backspace immediately after the conversion.
    pub revert_to: &'static str,
}

/// Computes an optional smart quote or en/em dash replacement for one live-typed character.
///
/// Skips non-prose blocks (`Code`, `Latex`, `DocumentMetadata`, `Divider`, `Image`, `Video`,
/// `BibliographyEntry`) and protected inline Markdown syntax spans (inline code backticks,
/// inline math `$...$`, link URLs `](...)`, citation brackets `[@...]`, `<...>` autolinks,
/// and backslash-escaped punctuation).
pub fn compute_smart_typography(
    block_data: &BlockData,
    prefix_before_caret: &str,
    typed: &str,
) -> Option<SmartReplacement> {
    if !block_supports_smart_typography(block_data) {
        return None;
    }
    if !matches!(typed, "'" | "\"" | "-") {
        return None;
    }
    if in_protected_inline_span(prefix_before_caret) {
        return None;
    }

    match typed {
        "'" => {
            let replacement = if should_open_quote(prefix_before_caret) {
                LEFT_SINGLE_QUOTE
            } else {
                RIGHT_SINGLE_QUOTE
            };
            Some(SmartReplacement {
                replace_back_bytes: 0,
                replacement,
                revert_to: "'",
            })
        }
        "\"" => {
            let replacement = if should_open_quote(prefix_before_caret) {
                LEFT_DOUBLE_QUOTE
            } else {
                RIGHT_DOUBLE_QUOTE
            };
            Some(SmartReplacement {
                replace_back_bytes: 0,
                replacement,
                revert_to: "\"",
            })
        }
        "-" => compute_smart_dash(prefix_before_caret),
        _ => None,
    }
}

fn block_supports_smart_typography(data: &BlockData) -> bool {
    matches!(
        data,
        BlockData::Text { .. }
            | BlockData::Heading { .. }
            | BlockData::Quote { .. }
            | BlockData::BulletItem { .. }
            | BlockData::NumberedItem { .. }
            | BlockData::Table { .. }
            | BlockData::Script { .. }
    )
}

fn compute_smart_dash(prefix: &str) -> Option<SmartReplacement> {
    if prefix.ends_with(EN_DASH) {
        return Some(SmartReplacement {
            replace_back_bytes: EN_DASH.len(),
            replacement: EM_DASH,
            revert_to: "---",
        });
    }
    if prefix.ends_with('-') && !prefix.ends_with("--") {
        return Some(SmartReplacement {
            replace_back_bytes: 1,
            replacement: EN_DASH,
            revert_to: "--",
        });
    }
    None
}

fn is_quote_opening_prev(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(
            ch,
            '(' | '['
                | '{'
                | '<'
                | '\u{00ab}'
                | '\u{2039}'
                | '-'
                | '\u{2013}'
                | '\u{2014}'
                | '/'
                | '\u{2018}'
                | '\u{201c}'
        )
}

fn should_open_quote(prefix: &str) -> bool {
    let trimmed_emph = prefix.trim_end_matches(['*', '_', '~']);
    let effective = if trimmed_emph.len() < prefix.len()
        && trimmed_emph
            .chars()
            .next_back()
            .is_none_or(is_quote_opening_prev)
    {
        trimmed_emph
    } else {
        prefix
    };
    effective
        .chars()
        .next_back()
        .is_none_or(is_quote_opening_prev)
}

fn has_odd_trailing_backslashes(s: &str) -> bool {
    let count = s.bytes().rev().take_while(|&b| b == b'\\').count();
    count % 2 == 1
}

fn in_open_code_or_math_span(prefix: &str) -> bool {
    let bytes = prefix.as_bytes();
    let mut i = 0usize;
    let mut code_ticks: usize = 0;
    let mut in_math = false;

    while i < bytes.len() {
        let b = bytes[i];
        if code_ticks == 0 && b == b'\\' {
            i = (i + 2).min(bytes.len());
            continue;
        }
        if b == b'`' {
            let start = i;
            while i < bytes.len() && bytes[i] == b'`' {
                i += 1;
            }
            let run = i - start;
            if code_ticks == 0 {
                code_ticks = run;
            } else if run == code_ticks {
                code_ticks = 0;
            }
            continue;
        }
        if code_ticks == 0 && b == b'$' {
            in_math = !in_math;
        }
        i += 1;
    }

    code_ticks > 0 || in_math
}

/// Returns `true` when `prefix` ends inside an unclosed `[@citation` bracket or Markdown
/// link destination `[label](url`.
pub fn in_citation_or_link_url(prefix: &str) -> bool {
    let line = prefix.rsplit('\n').next().unwrap_or(prefix);
    if let Some(open_bracket) = line.rfind('[')
        && !line[open_bracket + 1..].contains(']')
        && line[open_bracket..].starts_with("[@")
    {
        return true;
    }
    if let Some(open_paren) = line.rfind('(')
        && !line[open_paren + 1..].contains(')')
        && open_paren > 0
        && line.as_bytes()[open_paren - 1] == b']'
        && let Some(label_open) = line[..open_paren - 1].rfind('[')
        && !line[label_open + 1..open_paren - 1].contains(']')
    {
        return true;
    }
    false
}

fn in_open_autolink(prefix: &str) -> bool {
    let line = prefix.rsplit('\n').next().unwrap_or(prefix);
    if let Some(open_angle) = line.rfind('<') {
        let tail = &line[open_angle + 1..];
        return !tail.is_empty() && !tail.contains('>') && !tail.chars().any(char::is_whitespace);
    }
    false
}

fn in_protected_inline_span(prefix: &str) -> bool {
    has_odd_trailing_backslashes(prefix)
        || in_open_code_or_math_span(prefix)
        || in_citation_or_link_url(prefix)
        || in_open_autolink(prefix)
}
