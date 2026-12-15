//! Stateless Fountain (`.fountain`) screenplay importer and exporter.

use crate::document::{
    AnnotatedBlock, BlockComment, BlockData, BlockFlags, DocumentBuffer, DocumentMetadata,
    ScriptElementKind,
};
use crate::markdown::strip_entity_tags_to_display;

const TITLE_PAGE_KEYS: &[&str] = &[
    "title",
    "subtitle",
    "credit",
    "author",
    "authors",
    "draft",
    "draft date",
    "date",
    "contact",
    "source",
    "copyright",
    "notes",
];

const FOUNTAIN_SCENE_PREFIXES: &[&str] = &[
    "INT./EXT.",
    "EXT./INT.",
    "INT/EXT.",
    "EXT/INT.",
    "INT./EXT ",
    "EXT./INT ",
    "INT/EXT ",
    "EXT/INT ",
    "I/E.",
    "I/E ",
    "INT.",
    "EXT.",
    "EST.",
    "INT ",
    "EXT ",
    "EST ",
];

/// Imports a Fountain (`.fountain`) screenplay string into a typed [`DocumentBuffer`].
pub fn import_fountain(input: &str) -> DocumentBuffer {
    let clean = input.strip_prefix('\u{feff}').unwrap_or(input);
    let normalized = clean.replace("\r\n", "\n").replace('\r', "\n");
    let (title_page, body) = parse_title_page(&normalized);

    let segments = split_boneyard_segments(body);
    let mut blocks: Vec<AnnotatedBlock> = Vec::new();
    let mut pending_comments: Vec<BlockComment> = Vec::new();

    for (is_omitted, segment) in segments {
        parse_fountain_segment(segment, is_omitted, &mut blocks, &mut pending_comments);
    }

    if !pending_comments.is_empty() {
        let mut fallback = AnnotatedBlock::plain(BlockData::script(ScriptElementKind::Action, ""));
        for c in pending_comments {
            fallback.annotations.push_comment(c);
        }
        blocks.push(fallback);
    }

    if let Some(meta) = title_page {
        blocks.insert(0, AnnotatedBlock::plain(BlockData::document_metadata(meta)));
    }

    DocumentBuffer::from_annotated_blocks(blocks)
}

struct FountainExportItem {
    block_idx: usize,
    omitted: bool,
    extra_comments: Vec<BlockComment>,
}

