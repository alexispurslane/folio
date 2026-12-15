//! Composable screenplay editing transitions (`smart_tab`, `convert_script_kind`,
//! `toggle_dual_dialogue`, `try_dialogue_paren_shortcut`, `smart_enter` / `smart_backspace`
//! script rules) and general-purpose `Alt` line cycling (`add_alt`, `cycle_alt`, `delete_alt`).

use super::block::{BlockData, DocPos};
use super::block_text::BlockText;
use super::flags::{AnnotatedBlock, BlockAnnotations, BlockComment, BlockFlags};
use super::script::{ScriptElementKind, is_auto_transition, match_scene_heading_prefix};
use super::undo::{SpliceBlocksOp, SpliceEntry};
use super::{DocumentBuffer, EditOutcome};

impl DocumentBuffer {
    /// Handles `INT. `, `EXT. `, `INT./EXT. `, or `I/E. ` typed at column 0 of a `Text` block,
    /// promoting the block in place to `SceneHeading` with an uppercased prefix while preserving
    /// its durable `BlockId`.
    pub(super) fn try_scene_heading_prefix_shortcut(&mut self, pos: DocPos) -> Option<EditOutcome> {
        let BlockData::Text { text } = &self.block(pos.block).data else {
            return None;
        };
        let typed_prefix = text.slice_string(0..pos.offset);
        let canonical = match_scene_heading_prefix(&typed_prefix)?;
        let remainder = text.byte_slice(pos.offset..text.len_bytes());
        let promoted_text = BlockText::concat(&BlockText::from_str_slice(canonical), &remainder);
        let next_cursor = DocPos::new(pos.block, canonical.len());
        Some(self.replace_block_data_with_undo(
            pos.block,
            BlockData::Script {
                kind: ScriptElementKind::SceneHeading,
                text: promoted_text,
                dual: false,
            },
            pos,
            next_cursor,
        ))
    }

    /// Composable `Enter` transitions for all seven [`ScriptElementKind`] variants.
    pub(super) fn smart_enter_script(&mut self, block_idx: usize, pos: DocPos) -> EditOutcome {
        let id = self.block(block_idx).id;
        let BlockData::Script { kind, text, dual } = self.block(block_idx).data.clone() else {
            unreachable!("smart_enter_script called on non-script block");
        };
        match kind {
            ScriptElementKind::SceneHeading | ScriptElementKind::Shot => {
                self.split_script_block(block_idx, (kind, false), ScriptElementKind::Action, pos)
            }
            ScriptElementKind::Transition => self.split_script_block(
                block_idx,
                (ScriptElementKind::Transition, false),
                ScriptElementKind::SceneHeading,
                pos,
            ),
            ScriptElementKind::Action => self.smart_enter_action(block_idx, id, &text, pos),
            ScriptElementKind::Character => self.smart_enter_character(block_idx, &text, dual, pos),
            ScriptElementKind::Dialogue => self.smart_enter_dialogue(block_idx, &text, pos),
            ScriptElementKind::Parenthetical => self.insert_new_blocks_with_undo(
                block_idx + 1,
                vec![BlockData::script(ScriptElementKind::Dialogue, "")],
                pos,
                DocPos::new(block_idx + 1, 0),
            ),
        }
    }

    fn smart_enter_action(
        &mut self,
        block_idx: usize,
        id: u64,
        text: &BlockText,
        pos: DocPos,
    ) -> EditOutcome {
        let cow = text.as_cow();
        if is_auto_transition(&cow) {
            let promoted_text = BlockText::from(cow.trim().to_uppercase());
            return self.splice_blocks_with_undo(SpliceBlocksOp {
                start: block_idx,
                remove_count: 1,
                inserted: vec![
                    SpliceEntry::preserve(
                        id,
                        BlockData::Script {
                            kind: ScriptElementKind::Transition,
                            text: promoted_text,
                            dual: false,
                        },
                    ),
                    SpliceEntry::fresh(BlockData::script(ScriptElementKind::SceneHeading, "")),
                ],
                cursor_before: pos,
                cursor_after: DocPos::new(block_idx + 1, 0),
            });
        }
        self.split_script_block(
            block_idx,
            (ScriptElementKind::Action, false),
            ScriptElementKind::Action,
            pos,
        )
    }

