//! CommonMark-compatible block escaping and canonical block normalization helpers.
//!
//! Every valid `BlockData` inside `DocumentBuffer` serializes to externally visible Markdown
//! (standard CommonMark / GFM syntax plus Folio's `<!-- folio:block ... -->` directives for
//! screenplay blocks and empty text spacers) with zero `<!-- folio:raw ... -->` or
//! `<!-- folio:meta ... -->` comments.

use super::block::BlockData;
use super::block_text::BlockText;
use super::markdown_blocks::{
    is_thematic_break, parse_fence_open, parse_gfm_callout_marker, strip_bullet_prefix,
    strip_heading_prefix,
};
use super::script::ScriptElementKind;
use super::transclusion::parse_transclusion_markdown;
use super::video_md::{is_video_path, parse_video_markdown};
use std::borrow::Cow;

fn replace_line_breaks(s: &str, nl_char: char, replace_lf: bool) -> Cow<'_, str> {
    if !s.contains('\r') && (!replace_lf || !s.contains('\n')) {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                let _ = chars.next();
            }
            out.push(nl_char);
        } else if replace_lf && ch == '\n' {
            out.push(nl_char);
        } else {
            out.push(ch);
        }
    }
    Cow::Owned(out)
}

/// Collapses `\r\n`, `\n`, and `\r` to single ASCII spaces for single-line blocks.
pub(crate) fn collapse_line_breaks_to_space(s: &str) -> Cow<'_, str> {
    replace_line_breaks(s, ' ', true)
}

/// Normalizes `\r\n` and bare `\r` line endings to `\n`.
pub(super) fn normalize_crlf_to_lf(s: &str) -> Cow<'_, str> {
    replace_line_breaks(s, '\n', false)
}

/// Canonicalizes a `Code` block language info string: single-line, no backticks, trimmed.
pub(super) fn canonicalize_code_language(lang: &str) -> Cow<'_, str> {
    if lang.trim() == lang
        && !lang.contains('\n')
        && !lang.contains('\r')
        && !lang.contains('`')
    {
        return Cow::Borrowed(lang);
    }
    let single = collapse_line_breaks_to_space(lang);
    let cleaned: String = single.chars().filter(|&c| c != '`').collect();
    Cow::Owned(cleaned.trim().to_owned())
}

/// Returns `true` when `tex` contains any line whose trimmed content is a bare `$$` delimiter.
pub(super) fn latex_has_bare_fence_line(tex: &str) -> bool {
    tex.split('\n').any(|line| line.trim() == "$$")
}

/// Canonicalizes a `Latex` block body (LF-only, bare `$$` lines escaped to `\$\$`) and maps
/// `byte_offset` in the LF-normalized input to the corresponding UTF-8 char boundary in the
/// canonicalized output.
pub(super) fn canonicalize_latex_tex_with_offset(
    tex: &str,
    byte_offset: usize,
) -> (Cow<'_, str>, usize) {
    let lf = normalize_crlf_to_lf(tex);
    let target = super::text_utils::floor_char_boundary(&lf, byte_offset.min(lf.len()));
    if !latex_has_bare_fence_line(&lf) {
        return (lf, target);
    }
    let mut out = String::with_capacity(lf.len() + 8);
    let mut mapped = target;
    let mut line_start = 0usize;
    for (idx, line) in lf.split('\n').enumerate() {
        if idx > 0 {
            out.push('\n');
            line_start += 1;
        }
        let line_end = line_start + line.len();
        if line.trim() == "$$" {
            let dollar_rel = line.find("$$").expect("trimmed == $$ contains $$");
            out.push_str(&line[..dollar_rel]);
            out.push_str(r"\$\$");
            out.push_str(&line[dollar_rel + 2..]);
            let dollar_abs = line_start + dollar_rel;
            if target >= dollar_abs + 2 {
                mapped += 2;
            } else if target == dollar_abs + 1 {
                mapped += 1;
            }
        } else {
            out.push_str(line);
        }
        line_start = line_end;
    }
    let safe = super::text_utils::floor_char_boundary(&out, mapped.min(out.len()));
    (Cow::Owned(out), safe)
}

