//! Keystroke types, Emacs/CUA keymap modes, prefix chords, and command dispatch.

use crate::document::ScriptElementKind;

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
    ForwardBlock,
    BackwardBlock,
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
    SelectForwardBlock,
    SelectBackwardBlock,
    SelectPageDown,
    SelectPageUp,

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
    ConvertScriptKind(ScriptElementKind),
    ToggleDualDialogue,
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
    ToggleWorkbench,
    BrowseKillRing,
    OpenFindPanel,
    OpenReplacePanel,
    OpenCommandPalette,
    OpenUnicodePicker,
    /// Opens the inline link editor on the selection (or the word at the caret).
    OpenLinkEditor,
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
                    'f' if m.shift() => return KeyOutcome::Command(EditorCommand::SelectForwardChar),
                    'f' => return KeyOutcome::Command(EditorCommand::ForwardChar),
                    'h' if m.shift() => {
                        return KeyOutcome::Command(EditorCommand::OpenReplacePanel);
                    }
                    'b' if m.shift() => return KeyOutcome::Command(EditorCommand::SelectBackwardChar),
                    'b' => return KeyOutcome::Command(EditorCommand::BackwardChar),
                    'n' if m.shift() => return KeyOutcome::Command(EditorCommand::SelectNextLine),
                    'n' => return KeyOutcome::Command(EditorCommand::NextLine),
                    'p' if m.shift() => {
                        return KeyOutcome::Command(EditorCommand::SelectPreviousLine);
                    }
                    'p' => return KeyOutcome::Command(EditorCommand::PreviousLine),
                    'a' if m.shift() => return KeyOutcome::Command(EditorCommand::SelectLineStart),
                    'a' => return KeyOutcome::Command(EditorCommand::LineStart),
                    'e' if m.shift() => return KeyOutcome::Command(EditorCommand::SelectLineEnd),
                    'e' => return KeyOutcome::Command(EditorCommand::LineEnd),
                    'v' if m.shift() => return KeyOutcome::Command(EditorCommand::SelectPageDown),
                    'v' => return KeyOutcome::Command(EditorCommand::PageDown),
                    'd' if m.shift() => return KeyOutcome::Command(EditorCommand::ToggleDualDialogue),
                    'd' => return KeyOutcome::Command(EditorCommand::DeleteForwardChar),
                    'k' if m.shift() => return KeyOutcome::Command(EditorCommand::OpenLinkEditor),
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
                    'v' if m.shift() => KeyOutcome::Command(EditorCommand::SelectPageUp),
                    'v' => KeyOutcome::Command(EditorCommand::PageUp),
                    '%' => KeyOutcome::Command(EditorCommand::OpenReplacePanel),
                    'x' => KeyOutcome::Command(EditorCommand::OpenCommandPalette),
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
                    Key::Char('8') => KeyOutcome::Command(EditorCommand::OpenUnicodePicker),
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
            Key::Char('w' | 'W') => KeyOutcome::Command(EditorCommand::ToggleWorkbench),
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
        Key::ArrowUp if stroke.mods.shift() => Some(EditorCommand::SelectBackwardBlock),
        Key::ArrowDown if stroke.mods.shift() => Some(EditorCommand::SelectForwardBlock),
        Key::ArrowLeft => Some(EditorCommand::BackwardWord),
        Key::ArrowRight => Some(EditorCommand::ForwardWord),
        Key::ArrowUp => Some(EditorCommand::BackwardBlock),
        Key::ArrowDown => Some(EditorCommand::ForwardBlock),
        Key::Home => Some(EditorCommand::BufferStart),
        Key::End => Some(EditorCommand::BufferEnd),
        _ => None,
    }
}

fn dispatch_common_alt(stroke: KeyStroke) -> Option<EditorCommand> {
    match stroke.key {
        Key::Backspace => Some(EditorCommand::KillBackwardWord),
        Key::Char(c) => match c.to_ascii_lowercase() {
            'f' if stroke.mods.shift() => Some(EditorCommand::SelectForwardWord),
            'f' => Some(EditorCommand::ForwardWord),
            'b' if stroke.mods.shift() => Some(EditorCommand::SelectBackwardWord),
            'b' => Some(EditorCommand::BackwardWord),
            'd' => Some(EditorCommand::KillForwardWord),
            '<' => Some(EditorCommand::BufferStart),
            '>' => Some(EditorCommand::BufferEnd),
            '1' if !stroke.mods.shift() => {
                Some(EditorCommand::ConvertScriptKind(ScriptElementKind::SceneHeading))
            }
            '2' if !stroke.mods.shift() => {
                Some(EditorCommand::ConvertScriptKind(ScriptElementKind::Action))
            }
            '3' if !stroke.mods.shift() => {
                Some(EditorCommand::ConvertScriptKind(ScriptElementKind::Character))
            }
            '4' if !stroke.mods.shift() => Some(EditorCommand::ConvertScriptKind(
                ScriptElementKind::Parenthetical,
            )),
            '5' if !stroke.mods.shift() => {
                Some(EditorCommand::ConvertScriptKind(ScriptElementKind::Dialogue))
            }
            '6' if !stroke.mods.shift() => {
                Some(EditorCommand::ConvertScriptKind(ScriptElementKind::Transition))
            }
            '7' if !stroke.mods.shift() => {
                Some(EditorCommand::ConvertScriptKind(ScriptElementKind::Shot))
            }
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
                'e' if stroke.mods.shift() => KeyOutcome::Command(EditorCommand::SelectLineEnd),
                'e' => KeyOutcome::Command(EditorCommand::LineEnd),
                'f' if stroke.mods.shift() => KeyOutcome::Command(EditorCommand::OpenFindPanel),
                'f' => KeyOutcome::Command(EditorCommand::ForwardChar),
                'h' => KeyOutcome::Command(EditorCommand::OpenReplacePanel),
                // Emacs shift-select motions, only on chords that no CUA shortcut claims
                // (Ctrl+Shift+F/P/A/B stay Find, Command Palette, Select All and Workbench).
                'b' => KeyOutcome::Command(EditorCommand::BackwardChar),
                'n' if stroke.mods.shift() => KeyOutcome::Command(EditorCommand::SelectNextLine),
                'n' => KeyOutcome::Command(EditorCommand::NextLine),
                'p' if stroke.mods.shift() => {
                    KeyOutcome::Command(EditorCommand::OpenCommandPalette)
                }
                'p' => KeyOutcome::Command(EditorCommand::PreviousLine),
                'k' if stroke.mods.shift() => KeyOutcome::Command(EditorCommand::OpenLinkEditor),
                'k' => KeyOutcome::Command(EditorCommand::KillLine),
                'd' if stroke.mods.shift() => KeyOutcome::Command(EditorCommand::ToggleDualDialogue),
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
            Key::PageUp => return KeyOutcome::Command(EditorCommand::SelectPageUp),
            Key::PageDown => return KeyOutcome::Command(EditorCommand::SelectPageDown),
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