    fn smart_enter_character(
        &mut self,
        block_idx: usize,
        text: &BlockText,
        dual: bool,
        pos: DocPos,
    ) -> EditOutcome {
        if !text.has_non_whitespace() {
            return self.replace_block_data_with_undo(
                block_idx,
                BlockData::script(ScriptElementKind::Action, ""),
                pos,
                DocPos::new(block_idx, 0),
            );
        }
        self.split_script_block(
            block_idx,
            (ScriptElementKind::Character, dual),
            ScriptElementKind::Dialogue,
            pos,
        )
    }

    fn smart_enter_dialogue(
        &mut self,
        block_idx: usize,
        text: &BlockText,
        pos: DocPos,
    ) -> EditOutcome {
        if let Some(pair) = self.dual_dialogue_pair_at(block_idx) {
            return self.smart_enter_dual_dialogue(block_idx, text, pos, &pair);
        }
        if text.len_bytes() == 0 || pos.offset >= text.len_bytes() {
            return self.insert_new_blocks_with_undo(
                block_idx + 1,
                vec![BlockData::script(ScriptElementKind::Action, "")],
                pos,
                DocPos::new(block_idx + 1, 0),
            );
        }
        self.split_script_block(
            block_idx,
            (ScriptElementKind::Dialogue, false),
            ScriptElementKind::Dialogue,
            pos,
        )
    }

    fn smart_enter_dual_dialogue(
        &mut self,
        block_idx: usize,
        text: &BlockText,
        pos: DocPos,
        pair: &super::script::DualDialogueSpan,
    ) -> EditOutcome {
        if text.len_bytes() == 0 {
            if pair.is_right(block_idx) && block_idx + 1 == pair.right_range.end {
                return self.replace_block_data_with_undo(
                    block_idx,
                    BlockData::script(ScriptElementKind::Action, ""),
                    pos,
                    DocPos::new(block_idx, 0),
                );
            }
            if pair.is_left(block_idx) {
                let left_body_count = pair.left_range.len().saturating_sub(1);
                let right_offset = usize::from(pair.right_range.len() >= 2);
                if left_body_count >= 2 {
                    let target_block = (pair.right_range.start - 1) + right_offset;
                    return self.splice_blocks_with_undo(SpliceBlocksOp {
                        start: block_idx,
                        remove_count: 1,
                        inserted: Vec::new(),
                        cursor_before: pos,
                        cursor_after: DocPos::new(target_block, 0),
                    });
                }
                let target_block = pair.right_range.start + right_offset;
                return EditOutcome {
                    version: self.version,
                    dirty_blocks: block_idx..block_idx,
                    new_cursor: DocPos::new(target_block, 0),
                };
            }
            return self.splice_blocks_with_undo(SpliceBlocksOp {
                start: block_idx,
                remove_count: 1,
                inserted: Vec::new(),
                cursor_before: pos,
                cursor_after: DocPos::new(block_idx, 0),
            });
        }
        if pos.offset >= text.len_bytes() {
            return self.insert_new_blocks_with_undo(
                block_idx + 1,
                vec![BlockData::script(ScriptElementKind::Dialogue, "")],
                pos,
                DocPos::new(block_idx + 1, 0),
            );
        }
        self.split_script_block(
            block_idx,
            (ScriptElementKind::Dialogue, false),
            ScriptElementKind::Dialogue,
            pos,
        )
    }

