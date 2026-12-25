//! Inline paste (`paste_inline_text`) and shared splice-endpoint helpers for [`DocumentBuffer`].

use super::block::{BlockData, BlockType, DocPos, make_block_with_text};
use super::block_text::BlockText;
use super::{DocumentBuffer, EditOutcome, SpliceBlocksOp, SpliceEntry};
use std::ops::Range;

pub(super) struct SpliceEndpoints {
    pub(super) start_id: u64,
    pub(super) start_is_transcluded: bool,
    pub(super) start_data: BlockData,
    pub(super) start_type: BlockType,
    pub(super) head_text: BlockText,
    pub(super) tail_text: BlockText,
}

impl SpliceEndpoints {
    pub(super) fn first_entry(&self, block: BlockData) -> SpliceEntry {
        if self.start_is_transcluded {
            SpliceEntry::fresh(block)
        } else {
            SpliceEntry::preserve(self.start_id, block)
        }
    }
}

pub(super) fn merge_endpoints_with_inline(
    ep: &SpliceEndpoints,
    start_block: usize,
    middle: &str,
) -> (Vec<SpliceEntry>, DocPos) {
    let mut merged = ep.head_text.clone();
    merged.push_str(middle);
    let caret_off = merged.len_bytes();
    let merged = BlockText::concat(&merged, &ep.tail_text);
    let first = make_block_with_text(ep.start_type, &ep.start_data, merged);
    (
        vec![ep.first_entry(first)],
        DocPos::new(start_block, caret_off),
    )
}

fn split_endpoints_with_multiline_inline(
    ep: &SpliceEndpoints,
    start_block: usize,
    trimmed: &str,
) -> (Vec<SpliceEntry>, DocPos) {
    let lines: Vec<&str> = trimmed.split('\n').collect();
    let mut inserted = Vec::with_capacity(lines.len());
    let mut first_text = ep.head_text.clone();
    first_text.push_str(lines[0]);
    let first_block = make_block_with_text(ep.start_type, &ep.start_data, first_text);
    inserted.push(ep.first_entry(first_block));

    for &mid in &lines[1..lines.len() - 1] {
        if mid.trim().is_empty() {
            continue;
        }
        inserted.push(SpliceEntry::fresh(BlockData::text(mid)));
    }

    let last_piece = lines[lines.len() - 1];
    let last_caret = last_piece.len();
    let last_text = BlockText::concat(&BlockText::from_str_slice(last_piece), &ep.tail_text);
    inserted.push(SpliceEntry::fresh(BlockData::Text { text: last_text }));
    let caret = DocPos::new(start_block + inserted.len() - 1, last_caret);
    (inserted, caret)
}

impl DocumentBuffer {
    pub(super) fn clamp_ordered_range(&self, range: Range<DocPos>) -> (DocPos, DocPos) {
        let start = self.clamp_pos(range.start);
        let end = self.clamp_pos(range.end);
        if start <= end {
            (start, end)
        } else {
            (end, start)
        }
    }

    pub(super) fn extract_splice_endpoints(&self, start: DocPos, end: DocPos) -> SpliceEndpoints {
        let start_id = self.block(start.block).id;
        let start_is_transcluded = self.block(start.block).transclusion_id.is_some();
        let start_data = self.block(start.block).data.clone();
        let head_text = if start_is_transcluded {
            BlockText::new()
        } else {
            start_data.editable_block_text().byte_slice(0..start.offset)
        };
        let tail_text = if self.block(end.block).transclusion_id.is_some() {
            BlockText::new()
        } else {
            let end_bt = self.block(end.block).data.editable_block_text();
            end_bt.byte_slice(end.offset..end_bt.len_bytes())
        };
        let start_type = if start_is_transcluded || matches!(start_data, BlockData::Divider) {
            BlockType::Text
        } else {
            start_data.block_type()
        };
        SpliceEndpoints {
            start_id,
            start_is_transcluded,
            start_data,
            start_type,
            head_text,
            tail_text,
        }
    }

