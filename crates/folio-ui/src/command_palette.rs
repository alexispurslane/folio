//! Pure Spotlight-style Command Palette catalog, fuzzy + frecency ranking, availability rules,
//! and direct Iced `Message` dispatch mapping.

use crate::app::{Message, SettingsTab, ThemeChoice};
use crate::doc_widget::DocumentSignal;
use crate::theme::PaperTheme;
use crate::workspace::PaneId;
use folio_core::{BlockType, EditorCommand, KeymapMode};
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use std::collections::BTreeMap;

/// Maximum number of ranked command rows displayed simultaneously in the Spotlight list.
pub const PALETTE_MAX_RESULTS: usize = 5;

/// Persisted frecency statistics for one Command Palette entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct PaletteUsageEntry {
    pub count: u32,
    pub last_used_secs: u64,
}

/// Global hotkey trigger that opens or toggles the Command Palette according to active keymap mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaletteHotkey {
    /// `Ctrl+Shift+P` (or `Cmd+Shift+P` on macOS): active in CUA mode.
    CtrlShiftP,
    /// `Alt+X` (`M-x`): active in Emacs mode.
    AltX,
}

/// Keyboard navigation event intercepted while the Command Palette is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaletteNavKey {
    Up,
    Down,
    Cancel,
}

/// Sidebar panel destination targeted by a smart-toggle Command Palette command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PanelTarget {
    Outline,
    Search,
    Replace,
    Spelling,
    Citations,
    Library,
    Bookmarks,
    History,
}

/// Iced sub-message routed to the Command Palette owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaletteMessage {
    Open,
    Close,
    Hotkey(PaletteHotkey),
    QueryChanged(String),
    Nav(PaletteNavKey),
    Submit,
    Execute(PaletteCommandId),
    TogglePanel(PanelTarget),
    RunEditorCommand(EditorCommand),
    SelectCurrentBlock,
}

/// Exhaustive catalog identifier for every UI action drivable from the Command Palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PaletteCommandId {
    // Sidebar smart toggles
    ToggleOutline,
    ToggleSearch,
    ToggleReplace,
    ToggleSpelling,
    ToggleCitations,
    ToggleLibrary,
    ToggleBookmarks,
    ToggleHistory,

    // Editing & selection
    Cut,
    Copy,
    Paste,
    BrowseKillRing,
    SelectAll,
    Undo,
    Redo,
    DeleteWordForward,
    DeleteWordBackward,
    DeleteToLineEnd,
    DeleteCharForward,
    DeleteCharBackward,
    MoveBufferStart,
    MoveBufferEnd,
    ISearchForward,
    ISearchBackward,
    InsertCitation,

    // Block operations
    SelectBlock,
    DeleteBlock,
    DuplicateBlock,
    TurnIntoText,
    TurnIntoHeading1,
    TurnIntoHeading2,
    TurnIntoHeading3,
    TurnIntoHeading4,
    TurnIntoHeading5,
    TurnIntoHeading6,
    TurnIntoQuote,
    TurnIntoCalloutNote,
    TurnIntoCalloutTip,
    TurnIntoCalloutImportant,
    TurnIntoCalloutWarning,
    TurnIntoCalloutCaution,
    ToggleTodoFlag,
    EditTodoNote,
    ToggleCritiqueFlag,
    EditCritiqueNote,
    TurnIntoBullet,
    TurnIntoNumbered,
    TurnIntoCode,
    TurnIntoLatex,
    InsertHorizontalRule,
    InsertImage,
    InsertVideo,
    InsertDocumentMetadata,

    // File & export
    NewTab,
    OpenFile,
    SaveFile,
    SaveFileAs,
    ExportMarkdown,
    ExportBibtex,
    ExportCslJson,
    ExportHayagrivaYaml,
    ExportHtml,
    ClearRecentFiles,

    // Workspace & split panes
    SplitPaneRight,
    SplitPaneBelow,
    ClosePane,
    KeepOnlyPane,
    FocusNextPane,
    NextTab,
    CloseTab,

    // Settings, view & sync
    OpenSettings,
    SettingsTypography,
    SettingsWriting,
    SettingsAuthor,
    SettingsCitations,
    SettingsFirefoxSync,
    ThemePaperLight,
    ThemeWarmSepia,
    ThemeDarkInk,
    CycleFocusDimming,
    ToggleTypewriterScroll,
    ToggleStatusBar,
    ToggleSpellcheck,
    IncreaseFontSize,
    DecreaseFontSize,
    SyncBookmarksNow,
}

/// Static display, search, shortcut, and UI destination metadata for one palette command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaletteCommandSpec {
    pub id: PaletteCommandId,
    pub key: &'static str,
    pub label: &'static str,
    pub keywords: &'static str,
    pub ui_path: Option<&'static str>,
    pub cua_shortcut: Option<&'static str>,
    pub emacs_shortcut: Option<&'static str>,
    pub default_rank: u16,
}

impl PaletteCommandSpec {
    pub fn shortcut_for(&self, mode: KeymapMode) -> Option<&'static str> {
        match mode {
            KeymapMode::Cua => self.cua_shortcut,
            KeymapMode::Emacs => self.emacs_shortcut,
        }
    }
}