    fn split_script_block(
        &mut self,
        block_idx: usize,
        cur: (ScriptElementKind, bool),
        next_kind: ScriptElementKind,
        pos: DocPos,
    ) -> EditOutcome {
        let (cur_kind, cur_dual) = cur;
        let id = self.block(block_idx).id;
        let (left, right) = self
            .block(block_idx)
            .data
            .editable_block_text()
            .split_at_byte(pos.offset);
        let first = BlockData::Script {
            kind: cur_kind,
            text: left,
            dual: cur_dual && cur_kind == ScriptElementKind::Character,
        };
        let second = BlockData::Script {
            kind: next_kind,
            text: right,
            dual: false,
        };
        self.splice_blocks_with_undo(SpliceBlocksOp {
            start: block_idx,
            remove_count: 1,
            inserted: vec![SpliceEntry::preserve(id, first), SpliceEntry::fresh(second)],
            cursor_before: pos,
            cursor_after: DocPos::new(block_idx + 1, 0),
        })
    }

    /// Downgrades an empty screenplay block at column 0 while preserving its durable `BlockId`.
    pub(super) fn smart_backspace_empty_script(
        &mut self,
        block_idx: usize,
        kind: ScriptElementKind,
        pos: DocPos,
    ) -> EditOutcome {
        let downgraded = match kind {
            ScriptElementKind::Parenthetical => BlockData::script(ScriptElementKind::Dialogue, ""),
            ScriptElementKind::Dialogue => BlockData::script(ScriptElementKind::Character, ""),
            ScriptElementKind::Character
            | ScriptElementKind::Transition
            | ScriptElementKind::Shot => BlockData::script(ScriptElementKind::Action, ""),
            ScriptElementKind::Action | ScriptElementKind::SceneHeading => BlockData::Text {
                text: BlockText::new(),
            },
        };
        self.replace_block_data_with_undo(block_idx, downgraded, pos, DocPos::new(block_idx, 0))
    }

    /// Composable `Tab` cycling for empty screenplay blocks (`Action <-> Character`,
    /// `Dialogue -> Parenthetical("()", 1)`, `Parenthetical("" | "()") -> Dialogue`).
    /// Returns `None` on non-script blocks and non-matching script states.
    pub fn smart_tab(&mut self, cursor: DocPos) -> Option<EditOutcome> {
        if cursor.block >= self.block_count() {
            return None;
        }
        let pos = self.clamp_pos(cursor);
        let (next_data, next_offset) = match &self.block(pos.block).data {
            BlockData::Script {
                kind: ScriptElementKind::Action,
                text,
                ..
            } if text.len_bytes() == 0 => (BlockData::script(ScriptElementKind::Character, ""), 0),
            BlockData::Script {
                kind: ScriptElementKind::Character,
                text,
                ..
            } if text.len_bytes() == 0 => (BlockData::script(ScriptElementKind::Action, ""), 0),
            BlockData::Script {
                kind: ScriptElementKind::Dialogue,
                text,
                ..
            } if text.len_bytes() == 0 => {
                (BlockData::script(ScriptElementKind::Parenthetical, "()"), 1)
            }
            BlockData::Script {
                kind: ScriptElementKind::Parenthetical,
                text,
                ..
            } if text.len_bytes() == 0 || text.as_cow() == "()" => {
                (BlockData::script(ScriptElementKind::Dialogue, ""), 0)
            }
            _ => return None,
        };
        Some(self.replace_block_data_with_undo(
            pos.block,
            next_data,
            pos,
            DocPos::new(pos.block, next_offset),
        ))
    }

    /// Converts an empty `Dialogue` block where `(` was just typed at column 0 (`text == "("`,
    /// `cursor.offset == 1`) into a `Parenthetical` holding `"()"` with cursor at offset `1`.
    pub fn try_dialogue_paren_shortcut(&mut self, cursor: DocPos) -> Option<EditOutcome> {
        if cursor.block >= self.block_count() {
            return None;
        }
        let pos = self.clamp_pos(cursor);
        if pos.offset != 1 {
            return None;
        }
        let is_open_paren = matches!(
            &self.block(pos.block).data,
            BlockData::Script {
                kind: ScriptElementKind::Dialogue,
                text,
                ..
            } if text.as_cow() == "("
        );
        if !is_open_paren {
            return None;
        }
        Some(self.replace_block_data_with_undo(
            pos.block,
            BlockData::script(ScriptElementKind::Parenthetical, "()"),
            pos,
            DocPos::new(pos.block, 1),
        ))
    }

