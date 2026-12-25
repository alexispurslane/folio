//! Pure Emacs keybinding dispatcher (with `shift-select-mode`), kill ring,
//! transient mark, incremental search, and CUA preset operating natively on `DocPos`.
//!
//! # Invariants (`EditorSession::check_invariants`)
//!
//! - `cursor.block < doc.block_count()` and `cursor.offset` lies on a UTF-8 char boundary
//!   within `0..=doc.block_text_len(cursor.block)`.
//! - If `mark` is `Some(m)`, `m` obeys the same bounds and UTF-8 char boundary invariant.

use crate::document::{
    floor_char_boundary, next_char_boundary, prev_char_boundary, rope_floor_char_boundary,
    rope_next_char_boundary, rope_prev_char_boundary,
};
use crate::{DocPos, DocumentBuffer};
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use ropey::Rope;
use std::collections::VecDeque;
use std::ops::Range;
mod keymap;

pub use keymap::*;

/// One ranked fuzzy-search match inside `KillRing`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KillRingMatch {
    pub index: usize,
    pub text: String,
    pub score: u32,
}

/// Emacs-style kill ring with consecutive-kill append, push/pop, bidirectional rotate,
/// and fuzzy search.
#[derive(Debug, Clone)]
pub struct KillRing {
    entries: VecDeque<String>,
    capacity: usize,
    yank_index: usize,
}

impl KillRing {
    pub fn new(capacity: usize) -> Self {
        Self {
            entries: VecDeque::with_capacity(capacity.max(1)),
            capacity: capacity.max(1),
            yank_index: 0,
        }
    }

    pub fn push(&mut self, text: String, append_to_top: bool, prepend: bool) {
        if text.is_empty() {
            return;
        }
        self.yank_index = 0;
        if append_to_top && let Some(front) = self.entries.front_mut() {
            if prepend {
                front.insert_str(0, &text);
            } else {
                front.push_str(&text);
            }
            return;
        }
        if self.entries.len() == self.capacity {
            self.entries.pop_back();
        }
        self.entries.push_front(text);
    }

    pub fn current(&self) -> Option<&str> {
        self.entries.get(self.yank_index).map(String::as_str)
    }

    pub fn reset_yank_pointer(&mut self) {
        self.yank_index = 0;
    }

    pub fn rotate_pop(&mut self) -> Option<&str> {
        self.rotate(1)
    }

    pub fn rotate(&mut self, steps: isize) -> Option<&str> {
        let len = self.entries.len();
        if len == 0 {
            return None;
        }
        let len_i = len as isize;
        let next = ((self.yank_index as isize + steps) % len_i + len_i) % len_i;
        self.yank_index = next as usize;
        self.current()
    }

    pub fn pop(&mut self) -> Option<String> {
        if self.entries.is_empty() {
            return None;
        }
        let idx = self.yank_index.min(self.entries.len() - 1);
        let item = self.entries.remove(idx);
        if self.entries.is_empty() {
            self.yank_index = 0;
        } else {
            self.yank_index = idx.min(self.entries.len() - 1);
        }
        item
    }

    pub fn promote_to_front(&mut self, index: usize) -> Option<&str> {
        if index >= self.entries.len() {
            return None;
        }
        if index > 0
            && let Some(entry) = self.entries.remove(index)
        {
            self.entries.push_front(entry);
        }
        self.yank_index = 0;
        self.entries.front().map(String::as_str)
    }

    pub fn entries(&self) -> &VecDeque<String> {
        &self.entries
    }

    pub fn fuzzy_search(&self, query: &str) -> Vec<KillRingMatch> {
        if query.trim().is_empty() {
            return self
                .entries
                .iter()
                .enumerate()
                .map(|(index, text)| KillRingMatch {
                    index,
                    text: text.clone(),
                    score: u32::MAX - index as u32,
                })
                .collect();
        }
        let mut matcher = Matcher::new(Config::DEFAULT);
        let pattern = Pattern::parse(query, CaseMatching::Ignore, Normalization::Smart);
        let mut buf = Vec::new();
        let mut hits: Vec<KillRingMatch> = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(index, text)| {
                let hay = Utf32Str::new(text, &mut buf);
                let score = pattern.score(hay, &mut matcher)?;
                Some(KillRingMatch {
                    index,
                    text: text.clone(),
                    score,
                })
            })
            .collect();
        hits.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.index.cmp(&b.index)));
        hits
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Active incremental search session (`C-s` / `C-r`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ISearchState {
    pub query: String,
    pub forward: bool,
    pub origin_cursor: DocPos,
    pub matched_range: Option<Range<DocPos>>,
}

/// Result of applying an `EditorCommand` to an `EditorSession` and `DocumentBuffer`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandEffect {
    Handled,
    CopiedToClipboard(String),
    AppAction(EditorCommand),
}

/// Ephemeral record of the immediately preceding automatic smart quote or dash replacement,
/// allowing a single `Backspace` right after typing to revert to straight ASCII.
#[derive(Debug, Clone, PartialEq, Eq)]
struct LastSmartReplacement {
    block: usize,
    range: Range<usize>,
    inserted: &'static str,
    revert_to: &'static str,
}

