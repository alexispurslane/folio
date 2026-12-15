//! Shared `DocumentSnapshot -> CommonPublishDoc` driver producing stripped plain-text
//! `textContent`, canonical Markdown, structured blocks with UTF-8 byte-indexed facets, and
//! deduplicated local image paths.

use crate::publish::types::{
    CommonBlock, CommonFacet, CommonListItem, CommonPublishDoc, FacetKind, FacetedText,
    ImageSource,
};
use folio_core::{
    BlockData, DocumentMetadata, DocumentSnapshot, normalize_path_for_autosave_key,
    try_parse_entity_tag_at,
};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use url::Url;

const MAX_INLINE_DEPTH: usize = 8;
const MAX_SLUG_LEN: usize = 80;

/// Extracts a [`CommonPublishDoc`] once from `snapshot` for publishing across any number of
/// target `standard.site` publications.
#[must_use]
pub fn extract_common_publish_doc(
    snapshot: &DocumentSnapshot,
    doc_dir: Option<&Path>,
    fallback_title: &str,
) -> CommonPublishDoc {
    let meta = snapshot.document_metadata();
    let mut extractor = DocExtractor::new(doc_dir);
    for block in snapshot.iter_blocks(0..snapshot.block_count()) {
        if block.omitted {
            continue;
        }
        extractor.visit_block(&block.data);
    }
    extractor.flush_list();

    let title = resolve_title(meta, extractor.first_heading_title.as_deref(), fallback_title);
    let description = resolve_description(meta);
    let tags = resolve_tags(meta);
    let slug = slugify_ascii(&title);
    let markdown = clean_publish_markdown(&extractor.markdown_blocks.join("\n\n"));
    let text_content = extractor.plain_parts.join("\n\n");

    CommonPublishDoc {
        title,
        description,
        tags,
        slug,
        markdown,
        text_content,
        blocks: extractor.blocks,
        local_images: extractor.local_images,
        doc_dir: doc_dir.map(Path::to_path_buf),
    }
}

enum PendingList {
    Bullet(Vec<CommonListItem>),
    Ordered(Vec<CommonListItem>),
    Task(Vec<CommonListItem>),
}

struct DocExtractor<'a> {
    doc_dir: Option<&'a Path>,
    blocks: Vec<CommonBlock>,
    plain_parts: Vec<String>,
    markdown_blocks: Vec<String>,
    numbered_ordinal: usize,
    local_images: Vec<PathBuf>,
    seen_images: BTreeSet<PathBuf>,
    first_heading_title: Option<String>,
    pending_list: Option<PendingList>,
}

impl<'a> DocExtractor<'a> {
    fn new(doc_dir: Option<&'a Path>) -> Self {
        Self {
            doc_dir,
            blocks: Vec::new(),
            plain_parts: Vec::new(),
            markdown_blocks: Vec::new(),
            numbered_ordinal: 0,
            local_images: Vec::new(),
            seen_images: BTreeSet::new(),
            first_heading_title: None,
            pending_list: None,
        }
    }

    fn visit_block(&mut self, data: &BlockData) {
        self.record_markdown_block(data);
        match data {
            BlockData::BulletItem { text } => self.push_bullet_or_task(&text.as_cow()),
            BlockData::NumberedItem { text } => self.push_ordered_item(&text.as_cow()),
            _ => {
                self.flush_list();
                self.visit_non_list_block(data);
            }
        }
    }

    fn record_markdown_block(&mut self, data: &BlockData) {
        if matches!(data, BlockData::NumberedItem { .. }) {
            self.numbered_ordinal += 1;
        } else {
            self.numbered_ordinal = 0;
        }
        match data {
            BlockData::DocumentMetadata(_) => {}
            BlockData::Text { text } if !text.has_non_whitespace() => {}
            BlockData::Heading { text, .. } if text.as_cow().trim().is_empty() => {}
            BlockData::Script { text, .. } | BlockData::BibliographyEntry { text, .. } => {
                let cow = text.as_cow();
                if !cow.trim().is_empty() {
                    self.markdown_blocks.push(cow.into_owned());
                }
            }
            _ => {
                let mut chunk = String::new();
                data.write_markdown(self.numbered_ordinal, &mut chunk);
                if !chunk.trim().is_empty() {
                    self.markdown_blocks.push(chunk);
                }
            }
        }
    }

    fn visit_non_list_block(&mut self, data: &BlockData) {
        match data {
            BlockData::DocumentMetadata(_)
            | BlockData::BulletItem { .. }
            | BlockData::NumberedItem { .. } => {}
            BlockData::Text { text } => self.push_text_or_footnote_def(&text.as_cow()),
            BlockData::BibliographyEntry { text, .. } | BlockData::Script { text, .. } => {
                self.push_paragraph(&text.as_cow());
            }
            BlockData::Heading { level, text } => self.push_heading(*level, &text.as_cow()),
            BlockData::Quote { text } => self.push_blockquote(&text.as_cow()),
            BlockData::Callout { kind, text } => {
                let body = text.as_cow();
                let formatted = if body.trim().is_empty() {
                    format!("**{}**", kind.label())
                } else {
                    format!("**{}:** {}", kind.label(), body.trim())
                };
                self.push_blockquote(&formatted);
            }
            BlockData::Code { language, code } => {
                let code_str = code.as_cow().into_owned();
                let lang = language.trim();
                let language = (!lang.is_empty()).then(|| lang.to_owned());
                if !code_str.trim().is_empty() {
                    self.plain_parts.push(code_str.clone());
                }
                self.blocks.push(CommonBlock::CodeBlock {
                    language,
                    code: code_str,
                });
            }
            BlockData::Latex { tex } => {
                let tex_str = tex.as_cow().into_owned();
                if !tex_str.trim().is_empty() {
                    self.plain_parts.push(tex_str.clone());
                }
                self.blocks.push(CommonBlock::MathBlock { tex: tex_str });
            }
            BlockData::Divider => self.blocks.push(CommonBlock::HorizontalRule),
            BlockData::Image { alt, path, .. } => self.push_image(alt, path),
            BlockData::Video { caption, path, .. } => self.push_video_fallback(caption, path),
            BlockData::Transclusion { target } => {
                if !target.trim().is_empty() {
                    self.push_blockquote(&format!("Included document: {target}"));
                }
            }
            BlockData::Table { headers, rows, .. } => self.push_table(headers, rows),
        }
    }