/// Canonicalizes a `Latex` block body: LF-only line endings, with any bare `$$` line escaped to
/// valid TeX `\$\$` so display math blocks never close prematurely.
pub(super) fn canonicalize_latex_tex(tex: &str) -> Cow<'_, str> {
    canonicalize_latex_tex_with_offset(tex, 0).0
}

/// Returns `true` when emitting `- {body}` would parse back as a CommonMark thematic break
/// (for example `--`, `---`, or `- -`), requiring `+ {body}` instead.
pub(super) fn bullet_looks_like_thematic_break(body: &str) -> bool {
    let mut dashes = 0usize;
    for ch in body.chars() {
        if ch == '-' {
            dashes += 1;
        } else if !ch.is_whitespace() {
            return false;
        }
    }
    dashes >= 2
}

/// Returns the shortest backtick fence length `>= 3` that cannot collide with any leading
/// backtick run inside `code`.
pub(super) fn min_backtick_fence_len(code: &str) -> usize {
    let mut max_run = 0usize;
    for line in code.split('\n') {
        let run = line.trim_start().bytes().take_while(|&b| b == b'`').count();
        if run >= 3 {
            max_run = max_run.max(run);
        }
    }
    (max_run + 1).max(3)
}

fn has_unclosed_html_comment(s: &str) -> bool {
    let mut rest = s;
    while let Some(open) = rest.find("<!--") {
        let after_open = &rest[open + 4..];
        let Some(close) = after_open.find("-->") else {
            return true;
        };
        rest = &after_open[close + 3..];
    }
    false
}

fn starts_with_escaped_html_comment(trimmed: &str) -> bool {
    trimmed.starts_with("<!--")
        && (trimmed.starts_with("<!-- folio:") || has_unclosed_html_comment(trimmed))
}

fn starts_with_text_char_sigil(lead_trimmed: &str) -> bool {
    let trimmed = lead_trimmed.trim_end();
    if trimmed.is_empty() {
        return false;
    }
    trimmed.starts_with('>')
        || trimmed == "$$"
        || (trimmed.starts_with("$$") && trimmed.ends_with("$$") && trimmed.len() >= 4)
        || parse_fence_open(trimmed).is_some()
        || is_thematic_break(trimmed)
        || strip_heading_prefix(lead_trimmed).is_some()
        || strip_bullet_prefix(lead_trimmed).is_some()
        || parse_transclusion_markdown(trimmed).is_some()
        || parse_video_markdown(trimmed).is_some()
        || parse_escaped_image_markdown(trimmed).is_some()
        || starts_with_escaped_html_comment(trimmed)
}

/// Writes `raw` (`BlockData::Text` body) into `out`, applying bijective CommonMark backslash
/// escaping only when `raw` would otherwise parse as a non-paragraph Markdown block or collides
/// with an already-escaped leading sigil.
pub(super) fn write_escaped_text_markdown(raw: &str, out: &mut String) {
    let ws_len = raw.len() - raw.trim_start().len();
    let rest = &raw[ws_len..];
    if rest.is_empty() {
        out.push_str(raw);
        return;
    }

    let bs_count = rest.bytes().take_while(|&b| b == b'\\').count();
    if starts_with_text_char_sigil(&rest[bs_count..]) {
        out.push_str(&raw[..ws_len]);
        out.push('\\');
        out.push_str(rest);
        return;
    }

    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0 {
        let dot_bs = rest[digits..].bytes().take_while(|&b| b == b'\\').count();
        if rest[digits + dot_bs..].starts_with(". ") {
            out.push_str(&raw[..ws_len]);
            out.push_str(&rest[..digits]);
            out.push('\\');
            out.push_str(&rest[digits..]);
            return;
        }
    }

    out.push_str(raw);
}

