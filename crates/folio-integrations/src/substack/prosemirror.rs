//! Pure `CommonPublishDoc -> Substack ProseMirror JSON` converter (`draft_body`), image
//! placeholder queue, footnote numbering, and pre-publish fallback analysis.

use crate::IntegrationError;
use crate::publish::common_doc::{is_safe_http_url, is_safe_link_uri};
use crate::publish::{
    CommonBlock, CommonFacet, CommonListItem, CommonPublishDoc, FacetKind, FacetedText,
    ImageSource,
};
use crate::substack::inline_math::{InlineMathFallback, convert_inline_math_for_substack};
use crate::substack::types::{
    RasterizedBlockImage, SUBSTACK_LATEX_MAX_CHARS, SubstackConversionNotice,
    SubstackDraftPayload, SubstackImagePayload, normalize_substack_publication_url,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

const MAX_LOCAL_IMAGE_BYTES: usize = 20 * 1024 * 1024;

/// Inputs for converting a [`CommonPublishDoc`] into a [`SubstackDraftPayload`].
pub struct SubstackBuildArgs<'a> {
    pub doc: &'a CommonPublishDoc,
    pub publication_url: &'a str,
    pub existing_draft_id: Option<&'a str>,
    pub rasterized_blocks: &'a BTreeMap<usize, RasterizedBlockImage>,
}

/// Inspects `doc` and returns the deterministic Substack fallback notice before publishing.
#[must_use]
pub fn analyze_substack_conversions(doc: &CommonPublishDoc) -> SubstackConversionNotice {
    let mut notice = SubstackConversionNotice::default();
    for block in &doc.blocks {
        count_block_conversions(block, &mut notice);
    }
    notice
}

fn count_block_conversions(block: &CommonBlock, notice: &mut SubstackConversionNotice) {
    match block {
        CommonBlock::Paragraph(ft)
        | CommonBlock::Heading { text: ft, .. }
        | CommonBlock::FootnoteDef { body: ft, .. } => count_inline_math_facets(ft, notice),
        CommonBlock::Blockquote { paragraphs } => {
            for p in paragraphs {
                count_inline_math_facets(p, notice);
            }
        }
        CommonBlock::BulletList { items }
        | CommonBlock::OrderedList { items, .. }
        | CommonBlock::TaskList { items } => {
            for item in items {
                count_inline_math_facets(&item.text, notice);
            }
        }
        CommonBlock::Table { .. } => {
            notice.rasterized_table_count += 1;
        }
        CommonBlock::MathBlock { tex } => {
            if is_over_limit_latex(tex) {
                notice.rasterized_math_count += 1;
            }
        }
        CommonBlock::CodeBlock { .. }
        | CommonBlock::HorizontalRule
        | CommonBlock::Image { .. } => {}
    }
}

fn count_inline_math_facets(ft: &FacetedText, notice: &mut SubstackConversionNotice) {
    for facet in &ft.facets {
        if let FacetKind::InlineMath { tex } = &facet.kind {
            match convert_inline_math_for_substack(tex) {
                InlineMathFallback::Unicode(_) => notice.inline_math_unicode_count += 1,
                InlineMathFallback::Code(_) => notice.inline_math_code_count += 1,
            }
        }
    }
}

fn is_over_limit_latex(tex: &str) -> bool {
    tex.trim().chars().count() > SUBSTACK_LATEX_MAX_CHARS
}

/// Returns the sorted block indices in `doc.blocks` that require PNG rasterization for Substack
/// (Markdown tables and display math blocks exceeding `SUBSTACK_LATEX_MAX_CHARS`).
#[must_use]
pub fn substack_blocks_requiring_rasterization(doc: &CommonPublishDoc) -> Vec<usize> {
    doc.blocks
        .iter()
        .enumerate()
        .filter_map(|(idx, block)| match block {
            CommonBlock::Table { .. } => Some(idx),
            CommonBlock::MathBlock { tex } if is_over_limit_latex(tex) => Some(idx),
            _ => None,
        })
        .collect()
}