    fn clamp_inline_paste_range(
        &self,
        mut start: DocPos,
        mut end: DocPos,
        cursor_before: DocPos,
    ) -> Result<(DocPos, DocPos), DocPos> {
        if self.range_violates_transclusion_boundary(start, end) {
            return Err(cursor_before);
        }
        if matches!(
            self.block(start.block).data,
            BlockData::DocumentMetadata(_)
        ) {
            if start.block == end.block {
                return Err(start);
            }
            start = DocPos::new(start.block + 1, 0);
        }
        if start.block == end.block
            && matches!(
                self.block(start.block).data,
                BlockData::BibliographyEntry { .. }
            )
        {
            return Err(cursor_before);
        }
        if matches!(
            self.block(end.block).data,
            BlockData::BibliographyEntry { .. }
        ) {
            let bib_tail = self.managed_bibliography_tail_start();
            let mut target_end = if end.block >= bib_tail {
                bib_tail
            } else {
                end.block
            };
            while target_end > 0
                && matches!(
                    self.block(target_end - 1).data,
                    BlockData::BibliographyEntry { .. }
                )
            {
                target_end -= 1;
            }
            if target_end == 0 {
                return Err(cursor_before);
            }
            end = DocPos::new(target_end - 1, self.block_text_len(target_end - 1));
            if start >= end {
                return Err(cursor_before);
            }
        }
        while start.block < end.block
            && matches!(
                self.block(start.block).data,
                BlockData::BibliographyEntry { .. }
            )
        {
            start = DocPos::new(start.block + 1, 0);
        }
        if (start.block == end.block
            && matches!(
                self.block(start.block).data,
                BlockData::BibliographyEntry { .. } | BlockData::Divider
            ))
            || self.range_violates_transclusion_boundary(start, end)
        {
            return Err(cursor_before);
        }
        Ok((start, end))
    }

    /// Pastes non-whole-block text inline at `range`, splitting into sibling plain text blocks
    /// ONLY when the trimmed payload contains internal newlines (such as a partial cross-block
    /// selection). Never adds phantom leading or trailing blocks for outer newlines, never
    /// parses Markdown block prefixes (`# `, `- `, `---`) or Folio metadata/flag HTML comments
    /// into structural blocks, and protects read-only/non-text blocks (`DocumentMetadata`,
    /// `Divider`, `BibliographyEntry`, transclusion boundaries).
    pub fn paste_inline_text(
        &mut self,
        range: Range<DocPos>,
        raw_text: &str,
        cursor_before: DocPos,
    ) -> EditOutcome {
        let normalized = super::md_escape::normalize_crlf_to_lf(raw_text);
        let normalized = normalized.as_ref();
        let (start, end) = self.clamp_ordered_range(range);
        let cursor_before = self.clamp_pos(cursor_before);

        let (start, end) = match self.clamp_inline_paste_range(start, end, cursor_before) {
            Ok(clamped) => clamped,
            Err(noop_cursor) => {
                return EditOutcome {
                    version: self.version,
                    dirty_blocks: 0..0,
                    new_cursor: noop_cursor,
                };
            }
        };

        if start.block == end.block && self.block(start.block).data.allows_internal_newlines() {
            if normalized.is_empty() && start == end {
                return EditOutcome {
                    version: self.version,
                    dirty_blocks: 0..0,
                    new_cursor: cursor_before,
                };
            }
            return self.replace_single_block_range(start, end.offset, normalized, cursor_before);
        }

        let trimmed = normalized.trim_matches('\n');
        if trimmed.is_empty() && start == end {
            return EditOutcome {
                version: self.version,
                dirty_blocks: 0..0,
                new_cursor: cursor_before,
            };
        }
        if !trimmed.contains('\n') && start.block == end.block {
            return self.replace_single_block_range(start, end.offset, trimmed, cursor_before);
        }

        let remove_count = end.block - start.block + 1;
        let ep = self.extract_splice_endpoints(start, end);
        let (mut inserted_entries, cursor_after) = if !trimmed.contains('\n') {
            merge_endpoints_with_inline(&ep, start.block, trimmed)
        } else {
            split_endpoints_with_multiline_inline(&ep, start.block, trimmed)
        };
        self.enforce_singleton_metadata_in_splice(
            start.block,
            end.block,
            ep.start_id,
            &mut inserted_entries,
        );
        self.splice_blocks_with_undo(SpliceBlocksOp {
            start: start.block,
            remove_count,
            inserted: inserted_entries,
            cursor_before,
            cursor_after,
        })
    }
}