    fn push_text_or_footnote_def(&mut self, raw: &str) {
        if let Some((label, body_raw)) = try_parse_footnote_def(raw) {
            let body = parse_faceted_text(body_raw);
            if !body.plaintext.trim().is_empty() {
                self.plain_parts.push(format!("[{label}]: {}", body.plaintext));
                self.blocks.push(CommonBlock::FootnoteDef {
                    label: label.to_owned(),
                    body,
                });
                return;
            }
        }
        self.push_paragraph(raw);
    }

    fn push_paragraph(&mut self, raw: &str) {
        let faceted = parse_faceted_text(raw);
        if faceted.plaintext.trim().is_empty() {
            return;
        }
        self.plain_parts.push(faceted.plaintext.clone());
        self.blocks.push(CommonBlock::Paragraph(faceted));
    }

    fn push_heading(&mut self, level: u8, raw: &str) {
        let faceted = parse_faceted_text(raw);
        let trimmed = faceted.plaintext.trim();
        if trimmed.is_empty() {
            return;
        }
        if self.first_heading_title.is_none() {
            self.first_heading_title = Some(trimmed.to_owned());
        }
        self.plain_parts.push(faceted.plaintext.clone());
        self.blocks.push(CommonBlock::Heading {
            level: level.clamp(1, 6),
            text: faceted,
        });
    }

    fn push_blockquote(&mut self, raw: &str) {
        let paragraphs: Vec<FacetedText> = raw
            .split("\n\n")
            .map(parse_faceted_text)
            .filter(|ft| !ft.plaintext.trim().is_empty())
            .collect();
        if paragraphs.is_empty() {
            return;
        }
        let plain: Vec<&str> = paragraphs.iter().map(|p| p.plaintext.as_str()).collect();
        self.plain_parts.push(plain.join("\n"));
        self.blocks.push(CommonBlock::Blockquote { paragraphs });
    }

    fn push_bullet_or_task(&mut self, raw: &str) {
        if let Some((checked, body)) = strip_task_prefix(raw) {
            let item = CommonListItem {
                text: parse_faceted_text(body),
                checked: Some(checked),
            };
            match &mut self.pending_list {
                Some(PendingList::Task(items)) => items.push(item),
                _ => {
                    self.flush_list();
                    self.pending_list = Some(PendingList::Task(vec![item]));
                }
            }
        } else {
            let item = CommonListItem {
                text: parse_faceted_text(raw),
                checked: None,
            };
            match &mut self.pending_list {
                Some(PendingList::Bullet(items)) => items.push(item),
                _ => {
                    self.flush_list();
                    self.pending_list = Some(PendingList::Bullet(vec![item]));
                }
            }
        }
    }

    fn push_ordered_item(&mut self, raw: &str) {
        let item = CommonListItem {
            text: parse_faceted_text(raw),
            checked: None,
        };
        match &mut self.pending_list {
            Some(PendingList::Ordered(items)) => items.push(item),
            _ => {
                self.flush_list();
                self.pending_list = Some(PendingList::Ordered(vec![item]));
            }
        }
    }

    fn flush_list(&mut self) {
        let Some(list) = self.pending_list.take() else {
            return;
        };
        let (plain, block) = match list {
            PendingList::Bullet(items) => {
                (join_list_plain(&items), CommonBlock::BulletList { items })
            }
            PendingList::Ordered(items) => (
                join_list_plain(&items),
                CommonBlock::OrderedList { start: 1, items },
            ),
            PendingList::Task(items) => (join_list_plain(&items), CommonBlock::TaskList { items }),
        };
        if !plain.is_empty() {
            self.plain_parts.push(plain);
        }
        self.blocks.push(block);
    }

    fn push_image(&mut self, alt: &str, path: &str) {
        let trimmed_path = path.trim();
        if trimmed_path.is_empty() {
            return;
        }
        let source = if is_remote_url(trimmed_path) {
            ImageSource::RemoteUrl(trimmed_path.to_owned())
        } else {
            let resolved = resolve_local_image_path(trimmed_path, self.doc_dir);
            if self.seen_images.insert(resolved.clone()) {
                self.local_images.push(resolved.clone());
            }
            ImageSource::LocalFile(resolved)
        };
        let clean_alt = alt.trim().to_owned();
        if !clean_alt.is_empty() {
            self.plain_parts.push(clean_alt.clone());
        }
        self.blocks.push(CommonBlock::Image {
            source,
            alt: clean_alt,
        });
    }

