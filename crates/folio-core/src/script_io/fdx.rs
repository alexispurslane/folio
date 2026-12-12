//! Stateless Final Draft XML (`.fdx`) screenplay importer and exporter with zero external
//! XML dependencies.

use crate::document::{
    AnnotatedBlock, BlockComment, BlockData, BlockFlags, DocumentBuffer, DocumentMetadata,
    ScriptElementKind,
};

/// Maximum XML element nesting depth allowed to prevent stack overflow on malformed/fuzz inputs.
const MAX_XML_DEPTH: usize = 128;

/// Imports a Final Draft `.fdx` XML string into a typed [`DocumentBuffer`].
pub fn import_fdx(xml: &str) -> Result<DocumentBuffer, String> {
    let clean = xml.strip_prefix('\u{feff}').unwrap_or(xml);
    let root = parse_xml_document(clean)?;
    if !root.name.eq_ignore_ascii_case("FinalDraft") {
        return Err(format!(
            "expected <FinalDraft> root element, found <{}>",
            root.name
        ));
    }

    let content = root
        .find_child("Content")
        .ok_or_else(|| "missing <Content> element inside <FinalDraft>".to_owned())?;

    let mut blocks: Vec<AnnotatedBlock> = Vec::new();
    for child in &content.children {
        let XmlNode::Element(el) = child else {
            continue;
        };
        if el.name.eq_ignore_ascii_case("DualDialogue") {
            import_dual_dialogue(el, &mut blocks);
        } else if el.name.eq_ignore_ascii_case("Paragraph") {
            if let Some(dual_el) = el.find_child("DualDialogue") {
                import_dual_dialogue(dual_el, &mut blocks);
            } else {
                blocks.push(import_paragraph(el, false));
            }
        }
    }

    let title_page = root
        .find_child("TitlePage")
        .and_then(|tp| tp.find_child("Content"))
        .and_then(parse_fdx_title_page);

    if let Some(meta) = title_page {
        blocks.insert(0, AnnotatedBlock::plain(BlockData::document_metadata(meta)));
    }
    Ok(DocumentBuffer::from_annotated_blocks(blocks))
}

/// Exports a [`DocumentBuffer`] to Final Draft `.fdx` XML (Version 5).
///
/// Always strips `Omitted` blocks and `Todo`/`Synopsis`/`Alt` annotations. When `include_notes`
/// is `true`, `Critique` comments are written as `<ScriptNote>` elements; otherwise they are
/// stripped as well.
pub fn export_fdx(doc: &DocumentBuffer, include_notes: bool) -> String {
    let mut out = String::new();
    out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"no\" ?>\n");
    out.push_str("<FinalDraft DocumentType=\"Script\" Template=\"No\" Version=\"5\">\n");
    out.push_str("  <Content>\n");

    let active_indices: Vec<usize> = (0..doc.block_count())
        .filter(|&i| {
            !matches!(doc.block(i).data, BlockData::DocumentMetadata(_))
                && !doc.block_flags_at(i).contains(BlockFlags::OMITTED)
        })
        .collect();

    let mut pos = 0usize;
    while pos < active_indices.len() {
        if let Some((turn1_end, turn2_end)) = detect_dual_pair(doc, &active_indices, pos) {
            out.push_str("    <Paragraph>\n");
            out.push_str("      <DualDialogue>\n");
            for &idx in &active_indices[pos..turn1_end] {
                write_fdx_paragraph(doc, idx, include_notes, "        ", &mut out);
            }
            for &idx in &active_indices[turn1_end..turn2_end] {
                write_fdx_paragraph(doc, idx, include_notes, "        ", &mut out);
            }
            out.push_str("      </DualDialogue>\n");
            out.push_str("    </Paragraph>\n");
            pos = turn2_end;
        } else {
            write_fdx_paragraph(doc, active_indices[pos], include_notes, "    ", &mut out);
            pos += 1;
        }
    }

    out.push_str("  </Content>\n");

    if let Some(meta) = doc.document_metadata().filter(|m| !m.is_empty()) {
        write_fdx_title_page(meta, &mut out);
    }

    out.push_str("</FinalDraft>\n");
    out
}

