//! Incremental per-block Markdown parser, cursor-contextual live-preview projection,
//! citation trigger detector, heading outline extractor, and managed bibliography rewriter.
//!
//! # Invariants (`DisplayProjection::check_invariants`)
//!
//! - Every `StyledRun::display_range` lies within `0..display_text.len()` on UTF-8 char boundaries.
//! - `raw_to_display` and `display_to_raw` are monotonically non-decreasing and map within bounds.

mod entity_tags;
pub(crate) mod inlines;
mod link_target;
mod projection;
mod slash_trigger;

pub use entity_tags::{
    EntityTagRange, EntityTrigger, detect_active_entity_trigger, parse_entity_tags,
    strip_entity_tags_to_display, try_parse_entity_tag_at,
};
pub(crate) use inlines::find_link_destination_end;
pub use inlines::parse_inlines;
pub use link_target::{
    ResolvedLinkTarget, resolve_link_target, should_open_local_path_in_folio,
};
pub use projection::{
    DisplayProjection, EntityTagSpan, InlineObject, ProjectedCitationSpan, ProjectedLinkSpan,
    RunStyle, StyledRun, project_block, project_block_data, project_block_data_with_offsets,
};
pub use slash_trigger::detect_active_slash_trigger;

use crate::block_eval::BlockEvalPool;
use crate::doc_hub::{TreePatch, TreeWriteback};
use crate::document::{Block, BlockText, ComposedBlockDelta, HeightState, alloc_block_generation};
use crate::sum_tree::BlockSumTree;
use crate::{BlockData, DocPos, DocumentBuffer, DocumentSnapshot};
use std::ops::Range;
use std::sync::Arc;