    fn push_video_fallback(&mut self, caption: &str, path: &str) {
        let trimmed_path = path.trim();
        let trimmed_caption = caption.trim();
        if trimmed_path.is_empty() && trimmed_caption.is_empty() {
            return;
        }
        let label = if trimmed_caption.is_empty() {
            trimmed_path
        } else {
            trimmed_caption
        };
        let mut faceted = parse_faceted_text(label);
        if is_safe_http_url(trimmed_path) && !faceted.plaintext.is_empty() {
            faceted.facets.push(CommonFacet {
                byte_start: 0,
                byte_end: faceted.plaintext.len(),
                kind: FacetKind::Link(trimmed_path.to_owned()),
            });
            normalize_facets(&mut faceted.facets, faceted.plaintext.len());
        }
        if !faceted.plaintext.trim().is_empty() {
            self.plain_parts.push(faceted.plaintext.clone());
            self.blocks.push(CommonBlock::Paragraph(faceted));
        }
    }

    fn push_table(&mut self, headers: &[String], rows: &[Vec<String>]) {
        let mut parsed_headers = Vec::with_capacity(headers.len());
        let mut plain_lines = Vec::new();
        if !headers.is_empty() {
            let mut header_plain = Vec::with_capacity(headers.len());
            for cell in headers {
                let ft = parse_faceted_text(cell);
                header_plain.push(ft.plaintext.clone());
                parsed_headers.push(ft);
            }
            plain_lines.push(header_plain.join(" | "));
        }
        let mut parsed_rows = Vec::with_capacity(rows.len());
        for row in rows {
            let mut parsed_row = Vec::with_capacity(row.len());
            let mut row_plain = Vec::with_capacity(row.len());
            for cell in row {
                let ft = parse_faceted_text(cell);
                row_plain.push(ft.plaintext.clone());
                parsed_row.push(ft);
            }
            plain_lines.push(row_plain.join(" | "));
            parsed_rows.push(parsed_row);
        }
        if parsed_headers.is_empty() && parsed_rows.is_empty() {
            return;
        }
        self.plain_parts.push(plain_lines.join("\n"));
        self.blocks.push(CommonBlock::Table {
            headers: parsed_headers,
            rows: parsed_rows,
        });
    }
}

fn join_list_plain(items: &[CommonListItem]) -> String {
    items
        .iter()
        .map(|item| item.text.plaintext.trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn strip_task_prefix(raw: &str) -> Option<(bool, &str)> {
    let trimmed = raw.trim_start();
    if let Some(rest) = trimmed.strip_prefix("[ ] ") {
        Some((false, rest))
    } else if trimmed == "[ ]" {
        Some((false, ""))
    } else if let Some(rest) = trimmed
        .strip_prefix("[x] ")
        .or_else(|| trimmed.strip_prefix("[X] "))
    {
        Some((true, rest))
    } else if trimmed == "[x]" || trimmed == "[X]" {
        Some((true, ""))
    } else {
        None
    }
}

fn resolve_title(
    meta: Option<&DocumentMetadata>,
    first_heading: Option<&str>,
    fallback_title: &str,
) -> String {
    if let Some(title) = meta
        .map(|m| m.title.trim())
        .filter(|s| !s.is_empty())
    {
        return title.to_owned();
    }
    if let Some(heading) = first_heading.map(str::trim).filter(|s| !s.is_empty()) {
        return heading.to_owned();
    }
    let stripped = strip_markdown_extension(fallback_title.trim()).trim();
    if stripped.is_empty() {
        "Untitled".to_owned()
    } else {
        stripped.to_owned()
    }
}

fn strip_markdown_extension(name: &str) -> &str {
    let bytes = name.as_bytes();
    for ext in [b".markdown".as_slice(), b".md".as_slice()] {
        if bytes.len() >= ext.len()
            && bytes[bytes.len() - ext.len()..].eq_ignore_ascii_case(ext)
        {
            return &name[..bytes.len() - ext.len()];
        }
    }
    name
}

fn resolve_description(meta: Option<&DocumentMetadata>) -> Option<String> {
    let meta = meta?;
    let sub = meta.subtitle.trim();
    if !sub.is_empty() {
        return Some(sub.to_owned());
    }
    let abs = meta.abstract_text.trim();
    if !abs.is_empty() {
        return Some(abs.to_owned());
    }
    None
}

fn resolve_tags(meta: Option<&DocumentMetadata>) -> Vec<String> {
    let Some(meta) = meta else {
        return Vec::new();
    };
    let mut tags = Vec::new();
    let mut seen = BTreeSet::new();
    for raw in meta.keywords.split([',', ';']) {
        let cleaned = raw.trim().trim_start_matches('#').trim();
        if !cleaned.is_empty() && seen.insert(cleaned.to_lowercase()) {
            tags.push(cleaned.to_owned());
        }
    }
    tags
}

/// Converts a document title into a URL-safe ASCII slug capped at `MAX_SLUG_LEN` bytes.
#[must_use]
pub fn slugify_ascii(title: &str) -> String {
    let mut slug = String::new();
    let mut pending_dash = false;

    for ch in title.chars() {
        if ch.is_ascii_alphanumeric() {
            if pending_dash && !slug.is_empty() {
                if slug.len() + 1 >= MAX_SLUG_LEN {
                    break;
                }
                slug.push('-');
            }
            if slug.len() >= MAX_SLUG_LEN {
                break;
            }
            slug.push(ch.to_ascii_lowercase());
            pending_dash = false;
        } else if !slug.is_empty() {
            pending_dash = true;
        }
    }

    let trimmed = slug.trim_end_matches('-');
    if trimmed.is_empty() {
        "post".to_owned()
    } else {
        trimmed.to_owned()
    }
}

pub(crate) fn is_remote_url(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case(b"http://"))
        || bytes
            .get(..8)
            .is_some_and(|p| p.eq_ignore_ascii_case(b"https://"))
}

pub(crate) fn is_safe_link_uri(raw: &str) -> bool {
    let trimmed = raw.trim();
    let Ok(parsed) = Url::parse(trimmed) else {
        return false;
    };
    match parsed.scheme() {
        "http" | "https" => parsed.host_str().is_some(),
        "mailto" => !parsed.path().trim().is_empty(),
        _ => false,
    }
}

pub(crate) fn is_safe_http_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    let Ok(parsed) = Url::parse(trimmed) else {
        return false;
    };
    matches!(parsed.scheme(), "http" | "https") && parsed.host_str().is_some()
}

