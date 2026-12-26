//! Pure Spotlight-style Command Palette catalog, fuzzy + frecency ranking, availability rules,
//! and direct Iced `Message` dispatch mapping.

mod catalog;

pub use catalog::PALETTE_COMMANDS;

use crate::app::{Message, SettingsTab, ThemeChoice};
use crate::doc_widget::DocumentSignal;
use crate::theme::ThemePreference;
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
    Entities,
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
    ToggleWorkbench,
    ToggleOutline,
    ToggleSearch,
    ToggleReplace,
    ToggleSpelling,
    ToggleCitations,
    ToggleLibrary,
    ToggleBookmarks,
    ToggleHistory,
    OpenEntitiesInspector,
    EditEntity,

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
    TurnIntoSceneHeading,
    TurnIntoAction,
    TurnIntoCharacter,
    TurnIntoParenthetical,
    TurnIntoDialogue,
    TurnIntoTransition,
    TurnIntoShot,
    TurnIntoDocumentMetadata,
    ToggleDualDialogue,
    AddAltLine,
    CycleNextAltLine,
    CyclePrevAltLine,
    InsertHorizontalRule,
    InsertImage,
    InsertVideo,
    InsertTransclusion,
    InsertDocumentMetadata,
    OpenUnicodePicker,

    // File & export
    NewTab,
    OpenFile,
    SaveFile,
    SaveFileAs,
    ImportFountain,
    ImportFadeIn,
    ImportFdx,
    ExportMarkdown,
    ExportBibtex,
    ExportCslJson,
    ExportHayagrivaYaml,
    ExportHtml,
    ExportFountain,
    ExportFdx,
    ExportScreenplayPdf,
    EditTitlePage,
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
    SettingsIntegrations,
    SettingsUpdates,
    PublishStandardSite,
    ThemeSystemDark,
    ThemeSystemOled,
    ThemePaperLight,
    ThemeWarmSepia,
    ThemeDarkInk,
    ThemeOledBlack,
    CycleFocusDimming,
    ToggleTypewriterScroll,
    TogglePageBreaks,
    FocusEntityAtCaret,
    ClearFocusFilter,
    ToggleStatusBar,
    ToggleSessionTimer,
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
            KeymapMode::WordStar => match self.id {
                PaletteCommandId::ToggleWorkbench => Some("Alt+Shift+B"),
                PaletteCommandId::ToggleSearch => Some("Alt+F"),
                PaletteCommandId::ToggleReplace => Some("Alt+H"),
                PaletteCommandId::OpenUnicodePicker => Some("Alt+."),
                PaletteCommandId::SaveFile => Some("Alt+S"),
                PaletteCommandId::SaveFileAs => Some("Alt+Shift+S"),
                PaletteCommandId::Copy => Some("Ctrl+Y"),
                PaletteCommandId::Cut => Some("Ctrl+⌫"),
                PaletteCommandId::Paste => Some("Ctrl+P"),
                PaletteCommandId::Undo => Some("Ctrl+,"),
                PaletteCommandId::Redo => Some("Ctrl+."),
                PaletteCommandId::DuplicateBlock => Some("Ctrl+J"),
                _ => None,
            },
        }
    }
}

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

/// Availability of ATProto `standard.site` publishing evaluated from live account and settings state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PublishAvailability {
    #[default]
    Unavailable,
    Available,
}