/// Per-view editing state decoupled from `DocumentBuffer` so split panes can view the
/// same document independently.
#[derive(Debug, Clone)]
pub struct EditorSession {
    pub cursor: DocPos,
    pub mark: Option<DocPos>,
    /// True when `mark` was created by `Shift+Motion` or mouse drag (so unshifted arrow keys
    /// collapse the selection), false when set explicitly via Emacs `C-Space`.
    pub mark_from_shift: bool,
    pub kill_ring: KillRing,
    pub isearch: Option<ISearchState>,
    last_was_kill: bool,
    /// Most recent yanked range together with its exact yanked text so `YankPop` never overwrites
    /// text modified by an intervening non-session edit or sibling split pane.
    last_yank_range: Option<(Range<DocPos>, String)>,
    last_smart_replacement: Option<LastSmartReplacement>,
    preferred_column: Option<usize>,
}

impl Default for EditorSession {
    fn default() -> Self {
        Self::new()
    }
}

impl EditorSession {
    pub fn new() -> Self {
        Self {
            cursor: DocPos::ZERO,
            mark: None,
            mark_from_shift: false,
            kill_ring: KillRing::new(64),
            isearch: None,
            last_was_kill: false,
            last_yank_range: None,
            last_smart_replacement: None,
            preferred_column: None,
        }
    }

    pub fn selection(&self) -> Option<Range<DocPos>> {
        let m = self.mark?;
        if m == self.cursor {
            None
        } else if m < self.cursor {
            Some(m..self.cursor)
        } else {
            Some(self.cursor..m)
        }
    }

    pub fn clear_selection(&mut self) {
        self.mark = None;
        self.mark_from_shift = false;
    }

    /// Terminates any active Emacs kill-append or `YankPop` chain after a mouse click or
    /// non-session document mutation.
    pub fn reset_kill_yank_chain(&mut self) {
        self.last_was_kill = false;
        self.last_yank_range = None;
        self.last_smart_replacement = None;
        self.preferred_column = None;
    }

    /// Sets a transient shift/mouse selection anchor if one is not already active.
    pub fn ensure_shift_mark(&mut self) {
        if self.mark.is_none() {
            self.mark = Some(self.cursor);
            self.mark_from_shift = true;
        }
    }

    /// Inserts UTF-8 text at the cursor, replacing any active selection and running Markdown
    /// block-prefix shortcuts (`# `, `- `, `1. `, `> `, `--- `) when typing a space in a `Text` block.
    pub fn insert_text(&mut self, doc: &mut DocumentBuffer, text: &str) {
        let emdash_from_three_dashes = if text == " " {
            self.take_live_smart_replacement(doc).is_some_and(|sr| {
                sr.revert_to == "---"
                    && sr.range.start == 0
                    && sr.range.end == doc.block_text_len(sr.block)
            })
        } else {
            false
        };
        self.isearch = None;
        self.last_was_kill = false;
        self.last_yank_range = None;
        self.last_smart_replacement = None;
        self.preferred_column = None;

        let range = self.selection().unwrap_or(self.cursor..self.cursor);
        let outcome = doc.replace_range(range, text, self.cursor);
        self.cursor = outcome.new_cursor;
        self.clear_selection();

        if text == " "
            && let Some(conv) = doc.try_markdown_prefix_shortcut_with_emdash_divider(
                self.cursor,
                emdash_from_three_dashes,
            )
        {
            self.cursor = conv.new_cursor;
        } else if text == "("
            && let Some(conv) = doc.try_dialogue_paren_shortcut(self.cursor)
        {
            self.cursor = conv.new_cursor;
        }
    }

    /// Inserts live-typed text, optionally applying smart quotes and en/em dash conversions.
    pub fn insert_typed_text(
        &mut self,
        doc: &mut DocumentBuffer,
        text: &str,
        smart_quotes: bool,
    ) {
        if smart_quotes && matches!(text, "'" | "\"" | "-") {
            let cur = doc.clamp_pos(self.cursor);
            let range = self.selection().map_or(cur..cur, |sel| {
                doc.clamp_pos(sel.start)..doc.clamp_pos(sel.end)
            });
            let block_idx = range.start.block;
            let block_text = doc.block_text(block_idx);
            let prefix = &block_text[..range.start.offset.min(block_text.len())];
            if let Some(sr) =
                crate::compute_smart_typography(&doc.block(block_idx).data, prefix, text)
                && (range.start == range.end || sr.replace_back_bytes == 0)
            {
                self.isearch = None;
                self.last_was_kill = false;
                self.last_yank_range = None;
                self.preferred_column = None;
                let rep_start = range.start.offset.saturating_sub(sr.replace_back_bytes);
                let out = doc.replace_range(
                    DocPos::new(block_idx, rep_start)..range.end,
                    sr.replacement,
                    cur,
                );
                let rep_end = out.new_cursor.offset;
                self.cursor = out.new_cursor;
                self.clear_selection();
                self.last_smart_replacement = Some(LastSmartReplacement {
                    block: block_idx,
                    range: rep_start..rep_end,
                    inserted: sr.replacement,
                    revert_to: sr.revert_to,
                });
                return;
            }
        }
        self.insert_text(doc, text);
    }

    /// Executes an `EditorCommand` against `doc`, returning clipboard or workspace effects.
    pub fn execute(&mut self, doc: &mut DocumentBuffer, cmd: EditorCommand) -> CommandEffect {
        let prev_block = self.cursor.block;
        let prev_was_kill = self.prepare_command_state(doc, cmd);

        let effect = if let Some(motion_effect) = self.execute_motion_command(doc, cmd) {
            motion_effect
        } else {
            self.execute_edit_or_search_command(doc, cmd, prev_was_kill)
        };

        if self.cursor.block != prev_block && prev_block < doc.block_count() {
            doc.commit_transient_edit(prev_block);
        }
        effect
    }