struct ProseMirrorEncoder<'a> {
    rasterized_blocks: &'a BTreeMap<usize, RasterizedBlockImage>,
    footnote_defs: BTreeMap<String, &'a FacetedText>,
    assigned_footnotes: Vec<(String, usize)>,
    assigned_lookup: BTreeMap<String, usize>,
    images: Vec<SubstackImagePayload>,
    local_image_placeholders: BTreeMap<PathBuf, String>,
    notice: SubstackConversionNotice,
}

impl<'a> ProseMirrorEncoder<'a> {
    fn new(
        doc: &'a CommonPublishDoc,
        rasterized_blocks: &'a BTreeMap<usize, RasterizedBlockImage>,
    ) -> Self {
        let mut footnote_defs = BTreeMap::new();
        for block in &doc.blocks {
            if let CommonBlock::FootnoteDef { label, body } = block {
                footnote_defs.entry(label.clone()).or_insert(body);
            }
        }
        Self {
            rasterized_blocks,
            footnote_defs,
            assigned_footnotes: Vec::new(),
            assigned_lookup: BTreeMap::new(),
            images: Vec::new(),
            local_image_placeholders: BTreeMap::new(),
            notice: SubstackConversionNotice::default(),
        }
    }

    fn assign_footnote_number(&mut self, label: &str) -> Option<usize> {
        if !self.footnote_defs.contains_key(label) {
            return None;
        }
        if let Some(&n) = self.assigned_lookup.get(label) {
            return Some(n);
        }
        let n = self.assigned_footnotes.len() + 1;
        self.assigned_footnotes.push((label.to_owned(), n));
        self.assigned_lookup.insert(label.to_owned(), n);
        Some(n)
    }

    fn enqueue_rasterized_image(
        &mut self,
        prefix: &str,
        block_idx: usize,
        img: &RasterizedBlockImage,
    ) -> String {
        let placeholder_id = format!("{prefix}-{block_idx}");
        let filename = format!("{placeholder_id}.png");
        self.images.push(SubstackImagePayload {
            placeholder_id: placeholder_id.clone(),
            filename,
            mime_type: "image/png".to_owned(),
            width: img.width,
            height: img.height,
            bytes: img.png_bytes.clone(),
        });
        placeholder_id
    }