pub(crate) fn resolve_local_image_path(raw: &str, doc_dir: Option<&Path>) -> PathBuf {
    let p = Path::new(raw);
    let joined = if p.is_absolute() {
        p.to_path_buf()
    } else if let Some(dir) = doc_dir {
        dir.join(p)
    } else {
        p.to_path_buf()
    };
    normalize_path_for_autosave_key(&joined)
}

fn clean_publish_markdown(raw_md: &str) -> String {
    let mut kept_lines: Vec<&str> = Vec::new();
    let mut fence: Option<(u8, usize)> = None;
    let mut in_folio_comment = false;

    for line in raw_md.lines() {
        let trimmed = line.trim();
        if let Some((ch, len)) = fence {
            kept_lines.push(line);
            if is_fence_close(trimmed, ch, len) {
                fence = None;
            }
            continue;
        }
        if in_folio_comment {
            if let Some(end_idx) = line.find("-->") {
                in_folio_comment = false;
                let after = line[end_idx + 3..].trim_start();
                if !after.is_empty() {
                    kept_lines.push(after);
                }
            }
            continue;
        }
        if let Some(opened) = parse_fence_open(trimmed) {
            fence = Some(opened);
            kept_lines.push(line);
            continue;
        }
        if trimmed.starts_with("<!-- folio:") {
            if let Some(end_idx) = line.find("-->") {
                let after = line[end_idx + 3..].trim_start();
                if !after.is_empty() {
                    kept_lines.push(after);
                }
            } else {
                in_folio_comment = true;
            }
            continue;
        }
        kept_lines.push(line);
    }

    collapse_blank_lines(&kept_lines)
}

pub(crate) fn parse_fence_open(trimmed: &str) -> Option<(u8, usize)> {
    let first = *trimmed.as_bytes().first()?;
    if first != b'`' && first != b'~' {
        return None;
    }
    let count = trimmed.bytes().take_while(|&b| b == first).count();
    (count >= 3).then_some((first, count))
}

pub(crate) fn is_fence_close(trimmed: &str, ch: u8, min_len: usize) -> bool {
    let count = trimmed.bytes().take_while(|&b| b == ch).count();
    count >= min_len && trimmed[count..].trim().is_empty()
}

fn collapse_blank_lines(lines: &[&str]) -> String {
    let mut out = Vec::with_capacity(lines.len());
    let mut prev_blank = true;
    let mut fence: Option<(u8, usize)> = None;
    for &line in lines {
        let trimmed = line.trim();
        if let Some((ch, len)) = fence {
            out.push(line);
            if is_fence_close(trimmed, ch, len) {
                fence = None;
            }
            prev_blank = false;
            continue;
        }
        if let Some(opened) = parse_fence_open(trimmed) {
            fence = Some(opened);
            out.push(line);
            prev_blank = false;
            continue;
        }
        let blank = trimmed.is_empty();
        if blank && prev_blank {
            continue;
        }
        out.push(line);
        prev_blank = blank;
    }
    while out.last().is_some_and(|l| l.trim().is_empty()) {
        out.pop();
    }
    out.join("\n")
}

// ---------------------------------------------------------------------------
// Recursive UTF-8 byte-indexed inline Markdown -> `FacetedText` parser
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct InlineCtx {
    depth: usize,
    inside_link: bool,
}

impl InlineCtx {
    const fn nested(self, inside_link: bool) -> Self {
        Self {
            depth: self.depth + 1,
            inside_link: self.inside_link || inside_link,
        }
    }
}

/// Bitmask tracking unclosed inline delimiters already scanned to EOF in the current slice,
/// preventing O(N^2) rescans on pathological inputs with thousands of unclosed markers.
#[derive(Default)]
struct NoCloseMask(u32);

impl NoCloseMask {
    const DOLLAR: u32 = 1 << 0;
    const TILDE: u32 = 1 << 1;
    const ANGLE: u32 = 1 << 2;
    const LINK_CLOSE: u32 = 1 << 3;
    const TICK_BASE: u32 = 4; // bits 4..11 for backtick lengths 1..=8
    const STAR_BASE: u32 = 12; // bits 12..14 for * lengths 1..=3
    const UNDER_BASE: u32 = 15; // bits 15..17 for _ lengths 1..=3

    fn has(&self, bit: u32) -> bool {
        (self.0 & bit) != 0
    }

    fn set(&mut self, bit: u32) {
        self.0 |= bit;
    }

    fn tick_bit(len: usize) -> Option<u32> {
        (1..=8).contains(&len).then(|| 1u32 << (Self::TICK_BASE + (len as u32 - 1)))
    }

    fn emph_bit(delim: u8, len: usize) -> Option<u32> {
        let base = if delim == b'*' {
            Self::STAR_BASE
        } else {
            Self::UNDER_BASE
        };
        (1..=3).contains(&len).then(|| 1u32 << (base + (len as u32 - 1)))
    }
}

struct FacetBuilder {
    plaintext: String,
    facets: Vec<CommonFacet>,
}

impl FacetBuilder {
    fn new(capacity: usize) -> Self {
        Self {
            plaintext: String::with_capacity(capacity),
            facets: Vec::new(),
        }
    }