    fn prepare_command_state(&mut self, doc: &mut DocumentBuffer, cmd: EditorCommand) -> bool {
        self.cursor = doc.clamp_pos(self.cursor);
        if let Some(m) = self.mark {
            self.mark = Some(doc.clamp_pos(m));
        }

        let is_kill_cmd = matches!(
            cmd,
            EditorCommand::KillLine
                | EditorCommand::KillForwardWord
                | EditorCommand::KillBackwardWord
                | EditorCommand::KillRegion
        );
        let is_vertical_cmd = matches!(
            cmd,
            EditorCommand::NextLine
                | EditorCommand::PreviousLine
                | EditorCommand::SelectNextLine
                | EditorCommand::SelectPreviousLine
                | EditorCommand::PageDown
                | EditorCommand::PageUp
                | EditorCommand::SelectPageDown
                | EditorCommand::SelectPageUp
        );
        let is_yank_cmd = matches!(cmd, EditorCommand::Yank | EditorCommand::YankPop);
        let is_isearch_cmd = matches!(
            cmd,
            EditorCommand::ISearchForward
                | EditorCommand::ISearchBackward
                | EditorCommand::KeyboardQuit
        );
        let is_noop_script_shortcut = matches!(cmd, EditorCommand::ConvertScriptKind(_))
            && !doc.block(self.cursor.block).data.is_script();
        if !matches!(cmd, EditorCommand::Undo | EditorCommand::Redo) && !is_noop_script_shortcut {
            doc.break_undo_chain();
        }
        if !is_vertical_cmd {
            self.preferred_column = None;
        }
        if !is_yank_cmd {
            self.last_yank_range = None;
        }
        if !matches!(
            cmd,
            EditorCommand::DeleteBackwardChar | EditorCommand::InsertNewline
        ) {
            self.last_smart_replacement = None;
        }
        if !is_isearch_cmd {
            self.isearch = None;
        }

        let prev_was_kill = self.last_was_kill;
        self.last_was_kill = is_kill_cmd;
        prev_was_kill
    }

    fn clear_shift_selection(&mut self) {
        if self.mark_from_shift {
            self.clear_selection();
        }
    }

    /// Takes the last smart replacement if it is still live: no selection, the caret sits right
    /// after it, and the document still holds the replaced text.
    fn take_live_smart_replacement(
        &mut self,
        doc: &DocumentBuffer,
    ) -> Option<LastSmartReplacement> {
        let sr = self.last_smart_replacement.take()?;
        let live = self.selection().is_none()
            && self.cursor == DocPos::new(sr.block, sr.range.end)
            && sr.block < doc.block_count()
            && doc.block_text(sr.block).get(sr.range.clone()) == Some(sr.inserted);
        live.then_some(sr)
    }

    /// A live smart replacement stands for the ASCII the user typed (`\u{2014}` for `---`).
    /// When that typed source, and not the replacement, makes `Enter` fire a block shortcut,
    /// restore the source first so the shortcut sees what the user typed.
    fn restore_typed_source_for_enter_shortcut(&mut self, doc: &mut DocumentBuffer) {
        let Some(sr) = self.take_live_smart_replacement(doc) else {
            return;
        };
        let shown = doc.block_text(sr.block).into_owned();
        let typed = format!(
            "{}{}{}",
            &shown[..sr.range.start],
            sr.revert_to,
            &shown[sr.range.end..]
        );
        if doc.enter_shortcut_matches_text(sr.block, &shown)
            || !doc.enter_shortcut_matches_text(sr.block, &typed)
        {
            return;
        }
        let out = doc.replace_range(
            DocPos::new(sr.block, sr.range.start)..DocPos::new(sr.block, sr.range.end),
            sr.revert_to,
            self.cursor,
        );
        self.cursor = out.new_cursor;
    }