/// Exports a [`DocumentBuffer`] to a clean Fountain (`.fountain`) screenplay string.
pub fn export_fountain(doc: &DocumentBuffer) -> String {
    let mut out = String::new();
    if let Some(meta) = doc.document_metadata().filter(|m| !m.is_empty()) {
        let before_len = out.len();
        write_title_page(meta, &mut out);
        if out.len() > before_len {
            out.push('\n');
        }
    }

    let (items, orphan_comments) = collect_fountain_export_items(doc);
    if items.is_empty() {
        write_orphan_fountain_comments(&orphan_comments, &mut out);
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        return out;
    }

    let total = items.len();
    let mut pos = 0usize;
    let mut wrote_any = false;

    while pos < total {
        let is_omitted = items[pos].omitted;
        let start = pos;
        while pos < total && items[pos].omitted == is_omitted {
            pos += 1;
        }
        if wrote_any {
            out.push_str("\n\n");
        }
        if is_omitted {
            out.push_str("/*\n");
            write_block_slice(doc, &items[start..pos], &mut out);
            out.push_str("\n*/");
        } else {
            write_block_slice(doc, &items[start..pos], &mut out);
        }
        wrote_any = true;
    }

    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

fn collect_fountain_export_items(
    doc: &DocumentBuffer,
) -> (Vec<FountainExportItem>, Vec<BlockComment>) {
    let mut items: Vec<FountainExportItem> = Vec::new();
    let mut pending: Vec<BlockComment> = Vec::new();

    for i in 0..doc.block_count() {
        let b = doc.block(i);
        if matches!(b.data, BlockData::DocumentMetadata(_)) {
            continue;
        }
        let raw = b.data.editable_text();
        let stripped = strip_entity_tags_to_display(&raw);
        let eff = if b.data.script_kind() == Some(ScriptElementKind::Character) {
            stripped.trim().trim_end_matches('^').trim()
        } else {
            stripped.trim()
        };
        let has_text = !eff.is_empty();
        if has_text {
            items.push(FountainExportItem {
                block_idx: i,
                omitted: doc.block_flags_at(i).contains(BlockFlags::OMITTED),
                extra_comments: std::mem::take(&mut pending),
            });
            continue;
        }
        for c in doc.block_annotations_at(i).comments() {
            if !(c.flags.contains(BlockFlags::SYNOPSIS) || c.flags.contains(BlockFlags::CRITIQUE))
                || c.text.to_string().trim().is_empty()
            {
                continue;
            }
            if let Some(last) = items.last_mut() {
                last.extra_comments.push(c.clone());
            } else {
                pending.push(c.clone());
            }
        }
    }

    (items, pending)
}

fn write_orphan_fountain_comments(comments: &[BlockComment], out: &mut String) {
    let mut wrote = false;
    for c in comments {
        let text = c.text.to_string();
        let trimmed = text.trim();
        if trimmed.is_empty() {
            continue;
        }
        let safe = sanitize_fountain_delimiters(trimmed);
        if c.flags.contains(BlockFlags::SYNOPSIS) {
            if wrote {
                out.push('\n');
            }
            out.push_str("= ");
            out.push_str(&collapse_newlines(&safe));
            wrote = true;
        } else if c.flags.contains(BlockFlags::CRITIQUE) {
            if wrote {
                out.push_str("\n\n");
            }
            out.push_str("[[");
            out.push_str(&safe);
            out.push_str("]]");
            wrote = true;
        }
    }
}

fn write_title_page(meta: &DocumentMetadata, out: &mut String) {
    let contact = meta.effective_contact();
    let entries = [
        ("Title", meta.title.trim()),
        ("Subtitle", meta.subtitle.trim()),
        ("Credit", meta.credit.trim()),
        ("Author", meta.author.trim()),
        ("Draft", meta.draft.trim()),
        ("Draft date", meta.date.trim()),
        ("Contact", contact.as_deref().unwrap_or("").trim()),
    ];
    for (key, value) in entries {
        if value.is_empty() {
            continue;
        }
        if value.contains('\n') {
            out.push_str(key);
            out.push_str(":\n");
            for line in value.split('\n') {
                out.push_str("   ");
                out.push_str(line);
                out.push('\n');
            }
        } else {
            out.push_str(key);
            out.push_str(": ");
            out.push_str(value);
            out.push('\n');
        }
    }
}

struct ScriptWriteCtx<'a> {
    next_data: Option<&'a BlockData>,
    in_dialogue_turn: bool,
    has_trailing_ann: bool,
}

fn write_block_slice(doc: &DocumentBuffer, items: &[FountainExportItem], out: &mut String) {
    let mut in_dialogue_turn = false;
    for (pos, item) in items.iter().enumerate() {
        let idx = item.block_idx;
        let cur = &doc.block(idx).data;
        if pos > 0 {
            let prev_item = &items[pos - 1];
            let prev = &doc.block(prev_item.block_idx).data;
            let prev_has_trailing_ann = has_trailing_fountain_annotations(doc, prev_item);
            if !prev_has_trailing_ann && in_dialogue_turn && is_adjacent_dialogue_pair(prev, cur) {
                out.push('\n');
            } else {
                out.push_str("\n\n");
                in_dialogue_turn = false;
            }
        }
        if cur.script_kind() == Some(ScriptElementKind::Character) {
            in_dialogue_turn = true;
        }
        let ctx = ScriptWriteCtx {
            next_data: items.get(pos + 1).map(|ni| &doc.block(ni.block_idx).data),
            in_dialogue_turn,
            has_trailing_ann: has_trailing_fountain_annotations(doc, item),
        };
        write_single_block(doc, item, &ctx, out);
    }
}

fn item_comments<'a>(
    doc: &'a DocumentBuffer,
    item: &'a FountainExportItem,
) -> impl Iterator<Item = &'a BlockComment> {
    item.extra_comments
        .iter()
        .chain(doc.block_annotations_at(item.block_idx).comments().iter())
}

fn has_trailing_fountain_annotations(doc: &DocumentBuffer, item: &FountainExportItem) -> bool {
    item_comments(doc, item).any(|c| {
        if c.flags.contains(BlockFlags::SYNOPSIS) {
            !c.text.to_string().trim().is_empty()
        } else if c.flags.contains(BlockFlags::CRITIQUE) {
            c.text.to_string().trim().contains('\n')
        } else {
            false
        }
    })
}

