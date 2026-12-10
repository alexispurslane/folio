use super::DocumentBuffer;
use super::alloc_block_generation;
use super::block::{Block, BlockData, HeightState};
use super::block_text::BlockText;
use crate::markdown::extract_block_citations;
use crate::sum_tree::BlockSumTree;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::Arc;

/// Schema version tag stored in `.folio` JSON files.
pub const FOLIO_FILE_VERSION: u32 = 1;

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

impl DocumentBuffer {
    /// Loads a native `.folio` JSON document preserving every typed block and ID 1:1.
    pub fn from_folio_json(json_str: &str) -> Result<Self, serde_json::Error> {
        let parsed: FolioDocumentFile = serde_json::from_str(json_str)?;
        let mut next_id = 1u64;
        let mut nodes = Vec::with_capacity(parsed.blocks.len().max(1));
        let mut used_ids = HashSet::new();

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
            let word_count = rec.data.count_words();
            let citations = extract_block_citations(&rec.data);
            let est = rec.data.estimate_height_px();
            nodes.push(Arc::new(Block {
                id,
                data: rec.data,
                word_count,
                citations,
                height_state: HeightState::Estimated(est),
                generation: alloc_block_generation(),
            }));
        }

        Ok(Self {
            tree: BlockSumTree::from_blocks(nodes),
            version: 1,
            next_id,
            undo_log: Vec::new(),
            undo_cursor: None,
            redo_indices: Vec::new(),
        })
    }

    /// Serializes the document to native `.folio` pretty JSON preserving all typed blocks 1:1.
    pub fn to_folio_json(&self) -> Result<String, serde_json::Error> {
        let file = FolioDocumentFile {
            format: "folio".to_owned(),
            version: FOLIO_FILE_VERSION,
            blocks: self
                .iter_blocks(0..self.block_count())
                .map(|b| FolioBlockRecord {
                    id: b.id,
                    data: b.data.clone(),
                })
                .collect(),
        };
        serde_json::to_string_pretty(&file)
    }

    /// Exports the entire document to clean portable Markdown (`.md`).
    pub fn to_markdown(&self) -> String {
        let mut out = String::new();
        let mut numbered_ordinal = 0usize;
        for (idx, b) in self.iter_blocks(0..self.block_count()).enumerate() {
            if matches!(b.data, BlockData::NumberedItem { .. }) {
                numbered_ordinal += 1;
            } else {
                numbered_ordinal = 0;
            }
            if idx > 0 {
                out.push_str("\n\n");
            }
            out.push_str(&b.data.to_markdown(numbered_ordinal));
        }
        out
    }

    pub fn text(&self) -> String {
        self.to_markdown()
    }
}