    fn execute_motion_command(
        &mut self,
        doc: &DocumentBuffer,
        cmd: EditorCommand,
    ) -> Option<CommandEffect> {
        match cmd {
            // Unshifted motion collapses transient shift/mouse selections cleanly (preserving
            // explicit Emacs `C-Space` marks).
            EditorCommand::ForwardChar => {
                if self.mark_from_shift
                    && let Some(sel) = self.selection()
                {
                    self.cursor = sel.end;
                    self.clear_selection();
                } else {
                    self.clear_shift_selection();
                    self.cursor = step_char_forward(doc, self.cursor);
                }
            }
            EditorCommand::BackwardChar => {
                if self.mark_from_shift
                    && let Some(sel) = self.selection()
                {
                    self.cursor = sel.start;
                    self.clear_selection();
                } else {
                    self.clear_shift_selection();
                    self.cursor = step_char_backward(doc, self.cursor);
                }
            }
            EditorCommand::ForwardWord => {
                self.clear_shift_selection();
                self.cursor = step_word_forward(doc, self.cursor);
            }
            EditorCommand::BackwardWord => {
                self.clear_shift_selection();
                self.cursor = step_word_backward(doc, self.cursor);
            }
            EditorCommand::ForwardBlock => {
                self.clear_shift_selection();
                self.cursor = step_block_forward(doc, self.cursor);
            }
            EditorCommand::BackwardBlock => {
                self.clear_shift_selection();
                self.cursor = step_block_backward(doc, self.cursor);
            }
            EditorCommand::LineStart => {
                self.clear_shift_selection();
                self.cursor = hard_line_start(doc, self.cursor);
            }
            EditorCommand::LineEnd => {
                self.clear_shift_selection();
                self.cursor = hard_line_end(doc, self.cursor);
            }
            EditorCommand::NextLine => {
                self.clear_shift_selection();
                self.move_vertical(doc, 1);
            }
            EditorCommand::PreviousLine => {
                self.clear_shift_selection();
                self.move_vertical(doc, -1);
            }
            EditorCommand::PageDown => {
                self.clear_shift_selection();
                self.move_vertical(doc, 16);
            }
            EditorCommand::PageUp => {
                self.clear_shift_selection();
                self.move_vertical(doc, -16);
            }
            EditorCommand::BufferStart => {
                self.clear_shift_selection();
                self.cursor = DocPos::ZERO;
            }
            EditorCommand::BufferEnd => {
                self.clear_shift_selection();
                self.cursor = doc.end_pos();
            }
            EditorCommand::SelectForwardChar => {
                self.ensure_shift_mark();
                self.cursor = step_char_forward(doc, self.cursor);
            }
            EditorCommand::SelectBackwardChar => {
                self.ensure_shift_mark();
                self.cursor = step_char_backward(doc, self.cursor);
            }
            EditorCommand::SelectForwardWord => {
                self.ensure_shift_mark();
                self.cursor = step_word_forward(doc, self.cursor);
            }
            EditorCommand::SelectBackwardWord => {
                self.ensure_shift_mark();
                self.cursor = step_word_backward(doc, self.cursor);
            }
            EditorCommand::SelectForwardBlock => {
                self.ensure_shift_mark();
                self.cursor = step_block_forward(doc, self.cursor);
            }
            EditorCommand::SelectBackwardBlock => {
                self.ensure_shift_mark();
                self.cursor = step_block_backward(doc, self.cursor);
            }
            EditorCommand::SelectLineStart => {
                self.ensure_shift_mark();
                self.cursor = hard_line_start(doc, self.cursor);
            }
            EditorCommand::SelectLineEnd => {
                self.ensure_shift_mark();
                self.cursor = hard_line_end(doc, self.cursor);
            }
            EditorCommand::SelectNextLine => {
                self.ensure_shift_mark();
                self.move_vertical(doc, 1);
            }
            EditorCommand::SelectPreviousLine => {
                self.ensure_shift_mark();
                self.move_vertical(doc, -1);
            }
            EditorCommand::SelectPageDown => {
                self.ensure_shift_mark();
                self.move_vertical(doc, 16);
            }
            EditorCommand::SelectPageUp => {
                self.ensure_shift_mark();
                self.move_vertical(doc, -16);
            }
            EditorCommand::SetMark => {
                self.mark = Some(self.cursor);
                self.mark_from_shift = false;
            }
            EditorCommand::MarkWholeBuffer => {
                self.mark = Some(DocPos::ZERO);
                self.mark_from_shift = true;
                self.cursor = doc.end_pos();
            }
            _ => return None,
        }
        Some(CommandEffect::Handled)
    }

    fn kill_range(
        &mut self,
        doc: &mut DocumentBuffer,
        range: Range<DocPos>,
        append_to_kill: bool,
        prepend: bool,
    ) -> CommandEffect {
        let killed = doc.extract_range_text(range.clone());
        self.kill_ring.push(killed.clone(), append_to_kill, prepend);
        let out = doc.replace_range(range, "", self.cursor);
        self.cursor = out.new_cursor;
        self.clear_selection();
        CommandEffect::CopiedToClipboard(self.kill_ring.current().unwrap_or(&killed).to_owned())
    }

    fn execute_edit_or_search_command(
        &mut self,
        doc: &mut DocumentBuffer,
        cmd: EditorCommand,
        prev_was_kill: bool,
    ) -> CommandEffect {
        match cmd {
            EditorCommand::DeleteForwardChar => {
                let out = doc.smart_delete_forward(self.cursor, self.selection());
                self.cursor = out.new_cursor;
                self.clear_selection();
                CommandEffect::Handled
            }
            EditorCommand::DeleteBackwardChar => {
                if let Some(sr) = self.take_live_smart_replacement(doc) {
                    let out = doc.replace_range(
                        DocPos::new(sr.block, sr.range.start)..DocPos::new(sr.block, sr.range.end),
                        sr.revert_to,
                        self.cursor,
                    );
                    self.cursor = out.new_cursor;
                    return CommandEffect::Handled;
                }
                self.last_smart_replacement = None;
                let out = doc.smart_backspace(self.cursor, self.selection());
                self.cursor = out.new_cursor;
                self.clear_selection();
                CommandEffect::Handled
            }
            EditorCommand::KillForwardWord => {
                let end = step_word_forward(doc, self.cursor);
                if end > self.cursor {
                    self.kill_range(doc, self.cursor..end, prev_was_kill, false)
                } else {
                    CommandEffect::Handled
                }
            }
            EditorCommand::KillBackwardWord => {
                let start = step_word_backward(doc, self.cursor);
                if start < self.cursor {
                    self.kill_range(doc, start..self.cursor, prev_was_kill, true)
                } else {
                    CommandEffect::Handled
                }
            }
            EditorCommand::KillLine => self.execute_kill_line(doc, prev_was_kill),
            EditorCommand::KillRegion => match self.selection() {
                Some(sel) => self.kill_range(doc, sel, false, false),
                None => CommandEffect::Handled,
            },
            EditorCommand::CopyRegion => self.execute_copy_region(doc),
            EditorCommand::Yank => self.execute_yank(doc),
            EditorCommand::YankPop => self.execute_yank_pop(doc),
            EditorCommand::InsertNewline => {
                self.restore_typed_source_for_enter_shortcut(doc);
                let out = doc.smart_enter(self.cursor, self.selection());
                self.cursor = out.new_cursor;
                self.clear_selection();
                CommandEffect::Handled
            }
            EditorCommand::ExitBlockNewline => {
                let out = doc.exit_block_below(self.cursor);
                self.cursor = out.new_cursor;
                self.clear_selection();
                CommandEffect::Handled
            }
            EditorCommand::InsertTab => {
                if doc.block(self.cursor.block).data.is_script() {
                    if self.selection().is_none()
                        && let Some(out) = doc.smart_tab(self.cursor)
                    {
                        self.cursor = out.new_cursor;
                        self.clear_selection();
                    }
                } else {
                    self.insert_text(doc, "    ");
                }
                CommandEffect::Handled
            }
            EditorCommand::ConvertScriptKind(kind) => {
                if doc.block(self.cursor.block).data.is_script()
                    && let Some(out) = doc.convert_script_kind(self.cursor.block, kind, self.cursor)
                {
                    self.cursor = out.new_cursor;
                    self.clear_selection();
                }
                CommandEffect::Handled
            }
            EditorCommand::ToggleDualDialogue => {
                if let Some(out) = doc.toggle_dual_dialogue(self.cursor.block, self.cursor) {
                    self.cursor = out.new_cursor;
                }
                CommandEffect::Handled
            }
            EditorCommand::Undo => {
                if let Some(out) = doc.undo() {
                    self.cursor = doc.clamp_pos(out.new_cursor);
                    self.clear_selection();
                }
                CommandEffect::Handled
            }
            EditorCommand::Redo => {
                if let Some(out) = doc.redo() {
                    self.cursor = doc.clamp_pos(out.new_cursor);
                    self.clear_selection();
                }
                CommandEffect::Handled
            }
            EditorCommand::KeyboardQuit => {
                if let Some(search) = self.isearch.take() {
                    self.cursor = doc.clamp_pos(search.origin_cursor);
                }
                self.clear_selection();
                CommandEffect::Handled
            }
            EditorCommand::ISearchForward => {
                self.step_isearch(doc, true);
                CommandEffect::Handled
            }
            EditorCommand::ISearchBackward => {
                self.step_isearch(doc, false);
                CommandEffect::Handled
            }
            other => CommandEffect::AppAction(other),
        }
    }