fn is_adjacent_dialogue_pair(prev: &BlockData, cur: &BlockData) -> bool {
    if dialogue_breaks_turn(cur) {
        return false;
    }
    matches!(
        (prev.script_kind(), cur.script_kind()),
        (
            Some(ScriptElementKind::Character),
            Some(ScriptElementKind::Parenthetical | ScriptElementKind::Dialogue)
        ) | (
            Some(ScriptElementKind::Parenthetical),
            Some(ScriptElementKind::Dialogue | ScriptElementKind::Parenthetical)
        ) | (
            Some(ScriptElementKind::Dialogue),
            Some(ScriptElementKind::Parenthetical)
        )
    )
}

fn dialogue_breaks_turn(data: &BlockData) -> bool {
    let BlockData::Script {
        kind: ScriptElementKind::Dialogue,
        text,
        ..
    } = data
    else {
        return false;
    };
    let raw = text.as_cow();
    let stripped = strip_entity_tags_to_display(&raw);
    let single = collapse_newlines(&stripped);
    let converted = convert_html_underline_to_fountain(&single);
    let safe = sanitize_fountain_delimiters(converted.trim());
    is_directive_line(safe.as_ref())
}

fn write_single_block(
    doc: &DocumentBuffer,
    item: &FountainExportItem,
    ctx: &ScriptWriteCtx<'_>,
    out: &mut String,
) {
    let block = doc.block(item.block_idx);
    let comments: Vec<&BlockComment> = item_comments(doc, item).collect();
    match &block.data {
        BlockData::Heading { level, text } => {
            for _ in 0..(*level).clamp(1, 6) {
                out.push('#');
            }
            out.push(' ');
            let raw = text.as_cow();
            let clean = strip_entity_tags_to_display(&raw);
            let single = collapse_newlines(&clean);
            let converted = convert_html_underline_to_fountain(&single);
            let safe = sanitize_fountain_delimiters(converted.trim());
            out.push_str(&safe);
        }
        BlockData::Script { .. } => {
            write_script_element(&block.data, &comments, ctx, out);
        }
        other => {
            let raw = other.editable_text();
            let clean = strip_entity_tags_to_display(&raw);
            let mut wrote_line = false;
            for raw_line in clean.split('\n') {
                let trimmed = raw_line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let converted = convert_html_underline_to_fountain(trimmed);
                let safe = sanitize_fountain_delimiters(&converted);
                if wrote_line {
                    out.push_str("\n\n");
                }
                if action_needs_force(&safe) {
                    out.push('!');
                }
                out.push_str(&safe);
                wrote_line = true;
            }
        }
    }

    let is_char = block.data.script_kind() == Some(ScriptElementKind::Character);
    write_block_annotations(&comments, is_char, out);
}

fn write_block_annotations(comments: &[&BlockComment], is_char: bool, out: &mut String) {
    if !is_char {
        write_inline_critique_notes(comments, out);
    }
    for c in comments {
        if !c.flags.contains(BlockFlags::SYNOPSIS) {
            continue;
        }
        let text = c.text.to_string();
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            let single = collapse_newlines(trimmed);
            let safe = sanitize_fountain_delimiters(&single);
            out.push_str("\n= ");
            out.push_str(&safe);
        }
    }
    for c in comments {
        if !c.flags.contains(BlockFlags::CRITIQUE) {
            continue;
        }
        let text = c.text.to_string();
        let trimmed = text.trim();
        if !trimmed.is_empty() && trimmed.contains('\n') {
            let safe = sanitize_fountain_delimiters(trimmed);
            out.push_str("\n\n[[");
            out.push_str(&safe);
            out.push_str("]]");
        }
    }
}

fn write_inline_critique_notes(comments: &[&BlockComment], out: &mut String) {
    for c in comments {
        if !c.flags.contains(BlockFlags::CRITIQUE) {
            continue;
        }
        let text = c.text.to_string();
        let trimmed = text.trim();
        if trimmed.is_empty() || trimmed.contains('\n') {
            continue;
        }
        let safe = sanitize_fountain_delimiters(trimmed);
        out.push_str(" [[");
        out.push_str(&safe);
        out.push_str("]]");
    }
}