fn detect_dual_pair(
    doc: &DocumentBuffer,
    active: &[usize],
    start: usize,
) -> Option<(usize, usize)> {
    let first = &doc.block(active[start]).data;
    if first.script_kind() != Some(ScriptElementKind::Character) || first.is_dual_character() {
        return None;
    }
    let turn1_end = advance_dialogue_turn(doc, active, start);
    if turn1_end >= active.len() || !doc.block(active[turn1_end]).data.is_dual_character() {
        return None;
    }
    let turn2_end = advance_dialogue_turn(doc, active, turn1_end);
    Some((turn1_end, turn2_end))
}

fn advance_dialogue_turn(doc: &DocumentBuffer, active: &[usize], char_pos: usize) -> usize {
    let mut pos = char_pos + 1;
    while pos < active.len() {
        let kind = doc.block(active[pos]).data.script_kind();
        if matches!(
            kind,
            Some(ScriptElementKind::Parenthetical | ScriptElementKind::Dialogue)
        ) {
            pos += 1;
        } else {
            break;
        }
    }
    pos
}

fn fdx_paragraph_type(data: &BlockData) -> &'static str {
    match data.script_kind() {
        Some(ScriptElementKind::SceneHeading) => "Scene Heading",
        Some(ScriptElementKind::Action) => "Action",
        Some(ScriptElementKind::Character) => "Character",
        Some(ScriptElementKind::Parenthetical) => "Parenthetical",
        Some(ScriptElementKind::Dialogue) => "Dialogue",
        Some(ScriptElementKind::Transition) => "Transition",
        Some(ScriptElementKind::Shot) => "Shot",
        None => "Action",
    }
}

fn parse_fdx_paragraph_type(raw: Option<&str>) -> ScriptElementKind {
    match raw.map(str::trim).unwrap_or("") {
        s if s.eq_ignore_ascii_case("Scene Heading") => ScriptElementKind::SceneHeading,
        s if s.eq_ignore_ascii_case("Character") => ScriptElementKind::Character,
        s if s.eq_ignore_ascii_case("Parenthetical") => ScriptElementKind::Parenthetical,
        s if s.eq_ignore_ascii_case("Dialogue") => ScriptElementKind::Dialogue,
        s if s.eq_ignore_ascii_case("Transition") => ScriptElementKind::Transition,
        s if s.eq_ignore_ascii_case("Shot") => ScriptElementKind::Shot,
        _ => ScriptElementKind::Action,
    }
}

fn write_fdx_paragraph(
    doc: &DocumentBuffer,
    block_idx: usize,
    include_notes: bool,
    indent: &str,
    out: &mut String,
) {
    let block = doc.block(block_idx);
    let ptype = fdx_paragraph_type(&block.data);
    out.push_str(indent);
    out.push_str("<Paragraph Type=\"");
    out.push_str(ptype);
    out.push_str("\">\n");

    let text = block.data.editable_text();
    let runs = parse_inline_style_runs(&text);
    if runs.is_empty() {
        out.push_str(indent);
        out.push_str("  <Text></Text>\n");
    } else {
        for run in runs {
            out.push_str(indent);
            out.push_str("  <Text");
            if let Some(style) = run.style_attr() {
                out.push_str(" Style=\"");
                out.push_str(style);
                out.push('"');
            }
            out.push('>');
            write_xml_escaped(&run.text, out);
            out.push_str("</Text>\n");
        }
    }

    if include_notes {
        let ann = doc.block_annotations_at(block_idx);
        for c in ann.comments() {
            if c.flags.contains(BlockFlags::CRITIQUE) {
                out.push_str(indent);
                out.push_str("  <ScriptNote>\n");
                out.push_str(indent);
                out.push_str("    <Paragraph><Text>");
                write_xml_escaped(&c.text.to_string(), out);
                out.push_str("</Text></Paragraph>\n");
                out.push_str(indent);
                out.push_str("  </ScriptNote>\n");
            }
        }
    }

    out.push_str(indent);
    out.push_str("</Paragraph>\n");
}

fn write_fdx_title_page(meta: &DocumentMetadata, out: &mut String) {
    out.push_str("  <TitlePage>\n");
    out.push_str("    <Content>\n");
    let contact = meta.effective_contact();
    let fields = [
        ("Title", "Center", meta.title.as_str()),
        ("Subtitle", "Center", meta.subtitle.as_str()),
        ("Credit", "Center", meta.credit.as_str()),
        ("Author", "Center", meta.author.as_str()),
        ("Draft", "Left", meta.draft.as_str()),
        ("Date", "Left", meta.date.as_str()),
        ("Contact", "Left", contact.as_deref().unwrap_or("")),
    ];
    for (label, align, text) in fields {
        if !text.is_empty() {
            out.push_str("      <Paragraph Alignment=\"");
            out.push_str(align);
            out.push_str("\" Label=\"");
            out.push_str(label);
            out.push_str("\"><Text>");
            write_xml_escaped(text, out);
            out.push_str("</Text></Paragraph>\n");
        }
    }
    out.push_str("    </Content>\n");
    out.push_str("  </TitlePage>\n");
}