    /// Converts `block_idx` in place to screenplay element `kind`, always clearing `dual = false`
    /// when `kind != ScriptElementKind::Character`, preserving `BlockId` and undoability.
    pub fn convert_script_kind(
        &mut self,
        block_idx: usize,
        kind: ScriptElementKind,
        cursor: DocPos,
    ) -> Option<EditOutcome> {
        if block_idx >= self.block_count() {
            return None;
        }
        let existing = &self.block(block_idx).data;
        if matches!(existing, BlockData::DocumentMetadata(_)) {
            return None;
        }
        if let BlockData::Script {
            kind: cur_kind,
            dual,
            ..
        } = existing
            && *cur_kind == kind
            && (*cur_kind == ScriptElementKind::Character || !*dual)
        {
            return None;
        }
        let text = existing.editable_block_text().into_owned();
        let next_len = text.len_bytes();
        let next_data = BlockData::Script {
            kind,
            text,
            dual: false,
        };
        let clamped_before = self.clamp_pos(cursor);
        let next_off = clamped_before.offset.min(next_len);
        Some(self.replace_block_data_with_undo(
            block_idx,
            next_data,
            clamped_before,
            DocPos::new(block_idx, next_off),
        ))
    }

    /// Toggles `dual` on `block_idx` if it is a `Character`, or walks back through contiguous
    /// `Parenthetical` and `Dialogue` blocks to the turn's owning `Character` and toggles its
    /// `dual` flag (preserving `BlockId`, undoable).
    pub fn toggle_dual_dialogue(
        &mut self,
        block_idx: usize,
        cursor: DocPos,
    ) -> Option<EditOutcome> {
        let char_idx = self.find_owning_character_block(block_idx)?;
        let (text, next_dual) = match &self.block(char_idx).data {
            BlockData::Script {
                kind: ScriptElementKind::Character,
                text,
                dual,
            } => (text.clone(), !*dual),
            _ => return None,
        };
        let clamped = self.clamp_pos(cursor);
        Some(self.replace_block_data_with_undo(
            char_idx,
            BlockData::Script {
                kind: ScriptElementKind::Character,
                text,
                dual: next_dual,
            },
            clamped,
            clamped,
        ))
    }

    fn find_owning_character_block(&self, block_idx: usize) -> Option<usize> {
        if block_idx >= self.block_count() {
            return None;
        }
        match self.block(block_idx).data.script_kind()? {
            ScriptElementKind::Character => Some(block_idx),
            ScriptElementKind::Parenthetical | ScriptElementKind::Dialogue => {
                let mut i = block_idx;
                while i > 0 {
                    i -= 1;
                    match self.block(i).data.script_kind() {
                        Some(ScriptElementKind::Character) => return Some(i),
                        Some(ScriptElementKind::Parenthetical | ScriptElementKind::Dialogue) => {}
                        _ => return None,
                    }
                }
                None
            }
            _ => None,
        }
    }

    /// Copies the current text of any text-bearing block into a new `BlockComment` tagged
    /// [`BlockFlags::ALT`], preserving durable `BlockId` as one undoable step.
    pub fn add_alt(&mut self, block_idx: usize, cursor: DocPos) -> Option<EditOutcome> {
        if block_idx >= self.block_count() || !self.block(block_idx).data.is_text_bearing() {
            return None;
        }
        let current_text = self.block(block_idx).data.editable_block_text().into_owned();
        let changed = self.mutate_block_annotations(block_idx, cursor, |ann| {
            ann.push_comment(BlockComment::new(BlockFlags::ALT, current_text));
        });
        changed.then(|| EditOutcome {
            version: self.version,
            dirty_blocks: block_idx..(block_idx + 1),
            new_cursor: self.clamp_pos(cursor),
        })
    }