/// Exact inverse of [`write_escaped_text_markdown`] for single-line or leading paragraph lines.
pub(super) fn unescape_text_markdown(raw: &str) -> Cow<'_, str> {
    let ws_len = raw.len() - raw.trim_start().len();
    let rest = &raw[ws_len..];
    if rest.is_empty() {
        return Cow::Borrowed(raw);
    }

    let bs_count = rest.bytes().take_while(|&b| b == b'\\').count();
    if bs_count >= 1 && starts_with_text_char_sigil(&rest[bs_count..]) {
        let mut out = String::with_capacity(raw.len() - 1);
        out.push_str(&raw[..ws_len]);
        out.push_str(&rest[1..]);
        return Cow::Owned(out);
    }

    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0 {
        let dot_bs = rest[digits..].bytes().take_while(|&b| b == b'\\').count();
        if dot_bs >= 1 && rest[digits + dot_bs..].starts_with(". ") {
            let mut out = String::with_capacity(raw.len() - 1);
            out.push_str(&raw[..ws_len]);
            out.push_str(&rest[..digits]);
            out.push_str(&rest[digits + 1..]);
            return Cow::Owned(out);
        }
    }

    Cow::Borrowed(raw)
}

/// Writes a canonical single-line `Quote` block, escaping a leading `[!NOTE]`..`[!CAUTION]`
/// marker (or pre-escaped `\[!...`) so GFM callout parsing never re-types the quote.
pub(super) fn write_escaped_quote_markdown(raw: &str, out: &mut String) {
    out.push_str("> ");
    let ws_len = raw.len() - raw.trim_start().len();
    let rest = &raw[ws_len..];
    let bs_count = rest.bytes().take_while(|&b| b == b'\\').count();
    if parse_gfm_callout_marker(&rest[bs_count..]).is_some() {
        out.push_str(&raw[..ws_len]);
        out.push('\\');
        out.push_str(rest);
    } else {
        out.push_str(raw);
    }
}

/// Exact inverse of [`write_escaped_quote_markdown`] for blockquote body text.
pub(super) fn unescape_quote_markdown(raw: &str) -> Cow<'_, str> {
    let ws_len = raw.len() - raw.trim_start().len();
    let rest = &raw[ws_len..];
    let bs_count = rest.bytes().take_while(|&b| b == b'\\').count();
    if bs_count >= 1 && parse_gfm_callout_marker(&rest[bs_count..]).is_some() {
        let mut out = String::with_capacity(raw.len() - 1);
        out.push_str(&raw[..ws_len]);
        out.push_str(&rest[1..]);
        return Cow::Owned(out);
    }
    Cow::Borrowed(raw)
}

fn starts_with_folio_directive(lead_trimmed: &str) -> bool {
    let trimmed = lead_trimmed.trim_end();
    trimmed.starts_with("<!--")
        || parse_fence_open(trimmed).is_some()
        || trimmed == "$$"
        || parse_transclusion_markdown(trimmed).is_some()
        || parse_video_markdown(trimmed).is_some()
        || parse_escaped_image_markdown(trimmed).is_some()
}

/// Writes a directive-guarded body line (`Script` or `<!-- folio:block text -->` body), escaping
/// a leading Folio HTML directive with `\` so it stays visibly outside HTML comments.
pub(super) fn write_escaped_directive_body(raw: &str, out: &mut String) {
    let ws_len = raw.len() - raw.trim_start().len();
    let rest = &raw[ws_len..];
    let bs_count = rest.bytes().take_while(|&b| b == b'\\').count();
    if starts_with_folio_directive(&rest[bs_count..]) {
        out.push_str(&raw[..ws_len]);
        out.push('\\');
        out.push_str(rest);
    } else {
        out.push_str(raw);
    }
}

/// Exact inverse of [`write_escaped_directive_body`].
pub(super) fn unescape_directive_body(raw: &str) -> Cow<'_, str> {
    let ws_len = raw.len() - raw.trim_start().len();
    let rest = &raw[ws_len..];
    let bs_count = rest.bytes().take_while(|&b| b == b'\\').count();
    if bs_count >= 1 && starts_with_folio_directive(&rest[bs_count..]) {
        let mut out = String::with_capacity(raw.len() - 1);
        out.push_str(&raw[..ws_len]);
        out.push_str(&rest[1..]);
        return Cow::Owned(out);
    }
    Cow::Borrowed(raw)
}

/// Writes a GFM table cell into `out`, escaping `\` as `\\` and `|` as `\|`.
pub(super) fn write_escaped_table_cell(cell: &str, out: &mut String) {
    let trimmed = cell.trim();
    if !trimmed.contains('\\') && !trimmed.contains('|') {
        out.push_str(trimmed);
        return;
    }
    for ch in trimmed.chars() {
        if ch == '\\' || ch == '|' {
            out.push('\\');
        }
        out.push(ch);
    }
}