    fn execute_kill_line(
        &mut self,
        doc: &mut DocumentBuffer,
        prev_was_kill: bool,
    ) -> CommandEffect {
        let eol = hard_line_end(doc, self.cursor);
        if eol > self.cursor {
            return self.kill_range(doc, self.cursor..eol, prev_was_kill, false);
        }
        if self.cursor.block + 1 < doc.block_count()
            || self.cursor.offset < doc.block_text_len(self.cursor.block)
        {
            // At end of line/block, kill the newline / join next block (Emacs C-k).
            let prev_version = doc.version();
            let out = doc.smart_delete_forward(self.cursor, None);
            self.cursor = out.new_cursor;
            self.clear_selection();
            if out.version != prev_version {
                self.kill_ring.push("\n".to_owned(), prev_was_kill, false);
                return CommandEffect::CopiedToClipboard(
                    self.kill_ring.current().unwrap_or("\n").to_owned(),
                );
            }
            self.last_was_kill = false;
        }
        CommandEffect::Handled
    }

    fn execute_copy_region(&mut self, doc: &DocumentBuffer) -> CommandEffect {
        let Some(sel) = self.selection() else {
            return CommandEffect::Handled;
        };
        let copied = doc.extract_range_text(sel);
        self.kill_ring.push(copied.clone(), false, false);
        if !self.mark_from_shift {
            self.clear_selection();
        }
        CommandEffect::CopiedToClipboard(copied)
    }

    fn apply_yank_text(
        &mut self,
        doc: &mut DocumentBuffer,
        range: Range<DocPos>,
        text: &str,
    ) {
        let clamped_start = doc.clamp_pos(range.start);
        let clamped_end = doc.clamp_pos(range.end);
        let (ordered_start, ordered_end) = if clamped_start <= clamped_end {
            (clamped_start, clamped_end)
        } else {
            (clamped_end, clamped_start)
        };
        let effective_start = if ordered_start.block < ordered_end.block
            && matches!(
                doc.block(ordered_start.block).data,
                crate::BlockData::DocumentMetadata(_)
            )
        {
            DocPos::new(ordered_start.block + 1, 0)
        } else {
            ordered_start
        };
        let out = doc.paste_inline_text(ordered_start..ordered_end, text, self.cursor);
        self.cursor = out.new_cursor;
        self.clear_selection();
        if effective_start <= out.new_cursor {
            let inserted_range = effective_start..out.new_cursor;
            let actual = doc.extract_range_text(inserted_range.clone());
            self.last_yank_range = Some((inserted_range, actual));
        } else {
            self.last_yank_range = None;
        }
    }

    fn execute_yank(&mut self, doc: &mut DocumentBuffer) -> CommandEffect {
        self.kill_ring.reset_yank_pointer();
        if let Some(text) = self.kill_ring.current().map(str::to_owned) {
            let range = self.selection().unwrap_or(self.cursor..self.cursor);
            self.apply_yank_text(doc, range, &text);
        }
        CommandEffect::Handled
    }

    fn execute_yank_pop(&mut self, doc: &mut DocumentBuffer) -> CommandEffect {
        let Some((prev_range, prev_text)) = self.last_yank_range.clone() else {
            return CommandEffect::AppAction(EditorCommand::BrowseKillRing);
        };
        let range_intact = self.cursor == prev_range.end
            && doc.clamp_pos(prev_range.start) == prev_range.start
            && doc.clamp_pos(prev_range.end) == prev_range.end
            && doc.extract_range_text(prev_range.clone()) == prev_text;
        if !range_intact {
            self.last_yank_range = None;
            return CommandEffect::AppAction(EditorCommand::BrowseKillRing);
        }
        if let Some(text) = self.kill_ring.rotate_pop().map(str::to_owned) {
            self.apply_yank_text(doc, prev_range, &text);
        }
        CommandEffect::Handled
    }