fn parse_fdx_title_page(content: &XmlElement) -> Option<DocumentMetadata> {
    let mut meta = DocumentMetadata::default();
    let mut unlabeled: Vec<String> = Vec::new();

    for child in &content.children {
        let XmlNode::Element(p) = child else {
            continue;
        };
        if !p.name.eq_ignore_ascii_case("Paragraph") {
            continue;
        }
        let text = collect_plain_text(p);
        let trimmed = text.trim();
        if trimmed.is_empty() {
            continue;
        }
        match p.attr("Label").map(str::to_ascii_lowercase).as_deref() {
            Some("title") => meta.title = trimmed.to_owned(),
            Some("subtitle") => meta.subtitle = trimmed.to_owned(),
            Some("credit") => meta.credit = trimmed.to_owned(),
            Some("author") => meta.author = trimmed.to_owned(),
            Some("draft") => meta.draft = trimmed.to_owned(),
            Some("date") => meta.date = trimmed.to_owned(),
            Some("contact") => meta.contact = trimmed.to_owned(),
            _ => unlabeled.push(trimmed.to_owned()),
        }
    }

    if meta.is_empty() && !unlabeled.is_empty() {
        if let Some(first) = unlabeled.first() {
            meta.title = first.clone();
        }
        if let Some(second) = unlabeled.get(1) {
            if second.to_ascii_lowercase().contains("by") {
                meta.credit = second.clone();
                if let Some(third) = unlabeled.get(2) {
                    meta.author = third.clone();
                }
            } else {
                meta.author = second.clone();
            }
        }
    }

    (!meta.is_empty()).then_some(meta)
}

fn import_dual_dialogue(dual_el: &XmlElement, blocks: &mut Vec<AnnotatedBlock>) {
    let paragraphs: Vec<&XmlElement> = dual_el
        .children
        .iter()
        .filter_map(|c| match c {
            XmlNode::Element(el) if el.name.eq_ignore_ascii_case("Paragraph") => Some(el),
            _ => None,
        })
        .collect();

    let char_count = paragraphs
        .iter()
        .filter(|p| parse_fdx_paragraph_type(p.attr("Type")) == ScriptElementKind::Character)
        .count();

    let mut seen_chars = 0usize;
    for p in paragraphs {
        let kind = parse_fdx_paragraph_type(p.attr("Type"));
        let is_dual = if kind == ScriptElementKind::Character {
            seen_chars += 1;
            if char_count >= 2 {
                seen_chars >= 2
            } else {
                blocks.last().is_some_and(|b| {
                    matches!(
                        b.data.script_kind(),
                        Some(
                            ScriptElementKind::Character
                                | ScriptElementKind::Parenthetical
                                | ScriptElementKind::Dialogue
                        )
                    )
                })
            }
        } else {
            false
        };
        blocks.push(import_paragraph(p, is_dual));
    }
}

fn import_paragraph(p: &XmlElement, dual: bool) -> AnnotatedBlock {
    let kind = parse_fdx_paragraph_type(p.attr("Type"));
    let mut text = String::new();
    let mut notes: Vec<String> = Vec::new();

    for child in &p.children {
        let XmlNode::Element(el) = child else {
            continue;
        };
        if el.name.eq_ignore_ascii_case("Text") {
            let run_text = collect_element_text(el);
            let style = el.attr("Style").unwrap_or("");
            append_styled_markdown(&run_text, style, &mut text);
        } else if el.name.eq_ignore_ascii_case("ScriptNote") {
            let note_text = collect_plain_text(el);
            let trimmed = note_text.trim();
            if !trimmed.is_empty() {
                notes.push(trimmed.to_owned());
            }
        }
    }

    let data = if dual && kind == ScriptElementKind::Character {
        BlockData::script_dual_character(text)
    } else {
        BlockData::script(kind, text)
    };
    let mut block = AnnotatedBlock::plain(data);
    for note in notes {
        block
            .annotations
            .push_comment(BlockComment::new(BlockFlags::CRITIQUE, note));
    }
    block
}