/// Splits a GFM table row on unescaped `|` separators and unescapes `\|` and `\\` in each cell.
pub(crate) fn split_escaped_pipe_row(line: &str) -> Vec<String> {
    let mut trimmed = line.trim();
    if let Some(stripped) = trimmed.strip_prefix('|') {
        trimmed = stripped;
    }
    if trimmed.ends_with('|')
        && trailing_backslashes(&trimmed[..trimmed.len() - 1]).is_multiple_of(2)
    {
        trimmed = &trimmed[..trimmed.len() - 1];
    }

    let mut cells = Vec::new();
    let mut start = 0usize;
    let mut chars = trimmed.char_indices();
    while let Some((idx, ch)) = chars.next() {
        if ch == '\\' {
            let _ = chars.next();
            continue;
        }
        if ch == '|' {
            cells.push(unescape_table_cell(trimmed[start..idx].trim()));
            start = idx + 1;
        }
    }
    cells.push(unescape_table_cell(trimmed[start..].trim()));
    cells
}

fn trailing_backslashes(s: &str) -> usize {
    s.bytes().rev().take_while(|&b| b == b'\\').count()
}

fn unescape_backslash_chars(raw: &str, specials: &[char]) -> String {
    if !raw.contains('\\') {
        return raw.to_owned();
    }
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\'
            && let Some(&next) = chars.peek()
            && (next == '\\' || specials.contains(&next))
        {
            let _ = chars.next();
            out.push(next);
            continue;
        }
        out.push(ch);
    }
    out
}

fn unescape_table_cell(raw: &str) -> String {
    unescape_backslash_chars(raw, &['|'])
}

/// Escapes `\`, `[`, and `]` inside CommonMark image alt text `![alt](path)` so bracket nesting
/// stays balanced for CommonMark parsers and local-image rewriters.
pub(super) fn escape_image_alt(alt: &str) -> Cow<'_, str> {
    if !alt.contains(['\\', '[', ']']) {
        return Cow::Borrowed(alt);
    }
    let mut out = String::with_capacity(alt.len() + 4);
    for ch in alt.chars() {
        if matches!(ch, '\\' | '[' | ']') {
            out.push('\\');
        }
        out.push(ch);
    }
    Cow::Owned(out)
}

/// Parses standalone `![alt](path)` Markdown, respecting `\[`, `\]`, and `\\` escapes inside
/// `alt` and balanced parentheses inside `path`, rejecting trailing text or second images.
pub(super) fn parse_escaped_image_markdown(raw: &str) -> Option<(String, String)> {
    let trimmed = raw.trim();
    let rest = trimmed.strip_prefix("![")?;
    let close = find_image_alt_close(rest)?;
    let alt = unescape_backslash_chars(&rest[..close], &['[', ']']);
    let after = &rest[close + 2..];
    let path = parse_image_destination(after)?;
    Some((alt, path.to_owned()))
}

fn find_image_alt_close(rest: &str) -> Option<usize> {
    let mut chars = rest.char_indices();
    while let Some((idx, ch)) = chars.next() {
        if ch == '\\' {
            let _ = chars.next();
            continue;
        }
        if ch == ']' && rest[idx + 1..].starts_with('(') {
            return Some(idx);
        }
    }
    None
}

fn parse_image_destination(after: &str) -> Option<&str> {
    if let Some(inner) = after.strip_prefix('<') {
        let mut chars = inner.char_indices();
        while let Some((idx, ch)) = chars.next() {
            match ch {
                '\\' => {
                    let _ = chars.next();
                }
                '\n' | '\r' | '<' => return None,
                '>' => {
                    let close_end = 1 + idx + 1;
                    return (after.get(close_end..) == Some(")"))
                        .then_some(&after[..close_end]);
                }
                _ => {}
            }
        }
        return None;
    }

    let mut chars = after.char_indices();
    let mut paren_depth = 1usize;
    while let Some((idx, ch)) = chars.next() {
        match ch {
            '\\' => {
                let _ = chars.next();
            }
            '\n' | '\r' => return None,
            '(' => paren_depth += 1,
            ')' => {
                paren_depth -= 1;
                if paren_depth == 0 {
                    return (idx + 1 == after.len()).then_some(&after[..idx]);
                }
            }
            _ => {}
        }
    }
    None
}