fn write_script_element(
    data: &BlockData,
    comments: &[&BlockComment],
    ctx: &ScriptWriteCtx<'_>,
    out: &mut String,
) {
    let BlockData::Script { kind, text, dual } = data else {
        return;
    };
    let raw_text = text.as_cow();
    let stripped = strip_entity_tags_to_display(&raw_text);
    let single = collapse_newlines(&stripped);
    let converted = convert_html_underline_to_fountain(&single);
    let sanitized = sanitize_fountain_delimiters(converted.trim());
    let text = sanitized.as_ref();
    match kind {
        ScriptElementKind::SceneHeading => {
            if !is_fountain_scene_heading(text) {
                out.push('.');
                if text.starts_with('.') {
                    out.push(' ');
                }
            }
            out.push_str(text);
        }
        ScriptElementKind::Action | ScriptElementKind::Shot => {
            if action_needs_force(text) {
                out.push('!');
            }
            out.push_str(text);
        }
        ScriptElementKind::Character => {
            let text = text.trim_end_matches('^').trim_end();
            let followed_by_speech = !ctx.has_trailing_ann
                && ctx.next_data.is_some_and(|n| {
                    !dialogue_breaks_turn(n)
                        && matches!(
                            n.script_kind(),
                            Some(ScriptElementKind::Dialogue | ScriptElementKind::Parenthetical)
                        )
                });
            if !is_natural_character_name(text) || !followed_by_speech {
                out.push('@');
            }
            out.push_str(text);
            for c in comments {
                if c.flags.contains(BlockFlags::CRITIQUE) {
                    let note = c.text.to_string();
                    let trimmed = note.trim();
                    if !trimmed.is_empty() && !trimmed.contains('\n') {
                        let safe = sanitize_fountain_delimiters(trimmed);
                        out.push_str(" [[");
                        out.push_str(&safe);
                        out.push_str("]]");
                    }
                }
            }
            if *dual {
                out.push_str(" ^");
            }
        }
        ScriptElementKind::Parenthetical => {
            if text.starts_with('(') && text.ends_with(')') {
                out.push_str(text);
            } else {
                out.push('(');
                out.push_str(text);
                out.push(')');
            }
        }
        ScriptElementKind::Dialogue => {
            if !ctx.in_dialogue_turn && action_needs_force(text) {
                out.push('!');
            }
            out.push_str(text);
        }
        ScriptElementKind::Transition => {
            if is_natural_transition(text) {
                out.push_str(text);
            } else if text.ends_with('<') {
                if action_needs_force(text) {
                    out.push('!');
                }
                out.push_str(text);
            } else {
                out.push_str("> ");
                out.push_str(text);
            }
        }
    }
}

fn collapse_newlines(input: &str) -> std::borrow::Cow<'_, str> {
    if !input.contains('\n') && !input.contains('\r') {
        return std::borrow::Cow::Borrowed(input);
    }
    let mut out = String::with_capacity(input.len());
    let mut prev_nl = false;
    for ch in input.chars() {
        if ch == '\n' || ch == '\r' {
            if !prev_nl {
                out.push(' ');
            }
            prev_nl = true;
        } else {
            out.push(ch);
            prev_nl = false;
        }
    }
    std::borrow::Cow::Owned(out)
}

fn sanitize_fountain_delimiters(input: &str) -> std::borrow::Cow<'_, str> {
    if !input.contains("/*")
        && !input.contains("*/")
        && !input.contains("[[")
        && !input.contains("]]")
    {
        return std::borrow::Cow::Borrowed(input);
    }
    let mut out = String::with_capacity(input.len() + 8);
    let mut prev: Option<char> = None;
    for ch in input.chars() {
        let collides = matches!(
            (prev, ch),
            (Some('/'), '*') | (Some('*'), '/') | (Some('['), '[') | (Some(']'), ']')
        );
        if collides {
            out.push(' ');
        }
        out.push(ch);
        prev = Some(ch);
    }
    std::borrow::Cow::Owned(out)
}

fn convert_html_underline_to_fountain(input: &str) -> std::borrow::Cow<'_, str> {
    use crate::markdown::inlines::{ForwardPos, find_ascii_ci_from};

    if !input.contains('<') {
        return std::borrow::Cow::Borrowed(input);
    }
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    let mut changed = false;
    let mut close_u = ForwardPos::default();
    let mut next_under = ForwardPos::default();
    let mut next_lt = ForwardPos::default();
    let mut next_gt = ForwardPos::default();

    while i < input.len() {
        let rest = &input[i..];
        if rest.len() >= 7
            && rest.as_bytes()[..3].eq_ignore_ascii_case(b"<u>")
            && let Some(end) = close_u.next_from(i + 3, |s| find_ascii_ci_from(input, s, b"</u>"))
        {
            let start = i + 3;
            let blocked = end == start
                || next_under
                    .next_from(start, |s| input[s..].find('_').map(|r| s + r))
                    .is_some_and(|p| p < end)
                || next_lt
                    .next_from(start, |s| input[s..].find('<').map(|r| s + r))
                    .is_some_and(|p| p < end)
                || next_gt
                    .next_from(start, |s| input[s..].find('>').map(|r| s + r))
                    .is_some_and(|p| p < end);
            if !blocked {
                out.push('_');
                out.push_str(&input[start..end]);
                out.push('_');
                i = end + 4;
                changed = true;
                continue;
            }
        }
        let ch = rest.chars().next().expect("non-empty slice");
        out.push(ch);
        i += ch.len_utf8();
    }
    if changed {
        std::borrow::Cow::Owned(out)
    } else {
        std::borrow::Cow::Borrowed(input)
    }
}

