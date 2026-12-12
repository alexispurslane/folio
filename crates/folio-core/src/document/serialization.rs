use super::block::{Block, BlockData, HeightState};
use super::block_text::BlockText;
use super::flags::{
    BlockAnnotations, BlockComment, BlockFlags, write_block_annotations_markdown,
};
use super::metadata::DocumentMetadata;
use super::script_md::write_text_directive_markdown;
use super::{DocumentBuffer, DocumentSnapshot, alloc_block_generation_batch};
use crate::block_eval::BlockEvalPool;
use crate::sum_tree::BlockSumTree;
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

/// Schema version tag stored in `.folio` JSON files.
pub const FOLIO_FILE_VERSION: u32 = 1;

/// Minimum block count before `to_markdown` fans out serialization across worker threads.
const PARALLEL_EXPORT_MIN_BLOCKS: usize = 4_096;

/// On-disk JSON envelope for `.folio` documents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolioDocumentFile {
    pub format: String,
    pub version: u32,
    pub blocks: Vec<FolioBlockRecord>,
}

/// Legacy top-level `title_page` JSON payload kept solely for backward-compatible migration
/// into a singleton `BlockData::DocumentMetadata` block on load.
#[derive(Debug, Default, Deserialize)]
struct LegacyTitlePageMeta {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    subtitle: Option<String>,
    #[serde(default)]
    author: Option<String>,
    #[serde(default)]
    credit: Option<String>,
    #[serde(default)]
    draft: Option<String>,
    #[serde(default)]
    date: Option<String>,
    #[serde(default)]
    contact: Option<String>,
}

impl LegacyTitlePageMeta {
    fn into_document_metadata(self) -> DocumentMetadata {
        DocumentMetadata {
            title: self.title.unwrap_or_default(),
            subtitle: self.subtitle.unwrap_or_default(),
            author: self.author.unwrap_or_default(),
            credit: self.credit.unwrap_or_default(),
            draft: self.draft.unwrap_or_default(),
            date: self.date.unwrap_or_default(),
            contact: self.contact.unwrap_or_default(),
            ..DocumentMetadata::default()
        }
    }
}

#[derive(Deserialize)]
struct RawFolioDocumentFile {
    #[serde(default)]
    title_page: Option<LegacyTitlePageMeta>,
    blocks: Vec<FolioBlockRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FolioBlockRecord {
    pub id: u64,
    #[serde(flatten)]
    pub data: BlockData,
    #[serde(default, skip_serializing_if = "BlockFlags::is_empty")]
    pub flags: BlockFlags,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub comments: Vec<BlockComment>,
}

impl<'de> Deserialize<'de> for FolioBlockRecord {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut raw = serde_json::Map::deserialize(deserializer)?;
        let id = raw
            .remove("id")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let mut flags = raw
            .remove("flags")
            .map(serde_json::from_value::<BlockFlags>)
            .transpose()
            .map_err(serde::de::Error::custom)?
            .unwrap_or_default();
        let mut comments = raw
            .remove("comments")
            .map(serde_json::from_value::<Vec<BlockComment>>)
            .transpose()
            .map_err(serde::de::Error::custom)?
            .unwrap_or_default();

        // Migrate legacy v1 `"type": "todo"` / `"Todo"` records cleanly into a Todo-flagged Text block.
        let is_legacy_todo = raw
            .get("type")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|t| t.eq_ignore_ascii_case("todo"));
        let mut data = if is_legacy_todo {
            let legacy_note = raw
                .get("text")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            flags.insert(BlockFlags::TODO);
            if !legacy_note.trim().is_empty() {
                comments.push(BlockComment::new(BlockFlags::TODO, legacy_note));
            }
            BlockData::Text {
                text: BlockText::new(),
            }
        } else {
            serde_json::from_value(serde_json::Value::Object(raw))
                .map_err(serde::de::Error::custom)?
        };
        data.canonicalize();

        Ok(Self {
            id,
            data,
            flags,
            comments,
        })
    }
}

#[derive(Serialize)]
struct BorrowedFolioDocumentFile<'a> {
    format: &'static str,
    version: u32,
    blocks: Vec<BorrowedFolioBlockRecord<'a>>,
}

#[derive(Serialize)]
struct BorrowedFolioBlockRecord<'a> {
    id: u64,
    #[serde(flatten)]
    data: &'a BlockData,
    #[serde(skip_serializing_if = "BlockFlags::is_empty")]
    flags: BlockFlags,
    #[serde(skip_serializing_if = "<[BlockComment]>::is_empty")]
    comments: &'a [BlockComment],
}