    /// Swaps the active `BlockText` of `block_idx` with the next (`forward == true`) or previous
    /// (`forward == false`) `Alt` comment in O(1) (`std::mem::swap`) inside ONE undo entry,
    /// conserving the multiset of `BlockText` variants and preserving durable `BlockId`.
    pub fn cycle_alt(
        &mut self,
        block_idx: usize,
        forward: bool,
        cursor: DocPos,
    ) -> Option<EditOutcome> {
        if block_idx >= self.block_count() || !self.block(block_idx).data.is_text_bearing() {
            return None;
        }
        let block_id = self.block(block_idx).id;
        let cur_ann = self.block_annotations_or_empty(block_id);
        let alt_indices: Vec<usize> = cur_ann
            .comments()
            .iter()
            .enumerate()
            .filter_map(|(i, c)| c.flags.contains(BlockFlags::ALT).then_some(i))
            .collect();
        if alt_indices.is_empty() {
            return None;
        }

        let mut next_data = self.block(block_idx).data.clone();
        let allow_newlines = next_data.allows_internal_newlines();
        let active_text = next_data.primary_block_text_mut()?;
        let mut comments: Vec<BlockComment> = cur_ann.comments().to_vec();
        if !allow_newlines {
            for &idx in &alt_indices {
                let raw = comments[idx].text.as_cow();
                if let std::borrow::Cow::Owned(clean) =
                    super::md_escape::collapse_line_breaks_to_space(&raw)
                {
                    comments[idx].text = BlockText::from(clean);
                }
            }
        }
        rotate_alt_ring(active_text, &mut comments, &alt_indices, forward);

        let next_ann = BlockAnnotations::from_parts(cur_ann.flags(), comments);
        let next_len = next_data.editable_len();
        let clamped_before = self.clamp_pos(cursor);
        let next_cursor = DocPos::new(block_idx, clamped_before.offset.min(next_len));
        Some(self.replace_block_and_annotations_with_undo(
            block_idx,
            AnnotatedBlock::annotated(next_data, next_ann),
            (clamped_before, next_cursor),
        ))
    }

    /// Deletes the `Alt` comment at `comment_idx` on `block_idx`, clearing [`BlockFlags::ALT`]
    /// when no `Alt` comments remain, as one undoable step.
    pub fn delete_alt(
        &mut self,
        block_idx: usize,
        comment_idx: usize,
        cursor: DocPos,
    ) -> Option<EditOutcome> {
        if block_idx >= self.block_count() {
            return None;
        }
        let is_alt = self
            .block_annotations_at(block_idx)
            .comments()
            .get(comment_idx)
            .is_some_and(|c| c.flags.contains(BlockFlags::ALT));
        if !is_alt {
            return None;
        }
        let changed = self.mutate_block_annotations(block_idx, cursor, |ann| {
            let _ = ann.remove_comment(comment_idx);
            let has_remaining_alt = ann
                .comments()
                .iter()
                .any(|c| c.flags.contains(BlockFlags::ALT));
            if !has_remaining_alt {
                ann.clear_flag(BlockFlags::ALT);
            }
        });
        changed.then(|| EditOutcome {
            version: self.version,
            dirty_blocks: block_idx..(block_idx + 1),
            new_cursor: self.clamp_pos(cursor),
        })
    }
}

fn rotate_alt_ring(
    active: &mut BlockText,
    comments: &mut [BlockComment],
    alt_indices: &[usize],
    forward: bool,
) {
    if forward {
        std::mem::swap(active, &mut comments[alt_indices[0]].text);
        for pair in alt_indices.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let (left, right) = comments.split_at_mut(b);
            std::mem::swap(&mut left[a].text, &mut right[0].text);
        }
    } else {
        let last = alt_indices.len() - 1;
        std::mem::swap(active, &mut comments[alt_indices[last]].text);
        for pair in alt_indices.windows(2).rev() {
            let (a, b) = (pair[0], pair[1]);
            let (left, right) = comments.split_at_mut(b);
            std::mem::swap(&mut left[a].text, &mut right[0].text);
        }
    }
}