fn parse_title_page(input: &str) -> (Option<DocumentMetadata>, &str) {
    let mut lines = input.split('\n').peekable();
    let Some(&first) = lines.peek() else {
        return (None, input);
    };
    if split_title_kv(first).is_none() {
        return (None, input);
    }

    let mut entries: Vec<(String, String)> = Vec::new();
    let mut has_known_key = false;
    let mut offset = 0usize;

    for raw_line in input.split('\n') {
        let advance = raw_line.len() + usize::from(offset + raw_line.len() < input.len());
        if raw_line.trim().is_empty() {
            offset += advance;
            break;
        }
        if let Some((key, value)) = split_title_kv(raw_line) {
            if TITLE_PAGE_KEYS.contains(&key.as_str()) {
                has_known_key = true;
            }
            entries.push((key, value.trim().to_owned()));
        } else if (raw_line.starts_with("   ") || raw_line.starts_with('\t'))
            && let Some((_, last_val)) = entries.last_mut()
        {
            let trimmed = raw_line.trim();
            if !trimmed.is_empty() {
                if !last_val.is_empty() {
                    last_val.push('\n');
                }
                last_val.push_str(trimmed);
            }
        } else {
            return (None, input);
        }
        offset += advance;
    }

    if !has_known_key {
        return (None, input);
    }

    let mut meta = DocumentMetadata::default();
    for (key, value) in entries {
        apply_title_field(&mut meta, &key, &value);
    }

    let rest = &input[offset.min(input.len())..];
    if meta.is_empty() {
        (None, rest)
    } else {
        (Some(meta), rest)
    }
}

fn split_title_kv(line: &str) -> Option<(String, &str)> {
    if line.starts_with(char::is_whitespace) {
        return None;
    }
    let colon = line.find(':')?;
    let raw_key = line[..colon].trim();
    if raw_key.is_empty()
        || !raw_key.bytes().any(|b| b.is_ascii_alphanumeric())
        || !raw_key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b' ' | b'_' | b'-'))
    {
        return None;
    }
    let key = raw_key
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    Some((key, &line[colon + 1..]))
}

fn apply_title_field(meta: &mut DocumentMetadata, key: &str, val: &str) {
    if val.is_empty() {
        return;
    }
    match key {
        "title" => meta.title = val.to_owned(),
        "subtitle" => meta.subtitle = val.to_owned(),
        "credit" => meta.credit = val.to_owned(),
        "author" | "authors" => meta.author = val.to_owned(),
        "affiliation" | "institute" => meta.affiliation = val.to_owned(),
        "email" => meta.email = val.to_owned(),
        "orcid" => meta.orcid = val.to_owned(),
        "website" | "url" => meta.website = val.to_owned(),
        "draft" => meta.draft = val.to_owned(),
        "draft date" | "draft_date" | "draft-date" | "date" => meta.date = val.to_owned(),
        "contact" => meta.contact = val.to_owned(),
        "notes" | "abstract" => meta.abstract_text = val.to_owned(),
        "keywords" => meta.keywords = val.to_owned(),
        other => {
            let yaml_key = other.replace(' ', "_");
            if let Some(entry) = crate::document::format_extra_yaml_entry(&yaml_key, val) {
                meta.extra_yaml.push(entry);
            }
        }
    }
}

fn split_boneyard_segments(body: &str) -> Vec<(bool, &str)> {
    let mut segments = Vec::new();
    let mut cursor = 0usize;
    while cursor < body.len() {
        let rest = &body[cursor..];
        let Some(open_rel) = rest.find("/*") else {
            segments.push((false, rest));
            break;
        };
        if open_rel > 0 {
            segments.push((false, &rest[..open_rel]));
        }
        let inner_start = cursor + open_rel + 2;
        if let Some(close_rel) = body[inner_start..].find("*/") {
            segments.push((true, &body[inner_start..inner_start + close_rel]));
            cursor = inner_start + close_rel + 2;
        } else {
            segments.push((true, &body[inner_start..]));
            break;
        }
    }
    segments
}