fn canonicalize_single_line_block_text(text: &mut BlockText) {
    let cow = text.as_cow();
    if let Cow::Owned(clean) = collapse_line_breaks_to_space(&cow) {
        *text = BlockText::from(clean);
    }
}

fn canonicalize_table_cell(cell: &mut String) {
    let single = collapse_line_breaks_to_space(cell);
    let trimmed = single.trim();
    if trimmed != cell.as_str() {
        *cell = trimmed.to_owned();
    }
}

fn canonicalize_cite_key(cite_key: &mut String) {
    let single = collapse_line_breaks_to_space(cite_key);
    let cleaned = if single.contains("-->") {
        Cow::Owned(single.replace("-->", ""))
    } else {
        single
    };
    let trimmed = cleaned.trim();
    if trimmed != cite_key.as_str() {
        *cite_key = trimmed.to_owned();
    }
}

/// Normalizes `data` into canonical, Markdown-representable form so every valid `DocumentBuffer`
/// satisfies [`check_block_data_invariants`] and round-trips losslessly in visible Markdown.
pub(super) fn canonicalize_block_data(data: &mut BlockData) {
    match data {
        BlockData::Text { text }
        | BlockData::BulletItem { text }
        | BlockData::NumberedItem { text }
        | BlockData::Quote { text }
        | BlockData::Callout { text, .. } => canonicalize_single_line_block_text(text),
        BlockData::BibliographyEntry { cite_key, text } => {
            canonicalize_cite_key(cite_key);
            canonicalize_single_line_block_text(text);
        }
        BlockData::Heading { level, text } => {
            *level = (*level).clamp(1, 6);
            canonicalize_single_line_block_text(text);
        }
        BlockData::Script { kind, text, dual } => {
            if *kind != ScriptElementKind::Character {
                *dual = false;
            }
            canonicalize_single_line_block_text(text);
        }
        BlockData::Code { language, code } => {
            if let Cow::Owned(clean_lang) = canonicalize_code_language(language) {
                *language = clean_lang;
            }
            let cow = code.as_cow();
            if let Cow::Owned(clean_code) = normalize_crlf_to_lf(&cow) {
                *code = BlockText::from(clean_code);
            }
        }
        BlockData::Latex { tex } => {
            let cow = tex.as_cow();
            if let Cow::Owned(clean_tex) = canonicalize_latex_tex(&cow) {
                *tex = BlockText::from(clean_tex);
            }
        }
        BlockData::Table { headers, rows, .. } => {
            if headers.is_empty() {
                headers.push(String::new());
            }
            for cell in headers.iter_mut() {
                canonicalize_table_cell(cell);
            }
            let cols = headers.len();
            for row in rows.iter_mut() {
                row.resize(cols, String::new());
                for cell in row.iter_mut() {
                    canonicalize_table_cell(cell);
                }
            }
        }
        BlockData::Image {
            alt,
            path,
            raw_edit,
        } => {
            if let Cow::Owned(clean_alt) = collapse_line_breaks_to_space(alt) {
                *alt = clean_alt;
            }
            if let Cow::Owned(clean_path) = collapse_line_breaks_to_space(path) {
                *path = clean_path;
            }
            if is_video_path(path) {
                let caption = std::mem::take(alt);
                let video_path = std::mem::take(path);
                let edit = raw_edit.take();
                *data = BlockData::Video {
                    caption,
                    path: video_path,
                    raw_edit: edit,
                };
            }
        }
        BlockData::Video { caption, path, .. } => {
            if let Cow::Owned(clean_cap) = collapse_line_breaks_to_space(caption) {
                *caption = clean_cap;
            }
            if let Cow::Owned(clean_path) = collapse_line_breaks_to_space(path) {
                *path = clean_path;
            }
            if path.trim().is_empty() {
                let text = BlockText::from(std::mem::take(caption));
                *data = BlockData::Text { text };
            }
        }
        BlockData::Transclusion { target } => {
            super::transclusion::canonicalize_transclusion_target(target);
        }
        BlockData::Divider => {}
        BlockData::DocumentMetadata(meta) => {
            super::metadata::canonicalize_document_metadata(meta);
        }
    }
}