/// Whether creating new pane splits is allowed on the current viewport size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PaneSplitPolicy {
    #[default]
    Allowed,
    DisabledOnPhone,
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
    pub atproto_publish: PublishAvailability,
    pub pane_split_policy: PaneSplitPolicy,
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
        PaletteCommandId::SplitPaneRight | PaletteCommandId::SplitPaneBelow
            if ctx.pane_split_policy == PaneSplitPolicy::DisabledOnPhone =>
        {
            Some("Pane splitting is disabled on phone-sized screens")
        }
        PaletteCommandId::NextTab if ctx.focused_pane_tab_count <= 1 => Some("Single tab in pane"),
        PaletteCommandId::InsertDocumentMetadata | PaletteCommandId::TurnIntoDocumentMetadata
            if ctx.metadata_block_count > 0 =>
        {
            Some("Document already has a metadata block")
        }
        PaletteCommandId::PublishStandardSite
            if ctx.atproto_publish == PublishAvailability::Unavailable =>
        {
            Some("Sign in to ATProto in Settings > Integrations")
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
        PaletteCommandId::ToggleWorkbench => Message::ToggleWorkbench,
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
        PaletteCommandId::OpenEntitiesInspector => {
            Message::Palette(PaletteMessage::TogglePanel(PanelTarget::Entities))
        }
        PaletteCommandId::EditEntity => Message::EntitiesInspector(
            crate::app::EntitiesInspectorAction::OpenEditForCaret,
        ),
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
        PaletteCommandId::TurnIntoSceneHeading => {
            Message::BlockMenuConvert(p, b, BlockType::SceneHeading)
        }
        PaletteCommandId::TurnIntoAction => Message::BlockMenuConvert(p, b, BlockType::Action),
        PaletteCommandId::TurnIntoCharacter => {
            Message::BlockMenuConvert(p, b, BlockType::Character)
        }
        PaletteCommandId::TurnIntoParenthetical => {
            Message::BlockMenuConvert(p, b, BlockType::Parenthetical)
        }
        PaletteCommandId::TurnIntoDialogue => Message::BlockMenuConvert(p, b, BlockType::Dialogue),
        PaletteCommandId::TurnIntoTransition => {
            Message::BlockMenuConvert(p, b, BlockType::Transition)
        }
        PaletteCommandId::TurnIntoShot => Message::BlockMenuConvert(p, b, BlockType::Shot),
        PaletteCommandId::TurnIntoDocumentMetadata => {
            Message::BlockMenuConvert(p, b, BlockType::DocumentMetadata)
        }
        PaletteCommandId::ToggleDualDialogue => Message::ToggleDualDialogue(b),
        PaletteCommandId::AddAltLine => Message::AddAltLine(b),
        PaletteCommandId::CycleNextAltLine => Message::CycleAltLine {
            block_idx: b,
            forward: true,
        },
        PaletteCommandId::CyclePrevAltLine => Message::CycleAltLine {
            block_idx: b,
            forward: false,
        },
        PaletteCommandId::InsertHorizontalRule => {
            Message::InsertBlockType(p, b + 1, BlockType::Divider)
        }
        PaletteCommandId::InsertImage => Message::InsertBlockType(p, b + 1, BlockType::Image),
        PaletteCommandId::InsertVideo => Message::InsertBlockType(p, b + 1, BlockType::Video),
        PaletteCommandId::InsertTransclusion => {
            Message::InsertBlockType(p, b + 1, BlockType::Transclusion)
        }
        PaletteCommandId::InsertDocumentMetadata => Message::OpenOrInsertDocumentMetadata,
        PaletteCommandId::OpenUnicodePicker => Message::UnicodePicker(
            crate::unicode_picker::UnicodePickerAction::Open,
        ),
        PaletteCommandId::NewTab => Message::NewTabInPane(p),
        PaletteCommandId::OpenFile => Message::OpenFileDialog,
        PaletteCommandId::SaveFile => Message::SaveActiveDocument,
        PaletteCommandId::SaveFileAs => Message::SaveAsActiveDocument,
        PaletteCommandId::ImportFountain => Message::ImportFountain,
        PaletteCommandId::ImportFadeIn => Message::ImportFadeIn,
        PaletteCommandId::ImportFdx => Message::ImportFdx,
        PaletteCommandId::ExportMarkdown => Message::ExportMarkdown,
        PaletteCommandId::ExportBibtex => Message::ExportBibtex,
        PaletteCommandId::ExportCslJson => Message::ExportCslJson,
        PaletteCommandId::ExportHayagrivaYaml => Message::ExportHayagrivaYaml,
        PaletteCommandId::ExportHtml => Message::ExportHtml,
        PaletteCommandId::ExportFountain => Message::ExportFountain,
        PaletteCommandId::ExportFdx => Message::ExportFdx,
        PaletteCommandId::ExportScreenplayPdf => Message::ExportScreenplayPdf,
        PaletteCommandId::EditTitlePage => Message::OpenOrInsertDocumentMetadata,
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
        PaletteCommandId::SettingsIntegrations => {
            Message::OpenSettingsTab(SettingsTab::Integrations)
        }
        PaletteCommandId::SettingsUpdates => Message::OpenSettingsTab(SettingsTab::Updates),
        PaletteCommandId::PublishStandardSite => {
            Message::Integrations(crate::app::IntegrationsAction::OpenPublishDialog)
        }
        PaletteCommandId::ThemeSystemDark => {
            Message::SelectTheme(ThemeChoice(ThemePreference::SystemDark))
        }
        PaletteCommandId::ThemeSystemOled => {
            Message::SelectTheme(ThemeChoice(ThemePreference::SystemOled))
        }
        PaletteCommandId::ThemePaperLight => {
            Message::SelectTheme(ThemeChoice(ThemePreference::PaperLight))
        }
        PaletteCommandId::ThemeWarmSepia => {
            Message::SelectTheme(ThemeChoice(ThemePreference::WarmSepia))
        }
        PaletteCommandId::ThemeDarkInk => {
            Message::SelectTheme(ThemeChoice(ThemePreference::DarkInk))
        }
        PaletteCommandId::ThemeOledBlack => {
            Message::SelectTheme(ThemeChoice(ThemePreference::OledBlack))
        }
        PaletteCommandId::CycleFocusDimming => Message::CycleFocusDimming,
        PaletteCommandId::ToggleTypewriterScroll => Message::ToggleTypewriter,
        PaletteCommandId::TogglePageBreaks => Message::TogglePageBreaks,
        PaletteCommandId::FocusEntityAtCaret => Message::FocusEntityAtCaret,
        PaletteCommandId::ClearFocusFilter => Message::ClearFocusFilter,
        PaletteCommandId::ToggleStatusBar => Message::SetShowStatusBar(!ctx.show_status_bar),
        PaletteCommandId::ToggleSessionTimer => Message::SessionTimer(
            crate::app::SessionTimerAction::TogglePopover,
        ),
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