fn collect_element_text(el: &XmlElement) -> String {
    let mut out = String::new();
    for child in &el.children {
        if let XmlNode::Text(t) = child {
            out.push_str(t);
        }
    }
    out
}

fn collect_plain_text(el: &XmlElement) -> String {
    let mut out = String::new();
    for child in &el.children {
        match child {
            XmlNode::Text(t) => out.push_str(t),
            XmlNode::Element(sub) => {
                if !out.is_empty() && sub.name.eq_ignore_ascii_case("Paragraph") {
                    out.push('\n');
                }
                out.push_str(&collect_plain_text(sub));
            }
        }
    }
    out
}

fn append_styled_markdown(raw: &str, style: &str, out: &mut String) {
    if raw.is_empty() {
        return;
    }
    let mut bold = false;
    let mut italic = false;
    let mut underline = false;
    for tok in style.split(['+', ',', ' ']) {
        if tok.eq_ignore_ascii_case("bold") {
            bold = true;
        } else if tok.eq_ignore_ascii_case("italic") {
            italic = true;
        } else if tok.eq_ignore_ascii_case("underline") {
            underline = true;
        }
    }
    if underline {
        out.push('_');
    }
    if bold {
        out.push_str("**");
    }
    if italic {
        out.push('*');
    }
    out.push_str(raw);
    if italic {
        out.push('*');
    }
    if bold {
        out.push_str("**");
    }
    if underline {
        out.push('_');
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct StyledTextRun {
    text: String,
    bold: bool,
    italic: bool,
    underline: bool,
}

impl StyledTextRun {
    fn style_attr(&self) -> Option<&'static str> {
        match (self.bold, self.italic, self.underline) {
            (false, false, false) => None,
            (true, false, false) => Some("Bold"),
            (false, true, false) => Some("Italic"),
            (false, false, true) => Some("Underline"),
            (true, true, false) => Some("Bold+Italic"),
            (true, false, true) => Some("Bold+Underline"),
            (false, true, true) => Some("Italic+Underline"),
            (true, true, true) => Some("Bold+Italic+Underline"),
        }
    }
}

fn parse_inline_style_runs(input: &str) -> Vec<StyledTextRun> {
    let mut runs: Vec<StyledTextRun> = Vec::new();
    let mut plain_start = 0usize;
    let mut i = 0usize;
    let bytes = input.as_bytes();

    while i < bytes.len() {
        if let Some((next_i, run)) = try_match_inline_style(input, i) {
            if plain_start < i {
                push_plain_run(&mut runs, &input[plain_start..i]);
            }
            runs.push(run);
            i = next_i;
            plain_start = i;
            continue;
        }
        i += input[i..].chars().next().map_or(1, char::len_utf8);
    }

    if plain_start < input.len() {
        push_plain_run(&mut runs, &input[plain_start..]);
    }
    runs
}

fn push_plain_run(runs: &mut Vec<StyledTextRun>, text: &str) {
    if text.is_empty() {
        return;
    }
    runs.push(StyledTextRun {
        text: text.to_owned(),
        bold: false,
        italic: false,
        underline: false,
    });
}

fn try_match_inline_style(input: &str, i: usize) -> Option<(usize, StyledTextRun)> {
    let rest = &input[i..];
    if let Some(after) = rest.strip_prefix("***")
        && let Some(end) = after.find("***")
        && end > 0
    {
        return Some((
            i + 3 + end + 3,
            StyledTextRun {
                text: after[..end].to_owned(),
                bold: true,
                italic: true,
                underline: false,
            },
        ));
    }
    if let Some(after) = rest.strip_prefix("**")
        && let Some(end) = after.find("**")
        && end > 0
    {
        return Some((
            i + 2 + end + 2,
            StyledTextRun {
                text: after[..end].to_owned(),
                bold: true,
                italic: false,
                underline: false,
            },
        ));
    }
    if let Some(after) = rest.strip_prefix('*')
        && !after.starts_with('*')
        && let Some(end) = after.find('*')
        && end > 0
    {
        return Some((
            i + 1 + end + 1,
            StyledTextRun {
                text: after[..end].to_owned(),
                bold: false,
                italic: true,
                underline: false,
            },
        ));
    }
    if let Some(after) = rest.strip_prefix('_')
        && !after.starts_with('_')
        && let Some(end) = after.find('_')
        && end > 0
    {
        return Some((
            i + 1 + end + 1,
            StyledTextRun {
                text: after[..end].to_owned(),
                bold: false,
                italic: false,
                underline: true,
            },
        ));
    }
    if rest.len() >= 3
        && rest[..3].eq_ignore_ascii_case("<u>")
        && let Some(end) = find_ascii_case_insensitive(&rest[3..], "</u>")
        && end > 0
    {
        return Some((
            i + 3 + end + 4,
            StyledTextRun {
                text: rest[3..3 + end].to_owned(),
                bold: false,
                italic: false,
                underline: true,
            },
        ));
    }
    None
}

fn find_ascii_case_insensitive(haystack: &str, needle: &str) -> Option<usize> {
    if needle.len() > haystack.len() {
        return None;
    }
    for idx in 0..=haystack.len() - needle.len() {
        if haystack.is_char_boundary(idx)
            && haystack.is_char_boundary(idx + needle.len())
            && haystack[idx..idx + needle.len()].eq_ignore_ascii_case(needle)
        {
            return Some(idx);
        }
    }
    None
}

fn write_xml_escaped(s: &str, out: &mut String) {
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
}

fn unescape_xml_entities(raw: &str) -> String {
    if !raw.contains('&') {
        return raw.to_owned();
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        let Some(semi) = after.find(';') else {
            out.push_str(&rest[amp..]);
            rest = "";
            break;
        };
        let entity = &after[..semi];
        if let Some(decoded) = decode_xml_entity(entity) {
            out.push(decoded);
        } else {
            out.push('&');
            out.push_str(entity);
            out.push(';');
        }
        rest = &after[semi + 1..];
    }
    out.push_str(rest);
    out
}

fn decode_xml_entity(entity: &str) -> Option<char> {
    match entity {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        _ => {
            let num = entity.strip_prefix('#')?;
            let code = if let Some(hex) = num.strip_prefix('x').or_else(|| num.strip_prefix('X')) {
                u32::from_str_radix(hex, 16).ok()?
            } else {
                num.parse::<u32>().ok()?
            };
            char::from_u32(code)
        }
    }
}

// =============================================================================
// Minimal strict zero-dependency XML DOM parser
// =============================================================================

#[derive(Debug)]
struct XmlElement {
    name: String,
    attrs: Vec<(String, String)>,
    children: Vec<XmlNode>,
}

impl XmlElement {
    fn attr(&self, key: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.as_str())
    }

    fn find_child(&self, name: &str) -> Option<&XmlElement> {
        self.children.iter().find_map(|c| match c {
            XmlNode::Element(el) if el.name.eq_ignore_ascii_case(name) => Some(el),
            _ => None,
        })
    }
}

