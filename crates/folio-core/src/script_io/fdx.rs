//! Stateless Final Draft XML (`.fdx`) screenplay importer and exporter with zero external
//! XML dependencies.

use super::xml::{
    XmlElement, XmlNode, collect_element_text, collect_plain_text, parse_xml_document,
    write_xml_escaped,
};
use crate::document::{
    AnnotatedBlock, BlockComment, BlockData, BlockFlags, DocumentBuffer, DocumentMetadata,
    ScriptElementKind,
};
use crate::markdown::strip_entity_tags_to_display;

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

    if active_indices.is_empty() {
        out.push_str("    <Paragraph Type=\"Action\">\n      <Text></Text>\n    </Paragraph>\n");
    }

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
    write_fdx_page_layout_and_element_settings(&mut out);

    if let Some(meta) = doc.document_metadata().filter(|m| !m.is_empty()) {
        write_fdx_title_page(meta, &mut out);
    }

    out.push_str("</FinalDraft>\n");
    out
}

struct FdxElementSpec {
    etype: &'static str,
    style: &'static str,
    first_indent: &'static str,
    align: &'static str,
    left_indent: &'static str,
    right_indent: &'static str,
    space_before: &'static str,
    return_key: &'static str,
    shortcut: &'static str,
}

const FDX_ELEMENT_SETTINGS: &[FdxElementSpec] = &[
    FdxElementSpec {
        etype: "General",
        style: "",
        first_indent: "0.00",
        align: "Left",
        left_indent: "1.50",
        right_indent: "7.50",
        space_before: "0",
        return_key: "General",
        shortcut: "0",
    },
    FdxElementSpec {
        etype: "Scene Heading",
        style: "AllCaps",
        first_indent: "0.00",
        align: "Left",
        left_indent: "1.50",
        right_indent: "7.50",
        space_before: "24",
        return_key: "Action",
        shortcut: "1",
    },
    FdxElementSpec {
        etype: "Action",
        style: "",
        first_indent: "0.00",
        align: "Left",
        left_indent: "1.50",
        right_indent: "7.50",
        space_before: "12",
        return_key: "Action",
        shortcut: "2",
    },
    FdxElementSpec {
        etype: "Character",
        style: "AllCaps",
        first_indent: "0.00",
        align: "Left",
        left_indent: "3.50",
        right_indent: "7.25",
        space_before: "12",
        return_key: "Dialogue",
        shortcut: "3",
    },
    FdxElementSpec {
        etype: "Parenthetical",
        style: "",
        first_indent: "-0.10",
        align: "Left",
        left_indent: "3.00",
        right_indent: "5.50",
        space_before: "0",
        return_key: "Dialogue",
        shortcut: "4",
    },
    FdxElementSpec {
        etype: "Dialogue",
        style: "",
        first_indent: "0.00",
        align: "Left",
        left_indent: "2.50",
        right_indent: "6.00",
        space_before: "0",
        return_key: "Action",
        shortcut: "5",
    },
    FdxElementSpec {
        etype: "Transition",
        style: "AllCaps",
        first_indent: "0.00",
        align: "Right",
        left_indent: "5.50",
        right_indent: "7.10",
        space_before: "12",
        return_key: "Scene Heading",
        shortcut: "6",
    },
    FdxElementSpec {
        etype: "Shot",
        style: "AllCaps",
        first_indent: "0.00",
        align: "Left",
        left_indent: "1.50",
        right_indent: "7.50",
        space_before: "12",
        return_key: "Action",
        shortcut: "7",
    },
];