    fn parse(&mut self, text: &str, ctx: InlineCtx) {
        if ctx.depth >= MAX_INLINE_DEPTH {
            self.plaintext.push_str(text);
            return;
        }
        let mut no_close = NoCloseMask::default();
        let mut i = 0usize;
        while i < text.len() {
            if let Some(next_i) = self.try_parse_token(text, i, ctx, &mut no_close) {
                i = next_i;
                continue;
            }
            let ch = text[i..].chars().next().expect("valid UTF-8 char");
            self.plaintext.push(ch);
            i += ch.len_utf8();
        }
    }

    fn try_parse_token(
        &mut self,
        text: &str,
        i: usize,
        ctx: InlineCtx,
        no_close: &mut NoCloseMask,
    ) -> Option<usize> {
        let bytes = text.as_bytes();
        match bytes[i] {
            b'\\' => self.try_parse_escape(text, i),
            b'`' => self.try_parse_code(text, i, no_close),
            b'$' if bytes.get(i + 1) != Some(&b'$') => self.try_parse_inline_math(text, i, no_close),
            b'!' if bytes.get(i + 1) == Some(&b'[') => self.try_parse_inline_image(text, i, no_close),
            b'[' => self.try_parse_bracket(text, i, ctx, no_close),
            b'~' if bytes.get(i + 1) == Some(&b'~') => {
                self.try_parse_strikethrough(text, i, ctx, no_close)
            }
            b'<' => self.try_parse_angle_or_underline(text, i, ctx, no_close),
            b'h' | b'H' if !ctx.inside_link => self.try_parse_bare_url(text, i),
            b'*' | b'_' => self.try_parse_emphasis(text, i, ctx, no_close),
            _ => None,
        }
    }

    fn try_parse_escape(&mut self, text: &str, i: usize) -> Option<usize> {
        let next = text.get(i + 1..)?.chars().next()?;
        if next.is_ascii_punctuation() {
            self.plaintext.push(next);
            Some(i + 1 + next.len_utf8())
        } else {
            None
        }
    }

    fn try_parse_code(&mut self, text: &str, i: usize, no_close: &mut NoCloseMask) -> Option<usize> {
        let bytes = text.as_bytes();
        let ticks = count_leading_byte(&bytes[i..], b'`');
        if let Some(bit) = NoCloseMask::tick_bit(ticks)
            && no_close.has(bit)
        {
            return None;
        }
        let content_start = i + ticks;
        let Some(close_pos) = find_closing_ticks(bytes, content_start, ticks) else {
            if let Some(bit) = NoCloseMask::tick_bit(ticks) {
                no_close.set(bit);
            }
            return None;
        };
        let start = self.plaintext.len();
        self.plaintext.push_str(&text[content_start..close_pos]);
        let end = self.plaintext.len();
        if end > start {
            self.facets.push(CommonFacet {
                byte_start: start,
                byte_end: end,
                kind: FacetKind::Code,
            });
        }
        Some(close_pos + ticks)
    }

    fn try_parse_inline_math(
        &mut self,
        text: &str,
        i: usize,
        no_close: &mut NoCloseMask,
    ) -> Option<usize> {
        if no_close.has(NoCloseMask::DOLLAR) {
            return None;
        }
        let bytes = text.as_bytes();
        let content_start = i + 1;
        if content_start >= bytes.len() || bytes[content_start].is_ascii_whitespace() {
            return None;
        }
        let Some(close_pos) = find_closing_dollar(text, bytes, content_start) else {
            no_close.set(NoCloseMask::DOLLAR);
            return None;
        };
        if close_pos == content_start {
            return None;
        }
        let tex = &text[content_start..close_pos];
        let start = self.plaintext.len();
        self.plaintext.push_str(tex);
        let end = self.plaintext.len();
        if end > start {
            self.facets.push(CommonFacet {
                byte_start: start,
                byte_end: end,
                kind: FacetKind::InlineMath {
                    tex: tex.to_owned(),
                },
            });
        }
        Some(close_pos + 1)
    }

    fn try_parse_inline_image(
        &mut self,
        text: &str,
        i: usize,
        no_close: &mut NoCloseMask,
    ) -> Option<usize> {
        if no_close.has(NoCloseMask::LINK_CLOSE) {
            return None;
        }
        let Some((alt_range, _, raw_end)) = parse_bracket_paren(text, i + 1) else {
            if !text[i + 1..].contains("](") {
                no_close.set(NoCloseMask::LINK_CLOSE);
            }
            return None;
        };
        self.plaintext.push_str(&text[alt_range]);
        Some(raw_end)
    }

    fn try_parse_bracket(
        &mut self,
        text: &str,
        i: usize,
        ctx: InlineCtx,
        no_close: &mut NoCloseMask,
    ) -> Option<usize> {
        let bytes = text.as_bytes();
        if bytes.get(i + 1) == Some(&b'[')
            && let Some(tag) = try_parse_entity_tag_at(text, i)
        {
            self.plaintext.push_str(&text[tag.display_range]);
            return Some(tag.raw_range.end);
        }
        if let Some((label, raw_end)) = try_parse_footnote_label(text, i) {
            let start = self.plaintext.len();
            self.plaintext.push('[');
            self.plaintext.push_str(label);
            self.plaintext.push(']');
            let end = self.plaintext.len();
            self.facets.push(CommonFacet {
                byte_start: start,
                byte_end: end,
                kind: FacetKind::FootnoteRef(label.to_owned()),
            });
            return Some(raw_end);
        }
        if ctx.inside_link || no_close.has(NoCloseMask::LINK_CLOSE) {
            return None;
        }
        let Some((label_range, url_range, raw_end)) = parse_bracket_paren(text, i) else {
            if !text[i..].contains("](") {
                no_close.set(NoCloseMask::LINK_CLOSE);
            }
            return None;
        };
        let (dest, _) = split_markdown_dest_and_title(&text[url_range]);
        let start = self.plaintext.len();
        self.parse(&text[label_range], ctx.nested(true));
        let end = self.plaintext.len();
        if end > start && is_safe_link_uri(dest) {
            self.facets.push(CommonFacet {
                byte_start: start,
                byte_end: end,
                kind: FacetKind::Link(dest.to_owned()),
            });
        }
        Some(raw_end)
    }