/// Complete ordered Command Palette catalog shared by fuzzy search, frecency persistence, and UI.
pub const PALETTE_COMMANDS: &[PaletteCommandSpec] = &[
    // --- Sidebar smart toggles ---
    PaletteCommandSpec {
        id: PaletteCommandId::ToggleSearch,
        key: "panel.search",
        label: "Search",
        keywords: "find regex panel sidebar",
        ui_path: Some("Document > Search"),
        cua_shortcut: Some("Ctrl+Shift+F"),
        emacs_shortcut: Some("Ctrl+Shift+F"),
        default_rank: 1,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::ToggleReplace,
        key: "panel.replace",
        label: "Replace",
        keywords: "find substitute regex panel sidebar",
        ui_path: Some("Document > Search > Replace"),
        cua_shortcut: Some("Ctrl+H"),
        emacs_shortcut: Some("M-%"),
        default_rank: 2,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::ToggleOutline,
        key: "panel.outline",
        label: "Outline (Document Map)",
        keywords: "headings map toc navigation sidebar",
        ui_path: Some("Document > Map"),
        cua_shortcut: None,
        emacs_shortcut: Some("C-c o"),
        default_rank: 3,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::ToggleSpelling,
        key: "panel.spelling",
        label: "Spelling",
        keywords: "spellcheck typos dictionary proofread sidebar",
        ui_path: Some("Document > Spelling"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 4,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::ToggleHistory,
        key: "panel.history",
        label: "Library: History",
        keywords: "firefox browser history sources research",
        ui_path: Some("Sources > Library > History"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 5,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::ToggleCitations,
        key: "panel.citations",
        label: "Document Citations",
        keywords: "bibliography references mla chicago sources",
        ui_path: Some("Sources > Citations"),
        cua_shortcut: None,
        emacs_shortcut: Some("C-c c"),
        default_rank: 6,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::ToggleLibrary,
        key: "panel.library",
        label: "Library (All Sources)",
        keywords: "sources references bookmarks history zotero",
        ui_path: Some("Sources > Library"),
        cua_shortcut: None,
        emacs_shortcut: Some("C-c b"),
        default_rank: 7,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::ToggleBookmarks,
        key: "panel.bookmarks",
        label: "Library: Bookmarks",
        keywords: "firefox zen bookmarks starred sources",
        ui_path: Some("Sources > Library > Bookmarks"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 8,
    },
    // --- Editing & selection ---
    PaletteCommandSpec {
        id: PaletteCommandId::Cut,
        key: "edit.cut",
        label: "Cut",
        keywords: "kill region clipboard selection",
        ui_path: None,
        cua_shortcut: Some("Ctrl+X"),
        emacs_shortcut: Some("C-w"),
        default_rank: 20,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::Copy,
        key: "edit.copy",
        label: "Copy",
        keywords: "copy region clipboard selection",
        ui_path: None,
        cua_shortcut: Some("Ctrl+C"),
        emacs_shortcut: Some("M-w"),
        default_rank: 21,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::Paste,
        key: "edit.paste",
        label: "Paste",
        keywords: "yank clipboard insert",
        ui_path: None,
        cua_shortcut: Some("Ctrl+V"),
        emacs_shortcut: Some("C-y"),
        default_rank: 22,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::BrowseKillRing,
        key: "edit.kill_ring",
        label: "Paste from Kill Ring…",
        keywords: "yank pop clipboard history emacs",
        ui_path: None,
        cua_shortcut: None,
        emacs_shortcut: Some("C-c y"),
        default_rank: 23,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::SelectAll,
        key: "edit.select_all",
        label: "Select All",
        keywords: "mark whole buffer document",
        ui_path: None,
        cua_shortcut: Some("Ctrl+Shift+A"),
        emacs_shortcut: Some("C-x h"),
        default_rank: 24,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::Undo,
        key: "edit.undo",
        label: "Undo",
        keywords: "revert edit history",
        ui_path: None,
        cua_shortcut: Some("Ctrl+Z"),
        emacs_shortcut: Some("C-/"),
        default_rank: 25,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::Redo,
        key: "edit.redo",
        label: "Redo",
        keywords: "reapply edit history",
        ui_path: None,
        cua_shortcut: Some("Ctrl+Y"),
        emacs_shortcut: Some("C-g C-/"),
        default_rank: 26,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::DeleteWordForward,
        key: "edit.delete_word_forward",
        label: "Delete Word Forward",
        keywords: "kill fword forward word erase",
        ui_path: None,
        cua_shortcut: Some("Alt+D"),
        emacs_shortcut: Some("M-d"),
        default_rank: 27,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::DeleteWordBackward,
        key: "edit.delete_word_backward",
        label: "Delete Word Backward",
        keywords: "kill bword backward word erase",
        ui_path: None,
        cua_shortcut: Some("Ctrl+Backspace"),
        emacs_shortcut: Some("M-Backspace"),
        default_rank: 28,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::DeleteToLineEnd,
        key: "edit.delete_to_line_end",
        label: "Delete to End of Line",
        keywords: "kill line rest of line erase",
        ui_path: None,
        cua_shortcut: Some("Ctrl+K"),
        emacs_shortcut: Some("C-k"),
        default_rank: 29,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::DeleteCharForward,
        key: "edit.delete_char_forward",
        label: "Delete Character Forward",
        keywords: "delete char erase right",
        ui_path: None,
        cua_shortcut: Some("Delete"),
        emacs_shortcut: Some("C-d"),
        default_rank: 30,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::DeleteCharBackward,
        key: "edit.delete_char_backward",
        label: "Delete Character Backward",
        keywords: "backspace char erase left",
        ui_path: None,
        cua_shortcut: Some("Backspace"),
        emacs_shortcut: Some("Backspace"),
        default_rank: 31,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::MoveBufferStart,
        key: "edit.buffer_start",
        label: "Jump to Start of Document",
        keywords: "top beginning buffer home",
        ui_path: None,
        cua_shortcut: Some("Ctrl+Home"),
        emacs_shortcut: Some("M-<"),
        default_rank: 32,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::MoveBufferEnd,
        key: "edit.buffer_end",
        label: "Jump to End of Document",
        keywords: "bottom end buffer",
        ui_path: None,
        cua_shortcut: Some("Ctrl+End"),
        emacs_shortcut: Some("M->"),
        default_rank: 33,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::ISearchForward,
        key: "edit.isearch_forward",
        label: "Incremental Search Forward",
        keywords: "isearch find inline",
        ui_path: None,
        cua_shortcut: None,
        emacs_shortcut: Some("C-s"),
        default_rank: 34,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::ISearchBackward,
        key: "edit.isearch_backward",
        label: "Incremental Search Backward",
        keywords: "isearch reverse find inline",
        ui_path: None,
        cua_shortcut: None,
        emacs_shortcut: Some("C-r"),
        default_rank: 35,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::InsertCitation,
        key: "edit.insert_citation",
        label: "Insert Citation…",
        keywords: "cite reference autocomplete bookmark",
        ui_path: Some("Sources > Citations"),
        cua_shortcut: Some("[@"),
        emacs_shortcut: Some("[@"),
        default_rank: 36,
    },
    // --- Block operations ---
    PaletteCommandSpec {
        id: PaletteCommandId::SelectBlock,
        key: "block.select",
        label: "Select Current Block",
        keywords: "highlight paragraph block selection",
        ui_path: Some("Block Menu"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 40,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::DeleteBlock,
        key: "block.delete",
        label: "Delete Current Block",
        keywords: "remove paragraph block erase",
        ui_path: Some("Block Menu > Delete"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 41,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::DuplicateBlock,
        key: "block.duplicate",
        label: "Duplicate Current Block",
        keywords: "clone copy paragraph block",
        ui_path: Some("Block Menu > Duplicate"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 42,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::TurnIntoText,
        key: "block.turn_text",
        label: "Turn Block Into Paragraph",
        keywords: "convert text body prose normal",
        ui_path: Some("Block Menu > Turn into"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 43,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::TurnIntoHeading1,
        key: "block.turn_h1",
        label: "Turn Block Into Heading 1",
        keywords: "convert h1 title header",
        ui_path: Some("Block Menu > Turn into"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 44,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::TurnIntoHeading2,
        key: "block.turn_h2",
        label: "Turn Block Into Heading 2",
        keywords: "convert h2 section header",
        ui_path: Some("Block Menu > Turn into"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 45,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::TurnIntoHeading3,
        key: "block.turn_h3",
        label: "Turn Block Into Heading 3",
        keywords: "convert h3 subsection header",
        ui_path: Some("Block Menu > Turn into"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 46,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::TurnIntoHeading4,
        key: "block.turn_h4",
        label: "Turn Block Into Heading 4",
        keywords: "convert h4 header",
        ui_path: Some("Block Menu > Turn into"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 47,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::TurnIntoHeading5,
        key: "block.turn_h5",
        label: "Turn Block Into Heading 5",
        keywords: "convert h5 header",
        ui_path: Some("Block Menu > Turn into"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 48,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::TurnIntoHeading6,
        key: "block.turn_h6",
        label: "Turn Block Into Heading 6",
        keywords: "convert h6 header",
        ui_path: Some("Block Menu > Turn into"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 49,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::TurnIntoQuote,
        key: "block.turn_quote",
        label: "Turn Block Into Blockquote",
        keywords: "convert quote blockquote",
        ui_path: Some("Block Menu > Turn into"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 50,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::TurnIntoCalloutNote,
        key: "block.turn_callout_note",
        label: "Turn Block Into Note Callout",
        keywords: "convert gfm callout admonition alert note info [!note]",
        ui_path: Some("Block Menu > Turn into"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 50,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::TurnIntoCalloutTip,
        key: "block.turn_callout_tip",
        label: "Turn Block Into Tip Callout",
        keywords: "convert gfm callout admonition alert tip hint [!tip]",
        ui_path: Some("Block Menu > Turn into"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 50,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::TurnIntoCalloutImportant,
        key: "block.turn_callout_important",
        label: "Turn Block Into Important Callout",
        keywords: "convert gfm callout admonition alert important [!important]",
        ui_path: Some("Block Menu > Turn into"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 50,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::TurnIntoCalloutWarning,
        key: "block.turn_callout_warning",
        label: "Turn Block Into Warning Callout",
        keywords: "convert gfm callout admonition alert warning [!warning]",
        ui_path: Some("Block Menu > Turn into"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 50,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::TurnIntoCalloutCaution,
        key: "block.turn_callout_caution",
        label: "Turn Block Into Caution Callout",
        keywords: "convert gfm callout admonition alert caution danger [!caution]",
        ui_path: Some("Block Menu > Turn into"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 50,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::ToggleTodoFlag,
        key: "block.toggle_todo_flag",
        label: "Toggle Todo Flag on Block",
        keywords: "todo flag mark review draft amber missing",
        ui_path: Some("Block Menu > Flag Todo"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 50,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::EditTodoNote,
        key: "block.edit_todo_note",
        label: "Add / Edit Todo Margin Note",
        keywords: "todo comment note margin annotation flag",
        ui_path: Some("Block Menu > Add Todo note"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 50,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::ToggleCritiqueFlag,
        key: "block.toggle_critique_flag",
        label: "Toggle Critique Flag on Block",
        keywords: "critique flag mark review feedback comment editorial",
        ui_path: Some("Block Menu > Flag Critique"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 50,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::EditCritiqueNote,
        key: "block.edit_critique_note",
        label: "Add / View Critique Comment Chain",
        keywords: "critique comment chain thread reply note margin review",
        ui_path: Some("Block Menu > Add Critique note"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 50,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::TurnIntoBullet,
        key: "block.turn_bullet",
        label: "Turn Block Into Bullet List",
        keywords: "convert unordered list item",
        ui_path: Some("Block Menu > Turn into"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 51,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::TurnIntoNumbered,
        key: "block.turn_numbered",
        label: "Turn Block Into Numbered List",
        keywords: "convert ordered list item",
        ui_path: Some("Block Menu > Turn into"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 52,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::TurnIntoCode,
        key: "block.turn_code",
        label: "Turn Block Into Code Block",
        keywords: "convert fenced source monospace",
        ui_path: Some("Block Menu > Turn into"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 53,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::TurnIntoLatex,
        key: "block.turn_latex",
        label: "Turn Block Into Math Equation",
        keywords: "convert latex formula display math",
        ui_path: Some("Block Menu > Turn into"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 54,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::InsertHorizontalRule,
        key: "block.insert_hr",
        label: "Insert Horizontal Rule",
        keywords: "divider separator line break",
        ui_path: Some("Insert Block"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 55,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::InsertImage,
        key: "block.insert_image",
        label: "Insert Image…",
        keywords: "picture figure photo media",
        ui_path: Some("Insert Block"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 56,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::InsertVideo,
        key: "block.insert_video",
        label: "Insert Video…",
        keywords: "video movie clip mp4 webm player media film",
        ui_path: Some("Insert Block"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 57,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::InsertDocumentMetadata,
        key: "block.insert_metadata",
        label: "Insert Document Metadata",
        keywords: "frontmatter yaml metadata title author abstract keywords orcid date header",
        ui_path: Some("Insert Block"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 58,
    },
    // --- File & export ---
    PaletteCommandSpec {
        id: PaletteCommandId::NewTab,
        key: "file.new_tab",
        label: "New Tab",
        keywords: "create document blank file",
        ui_path: Some("File > New Tab"),
        cua_shortcut: Some("Ctrl+T"),
        emacs_shortcut: None,
        default_rank: 60,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::OpenFile,
        key: "file.open",
        label: "Open File…",
        keywords: "load markdown document disk",
        ui_path: Some("File > Open…"),
        cua_shortcut: Some("Ctrl+O"),
        emacs_shortcut: Some("C-x C-f"),
        default_rank: 61,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::SaveFile,
        key: "file.save",
        label: "Save",
        keywords: "write document disk",
        ui_path: Some("File > Save"),
        cua_shortcut: Some("Ctrl+S"),
        emacs_shortcut: Some("C-x C-s"),
        default_rank: 62,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::SaveFileAs,
        key: "file.save_as",
        label: "Save As…",
        keywords: "write copy rename document",
        ui_path: Some("File > Save As…"),
        cua_shortcut: Some("Ctrl+Shift+S"),
        emacs_shortcut: Some("C-x C-w"),
        default_rank: 63,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::ExportMarkdown,
        key: "file.export_md",
        label: "Export as Markdown (.md)",
        keywords: "export save md document",
        ui_path: Some("File > Export As > Markdown"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 64,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::ExportBibtex,
        key: "file.export_bibtex",
        label: "Export as BibTeX (.bib)",
        keywords: "export bibliography citations latex bib",
        ui_path: Some("File > Export As > BibTeX"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 65,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::ExportCslJson,
        key: "file.export_csl_json",
        label: "Export as CSL-JSON (.json)",
        keywords: "export citations zotero pandoc json",
        ui_path: Some("File > Export As > CSL-JSON"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 66,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::ExportHayagrivaYaml,
        key: "file.export_hayagriva",
        label: "Export as Hayagriva YAML (.yaml)",
        keywords: "export typst citations bibliography yaml",
        ui_path: Some("File > Export As > Hayagriva YAML"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 67,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::ExportHtml,
        key: "file.export_html",
        label: "Export as HTML Essay (.html)",
        keywords: "export web page publish html",
        ui_path: Some("File > Export As > HTML Essay"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 68,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::ClearRecentFiles,
        key: "file.clear_recent",
        label: "Clear Recent Files",
        keywords: "forget history list menu",
        ui_path: Some("File > Open Recent"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 69,
    },
    // --- Workspace & split panes ---
    PaletteCommandSpec {
        id: PaletteCommandId::SplitPaneRight,
        key: "workspace.split_right",
        label: "Split Pane Right",
        keywords: "vertical split side by side window",
        ui_path: None,
        cua_shortcut: None,
        emacs_shortcut: Some("C-x 3"),
        default_rank: 70,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::SplitPaneBelow,
        key: "workspace.split_below",
        label: "Split Pane Below",
        keywords: "horizontal split stack window",
        ui_path: None,
        cua_shortcut: None,
        emacs_shortcut: Some("C-x 2"),
        default_rank: 71,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::ClosePane,
        key: "workspace.close_pane",
        label: "Close Current Pane",
        keywords: "delete window split remove",
        ui_path: None,
        cua_shortcut: None,
        emacs_shortcut: Some("C-x 0"),
        default_rank: 72,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::KeepOnlyPane,
        key: "workspace.keep_only_pane",
        label: "Keep Only Focused Pane",
        keywords: "close other splits single pane",
        ui_path: None,
        cua_shortcut: None,
        emacs_shortcut: Some("C-x 1"),
        default_rank: 73,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::FocusNextPane,
        key: "workspace.focus_next_pane",
        label: "Focus Next Pane",
        keywords: "switch window split cycle",
        ui_path: None,
        cua_shortcut: None,
        emacs_shortcut: Some("C-x o"),
        default_rank: 74,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::NextTab,
        key: "workspace.next_tab",
        label: "Next Tab",
        keywords: "switch buffer document cycle",
        ui_path: None,
        cua_shortcut: None,
        emacs_shortcut: Some("C-x b"),
        default_rank: 75,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::CloseTab,
        key: "workspace.close_tab",
        label: "Close Tab",
        keywords: "kill buffer document",
        ui_path: None,
        cua_shortcut: Some("Ctrl+W"),
        emacs_shortcut: Some("C-x k"),
        default_rank: 76,
    },
    // --- Settings, view & sync ---
    PaletteCommandSpec {
        id: PaletteCommandId::OpenSettings,
        key: "settings.open",
        label: "Open Settings",
        keywords: "preferences config options",
        ui_path: Some("Settings"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 80,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::SettingsTypography,
        key: "settings.typography",
        label: "Typography & Theme Settings",
        keywords: "font size leading measure theme appearance ligatures hyphenation",
        ui_path: Some("Settings > Typography"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 81,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::SettingsWriting,
        key: "settings.writing",
        label: "Writing Settings",
        keywords: "focus dimming typewriter status bar keymap spellcheck",
        ui_path: Some("Settings > Writing"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 82,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::SettingsAuthor,
        key: "settings.author",
        label: "Author Settings",
        keywords: "author profile name email affiliation orcid website comment anonymous",
        ui_path: Some("Settings > Author"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 82,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::SettingsCitations,
        key: "settings.citations",
        label: "Citations Settings",
        keywords: "bibliography mla chicago placement",
        ui_path: Some("Settings > Citations"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 83,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::SettingsFirefoxSync,
        key: "settings.firefox_sync",
        label: "Firefox Sync Settings",
        keywords: "firefox account cloud bookmarks sync",
        ui_path: Some("Settings > Firefox Sync"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 84,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::ThemePaperLight,
        key: "view.theme_paper_light",
        label: "Theme: Paper Light",
        keywords: "appearance light mode white",
        ui_path: Some("Settings > Typography"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 86,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::ThemeWarmSepia,
        key: "view.theme_warm_sepia",
        label: "Theme: Warm Sepia",
        keywords: "appearance cream book warm",
        ui_path: Some("Settings > Typography"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 87,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::ThemeDarkInk,
        key: "view.theme_dark_ink",
        label: "Theme: Dark Ink",
        keywords: "appearance dark mode night",
        ui_path: Some("Settings > Typography"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 88,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::CycleFocusDimming,
        key: "view.focus_dimming",
        label: "Cycle Focus Dimming",
        keywords: "paragraph sentence focus mode dim",
        ui_path: Some("Settings > Writing"),
        cua_shortcut: None,
        emacs_shortcut: Some("C-c f"),
        default_rank: 89,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::ToggleTypewriterScroll,
        key: "view.typewriter_scroll",
        label: "Toggle Typewriter Scroll",
        keywords: "center active line writing focus",
        ui_path: Some("Settings > Writing"),
        cua_shortcut: None,
        emacs_shortcut: Some("C-c t"),
        default_rank: 90,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::ToggleStatusBar,
        key: "view.status_bar",
        label: "Toggle Bottom Status Bar",
        keywords: "writing metrics word count hud hide show",
        ui_path: Some("Settings > Writing"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 91,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::ToggleSpellcheck,
        key: "view.spellcheck",
        label: "Toggle Spellcheck",
        keywords: "spelling underlines dictionary",
        ui_path: Some("Settings > Writing"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 92,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::IncreaseFontSize,
        key: "view.font_increase",
        label: "Increase Font Size",
        keywords: "zoom larger bigger typography",
        ui_path: Some("Settings > Typography"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 93,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::DecreaseFontSize,
        key: "view.font_decrease",
        label: "Decrease Font Size",
        keywords: "zoom smaller typography",
        ui_path: Some("Settings > Typography"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 94,
    },
    PaletteCommandSpec {
        id: PaletteCommandId::SyncBookmarksNow,
        key: "sync.bookmarks_now",
        label: "Sync Firefox Bookmarks Now",
        keywords: "refresh cloud sync citations library",
        ui_path: Some("Sources > Library"),
        cua_shortcut: None,
        emacs_shortcut: None,
        default_rank: 95,
    },
];

impl PaletteCommandId {
    /// Returns the static command specification for `self`.
    pub fn spec(self) -> &'static PaletteCommandSpec {
        PALETTE_COMMANDS
            .iter()
            .find(|s| s.id == self)
            .expect("every PaletteCommandId must appear in PALETTE_COMMANDS")
    }

    /// Stable serialized key persisted in `AppSettings::command_palette_usage`.
    pub fn stable_key(self) -> &'static str {
        self.spec().key
    }
}

/// Minimal live snapshot of workspace and editor state used to evaluate availability
/// and construct the target Iced `Message` for any Command Palette command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaletteContext {
    pub focused_pane: PaneId,
    pub active_tab_idx: usize,
    pub active_block: usize,
    pub keymap_mode: KeymapMode,
    pub pane_count: usize,
    pub focused_pane_tab_count: usize,
    pub undo_depth: usize,
    pub redo_depth: usize,
    pub kill_ring_len: usize,
    pub recent_files_len: usize,
    pub metadata_block_count: usize,
    pub has_selection: bool,
    pub show_status_bar: bool,
    pub spellcheck_enabled: bool,
}

/// One ranked match returned for rendering inside the Spotlight Command Palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaletteMatch {
    pub spec: &'static PaletteCommandSpec,
    /// `None` when runnable now; `Some(reason)` when shown dimmed with a contextual explanation.
    pub unavailable_reason: Option<&'static str>,
    pub score: i64,
}

/// Evaluates whether `id` is currently executable under `ctx`.
pub fn command_unavailable_reason(
    id: PaletteCommandId,
    ctx: &PaletteContext,
) -> Option<&'static str> {
    match id {
        PaletteCommandId::Cut | PaletteCommandId::Copy if !ctx.has_selection => {
            Some("Requires text selection")
        }
        PaletteCommandId::BrowseKillRing if ctx.kill_ring_len == 0 => Some("Kill ring is empty"),
        PaletteCommandId::Undo if ctx.undo_depth == 0 => Some("Nothing to undo"),
        PaletteCommandId::Redo if ctx.redo_depth == 0 => Some("Nothing to redo"),
        PaletteCommandId::ClearRecentFiles if ctx.recent_files_len == 0 => Some("No recent files"),
        PaletteCommandId::ClosePane
        | PaletteCommandId::KeepOnlyPane
        | PaletteCommandId::FocusNextPane
            if ctx.pane_count <= 1 =>
        {
            Some("Single pane open")
        }
        PaletteCommandId::NextTab if ctx.focused_pane_tab_count <= 1 => Some("Single tab in pane"),
        PaletteCommandId::InsertDocumentMetadata if ctx.metadata_block_count > 0 => {
            Some("Document already has a metadata block")
        }
        _ => None,
    }
}

pub(crate) fn frecency_bonus(
    usage: &BTreeMap<String, PaletteUsageEntry>,
    key: &str,
    now_secs: u64,
) -> i64 {
    let Some(entry) = usage.get(key) else {
        return 0;
    };
    if entry.count == 0 {
        return 0;
    }
    let age_hours = now_secs.saturating_sub(entry.last_used_secs) as f64 / 3600.0;
    let decay = 1.0 / (1.0 + age_hours / 48.0);
    (f64::from(entry.count) * decay * 120.0).min(2400.0) as i64
}

fn score_command_query(
    spec: &PaletteCommandSpec,
    pattern: &Pattern,
    query_lower: &str,
    matcher: &mut Matcher,
    buf: &mut Vec<char>,
) -> Option<i64> {
    let label_score = pattern
        .score(Utf32Str::new(spec.label, buf), matcher)
        .map(|s| i64::from(s) * 2);
    let kw_score = pattern
        .score(Utf32Str::new(spec.keywords, buf), matcher)
        .map(i64::from);
    let path_score = spec
        .ui_path
        .and_then(|p| pattern.score(Utf32Str::new(p, buf), matcher))
        .map(i64::from);

    let best = [label_score, kw_score, path_score]
        .into_iter()
        .flatten()
        .max()?;

    // Reward exact prefix / exact label matches so e.g. "replace" puts "Replace" above longer titles.
    let label_lower = spec.label.to_ascii_lowercase();
    let prefix_bonus = if label_lower == query_lower {
        500
    } else if label_lower.starts_with(query_lower) {
        220
    } else {
        0
    };
    Some(best + prefix_bonus)
}

/// Fuzzy-searches and frecency-ranks all palette commands, returning at most `PALETTE_MAX_RESULTS`.
///
/// On an empty query, returns the top runnable commands ordered by frecency then default rank.
/// On a non-empty query, returns matching runnable commands first, followed by dimmed unavailable
/// commands so users can still inspect shortcuts and UI paths when searching for them directly.
pub fn rank_palette_commands(
    query: &str,
    ctx: &PaletteContext,
    usage: &BTreeMap<String, PaletteUsageEntry>,
    now_secs: u64,
) -> Vec<PaletteMatch> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        let mut items: Vec<PaletteMatch> = PALETTE_COMMANDS
            .iter()
            .filter_map(|spec| {
                if command_unavailable_reason(spec.id, ctx).is_some() {
                    return None;
                }
                let bonus = frecency_bonus(usage, spec.key, now_secs);
                Some(PaletteMatch {
                    spec,
                    unavailable_reason: None,
                    score: bonus,
                })
            })
            .collect();
        items.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| a.spec.default_rank.cmp(&b.spec.default_rank))
        });
        items.truncate(PALETTE_MAX_RESULTS);
        return items;
    }

    let pattern = Pattern::parse(trimmed, CaseMatching::Ignore, Normalization::Smart);
    let query_lower = trimmed.to_ascii_lowercase();
    let mut matcher = Matcher::new(Config::DEFAULT);
    let mut buf = Vec::new();

    let mut matches: Vec<PaletteMatch> = PALETTE_COMMANDS
        .iter()
        .filter_map(|spec| {
            let fuzzy = score_command_query(spec, &pattern, &query_lower, &mut matcher, &mut buf)?;
            let unavailable_reason = command_unavailable_reason(spec.id, ctx);
            // Give runnable commands frecency + a tie-breaking runnability bonus while still
            // letting exact/strong queries for an unavailable command (e.g. "cut", "undo")
            // surface dimmed inside the 5-row list instead of being buried by weak matches.
            let bonus = if unavailable_reason.is_none() {
                120 + frecency_bonus(usage, spec.key, now_secs)
            } else {
                0
            };
            Some(PaletteMatch {
                spec,
                unavailable_reason,
                score: fuzzy + bonus,
            })
        })
        .collect();

    matches.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| {
                a.unavailable_reason
                    .is_some()
                    .cmp(&b.unavailable_reason.is_some())
            })
            .then_with(|| a.spec.default_rank.cmp(&b.spec.default_rank))
    });
    matches.truncate(PALETTE_MAX_RESULTS);
    matches
}

/// Increments count and updates timestamp for `id` in `usage`.
pub fn record_palette_usage(
    usage: &mut BTreeMap<String, PaletteUsageEntry>,
    id: PaletteCommandId,
    now_secs: u64,
) {
    let entry = usage.entry(id.stable_key().to_owned()).or_default();
    entry.count = entry.count.saturating_add(1);
    entry.last_used_secs = now_secs;
}

/// Translates any palette command into the concrete Iced `Message` that drives `FolioApp`.
pub fn command_to_message(id: PaletteCommandId, ctx: &PaletteContext) -> Message {
    panel_or_edit_message(id, ctx)
        .or_else(|| block_or_file_message(id, ctx))
        .unwrap_or_else(|| workspace_or_settings_message(id, ctx))
}

fn panel_or_edit_message(id: PaletteCommandId, ctx: &PaletteContext) -> Option<Message> {
    let msg = match id {
        PaletteCommandId::ToggleOutline => {
            Message::Palette(PaletteMessage::TogglePanel(PanelTarget::Outline))
        }
        PaletteCommandId::ToggleSearch => {
            Message::Palette(PaletteMessage::TogglePanel(PanelTarget::Search))
        }
        PaletteCommandId::ToggleReplace => {
            Message::Palette(PaletteMessage::TogglePanel(PanelTarget::Replace))
        }
        PaletteCommandId::ToggleSpelling => {
            Message::Palette(PaletteMessage::TogglePanel(PanelTarget::Spelling))
        }
        PaletteCommandId::ToggleCitations => {
            Message::Palette(PaletteMessage::TogglePanel(PanelTarget::Citations))
        }
        PaletteCommandId::ToggleLibrary => {
            Message::Palette(PaletteMessage::TogglePanel(PanelTarget::Library))
        }
        PaletteCommandId::ToggleBookmarks => {
            Message::Palette(PaletteMessage::TogglePanel(PanelTarget::Bookmarks))
        }
        PaletteCommandId::ToggleHistory => {
            Message::Palette(PaletteMessage::TogglePanel(PanelTarget::History))
        }
        PaletteCommandId::Cut => Message::ContextCut,
        PaletteCommandId::Copy => Message::ContextCopy,
        PaletteCommandId::Paste => Message::ContextPaste,
        PaletteCommandId::BrowseKillRing => Message::Document(DocumentSignal::AppCommand {
            pane_id: ctx.focused_pane.0,
            command: EditorCommand::BrowseKillRing,
        }),
        PaletteCommandId::SelectAll => Message::ContextSelectAll,
        PaletteCommandId::Undo => Message::ContextUndo,
        PaletteCommandId::Redo => Message::ContextRedo,
        PaletteCommandId::DeleteWordForward => Message::Palette(PaletteMessage::RunEditorCommand(
            EditorCommand::KillForwardWord,
        )),
        PaletteCommandId::DeleteWordBackward => Message::Palette(PaletteMessage::RunEditorCommand(
            EditorCommand::KillBackwardWord,
        )),
        PaletteCommandId::DeleteToLineEnd => {
            Message::Palette(PaletteMessage::RunEditorCommand(EditorCommand::KillLine))
        }
        PaletteCommandId::DeleteCharForward => Message::Palette(PaletteMessage::RunEditorCommand(
            EditorCommand::DeleteForwardChar,
        )),
        PaletteCommandId::DeleteCharBackward => Message::Palette(PaletteMessage::RunEditorCommand(
            EditorCommand::DeleteBackwardChar,
        )),
        PaletteCommandId::MoveBufferStart => {
            Message::Palette(PaletteMessage::RunEditorCommand(EditorCommand::BufferStart))
        }
        PaletteCommandId::MoveBufferEnd => {
            Message::Palette(PaletteMessage::RunEditorCommand(EditorCommand::BufferEnd))
        }
        PaletteCommandId::ISearchForward => Message::Palette(PaletteMessage::RunEditorCommand(
            EditorCommand::ISearchForward,
        )),
        PaletteCommandId::ISearchBackward => Message::Palette(PaletteMessage::RunEditorCommand(
            EditorCommand::ISearchBackward,
        )),
        PaletteCommandId::InsertCitation => Message::ContextInsertCitation,
        _ => return None,
    };
    Some(msg)
}

fn block_or_file_message(id: PaletteCommandId, ctx: &PaletteContext) -> Option<Message> {
    let p = ctx.focused_pane;
    let b = ctx.active_block;
    let msg = match id {
        PaletteCommandId::SelectBlock => Message::Palette(PaletteMessage::SelectCurrentBlock),
        PaletteCommandId::DeleteBlock => Message::BlockMenuDelete(p, b),
        PaletteCommandId::DuplicateBlock => Message::BlockMenuDuplicate(p, b),
        PaletteCommandId::TurnIntoText => Message::BlockMenuConvert(p, b, BlockType::Text),
        PaletteCommandId::TurnIntoHeading1 => Message::BlockMenuConvert(p, b, BlockType::Heading1),
        PaletteCommandId::TurnIntoHeading2 => Message::BlockMenuConvert(p, b, BlockType::Heading2),
        PaletteCommandId::TurnIntoHeading3 => Message::BlockMenuConvert(p, b, BlockType::Heading3),
        PaletteCommandId::TurnIntoHeading4 => Message::BlockMenuConvert(p, b, BlockType::Heading4),
        PaletteCommandId::TurnIntoHeading5 => Message::BlockMenuConvert(p, b, BlockType::Heading5),
        PaletteCommandId::TurnIntoHeading6 => Message::BlockMenuConvert(p, b, BlockType::Heading6),
        PaletteCommandId::TurnIntoQuote => Message::BlockMenuConvert(p, b, BlockType::Quote),
        PaletteCommandId::TurnIntoCalloutNote => {
            Message::BlockMenuConvert(p, b, BlockType::CalloutNote)
        }
        PaletteCommandId::TurnIntoCalloutTip => {
            Message::BlockMenuConvert(p, b, BlockType::CalloutTip)
        }
        PaletteCommandId::TurnIntoCalloutImportant => {
            Message::BlockMenuConvert(p, b, BlockType::CalloutImportant)
        }
        PaletteCommandId::TurnIntoCalloutWarning => {
            Message::BlockMenuConvert(p, b, BlockType::CalloutWarning)
        }
        PaletteCommandId::TurnIntoCalloutCaution => {
            Message::BlockMenuConvert(p, b, BlockType::CalloutCaution)
        }
        PaletteCommandId::ToggleTodoFlag => {
            Message::BlockFlag(crate::app::BlockFlagAction::ToggleFlag {
                pane_id: p,
                block_idx: b,
                flag: folio_core::BlockFlags::TODO,
            })
        }
        PaletteCommandId::EditTodoNote => {
            Message::BlockFlag(crate::app::BlockFlagAction::OpenCommentEditor {
                pane_id: p,
                block_idx: b,
                comment_idx: None,
                default_flags: folio_core::BlockFlags::TODO,
            })
        }
        PaletteCommandId::ToggleCritiqueFlag => {
            Message::BlockFlag(crate::app::BlockFlagAction::ToggleFlag {
                pane_id: p,
                block_idx: b,
                flag: folio_core::BlockFlags::CRITIQUE,
            })
        }
        PaletteCommandId::EditCritiqueNote => {
            Message::BlockFlag(crate::app::BlockFlagAction::OpenCommentEditor {
                pane_id: p,
                block_idx: b,
                comment_idx: None,
                default_flags: folio_core::BlockFlags::CRITIQUE,
            })
        }
        PaletteCommandId::TurnIntoBullet => Message::BlockMenuConvert(p, b, BlockType::BulletItem),
        PaletteCommandId::TurnIntoNumbered => {
            Message::BlockMenuConvert(p, b, BlockType::NumberedItem)
        }
        PaletteCommandId::TurnIntoCode => Message::BlockMenuConvert(p, b, BlockType::Code),
        PaletteCommandId::TurnIntoLatex => Message::BlockMenuConvert(p, b, BlockType::Latex),
        PaletteCommandId::InsertHorizontalRule => {
            Message::InsertBlockType(p, b, BlockType::Divider)
        }
        PaletteCommandId::InsertImage => Message::InsertBlockType(p, b, BlockType::Image),
        PaletteCommandId::InsertVideo => Message::InsertBlockType(p, b, BlockType::Video),
        PaletteCommandId::InsertDocumentMetadata => {
            Message::InsertBlockType(p, b, BlockType::DocumentMetadata)
        }
        PaletteCommandId::NewTab => Message::NewTabInPane(p),
        PaletteCommandId::OpenFile => Message::OpenFileDialog,
        PaletteCommandId::SaveFile => Message::SaveActiveDocument,
        PaletteCommandId::SaveFileAs => Message::SaveAsActiveDocument,
        PaletteCommandId::ExportMarkdown => Message::ExportMarkdown,
        PaletteCommandId::ExportBibtex => Message::ExportBibtex,
        PaletteCommandId::ExportCslJson => Message::ExportCslJson,
        PaletteCommandId::ExportHayagrivaYaml => Message::ExportHayagrivaYaml,
        PaletteCommandId::ExportHtml => Message::ExportHtml,
        PaletteCommandId::ClearRecentFiles => Message::ClearRecentFiles,
        _ => return None,
    };
    Some(msg)
}

fn workspace_or_settings_message(id: PaletteCommandId, ctx: &PaletteContext) -> Message {
    let app_cmd = |command| {
        Message::Document(DocumentSignal::AppCommand {
            pane_id: ctx.focused_pane.0,
            command,
        })
    };
    match id {
        PaletteCommandId::SplitPaneRight => app_cmd(EditorCommand::SplitPaneRight),
        PaletteCommandId::SplitPaneBelow => app_cmd(EditorCommand::SplitPaneBelow),
        PaletteCommandId::ClosePane => app_cmd(EditorCommand::ClosePane),
        PaletteCommandId::KeepOnlyPane => app_cmd(EditorCommand::KeepOnlyPane),
        PaletteCommandId::FocusNextPane => app_cmd(EditorCommand::FocusNextPane),
        PaletteCommandId::NextTab => app_cmd(EditorCommand::NextTab),
        PaletteCommandId::CloseTab => Message::CloseTab(ctx.focused_pane, ctx.active_tab_idx),
        PaletteCommandId::OpenSettings => Message::ToggleSettings,
        PaletteCommandId::SettingsTypography => Message::OpenSettingsTab(SettingsTab::Typography),
        PaletteCommandId::SettingsWriting => Message::OpenSettingsTab(SettingsTab::Writing),
        PaletteCommandId::SettingsAuthor => Message::OpenSettingsTab(SettingsTab::Author),
        PaletteCommandId::SettingsCitations => Message::OpenSettingsTab(SettingsTab::Citations),
        PaletteCommandId::SettingsFirefoxSync => Message::OpenSettingsTab(SettingsTab::FirefoxSync),
        PaletteCommandId::ThemePaperLight => {
            Message::SelectTheme(ThemeChoice(PaperTheme::PaperLight))
        }
        PaletteCommandId::ThemeWarmSepia => {
            Message::SelectTheme(ThemeChoice(PaperTheme::WarmSepia))
        }
        PaletteCommandId::ThemeDarkInk => Message::SelectTheme(ThemeChoice(PaperTheme::DarkInk)),
        PaletteCommandId::CycleFocusDimming => Message::CycleFocusDimming,
        PaletteCommandId::ToggleTypewriterScroll => Message::ToggleTypewriter,
        PaletteCommandId::ToggleStatusBar => Message::SetShowStatusBar(!ctx.show_status_bar),
        PaletteCommandId::ToggleSpellcheck => Message::SetSpellcheck(!ctx.spellcheck_enabled),
        PaletteCommandId::IncreaseFontSize => Message::StepFontSize(1.0),
        PaletteCommandId::DecreaseFontSize => Message::StepFontSize(-1.0),
        PaletteCommandId::SyncBookmarksNow => Message::TriggerCloudSync,
        _ => Message::DismissOverlay,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn palette_catalog_has_unique_ids_and_stable_keys() {
        let mut ids = HashSet::new();
        let mut keys = HashSet::new();
        for spec in PALETTE_COMMANDS {
            assert!(ids.insert(spec.id), "duplicate command id {:?}", spec.id);
            assert!(keys.insert(spec.key), "duplicate stable key {:?}", spec.key);
            assert!(!spec.label.is_empty());
        }
    }
}
