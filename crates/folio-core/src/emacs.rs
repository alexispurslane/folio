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

/// Compact bitmask of keyboard modifier keys held during a `KeyStroke`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct Modifiers(u8);

impl Modifiers {
    pub const NONE: Self = Self(0);
    pub const CTRL: Self = Self(1 << 0);
    pub const ALT: Self = Self(1 << 1);
    pub const SHIFT: Self = Self(1 << 2);
    pub const META: Self = Self(1 << 3);

    pub const fn bits(&self) -> u8 {
        self.0
    }

    pub const fn with_ctrl(self, enabled: bool) -> Self {
        self.with_flag(Self::CTRL, enabled)
    }

    pub const fn with_alt(self, enabled: bool) -> Self {
        self.with_flag(Self::ALT, enabled)
    }

    pub const fn with_shift(self, enabled: bool) -> Self {
        self.with_flag(Self::SHIFT, enabled)
    }

    pub const fn with_meta(self, enabled: bool) -> Self {
        self.with_flag(Self::META, enabled)
    }

    const fn with_flag(self, flag: Self, enabled: bool) -> Self {
        if enabled {
            Self(self.0 | flag.0)
        } else {
            Self(self.0 & !flag.0)
        }
    }

    pub const fn ctrl(&self) -> bool {
        (self.0 & Self::CTRL.0) != 0
    }

    pub const fn alt(&self) -> bool {
        (self.0 & Self::ALT.0) != 0
    }

    pub const fn shift(&self) -> bool {
        (self.0 & Self::SHIFT.0) != 0
    }

    pub const fn meta(&self) -> bool {
        (self.0 & Self::META.0) != 0
    }
}

impl std::ops::BitOr for Modifiers {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

impl std::ops::BitOrAssign for Modifiers {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Space,
    Enter,
    Tab,
    Backspace,
    Delete,
    Escape,
    ArrowLeft,
    ArrowRight,
    ArrowUp,
    ArrowDown,
    Home,
    End,
    PageUp,
    PageDown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyStroke {
    pub key: Key,
    pub mods: Modifiers,
}

impl KeyStroke {
    pub const fn new(key: Key, mods: Modifiers) -> Self {
        Self { key, mods }
    }

    pub const fn ctrl(ch: char) -> Self {
        Self::new(Key::Char(ch), Modifiers::CTRL)
    }

    pub const fn alt(ch: char) -> Self {
        Self::new(Key::Char(ch), Modifiers::ALT)
    }