    fn try_parse_strikethrough(
        &mut self,
        text: &str,
        i: usize,
        ctx: InlineCtx,
        no_close: &mut NoCloseMask,
    ) -> Option<usize> {
        if no_close.has(NoCloseMask::TILDE) {
            return None;
        }
        let content_start = i + 2;
        let Some(close_pos) = find_closing_double_tilde(text, text.as_bytes(), content_start)
        else {
            no_close.set(NoCloseMask::TILDE);
            return None;
        };
        if close_pos == content_start {
            return None;
        }
        let start = self.plaintext.len();
        self.parse(&text[content_start..close_pos], ctx.nested(false));
        let end = self.plaintext.len();
        if end > start {
            self.facets.push(CommonFacet {
                byte_start: start,
                byte_end: end,
                kind: FacetKind::Strikethrough,
            });
        }
        Some(close_pos + 2)
    }

    fn try_parse_angle_or_underline(
        &mut self,
        text: &str,
        i: usize,
        ctx: InlineCtx,
        no_close: &mut NoCloseMask,
    ) -> Option<usize> {
        if no_close.has(NoCloseMask::ANGLE) {
            return None;
        }
        if let Some(open) = text.get(i..i + 3)
            && open.eq_ignore_ascii_case("<u>")
            && let Some(close_pos) = find_case_insensitive_close_u(text, i + 3)
        {
            let start = self.plaintext.len();
            self.parse(&text[i + 3..close_pos], ctx.nested(false));
            let end = self.plaintext.len();
            if end > start {
                self.facets.push(CommonFacet {
                    byte_start: start,
                    byte_end: end,
                    kind: FacetKind::Underline,
                });
            }
            return Some(close_pos + 4);
        }
        if ctx.inside_link {
            return None;
        }
        let rest = text.get(i + 1..)?;
        let Some(close_rel) = rest.find('>') else {
            no_close.set(NoCloseMask::ANGLE);
            return None;
        };
        let inner = &rest[..close_rel];
        if inner.is_empty()
            || inner.contains('<')
            || inner.chars().any(char::is_whitespace)
            || !is_safe_link_uri(inner)
        {
            return None;
        }
        let start = self.plaintext.len();
        self.plaintext.push_str(inner);
        let end = self.plaintext.len();
        self.facets.push(CommonFacet {
            byte_start: start,
            byte_end: end,
            kind: FacetKind::Link(inner.to_owned()),
        });
        Some(i + 1 + close_rel + 1)
    }

    fn try_parse_bare_url(&mut self, text: &str, i: usize) -> Option<usize> {
        let bytes = text.as_bytes();
        if text[..i]
            .chars()
            .next_back()
            .is_some_and(char::is_alphanumeric)
        {
            return None;
        }
        let rest = &text[i..];
        if !is_remote_url(rest) {
            return None;
        }
        let scheme_len = if rest
            .as_bytes()
            .get(..8)
            .is_some_and(|p| p.eq_ignore_ascii_case(b"https://"))
        {
            8
        } else {
            7
        };
        let mut end = text.len();
        for (rel, ch) in text[i + scheme_len..].char_indices() {
            if is_bare_url_stop_char(ch) {
                end = i + scheme_len + rel;
                break;
            }
        }
        let trimmed_end = trim_trailing_url_punct(bytes, i, end);
        if trimmed_end <= i + scheme_len {
            return None;
        }
        let url = &text[i..trimmed_end];
        if !is_safe_link_uri(url) {
            return None;
        }
        let start = self.plaintext.len();
        self.plaintext.push_str(url);
        let plain_end = self.plaintext.len();
        self.facets.push(CommonFacet {
            byte_start: start,
            byte_end: plain_end,
            kind: FacetKind::Link(url.to_owned()),
        });
        Some(trimmed_end)
    }

    fn try_parse_emphasis(
        &mut self,
        text: &str,
        i: usize,
        ctx: InlineCtx,
        no_close: &mut NoCloseMask,
    ) -> Option<usize> {
        let bytes = text.as_bytes();
        let delim = bytes[i];
        if delim == b'_'
            && text[..i]
                .chars()
                .next_back()
                .is_some_and(char::is_alphanumeric)
        {
            return None;
        }
        let total_run = count_leading_byte(&bytes[i..], delim).min(3);
        let (run_len, close_pos) = (1..=total_run).rev().find_map(|candidate| {
            let bit = NoCloseMask::emph_bit(delim, candidate);
            if bit.is_some_and(|b| no_close.has(b)) {
                return None;
            }
            let content_start = i + candidate;
            if content_start >= bytes.len() || bytes[content_start].is_ascii_whitespace() {
                return None;
            }
            match find_closing_emphasis(text, bytes, content_start, delim, candidate) {
                Some(pos) => Some((candidate, pos)),
                None => {
                    if let Some(b) = bit {
                        no_close.set(b);
                    }
                    None
                }
            }
        })?;
        let content_start = i + run_len;
        let start = self.plaintext.len();
        self.parse(&text[content_start..close_pos], ctx.nested(false));
        let end = self.plaintext.len();
        if end > start {
            match run_len {
                3 => {
                    self.facets.push(CommonFacet {
                        byte_start: start,
                        byte_end: end,
                        kind: FacetKind::Bold,
                    });
                    self.facets.push(CommonFacet {
                        byte_start: start,
                        byte_end: end,
                        kind: FacetKind::Italic,
                    });
                }
                2 => self.facets.push(CommonFacet {
                    byte_start: start,
                    byte_end: end,
                    kind: FacetKind::Bold,
                }),
                _ => self.facets.push(CommonFacet {
                    byte_start: start,
                    byte_end: end,
                    kind: FacetKind::Italic,
                }),
            }
        }
        Some(close_pos + run_len)
    }
}

