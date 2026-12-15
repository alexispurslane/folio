//! Shared document intermediate representation (`CommonPublishDoc`) used across all Folio
//! publishing targets (ATProto `standard.site` and Substack).

use std::collections::BTreeSet;
use std::path::PathBuf;

/// Inline rich-text feature carried by a UTF-8 byte-indexed [`CommonFacet`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FacetKind {
    Bold,
    Italic,
    Underline,
    Code,
    Strikethrough,
    Link(String),
    /// Inline LaTeX expression (`$...$`); `plaintext` keeps raw `tex` for ATProto parity while
    /// Substack applies Unicode/code fallback conversion.
    InlineMath { tex: String },
    /// Markdown footnote reference (`[^label]`); `plaintext` keeps `[label]` for ATProto parity
    /// while Substack emits a native ProseMirror `footnoteAnchor` node.
    FootnoteRef(String),
}

/// UTF-8 byte-indexed inline formatting span over a block's `plaintext`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommonFacet {
    pub byte_start: usize,
    pub byte_end: usize,
    pub kind: FacetKind,
}

/// Plain text paired with verified UTF-8 byte-indexed inline facets.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FacetedText {
    pub plaintext: String,
    pub facets: Vec<CommonFacet>,
}

impl FacetedText {
    /// Returns the sorted, deduplicated UTF-8 byte offsets partitioning `plaintext` across all
    /// in-bounds non-empty facets (always starting at `0` and ending at `plaintext.len()`).
    #[must_use]
    pub fn facet_boundaries(&self) -> Vec<usize> {
        let mut pts = BTreeSet::new();
        pts.insert(0);
        pts.insert(self.plaintext.len());
        for f in &self.facets {
            if f.byte_start < f.byte_end
                && f.byte_end <= self.plaintext.len()
                && self.plaintext.is_char_boundary(f.byte_start)
                && self.plaintext.is_char_boundary(f.byte_end)
            {
                pts.insert(f.byte_start);
                pts.insert(f.byte_end);
            }
        }
        pts.into_iter().collect()
    }
}

/// One list item in the shared publishing document IR.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommonListItem {
    pub text: FacetedText,
    pub checked: Option<bool>,
}

/// Resolved source of an image block before remote upload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageSource {
    LocalFile(PathBuf),
    RemoteUrl(String),
}

/// Canonical block representation produced once by `publish::common_doc` and consumed by all
/// format drivers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommonBlock {
    Paragraph(FacetedText),
    Heading {
        level: u8,
        text: FacetedText,
    },
    Blockquote {
        paragraphs: Vec<FacetedText>,
    },
    BulletList {
        items: Vec<CommonListItem>,
    },
    OrderedList {
        start: u32,
        items: Vec<CommonListItem>,
    },
    TaskList {
        items: Vec<CommonListItem>,
    },
    CodeBlock {
        language: Option<String>,
        code: String,
    },
    MathBlock {
        tex: String,
    },
    Table {
        headers: Vec<FacetedText>,
        rows: Vec<Vec<FacetedText>>,
    },
    FootnoteDef {
        label: String,
        body: FacetedText,
    },
    HorizontalRule,
    Image {
        source: ImageSource,
        alt: String,
    },
}

impl CommonBlock {
    /// Renders a structured table into the Markdown pipe-table text fallback used by ATProto
    /// drivers that do not have a native table block.
    #[must_use]
    pub fn table_pipe_markdown(headers: &[FacetedText], rows: &[Vec<FacetedText>]) -> String {
        let mut lines = Vec::new();
        if !headers.is_empty() {
            let header_plain: Vec<&str> = headers.iter().map(|c| c.plaintext.as_str()).collect();
            lines.push(format!("| {} |", header_plain.join(" | ")));
            lines.push(format!("| {} |", vec!["---"; headers.len()].join(" | ")));
        }
        for row in rows {
            let row_plain: Vec<&str> = row.iter().map(|c| c.plaintext.as_str()).collect();
            lines.push(format!("| {} |", row_plain.join(" | ")));
        }
        lines.join("\n")
    }

    /// Renders a footnote definition into a plain paragraph (`[label]: <body>`) with byte-shifted
    /// facets for ATProto drivers that lack native footnote blocks.
    #[must_use]
    pub fn footnote_def_paragraph(label: &str, body: &FacetedText) -> FacetedText {
        let prefix = format!("[{label}]: ");
        let shift = prefix.len();
        let mut plaintext = String::with_capacity(shift + body.plaintext.len());
        plaintext.push_str(&prefix);
        plaintext.push_str(&body.plaintext);
        let facets = body
            .facets
            .iter()
            .map(|f| CommonFacet {
                byte_start: f.byte_start + shift,
                byte_end: f.byte_end + shift,
                kind: f.kind.clone(),
            })
            .collect();
        FacetedText { plaintext, facets }
    }
}

/// Complete shared IR extracted once from `folio_core::DocumentSnapshot` for publishing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommonPublishDoc {
    pub title: String,
    pub description: Option<String>,
    pub tags: Vec<String>,
    pub slug: String,
    /// Canonical Markdown representation (used directly by GreenGale and Markpub).
    pub markdown: String,
    /// Stripped plain text with zero Markdown formatting (used for `site.standard.document.textContent`).
    pub text_content: String,
    pub blocks: Vec<CommonBlock>,
    /// Deduplicated local image file paths referenced by `CommonBlock::Image`.
    pub local_images: Vec<PathBuf>,
    /// Optional document directory used to resolve relative local image paths in Markdown.
    pub doc_dir: Option<PathBuf>,
}