impl DocumentBuffer {
    /// Loads a native `.folio` JSON document preserving every typed block, ID, flag bitset,
    /// and flag-tagged comment 1:1, fanning out per-block word counting and SumTree building
    /// across `BlockEvalPool::global()` on large documents.
    pub fn from_folio_json(json_str: &str) -> Result<Self, serde_json::Error> {
        let parsed: RawFolioDocumentFile = serde_json::from_str(json_str)?;
        let mut seen_meta = false;
        let mut deduped: Vec<FolioBlockRecord> = parsed
            .blocks
            .into_iter()
            .filter(|rec| {
                if matches!(rec.data, BlockData::DocumentMetadata(_)) {
                    if seen_meta {
                        return false;
                    }
                    seen_meta = true;
                }
                true
            })
            .collect();
        if let Some(legacy_tp) = parsed.title_page {
            let legacy_meta = legacy_tp.into_document_metadata();
            if !legacy_meta.is_empty() {
                if let Some(existing) = deduped.iter_mut().find_map(|rec| match &mut rec.data {
                    BlockData::DocumentMetadata(m) => Some(m),
                    _ => None,
                }) {
                    existing.fill_blank_from(&legacy_meta);
                } else {
                    deduped.insert(
                        0,
                        FolioBlockRecord {
                            id: 0,
                            data: BlockData::document_metadata(legacy_meta),
                            flags: BlockFlags::EMPTY,
                            comments: Vec::new(),
                        },
                    );
                }
            }
        }
        let records = if deduped.is_empty() {
            vec![FolioBlockRecord {
                id: 1,
                data: BlockData::Text {
                    text: BlockText::new(),
                },
                flags: BlockFlags::EMPTY,
                comments: Vec::new(),
            }]
        } else {
            deduped
        };

        let (mut assigned, next_id) = assign_unique_record_ids(records);
        let mut annotations = BTreeMap::new();
        for rec in &mut assigned {
            if !rec.annotations.is_empty() {
                annotations.insert(rec.id, std::mem::take(&mut rec.annotations));
            }
        }
        let total = assigned.len();
        let base_gen = alloc_block_generation_batch(total as u64);
        let pool = BlockEvalPool::global();
        let workers = pool.worker_count();

        let tree = if total < PARALLEL_EXPORT_MIN_BLOCKS || workers <= 1 {
            let nodes = build_json_block_arcs(assigned, base_gen);
            BlockSumTree::from_blocks(nodes)
        } else {
            let chunk_count = workers.min(total / 2_048).max(1);
            let chunk_size = total.div_ceil(chunk_count);
            let mut chunks: Vec<(u64, Vec<AssignedJsonRecord>)> = Vec::with_capacity(chunk_count);
            let mut offset = 0usize;
            while !assigned.is_empty() {
                let take = chunk_size.min(assigned.len());
                let slice: Vec<AssignedJsonRecord> = assigned.drain(..take).collect();
                chunks.push((base_gen + offset as u64, slice));
                offset += take;
            }
            let block_chunks =
                pool.map_parallel(chunks, |(gen0, slice)| build_json_block_arcs(slice, gen0));
            BlockSumTree::from_block_chunks(block_chunks)
        };

        Ok(Self::from_tree(tree, annotations, next_id))
    }

    /// Serializes the document to native `.folio` pretty JSON preserving all typed blocks,
    /// flags, and flag-tagged comments 1:1 without cloning block payloads.
    pub fn to_folio_json(&self) -> Result<String, serde_json::Error> {
        let blocks: Vec<BorrowedFolioBlockRecord<'_>> = self
            .iter_blocks(0..self.block_count())
            .map(|b| {
                let ann = self.block_annotations_or_empty(b.id);
                BorrowedFolioBlockRecord {
                    id: b.id,
                    data: &b.data,
                    flags: ann.flags(),
                    comments: ann.comments(),
                }
            })
            .collect();
        let file = BorrowedFolioDocumentFile {
            format: "folio",
            version: FOLIO_FILE_VERSION,
            blocks,
        };
        serde_json::to_string_pretty(&file)
    }

    /// Exports the entire document to clean portable Markdown (`.md`), fanning out across
    /// `BlockEvalPool::global()` threads on large documents.
    pub fn to_markdown(&self) -> String {
        let total = self.block_count();
        let pool = BlockEvalPool::global();
        let workers = pool.worker_count();
        if total < PARALLEL_EXPORT_MIN_BLOCKS || workers <= 1 {
            return self.to_markdown_sequential();
        }

        let chunk_count = workers.min(total / 2_048).max(1);
        let chunk_size = total.div_ceil(chunk_count);
        let mut ranges: Vec<(Range<usize>, usize)> = Vec::with_capacity(chunk_count);
        let mut start = 0usize;
        while start < total {
            let end = (start + chunk_size).min(total);
            let prior_ordinal = if start == 0 {
                0
            } else {
                self.numbered_ordinal(start - 1)
            };
            ranges.push((start..end, prior_ordinal));
            start = end;
        }

        let snapshot = self.snapshot();
        let frontmatter = format_leading_metadata_markdown(&snapshot);
        let parts = pool.map_parallel(ranges, move |(range, prior_ord)| {
            format_markdown_snapshot_range(&snapshot, range, prior_ord, true)
        });

        let non_empty_parts: Vec<String> = parts.into_iter().filter(|p| !p.is_empty()).collect();
        let extra = frontmatter.as_ref().map_or(0, |f| f.len() + 2);
        let sep_bytes = non_empty_parts.len().saturating_sub(1) * 2;
        let total_bytes: usize =
            extra + non_empty_parts.iter().map(String::len).sum::<usize>() + sep_bytes;
        let mut out = String::with_capacity(total_bytes);
        if let Some(fm) = frontmatter {
            out.push_str(&fm);
            if !non_empty_parts.is_empty() {
                out.push_str("\n\n");
            }
        }
        for (i, part) in non_empty_parts.into_iter().enumerate() {
            if i > 0 {
                out.push_str("\n\n");
            }
            out.push_str(&part);
        }
        out
    }

