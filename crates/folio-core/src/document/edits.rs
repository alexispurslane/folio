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
        let start_data = self.block(start.block).data.clone();
        let head_text = start_data.editable_block_text().byte_slice(0..start.offset);
        let tail_text = {
            let end_bt = self.block(end.block).data.editable_block_text();
            end_bt.byte_slice(end.offset..end_bt.len_bytes())
        };
        let start_type = if matches!(start_data, BlockData::Divider) {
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
                if i == 0 {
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
            let first = if matches!(start_data, BlockData::Divider) {
                BlockData::Text { text: merged }
            } else {
                make_block_with_text(start_type, &start_data, merged)
            };
            inserted_entries.push(SpliceEntry::preserve(start_id, first));
            DocPos::new(start.block, caret_off)
        } else {
            let lines: Vec<&str> = replacement.split('\n').collect();
            let mut first_text = head_text;
            first_text.push_str(lines[0]);
            inserted_entries.push(SpliceEntry::preserve(
                start_id,
                make_block_with_text(start_type, &start_data, first_text),
            ));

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

    fn try_enter_block_shortcut(
        &mut self,
        block_idx: usize,
        data: &BlockData,
        pos: DocPos,
    ) -> Option<EditOutcome> {
        match data {
            BlockData::Text { text } if text.len_bytes() <= 64 => {
                let owned = text.to_string();
                let trimmed = owned.trim();
                if trimmed == "---" || trimmed == "***" || trimmed == "___" {
                    let id = self.block(block_idx).id;
                    return Some(self.splice_blocks_with_undo(SpliceBlocksOp {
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
                    }));
                }
                if trimmed == "$$" {
                    return Some(self.replace_block_data_with_undo(
                        block_idx,
                        BlockData::Latex {
                            tex: BlockText::new(),
                        },
                        pos,
                        DocPos::new(block_idx, 0),
                    ));
                }
                if let Some(rest) = trimmed.strip_prefix("```")
                    && !rest.contains('`')
                {
                    return Some(self.replace_block_data_with_undo(
                        block_idx,
                        BlockData::Code {
                            language: rest.trim().to_owned(),
                            code: BlockText::new(),
                        },
                        pos,
                        DocPos::new(block_idx, 0),
                    ));
                }
                if let Some(after_gt) = trimmed.strip_prefix('>')
                    && let Some((kind, rest)) = parse_gfm_callout_marker(after_gt)
                {
                    return Some(self.replace_block_data_with_undo(
                        block_idx,
                        BlockData::callout(kind, rest),
                        pos,
                        DocPos::new(block_idx, rest.len()),
                    ));
                }
                None
            }
            BlockData::Quote { text } if text.len_bytes() <= 32 => {
                let owned = text.to_string();
                let trimmed = owned.trim();
                if let Some((kind, rest)) = parse_gfm_callout_marker(trimmed)
                    && rest.is_empty()
                {
                    return Some(self.replace_block_data_with_undo(
                        block_idx,
                        BlockData::callout(kind, ""),
                        pos,
                        DocPos::new(block_idx, 0),
                    ));
                }
                None
            }
            _ => None,
        }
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
            return self.splice_blocks_with_undo(SpliceBlocksOp {
                start: b_idx,
                remove_count: 1,
                inserted: text_entries,
                cursor_before: pos,
                cursor_after: DocPos::new(b_idx, 0),
            });
        }

        if matches!(
            data,
            BlockData::Divider
                | BlockData::DocumentMetadata(_)
                | BlockData::Image { .. }
                | BlockData::Video { .. }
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

    /// Auto-converts Markdown block prefixes (`# `..`###### `, `- `, `* `, `+ `, `1. `, `> `,
    /// GFM callout markers `[!NOTE] `..`[!CAUTION] ` inside `Quote`, and `> [!NOTE] ` / `!note `
    /// in `Text`) immediately after typing a space.
    pub fn try_markdown_prefix_shortcut(&mut self, pos: DocPos) -> Option<EditOutcome> {
        let pos = self.clamp_pos(pos);
        if pos.offset > 16 {
            return None;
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
        let idx = insert_idx.clamp(min_idx, self.block_count());
        let cursor_before = self.clamp_pos(cursor_before);
        self.insert_new_blocks_with_undo(idx, vec![data], cursor_before, DocPos::new(idx, 0))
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
        let target = to.clamp(usize::from(has_meta), len - 1);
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
        let gap = target_gap.clamp(usize::from(has_meta), count);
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

    /// Converts all blocks in `indices` (contiguous or non-contiguous) to `target` in ONE
    /// atomic undoable operation while preserving every block's durable `BlockId` and annotations.
    pub fn convert_blocks_type(
        &mut self,
        indices: &[usize],
        target: BlockType,
        cursor_before: DocPos,
    ) -> EditOutcome {
        let mut sorted = self.normalize_block_indices(indices);
        if self.has_metadata_block() {
            sorted.retain(|&i| i != 0);
        }
        if sorted.is_empty() || target == BlockType::DocumentMetadata {
            return EditOutcome {
                version: self.version,
                dirty_blocks: 0..0,
                new_cursor: self.clamp_pos(cursor_before),
            };
        }
        let first = sorted[0];
        let last = sorted[sorted.len() - 1];
        let selected: HashSet<usize> = sorted.iter().copied().collect();
        let replacement: Vec<SpliceEntry> = (first..=last)
            .map(|i| {
                let b = self.block(i);
                let data = if selected.contains(&i)
                    && !matches!(b.data, BlockData::DocumentMetadata(_))
                {
                    b.data.converted_to(target)
                } else {
                    b.data.clone()
                };
                SpliceEntry::preserve(b.id, data)
            })
            .collect();
        self.splice_blocks_with_undo(SpliceBlocksOp {
            start: first,
            remove_count: last - first + 1,
            inserted: replacement,
            cursor_before: self.clamp_pos(cursor_before),
            cursor_after: DocPos::new(first, 0),
        })
    }

    /// Destructively replaces all targeted `block_indices` (single or multi-block, contiguous or
    /// non-contiguous) with a single empty `BlockData::DocumentMetadata` block locked at index `0`
    /// in ONE undoable `SpliceBlocksOp`, preserving any untouched blocks and their durable
    /// `BlockId`s and annotations.
    ///
    /// Enforces the singleton invariant: returns a no-op outcome when `self.has_metadata_block()`
    /// is already `true` or `block_indices` contains no valid block index.
    pub fn replace_blocks_with_metadata(
        &mut self,
        block_indices: &[usize],
        cursor_before: DocPos,
    ) -> EditOutcome {
        let sorted = self.normalize_block_indices(block_indices);
        if sorted.is_empty() || self.has_metadata_block() {
            return EditOutcome {
                version: self.version,
                dirty_blocks: 0..0,
                new_cursor: self.clamp_pos(cursor_before),
            };
        }
        let last = sorted[sorted.len() - 1];
        let selected: HashSet<usize> = sorted.into_iter().collect();
        let mut inserted = Vec::with_capacity(last + 2);
        inserted.push(SpliceEntry::fresh(BlockData::DocumentMetadata(
            Box::default(),
        )));
        for i in 0..=last {
            if !selected.contains(&i) {
                let b = self.block(i);
                inserted.push(SpliceEntry::preserve(b.id, b.data.clone()));
            }
        }
        self.splice_blocks_with_undo(SpliceBlocksOp {
            start: 0,
            remove_count: last + 1,
            inserted,
            cursor_before: self.clamp_pos(cursor_before),
            cursor_after: DocPos::ZERO,
        })
    }

    /// Deletes all blocks in `indices` (contiguous or non-contiguous) in ONE atomic undoable step.
    pub fn delete_blocks(&mut self, indices: &[usize], cursor_before: DocPos) -> EditOutcome {
        let sorted = self.normalize_block_indices(indices);
        if sorted.is_empty() {
            return EditOutcome {
                version: self.version,
                dirty_blocks: 0..0,
                new_cursor: self.clamp_pos(cursor_before),
            };
        }
        let cursor_before = self.clamp_pos(cursor_before);
        if sorted.len() >= self.block_count() {
            return self.splice_blocks_with_undo(SpliceBlocksOp {
                start: 0,
                remove_count: self.block_count(),
                inserted: vec![SpliceEntry::fresh(BlockData::Text {
                    text: BlockText::new(),
                })],
                cursor_before,
                cursor_after: DocPos::ZERO,
            });
        }
        let first = sorted[0];
        let last = sorted[sorted.len() - 1];
        let selected: HashSet<usize> = sorted.iter().copied().collect();
        let user_end = self.managed_bibliography_tail_start();
        let leaves_no_user_blocks = user_end > 0 && (0..user_end).all(|i| selected.contains(&i));
        let mut kept: Vec<SpliceEntry> =
            Vec::with_capacity((last - first + 1) + usize::from(leaves_no_user_blocks));
        if leaves_no_user_blocks {
            kept.push(SpliceEntry::fresh(BlockData::Text {
                text: BlockText::new(),
            }));
        }
        kept.extend((first..=last).filter(|i| !selected.contains(i)).map(|i| {
            let b = self.block(i);
            SpliceEntry::preserve(b.id, b.data.clone())
        }));
        let next_count = self.block_count() - sorted.len() + usize::from(leaves_no_user_blocks);
        let next_b = if leaves_no_user_blocks {
            0
        } else {
            first.min(next_count.saturating_sub(1))
        };
        self.splice_blocks_with_undo(SpliceBlocksOp {
            start: first,
            remove_count: last - first + 1,
            inserted: kept,
            cursor_before,
            cursor_after: DocPos::new(next_b, 0),
        })
    }

    fn managed_bibliography_tail_start(&self) -> usize {
        let mut end = self.block_count();
        while end > 0
            && matches!(
                self.block(end - 1).data,
                BlockData::BibliographyEntry { .. }
            )
        {
            end -= 1;
        }
        if end < self.block_count()
            && end > 0
            && crate::markdown::is_managed_bibliography_heading(self, end - 1)
        {
            end -= 1;
        }
        end
    }

    /// Duplicates all blocks in `indices`, inserting the copies right after the last selected
    /// block in ONE atomic undoable step.
    pub fn duplicate_blocks(&mut self, indices: &[usize], cursor_before: DocPos) -> EditOutcome {
        let sorted = self.normalize_block_indices(indices);
        if sorted.is_empty() {
            return EditOutcome {
                version: self.version,
                dirty_blocks: 0..0,
                new_cursor: self.clamp_pos(cursor_before),
            };
        }
        let insert_at = sorted[sorted.len() - 1] + 1;
        let copies: Vec<BlockData> = sorted
            .iter()
            .filter_map(|&i| {
                let data = &self.block(i).data;
                (!matches!(data, BlockData::DocumentMetadata(_))).then(|| data.clone())
            })
            .collect();
        if copies.is_empty() {
            return EditOutcome {
                version: self.version,
                dirty_blocks: 0..0,
                new_cursor: self.clamp_pos(cursor_before),
            };
        }
        self.insert_new_blocks_with_undo(
            insert_at,
            copies,
            self.clamp_pos(cursor_before),
            DocPos::new(insert_at, 0),
        )
    }

    /// Moves a group of selected blocks `indices` to gap index `target_gap` (`0..=block_count()`)
    /// preserving their relative order, durable `BlockId`s, generations, heights, and stored
    /// annotations in ONE atomic undoable step.
    pub fn move_blocks(
        &mut self,
        indices: &[usize],
        target_gap: usize,
        cursor_before: DocPos,
    ) -> EditOutcome {
        let has_meta = self.has_metadata_block();
        let mut sorted = self.normalize_block_indices(indices);
        if has_meta {
            sorted.retain(|&i| i != 0);
        }
        let len = self.block_count();
        if sorted.is_empty() || len <= 1 {
            return EditOutcome {
                version: self.version,
                dirty_blocks: 0..0,
                new_cursor: self.clamp_pos(cursor_before),
            };
        }
        let gap = target_gap.clamp(usize::from(has_meta), len);
        if sorted.len() == 1 {
            let from = sorted[0];
            if gap == from || gap == from + 1 {
                return EditOutcome {
                    version: self.version,
                    dirty_blocks: 0..0,
                    new_cursor: self.clamp_pos(cursor_before),
                };
            }
            let target = if gap > from + 1 { gap - 1 } else { gap };
            return self.move_block(from, target, cursor_before);
        }

        let selected: HashSet<usize> = sorted.iter().copied().collect();
        let min_span = sorted[0].min(gap);
        let max_span_excl = (sorted[sorted.len() - 1] + 1).max(gap).min(len);
        if min_span >= max_span_excl {
            return EditOutcome {
                version: self.version,
                dirty_blocks: 0..0,
                new_cursor: self.clamp_pos(cursor_before),
            };
        }

        let mut moved_offsets = Vec::with_capacity(sorted.len());
        let mut before_gap = Vec::new();
        let mut after_gap = Vec::new();
        for i in min_span..max_span_excl {
            let rel = i - min_span;
            if selected.contains(&i) {
                moved_offsets.push(rel);
            } else if i < gap {
                before_gap.push(rel);
            } else {
                after_gap.push(rel);
            }
        }
        let new_first = min_span + before_gap.len();
        let mut from_offsets = Vec::with_capacity(max_span_excl - min_span);
        from_offsets.extend(before_gap);
        from_offsets.extend(moved_offsets);
        from_offsets.extend(after_gap);

        if from_offsets.iter().enumerate().all(|(dst, &src)| dst == src) {
            return EditOutcome {
                version: self.version,
                dirty_blocks: 0..0,
                new_cursor: self.clamp_pos(cursor_before),
            };
        }

        self.permute_span_with_undo(
            min_span,
            from_offsets,
            self.clamp_pos(cursor_before),
            DocPos::new(new_first, 0),
        )
    }

    /// Applies a batch of non-overlapping intra-block text replacements in ONE atomic undoable
    /// step. Callers must pass `(block_idx, byte_range, replacement)` tuples ordered in reverse
    /// `(block_idx, byte_range.start)` order so earlier byte offsets stay valid as edits run.
    pub fn apply_text_replacements(
        &mut self,
        replacements: &[(usize, Range<usize>, String)],
        cursor_before: DocPos,
    ) -> EditOutcome {
        self.apply_text_replacements_and_upsert_metadata(replacements, None, cursor_before)
    }

    fn normalize_block_indices(&self, indices: &[usize]) -> Vec<usize> {
        let len = self.block_count();
        let mut sorted: Vec<usize> = indices.iter().copied().filter(|&i| i < len).collect();
        sorted.sort_unstable();
        sorted.dedup();
        sorted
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