    pub const fn plain(ch: char) -> Self {
        Self::new(Key::Char(ch), Modifiers::NONE)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum KeymapMode {
    Emacs,
    #[default]
    Cua,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyPrefix {
    CtrlX,
    CtrlC,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorCommand {
    // Motion
    ForwardChar,
    BackwardChar,
    NextLine,
    PreviousLine,
    LineStart,
    LineEnd,
    ForwardWord,
    BackwardWord,
    PageDown,
    PageUp,
    BufferStart,
    BufferEnd,

    // Shift-extended selection motion (Emacs shift-select-mode and CUA)
    SelectForwardChar,
    SelectBackwardChar,
    SelectNextLine,
    SelectPreviousLine,
    SelectLineStart,
    SelectLineEnd,
    SelectForwardWord,
    SelectBackwardWord,

    // Editing & Kill Ring
    DeleteForwardChar,
    DeleteBackwardChar,
    KillForwardWord,
    KillBackwardWord,
    KillLine,
    KillRegion,
    CopyRegion,
    Yank,
    YankPop,
    InsertNewline,
    ExitBlockNewline,
    InsertTab,
    Undo,
    Redo,

    // Mark & Quit
    SetMark,
    MarkWholeBuffer,
    KeyboardQuit,

    // Incremental Search
    ISearchForward,
    ISearchBackward,

    // Workspace / App-level commands
    SaveFile,
    SaveFileAs,
    OpenFile,
    NewTab,
    SplitPaneBelow,
    SplitPaneRight,
    ClosePane,
    KeepOnlyPane,
    FocusNextPane,
    NextTab,
    CloseTab,
    ToggleCitationsDrawer,
    ToggleBookmarksDrawer,
    ToggleOutlineDrawer,
    ToggleFocusDimming,
    ToggleTypewriterScroll,
    BrowseKillRing,
    OpenFindPanel,
    OpenReplacePanel,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyOutcome {
    Command(EditorCommand),
    PendingPrefix(KeyPrefix),
    InsertText(String),
    Unhandled,
}

/// Stateful chord dispatcher translating keystrokes into editor or workspace commands.
#[derive(Debug, Clone)]
pub struct KeymapDispatcher {
    mode: KeymapMode,
    pending: Option<KeyPrefix>,
}

impl KeymapDispatcher {
    pub fn new(mode: KeymapMode) -> Self {
        Self {
            mode,
            pending: None,
        }
    }

    pub fn mode(&self) -> KeymapMode {
        self.mode
    }

    pub fn set_mode(&mut self, mode: KeymapMode) {
        self.mode = mode;
        self.pending = None;
    }

    pub fn pending_prefix(&self) -> Option<KeyPrefix> {
        self.pending
    }

    /// Dispatches one keystroke through the active keymap mode and chord state machine.
    pub fn dispatch(&mut self, stroke: KeyStroke) -> KeyOutcome {
        if let Some(prefix) = self.pending.take() {
            return dispatch_after_prefix(prefix, stroke);
        }

        match self.mode {
            KeymapMode::Emacs => self.dispatch_emacs(stroke),
            KeymapMode::Cua => dispatch_cua(stroke),
        }
    }

    fn dispatch_emacs(&mut self, stroke: KeyStroke) -> KeyOutcome {
        let m = stroke.mods;
        if m.ctrl() && !m.alt() && !m.meta() {
            if let Some(cmd) = dispatch_common_primary_nav(stroke) {
                return KeyOutcome::Command(cmd);
            }
            match stroke.key {
                Key::Space => return KeyOutcome::Command(EditorCommand::SetMark),
                Key::Char(c) => match c.to_ascii_lowercase() {
                    'f' if m.shift() => return KeyOutcome::Command(EditorCommand::OpenFindPanel),
                    'f' => return KeyOutcome::Command(EditorCommand::ForwardChar),
                    'h' if m.shift() => {
                        return KeyOutcome::Command(EditorCommand::OpenReplacePanel);
                    }
                    'b' => return KeyOutcome::Command(EditorCommand::BackwardChar),
                    'n' => return KeyOutcome::Command(EditorCommand::NextLine),
                    'p' => return KeyOutcome::Command(EditorCommand::PreviousLine),
                    'a' => return KeyOutcome::Command(EditorCommand::LineStart),
                    'e' => return KeyOutcome::Command(EditorCommand::LineEnd),
                    'v' => return KeyOutcome::Command(EditorCommand::PageDown),
                    'd' => return KeyOutcome::Command(EditorCommand::DeleteForwardChar),
                    'k' => return KeyOutcome::Command(EditorCommand::KillLine),
                    'w' => return KeyOutcome::Command(EditorCommand::KillRegion),
                    'y' => return KeyOutcome::Command(EditorCommand::Yank),
                    'g' => return KeyOutcome::Command(EditorCommand::KeyboardQuit),
                    's' => return KeyOutcome::Command(EditorCommand::ISearchForward),
                    'r' => return KeyOutcome::Command(EditorCommand::ISearchBackward),
                    '/' | '_' => return KeyOutcome::Command(EditorCommand::Undo),
                    '@' => return KeyOutcome::Command(EditorCommand::SetMark),
                    'x' => {
                        self.pending = Some(KeyPrefix::CtrlX);
                        return KeyOutcome::PendingPrefix(KeyPrefix::CtrlX);
                    }
                    'c' => {
                        self.pending = Some(KeyPrefix::CtrlC);
                        return KeyOutcome::PendingPrefix(KeyPrefix::CtrlC);
                    }
                    _ => return KeyOutcome::Unhandled,
                },
                _ => return KeyOutcome::Unhandled,
            }
        }

        if m.alt() && !m.ctrl() && !m.meta() {
            if let Some(cmd) = dispatch_common_alt(stroke) {
                return KeyOutcome::Command(cmd);
            }
            if let Key::Char(c) = stroke.key {
                return match c.to_ascii_lowercase() {
                    'w' => KeyOutcome::Command(EditorCommand::CopyRegion),
                    'y' => KeyOutcome::Command(EditorCommand::YankPop),
                    'v' => KeyOutcome::Command(EditorCommand::PageUp),
                    '%' => KeyOutcome::Command(EditorCommand::OpenReplacePanel),
                    _ => KeyOutcome::Unhandled,
                };
            }
            return KeyOutcome::Unhandled;
        }

        dispatch_common_unmodified(stroke)
    }
}

fn dispatch_after_prefix(prefix: KeyPrefix, stroke: KeyStroke) -> KeyOutcome {
    if stroke.mods.ctrl() && matches!(stroke.key, Key::Char('g' | 'G')) {
        return KeyOutcome::Command(EditorCommand::KeyboardQuit);
    }
    if matches!(stroke.key, Key::Escape) {
        return KeyOutcome::Command(EditorCommand::KeyboardQuit);
    }

    match prefix {
        KeyPrefix::CtrlX => {
            if stroke.mods.ctrl() {
                match stroke.key {
                    Key::Char('s' | 'S') => KeyOutcome::Command(EditorCommand::SaveFile),
                    Key::Char('w' | 'W') => KeyOutcome::Command(EditorCommand::SaveFileAs),
                    Key::Char('f' | 'F') => KeyOutcome::Command(EditorCommand::OpenFile),
                    _ => KeyOutcome::Unhandled,
                }
            } else {
                match stroke.key {
                    Key::Char('2') => KeyOutcome::Command(EditorCommand::SplitPaneBelow),
                    Key::Char('3') => KeyOutcome::Command(EditorCommand::SplitPaneRight),
                    Key::Char('0') => KeyOutcome::Command(EditorCommand::ClosePane),
                    Key::Char('1') => KeyOutcome::Command(EditorCommand::KeepOnlyPane),
                    Key::Char('o' | 'O') => KeyOutcome::Command(EditorCommand::FocusNextPane),
                    Key::Char('b' | 'B') => KeyOutcome::Command(EditorCommand::NextTab),
                    Key::Char('k' | 'K') => KeyOutcome::Command(EditorCommand::CloseTab),
                    Key::Char('h' | 'H') => KeyOutcome::Command(EditorCommand::MarkWholeBuffer),
                    Key::Char('u' | 'U') => KeyOutcome::Command(EditorCommand::Undo),
                    _ => KeyOutcome::Unhandled,
                }
            }
        }
        KeyPrefix::CtrlC => match stroke.key {
            Key::Char('c' | 'C') => KeyOutcome::Command(EditorCommand::ToggleCitationsDrawer),
            Key::Char('b' | 'B') => KeyOutcome::Command(EditorCommand::ToggleBookmarksDrawer),
            Key::Char('o' | 'O') => KeyOutcome::Command(EditorCommand::ToggleOutlineDrawer),
            Key::Char('f' | 'F') => KeyOutcome::Command(EditorCommand::ToggleFocusDimming),
            Key::Char('t' | 'T') => KeyOutcome::Command(EditorCommand::ToggleTypewriterScroll),
            Key::Char('y' | 'Y') => KeyOutcome::Command(EditorCommand::BrowseKillRing),
            _ => KeyOutcome::Unhandled,
        },
    }
}

fn dispatch_common_primary_nav(stroke: KeyStroke) -> Option<EditorCommand> {
    match stroke.key {
        Key::Enter => Some(EditorCommand::ExitBlockNewline),
        Key::Backspace => Some(EditorCommand::KillBackwardWord),
        Key::Delete => Some(EditorCommand::KillForwardWord),
        Key::ArrowLeft if stroke.mods.shift() => Some(EditorCommand::SelectBackwardWord),
        Key::ArrowRight if stroke.mods.shift() => Some(EditorCommand::SelectForwardWord),
        Key::ArrowLeft => Some(EditorCommand::BackwardWord),
        Key::ArrowRight => Some(EditorCommand::ForwardWord),
        Key::Home => Some(EditorCommand::BufferStart),
        Key::End => Some(EditorCommand::BufferEnd),
        _ => None,
    }
}

fn dispatch_common_alt(stroke: KeyStroke) -> Option<EditorCommand> {
    match stroke.key {
        Key::Backspace => Some(EditorCommand::KillBackwardWord),
        Key::Char(c) => match c.to_ascii_lowercase() {
            'f' => Some(EditorCommand::ForwardWord),
            'b' => Some(EditorCommand::BackwardWord),
            'd' => Some(EditorCommand::KillForwardWord),
            '<' => Some(EditorCommand::BufferStart),
            '>' => Some(EditorCommand::BufferEnd),
            _ => None,
        },
        _ => None,
    }
}

fn dispatch_cua(stroke: KeyStroke) -> KeyOutcome {
    let primary = stroke.mods.ctrl() || stroke.mods.meta();
    if primary && !stroke.mods.alt() {
        if let Some(cmd) = dispatch_common_primary_nav(stroke) {
            return KeyOutcome::Command(cmd);
        }
        if let Key::Char(c) = stroke.key {
            return match c.to_ascii_lowercase() {
                's' if stroke.mods.shift() => KeyOutcome::Command(EditorCommand::SaveFileAs),
                's' => KeyOutcome::Command(EditorCommand::SaveFile),
                'o' => KeyOutcome::Command(EditorCommand::OpenFile),
                't' => KeyOutcome::Command(EditorCommand::NewTab),
                'z' if stroke.mods.shift() => KeyOutcome::Command(EditorCommand::Redo),
                'z' => KeyOutcome::Command(EditorCommand::Undo),
                'y' => KeyOutcome::Command(EditorCommand::Redo),
                'c' => KeyOutcome::Command(EditorCommand::CopyRegion),
                'x' => KeyOutcome::Command(EditorCommand::KillRegion),
                'v' => KeyOutcome::Command(EditorCommand::Yank),
                'a' if stroke.mods.shift() => KeyOutcome::Command(EditorCommand::MarkWholeBuffer),
                'a' => KeyOutcome::Command(EditorCommand::LineStart),
                'e' => KeyOutcome::Command(EditorCommand::LineEnd),
                'f' if stroke.mods.shift() => KeyOutcome::Command(EditorCommand::OpenFindPanel),
                'f' => KeyOutcome::Command(EditorCommand::ForwardChar),
                'h' => KeyOutcome::Command(EditorCommand::OpenReplacePanel),
                'b' => KeyOutcome::Command(EditorCommand::BackwardChar),
                'n' => KeyOutcome::Command(EditorCommand::NextLine),
                'p' => KeyOutcome::Command(EditorCommand::PreviousLine),
                'k' => KeyOutcome::Command(EditorCommand::KillLine),
                'd' => KeyOutcome::Command(EditorCommand::DeleteForwardChar),
                'g' => KeyOutcome::Command(EditorCommand::KeyboardQuit),
                'w' => KeyOutcome::Command(EditorCommand::CloseTab),
                _ => KeyOutcome::Unhandled,
            };
        }
        return KeyOutcome::Unhandled;
    }
    if stroke.mods.alt() && !stroke.mods.ctrl() && !stroke.mods.meta() {
        return dispatch_common_alt(stroke).map_or(KeyOutcome::Unhandled, KeyOutcome::Command);
    }
    dispatch_common_unmodified(stroke)
}

fn dispatch_common_unmodified(stroke: KeyStroke) -> KeyOutcome {
    if stroke.mods.ctrl() || stroke.mods.alt() || stroke.mods.meta() {
        return KeyOutcome::Unhandled;
    }
    if stroke.mods.shift() {
        match stroke.key {
            Key::ArrowLeft => return KeyOutcome::Command(EditorCommand::SelectBackwardChar),
            Key::ArrowRight => return KeyOutcome::Command(EditorCommand::SelectForwardChar),
            Key::ArrowUp => return KeyOutcome::Command(EditorCommand::SelectPreviousLine),
            Key::ArrowDown => return KeyOutcome::Command(EditorCommand::SelectNextLine),
            Key::Home => return KeyOutcome::Command(EditorCommand::SelectLineStart),
            Key::End => return KeyOutcome::Command(EditorCommand::SelectLineEnd),
            Key::Enter => return KeyOutcome::Command(EditorCommand::ExitBlockNewline),
            _ => {}
        }
    }
    match stroke.key {
        Key::ArrowLeft => KeyOutcome::Command(EditorCommand::BackwardChar),
        Key::ArrowRight => KeyOutcome::Command(EditorCommand::ForwardChar),
        Key::ArrowUp => KeyOutcome::Command(EditorCommand::PreviousLine),
        Key::ArrowDown => KeyOutcome::Command(EditorCommand::NextLine),
        Key::Home => KeyOutcome::Command(EditorCommand::LineStart),
        Key::End => KeyOutcome::Command(EditorCommand::LineEnd),
        Key::PageUp => KeyOutcome::Command(EditorCommand::PageUp),
        Key::PageDown => KeyOutcome::Command(EditorCommand::PageDown),
        Key::Backspace => KeyOutcome::Command(EditorCommand::DeleteBackwardChar),
        Key::Delete => KeyOutcome::Command(EditorCommand::DeleteForwardChar),
        Key::Enter => KeyOutcome::Command(EditorCommand::InsertNewline),
        Key::Tab => KeyOutcome::Command(EditorCommand::InsertTab),
        Key::Escape => KeyOutcome::Command(EditorCommand::KeyboardQuit),
        Key::Space => KeyOutcome::InsertText(" ".to_owned()),
        Key::Char(c) => KeyOutcome::InsertText(c.to_string()),
    }
}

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
    /// block-prefix shortcuts (`# `, `- `, `1. `, `> `) when typing a space in a `Text` block.
    pub fn insert_text(&mut self, doc: &mut DocumentBuffer, text: &str) {
        self.isearch = None;
        self.last_was_kill = false;
        self.last_yank_range = None;
        self.preferred_column = None;

        let range = self.selection().unwrap_or(self.cursor..self.cursor);
        let outcome = doc.replace_range(range, text, self.cursor);
        self.cursor = outcome.new_cursor;
        self.clear_selection();

        if text == " "
            && let Some(conv) = doc.try_markdown_prefix_shortcut(self.cursor)
        {
            self.cursor = conv.new_cursor;
        }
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
        );
        let is_yank_cmd = matches!(cmd, EditorCommand::Yank | EditorCommand::YankPop);
        let is_isearch_cmd = matches!(
            cmd,
            EditorCommand::ISearchForward
                | EditorCommand::ISearchBackward
                | EditorCommand::KeyboardQuit
        );
        if !matches!(cmd, EditorCommand::Undo | EditorCommand::Redo) {
            doc.break_undo_chain();
        }
        if !is_vertical_cmd {
            self.preferred_column = None;
        }
        if !is_yank_cmd {
            self.last_yank_range = None;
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
                self.insert_text(doc, "    ");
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
            self.kill_ring.push("\n".to_owned(), prev_was_kill, false);
            let out = doc.smart_delete_forward(self.cursor, None);
            self.cursor = out.new_cursor;
            self.clear_selection();
            return CommandEffect::CopiedToClipboard(
                self.kill_ring.current().unwrap_or("\n").to_owned(),
            );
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

    fn execute_yank(&mut self, doc: &mut DocumentBuffer) -> CommandEffect {
        self.kill_ring.reset_yank_pointer();
        if let Some(text) = self.kill_ring.current().map(str::to_owned) {
            let range = self.selection().unwrap_or(self.cursor..self.cursor);
            let start = range.start;
            let out = doc.replace_range(range, &text, self.cursor);
            self.cursor = out.new_cursor;
            self.clear_selection();
            self.last_yank_range = Some((start..out.new_cursor, text));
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
            let start = prev_range.start;
            let out = doc.replace_range(prev_range, &text, self.cursor);
            self.cursor = out.new_cursor;
            self.last_yank_range = Some((start..out.new_cursor, text));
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
            let start = range.start;
            let out = doc.replace_range(range, &text, self.cursor);
            self.cursor = out.new_cursor;
            self.clear_selection();
            self.last_yank_range = Some((start..out.new_cursor, text));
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
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let target_is_word = text[pivot..].chars().next().is_some_and(is_word);

    let mut start = pivot;
    while start > 0 {
        let p = prev_char_boundary(text, start);
        let ch = text[p..start].chars().next().unwrap_or(' ');
        if is_word(ch) == target_is_word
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
        if is_word(ch) == target_is_word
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
    loop {
        let rope = doc.block_rope(cur.block);
        let total = rope.len_chars();
        let mut ch = rope.byte_to_char(cur.offset.min(rope.len_bytes()));
        while ch < total && !rope.char(ch).is_alphanumeric() {
            ch += 1;
        }
        while ch < total && rope.char(ch).is_alphanumeric() {
            moved_word = true;
            ch += 1;
        }
        if moved_word || cur.block + 1 >= doc.block_count() {
            return DocPos::new(cur.block, rope.char_to_byte(ch));
        }
        cur = DocPos::new(cur.block + 1, 0);
    }
}

pub fn step_word_backward(doc: &DocumentBuffer, pos: DocPos) -> DocPos {
    let mut cur = doc.clamp_pos(pos);
    let mut moved_word = false;
    loop {
        let rope = doc.block_rope(cur.block);
        let mut ch = rope.byte_to_char(cur.offset.min(rope.len_bytes()));
        while ch > 0 && !rope.char(ch - 1).is_alphanumeric() {
            ch -= 1;
        }
        while ch > 0 && rope.char(ch - 1).is_alphanumeric() {
            moved_word = true;
            ch -= 1;
        }
        if moved_word || cur.block == 0 {
            return DocPos::new(cur.block, rope.char_to_byte(ch));
        }
        let prev = cur.block - 1;
        cur = DocPos::new(prev, doc.block_text_len(prev));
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
    let lower = sub.to_lowercase();
    let rel = if reverse {
        lower.rfind(needle_lower)
    } else {
        lower.find(needle_lower)
    }?;
    let s = floor_char_boundary(text, range.start + rel);
    let e = floor_char_boundary(text, (s + needle_lower.len()).min(text.len()));
    Some(s..e)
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
