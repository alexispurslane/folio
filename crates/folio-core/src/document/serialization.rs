use super::block::{Block, BlockData, HeightState};
use super::block_text::BlockText;
use super::{DocumentBuffer, DocumentSnapshot, alloc_block_generation_batch};
use crate::block_eval::BlockEvalPool;
use crate::markdown::extract_block_citations;
use crate::sum_tree::BlockSumTree;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolioBlockRecord {
    pub id: u64,
    #[serde(flatten)]
    pub data: BlockData,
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
}

impl DocumentBuffer {
    /// Loads a native `.folio` JSON document preserving every typed block and ID 1:1,
    /// fanning out per-block citation extraction, word counting, and SumTree building across
    /// `BlockEvalPool::global()` on large documents.
    pub fn from_folio_json(json_str: &str) -> Result<Self, serde_json::Error> {
        let parsed: FolioDocumentFile = serde_json::from_str(json_str)?;
        let records = if parsed.blocks.is_empty() {
            vec![FolioBlockRecord {
                id: 1,
                data: BlockData::Text {
                    text: BlockText::new(),
                },
            }]
        } else {
            parsed.blocks
        };

        let (mut assigned, next_id) = assign_unique_record_ids(records);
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
            let mut chunks: Vec<(u64, Vec<(u64, BlockData)>)> = Vec::with_capacity(chunk_count);
            let mut offset = 0usize;
            while !assigned.is_empty() {
                let take = chunk_size.min(assigned.len());
                let slice: Vec<(u64, BlockData)> = assigned.drain(..take).collect();
                chunks.push((base_gen + offset as u64, slice));
                offset += take;
            }
            let block_chunks =
                pool.map_parallel(chunks, |(gen0, slice)| build_json_block_arcs(slice, gen0));
            BlockSumTree::from_block_chunks(block_chunks)
        };

        Ok(Self {
            tree,
            version: 1,
            next_id,
            undo_log: Vec::new(),
            undo_cursor: None,
            redo_indices: Vec::new(),
        })
    }

    /// Serializes the document to native `.folio` pretty JSON preserving all typed blocks 1:1
    /// without cloning block payloads.
    pub fn to_folio_json(&self) -> Result<String, serde_json::Error> {
        let blocks: Vec<BorrowedFolioBlockRecord<'_>> = self
            .iter_blocks(0..self.block_count())
            .map(|b| BorrowedFolioBlockRecord {
                id: b.id,
                data: &b.data,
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
        let parts = pool.map_parallel(ranges, move |(range, prior_ord)| {
            format_markdown_snapshot_range(&snapshot, range, prior_ord)
        });

        let sep_bytes = parts.len().saturating_sub(1) * 2;
        let total_bytes: usize = parts.iter().map(String::len).sum::<usize>() + sep_bytes;
        let mut out = String::with_capacity(total_bytes);
        for (i, part) in parts.into_iter().enumerate() {
            if i > 0 {
                out.push_str("\n\n");
            }
            out.push_str(&part);
        }
        out
    }

    /// Sequential Markdown exporter (used for small files and differential tests).
    pub fn to_markdown_sequential(&self) -> String {
        format_markdown_snapshot_range(&self.snapshot(), 0..self.block_count(), 0)
    }

    pub fn text(&self) -> String {
        self.to_markdown()
    }
}

fn assign_unique_record_ids(records: Vec<FolioBlockRecord>) -> (Vec<(u64, BlockData)>, u64) {
    let mut next_id = 1u64;
    let mut used_ids = HashSet::with_capacity(records.len());
    let mut out = Vec::with_capacity(records.len());
    for rec in records {
        let id = if rec.id != 0 && used_ids.insert(rec.id) {
            rec.id
        } else {
            while !used_ids.insert(next_id) {
                next_id += 1;
            }
            next_id
        };
        next_id = next_id.max(id + 1);
        out.push((id, rec.data));
    }
    (out, next_id)
}

fn build_json_block_arcs(records: Vec<(u64, BlockData)>, base_gen: u64) -> Vec<Arc<Block>> {
    records
        .into_iter()
        .enumerate()
        .map(|(i, (id, data))| {
            let word_count = data.count_words();
            let citations = extract_block_citations(&data);
            let est = data.estimate_height_px();
            Arc::new(Block {
                id,
                data,
                word_count,
                citations,
                height_state: HeightState::Estimated(est),
                generation: base_gen + i as u64,
            })
        })
        .collect()
}

fn format_markdown_snapshot_range(
    snapshot: &DocumentSnapshot,
    range: Range<usize>,
    initial_ordinal: usize,
) -> String {
    let est_bytes = range.len().saturating_mul(160);
    let mut out = String::with_capacity(est_bytes);
    let mut numbered_ordinal = initial_ordinal;
    for (idx, b) in snapshot.iter_blocks(range).enumerate() {
        if matches!(b.data, BlockData::NumberedItem { .. }) {
            numbered_ordinal += 1;
        } else {
            numbered_ordinal = 0;
        }
        if idx > 0 {
            out.push_str("\n\n");
        }
        b.data.write_markdown(numbered_ordinal, &mut out);
    }
    out
}