fn parse_faceted_text(input: &str) -> FacetedText {
    let mut builder = FacetBuilder::new(input.len());
    builder.parse(
        input,
        InlineCtx {
            depth: 0,
            inside_link: false,
        },
    );
    normalize_facets(&mut builder.facets, builder.plaintext.len());
    FacetedText {
        plaintext: builder.plaintext,
        facets: builder.facets,
    }
}

fn normalize_facets(facets: &mut Vec<CommonFacet>, plaintext_len: usize) {
    facets.retain(|f| f.byte_start < f.byte_end && f.byte_end <= plaintext_len);
    facets.sort_by(|a, b| {
        a.byte_start
            .cmp(&b.byte_start)
            .then_with(|| a.byte_end.cmp(&b.byte_end))
            .then_with(|| facet_kind_rank(&a.kind).cmp(&facet_kind_rank(&b.kind)))
    });
    facets.dedup();
}

const fn facet_kind_rank(kind: &FacetKind) -> u8 {
    match kind {
        FacetKind::Bold => 0,
        FacetKind::Italic => 1,
        FacetKind::Underline => 2,
        FacetKind::Code => 3,
        FacetKind::Strikethrough => 4,
        FacetKind::Link(_) => 5,
        FacetKind::InlineMath { .. } => 6,
        FacetKind::FootnoteRef(_) => 7,
    }
}

fn try_parse_footnote_def(raw: &str) -> Option<(&str, &str)> {
    let trimmed = raw.trim_start();
    let rest = trimmed.strip_prefix("[^")?;
    let close = rest.find("]:")?;
    let label = &rest[..close];
    let valid = !label.is_empty()
        && !label.chars().any(char::is_whitespace)
        && !label.contains(['[', ']']);
    if !valid {
        return None;
    }
    let body = rest[close + 2..].trim_start();
    Some((label, body))
}

fn try_parse_footnote_label(text: &str, i: usize) -> Option<(&str, usize)> {
    let rest = text.get(i..)?.strip_prefix("[^")?;
    let close = rest.find(']')?;
    let label = &rest[..close];
    let after = i + 2 + close + 1;
    let valid = !label.is_empty()
        && !label.chars().any(char::is_whitespace)
        && !label.contains('[')
        && text.as_bytes().get(after) != Some(&b':');
    valid.then_some((label, after))
}

fn find_closing_ticks(bytes: &[u8], start: usize, expected: usize) -> Option<usize> {
    let mut pos = start;
    while pos < bytes.len() {
        if bytes[pos] != b'`' {
            pos += 1;
            continue;
        }
        let run = count_leading_byte(&bytes[pos..], b'`');
        if run == expected {
            return Some(pos);
        }
        pos += run;
    }
    None
}

fn count_leading_byte(slice: &[u8], needle: u8) -> usize {
    slice.iter().take_while(|&&b| b == needle).count()
}

fn advance_escaped_byte(text: &str, backslash_pos: usize) -> usize {
    let next_start = backslash_pos + 1;
    let step = text
        .get(next_start..)
        .and_then(|rest| rest.chars().next())
        .map_or(0, char::len_utf8);
    next_start + step
}

/// Scans `text` forward from `start`, skipping backslash escapes and inline backtick code spans,
/// until `check(pos)` returns `Some(hit)` (match) or `None` with an explicit step advance.
fn scan_inline_skipping_code<F>(text: &str, start: usize, mut check: F) -> Option<usize>
where
    F: FnMut(usize) -> ScanAction,
{
    let bytes = text.as_bytes();
    let mut pos = start;
    while pos < bytes.len() {
        if bytes[pos] == b'\\' {
            pos = advance_escaped_byte(text, pos);
            continue;
        }
        if bytes[pos] == b'`' {
            let ticks = count_leading_byte(&bytes[pos..], b'`');
            pos = find_closing_ticks(bytes, pos + ticks, ticks)
                .map_or(pos + ticks, |close| close + ticks);
            continue;
        }
        match check(pos) {
            ScanAction::Match(hit) => return Some(hit),
            ScanAction::Advance(step) => pos += step,
        }
    }
    None
}

enum ScanAction {
    Match(usize),
    Advance(usize),
}

fn find_closing_dollar(text: &str, bytes: &[u8], start: usize) -> Option<usize> {
    let mut pos = start;
    while pos < bytes.len() {
        match bytes[pos] {
            b'\\' => pos = advance_escaped_byte(text, pos),
            b'\n' => return None,
            b'$' if !bytes[pos - 1].is_ascii_whitespace() => return Some(pos),
            _ => pos += 1,
        }
    }
    None
}

fn find_closing_double_tilde(text: &str, bytes: &[u8], start: usize) -> Option<usize> {
    scan_inline_skipping_code(text, start, |pos| {
        if bytes[pos] == b'~' && bytes.get(pos + 1) == Some(&b'~') {
            ScanAction::Match(pos)
        } else {
            ScanAction::Advance(1)
        }
    })
}