fn attach_comment(
    blocks: &mut [AnnotatedBlock],
    pending: &mut Vec<BlockComment>,
    comment: BlockComment,
) {
    if let Some(last) = blocks.last_mut() {
        last.annotations.push_comment(comment);
    } else {
        pending.push(comment);
    }
}

fn push_parsed_block(
    blocks: &mut Vec<AnnotatedBlock>,
    pending: &mut Vec<BlockComment>,
    mut data: BlockData,
    inline_notes: Vec<String>,
    is_omitted: bool,
) {
    convert_block_fountain_underlines(&mut data);
    let mut block = AnnotatedBlock::plain(data);
    for c in pending.drain(..) {
        block.annotations.push_comment(c);
    }
    for note in inline_notes {
        if !note.is_empty() {
            block
                .annotations
                .push_comment(BlockComment::new(BlockFlags::CRITIQUE, note));
        }
    }
    if is_omitted {
        block.annotations.set_flag(BlockFlags::OMITTED);
    }
    blocks.push(block);
}

fn parse_fountain_segment(
    segment: &str,
    is_omitted: bool,
    blocks: &mut Vec<AnnotatedBlock>,
    pending: &mut Vec<BlockComment>,
) {
    let lines: Vec<&str> = segment.split('\n').collect();
    let mut i = 0usize;
    let mut next_note_close = crate::markdown::inlines::ForwardPos::default();

    while i < lines.len() {
        let trimmed = lines[i].trim();
        if trimmed.is_empty() || is_page_break(trimmed) {
            i += 1;
            continue;
        }
        if let Some(note_end) =
            try_consume_standalone_note(&lines, i, &mut next_note_close, blocks, pending)
        {
            i = note_end;
            continue;
        }
        if let Some(synopsis) = trimmed.strip_prefix('=') {
            let body = synopsis.trim();
            if !body.is_empty() {
                attach_comment(
                    blocks,
                    pending,
                    BlockComment::new(BlockFlags::SYNOPSIS, body),
                );
            }
            i += 1;
            continue;
        }
        if let Some((level, heading_raw)) = parse_section_heading(trimmed) {
            let (text, notes) = extract_inline_notes(heading_raw);
            push_parsed_block(blocks, pending, BlockData::heading(level, text), notes, is_omitted);
            i += 1;
            continue;
        }
        if let Some(next_i) =
            try_parse_dialogue_turn(&lines, i, is_omitted, blocks, pending)
        {
            i = next_i;
            continue;
        }

        let (data, notes) = parse_single_line_element(trimmed, lines.get(i + 1).copied());
        push_parsed_block(blocks, pending, data, notes, is_omitted);
        i += 1;
    }
}

fn try_consume_standalone_note(
    lines: &[&str],
    start: usize,
    next_note_close: &mut crate::markdown::inlines::ForwardPos,
    blocks: &mut [AnnotatedBlock],
    pending: &mut Vec<BlockComment>,
) -> Option<usize> {
    let first = lines[start].trim();
    let rest = first.strip_prefix("[[")?;
    if let Some(close) = rest.find("]]") {
        if !rest[close + 2..].trim().is_empty() {
            return None;
        }
        let note = rest[..close].trim();
        if !note.is_empty() {
            attach_comment(blocks, pending, BlockComment::new(BlockFlags::CRITIQUE, note));
        }
        return Some(start + 1);
    }

    // Locate the next line containing `]]` monotonically before allocating `collected`.
    let close_line = next_note_close.next_from(start + 1, |from| {
        (from..lines.len()).find(|&idx| lines[idx].contains("]]"))
    })?;
    let close = lines[close_line].find("]]")?;
    if !lines[close_line][close + 2..].trim().is_empty() {
        return None;
    }
    let mut collected = String::from(rest);
    for line in &lines[(start + 1)..close_line] {
        collected.push('\n');
        collected.push_str(line);
    }
    collected.push('\n');
    collected.push_str(&lines[close_line][..close]);
    let note = collected.trim();
    if !note.is_empty() {
        attach_comment(blocks, pending, BlockComment::new(BlockFlags::CRITIQUE, note));
    }
    Some(close_line + 1)
}