    /// Promotes entry `index` from the kill ring to the front and yanks it at the cursor.
    pub fn yank_from_kill_ring(&mut self, doc: &mut DocumentBuffer, index: usize) {
        if let Some(text) = self.kill_ring.promote_to_front(index).map(str::to_owned) {
            self.isearch = None;
            self.last_was_kill = false;
            self.preferred_column = None;
            let range = self.selection().unwrap_or(self.cursor..self.cursor);
            self.apply_yank_text(doc, range, &text);
        }
    }

    pub fn isearch_push_char(&mut self, doc: &DocumentBuffer, ch: char) {
        let Some(ref mut state) = self.isearch else {
            return;
        };
        state.query.push(ch);
        let search_from = state
            .matched_range
            .as_ref()
            .map_or(state.origin_cursor, |r| r.start);
        let forward = state.forward;
        let query = state.query.clone();
        let found = if forward {
            find_forward(doc, &query, search_from)
                .or_else(|| find_forward(doc, &query, DocPos::ZERO))
        } else {
            find_backward(doc, &query, search_from)
                .or_else(|| find_backward(doc, &query, doc.end_pos()))
        };
        if let Some(state) = &mut self.isearch {
            state.matched_range = found.clone();
        }
        if let Some(r) = found {
            self.cursor = if forward { r.end } else { r.start };
        }
    }

    pub fn isearch_backspace(&mut self, doc: &DocumentBuffer) {
        let Some(ref mut state) = self.isearch else {
            return;
        };
        state.query.pop();
        if state.query.is_empty() {
            state.matched_range = None;
            self.cursor = doc.clamp_pos(state.origin_cursor);
            return;
        }
        let origin = state.origin_cursor;
        let forward = state.forward;
        let query = state.query.clone();
        let found = if forward {
            find_forward(doc, &query, origin)
        } else {
            find_backward(doc, &query, origin)
        };
        if let Some(state) = &mut self.isearch {
            state.matched_range = found.clone();
        }
        if let Some(r) = found {
            self.cursor = if forward { r.end } else { r.start };
        }
    }

    fn step_isearch(&mut self, doc: &DocumentBuffer, forward: bool) {
        if let Some(ref mut state) = self.isearch {
            state.forward = forward;
            if state.query.is_empty() {
                return;
            }
            let query = state.query.clone();
            let start_pos = if forward {
                state
                    .matched_range
                    .as_ref()
                    .map_or(self.cursor, |r| step_char_forward(doc, r.start))
            } else {
                state
                    .matched_range
                    .as_ref()
                    .map_or(self.cursor, |r| r.start)
            };
            let found = if forward {
                find_forward(doc, &query, start_pos)
                    .or_else(|| find_forward(doc, &query, DocPos::ZERO))
            } else {
                find_backward(doc, &query, start_pos)
                    .or_else(|| find_backward(doc, &query, doc.end_pos()))
            };
            state.matched_range = found.clone();
            if let Some(r) = found {
                self.cursor = if forward { r.end } else { r.start };
            }
        } else {
            self.isearch = Some(ISearchState {
                query: String::new(),
                forward,
                origin_cursor: self.cursor,
                matched_range: None,
            });
        }
    }

    fn move_vertical(&mut self, doc: &DocumentBuffer, delta: isize) {
        let b = self.cursor.block;
        let rope = doc.block_rope(b);
        let cur_char = rope.byte_to_char(self.cursor.offset.min(rope.len_bytes()));
        let cur_line = rope.char_to_line(cur_char);
        let line_char_start = rope.line_to_char(cur_line);
        let col = *self
            .preferred_column
            .get_or_insert(cur_char.saturating_sub(line_char_start));

        if delta == 1 {
            if cur_line + 1 < rope.len_lines() {
                let target_char = rope_line_col_to_char(&rope, cur_line + 1, col);
                self.cursor = DocPos::new(b, rope.char_to_byte(target_char));
                return;
            }
            if b + 1 < doc.block_count() {
                let next_b = b + 1;
                let next_r = doc.block_rope(next_b);
                let target_char = rope_line_col_to_char(&next_r, 0, col);
                self.cursor = DocPos::new(next_b, next_r.char_to_byte(target_char));
            }
            return;
        }

        if delta == -1 {
            if cur_line > 0 {
                let target_char = rope_line_col_to_char(&rope, cur_line - 1, col);
                self.cursor = DocPos::new(b, rope.char_to_byte(target_char));
                return;
            }
            if b > 0 {
                let prev_b = b - 1;
                let prev_r = doc.block_rope(prev_b);
                let last_line = prev_r.len_lines().saturating_sub(1);
                let target_char = rope_line_col_to_char(&prev_r, last_line, col);
                self.cursor = DocPos::new(prev_b, prev_r.char_to_byte(target_char));
            }
            return;
        }

        let target_b = if delta < 0 {
            b.saturating_sub(delta.unsigned_abs())
        } else {
            (b + delta as usize).min(doc.block_count().saturating_sub(1))
        };
        let target_r = doc.block_rope(target_b);
        let target_char = rope_line_col_to_char(&target_r, 0, col);
        self.cursor = DocPos::new(target_b, target_r.char_to_byte(target_char));
    }

