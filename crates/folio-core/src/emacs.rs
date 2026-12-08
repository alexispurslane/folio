//! Pure Emacs keybinding dispatcher, kill ring, transient mark, incremental search,
//! and optional CUA preset.
//!
//! # Invariants (`EditorSession::check_invariants`)
//!
//! - `cursor <= doc.len_bytes()` and `cursor` lies on a UTF-8 char boundary.
//! - If `mark` is `Some(m)`, `m <= doc.len_bytes()` and `m` lies on a UTF-8 char boundary.
//! - If `last_yank_range` is `Some(r)`, `r.start <= r.end <= doc.len_bytes()` on char boundaries.

use crate::DocumentBuffer;
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use ropey::Rope;
use std::borrow::Cow;
use std::collections::VecDeque;
use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Modifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
}

impl Modifiers {
    pub const NONE: Self = Self {
        ctrl: false,
        alt: false,
        shift: false,
        meta: false,
    };
    pub const CTRL: Self = Self {
        ctrl: true,
        alt: false,
        shift: false,
        meta: false,
    };
    pub const ALT: Self = Self {
        ctrl: false,
        alt: true,
        shift: false,
        meta: false,
    };
    pub const SHIFT: Self = Self {
        ctrl: false,
        alt: false,
        shift: true,
        meta: false,
    };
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeymapMode {
    Emacs,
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
    OpenFile,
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
        if m.ctrl && !m.alt && !m.meta {
            match stroke.key {
                Key::Space => return KeyOutcome::Command(EditorCommand::SetMark),
                Key::Char(c) => match c.to_ascii_lowercase() {
                    'f' => return KeyOutcome::Command(EditorCommand::ForwardChar),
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
                Key::ArrowLeft => return KeyOutcome::Command(EditorCommand::BackwardWord),
                Key::ArrowRight => return KeyOutcome::Command(EditorCommand::ForwardWord),
                _ => return KeyOutcome::Unhandled,
            }
        }

        if m.alt && !m.ctrl && !m.meta {
            match stroke.key {
                Key::Backspace => return KeyOutcome::Command(EditorCommand::KillBackwardWord),
                Key::Char(c) => match c.to_ascii_lowercase() {
                    'f' => return KeyOutcome::Command(EditorCommand::ForwardWord),
                    'b' => return KeyOutcome::Command(EditorCommand::BackwardWord),
                    'd' => return KeyOutcome::Command(EditorCommand::KillForwardWord),
                    'w' => return KeyOutcome::Command(EditorCommand::CopyRegion),
                    'y' => return KeyOutcome::Command(EditorCommand::YankPop),
                    'v' => return KeyOutcome::Command(EditorCommand::PageUp),
                    '<' => return KeyOutcome::Command(EditorCommand::BufferStart),
                    '>' => return KeyOutcome::Command(EditorCommand::BufferEnd),
                    _ => return KeyOutcome::Unhandled,
                },
                _ => return KeyOutcome::Unhandled,
            }
        }

        dispatch_common_unmodified(stroke)
    }
}

fn dispatch_after_prefix(prefix: KeyPrefix, stroke: KeyStroke) -> KeyOutcome {
    if stroke.mods.ctrl && matches!(stroke.key, Key::Char('g' | 'G')) {
        return KeyOutcome::Command(EditorCommand::KeyboardQuit);
    }
    if matches!(stroke.key, Key::Escape) {
        return KeyOutcome::Command(EditorCommand::KeyboardQuit);
    }

    match prefix {
        KeyPrefix::CtrlX => {
            if stroke.mods.ctrl {
                match stroke.key {
                    Key::Char('s' | 'S') => KeyOutcome::Command(EditorCommand::SaveFile),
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

fn dispatch_cua(stroke: KeyStroke) -> KeyOutcome {
    let primary = stroke.mods.ctrl || stroke.mods.meta;
    if primary && !stroke.mods.alt {
        match stroke.key {
            Key::Char(c) => match c.to_ascii_lowercase() {
                's' => return KeyOutcome::Command(EditorCommand::SaveFile),
                'o' => return KeyOutcome::Command(EditorCommand::OpenFile),
                'z' if stroke.mods.shift => return KeyOutcome::Command(EditorCommand::Redo),
                'z' => return KeyOutcome::Command(EditorCommand::Undo),
                'y' => return KeyOutcome::Command(EditorCommand::Redo),
                'c' => return KeyOutcome::Command(EditorCommand::CopyRegion),
                'x' => return KeyOutcome::Command(EditorCommand::KillRegion),
                'v' => return KeyOutcome::Command(EditorCommand::Yank),
                'a' => return KeyOutcome::Command(EditorCommand::MarkWholeBuffer),
                'f' => return KeyOutcome::Command(EditorCommand::ISearchForward),
                'w' => return KeyOutcome::Command(EditorCommand::CloseTab),
                _ => return KeyOutcome::Unhandled,
            },
            Key::ArrowLeft => return KeyOutcome::Command(EditorCommand::BackwardWord),
            Key::ArrowRight => return KeyOutcome::Command(EditorCommand::ForwardWord),
            Key::Home => return KeyOutcome::Command(EditorCommand::BufferStart),
            Key::End => return KeyOutcome::Command(EditorCommand::BufferEnd),
            _ => return KeyOutcome::Unhandled,
        }
    }
    dispatch_common_unmodified(stroke)
}

fn dispatch_common_unmodified(stroke: KeyStroke) -> KeyOutcome {
    if stroke.mods.ctrl || stroke.mods.alt || stroke.mods.meta {
        return KeyOutcome::Unhandled;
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

    /// Rotates the active yank pointer forward (`steps > 0`) or backward (`steps < 0`).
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

    /// Pops and returns the entry at the current yank pointer (or front).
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

    /// Promotes `index` to the front of the kill ring and resets the yank pointer to `0`.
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

    /// Fuzzy-searches the kill ring using `nucleo-matcher` (consult-yank-pop style).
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
    pub origin_cursor: usize,
    pub matched_range: Option<Range<usize>>,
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
    pub cursor: usize,
    pub mark: Option<usize>,
    pub kill_ring: KillRing,
    pub isearch: Option<ISearchState>,
    last_was_kill: bool,
    last_yank_range: Option<Range<usize>>,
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
            cursor: 0,
            mark: None,
            kill_ring: KillRing::new(64),
            isearch: None,
            last_was_kill: false,
            last_yank_range: None,
            preferred_column: None,
        }
    }

    pub fn selection(&self) -> Option<Range<usize>> {
        let m = self.mark?;
        if m == self.cursor {
            None
        } else if m < self.cursor {
            Some(m..self.cursor)
        } else {
            Some(self.cursor..m)
        }
    }

    /// Inserts UTF-8 text at the cursor, replacing any active selection.
    pub fn insert_text(&mut self, doc: &mut DocumentBuffer, text: &str) {
        self.isearch = None;
        self.last_was_kill = false;
        self.last_yank_range = None;
        self.preferred_column = None;

        let range = self.selection().unwrap_or(self.cursor..self.cursor);
        let outcome = doc.replace_range(range, text, self.cursor);
        self.cursor = outcome.new_cursor;
        self.mark = None;
    }

    /// Executes an `EditorCommand` against `doc`, returning clipboard or workspace effects.
    pub fn execute(&mut self, doc: &mut DocumentBuffer, cmd: EditorCommand) -> CommandEffect {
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

        let is_undo_cmd = matches!(cmd, EditorCommand::Undo | EditorCommand::Redo);
        if !is_undo_cmd {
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

        match cmd {
            EditorCommand::ForwardChar => {
                self.cursor = step_char_forward(doc.rope(), self.cursor);
                CommandEffect::Handled
            }
            EditorCommand::BackwardChar => {
                self.cursor = step_char_backward(doc.rope(), self.cursor);
                CommandEffect::Handled
            }
            EditorCommand::ForwardWord => {
                self.cursor = step_word_forward(doc.rope(), self.cursor);
                CommandEffect::Handled
            }
            EditorCommand::BackwardWord => {
                self.cursor = step_word_backward(doc.rope(), self.cursor);
                CommandEffect::Handled
            }
            EditorCommand::LineStart => {
                let line = doc.rope().byte_to_line(self.cursor);
                self.cursor = doc.rope().line_to_byte(line);
                CommandEffect::Handled
            }
            EditorCommand::LineEnd => {
                self.cursor = line_end_byte(doc.rope(), self.cursor);
                CommandEffect::Handled
            }
            EditorCommand::NextLine => {
                self.move_vertical(doc.rope(), 1);
                CommandEffect::Handled
            }
            EditorCommand::PreviousLine => {
                self.move_vertical(doc.rope(), -1);
                CommandEffect::Handled
            }
            EditorCommand::PageDown => {
                self.move_vertical(doc.rope(), 24);
                CommandEffect::Handled
            }
            EditorCommand::PageUp => {
                self.move_vertical(doc.rope(), -24);
                CommandEffect::Handled
            }
            EditorCommand::BufferStart => {
                self.cursor = 0;
                CommandEffect::Handled
            }
            EditorCommand::BufferEnd => {
                self.cursor = doc.len_bytes();
                CommandEffect::Handled
            }
            EditorCommand::DeleteForwardChar => {
                if let Some(sel) = self.selection() {
                    let out = doc.delete(sel);
                    self.cursor = out.new_cursor;
                    self.mark = None;
                } else {
                    let next = step_char_forward(doc.rope(), self.cursor);
                    if next > self.cursor {
                        let out = doc.delete(self.cursor..next);
                        self.cursor = out.new_cursor;
                    }
                }
                CommandEffect::Handled
            }
            EditorCommand::DeleteBackwardChar => {
                if let Some(sel) = self.selection() {
                    let out = doc.delete(sel);
                    self.cursor = out.new_cursor;
                    self.mark = None;
                } else {
                    let prev = step_char_backward(doc.rope(), self.cursor);
                    if prev < self.cursor {
                        let out = doc.delete(prev..self.cursor);
                        self.cursor = out.new_cursor;
                    }
                }
                CommandEffect::Handled
            }
            EditorCommand::KillForwardWord => {
                let end = step_word_forward(doc.rope(), self.cursor);
                if end > self.cursor {
                    let killed = doc.rope().byte_slice(self.cursor..end).to_string();
                    self.kill_ring.push(killed.clone(), prev_was_kill, false);
                    let out = doc.delete(self.cursor..end);
                    self.cursor = out.new_cursor;
                    self.mark = None;
                    return CommandEffect::CopiedToClipboard(killed);
                }
                CommandEffect::Handled
            }
            EditorCommand::KillBackwardWord => {
                let start = step_word_backward(doc.rope(), self.cursor);
                if start < self.cursor {
                    let killed = doc.rope().byte_slice(start..self.cursor).to_string();
                    self.kill_ring.push(killed.clone(), prev_was_kill, true);
                    let out = doc.delete(start..self.cursor);
                    self.cursor = out.new_cursor;
                    self.mark = None;
                    return CommandEffect::CopiedToClipboard(killed);
                }
                CommandEffect::Handled
            }
            EditorCommand::KillLine => {
                let eol = line_end_byte(doc.rope(), self.cursor);
                let end = if eol == self.cursor {
                    // At end of line, kill the trailing newline (Emacs C-k behavior).
                    step_char_forward(doc.rope(), self.cursor)
                } else {
                    eol
                };
                if end > self.cursor {
                    let killed = doc.rope().byte_slice(self.cursor..end).to_string();
                    self.kill_ring.push(killed.clone(), prev_was_kill, false);
                    let out = doc.delete(self.cursor..end);
                    self.cursor = out.new_cursor;
                    self.mark = None;
                    return CommandEffect::CopiedToClipboard(
                        self.kill_ring.current().unwrap_or(&killed).to_owned(),
                    );
                }
                CommandEffect::Handled
            }
            EditorCommand::KillRegion => {
                if let Some(sel) = self.selection() {
                    let killed = doc.rope().byte_slice(sel.clone()).to_string();
                    self.kill_ring.push(killed.clone(), false, false);
                    let out = doc.delete(sel);
                    self.cursor = out.new_cursor;
                    self.mark = None;
                    return CommandEffect::CopiedToClipboard(killed);
                }
                CommandEffect::Handled
            }
            EditorCommand::CopyRegion => {
                if let Some(sel) = self.selection() {
                    let copied = doc.rope().byte_slice(sel).to_string();
                    self.kill_ring.push(copied.clone(), false, false);
                    self.mark = None;
                    return CommandEffect::CopiedToClipboard(copied);
                }
                CommandEffect::Handled
            }
            EditorCommand::Yank => {
                self.kill_ring.reset_yank_pointer();
                if let Some(text) = self.kill_ring.current().map(str::to_owned) {
                    let range = self.selection().unwrap_or(self.cursor..self.cursor);
                    let start = range.start;
                    let out = doc.replace_range(range, &text, self.cursor);
                    self.cursor = out.new_cursor;
                    self.mark = None;
                    self.last_yank_range = Some(start..out.new_cursor);
                }
                CommandEffect::Handled
            }
            EditorCommand::YankPop => {
                if let Some(prev_range) = self.last_yank_range.clone() {
                    if let Some(text) = self.kill_ring.rotate_pop().map(str::to_owned) {
                        let start = prev_range.start;
                        let out = doc.replace_range(prev_range, &text, self.cursor);
                        self.cursor = out.new_cursor;
                        self.last_yank_range = Some(start..out.new_cursor);
                    }
                    CommandEffect::Handled
                } else {
                    // M-y outside an active yank chain opens the fuzzy kill-ring picker.
                    CommandEffect::AppAction(EditorCommand::BrowseKillRing)
                }
            }
            EditorCommand::InsertNewline => {
                self.insert_text(doc, "\n");
                CommandEffect::Handled
            }
            EditorCommand::InsertTab => {
                self.insert_text(doc, "    ");
                CommandEffect::Handled
            }
            EditorCommand::Undo => {
                if let Some(out) = doc.undo() {
                    self.cursor = out.new_cursor.min(doc.len_bytes());
                    self.mark = None;
                }
                CommandEffect::Handled
            }
            EditorCommand::Redo => {
                if let Some(out) = doc.redo() {
                    self.cursor = out.new_cursor.min(doc.len_bytes());
                    self.mark = None;
                }
                CommandEffect::Handled
            }
            EditorCommand::SetMark => {
                self.mark = Some(self.cursor);
                CommandEffect::Handled
            }
            EditorCommand::MarkWholeBuffer => {
                self.mark = Some(0);
                self.cursor = doc.len_bytes();
                CommandEffect::Handled
            }
            EditorCommand::KeyboardQuit => {
                if let Some(search) = self.isearch.take() {
                    self.cursor = search.origin_cursor.min(doc.len_bytes());
                }
                self.mark = None;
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
            self.mark = None;
            self.last_yank_range = Some(start..out.new_cursor);
        }
    }

    /// Appends a character to the active incremental search query and moves to the match.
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
            find_forward(doc.rope(), &query, search_from)
                .or_else(|| find_forward(doc.rope(), &query, 0))
        } else {
            find_backward(doc.rope(), &query, search_from)
                .or_else(|| find_backward(doc.rope(), &query, doc.len_bytes()))
        };
        if let Some(state) = &mut self.isearch {
            state.matched_range = found.clone();
        }
        if let Some(r) = found {
            self.cursor = if forward { r.end } else { r.start };
        }
    }

    /// Removes the last character from the active incremental search query.
    pub fn isearch_backspace(&mut self, doc: &DocumentBuffer) {
        let Some(ref mut state) = self.isearch else {
            return;
        };
        state.query.pop();
        if state.query.is_empty() {
            state.matched_range = None;
            self.cursor = state.origin_cursor.min(doc.len_bytes());
            return;
        }
        let origin = state.origin_cursor;
        let forward = state.forward;
        let query = state.query.clone();
        let found = if forward {
            find_forward(doc.rope(), &query, origin)
        } else {
            find_backward(doc.rope(), &query, origin)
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
                    .map_or(self.cursor, |r| step_char_forward(doc.rope(), r.start))
            } else {
                state
                    .matched_range
                    .as_ref()
                    .map_or(self.cursor, |r| r.start)
            };
            let found = if forward {
                find_forward(doc.rope(), &query, start_pos)
                    .or_else(|| find_forward(doc.rope(), &query, 0))
            } else {
                find_backward(doc.rope(), &query, start_pos)
                    .or_else(|| find_backward(doc.rope(), &query, doc.len_bytes()))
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

    fn move_vertical(&mut self, rope: &Rope, delta_lines: isize) {
        let cur_line = rope.byte_to_line(self.cursor);
        let cur_line_char_start = rope.line_to_char(cur_line);
        let cur_char = rope.byte_to_char(self.cursor);
        let col = *self
            .preferred_column
            .get_or_insert(cur_char.saturating_sub(cur_line_char_start));

        let max_line = rope.len_lines().saturating_sub(1);
        let target_line = if delta_lines < 0 {
            cur_line.saturating_sub(delta_lines.unsigned_abs())
        } else {
            (cur_line + delta_lines as usize).min(max_line)
        };

        let line_slice = rope.line(target_line);
        let mut line_chars = line_slice.len_chars();
        if line_chars > 0 && line_slice.char(line_chars - 1) == '\n' {
            line_chars -= 1;
        }
        if line_chars > 0 && line_slice.char(line_chars - 1) == '\r' {
            line_chars -= 1;
        }
        let target_char = rope.line_to_char(target_line) + col.min(line_chars);
        self.cursor = rope.char_to_byte(target_char);
    }

    /// Verifies cursor, mark, and yank-range bounds and UTF-8 char boundaries.
    pub fn check_invariants(&self, doc: &DocumentBuffer) {
        let len = doc.len_bytes();
        assert!(self.cursor <= len, "cursor {} > len {len}", self.cursor);
        assert!(
            is_char_boundary(doc.rope(), self.cursor),
            "cursor {} not on char boundary",
            self.cursor
        );
        if let Some(m) = self.mark {
            assert!(m <= len, "mark {m} > len {len}");
            assert!(
                is_char_boundary(doc.rope(), m),
                "mark {m} not on char boundary"
            );
        }
        if let Some(ref r) = self.last_yank_range {
            assert!(r.start <= r.end && r.end <= len);
            assert!(is_char_boundary(doc.rope(), r.start));
            assert!(is_char_boundary(doc.rope(), r.end));
        }
    }
}

fn is_char_boundary(rope: &Rope, byte_idx: usize) -> bool {
    if byte_idx > rope.len_bytes() {
        return false;
    }
    let ch = rope.byte_to_char(byte_idx);
    rope.char_to_byte(ch) == byte_idx
}

fn step_char_forward(rope: &Rope, byte_idx: usize) -> usize {
    if byte_idx >= rope.len_bytes() {
        return rope.len_bytes();
    }
    let ch = rope.byte_to_char(byte_idx);
    rope.char_to_byte((ch + 1).min(rope.len_chars()))
}

fn step_char_backward(rope: &Rope, byte_idx: usize) -> usize {
    if byte_idx == 0 {
        return 0;
    }
    let ch = rope.byte_to_char(byte_idx);
    rope.char_to_byte(ch.saturating_sub(1))
}

fn step_word_forward(rope: &Rope, byte_idx: usize) -> usize {
    let total = rope.len_chars();
    let mut ch = rope.byte_to_char(byte_idx.min(rope.len_bytes()));
    while ch < total && !rope.char(ch).is_alphanumeric() {
        ch += 1;
    }
    while ch < total && rope.char(ch).is_alphanumeric() {
        ch += 1;
    }
    rope.char_to_byte(ch)
}

fn step_word_backward(rope: &Rope, byte_idx: usize) -> usize {
    let mut ch = rope.byte_to_char(byte_idx.min(rope.len_bytes()));
    while ch > 0 && !rope.char(ch - 1).is_alphanumeric() {
        ch -= 1;
    }
    while ch > 0 && rope.char(ch - 1).is_alphanumeric() {
        ch -= 1;
    }
    rope.char_to_byte(ch)
}

fn line_end_byte(rope: &Rope, byte_idx: usize) -> usize {
    let line = rope.byte_to_line(byte_idx.min(rope.len_bytes()));
    let line_slice = rope.line(line);
    let mut bytes = line_slice.len_bytes();
    if bytes > 0 && line_slice.byte(bytes - 1) == b'\n' {
        bytes -= 1;
    }
    if bytes > 0 && line_slice.byte(bytes - 1) == b'\r' {
        bytes -= 1;
    }
    rope.line_to_byte(line) + bytes
}

fn find_forward(rope: &Rope, needle: &str, from_byte: usize) -> Option<Range<usize>> {
    if needle.is_empty() || from_byte > rope.len_bytes() {
        return None;
    }
    let needle_lower = needle.to_lowercase();
    let start_line = rope.byte_to_line(from_byte);
    for line_idx in start_line..rope.len_lines() {
        let line_start = rope.line_to_byte(line_idx);
        let line_text: Cow<'_, str> = Cow::from(rope.line(line_idx));
        let lower = line_text.to_lowercase();
        let search_offset = from_byte.saturating_sub(line_start);
        if search_offset <= lower.len()
            && let Some(pos) = lower[search_offset..].find(&needle_lower)
        {
            let abs_start = line_start + search_offset + pos;
            return Some(abs_start..(abs_start + needle.len()).min(rope.len_bytes()));
        }
    }
    None
}

fn find_backward(rope: &Rope, needle: &str, before_byte: usize) -> Option<Range<usize>> {
    if needle.is_empty() {
        return None;
    }
    let clamped = before_byte.min(rope.len_bytes());
    let needle_lower = needle.to_lowercase();
    let end_line = rope.byte_to_line(clamped);
    for line_idx in (0..=end_line).rev() {
        let line_start = rope.line_to_byte(line_idx);
        let line_text: Cow<'_, str> = Cow::from(rope.line(line_idx));
        let lower = line_text.to_lowercase();
        let limit = clamped.saturating_sub(line_start).min(lower.len());
        if let Some(pos) = lower[..limit].rfind(&needle_lower) {
            let abs_start = line_start + pos;
            return Some(abs_start..(abs_start + needle.len()).min(rope.len_bytes()));
        }
    }
    None
}