fn find_closing_emphasis(
    text: &str,
    bytes: &[u8],
    start: usize,
    delim: u8,
    run_len: usize,
) -> Option<usize> {
    let mut inner_open = 0usize;
    scan_inline_skipping_code(text, start, |pos| {
        if bytes[pos] != delim {
            return ScanAction::Advance(1);
        }
        let run = count_leading_byte(&bytes[pos..], delim);
        let can_close = pos > start
            && !bytes[pos - 1].is_ascii_whitespace()
            && (delim != b'_'
                || !text[pos + run..]
                    .chars()
                    .next()
                    .is_some_and(char::is_alphanumeric));
        let can_open = pos + run < bytes.len()
            && !bytes[pos + run].is_ascii_whitespace()
            && (delim != b'_'
                || pos == start
                || !text[..pos]
                    .chars()
                    .next_back()
                    .is_some_and(char::is_alphanumeric));

        if can_close {
            if run >= inner_open + run_len {
                return ScanAction::Match(pos + inner_open);
            }
            if inner_open > 0 {
                inner_open = inner_open.saturating_sub(run);
            }
            return ScanAction::Advance(run);
        }
        if can_open {
            inner_open += run;
        }
        ScanAction::Advance(run)
    })
}

fn find_case_insensitive_close_u(text: &str, start: usize) -> Option<usize> {
    let rest = text.get(start..)?;
    let rel = rest
        .as_bytes()
        .windows(4)
        .position(|w| w.eq_ignore_ascii_case(b"</u>"))?;
    (rel > 0).then_some(start + rel)
}

pub(crate) fn parse_bracket_paren(
    text: &str,
    open_bracket: usize,
) -> Option<(std::ops::Range<usize>, std::ops::Range<usize>, usize)> {
    let bytes = text.as_bytes();
    let mut bracket_depth = 0usize;
    let close_bracket = scan_inline_skipping_code(text, open_bracket + 1, |pos| match bytes[pos] {
        b'[' => {
            bracket_depth += 1;
            ScanAction::Advance(1)
        }
        b']' => {
            if bracket_depth == 0 {
                ScanAction::Match(pos)
            } else {
                bracket_depth -= 1;
                ScanAction::Advance(1)
            }
        }
        _ => ScanAction::Advance(1),
    })?;
    if bytes.get(close_bracket + 1) != Some(&b'(') {
        return None;
    }
    let dest_start = close_bracket + 2;
    let close_paren = find_matching_close_paren(text, bytes, dest_start)?;
    Some((
        (open_bracket + 1)..close_bracket,
        dest_start..close_paren,
        close_paren + 1,
    ))
}

fn find_matching_close_paren(text: &str, bytes: &[u8], start: usize) -> Option<usize> {
    let mut pos = start;
    let mut paren_depth = 0usize;
    let mut in_quote: Option<u8> = None;

    while pos < bytes.len() {
        let b = bytes[pos];
        if b == b'\\' {
            pos = advance_escaped_byte(text, pos);
            continue;
        }
        if let Some(q) = in_quote {
            if b == q {
                in_quote = None;
            }
            pos += 1;
            continue;
        }
        match b {
            b'"' | b'\'' if pos > start && bytes[pos - 1].is_ascii_whitespace() => {
                in_quote = Some(b);
            }
            b'(' => paren_depth += 1,
            b')' => {
                if paren_depth == 0 {
                    return Some(pos);
                }
                paren_depth -= 1;
            }
            _ => {}
        }
        pos += 1;
    }
    None
}

/// Splits Markdown `(dest "optional title")` into `(destination, optional_raw_title)`,
/// unwrapping `<...>` destinations and stripping trailing `"..."` / `'...'` link titles.
pub(crate) fn split_markdown_dest_and_title(raw_inner: &str) -> (&str, Option<&str>) {
    let trimmed = raw_inner.trim();
    if let Some(after_lt) = trimmed.strip_prefix('<')
        && let Some(gt) = after_lt.find('>')
    {
        let dest = &after_lt[..gt];
        let rest = after_lt[gt + 1..].trim();
        let title = (!rest.is_empty()).then_some(rest);
        return (dest, title);
    }

    let bytes = trimmed.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if b.is_ascii_whitespace() {
            let tail = trimmed[idx..].trim();
            if is_quoted_link_title(tail) {
                return (trimmed[..idx].trim_end(), Some(tail));
            }
        }
    }
    (trimmed, None)
}

fn is_quoted_link_title(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() >= 2
        && ((bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\''))
}

fn is_bare_url_stop_char(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(ch, '<' | '>' | '"' | '\'')
        || matches!(
            ch as u32,
            0x2018..=0x201F
                | 0x3000..=0x303F
                | 0xFF01..=0xFF0F
                | 0xFF1A..=0xFF20
                | 0xFF3B..=0xFF40
                | 0xFF5B..=0xFF65
        )
}

fn trim_trailing_url_punct(bytes: &[u8], start: usize, mut end: usize) -> usize {
    const CLOSERS: [(u8, u8); 3] = [(b'(', b')'), (b'[', b']'), (b'{', b'}')];
    while end > start {
        let slice = &bytes[start..end];
        let last = slice[slice.len() - 1];
        let is_punct = matches!(last, b'.' | b',' | b'!' | b'?' | b':' | b';' | b'\'' | b'"');
        let is_unmatched = CLOSERS.iter().any(|&(open, close)| {
            last == close && count_byte(slice, close) > count_byte(slice, open)
        });
        if is_punct || is_unmatched {
            end -= 1;
        } else {
            break;
        }
    }
    end
}

fn count_byte(slice: &[u8], target: u8) -> usize {
    slice.iter().filter(|&&b| b == target).count()
}