pub const BIBLIOGRAPHY_START: &str = "<!-- folio:bibliography:start -->";
pub const BIBLIOGRAPHY_END: &str = "<!-- folio:bibliography:end -->";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableAlign {
    None,
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockKind {
    Paragraph,
    Heading {
        level: u8,
        prefix_bytes: usize,
    },
    BlockQuote,
    ListItem {
        ordered: bool,
        marker: String,
    },
    CodeBlock {
        lang: String,
        code: String,
    },
    DisplayMath {
        tex: String,
    },
    Table {
        headers: Vec<String>,
        alignments: Vec<TableAlign>,
        rows: Vec<Vec<String>>,
    },
    Frontmatter {
        raw_yaml: String,
    },
    ThematicBreak,
    FootnoteDef {
        label: String,
    },
    ManagedBibliography,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CitationToken {
    pub key: String,
    pub locator: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InlineKind {
    Strong,
    Emphasis,
    StrongEmphasis,
    Code,
    Underline,
    Strikethrough,
    Link { url: String },
    EntityTag { target_name: String },
    Image { alt: String, path: String },
    InlineMath { tex: String },
    Citation { items: Vec<CitationToken> },
    FootnoteRef { label: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineSpan {
    pub raw_range: Range<usize>,
    pub content_range: Range<usize>,
    pub kind: InlineKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedBlock {
    pub kind: BlockKind,
    pub inlines: Vec<InlineSpan>,
}

/// One citation occurrence located inside a `DocumentBuffer`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CitationOccurrence {
    pub block_idx: usize,
    pub byte_range: Range<usize>,
    pub pos_range: Range<DocPos>,
    pub items: Vec<CitationToken>,
}

/// Active `[@query` completion trigger right before the cursor (block-local byte range).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CitationTrigger {
    pub block_idx: usize,
    pub replace_range: Range<usize>,
    pub query: String,
}

/// Heading entry extracted for the outline drawer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeadingEntry {
    pub block_idx: usize,
    pub pos: DocPos,
    pub level: u8,
    pub title: String,
}

/// Parses one top-level block slice into its structural `BlockKind` and inline spans.
pub fn parse_block(block_text: &str) -> ParsedBlock {
    let trimmed = block_text.trim();
    if trimmed.is_empty() {
        return ParsedBlock {
            kind: BlockKind::Paragraph,
            inlines: Vec::new(),
        };
    }

    if trimmed.starts_with(BIBLIOGRAPHY_START) {
        return ParsedBlock {
            kind: BlockKind::ManagedBibliography,
            inlines: Vec::new(),
        };
    }

    // YAML frontmatter (`---` ... `---` or `...`).
    if let Some(raw_yaml) = try_parse_frontmatter(trimmed) {
        return ParsedBlock {
            kind: BlockKind::Frontmatter { raw_yaml },
            inlines: Vec::new(),
        };
    }

    // Fenced code block (` ``` ` or `~~~`).
    if let Some((lang, code)) = try_parse_fenced_code(trimmed) {
        return ParsedBlock {
            kind: BlockKind::CodeBlock { lang, code },
            inlines: Vec::new(),
        };
    }

    // Display LaTeX math (`$$` ... `$$`).
    if let Some(tex) = try_parse_display_math(trimmed) {
        return ParsedBlock {
            kind: BlockKind::DisplayMath { tex },
            inlines: Vec::new(),
        };
    }

    // Single-line thematic break (`---`, `***`, `___`).
    if is_thematic_break(trimmed) {
        return ParsedBlock {
            kind: BlockKind::ThematicBreak,
            inlines: Vec::new(),
        };
    }

    // ATX Heading (`# ` through `###### `).
    if let Some((level, prefix_bytes)) = try_parse_heading(block_text) {
        let inlines = parse_inlines(block_text, prefix_bytes);
        return ParsedBlock {
            kind: BlockKind::Heading {
                level,
                prefix_bytes,
            },
            inlines,
        };
    }

    // GFM Table.
    if let Some(table_kind) = try_parse_gfm_table(trimmed) {
        return ParsedBlock {
            kind: table_kind,
            inlines: Vec::new(),
        };
    }

    // Footnote definition (`[^label]: ...`).
    if let Some((label, body_start)) = try_parse_footnote_def(block_text) {
        let inlines = parse_inlines(block_text, body_start);
        return ParsedBlock {
            kind: BlockKind::FootnoteDef { label },
            inlines,
        };
    }

    // Blockquote (`> ...`).
    if block_text.trim_start().starts_with('>') {
        let inlines = parse_inlines(block_text, 0);
        return ParsedBlock {
            kind: BlockKind::BlockQuote,
            inlines,
        };
    }

    // List item (`- `, `* `, `+ `, or `1. `).
    if let Some((ordered, marker, body_start)) = try_parse_list_item(block_text) {
        let inlines = parse_inlines(block_text, body_start);
        return ParsedBlock {
            kind: BlockKind::ListItem { ordered, marker },
            inlines,
        };
    }

    ParsedBlock {
        kind: BlockKind::Paragraph,
        inlines: parse_inlines(block_text, 0),
    }
}

/// Builds the canonical locator-qualified citation signature (`key@locator;...`).
pub fn citation_full_sig(items: &[CitationToken]) -> String {
    items
        .iter()
        .map(|i| match &i.locator {
            Some(loc) => format!("{}@{loc}", i.key),
            None => i.key.clone(),
        })
        .collect::<Vec<_>>()
        .join(";")
}

/// Builds the per-occurrence inline citation label map key (`#{block_idx}:{byte_start}:{full_sig}`).
pub fn citation_occurrence_label_key(block_idx: usize, byte_start: usize, full_sig: &str) -> String {
    format!("#{block_idx}:{byte_start}:{full_sig}")
}

/// Resolves a citation span's formatted inline display label for a specific occurrence
/// `(block_idx, byte_start)`, falling back to locator-qualified and bare key signatures.
pub fn resolve_citation_label_at(
    block_idx: usize,
    byte_start: usize,
    items: &[CitationToken],
    labels: &std::collections::HashMap<String, String>,
) -> Option<String> {
    let full_sig = citation_full_sig(items);
    let occ_key = citation_occurrence_label_key(block_idx, byte_start, &full_sig);
    if let Some(label) = labels.get(&occ_key) {
        return Some(label.clone());
    }
    resolve_citation_label(items, labels)
}

/// Resolves a citation span's formatted inline display label from a precomputed key map,
/// checking the locator-qualified signature (`key@locator;...`) first and falling back to
/// bare citation keys (`key;...`).
pub fn resolve_citation_label(
    items: &[CitationToken],
    labels: &std::collections::HashMap<String, String>,
) -> Option<String> {
    let full_sig = citation_full_sig(items);
    if let Some(label) = labels.get(&full_sig) {
        return Some(label.clone());
    }
    let key_sig: String = items
        .iter()
        .map(|i| i.key.as_str())
        .collect::<Vec<_>>()
        .join(";");
    labels.get(&key_sig).cloned()
}

/// Extracts all Pandoc citations inside a single block (with `block_idx == 0`; callers fill in
/// the live index during `BlockSumTree` traversal). Short-circuits in O(1) when the block does
/// not support inline Markdown or contains no `[@` sequence.
pub fn extract_block_citations(data: &BlockData) -> Vec<CitationOccurrence> {
    if !data.supports_inline_markdown() || !data.contains_citation_start() {
        return Vec::new();
    }
    let text = data.editable_text();
    let inlines = parse_inlines(&text, 0);
    let mut out = Vec::new();
    for span in inlines {
        if let InlineKind::Citation { items } = span.kind {
            let start = span.raw_range.start;
            let end = span.raw_range.end;
            out.push(CitationOccurrence {
                block_idx: 0,
                byte_range: start..end,
                pos_range: DocPos::new(0, start)..DocPos::new(0, end),
                items,
            });
        }
    }
    out
}

/// Replaces every inline Pandoc citation span inside `text` using `format_citation`, while
/// leaving all surrounding Markdown (`**bold**`, `*italic*`, `` `code` ``, `$math$`, links)
/// completely intact.
pub fn replace_inline_citations<F>(text: &str, mut format_citation: F) -> String
where
    F: FnMut(&[CitationToken]) -> String,
{
    if !text.contains("[@") {
        return text.to_owned();
    }
    let inlines = parse_inlines(text, 0);
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    for span in inlines {
        if let InlineKind::Citation { items } = span.kind
            && span.raw_range.start >= cursor
            && span.raw_range.end <= text.len()
        {
            out.push_str(&text[cursor..span.raw_range.start]);
            out.push_str(&format_citation(&items));
            cursor = span.raw_range.end;
        }
    }
    out.push_str(&text[cursor..]);
    out
}

/// Extracts all Pandoc citations in exact document order across `doc` using `BlockEvalPool`.
pub fn extract_document_citations(doc: &DocumentBuffer) -> Vec<CitationOccurrence> {
    extract_snapshot_citations(&doc.snapshot())
}

/// Extracts all Pandoc citations in exact document order across `snapshot` in parallel, skipping
/// blocks without `"[@"` in O(bytes) sequential scan with zero inline Markdown parsing.
pub fn extract_snapshot_citations(snapshot: &DocumentSnapshot) -> Vec<CitationOccurrence> {
    let total = snapshot.block_count();
    if total == 0 {
        return Vec::new();
    }
    let pool = BlockEvalPool::global();
    let ranges = BlockEvalPool::partition_blocks(total, pool.worker_count());
    let snap = snapshot.clone();
    let slices: Vec<Vec<CitationOccurrence>> = pool.map_parallel(ranges, move |range| {
        let mut local = Vec::new();
        for (rel, block) in snap.iter_blocks(range.clone()).enumerate() {
            if block.transclusion_id.is_some()
                || !block.data.supports_inline_markdown()
                || !block.data.contains_citation_start()
            {
                continue;
            }
            let block_idx = range.start + rel;
            for mut occ in extract_block_citations(&block.data) {
                occ.block_idx = block_idx;
                occ.pos_range = DocPos::new(block_idx, occ.byte_range.start)
                    ..DocPos::new(block_idx, occ.byte_range.end);
                local.push(occ);
            }
        }
        local
    });
    let total_hits: usize = slices.iter().map(Vec::len).sum();
    let mut out = Vec::with_capacity(total_hits);
    for slice in slices {
        out.extend(slice);
    }
    out
}

/// Extracts all typed `Heading` blocks in document order for the outline drawer.
pub fn extract_headings(doc: &DocumentBuffer) -> Vec<HeadingEntry> {
    let locs = doc.collect_heading_locs();
    let mut out = Vec::with_capacity(locs.len());
    for (block_idx, _, level) in locs {
        let text = doc.block(block_idx).data.editable_text();
        out.push(HeadingEntry {
            block_idx,
            pos: DocPos::new(block_idx, 0),
            level,
            title: text.trim().to_owned(),
        });
    }
    out
}

/// Detects an active `[@query` citation autocomplete trigger immediately preceding `cursor_in_block`.
pub fn detect_active_citation_trigger(
    block_text: &str,
    cursor_in_block: usize,
) -> Option<CitationTrigger> {
    let cursor = cursor_in_block.min(block_text.len());
    if !block_text.is_char_boundary(cursor) {
        return None;
    }
    let before = &block_text[..cursor];
    let open = before.rfind("[@")?;
    // Do not trigger citation autocomplete when `[@` sits inside an open inline code or math span.
    if crate::document::in_open_code_or_math_span(&before[..open]) {
        return None;
    }
    let query = &before[open + 2..];
    // Closing `]`, backtick, or newline means this is not an active citation query.
    if query.contains(']') || query.contains('`') || query.contains('\n') {
        return None;
    }
    // Allow long pasted or typed URLs/DOIs (no whitespace, up to 2048 bytes) while capping
    // free-form prose queries at 80 bytes so an unclosed `[@` does not run away across a block.
    let max_len = if !query.chars().any(char::is_whitespace)
        && (query.contains("://")
            || query.contains('/')
            || query.starts_with("www.")
            || query.starts_with("doi:")
            || query.starts_with("DOI:")
            || query.starts_with("10."))
    {
        2048
    } else {
        80
    };
    if query.len() > max_len {
        return None;
    }
    let mut replace_end = cursor;
    if block_text[cursor..].starts_with(']') {
        replace_end += 1;
    }
    Some(CitationTrigger {
        block_idx: 0,
        replace_range: open..replace_end,
        query: query.to_owned(),
    })
}

/// Standard heading titles managed by `reconcile_bibliography`.
const MANAGED_BIB_HEADINGS: &[&str] = &["Works Cited", "Bibliography", "Notes", "References"];

/// Desired content for one derived `BlockData::BibliographyEntry` block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BibliographyEntrySpec {
    pub cite_key: String,
    pub formatted_markdown: String,
}

/// Returns true when `idx` is the Level-2 bibliography heading immediately preceding the first
/// derived `BibliographyEntry` block in `doc`.
pub fn is_managed_bibliography_heading(doc: &DocumentBuffer, idx: usize) -> bool {
    let entries = doc.bibliography_entry_indices();
    let Some(&first_entry) = entries.first() else {
        return false;
    };
    first_entry == idx + 1 && is_standard_bib_heading_block(&doc.block(idx).data)
}

pub(crate) fn is_standard_bib_heading_block(data: &BlockData) -> bool {
    matches!(
        data,
        BlockData::Heading { level: 2, text }
            if MANAGED_BIB_HEADINGS.iter().any(|h| *h == text.to_string().trim())
    )
}

enum BibReconcilePlan {
    NoChange,
    ContiguousSplice {
        start: usize,
        remove_count: usize,
        desired: Vec<BlockData>,
    },
    ScatteredReplace {
        existing: Vec<usize>,
        heading_to_remove: Option<usize>,
        desired: Vec<BlockData>,
    },
}

fn plan_bibliography_reconcile(
    tree: &BlockSumTree,
    heading_title: &str,
    entries: &[BibliographyEntrySpec],
) -> BibReconcilePlan {
    let existing = tree.bibliography_entry_indices();
    let heading_clean = heading_title.trim();
    let first = existing.first().copied();
    let has_heading = first.is_some_and(|f| {
        f > 0
            && tree
                .get(f - 1)
                .is_some_and(|b| is_standard_bib_heading_block(&b.data))
    });
    let is_contiguous = !existing.is_empty() && existing.windows(2).all(|w| w[1] == w[0] + 1);

    if entries.is_empty() {
        if existing.is_empty() {
            return BibReconcilePlan::NoChange;
        }
        if is_contiguous {
            let start = if has_heading {
                existing[0] - 1
            } else {
                existing[0]
            };
            return BibReconcilePlan::ContiguousSplice {
                start,
                remove_count: existing.len() + usize::from(has_heading),
                desired: Vec::new(),
            };
        }
        return BibReconcilePlan::ScatteredReplace {
            existing,
            heading_to_remove: has_heading.then(|| first.unwrap() - 1),
            desired: Vec::new(),
        };
    }

    let heading_matches = has_heading
        && tree.get(existing[0] - 1).is_some_and(|b| {
            matches!(
                &b.data,
                BlockData::Heading { level: 2, text } if text.to_string().trim() == heading_clean
            )
        });

    if is_contiguous
        && heading_matches
        && existing.len() == entries.len()
        && existing_bibliography_entries_match(tree, &existing, entries)
    {
        return BibReconcilePlan::NoChange;
    }

    if is_contiguous && heading_matches {
        let desired_entries = entries
            .iter()
            .map(|spec| BlockData::BibliographyEntry {
                cite_key: spec.cite_key.clone(),
                text: BlockText::from_str_slice(&spec.formatted_markdown),
            })
            .collect();
        return BibReconcilePlan::ContiguousSplice {
            start: existing[0],
            remove_count: existing.len(),
            desired: desired_entries,
        };
    }

    let mut desired = Vec::with_capacity(entries.len() + 1);
    desired.push(BlockData::heading(2, heading_clean));
    for spec in entries {
        desired.push(BlockData::BibliographyEntry {
            cite_key: spec.cite_key.clone(),
            text: BlockText::from_str_slice(&spec.formatted_markdown),
        });
    }

    if is_contiguous {
        let start = if has_heading {
            existing[0] - 1
        } else {
            existing[0]
        };
        BibReconcilePlan::ContiguousSplice {
            start,
            remove_count: existing.len() + usize::from(has_heading),
            desired,
        }
    } else if existing.is_empty() {
        BibReconcilePlan::ContiguousSplice {
            start: tree.len(),
            remove_count: 0,
            desired,
        }
    } else {
        BibReconcilePlan::ScatteredReplace {
            existing,
            heading_to_remove: has_heading.then(|| first.unwrap() - 1),
            desired,
        }
    }
}

fn existing_bibliography_entries_match(
    tree: &BlockSumTree,
    existing: &[usize],
    entries: &[BibliographyEntrySpec],
) -> bool {
    existing.iter().zip(entries.iter()).all(|(&idx, spec)| {
        tree.get(idx).is_some_and(|b| {
            matches!(
                &b.data,
                BlockData::BibliographyEntry { cite_key, text }
                    if cite_key == &spec.cite_key && *text == spec.formatted_markdown
            )
        })
    })
}

/// Returns `true` when `snap`'s managed bibliography section already matches `heading_title`
/// and `entries` 1:1 (including the empty-bibliography case when no entries are expected).
pub fn bibliography_matches_snapshot(
    snap: &DocumentSnapshot,
    heading_title: &str,
    entries: &[BibliographyEntrySpec],
) -> bool {
    matches!(
        plan_bibliography_reconcile(snap.tree(), heading_title, entries),
        BibReconcilePlan::NoChange
    )
}

/// Builds a persistent off-thread `TreeWriteback` reconciling `snap`'s bibliography section
/// against `entries`. Returns `None` when the bibliography already matches 1:1.
pub fn build_bibliography_writeback(
    doc_id: u64,
    snap: &DocumentSnapshot,
    heading_title: &str,
    entries: &[BibliographyEntrySpec],
) -> Option<TreeWriteback> {
    let plan = plan_bibliography_reconcile(snap.tree(), heading_title, entries);
    match plan {
        BibReconcilePlan::NoChange => None,
        BibReconcilePlan::ContiguousSplice {
            start,
            remove_count,
            desired,
        } => {
            let old_total = snap.block_count();
            let end = (start + remove_count).min(old_total);
            let actual_old_len = end - start;
            let mut next_id = snap.next_id();
            let mut new_nodes = Vec::with_capacity(desired.len());
            for mut data in desired {
                data.canonicalize();
                let word_count = data.count_words();
                let est = data.estimate_height_px();
                let id = next_id;
                next_id += 1;
                new_nodes.push(Arc::new(Block {
                    id,
                    data,
                    word_count,
                    height_state: HeightState::Estimated(est),
                    generation: alloc_block_generation(),
                    omitted: false,
                    transclusion_id: None,
                }));
            }
            let mut candidate = snap.tree().clone();
            candidate.splice(start..end, new_nodes);
            if candidate.is_empty() {
                let data = BlockData::Text {
                    text: BlockText::new(),
                };
                let est = data.estimate_height_px();
                let id = next_id;
                next_id += 1;
                candidate.insert(
                    0,
                    Arc::new(Block {
                        id,
                        data,
                        word_count: 0,
                        height_state: HeightState::Estimated(est),
                        generation: alloc_block_generation(),
                        omitted: false,
                        transclusion_id: None,
                    }),
                );
            }
            let new_total = candidate.len();
            let actual_new_len =
                (new_total as isize - old_total as isize + actual_old_len as isize).max(0) as usize;
            Some(TreeWriteback {
                doc_id,
                base_buffer_id: snap.buffer_id(),
                base_root: snap.root_pin(),
                base_version: snap.version,
                candidate_tree: Some(candidate),
                candidate_delta: Some(ComposedBlockDelta {
                    start_block: start,
                    old_len: actual_old_len,
                    new_len: actual_new_len,
                }),
                candidate_next_id: next_id,
                patch: TreePatch::ReconcileBibliography {
                    heading_title: heading_title.to_owned(),
                    entries: entries.to_vec(),
                },
            })
        }
        BibReconcilePlan::ScatteredReplace { .. } => Some(TreeWriteback {
            doc_id,
            base_buffer_id: snap.buffer_id(),
            base_root: snap.root_pin(),
            base_version: snap.version,
            candidate_tree: None,
            candidate_delta: None,
            candidate_next_id: snap.next_id(),
            patch: TreePatch::ReconcileBibliography {
                heading_title: heading_title.to_owned(),
                entries: entries.to_vec(),
            },
        }),
    }
}

/// Reconciles the derived bibliography section (one Level-2 `Heading` followed by one
/// `BibliographyEntry` block per cited source) against `entries` in O(E log B) time without
/// recording an undo entry.
///
/// - When `entries` is empty, removes all `BibliographyEntry` blocks and their preceding managed
///   heading.
/// - When `entries` matches the existing heading and entry blocks exactly, performs no mutation
///   and returns `false`.
pub fn reconcile_bibliography(
    doc: &mut DocumentBuffer,
    heading_title: &str,
    entries: &[BibliographyEntrySpec],
) -> bool {
    let snap = doc.snapshot();
    match plan_bibliography_reconcile(snap.tree(), heading_title, entries) {
        BibReconcilePlan::NoChange => false,
        BibReconcilePlan::ContiguousSplice {
            start,
            remove_count,
            desired,
        } => {
            doc.replace_blocks_without_undo(start, remove_count, &desired);
            true
        }
        BibReconcilePlan::ScatteredReplace {
            existing,
            heading_to_remove,
            desired,
        } => {
            for &idx in existing.iter().rev() {
                doc.replace_blocks_without_undo(idx, 1, &[]);
            }
            if let Some(h_idx) = heading_to_remove
                && h_idx < doc.block_count()
                && is_standard_bib_heading_block(&doc.block(h_idx).data)
            {
                doc.replace_blocks_without_undo(h_idx, 1, &[]);
            }
            if !desired.is_empty() {
                let end = doc.block_count();
                doc.replace_blocks_without_undo(end, 0, &desired);
            }
            true
        }
    }
}

fn try_parse_frontmatter(trimmed: &str) -> Option<String> {
    let mut lines = trimmed.lines();
    if lines.next()?.trim() != "---" {
        return None;
    }
    let rest: Vec<&str> = lines.collect();
    if rest.is_empty() {
        return None;
    }
    let last = rest.last()?.trim();
    if last != "---" && last != "..." {
        return None;
    }
    Some(rest[..rest.len() - 1].join("\n"))
}

fn try_parse_fenced_code(trimmed: &str) -> Option<(String, String)> {
    let mut lines = trimmed.lines();
    let first = lines.next()?.trim();
    let bytes = first.as_bytes();
    let fence_ch = *bytes.first()?;
    if fence_ch != b'`' && fence_ch != b'~' {
        return None;
    }
    let count = bytes.iter().take_while(|&&b| b == fence_ch).count();
    if count < 3 {
        return None;
    }
    let lang = first[count..].trim().to_owned();
    let mut body: Vec<&str> = lines.collect();
    if let Some(last) = body.last() {
        let lt = last.trim().as_bytes();
        if lt.len() >= count && lt.iter().all(|&b| b == fence_ch) {
            body.pop();
        }
    }
    Some((lang, body.join("\n")))
}

fn try_parse_display_math(trimmed: &str) -> Option<String> {
    // Support both single-line `$$...$$` and multi-line `$$\n...\n$$` display blocks.
    if !trimmed.contains('\n') {
        let inner = trimmed.strip_prefix("$$")?.strip_suffix("$$")?.trim();
        if !inner.is_empty() {
            return Some(inner.to_owned());
        }
        return None;
    }
    let mut lines = trimmed.lines();
    if lines.next()?.trim() != "$$" {
        return None;
    }
    let mut body: Vec<&str> = lines.collect();
    if body.last().is_some_and(|l| l.trim() == "$$") {
        body.pop();
    }
    Some(body.join("\n"))
}

fn is_thematic_break(trimmed: &str) -> bool {
    if trimmed.contains('\n') {
        return false;
    }
    let compact: String = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.len() < 3 {
        return false;
    }
    let first = compact.chars().next().unwrap_or(' ');
    matches!(first, '-' | '*' | '_') && compact.chars().all(|c| c == first)
}

fn try_parse_heading(block_text: &str) -> Option<(u8, usize)> {
    let bytes = block_text.as_bytes();
    let hashes = bytes.iter().take_while(|&&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    if bytes.get(hashes) == Some(&b' ') {
        Some((hashes as u8, hashes + 1))
    } else {
        None
    }
}

fn try_parse_gfm_table(trimmed: &str) -> Option<BlockKind> {
    let lines: Vec<&str> = trimmed.lines().collect();
    if lines.len() < 2 {
        return None;
    }
    if !lines[0].contains('|') || !lines[1].contains('|') {
        return None;
    }
    let sep_cells = split_table_row(lines[1]);
    if sep_cells.is_empty() {
        return None;
    }
    let mut alignments = Vec::with_capacity(sep_cells.len());
    for cell in &sep_cells {
        let c = cell.trim();
        let left = c.starts_with(':');
        let right = c.ends_with(':');
        let core = c.trim_start_matches(':').trim_end_matches(':');
        if core.is_empty() || !core.bytes().all(|b| b == b'-') {
            return None;
        }
        alignments.push(match (left, right) {
            (true, true) => TableAlign::Center,
            (true, false) => TableAlign::Left,
            (false, true) => TableAlign::Right,
            (false, false) => TableAlign::None,
        });
    }
    let headers = split_table_row(lines[0]);
    let mut rows = Vec::new();
    for line in &lines[2..] {
        if line.contains('|') {
            rows.push(split_table_row(line));
        }
    }
    Some(BlockKind::Table {
        headers,
        alignments,
        rows,
    })
}

fn split_table_row(line: &str) -> Vec<String> {
    crate::document::split_escaped_pipe_row(line)
}

fn try_parse_footnote_def(block_text: &str) -> Option<(String, usize)> {
    let rest = block_text.strip_prefix("[^")?;
    let close = rest.find("]:")?;
    let label = &rest[..close];
    if label.is_empty() || label.contains(char::is_whitespace) {
        return None;
    }
    let mut body_start = 2 + close + 2;
    if block_text.as_bytes().get(body_start) == Some(&b' ') {
        body_start += 1;
    }
    Some((label.to_owned(), body_start))
}

fn try_parse_list_item(block_text: &str) -> Option<(bool, String, usize)> {
    let leading = block_text.len() - block_text.trim_start_matches(' ').len();
    let rest = &block_text[leading..];
    if rest.starts_with("- ") || rest.starts_with("* ") || rest.starts_with("+ ") {
        return Some((false, rest[..1].to_owned(), leading + 2));
    }
    let digits = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits > 0
        && let Some(after) = rest.as_bytes().get(digits)
        && (*after == b'.' || *after == b')')
        && rest.as_bytes().get(digits + 1) == Some(&b' ')
    {
        return Some((true, rest[..=digits].to_owned(), leading + digits + 2));
    }
    None
}