fn parse_single_line_element(trimmed: &str, next_line: Option<&str>) -> (BlockData, Vec<String>) {
    if let Some(rest) = trimmed.strip_prefix('!') {
        let (text, notes) = extract_inline_notes(rest);
        return (BlockData::script(ScriptElementKind::Action, text), notes);
    }
    if let Some(rest) = trimmed.strip_prefix('.')
        && !rest.starts_with('.')
        && !rest.trim().is_empty()
    {
        let (text, notes) = extract_inline_notes(rest.trim());
        return (
            BlockData::script(ScriptElementKind::SceneHeading, text),
            notes,
        );
    }
    if is_fountain_scene_heading(trimmed) {
        let (text, notes) = extract_inline_notes(trimmed);
        return (
            BlockData::script(ScriptElementKind::SceneHeading, text),
            notes,
        );
    }
    if trimmed.starts_with('>') && trimmed.ends_with('<') && trimmed.len() >= 2 {
        let inner = trimmed[1..trimmed.len() - 1].trim();
        let (text, notes) = extract_inline_notes(inner);
        return (BlockData::script(ScriptElementKind::Action, text), notes);
    }
    if let Some(rest) = trimmed.strip_prefix('>') {
        let (text, notes) = extract_inline_notes(rest.trim());
        return (
            BlockData::script(ScriptElementKind::Transition, text),
            notes,
        );
    }
    let next_is_blank = next_line.is_none_or(|l| {
        let t = l.trim();
        t.is_empty() || is_directive_line(t)
    });
    let (cleaned, notes) = extract_inline_notes(trimmed);
    if next_is_blank && is_natural_transition(&cleaned) {
        return (
            BlockData::script(ScriptElementKind::Transition, cleaned),
            notes,
        );
    }
    (BlockData::script(ScriptElementKind::Action, cleaned), notes)
}

fn try_parse_dialogue_turn(
    lines: &[&str],
    start: usize,
    is_omitted: bool,
    blocks: &mut Vec<AnnotatedBlock>,
    pending: &mut Vec<BlockComment>,
) -> Option<usize> {
    let trimmed = lines[start].trim();
    let (forced, raw_cue) = if let Some(rest) = trimmed.strip_prefix('@') {
        (true, rest.trim())
    } else {
        (false, trimmed)
    };

    if !forced {
        let has_follower = lines
            .get(start + 1)
            .is_some_and(|l| !l.trim().is_empty() && !is_directive_line(l.trim()));
        if !has_follower
            || trimmed.starts_with('!')
            || trimmed.starts_with('.')
            || trimmed.starts_with('>')
            || is_fountain_scene_heading(trimmed)
        {
            return None;
        }
    }

    let (without_notes, notes) = extract_inline_notes(raw_cue);
    let (name_raw, dual) = match without_notes.trim_end().strip_suffix('^') {
        Some(before_caret) => (before_caret.trim_end(), true),
        None => (without_notes.trim(), false),
    };
    if !forced && !is_natural_character_name(name_raw) {
        return None;
    }

    let char_data = if dual {
        BlockData::script_dual_character(name_raw)
    } else {
        BlockData::script(ScriptElementKind::Character, name_raw)
    };
    push_parsed_block(blocks, pending, char_data, notes, is_omitted);

    let mut i = start + 1;
    while i < lines.len() {
        let line_trim = lines[i].trim();
        if line_trim.is_empty() || is_directive_line(line_trim) {
            break;
        }
        let (clean_line, line_notes) = extract_inline_notes(line_trim);
        let kind = if clean_line.starts_with('(')
            && clean_line.ends_with(')')
            && clean_line.len() >= 2
        {
            ScriptElementKind::Parenthetical
        } else {
            ScriptElementKind::Dialogue
        };
        push_parsed_block(
            blocks,
            pending,
            BlockData::script(kind, clean_line),
            line_notes,
            is_omitted,
        );
        i += 1;
    }
    Some(i)
}

fn is_directive_line(trimmed: &str) -> bool {
    trimmed.starts_with('=')
        || trimmed.starts_with('#')
        || (trimmed.starts_with("[[") && trimmed.ends_with("]]"))
}

fn is_page_break(trimmed: &str) -> bool {
    trimmed.len() >= 3 && trimmed.bytes().all(|b| b == b'=')
}

fn parse_section_heading(trimmed: &str) -> Option<(u8, &str)> {
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    Some((hashes as u8, trimmed[hashes..].trim()))
}