fn write_fdx_page_layout_and_element_settings(out: &mut String) {
    out.push_str(
        "  <PageLayout BackgroundColor=\"#FFFFFFFFFFFF\" BottomMargin=\"72\" BreakDialogueAndActionAtSentences=\"True\" DocumentLeading=\"Normal\" FooterMargin=\"36\" ForegroundColor=\"#000000000000\" HeaderMargin=\"36\" InvisiblesColor=\"#808080808080\" TopMargin=\"72\" UsesSmartQuotes=\"No\">\n",
    );
    out.push_str("    <PageSize Height=\"11.00\" Width=\"8.50\"/>\n");
    out.push_str("    <Margins Bottom=\"72\" Left=\"108\" Right=\"72\" Top=\"72\"/>\n");
    out.push_str(
        "    <AutoCastList AddParentheses=\"Yes\" AutomaticallyGenerate=\"No\" CastListElement=\"Cast List\"/>\n",
    );
    out.push_str("  </PageLayout>\n");

    for spec in FDX_ELEMENT_SETTINGS {
        out.push_str("  <ElementSettings Type=\"");
        out.push_str(spec.etype);
        out.push_str("\">\n");
        out.push_str(
            "    <FontSpec AdornmentStyle=\"0\" Background=\"#FFFFFFFFFFFF\" Color=\"#000000000000\" Font=\"Courier Final Draft\" RevisionID=\"0\" Size=\"12\" Style=\"",
        );
        out.push_str(spec.style);
        out.push_str("\"/>\n");
        out.push_str("    <ParagraphSpec Alignment=\"");
        out.push_str(spec.align);
        out.push_str("\" FirstIndent=\"");
        out.push_str(spec.first_indent);
        out.push_str("\" Leading=\"Regular\" LeftIndent=\"");
        out.push_str(spec.left_indent);
        out.push_str("\" RightIndent=\"");
        out.push_str(spec.right_indent);
        out.push_str("\" SpaceBefore=\"");
        out.push_str(spec.space_before);
        out.push_str("\" Spacing=\"1\" StartsNewPage=\"No\"/>\n");
        out.push_str("    <Behavior PaginateAs=\"");
        out.push_str(if spec.etype == "Shot" {
            "Scene Heading"
        } else {
            spec.etype
        });
        out.push_str("\" ReturnKey=\"");
        out.push_str(spec.return_key);
        out.push_str("\" Shortcut=\"");
        out.push_str(spec.shortcut);
        out.push_str("\"/>\n");
        out.push_str("  </ElementSettings>\n");
    }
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

    let raw_text = block.data.editable_text();
    let single_line = crate::document::collapse_line_breaks_to_space(&raw_text);
    let text = strip_entity_tags_to_display(&single_line);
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
                let note_text = c.text.to_string();
                let trimmed = note_text.trim();
                if trimmed.is_empty() {
                    continue;
                }
                out.push_str(indent);
                out.push_str("  <ScriptNote>\n");
                out.push_str(indent);
                out.push_str("    <Paragraph><Text>");
                write_xml_escaped(trimmed, out);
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
    let contact = meta.effective_contact();
    let fields = [
        ("Title", "Center", meta.title.trim()),
        ("Subtitle", "Center", meta.subtitle.trim()),
        ("Credit", "Center", meta.credit.trim()),
        ("Author", "Center", meta.author.trim()),
        ("Draft", "Left", meta.draft.trim()),
        ("Date", "Left", meta.date.trim()),
        ("Contact", "Left", contact.as_deref().unwrap_or("").trim()),
    ];
    if !fields.iter().any(|(_, _, text)| !text.is_empty()) {
        return;
    }
    out.push_str("  <TitlePage>\n");
    out.push_str("    <Content>\n");
    for (label, align, text) in fields {
        if !text.is_empty() {
            out.push_str("      <Paragraph Alignment=\"");
            out.push_str(align);
            out.push_str("\" LeftIndent=\"1.50\" RightIndent=\"7.50\" Label=\"");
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
        super::populate_unlabeled_title_page(&mut meta, &unlabeled);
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
        out.push_str("<u>");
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
        out.push_str("</u>");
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

#[derive(Default)]
struct FdxStyleCursors {
    star3: crate::markdown::inlines::ForwardPos,
    star2: crate::markdown::inlines::ForwardPos,
    star1: crate::markdown::inlines::ForwardPos,
    under: crate::markdown::inlines::ForwardPos,
    lt: crate::markdown::inlines::ForwardPos,
    open_u: crate::markdown::inlines::ForwardPos,
    close_u: crate::markdown::inlines::ForwardPos,
}

fn parse_inline_style_runs(input: &str) -> Vec<StyledTextRun> {
    let mut runs: Vec<StyledTextRun> = Vec::new();
    let mut plain_start = 0usize;
    let mut i = 0usize;
    let bytes = input.as_bytes();
    let mut cursors = FdxStyleCursors::default();

    while i < bytes.len() {
        if let Some((next_i, run)) = try_match_inline_style(input, i, &mut cursors) {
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

fn try_match_inline_style(
    input: &str,
    i: usize,
    cursors: &mut FdxStyleCursors,
) -> Option<(usize, StyledTextRun)> {
    use crate::markdown::inlines::find_ascii_ci_from;

    let rest = &input[i..];
    if rest.starts_with("***") {
        let start = i + 3;
        if let Some(end) = cursors
            .star3
            .next_from(start, |s| input[s..].find("***").map(|r| s + r))
            && end > start
        {
            return Some((
                end + 3,
                StyledTextRun {
                    text: input[start..end].to_owned(),
                    bold: true,
                    italic: true,
                    underline: false,
                },
            ));
        }
    }
    if rest.starts_with("**") {
        let start = i + 2;
        if let Some(end) = cursors
            .star2
            .next_from(start, |s| input[s..].find("**").map(|r| s + r))
            && end > start
        {
            return Some((
                end + 2,
                StyledTextRun {
                    text: input[start..end].to_owned(),
                    bold: true,
                    italic: false,
                    underline: false,
                },
            ));
        }
    }
    if let Some(after) = rest.strip_prefix('*')
        && !after.starts_with('*')
    {
        let start = i + 1;
        if let Some(end) = cursors
            .star1
            .next_from(start, |s| input[s..].find('*').map(|r| s + r))
            && end > start
        {
            return Some((
                end + 1,
                StyledTextRun {
                    text: input[start..end].to_owned(),
                    bold: false,
                    italic: true,
                    underline: false,
                },
            ));
        }
    }
    if let Some(after) = rest.strip_prefix('_')
        && !input[..i].ends_with('_')
        && !after.starts_with('_')
    {
        let start = i + 1;
        if let Some(end) = cursors
            .under
            .next_from(start, |s| input[s..].find('_').map(|r| s + r))
            && end > start
            && !input[end + 1..].starts_with('_')
        {
            let has_lt = cursors
                .lt
                .next_from(start, |s| input[s..].find('<').map(|r| s + r))
                .is_some_and(|p| p < end);
            if !has_lt {
                return Some((
                    end + 1,
                    StyledTextRun {
                        text: input[start..end].to_owned(),
                        bold: false,
                        italic: false,
                        underline: true,
                    },
                ));
            }
        }
    }
    if rest
        .as_bytes()
        .get(..3)
        .is_some_and(|b| b.eq_ignore_ascii_case(b"<u>"))
    {
        let start = i + 3;
        if let Some(end) = cursors
            .close_u
            .next_from(start, |s| find_ascii_ci_from(input, s, b"</u>"))
            && end > start
        {
            let nested_open = cursors
                .open_u
                .next_from(start, |s| find_ascii_ci_from(input, s, b"<u>"))
                .is_some_and(|p| p < end);
            if !nested_open {
                return Some((
                    end + 4,
                    StyledTextRun {
                        text: input[start..end].to_owned(),
                        bold: false,
                        italic: false,
                        underline: true,
                    },
                ));
            }
        }
    }
    None
}