#[derive(Debug)]
enum XmlNode {
    Element(XmlElement),
    Text(String),
}

struct XmlParser<'a> {
    src: &'a str,
    pos: usize,
}

fn parse_xml_document(src: &str) -> Result<XmlElement, String> {
    let mut parser = XmlParser { src, pos: 0 };
    parser.skip_misc()?;
    let root = parser.parse_element(0)?;
    parser.skip_misc()?;
    if parser.pos < parser.src.len() {
        return Err("unexpected trailing content after root XML element".to_owned());
    }
    Ok(root)
}

impl<'a> XmlParser<'a> {
    #[inline]
    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn skip_ws(&mut self) {
        let r = self.rest();
        self.pos += r.len() - r.trim_start().len();
    }

    fn skip_misc(&mut self) -> Result<(), String> {
        loop {
            self.skip_ws();
            if self.rest().starts_with("<!--") {
                let end = self.rest()[4..]
                    .find("-->")
                    .ok_or_else(|| "unterminated XML comment".to_owned())?;
                self.pos += 4 + end + 3;
            } else if self.rest().starts_with("<?") {
                let end = self.rest()[2..]
                    .find("?>")
                    .ok_or_else(|| "unterminated XML processing instruction".to_owned())?;
                self.pos += 2 + end + 2;
            } else if self.rest().starts_with("<!DOCTYPE") {
                let end = self.rest()[9..]
                    .find('>')
                    .ok_or_else(|| "unterminated DOCTYPE declaration".to_owned())?;
                self.pos += 9 + end + 1;
            } else {
                break;
            }
        }
        Ok(())
    }