fn is_fountain_scene_heading(trimmed: &str) -> bool {
    FOUNTAIN_SCENE_PREFIXES.iter().any(|prefix| {
        trimmed.len() >= prefix.len()
            && trimmed
                .get(..prefix.len())
                .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
    })
}

fn is_natural_transition(trimmed: &str) -> bool {
    !trimmed.is_empty()
        && !trimmed.starts_with('\u{feff}')
        && trimmed.ends_with("TO:")
        && trimmed.chars().any(char::is_alphabetic)
        && !trimmed.chars().any(char::is_lowercase)
}

fn is_natural_character_name(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('\u{feff}')
        || trimmed.starts_with('.')
        || trimmed.starts_with('!')
        || trimmed.starts_with('#')
        || trimmed.starts_with('>')
        || trimmed.starts_with('=')
        || trimmed.starts_with('@')
        || is_fountain_scene_heading(trimmed)
    {
        return false;
    }
    let name_part = trimmed.split('(').next().unwrap_or(trimmed).trim();
    !name_part.is_empty()
        && name_part.chars().any(char::is_alphabetic)
        && !name_part.chars().any(char::is_lowercase)
}

fn action_needs_force(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    trimmed.starts_with('\u{feff}')
        || trimmed.starts_with('#')
        || trimmed.starts_with('.')
        || trimmed.starts_with('>')
        || trimmed.starts_with('=')
        || trimmed.starts_with('@')
        || trimmed.starts_with('!')
        || is_fountain_scene_heading(trimmed)
        || is_natural_transition(trimmed)
        || is_natural_character_name(trimmed)
}

fn convert_block_fountain_underlines(data: &mut BlockData) {
    match data {
        BlockData::Heading { text, .. } | BlockData::Script { text, .. } => {
            let cow = text.as_cow();
            if let std::borrow::Cow::Owned(converted) = convert_fountain_underline_to_html(&cow) {
                *text = crate::document::BlockText::from(converted);
            }
        }
        _ => {}
    }
}

fn extract_inline_notes(line: &str) -> (String, Vec<String>) {
    if !line.contains("[[") {
        return (line.to_owned(), Vec::new());
    }
    let mut out = String::with_capacity(line.len());
    let mut notes = Vec::new();
    let mut rest = line;
    while let Some(open) = rest.find("[[") {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 2..];
        let Some(close) = after_open.find("]]") else {
            out.push_str(&rest[open..]);
            rest = "";
            break;
        };
        let note = after_open[..close].trim();
        if !note.is_empty() {
            notes.push(note.to_owned());
        }
        rest = &after_open[close + 2..];
    }
    out.push_str(rest);
    (out.trim().to_owned(), notes)
}

fn is_word_or_underscore(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn convert_fountain_underline_to_html(input: &str) -> std::borrow::Cow<'_, str> {
    if !input.contains('_') {
        return std::borrow::Cow::Borrowed(input);
    }
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len() + 12);
    let mut i = 0usize;
    let mut changed = false;
    while i < bytes.len() {
        if bytes[i] == b'_'
            && !i.checked_sub(1).is_some_and(|p| is_word_or_underscore(bytes[p]))
            && let Some((inner, end_idx)) = match_fountain_underline_span(input, i)
        {
            out.push_str("<u>");
            out.push_str(inner);
            out.push_str("</u>");
            i = end_idx;
            changed = true;
            continue;
        }
        let ch = input[i..].chars().next().expect("non-empty slice");
        out.push(ch);
        i += ch.len_utf8();
    }
    if changed {
        std::borrow::Cow::Owned(out)
    } else {
        std::borrow::Cow::Borrowed(input)
    }
}

fn match_fountain_underline_span(input: &str, open_idx: usize) -> Option<(&str, usize)> {
    let bytes = input.as_bytes();
    let start = open_idx + 1;
    if start >= bytes.len() || bytes[start] == b'_' || bytes[start].is_ascii_whitespace() {
        return None;
    }
    let rel_close = input[start..].find('_')?;
    if rel_close == 0 {
        return None;
    }
    let close_idx = start + rel_close;
    let after = close_idx + 1;
    if after < bytes.len() && is_word_or_underscore(bytes[after]) {
        return None;
    }
    let inner = &input[start..close_idx];
    if inner.ends_with(char::is_whitespace) || inner.contains('<') || inner.contains('>') {
        return None;
    }
    Some((inner, after))
}