    /// Sequential Markdown exporter (used for small files and differential tests).
    pub fn to_markdown_sequential(&self) -> String {
        let snapshot = self.snapshot();
        let body = format_markdown_snapshot_range(&snapshot, 0..self.block_count(), 0, true);
        if let Some(fm) = format_leading_metadata_markdown(&snapshot) {
            if body.is_empty() {
                fm
            } else {
                format!("{fm}\n\n{body}")
            }
        } else {
            body
        }
    }

    pub fn text(&self) -> String {
        self.to_markdown()
    }
}

struct AssignedJsonRecord {
    id: u64,
    data: BlockData,
    annotations: BlockAnnotations,
    omitted: bool,
}

fn assign_unique_record_ids(records: Vec<FolioBlockRecord>) -> (Vec<AssignedJsonRecord>, u64) {
    let mut next_id = 1u64;
    let mut used_ids = HashSet::with_capacity(records.len());
    let mut out = Vec::with_capacity(records.len());
    for mut rec in records {
        rec.data.canonicalize();
        let id = if rec.id != 0 && used_ids.insert(rec.id) {
            rec.id
        } else {
            while !used_ids.insert(next_id) {
                next_id += 1;
            }
            next_id
        };
        next_id = next_id.max(id + 1);
        let annotations = BlockAnnotations::from_parts(rec.flags, rec.comments);
        let omitted = annotations.flags().contains(BlockFlags::OMITTED);
        out.push(AssignedJsonRecord {
            id,
            data: rec.data,
            annotations,
            omitted,
        });
    }
    (out, next_id)
}

fn build_json_block_arcs(records: Vec<AssignedJsonRecord>, base_gen: u64) -> Vec<Arc<Block>> {
    records
        .into_iter()
        .enumerate()
        .map(|(i, rec)| {
            let word_count = rec.data.count_words();
            let est = rec.data.estimate_height_px();
            Arc::new(Block {
                id: rec.id,
                data: rec.data,
                word_count,
                height_state: HeightState::Estimated(est),
                generation: base_gen + i as u64,
                omitted: rec.omitted,
            })
        })
        .collect()
}

fn format_leading_metadata_markdown(snapshot: &DocumentSnapshot) -> Option<String> {
    let meta_idx = snapshot.metadata_block_index()?;
    let b = snapshot.block(meta_idx);
    let mut out = String::new();
    b.data.write_markdown(0, &mut out);
    let ann = snapshot.block_annotations_or_empty(b.id);
    if !ann.is_empty() {
        out.push('\n');
        write_block_annotations_markdown(ann, &mut out);
        if out.ends_with('\n') {
            out.pop();
        }
    }
    Some(out)
}

fn format_markdown_snapshot_range(
    snapshot: &DocumentSnapshot,
    range: Range<usize>,
    initial_ordinal: usize,
    skip_metadata: bool,
) -> String {
    let est_bytes = range.len().saturating_mul(160);
    let mut out = String::with_capacity(est_bytes);
    let mut numbered_ordinal = initial_ordinal;
    let mut emitted = 0usize;
    let total_blocks = snapshot.block_count();
    for b in snapshot.iter_blocks(range) {
        if skip_metadata && matches!(b.data, BlockData::DocumentMetadata(_)) {
            numbered_ordinal = 0;
            continue;
        }
        let ann = snapshot.block_annotations_or_empty(b.id);
        let is_sole_unannotated_empty_text = total_blocks == 1
            && ann.is_empty()
            && matches!(&b.data, BlockData::Text { text } if text.len_bytes() == 0);
        if matches!(b.data, BlockData::NumberedItem { .. }) {
            numbered_ordinal += 1;
        } else {
            numbered_ordinal = 0;
        }
        if emitted > 0 {
            out.push_str("\n\n");
        }
        emitted += 1;
        write_block_annotations_markdown(ann, &mut out);
        match &b.data {
            BlockData::Text { text } if !text.has_non_whitespace() => {
                if is_sole_unannotated_empty_text {
                    // Sole unannotated empty document emits "".
                } else if text.len_bytes() == 0 && !ann.is_empty() {
                    if out.ends_with('\n') {
                        out.pop();
                    }
                } else {
                    write_text_directive_markdown(text, &mut out);
                }
            }
            _ => b.data.write_markdown(numbered_ordinal, &mut out),
        }
    }
    out
}
