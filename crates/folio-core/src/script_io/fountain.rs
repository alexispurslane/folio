//! Stateless Fountain (`.fountain`) screenplay importer and exporter.

use crate::document::{
    AnnotatedBlock, BlockAnnotations, BlockComment, BlockData, BlockFlags, DocumentBuffer,
    DocumentMetadata, ScriptElementKind,
};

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

/// Exports a [`DocumentBuffer`] to a clean Fountain (`.fountain`) screenplay string.
pub fn export_fountain(doc: &DocumentBuffer) -> String {
    let mut out = String::new();
    if let Some(meta) = doc.document_metadata().filter(|m| !m.is_empty()) {
        write_title_page(meta, &mut out);
        out.push('\n');
    }

    let body_indices: Vec<usize> = (0..doc.block_count())
        .filter(|&i| !matches!(doc.block(i).data, BlockData::DocumentMetadata(_)))
        .collect();
    let total = body_indices.len();
    let mut pos = 0usize;
    let mut wrote_any = false;

    while pos < total {
        let is_omitted = doc
            .block_flags_at(body_indices[pos])
            .contains(BlockFlags::OMITTED);
        let start = pos;
        while pos < total
            && doc
                .block_flags_at(body_indices[pos])
                .contains(BlockFlags::OMITTED)
                == is_omitted
        {
            pos += 1;
        }
        if wrote_any {
            out.push_str("\n\n");
        }
        if is_omitted {
            out.push_str("/*\n");
            write_block_slice(doc, &body_indices[start..pos], &mut out);
            out.push_str("\n*/");
        } else {
            write_block_slice(doc, &body_indices[start..pos], &mut out);
        }
        wrote_any = true;
    }

    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

fn write_title_page(meta: &DocumentMetadata, out: &mut String) {
    let contact = meta.effective_contact();
    let entries = [
        ("Title", meta.title.as_str()),
        ("Subtitle", meta.subtitle.as_str()),
        ("Credit", meta.credit.as_str()),
        ("Author", meta.author.as_str()),
        ("Draft", meta.draft.as_str()),
        ("Draft date", meta.date.as_str()),
        ("Contact", contact.as_deref().unwrap_or("")),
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

fn write_block_slice(doc: &DocumentBuffer, indices: &[usize], out: &mut String) {
    for (pos, &idx) in indices.iter().enumerate() {
        if pos > 0 {
            let prev_idx = indices[pos - 1];
            let prev = &doc.block(prev_idx).data;
            let cur = &doc.block(idx).data;
            let prev_has_trailing_ann = has_trailing_fountain_annotations(doc, prev_idx);
            if !prev_has_trailing_ann && is_adjacent_dialogue_pair(prev, cur) {
                out.push('\n');
            } else {
                out.push_str("\n\n");
            }
        }
        let next_data = indices.get(pos + 1).map(|&ni| &doc.block(ni).data);
        write_single_block(doc, idx, next_data, out);
    }
}

fn has_trailing_fountain_annotations(doc: &DocumentBuffer, idx: usize) -> bool {
    let ann = doc.block_annotations_at(idx);
    let is_char = doc.block(idx).data.script_kind() == Some(ScriptElementKind::Character);
    ann.comments().iter().any(|c| {
        c.flags.contains(BlockFlags::SYNOPSIS)
            || (!is_char && c.flags.contains(BlockFlags::CRITIQUE))
    })
}

fn is_adjacent_dialogue_pair(prev: &BlockData, cur: &BlockData) -> bool {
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

fn write_single_block(
    doc: &DocumentBuffer,
    idx: usize,
    next_data: Option<&BlockData>,
    out: &mut String,
) {
    let block = doc.block(idx);
    let ann = doc.block_annotations_at(idx);
    match &block.data {
        BlockData::Heading { level, text } => {
            for _ in 0..(*level).clamp(1, 6) {
                out.push('#');
            }
            out.push(' ');
            out.push_str(&text.as_cow());
        }
        BlockData::Script { .. } => {
            write_script_element(&block.data, ann, next_data, out);
        }
        other => {
            out.push_str(&other.editable_text());
        }
    }

    let is_char = block.data.script_kind() == Some(ScriptElementKind::Character);
    for c in ann.comments() {
        if c.flags.contains(BlockFlags::SYNOPSIS) {
            out.push_str("\n= ");
            out.push_str(&c.text.to_string());
        }
    }
    if !is_char {
        for c in ann.comments() {
            if c.flags.contains(BlockFlags::CRITIQUE) {
                out.push_str("\n\n[[");
                out.push_str(&c.text.to_string());
                out.push_str("]]");
            }
        }
    }
}

fn write_script_element(
    data: &BlockData,
    ann: &BlockAnnotations,
    next_data: Option<&BlockData>,
    out: &mut String,
) {
    let BlockData::Script { kind, text, dual } = data else {
        return;
    };
    let text = text.as_cow();
    match kind {
        ScriptElementKind::SceneHeading => {
            if !is_fountain_scene_heading(&text) {
                out.push('.');
            }
            out.push_str(&text);
        }
        ScriptElementKind::Action => {
            if action_needs_force(&text) {
                out.push('!');
            }
            out.push_str(&text);
        }
        ScriptElementKind::Character => {
            let followed_by_speech = next_data.is_some_and(|n| {
                matches!(
                    n.script_kind(),
                    Some(ScriptElementKind::Dialogue | ScriptElementKind::Parenthetical)
                )
            });
            if !is_natural_character_name(&text) || !followed_by_speech {
                out.push('@');
            }
            out.push_str(&text);
            for c in ann.comments() {
                if c.flags.contains(BlockFlags::CRITIQUE) {
                    out.push_str(" [[");
                    out.push_str(&c.text.to_string());
                    out.push_str("]]");
                }
            }
            if *dual {
                out.push_str(" ^");
            }
        }
        ScriptElementKind::Parenthetical => {
            let trimmed = text.trim();
            if trimmed.starts_with('(') && trimmed.ends_with(')') {
                out.push_str(trimmed);
            } else {
                out.push('(');
                out.push_str(trimmed);
                out.push(')');
            }
        }
        ScriptElementKind::Dialogue | ScriptElementKind::Shot => {
            out.push_str(&text);
        }
        ScriptElementKind::Transition => {
            if !is_natural_transition(&text) {
                out.push_str("> ");
            }
            out.push_str(&text);
        }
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

    let mut meta = DocumentMetadata::default();
    let mut current_key: Option<String> = None;
    let mut offset = 0usize;

    for raw_line in input.split('\n') {
        let advance = raw_line.len() + usize::from(offset + raw_line.len() < input.len());
        if raw_line.trim().is_empty() {
            offset += advance;
            break;
        }
        if let Some((key, value)) = split_title_kv(raw_line) {
            set_title_field(&mut meta, &key, value.trim());
            current_key = Some(key);
        } else if (raw_line.starts_with("   ") || raw_line.starts_with('\t'))
            && let Some(ref key) = current_key
        {
            append_title_field(&mut meta, key, raw_line.trim());
        } else {
            return (None, input);
        }
        offset += advance;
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
    let key = line[..colon].trim().to_ascii_lowercase();
    if TITLE_PAGE_KEYS.contains(&key.as_str()) {
        Some((key, &line[colon + 1..]))
    } else {
        None
    }
}

fn set_title_field(meta: &mut DocumentMetadata, key: &str, val: &str) {
    if val.is_empty() {
        return;
    }
    match key {
        "title" => meta.title = val.to_owned(),
        "subtitle" => meta.subtitle = val.to_owned(),
        "credit" => meta.credit = val.to_owned(),
        "author" | "authors" => meta.author = val.to_owned(),
        "draft" => meta.draft = val.to_owned(),
        "draft date" | "date" => meta.date = val.to_owned(),
        "contact" => meta.contact = val.to_owned(),
        _ => {}
    }
}

fn append_title_field(meta: &mut DocumentMetadata, key: &str, val: &str) {
    if val.is_empty() {
        return;
    }
    let slot = match key {
        "title" => &mut meta.title,
        "subtitle" => &mut meta.subtitle,
        "credit" => &mut meta.credit,
        "author" | "authors" => &mut meta.author,
        "draft" => &mut meta.draft,
        "draft date" | "date" => &mut meta.date,
        "contact" => &mut meta.contact,
        _ => return,
    };
    if !slot.is_empty() {
        slot.push('\n');
    }
    slot.push_str(val);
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
    data: BlockData,
    inline_notes: Vec<String>,
    is_omitted: bool,
) {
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

    while i < lines.len() {
        let trimmed = lines[i].trim();
        if trimmed.is_empty() || is_page_break(trimmed) {
            i += 1;
            continue;
        }
        if let Some(note_end) = try_consume_standalone_note(&lines, i, blocks, pending) {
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

    let mut collected = String::from(rest);
    let mut j = start + 1;
    while j < lines.len() {
        if let Some(close) = lines[j].find("]]") {
            if !lines[j][close + 2..].trim().is_empty() {
                return None;
            }
            collected.push('\n');
            collected.push_str(&lines[j][..close]);
            let note = collected.trim();
            if !note.is_empty() {
                attach_comment(blocks, pending, BlockComment::new(BlockFlags::CRITIQUE, note));
            }
            return Some(j + 1);
        }
        collected.push('\n');
        collected.push_str(lines[j]);
        j += 1;
    }
    None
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
    let next_is_blank = next_line.is_none_or(|l| l.trim().is_empty());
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
        && trimmed.ends_with("TO:")
        && trimmed.chars().any(char::is_alphabetic)
        && !trimmed.chars().any(char::is_lowercase)
}

fn is_natural_character_name(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty()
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
    trimmed.starts_with('#')
        || trimmed.starts_with('.')
        || trimmed.starts_with('>')
        || trimmed.starts_with('=')
        || trimmed.starts_with('@')
        || trimmed.starts_with('!')
        || is_fountain_scene_heading(trimmed)
        || is_natural_transition(trimmed)
        || is_natural_character_name(trimmed)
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