    /// Verifies cursor and mark bounds and UTF-8 char boundaries in O(log B + log N_block).
    pub fn check_invariants(&self, doc: &DocumentBuffer) {
        assert!(
            self.cursor.block < doc.block_count(),
            "cursor block {} >= {}",
            self.cursor.block,
            doc.block_count()
        );
        let cr = doc.block_rope(self.cursor.block);
        assert!(
            self.cursor.offset <= cr.len_bytes()
                && rope_floor_char_boundary(&cr, self.cursor.offset) == self.cursor.offset,
            "cursor offset {} invalid for block len {}",
            self.cursor.offset,
            cr.len_bytes()
        );
        if let Some(m) = self.mark {
            assert!(
                m.block < doc.block_count(),
                "mark block {} >= {}",
                m.block,
                doc.block_count()
            );
            let mr = doc.block_rope(m.block);
            assert!(
                m.offset <= mr.len_bytes() && rope_floor_char_boundary(&mr, m.offset) == m.offset,
                "mark offset {} invalid for block len {}",
                m.offset,
                mr.len_bytes()
            );
        }
    }
}

/// Maximum number of empty/non-word blocks scanned in one `step_word_forward`/`backward` call,
/// keeping UI-thread word navigation O(viewport) on giant documents.
const MAX_WORD_STEP_BLOCKS: usize = 64;

#[inline]
fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Returns the word byte range surrounding `offset` inside `text` (used for double-click selection).
pub fn word_range_at(text: &str, offset: usize) -> Range<usize> {
    if text.is_empty() {
        return 0..0;
    }
    let off = floor_char_boundary(text, offset.min(text.len()));
    let pivot = if off == text.len() && off > 0 {
        prev_char_boundary(text, off)
    } else {
        off
    };
    let target_is_word = text[pivot..].chars().next().is_some_and(is_word_char);

    let mut start = pivot;
    while start > 0 {
        let p = prev_char_boundary(text, start);
        let ch = text[p..start].chars().next().unwrap_or(' ');
        if is_word_char(ch) == target_is_word
            && !ch.is_whitespace() == !text[pivot..].chars().next().unwrap_or(' ').is_whitespace()
        {
            start = p;
        } else {
            break;
        }
    }
    let mut end = pivot;
    while end < text.len() {
        let n = next_char_boundary(text, end);
        let ch = text[end..n].chars().next().unwrap_or(' ');
        if is_word_char(ch) == target_is_word
            && !ch.is_whitespace() == !text[pivot..].chars().next().unwrap_or(' ').is_whitespace()
        {
            end = n;
        } else {
            break;
        }
    }
    start..end
}

pub fn step_char_forward(doc: &DocumentBuffer, pos: DocPos) -> DocPos {
    let pos = doc.clamp_pos(pos);
    let rope = doc.block_rope(pos.block);
    if pos.offset < rope.len_bytes() {
        DocPos::new(pos.block, rope_next_char_boundary(&rope, pos.offset))
    } else if pos.block + 1 < doc.block_count() {
        DocPos::new(pos.block + 1, 0)
    } else {
        pos
    }
}

pub fn step_char_backward(doc: &DocumentBuffer, pos: DocPos) -> DocPos {
    let pos = doc.clamp_pos(pos);
    if pos.offset > 0 {
        let rope = doc.block_rope(pos.block);
        DocPos::new(pos.block, rope_prev_char_boundary(&rope, pos.offset))
    } else if pos.block > 0 {
        let prev = pos.block - 1;
        DocPos::new(prev, doc.block_text_len(prev))
    } else {
        DocPos::ZERO
    }
}

pub fn step_word_forward(doc: &DocumentBuffer, pos: DocPos) -> DocPos {
    let mut cur = doc.clamp_pos(pos);
    let mut moved_word = false;
    let mut blocks_scanned = 0usize;
    loop {
        let rope = doc.block_rope(cur.block);
        let total = rope.len_chars();
        let mut ch = rope.byte_to_char(cur.offset.min(rope.len_bytes()));
        while ch < total && !is_word_char(rope.char(ch)) {
            ch += 1;
        }
        while ch < total && is_word_char(rope.char(ch)) {
            moved_word = true;
            ch += 1;
        }
        blocks_scanned += 1;
        if moved_word
            || cur.block + 1 >= doc.block_count()
            || blocks_scanned >= MAX_WORD_STEP_BLOCKS
        {
            return DocPos::new(cur.block, rope.char_to_byte(ch));
        }
        cur = DocPos::new(cur.block + 1, 0);
    }
}

pub fn step_word_backward(doc: &DocumentBuffer, pos: DocPos) -> DocPos {
    let mut cur = doc.clamp_pos(pos);
    let mut moved_word = false;
    let mut blocks_scanned = 0usize;
    loop {
        let rope = doc.block_rope(cur.block);
        let mut ch = rope.byte_to_char(cur.offset.min(rope.len_bytes()));
        while ch > 0 && !is_word_char(rope.char(ch - 1)) {
            ch -= 1;
        }
        while ch > 0 && is_word_char(rope.char(ch - 1)) {
            moved_word = true;
            ch -= 1;
        }
        blocks_scanned += 1;
        if moved_word || cur.block == 0 || blocks_scanned >= MAX_WORD_STEP_BLOCKS {
            return DocPos::new(cur.block, rope.char_to_byte(ch));
        }
        let prev = cur.block - 1;
        cur = DocPos::new(prev, doc.block_text_len(prev));
    }
}