fn assert_no_line_breaks(label: &str, s: &str) {
    assert!(
        !s.contains('\n') && !s.contains('\r'),
        "single-line {label} contains a line break: {s:?}"
    );
}

/// Verifies all canonical block invariants enforced on every `BlockData` inside `DocumentBuffer`.
pub(super) fn check_block_data_invariants(data: &BlockData) {
    match data {
        BlockData::Text { text }
        | BlockData::BulletItem { text }
        | BlockData::NumberedItem { text }
        | BlockData::Quote { text }
        | BlockData::Callout { text, .. } => {
            assert_no_line_breaks("block text", &text.as_cow());
        }
        BlockData::BibliographyEntry { cite_key, text } => {
            assert_no_line_breaks("BibliographyEntry cite_key", cite_key);
            assert_eq!(
                cite_key.trim(),
                cite_key.as_str(),
                "untrimmed BibliographyEntry cite_key: {cite_key:?}"
            );
            assert!(
                !cite_key.contains("-->"),
                "BibliographyEntry cite_key must not contain HTML comment close: {cite_key:?}"
            );
            assert_no_line_breaks("BibliographyEntry text", &text.as_cow());
        }
        BlockData::Heading { level, text } => {
            assert!(
                (1..=6).contains(level),
                "Heading level {level} outside canonical 1..=6 range"
            );
            assert_no_line_breaks("Heading text", &text.as_cow());
        }
        BlockData::Script { kind, text, dual } => {
            assert!(
                !*dual || *kind == ScriptElementKind::Character,
                "invalid dual=true on non-Character screenplay block ({kind:?})"
            );
            assert_no_line_breaks("Script text", &text.as_cow());
        }
        BlockData::Code { language, code } => {
            assert!(
                language.trim() == language
                    && !language.contains('\n')
                    && !language.contains('\r')
                    && !language.contains('`'),
                "non-canonical Code language: {language:?}"
            );
            assert!(
                !code.as_cow().contains('\r'),
                "Code block contains raw CR line ending"
            );
        }
        BlockData::Latex { tex } => {
            let cow = tex.as_cow();
            assert!(!cow.contains('\r'), "Latex block contains raw CR line ending");
            assert!(
                !latex_has_bare_fence_line(&cow),
                "Latex block contains bare $$ delimiter line"
            );
        }
        BlockData::Table { headers, rows, .. } => {
            assert!(!headers.is_empty(), "Table must have at least one header column");
            let cols = headers.len();
            for cell in headers {
                assert_no_line_breaks("Table header", cell);
                assert_eq!(cell.trim(), cell.as_str(), "untrimmed Table header: {cell:?}");
            }
            for row in rows {
                assert_eq!(
                    row.len(),
                    cols,
                    "Table row width {} != header count {cols}",
                    row.len()
                );
                for cell in row {
                    assert_no_line_breaks("Table cell", cell);
                    assert_eq!(cell.trim(), cell.as_str(), "untrimmed Table cell: {cell:?}");
                }
            }
        }
        BlockData::Image { alt, path, .. } => {
            assert_no_line_breaks("Image alt", alt);
            assert_no_line_breaks("Image path", path);
            assert!(
                !is_video_path(path),
                "Image block must not hold video path {path:?}"
            );
        }
        BlockData::Video { caption, path, .. } => {
            assert_no_line_breaks("Video caption", caption);
            assert_no_line_breaks("Video path", path);
            assert!(
                !path.trim().is_empty(),
                "Video block must hold a non-empty source path"
            );
        }
        BlockData::Transclusion { target } => {
            assert_no_line_breaks("Transclusion target", target);
            assert_eq!(
                target.trim(),
                target.as_str(),
                "untrimmed Transclusion target: {target:?}"
            );
            assert!(
                !target.contains("]]"),
                "Transclusion target must not contain closing `]]`: {target:?}"
            );
        }
        BlockData::Divider => {}
        BlockData::DocumentMetadata(meta) => {
            super::metadata::check_document_metadata_invariants(meta);
        }
    }
}