    fn parse_name(&mut self) -> Result<String, String> {
        let start = self.pos;
        while let Some(ch) = self.rest().chars().next() {
            if ch.is_alphanumeric() || matches!(ch, '_' | '-' | ':' | '.') {
                self.pos += ch.len_utf8();
            } else {
                break;
            }
        }
        if self.pos == start {
            return Err(format!("expected XML name at byte {}", self.pos));
        }
        Ok(self.src[start..self.pos].to_owned())
    }

    fn parse_attrs(&mut self) -> Result<(Vec<(String, String)>, bool), String> {
        let mut attrs = Vec::new();
        loop {
            self.skip_ws();
            if self.rest().starts_with("/>") {
                self.pos += 2;
                return Ok((attrs, true));
            }
            if self.rest().starts_with('>') {
                self.pos += 1;
                return Ok((attrs, false));
            }
            if self.rest().is_empty() {
                return Err("unexpected EOF inside XML start tag".to_owned());
            }
            let key = self.parse_name()?;
            self.skip_ws();
            if !self.rest().starts_with('=') {
                return Err(format!("expected '=' after attribute {key}"));
            }
            self.pos += 1;
            self.skip_ws();
            let quote = self
                .rest()
                .chars()
                .next()
                .filter(|&c| c == '"' || c == '\'')
                .ok_or_else(|| format!("expected quoted attribute value for {key}"))?;
            self.pos += 1;
            let val_start = self.pos;
            let close_rel = self
                .rest()
                .find(quote)
                .ok_or_else(|| format!("unterminated attribute value for {key}"))?;
            let raw_val = &self.src[val_start..val_start + close_rel];
            self.pos = val_start + close_rel + 1;
            attrs.push((key, unescape_xml_entities(raw_val)));
        }
    }

    fn parse_element(&mut self, depth: usize) -> Result<XmlElement, String> {
        if depth >= MAX_XML_DEPTH {
            return Err("XML nesting depth limit exceeded".to_owned());
        }
        if !self.rest().starts_with('<')
            || self.rest().starts_with("</")
            || self.rest().starts_with("<!")
            || self.rest().starts_with("<?")
        {
            return Err(format!("expected XML start tag at byte {}", self.pos));
        }
        self.pos += 1;
        let name = self.parse_name()?;
        let (attrs, self_closing) = self.parse_attrs()?;
        if self_closing {
            return Ok(XmlElement {
                name,
                attrs,
                children: Vec::new(),
            });
        }

        let mut children = Vec::new();
        loop {
            if self.rest().is_empty() {
                return Err(format!("unclosed XML element <{name}>"));
            }
            if self.rest().starts_with("</") {
                self.pos += 2;
                let close_name = self.parse_name()?;
                self.skip_ws();
                if !self.rest().starts_with('>') {
                    return Err(format!("expected '>' closing </{close_name}>"));
                }
                self.pos += 1;
                if close_name != name {
                    return Err(format!(
                        "mismatched closing tag </{close_name}> for <{name}>"
                    ));
                }
                break;
            }
            if self.rest().starts_with("<!--") {
                let end = self.rest()[4..]
                    .find("-->")
                    .ok_or_else(|| "unterminated XML comment".to_owned())?;
                self.pos += 4 + end + 3;
            } else if self.rest().starts_with("<![CDATA[") {
                let end = self.rest()[9..]
                    .find("]]>")
                    .ok_or_else(|| "unterminated CDATA section".to_owned())?;
                children.push(XmlNode::Text(self.rest()[9..9 + end].to_owned()));
                self.pos += 9 + end + 3;
            } else if self.rest().starts_with("<?") {
                let end = self.rest()[2..]
                    .find("?>")
                    .ok_or_else(|| "unterminated XML processing instruction".to_owned())?;
                self.pos += 2 + end + 2;
            } else if self.rest().starts_with('<') {
                children.push(XmlNode::Element(self.parse_element(depth + 1)?));
            } else {
                let next_lt = self.rest().find('<').unwrap_or(self.rest().len());
                let raw_text = &self.rest()[..next_lt];
                self.pos += next_lt;
                children.push(XmlNode::Text(unescape_xml_entities(raw_text)));
            }
        }

        Ok(XmlElement {
            name,
            attrs,
            children,
        })
    }
}