/// Moves to the end of the current block, or to the end of the next block when already at the end.
pub fn step_block_forward(doc: &DocumentBuffer, pos: DocPos) -> DocPos {
    let pos = doc.clamp_pos(pos);
    let len = doc.block_text_len(pos.block);
    if pos.offset < len {
        DocPos::new(pos.block, len)
    } else if pos.block + 1 < doc.block_count() {
        let next = pos.block + 1;
        DocPos::new(next, doc.block_text_len(next))
    } else {
        pos
    }
}

/// Moves to the start of the current block, or to the start of the previous block when already at offset 0.
pub fn step_block_backward(doc: &DocumentBuffer, pos: DocPos) -> DocPos {
    let pos = doc.clamp_pos(pos);
    if pos.offset > 0 {
        DocPos::new(pos.block, 0)
    } else if pos.block > 0 {
        DocPos::new(pos.block - 1, 0)
    } else {
        DocPos::ZERO
    }
}

fn hard_line_start(doc: &DocumentBuffer, pos: DocPos) -> DocPos {
    let pos = doc.clamp_pos(pos);
    let rope = doc.block_rope(pos.block);
    let line = rope.byte_to_line(pos.offset.min(rope.len_bytes()));
    DocPos::new(pos.block, rope.line_to_byte(line))
}

fn hard_line_end(doc: &DocumentBuffer, pos: DocPos) -> DocPos {
    let pos = doc.clamp_pos(pos);
    let rope = doc.block_rope(pos.block);
    let line = rope.byte_to_line(pos.offset.min(rope.len_bytes()));
    let slice = rope.line(line);
    let mut bytes = slice.len_bytes();
    if bytes > 0 && slice.byte(bytes - 1) == b'\n' {
        bytes -= 1;
    }
    if bytes > 0 && slice.byte(bytes - 1) == b'\r' {
        bytes -= 1;
    }
    DocPos::new(pos.block, rope.line_to_byte(line) + bytes)
}

fn rope_line_col_to_char(rope: &Rope, line: usize, col: usize) -> usize {
    let line = line.min(rope.len_lines().saturating_sub(1));
    let slice = rope.line(line);
    let mut chars = slice.len_chars();
    if chars > 0 && slice.char(chars - 1) == '\n' {
        chars -= 1;
    }
    if chars > 0 && slice.char(chars - 1) == '\r' {
        chars -= 1;
    }
    rope.line_to_char(line) + col.min(chars)
}

fn find_in_slice(
    text: &str,
    range: Range<usize>,
    needle_lower: &str,
    reverse: bool,
) -> Option<Range<usize>> {
    let sub = &text[range.clone()];
    if needle_lower.is_ascii() && sub.is_ascii() {
        let nb = needle_lower.as_bytes();
        let eq = |w: &[u8]| w.iter().zip(nb).all(|(&a, &b)| a.to_ascii_lowercase() == b);
        let mut wins = sub.as_bytes().windows(nb.len());
        let rel = if reverse {
            wins.rposition(eq)
        } else {
            wins.position(eq)
        }?;
        let s = range.start + rel;
        return Some(s..(s + nb.len()));
    }
    let mut lower = String::with_capacity(sub.len());
    let mut lower_to_orig: Vec<usize> = Vec::with_capacity(sub.len() + 1);
    for (orig_idx, ch) in sub.char_indices() {
        let mut buf = [0u8; 4];
        for lc in ch.to_lowercase() {
            let encoded = lc.encode_utf8(&mut buf);
            for _ in 0..encoded.len() {
                lower_to_orig.push(orig_idx);
            }
            lower.push_str(encoded);
        }
    }
    lower_to_orig.push(sub.len());

    let rel = if reverse {
        lower.rfind(needle_lower)
    } else {
        lower.find(needle_lower)
    }?;
    let rel_end = rel + needle_lower.len();
    let orig_start = lower_to_orig[rel];
    let mut orig_end = lower_to_orig[rel_end];
    if rel_end > rel && rel_end < lower.len() && orig_end == lower_to_orig[rel_end - 1] {
        orig_end = next_char_boundary(sub, orig_end);
    }
    Some((range.start + orig_start)..(range.start + orig_end))
}

fn find_forward(doc: &DocumentBuffer, needle: &str, from: DocPos) -> Option<Range<DocPos>> {
    if needle.is_empty() {
        return None;
    }
    let needle_lower = needle.to_lowercase();
    let from = doc.clamp_pos(from);
    for (rel_idx, block) in doc.iter_blocks(from.block..doc.block_count()).enumerate() {
        let b_idx = from.block + rel_idx;
        let text = block.data.editable_text();
        let start_off = if b_idx == from.block {
            floor_char_boundary(&text, from.offset)
        } else {
            0
        };
        if let Some(hit) = find_in_slice(&text, start_off..text.len(), &needle_lower, false) {
            return Some(DocPos::new(b_idx, hit.start)..DocPos::new(b_idx, hit.end));
        }
    }
    None
}

fn find_backward(doc: &DocumentBuffer, needle: &str, before: DocPos) -> Option<Range<DocPos>> {
    if needle.is_empty() {
        return None;
    }
    let needle_lower = needle.to_lowercase();
    let before = doc.clamp_pos(before);
    for b_idx in (0..=before.block).rev() {
        let text = doc.block_text(b_idx);
        let limit = if b_idx == before.block {
            floor_char_boundary(&text, before.offset)
        } else {
            text.len()
        };
        if let Some(hit) = find_in_slice(&text, 0..limit, &needle_lower, true) {
            return Some(DocPos::new(b_idx, hit.start)..DocPos::new(b_idx, hit.end));
        }
    }
    None
}
