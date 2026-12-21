use super::block::{BlockData, BlockType, CalloutKind, DocPos, make_block_with_text};
use super::block_text::BlockText;
use super::markdown_blocks::{
    parse_gfm_callout_marker, parse_markdown_to_annotated_blocks_sequential,
    parse_single_line_or_text,
};
use super::{BlockUndoOp, DocumentBuffer, EditOutcome, SpliceBlocksOp, SpliceEntry, UndoRecord};
use std::collections::HashSet;
use std::ops::Range;

impl DocumentBuffer {
    /// Extracts plain/Markdown text spanning `start..end` across one or multiple blocks.
    pub fn extract_range_text(&self, range: Range<DocPos>) -> String {
        let start = self.clamp_pos(range.start);
        let end = self.clamp_pos(range.end);
        if start >= end {
            return String::new();
        }
        if start.block == end.block {
            let t = self.block(start.block).data.editable_block_text();
            return t.slice_string(start.offset..end.offset);
        }
        let mut out = String::new();
        let first = self.block(start.block).data.editable_block_text();
        out.push_str(&first.slice_string(start.offset..first.len_bytes()));
        for (rel_i, b) in self.iter_blocks((start.block + 1)..end.block).enumerate() {
            let idx = start.block + 1 + rel_i;
            out.push_str("\n\n");
            let ord = self.numbered_ordinal(idx);
            out.push_str(&b.data.to_markdown(ord));
        }
        out.push_str("\n\n");
        let last = self.block(end.block).data.editable_block_text();
        out.push_str(&last.slice_string(0..end.offset));
        out
    }

    fn enforce_singleton_metadata_in_splice(
        &self,
        start_block: usize,
        _end_block: usize,
        start_id: u64,
        inserted_entries: &mut Vec<SpliceEntry>,
    ) {
        let mut seen_meta = start_block > 0;
        inserted_entries.retain(|entry| {
            if matches!(entry.data, BlockData::DocumentMetadata(_)) {
                if seen_meta {
                    return false;
                }
                seen_meta = true;
            }
            true
        });
        if inserted_entries.is_empty() {
            inserted_entries.push(SpliceEntry::preserve(
                start_id,
                BlockData::Text {
                    text: BlockText::new(),
                },
            ));
        }
    }

    /// Inserts UTF-8 text at `pos`.
    pub fn insert_text(&mut self, pos: DocPos, text: &str) -> EditOutcome {
        self.replace_range(pos..pos, text, pos)
    }