    fn enqueue_local_image(&mut self, path: &Path) -> Result<(String, u32, u32), IntegrationError> {
        if let Some(existing_id) = self.local_image_placeholders.get(path) {
            let entry = self
                .images
                .iter()
                .find(|img| &img.placeholder_id == existing_id)
                .expect("cached local image must exist in images vec");
            return Ok((existing_id.clone(), entry.width, entry.height));
        }
        let meta = fs::metadata(path).map_err(|err| {
            IntegrationError::Protocol(format!("Failed to stat image {}: {err}", path.display()))
        })?;
        if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_LOCAL_IMAGE_BYTES as u64 {
            return Err(IntegrationError::Protocol(format!(
                "Image {} is not a regular file, is empty, or exceeds Substack's upload limit.",
                path.display()
            )));
        }
        let file = fs::File::open(path).map_err(|err| {
            IntegrationError::Protocol(format!("Failed to read image {}: {err}", path.display()))
        })?;
        let mut bytes = Vec::with_capacity(meta.len() as usize);
        file.take((MAX_LOCAL_IMAGE_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|err| {
                IntegrationError::Protocol(format!(
                    "Failed to read image {}: {err}",
                    path.display()
                ))
            })?;
        if bytes.is_empty() || bytes.len() > MAX_LOCAL_IMAGE_BYTES {
            return Err(IntegrationError::Protocol(format!(
                "Image {} exceeds Substack upload limit or is empty.",
                path.display()
            )));
        }
        let format = image::guess_format(&bytes).map_err(|err| {
            IntegrationError::Protocol(format!(
                "Unsupported image format for {}: {err}",
                path.display()
            ))
        })?;
        let (width, height) =
            image::ImageReader::with_format(Cursor::new(&bytes), format)
                .into_dimensions()
                .map_err(|err| {
                    IntegrationError::Protocol(format!(
                        "Failed to read image dimensions for {}: {err}",
                        path.display()
                    ))
                })?;
        let mime_type = format.to_mime_type().to_owned();
        let placeholder_id = format!("local-{}", self.images.len());
        let filename = path
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("image.png")
            .to_owned();
        self.images.push(SubstackImagePayload {
            placeholder_id: placeholder_id.clone(),
            filename,
            mime_type,
            width,
            height,
            bytes,
        });
        self.local_image_placeholders
            .insert(path.to_path_buf(), placeholder_id.clone());
        Ok((placeholder_id, width, height))
    }

    fn encode_block(
        &mut self,
        block_idx: usize,
        block: &CommonBlock,
    ) -> Result<Option<Value>, IntegrationError> {
        match block {
            CommonBlock::Paragraph(ft) => Ok(Some(self.encode_paragraph(ft))),
            CommonBlock::Heading { level, text } => {
                let content = self.encode_inlines(text);
                let mut obj = serde_json::Map::new();
                obj.insert("type".to_owned(), json!("heading"));
                obj.insert("attrs".to_owned(), json!({ "level": (*level).clamp(1, 6) }));
                if !content.is_empty() {
                    obj.insert("content".to_owned(), Value::Array(content));
                }
                Ok(Some(Value::Object(obj)))
            }
            CommonBlock::Blockquote { paragraphs } => {
                if paragraphs.is_empty() {
                    return Ok(None);
                }
                let children: Vec<Value> =
                    paragraphs.iter().map(|p| self.encode_paragraph(p)).collect();
                Ok(Some(json!({
                    "type": "blockquote",
                    "content": children,
                })))
            }
            CommonBlock::BulletList { items } => Ok(self.encode_bullet_list(items, false)),
            CommonBlock::TaskList { items } => Ok(self.encode_bullet_list(items, true)),
            CommonBlock::OrderedList { start, items } => {
                if items.is_empty() {
                    return Ok(None);
                }
                let children: Vec<Value> = items
                    .iter()
                    .map(|item| {
                        json!({
                            "type": "list_item",
                            "content": [self.encode_paragraph(&item.text)],
                        })
                    })
                    .collect();
                Ok(Some(json!({
                    "type": "ordered_list",
                    "attrs": { "order": (*start).max(1) },
                    "content": children,
                })))
            }
            CommonBlock::CodeBlock { language, code } => {
                let mut obj = serde_json::Map::new();
                obj.insert("type".to_owned(), json!("code_block"));
                obj.insert(
                    "attrs".to_owned(),
                    json!({ "language": language.as_deref().unwrap_or("") }),
                );
                if !code.is_empty() {
                    obj.insert("content".to_owned(), json!([{ "type": "text", "text": code }]));
                }
                Ok(Some(Value::Object(obj)))
            }
            CommonBlock::MathBlock { tex } => self.encode_math_block(block_idx, tex),
            CommonBlock::Table { headers, rows } => {
                self.encode_table_block(block_idx, headers, rows)
            }
            CommonBlock::FootnoteDef { .. } => Ok(None),
            CommonBlock::HorizontalRule => Ok(Some(json!({ "type": "horizontal_rule" }))),
            CommonBlock::Image { source, alt } => self.encode_image_block(source, alt),
        }
    }

    fn encode_bullet_list(&mut self, items: &[CommonListItem], is_task: bool) -> Option<Value> {
        if items.is_empty() {
            return None;
        }
        let children: Vec<Value> = items
            .iter()
            .map(|item| {
                let paragraph = if is_task {
                    let mut content = self.encode_inlines(&item.text);
                    let prefix = if item.checked.unwrap_or(false) {
                        "☑ "
                    } else {
                        "☐ "
                    };
                    content.insert(0, json!({ "type": "text", "text": prefix }));
                    json!({ "type": "paragraph", "content": content })
                } else {
                    self.encode_paragraph(&item.text)
                };
                json!({
                    "type": "list_item",
                    "content": [paragraph],
                })
            })
            .collect();
        Some(json!({
            "type": "bullet_list",
            "content": children,
        }))
    }

    fn encode_math_block(
        &mut self,
        block_idx: usize,
        tex: &str,
    ) -> Result<Option<Value>, IntegrationError> {
        let trimmed = tex.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        if !is_over_limit_latex(trimmed) {
            return Ok(Some(json!({
                "type": "latex_block",
                "attrs": { "persistentExpression": trimmed },
            })));
        }
        self.notice.rasterized_math_count += 1;
        let Some(rendered) = self.rasterized_blocks.get(&block_idx) else {
            return Err(IntegrationError::Protocol(format!(
                "Missing rasterized PNG for over-limit display math block {block_idx}."
            )));
        };
        let placeholder = self.enqueue_rasterized_image("math", block_idx, rendered);
        Ok(Some(captioned_image_node(
            &format!("folio-upload://{placeholder}"),
            rendered.width,
            rendered.height,
            "Mathematical equation",
        )))
    }

    fn encode_table_block(
        &mut self,
        block_idx: usize,
        headers: &[FacetedText],
        rows: &[Vec<FacetedText>],
    ) -> Result<Option<Value>, IntegrationError> {
        self.notice.rasterized_table_count += 1;
        let Some(rendered) = self.rasterized_blocks.get(&block_idx) else {
            return Err(IntegrationError::Protocol(format!(
                "Missing rasterized PNG for table block {block_idx}."
            )));
        };
        let placeholder = self.enqueue_rasterized_image("table", block_idx, rendered);
        let alt = summarize_table_alt(headers, rows.len());
        Ok(Some(captioned_image_node(
            &format!("folio-upload://{placeholder}"),
            rendered.width,
            rendered.height,
            &alt,
        )))
    }

    fn encode_image_block(
        &mut self,
        source: &ImageSource,
        alt: &str,
    ) -> Result<Option<Value>, IntegrationError> {
        match source {
            ImageSource::RemoteUrl(url) => {
                if !is_safe_http_url(url) {
                    return Err(IntegrationError::Protocol(format!(
                        "Unsupported remote image URL scheme: {url}"
                    )));
                }
                Ok(Some(captioned_image_node(url.trim(), 0, 0, alt)))
            }
            ImageSource::LocalFile(path) => {
                let (placeholder, width, height) = self.enqueue_local_image(path)?;
                Ok(Some(captioned_image_node(
                    &format!("folio-upload://{placeholder}"),
                    width,
                    height,
                    alt,
                )))
            }
        }
    }

    fn encode_paragraph(&mut self, ft: &FacetedText) -> Value {
        let content = self.encode_inlines(ft);
        if content.is_empty() {
            json!({ "type": "paragraph" })
        } else {
            json!({
                "type": "paragraph",
                "content": content,
            })
        }
    }

    fn encode_inlines(&mut self, ft: &FacetedText) -> Vec<Value> {
        if ft.plaintext.is_empty() {
            return Vec::new();
        }
        let boundaries = collect_facet_boundaries(ft);
        let mut nodes = Vec::new();
        for pair in boundaries.windows(2) {
            let (start, end) = (pair[0], pair[1]);
            if start >= end {
                continue;
            }
            let slice = &ft.plaintext[start..end];
            let active: Vec<&CommonFacet> = ft
                .facets
                .iter()
                .filter(|f| f.byte_start <= start && f.byte_end >= end)
                .collect();
            self.push_inline_segment(&mut nodes, slice, start, &active);
        }
        nodes
    }

    fn push_inline_segment(
        &mut self,
        out: &mut Vec<Value>,
        slice: &str,
        seg_start: usize,
        active: &[&CommonFacet],
    ) {
        if let Some(fn_facet) = active
            .iter()
            .find(|f| matches!(f.kind, FacetKind::FootnoteRef(_)))
        {
            if fn_facet.byte_start == seg_start
                && let FacetKind::FootnoteRef(label) = &fn_facet.kind
                && let Some(num) = self.assign_footnote_number(label)
            {
                out.push(json!({
                    "type": "footnoteAnchor",
                    "attrs": {
                        "number": num,
                        "id": format!("footnote-{num}"),
                    },
                }));
                return;
            }
            if let FacetKind::FootnoteRef(label) = &fn_facet.kind
                && self.footnote_defs.contains_key(label)
            {
                return;
            }
        }

        if let Some(math_facet) = active
            .iter()
            .find(|f| matches!(f.kind, FacetKind::InlineMath { .. }))
        {
            if math_facet.byte_start == seg_start
                && let FacetKind::InlineMath { tex } = &math_facet.kind
            {
                self.push_inline_math_segment(out, tex, active);
            }
            return;
        }

        let marks = build_marks(active);
        out.push(make_text_node(slice, marks));
    }

    fn push_inline_math_segment(
        &mut self,
        out: &mut Vec<Value>,
        tex: &str,
        active: &[&CommonFacet],
    ) {
        match convert_inline_math_for_substack(tex) {
            InlineMathFallback::Unicode(rendered) => {
                self.notice.inline_math_unicode_count += 1;
                if !rendered.is_empty() {
                    out.push(make_text_node(&rendered, build_marks(active)));
                }
            }
            InlineMathFallback::Code(raw) => {
                self.notice.inline_math_code_count += 1;
                if !raw.is_empty() {
                    out.push(make_text_node(&raw, vec![json!({ "type": "code" })]));
                }
            }
        }
    }

    fn encode_trailing_footnotes(&mut self, out: &mut Vec<Value>, doc: &CommonPublishDoc) {
        let mut idx = 0;
        while idx < self.assigned_footnotes.len() {
            let (label, num) = self.assigned_footnotes[idx].clone();
            idx += 1;
            if let Some(&body) = self.footnote_defs.get(&label) {
                let para = self.encode_paragraph(body);
                out.push(json!({
                    "type": "footnote",
                    "attrs": {
                        "number": num,
                        "id": format!("footnote-{num}"),
                    },
                    "content": [para],
                }));
            }
        }
        let used_labels: BTreeSet<String> = self
            .assigned_footnotes
            .iter()
            .map(|(l, _)| l.clone())
            .collect();
        // Unreferenced footnote definitions remain readable paragraphs so content is never lost.
        for block in &doc.blocks {
            if let CommonBlock::FootnoteDef { label, body } = block
                && !used_labels.contains(label)
            {
                let fallback = CommonBlock::footnote_def_paragraph(label, body);
                out.push(self.encode_paragraph(&fallback));
            }
        }
    }
}

fn collect_facet_boundaries(ft: &FacetedText) -> Vec<usize> {
    let mut pts = BTreeSet::new();
    pts.insert(0);
    pts.insert(ft.plaintext.len());
    for f in &ft.facets {
        if f.byte_start < f.byte_end && f.byte_end <= ft.plaintext.len() {
            pts.insert(f.byte_start);
            pts.insert(f.byte_end);
        }
    }
    pts.into_iter().collect()
}

fn build_marks(active: &[&CommonFacet]) -> Vec<Value> {
    let has_code = active.iter().any(|f| matches!(f.kind, FacetKind::Code));
    // Substack's ProseMirror schema sets `excludes: "_"` on `code`, so `code` cannot share a text
    // node with any other mark.
    if has_code {
        return vec![json!({ "type": "code" })];
    }
    let mut marks = Vec::new();
    let mut has_strong = false;
    let mut has_em = false;
    let mut has_strike = false;
    let mut link_href: Option<&str> = None;

    for facet in active {
        match &facet.kind {
            FacetKind::Bold => has_strong = true,
            FacetKind::Italic => has_em = true,
            FacetKind::Strikethrough => has_strike = true,
            FacetKind::Link(href) if link_href.is_none() && is_safe_link_uri(href) => {
                link_href = Some(href.trim());
            }
            FacetKind::Underline
            | FacetKind::Code
            | FacetKind::Link(_)
            | FacetKind::InlineMath { .. }
            | FacetKind::FootnoteRef(_) => {}
        }
    }
    if has_strong {
        marks.push(json!({ "type": "strong" }));
    }
    if has_em {
        marks.push(json!({ "type": "em" }));
    }
    if has_strike {
        marks.push(json!({ "type": "strikethrough" }));
    }
    if let Some(href) = link_href {
        marks.push(json!({ "type": "link", "attrs": { "href": href } }));
    }
    marks
}

fn make_text_node(text: &str, marks: Vec<Value>) -> Value {
    if marks.is_empty() {
        json!({ "type": "text", "text": text })
    } else {
        json!({ "type": "text", "text": text, "marks": marks })
    }
}

fn captioned_image_node(src: &str, width: u32, height: u32, alt: &str) -> Value {
    let mut attrs = serde_json::Map::new();
    attrs.insert("src".to_owned(), json!(src));
    if width > 0 && height > 0 {
        attrs.insert("width".to_owned(), json!(width));
        attrs.insert("height".to_owned(), json!(height));
    }
    let trimmed_alt = alt.trim();
    if !trimmed_alt.is_empty() {
        attrs.insert("alt".to_owned(), json!(trimmed_alt));
    }
    let mut children = vec![json!({
        "type": "image2",
        "attrs": attrs,
    })];
    if !trimmed_alt.is_empty() {
        children.push(json!({
            "type": "caption",
            "content": [{ "type": "text", "text": trimmed_alt }],
        }));
    }
    json!({
        "type": "captionedImage",
        "content": children,
    })
}

fn summarize_table_alt(headers: &[FacetedText], row_count: usize) -> String {
    let cols: Vec<&str> = headers
        .iter()
        .map(|h| h.plaintext.trim())
        .filter(|s| !s.is_empty())
        .take(5)
        .collect();
    if cols.is_empty() {
        format!("Table ({row_count} rows)")
    } else {
        format!("Table: {} ({row_count} rows)", cols.join(", "))
    }
}

/// Converts `args.doc` into a complete [`SubstackDraftPayload`] and its exact
/// [`SubstackConversionNotice`].
pub fn build_substack_draft_payload(
    args: &SubstackBuildArgs<'_>,
) -> Result<(SubstackDraftPayload, SubstackConversionNotice), IntegrationError> {
    let publication_url = normalize_substack_publication_url(args.publication_url)?;
    let mut encoder = ProseMirrorEncoder::new(args.doc, args.rasterized_blocks);
    let mut content = Vec::with_capacity(args.doc.blocks.len());

    for (idx, block) in args.doc.blocks.iter().enumerate() {
        if let Some(node) = encoder.encode_block(idx, block)? {
            content.push(node);
        }
    }
    encoder.encode_trailing_footnotes(&mut content, args.doc);

    if content.is_empty() {
        content.push(json!({ "type": "paragraph" }));
    }

    let doc_value = json!({
        "type": "doc",
        "attrs": { "schemaVersion": "v1" },
        "content": content,
    });
    let draft_body_json = serde_json::to_string(&doc_value)
        .map_err(|err| IntegrationError::Protocol(format!("Failed to encode ProseMirror JSON: {err}")))?;

    let payload = SubstackDraftPayload {
        publication_url,
        existing_draft_id: args
            .existing_draft_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        title: args.doc.title.clone(),
        subtitle: args.doc.description.clone().unwrap_or_default(),
        draft_body_json,
        images: encoder.images,
    };
    Ok((payload, encoder.notice))
}