    /// Replaces `range` (single-block or cross-block) with `replacement` in O(log B + log N_block).
    pub fn replace_range(
        &mut self,
        range: Range<DocPos>,
        replacement: &str,
        cursor_before: DocPos,
    ) -> EditOutcome {
        let replacement = super::md_escape::normalize_crlf_to_lf(replacement);
        let replacement = replacement.as_ref();
        let start = self.clamp_pos(range.start);
        let end = self.clamp_pos(range.end);
        let (start, end) = if start <= end {
            (start, end)
        } else {
            (end, start)
        };
        let cursor_before = self.clamp_pos(cursor_before);

        if self.range_violates_transclusion_boundary(start, end) {
            return EditOutcome {
                version: self.version,
                dirty_blocks: 0..0,
                new_cursor: cursor_before,
            };
        }

        self.undo_cursor = None;
        self.redo_indices.clear();

        // Preserve singleton DocumentMetadata blocks: single-block edits are a no-op,
        // and cross-block replacements starting at DocumentMetadata keep block 0 untouched
        // by advancing the replacement start to the first editable block.
        let mut start = start;
        if matches!(
            self.block(start.block).data,
            BlockData::DocumentMetadata(_)
        ) {
            if start.block == end.block {
                return EditOutcome {
                    version: self.version,
                    dirty_blocks: 0..0,
                    new_cursor: start,
                };
            }
            start = DocPos::new(start.block + 1, 0);
        }
        let allows_nl = self.block(start.block).data.allows_internal_newlines();
        let is_divider = matches!(self.block(start.block).data, BlockData::Divider);
        if start.block == end.block && !is_divider && (!replacement.contains('\n') || allows_nl) {
            return self.replace_single_block_range(start, end.offset, replacement, cursor_before);
        }

        // Structural path: single-block divider replacement, multi-line paste, or cross-block replace.
        let remove_count = end.block - start.block + 1;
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

        let mut inserted_entries: Vec<SpliceEntry> = Vec::new();
        let cursor_after: DocPos = if head_text.len_bytes() == 0
            && tail_text.len_bytes() == 0
            && (replacement.contains("<!-- folio:flags ")
                || replacement.contains("<!-- folio:comment ")
                || replacement.contains("<!-- folio:block "))
        {
            let parsed = parse_markdown_to_annotated_blocks_sequential(replacement);
            let last_idx = parsed.len().saturating_sub(1);
            let last_len = parsed
                .last()
                .map_or(0, |b| b.data.editable_len());
            for (i, blk) in parsed.into_iter().enumerate() {
                if i == 0 && !start_is_transcluded {
                    inserted_entries.push(SpliceEntry::preserve_with_annotations(
                        start_id,
                        blk.data,
                        blk.annotations,
                    ));
                } else {
                    inserted_entries.push(SpliceEntry::fresh_annotated(blk.data, blk.annotations));
                }
            }
            DocPos::new(start.block + last_idx, last_len)
        } else if !replacement.contains('\n') {
            let mut merged = head_text;
            merged.push_str(replacement);
            let caret_off = merged.len_bytes();
            let merged = BlockText::concat(&merged, &tail_text);
            let first = if start_is_transcluded || matches!(start_data, BlockData::Divider) {
                BlockData::Text { text: merged }
            } else {
                make_block_with_text(start_type, &start_data, merged)
            };
            if start_is_transcluded {
                inserted_entries.push(SpliceEntry::fresh(first));
            } else {
                inserted_entries.push(SpliceEntry::preserve(start_id, first));
            }
            DocPos::new(start.block, caret_off)
        } else {
            let lines: Vec<&str> = replacement.split('\n').collect();
            let mut first_text = head_text;
            first_text.push_str(lines[0]);
            let first_block = make_block_with_text(start_type, &start_data, first_text);
            if start_is_transcluded {
                inserted_entries.push(SpliceEntry::fresh(first_block));
            } else {
                inserted_entries.push(SpliceEntry::preserve(start_id, first_block));
            }

            for &mid in &lines[1..lines.len() - 1] {
                if mid.trim().is_empty() {
                    continue;
                }
                inserted_entries.push(SpliceEntry::fresh(parse_single_line_or_text(mid)));
            }

            let last_piece = lines[lines.len() - 1];
            let last_caret = last_piece.len();
            let last_text = BlockText::concat(&BlockText::from_str_slice(last_piece), &tail_text);
            let next_kind = if matches!(
                start_type,
                BlockType::BulletItem | BlockType::NumberedItem | BlockType::Quote
            ) {
                start_type
            } else {
                BlockType::Text
            };
            inserted_entries.push(SpliceEntry::fresh(make_block_with_text(
                next_kind,
                &start_data,
                last_text,
            )));
            DocPos::new(start.block + inserted_entries.len() - 1, last_caret)
        };

        self.enforce_singleton_metadata_in_splice(
            start.block,
            end.block,
            start_id,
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

    fn replace_single_block_range(
        &mut self,
        start: DocPos,
        end_offset: usize,
        replacement: &str,
        cursor_before: DocPos,
    ) -> EditOutcome {
        if let BlockData::Latex { tex } = &self.block(start.block).data {
            let cow = tex.as_cow();
            if replacement.contains('$') || cow.contains('$') {
                let mut candidate = cow.into_owned();
                candidate.replace_range(start.offset..end_offset, replacement);
                if super::md_escape::latex_has_bare_fence_line(&candidate) {
                    let clean = super::md_escape::canonicalize_latex_tex(&candidate);
                    let next_off = (start.offset + replacement.len()).min(clean.len());
                    return self.replace_block_data_with_undo(
                        start.block,
                        BlockData::latex(clean.as_ref()),
                        cursor_before,
                        DocPos::new(start.block, next_off),
                    );
                }
            }
        }
        let is_structured_transient = matches!(
            self.block(start.block).data,
            BlockData::Table { .. } | BlockData::Image { .. } | BlockData::Video { .. }
        );
        let old_structured = is_structured_transient.then(|| self.block(start.block).data.clone());
        let removed = self.apply_edit_text(start.block, start.offset..end_offset, replacement);
        let cursor_after = DocPos::new(start.block, start.offset + replacement.len());
        let op = match old_structured {
            Some(old_data) => BlockUndoOp::ReplaceBlockData {
                block_idx: start.block,
                old_data,
            },
            None => BlockUndoOp::EditText {
                block_idx: start.block,
                byte_start: start.offset,
                removed,
                inserted: replacement.to_owned(),
            },
        };
        self.undo_log.push(UndoRecord {
            op,
            cursor_before,
            cursor_after,
        });
        EditOutcome {
            version: self.version,
            dirty_blocks: start.block..(start.block + 1),
            new_cursor: cursor_after,
        }
    }

    /// Notion-style smart `Enter` in O(log B + log N_block).
    pub fn smart_enter(&mut self, pos: DocPos, selection: Option<Range<DocPos>>) -> EditOutcome {
        let pos = if let Some(sel) = selection {
            self.replace_range(sel, "", pos).new_cursor
        } else {
            self.clamp_pos(pos)
        };

        let block_idx = pos.block;
        if self.block(block_idx).transclusion_id.is_some()
            && !matches!(self.block(block_idx).data, BlockData::Transclusion { .. })
        {
            return EditOutcome {
                version: self.version,
                dirty_blocks: 0..0,
                new_cursor: pos,
            };
        }
        let data = self.block(block_idx).data.clone();

        if data.allows_internal_newlines() {
            return self.replace_range(pos..pos, "\n", pos);
        }

        if data.is_script() {
            return self.smart_enter_script(block_idx, pos);
        }

        if let Some(outcome) = self.try_enter_block_shortcut(block_idx, &data, pos) {
            return outcome;
        }

        if matches!(
            data,
            BlockData::BulletItem { ref text }
                | BlockData::NumberedItem { ref text }
                | BlockData::Quote { ref text }
                | BlockData::Callout { ref text, .. }
                if text.len_bytes() == 0
        ) {
            return self.replace_block_data_with_undo(
                block_idx,
                BlockData::Text {
                    text: BlockText::new(),
                },
                pos,
                DocPos::new(block_idx, 0),
            );
        }

        if matches!(
            data,
            BlockData::Divider
                | BlockData::DocumentMetadata(_)
                | BlockData::Image { .. }
                | BlockData::Video { .. }
                | BlockData::Transclusion { .. }
                | BlockData::BibliographyEntry { .. }
        ) {
            return self.insert_new_blocks_with_undo(
                block_idx + 1,
                vec![BlockData::Text {
                    text: BlockText::new(),
                }],
                pos,
                DocPos::new(block_idx + 1, 0),
            );
        }

        let cur_type = data.block_type();
        let len_bytes = data.editable_len();

        // Enter at offset 0 of a NON-EMPTY block inserts a blank block BEFORE it and pushes it down.
        if pos.offset == 0 && len_bytes > 0 {
            let before_data = match cur_type {
                BlockType::BulletItem => BlockData::BulletItem {
                    text: BlockText::new(),
                },
                BlockType::NumberedItem => BlockData::NumberedItem {
                    text: BlockText::new(),
                },
                _ => BlockData::Text {
                    text: BlockText::new(),
                },
            };
            return self.insert_new_blocks_with_undo(
                block_idx,
                vec![before_data],
                pos,
                DocPos::new(block_idx + 1, 0),
            );
        }

        // Split the inner BlockText and create the guessed next block below, preserving
        // durable BlockId and stored annotations on the upper block.
        let id = self.block(block_idx).id;
        let (left_text, right_text) = data.editable_block_text().split_at_byte(pos.offset);

        let first_block = make_block_with_text(cur_type, &data, left_text);
        let next_type = match cur_type {
            BlockType::BulletItem => BlockType::BulletItem,
            BlockType::NumberedItem => BlockType::NumberedItem,
            BlockType::Quote => BlockType::Quote,
            _ => BlockType::Text,
        };
        let second_block = make_block_with_text(next_type, &data, right_text);

        self.splice_blocks_with_undo(SpliceBlocksOp {
            start: block_idx,
            remove_count: 1,
            inserted: vec![
                SpliceEntry::preserve(id, first_block),
                SpliceEntry::fresh(second_block),
            ],
            cursor_before: pos,
            cursor_after: DocPos::new(block_idx + 1, 0),
        })
    }

    /// Returns `true` when pressing `Enter` in block `block_idx` would fire a Markdown block
    /// shortcut if the block's text were `text` (for example `---` becoming a Divider).
    pub fn enter_shortcut_matches_text(&self, block_idx: usize, text: &str) -> bool {
        block_idx < self.block_count()
            && classify_enter_shortcut(&self.block(block_idx).data, text).is_some()
    }

    fn try_enter_block_shortcut(
        &mut self,
        block_idx: usize,
        data: &BlockData,
        pos: DocPos,
    ) -> Option<EditOutcome> {
        let owned = data.editable_text();
        let shortcut = classify_enter_shortcut(data, &owned)?;
        Some(match shortcut {
            EnterShortcut::Divider => self.convert_block_to_divider_with_next_text(block_idx, pos),
            EnterShortcut::Latex => self.replace_block_data_with_undo(
                block_idx,
                BlockData::Latex {
                    tex: BlockText::new(),
                },
                pos,
                DocPos::new(block_idx, 0),
            ),
            EnterShortcut::Code { language } => self.replace_block_data_with_undo(
                block_idx,
                BlockData::Code {
                    language: language.to_owned(),
                    code: BlockText::new(),
                },
                pos,
                DocPos::new(block_idx, 0),
            ),
            EnterShortcut::Callout { kind, rest } => self.replace_block_data_with_undo(
                block_idx,
                BlockData::callout(kind, rest),
                pos,
                DocPos::new(block_idx, rest.len()),
            ),
        })
    }

    pub fn exit_block_below(&mut self, pos: DocPos) -> EditOutcome {
        let pos = self.clamp_pos(pos);
        self.commit_transient_edit(pos.block);
        self.insert_new_blocks_with_undo(
            pos.block + 1,
            vec![BlockData::Text {
                text: BlockText::new(),
            }],
            pos,
            DocPos::new(pos.block + 1, 0),
        )
    }

    fn downgrade_non_empty_code_or_latex(
        &mut self,
        b_idx: usize,
        data: &BlockData,
        pos: DocPos,
    ) -> EditOutcome {
        let id = self.block(b_idx).id;
        let raw = data.editable_text().into_owned();
        let text_entries: Vec<SpliceEntry> = raw
            .split('\n')
            .enumerate()
            .map(|(i, line)| {
                let blk = BlockData::Text {
                    text: BlockText::from_str_slice(line),
                };
                if i == 0 {
                    SpliceEntry::preserve(id, blk)
                } else {
                    SpliceEntry::fresh(blk)
                }
            })
            .collect();
        self.splice_blocks_with_undo(SpliceBlocksOp {
            start: b_idx,
            remove_count: 1,
            inserted: text_entries,
            cursor_before: pos,
            cursor_after: DocPos::new(b_idx, 0),
        })
    }

    /// Notion-style smart `Backspace` in O(log B + log N_block).
    pub fn smart_backspace(
        &mut self,
        pos: DocPos,
        selection: Option<Range<DocPos>>,
    ) -> EditOutcome {
        if let Some(sel) = selection {
            return self.replace_range(sel, "", pos);
        }
        let pos = self.clamp_pos(pos);
        let b_idx = pos.block;
        let data = self.block(b_idx).data.clone();

        if pos.offset > 0 {
            let prev = data.editable_block_text().prev_char_boundary(pos.offset);
            return self.replace_range(DocPos::new(b_idx, prev)..pos, "", pos);
        }

        if let BlockData::Script { kind, ref text, .. } = data
            && text.len_bytes() == 0
        {
            return self.smart_backspace_empty_script(b_idx, kind, pos);
        }

        if matches!(
            data,
            BlockData::Heading { .. }
                | BlockData::BulletItem { .. }
                | BlockData::NumberedItem { .. }
                | BlockData::Quote { .. }
                | BlockData::Callout { .. }
        ) {
            let plain = data.editable_block_text().into_owned();
            return self.replace_block_data_with_undo(
                b_idx,
                BlockData::Text { text: plain },
                pos,
                DocPos::new(b_idx, 0),
            );
        }

        // Backspace at offset 0 of a non-empty Code or LaTeX block downgrades it to Text
        // (preserving all content, splitting multi-line blocks cleanly into Text paragraphs)
        // instead of destroying it into the previous block.
        if matches!(data, BlockData::Code { ref code, .. } if code.len_bytes() > 0)
            || matches!(data, BlockData::Latex { ref tex } if tex.len_bytes() > 0)
        {
            return self.downgrade_non_empty_code_or_latex(b_idx, &data, pos);
        }

        if matches!(
            data,
            BlockData::Divider
                | BlockData::DocumentMetadata(_)
                | BlockData::Image { .. }
                | BlockData::Video { .. }
                | BlockData::Transclusion { .. }
        )
            || matches!(data, BlockData::Code { ref code, .. } if code.len_bytes() == 0)
            || matches!(data, BlockData::Latex { ref tex } if tex.len_bytes() == 0)
        {
            if self.block_count() == 1 {
                return self.replace_block_data_with_undo(
                    0,
                    BlockData::Text {
                        text: BlockText::new(),
                    },
                    pos,
                    DocPos::ZERO,
                );
            }
            let target_block = b_idx.saturating_sub(1);
            let target_off = if b_idx > 0 {
                self.block_text_len(target_block)
            } else {
                0
            };
            return self.splice_blocks_with_undo(SpliceBlocksOp {
                start: b_idx,
                remove_count: 1,
                inserted: Vec::new(),
                cursor_before: pos,
                cursor_after: DocPos::new(target_block, target_off),
            });
        }

        if b_idx == 0 {
            return EditOutcome {
                version: self.version,
                dirty_blocks: 0..0,
                new_cursor: pos,
            };
        }

        let prev_tid = self.block(b_idx - 1).transclusion_id;
        let cur_tid = self.block(b_idx).transclusion_id;
        if prev_tid != cur_tid {
            if cur_tid.is_none() && data.editable_block_text().len_bytes() == 0 {
                let prev_end = self.block(b_idx - 1).data.editable_len();
                return self.splice_blocks_with_undo(SpliceBlocksOp {
                    start: b_idx,
                    remove_count: 1,
                    inserted: Vec::new(),
                    cursor_before: pos,
                    cursor_after: DocPos::new(b_idx - 1, prev_end),
                });
            }
            return EditOutcome {
                version: self.version,
                dirty_blocks: b_idx..b_idx,
                new_cursor: pos,
            };
        }

        let prev_data = self.block(b_idx - 1).data.clone();
        if matches!(prev_data, BlockData::Divider)
            || matches!(prev_data, BlockData::Text { ref text } if text.len_bytes() == 0)
        {
            return self.splice_blocks_with_undo(SpliceBlocksOp {
                start: b_idx - 1,
                remove_count: 1,
                inserted: Vec::new(),
                cursor_before: pos,
                cursor_after: DocPos::new(b_idx - 1, 0),
            });
        }

        let cur_text = data.editable_block_text();
        if !prev_data.supports_inline_markdown() {
            let prev_end = prev_data.editable_len();
            if cur_text.len_bytes() == 0 {
                return self.splice_blocks_with_undo(SpliceBlocksOp {
                    start: b_idx,
                    remove_count: 1,
                    inserted: Vec::new(),
                    cursor_before: pos,
                    cursor_after: DocPos::new(b_idx - 1, prev_end),
                });
            }
            // Do not merge prose into a preceding Code/LaTeX/Table/Image block or unexpectedly
            // jump the caret into it while the current block still holds text.
            return EditOutcome {
                version: self.version,
                dirty_blocks: b_idx..b_idx,
                new_cursor: pos,
            };
        }

        let prev_id = self.block(b_idx - 1).id;
        let cur_id = self.block(b_idx).id;
        let prev_text = prev_data.editable_block_text();
        let join_offset = prev_text.len_bytes();
        let merged = BlockText::concat(&prev_text, &cur_text);
        let merged_block = make_block_with_text(prev_data.block_type(), &prev_data, merged);
        let mut merged_ann = self.block_annotations_or_empty(prev_id).clone();
        merged_ann.merge_from(self.block_annotations_or_empty(cur_id));
        self.splice_blocks_with_undo(SpliceBlocksOp {
            start: b_idx - 1,
            remove_count: 2,
            inserted: vec![SpliceEntry::preserve_with_annotations(
                prev_id,
                merged_block,
                merged_ann,
            )],
            cursor_before: pos,
            cursor_after: DocPos::new(b_idx - 1, join_offset),
        })
    }

    /// Forward delete (`Delete` / `C-d`) in O(log B + log N_block).
    pub fn smart_delete_forward(
        &mut self,
        pos: DocPos,
        selection: Option<Range<DocPos>>,
    ) -> EditOutcome {
        if let Some(sel) = selection {
            return self.replace_range(sel, "", pos);
        }
        let pos = self.clamp_pos(pos);
        let b_idx = pos.block;
        if matches!(
            self.block(b_idx).data,
            BlockData::Divider
                | BlockData::DocumentMetadata(_)
                | BlockData::Image { .. }
                | BlockData::Video { .. }
                | BlockData::Transclusion { .. }
        ) {
            return self.delete_block(b_idx, pos);
        }
        let len = self.block_text_len(b_idx);

        if pos.offset < len {
            let next = self
                .block(b_idx)
                .data
                .editable_block_text()
                .next_char_boundary(pos.offset);
            return self.replace_range(pos..DocPos::new(b_idx, next), "", pos);
        }

        if b_idx + 1 >= self.block_count() {
            return EditOutcome {
                version: self.version,
                dirty_blocks: b_idx..b_idx,
                new_cursor: pos,
            };
        }

        let cur_tid = self.block(b_idx).transclusion_id;
        let next_tid = self.block(b_idx + 1).transclusion_id;
        if cur_tid != next_tid {
            return EditOutcome {
                version: self.version,
                dirty_blocks: b_idx..b_idx,
                new_cursor: pos,
            };
        }

        let next_data = self.block(b_idx + 1).data.clone();
        if matches!(next_data, BlockData::Divider)
            || matches!(next_data, BlockData::Text { ref text } if text.len_bytes() == 0)
        {
            return self.splice_blocks_with_undo(SpliceBlocksOp {
                start: b_idx + 1,
                remove_count: 1,
                inserted: Vec::new(),
                cursor_before: pos,
                cursor_after: pos,
            });
        }

        let cur_id = self.block(b_idx).id;
        let next_id = self.block(b_idx + 1).id;
        let cur_data = self.block(b_idx).data.clone();
        if cur_data.supports_inline_markdown() && next_data.supports_inline_markdown() {
            let merged = BlockText::concat(
                &cur_data.editable_block_text(),
                &next_data.editable_block_text(),
            );
            let merged_block = make_block_with_text(cur_data.block_type(), &cur_data, merged);
            let mut merged_ann = self.block_annotations_or_empty(cur_id).clone();
            merged_ann.merge_from(self.block_annotations_or_empty(next_id));
            return self.splice_blocks_with_undo(SpliceBlocksOp {
                start: b_idx,
                remove_count: 2,
                inserted: vec![SpliceEntry::preserve_with_annotations(
                    cur_id,
                    merged_block,
                    merged_ann,
                )],
                cursor_before: pos,
                cursor_after: pos,
            });
        }

        EditOutcome {
            version: self.version,
            dirty_blocks: b_idx..b_idx,
            new_cursor: pos,
        }
    }

    fn convert_block_to_divider_with_next_text(
        &mut self,
        block_idx: usize,
        pos: DocPos,
    ) -> EditOutcome {
        let id = self.block(block_idx).id;
        self.splice_blocks_with_undo(SpliceBlocksOp {
            start: block_idx,
            remove_count: 1,
            inserted: vec![
                SpliceEntry::preserve(id, BlockData::Divider),
                SpliceEntry::fresh(BlockData::Text {
                    text: BlockText::new(),
                }),
            ],
            cursor_before: pos,
            cursor_after: DocPos::new(block_idx + 1, 0),
        })
    }

    /// Auto-converts Markdown block prefixes (`# `..`###### `, `- `, `* `, `+ `, `1. `, `> `,
    /// `--- `, GFM callout markers `[!NOTE] `..`[!CAUTION] ` inside `Quote`, and `> [!NOTE] ` /
    /// `!note ` in `Text`) immediately after typing a space.
    pub fn try_markdown_prefix_shortcut(&mut self, pos: DocPos) -> Option<EditOutcome> {
        self.try_markdown_prefix_shortcut_with_emdash_divider(pos, false)
    }

    /// Same as [`Self::try_markdown_prefix_shortcut`], additionally converting a standalone
    /// `\u{2014} ` in a `Text` block into a `Divider` when `emdash_from_three_dashes` is `true`
    /// (the em-dash came from typing `---` alone at byte 0).
    pub fn try_markdown_prefix_shortcut_with_emdash_divider(
        &mut self,
        pos: DocPos,
        emdash_from_three_dashes: bool,
    ) -> Option<EditOutcome> {
        let pos = self.clamp_pos(pos);
        if pos.offset > 16 || self.block(pos.block).transclusion_id.is_some() {
            return None;
        }
        if let BlockData::Text { text } = &self.block(pos.block).data
            && pos.offset == text.len_bytes()
        {
            let full = text.as_cow();
            let is_divider = full.as_ref() == "--- "
                || (emdash_from_three_dashes && full.as_ref() == "\u{2014} ");
            if is_divider {
                return Some(self.convert_block_to_divider_with_next_text(pos.block, pos));
            }
        }
        if let Some(outcome) = self.try_scene_heading_prefix_shortcut(pos) {
            return Some(outcome);
        }
        let (target, strip_len, remainder) = match &self.block(pos.block).data {
            BlockData::Quote { text } => {
                let prefix = text.slice_string(0..pos.offset);
                let marker = prefix.strip_suffix(' ')?;
                let target = if let Some((kind, rest)) = parse_gfm_callout_marker(marker)
                    && rest.is_empty()
                {
                    kind.block_type()
                } else {
                    return None;
                };
                (
                    target,
                    pos.offset,
                    text.byte_slice(pos.offset..text.len_bytes()),
                )
            }
            BlockData::Text { text } => {
                let prefix = text.slice_string(0..pos.offset);
                let (target, strip_len) = match_text_prefix_shortcut(&prefix)?;
                (
                    target,
                    strip_len,
                    text.byte_slice(strip_len..text.len_bytes()),
                )
            }
            _ => return None,
        };
        let _ = strip_len;
        let converted = make_block_with_text(target, &target.default_data(), remainder);
        Some(self.replace_block_data_with_undo(
            pos.block,
            converted,
            pos,
            DocPos::new(pos.block, 0),
        ))
    }

    pub fn insert_block(
        &mut self,
        insert_idx: usize,
        data: BlockData,
        cursor_before: DocPos,
    ) -> EditOutcome {
        let is_meta = matches!(data, BlockData::DocumentMetadata(_));
        if is_meta {
            if let Some(existing_idx) = self.metadata_block_index() {
                return EditOutcome {
                    version: self.version,
                    dirty_blocks: 0..0,
                    new_cursor: DocPos::new(existing_idx, 0),
                };
            }
            let cursor_before = self.clamp_pos(cursor_before);
            return self.insert_new_blocks_with_undo(0, vec![data], cursor_before, DocPos::ZERO);
        }
        let min_idx = usize::from(self.has_metadata_block());
        let idx = self.clamp_gap_outside_transclusions(insert_idx.clamp(min_idx, self.block_count()));
        let cursor_before = self.clamp_pos(cursor_before);
        self.insert_new_blocks_with_undo(idx, vec![data], cursor_before, DocPos::new(idx, 0))
    }

    /// Returns `true` when replacing `start..end` directly on this parent buffer would mutate an
    /// interior transcluded block or split a materialized transclusion span across a boundary.
    ///
    /// Replacing a full transclusion span (`start <= span.start` at offset 0 through
    /// `end >= span.end - 1` at end-of-block, such as `Select All` + delete) is allowed and
    /// cleanly removes the whole transclusion slot from the parent document.
    fn range_violates_transclusion_boundary(&self, start: DocPos, end: DocPos) -> bool {
        if self.transclusions.is_empty() {
            return false;
        }
        if start.block == end.block {
            return self.block(start.block).transclusion_id.is_some();
        }
        if let Some((_, span)) = self.transclusion_span_at(start.block) {
            let covers_head = start.block == span.start && start.offset == 0;
            let last_in_span = span.end.saturating_sub(1);
            let covers_tail = end.block > last_in_span
                || (end.block == last_in_span && end.offset >= self.block_text_len(last_in_span));
            if !(covers_head && covers_tail) {
                return true;
            }
        }
        if let Some((_, span)) = self.transclusion_span_at(end.block) {
            let covers_head = start.block < span.start
                || (start.block == span.start && start.offset == 0);
            let last_in_span = span.end.saturating_sub(1);
            let covers_tail =
                end.block == last_in_span && end.offset >= self.block_text_len(last_in_span);
            if !(covers_head && covers_tail) {
                return true;
            }
        }
        false
    }

    /// Clamps a block insertion or drop gap so it never lands strictly inside a contiguous
    /// materialized transclusion span.
    pub(super) fn clamp_gap_outside_transclusions(&self, gap: usize) -> usize {
        if gap == 0 || gap >= self.block_count() || self.transclusions.is_empty() {
            return gap;
        }
        let prev_tid = self.block(gap - 1).transclusion_id;
        let next_tid = self.block(gap).transclusion_id;
        if prev_tid.is_some()
            && prev_tid == next_tid
            && let Some((_, span)) = self.transclusion_span_at(gap)
        {
            return span.end;
        }
        gap
    }

    /// Expands any index belonging to a transclusion slot to include that slot's entire
    /// contiguous span so moves and deletes preserve contiguity.
    pub(super) fn expand_indices_for_whole_transclusions(&self, sorted: Vec<usize>) -> Vec<usize> {
        if self.transclusions.is_empty() || sorted.is_empty() {
            return sorted;
        }
        let mut expanded = Vec::with_capacity(sorted.len());
        let mut seen_tids: HashSet<u64> = HashSet::new();
        for idx in sorted {
            if let Some((tid, span)) = self.transclusion_span_at(idx) {
                if seen_tids.insert(tid) {
                    expanded.extend(span);
                }
            } else {
                expanded.push(idx);
            }
        }
        expanded.sort_unstable();
        expanded.dedup();
        expanded
    }

    /// Replaces the payload of an existing `BlockData::DocumentMetadata` block in place,
    /// preserving its durable `BlockId` and annotations with full undo/redo support.
    pub fn update_document_metadata(
        &mut self,
        block_idx: usize,
        next: super::metadata::DocumentMetadata,
        cursor_before: DocPos,
    ) -> bool {
        if block_idx >= self.block_count() {
            return false;
        }
        match &self.block(block_idx).data {
            BlockData::DocumentMetadata(cur) if **cur == next => return false,
            BlockData::DocumentMetadata(_) => {}
            _ => return false,
        }
        let cur = self.clamp_pos(cursor_before);
        let _ = self.replace_block_data_with_undo(
            block_idx,
            BlockData::DocumentMetadata(Box::new(next)),
            cur,
            cur,
        );
        true
    }

    pub fn delete_block(&mut self, block_idx: usize, cursor_before: DocPos) -> EditOutcome {
        if block_idx >= self.block_count() {
            return EditOutcome {
                version: self.version,
                dirty_blocks: 0..0,
                new_cursor: self.clamp_pos(cursor_before),
            };
        }
        if let Some((_, span)) = self.transclusion_span_at(block_idx)
            && span.len() > 1
        {
            let indices: Vec<usize> = span.collect();
            return self.delete_blocks(&indices, cursor_before);
        }
        let cursor_before = self.clamp_pos(cursor_before);
        if self.block_count() == 1 {
            return self.splice_blocks_with_undo(SpliceBlocksOp {
                start: 0,
                remove_count: 1,
                inserted: vec![SpliceEntry::fresh(BlockData::Text {
                    text: BlockText::new(),
                })],
                cursor_before,
                cursor_after: DocPos::ZERO,
            });
        }
        let next_b = block_idx.min(self.block_count() - 2);
        self.splice_blocks_with_undo(SpliceBlocksOp {
            start: block_idx,
            remove_count: 1,
            inserted: Vec::new(),
            cursor_before,
            cursor_after: DocPos::new(next_b, 0),
        })
    }

    pub fn duplicate_block(&mut self, block_idx: usize, cursor_before: DocPos) -> EditOutcome {
        if block_idx >= self.block_count()
            || matches!(self.block(block_idx).data, BlockData::DocumentMetadata(_))
            || self.block(block_idx).transclusion_id.is_some()
        {
            return EditOutcome {
                version: self.version,
                dirty_blocks: 0..0,
                new_cursor: self.clamp_pos(cursor_before),
            };
        }
        let cloned = self.block(block_idx).data.clone();
        self.insert_block(block_idx + 1, cloned, cursor_before)
    }

    pub fn convert_block_type(
        &mut self,
        block_idx: usize,
        target: BlockType,
        cursor_before: DocPos,
    ) -> EditOutcome {
        if block_idx >= self.block_count()
            || target == BlockType::DocumentMetadata
            || matches!(self.block(block_idx).data, BlockData::DocumentMetadata(_))
            || self.block(block_idx).transclusion_id.is_some()
        {
            return EditOutcome {
                version: self.version,
                dirty_blocks: 0..0,
                new_cursor: self.clamp_pos(cursor_before),
            };
        }
        let converted = self.block(block_idx).data.converted_to(target);
        let new_len = converted.editable_len();
        let new_off = cursor_before.offset.min(new_len);
        self.replace_block_data_with_undo(
            block_idx,
            converted,
            self.clamp_pos(cursor_before),
            DocPos::new(block_idx, new_off),
        )
    }

    /// Reorders block `from` to index `to` in O(log B) time.
    pub fn move_block(&mut self, from: usize, to: usize, cursor_before: DocPos) -> EditOutcome {
        let len = self.block_count();
        let has_meta = self.has_metadata_block();
        if from >= len || len <= 1 || (has_meta && from == 0) {
            return EditOutcome {
                version: self.version,
                dirty_blocks: 0..0,
                new_cursor: self.clamp_pos(cursor_before),
            };
        }
        if let Some((_, span)) = self.transclusion_span_at(from)
            && span.len() > 1
        {
            let gap = if to > from { (to + 1).min(len) } else { to };
            return self.move_block_range(span, gap, cursor_before);
        }
        let mut target = to.clamp(usize::from(has_meta), len - 1);
        if let Some((_, span)) = self.transclusion_span_at(target)
            && span.len() > 1
        {
            let inside = if from < span.start {
                target < span.end - 1
            } else {
                target > span.start
            };
            if inside {
                target = if from < span.start {
                    span.end - 1
                } else {
                    span.start
                };
            }
        }
        if from == target {
            return EditOutcome {
                version: self.version,
                dirty_blocks: 0..0,
                new_cursor: self.clamp_pos(cursor_before),
            };
        }
        let cursor_before = self.clamp_pos(cursor_before);
        self.undo_cursor = None;
        self.redo_indices.clear();

        let lo = from.min(target);
        let hi = from.max(target) + 1;
        self.tree.move_block(from, target);
        self.record_mutation(lo, hi - lo, hi - lo);
        let cursor_after = DocPos::new(target, 0);
        self.undo_log.push(UndoRecord {
            op: BlockUndoOp::MoveBlock { from, to: target },
            cursor_before,
            cursor_after,
        });

        EditOutcome {
            version: self.version,
            dirty_blocks: lo..hi,
            new_cursor: cursor_after,
        }
    }

    /// Moves the contiguous range `range` to gap index `target_gap` (`0..=block_count()`)
    /// in O(log B) time as ONE atomic undoable step, preserving every moved block's `id`,
    /// `generation`, and measured height.
    pub fn move_block_range(
        &mut self,
        range: Range<usize>,
        target_gap: usize,
        cursor_before: DocPos,
    ) -> EditOutcome {
        let count = self.block_count();
        let has_meta = self.has_metadata_block();
        let start = range.start.min(count);
        let end = range.end.min(count).max(start);
        let span = end - start;
        let gap = self.clamp_gap_outside_transclusions(target_gap.clamp(usize::from(has_meta), count));
        if span == 0 || (has_meta && start == 0) || (gap >= start && gap <= end) {
            return EditOutcome {
                version: self.version,
                dirty_blocks: 0..0,
                new_cursor: self.clamp_pos(cursor_before),
            };
        }
        let to_start = if gap > end { gap - span } else { gap };
        let cursor_before = self.clamp_pos(cursor_before);
        self.undo_cursor = None;
        self.redo_indices.clear();

        let lo = start.min(to_start);
        let hi = (start.max(to_start) + span).min(count);
        self.tree.move_block_range(start, span, to_start);
        self.record_mutation(lo, hi - lo, hi - lo);
        let cursor_after = DocPos::new(to_start, 0);
        self.undo_log.push(UndoRecord {
            op: BlockUndoOp::MoveBlockRange {
                from_start: start,
                to_start,
                len: span,
            },
            cursor_before,
            cursor_after,
        });

        EditOutcome {
            version: self.version,
            dirty_blocks: lo..hi,
            new_cursor: cursor_after,
        }
    }

    /// Updates an existing `Image` block's file path and caption as one undoable step.
    pub fn set_image_block(
        &mut self,
        block_idx: usize,
        path: String,
        alt: String,
        cursor_before: DocPos,
    ) -> EditOutcome {
        self.replace_single_block(
            block_idx,
            BlockData::Image {
                alt,
                path,
                raw_edit: None,
            },
            cursor_before,
        )
    }

    pub fn set_video_block(
        &mut self,
        block_idx: usize,
        path: String,
        caption: String,
        cursor_before: DocPos,
    ) -> EditOutcome {
        self.replace_single_block(
            block_idx,
            BlockData::Video {
                caption,
                path,
                raw_edit: None,
            },
            cursor_before,
        )
    }

    /// Updates an existing `Transclusion` block (or any block inside its materialized span)
    /// to point at `target` as one undoable step, preserving the slot's durable `BlockId`.
    pub fn set_transclusion_block(
        &mut self,
        block_idx: usize,
        target: String,
        cursor_before: DocPos,
    ) -> EditOutcome {
        let mut data = BlockData::Transclusion { target };
        data.canonicalize();
        let target_idx = self
            .transclusion_span_at(block_idx)
            .map_or(block_idx, |(_, span)| span.start);
        self.replace_single_block(target_idx, data, cursor_before)
    }

    fn replace_single_block(
        &mut self,
        block_idx: usize,
        data: BlockData,
        cursor_before: DocPos,
    ) -> EditOutcome {
        self.replace_block_data_with_undo(
            block_idx,
            data,
            cursor_before,
            DocPos::new(block_idx, 0),
        )
    }

}

fn match_text_prefix_shortcut(prefix: &str) -> Option<(BlockType, usize)> {
    match prefix {
        "# " => Some((BlockType::Heading1, 2)),
        "## " => Some((BlockType::Heading2, 3)),
        "### " => Some((BlockType::Heading3, 4)),
        "#### " => Some((BlockType::Heading4, 5)),
        "##### " => Some((BlockType::Heading5, 6)),
        "###### " => Some((BlockType::Heading6, 7)),
        "- " | "* " | "+ " => Some((BlockType::BulletItem, 2)),
        "> " => Some((BlockType::Quote, 2)),
        _ => {
            if let Some(num) = prefix.strip_suffix(". ")
                && !num.is_empty()
                && num.bytes().all(|b| b.is_ascii_digit())
            {
                return Some((BlockType::NumberedItem, prefix.len()));
            }
            if let Some(body) = prefix.strip_suffix(' ') {
                if let Some(after_gt) = body.strip_prefix('>')
                    && let Some((kind, rest)) = parse_gfm_callout_marker(after_gt)
                    && rest.is_empty()
                {
                    return Some((kind.block_type(), prefix.len()));
                }
                if let Some(tag) = body.strip_prefix('!')
                    && let Some(kind) = CalloutKind::from_gfm_tag(tag)
                {
                    return Some((kind.block_type(), prefix.len()));
                }
            }
            None
        }
    }
}

/// The block that a Markdown `Enter` shortcut turns a short `Text` or `Quote` block into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EnterShortcut<'a> {
    Divider,
    Latex,
    Code { language: &'a str },
    Callout { kind: CalloutKind, rest: &'a str },
}

/// Classifies which `Enter` shortcut a block of kind `data` with text `text` fires, if any.
/// Pure, so callers can ask about a hypothetical text (the ASCII source of a smart dash).
fn classify_enter_shortcut<'a>(data: &BlockData, text: &'a str) -> Option<EnterShortcut<'a>> {
    let trimmed = text.trim();
    match data {
        BlockData::Text { .. } if text.len() <= 64 => {
            if matches!(trimmed, "---" | "***" | "___") {
                return Some(EnterShortcut::Divider);
            }
            if trimmed == "$$" {
                return Some(EnterShortcut::Latex);
            }
            if let Some(rest) = trimmed.strip_prefix("```")
                && !rest.contains('`')
            {
                return Some(EnterShortcut::Code {
                    language: rest.trim(),
                });
            }
            let (kind, rest) = parse_gfm_callout_marker(trimmed.strip_prefix('>')?)?;
            Some(EnterShortcut::Callout { kind, rest })
        }
        BlockData::Quote { .. } if text.len() <= 32 => {
            let (kind, rest) = parse_gfm_callout_marker(trimmed)?;
            rest.is_empty().then_some(EnterShortcut::Callout { kind, rest })
        }
        _ => None,
    }
}
