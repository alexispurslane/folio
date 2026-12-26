//! Unified Layer 1 operation AST (`UiAction`) and 7 targeted `SwarmProfile` generators.

use crate::fixtures::{
    AUTOCOMPLETE_QUERIES, CITATION_EDIT_AUTHORS, CITATION_EDIT_TITLES, EDITABLE_BLOCK_TYPES,
    ENTER_TRIGGER_TEXTS, FIXTURES, GHOST_PREFIXES, MD_PREFIX_SHORTCUTS, SAVE_SLOT_COUNT,
    SLASH_QUERIES, SMART_QUOTE_SNIPPETS, TEXT_SNIPPETS,
};
use crate::search_model::{PREVIEW_OVERRIDES, SEARCH_PRESETS};
use folio_cite::{BibliographyPlacement, CitationStyle, LibraryFilter};
use folio_core::{BlockType, KeymapMode, ScriptElementKind};
use folio_typo::{AlignmentMode, ArticleFont, HeadingAlignment, RasterMode};
use folio_ui::app::{
    BlockExportKind, FileMenuSubmenu, LeftDrawer, RightDrawer, SearchPanelMode,
    SessionTargetKind, SettingsTab,
};
use folio_ui::{
    DropZone, FocusDimmingMode, PaletteCommandId, PaletteHotkey, SystemAppearance, ThemePreference,
};
use proptest::prelude::*;

#[derive(Debug, Clone, Copy)]
pub enum SimDropZone {
    Left,
    Right,
    Top,
    Bottom,
    Center,
    TabSlot(usize),
}

impl SimDropZone {
    pub fn to_drop_zone(self) -> DropZone {
        match self {
            Self::Left => DropZone::Left,
            Self::Right => DropZone::Right,
            Self::Top => DropZone::Top,
            Self::Bottom => DropZone::Bottom,
            Self::Center => DropZone::Center,
            Self::TabSlot(idx) => DropZone::TabSlot(idx),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum BlockOffsetPos {
    Start,
    Middle,
    End,
}

impl BlockOffsetPos {
    pub fn byte_offset(self, text: &str) -> usize {
        match self {
            Self::Start => 0,
            Self::End => text.len(),
            Self::Middle => {
                let chars = text.chars().count();
                if chars <= 1 {
                    text.len()
                } else {
                    text.char_indices()
                        .nth(chars / 2)
                        .map_or(text.len(), |(b, _)| b)
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum TypoMutation {
    Theme(ThemePreference),
    Font(ArticleFont),
    Alignment(AlignmentMode),
    HeadingAlignment(HeadingAlignment),
    Raster(RasterMode),
    Ligatures(bool),
    Hyphenation(bool),
    HangingPunct(bool),
    FocusDimming(FocusDimmingMode),
    Typewriter(bool),
    ShowStatusBar(bool),
    HideStatusBarInFocus(bool),
    ShowPageBreaks(bool),
    ShowScriptPageBreaks(bool),
    Keymap(KeymapMode),
    Spellcheck(bool),
    SmartQuotes(bool),
    Autosave(bool),
    ConfirmBlockDelete(bool),
    ReduceMotion(bool),
    StepLineHeight(i8),
    StepMeasure(i8),
    AuthorProfileSlot(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawEditKind {
    Image,
    Table,
    Video,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateCheckResultKind {
    UpToDate,
    Available(u8),
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppUpdateOp {
    Configure {
        enabled: bool,
        writable: bool,
    },
    CheckNow,
    AutoCheckTick,
    CheckFinished {
        stale_seq: bool,
        manual: bool,
        outcome: UpdateCheckResultKind,
    },
    TogglePopover,
    ClosePopover,
    SkipAvailableVersion,
    StartInstall,
    InstallProgress {
        stale_seq: bool,
        pct: u8,
    },
    CancelInstall,
    InstallFinished {
        stale_seq: bool,
        ok: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionTimerOp {
    TogglePopover,
    ToggleStartPause,
    StartPreset(u32),
    StartCustom(u32),
    SetTarget {
        kind: SessionTargetKind,
        goal: u32,
    },
    ClearTarget,
    ResetClock,
    ResetSessionStats,
    Tick(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoFixtureOp {
    InsertVideo { after_slot: usize, clip_idx: usize },
    EditRawPath { block_slot: usize, clip_idx: usize },
    TogglePlay { block_slot: usize },
    Seek { block_slot: usize, tenths: u8 },
    ToggleMute { block_slot: usize },
    Tick,
    DeleteVideo { block_slot: usize },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MotionOp {
    StepMs(u8),
    StepToRest,
    FocusVeilTimeout,
    FocusVeilWake,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionFormatOpKind {
    Bold,
    Italic,
    Underline,
    Strikethrough,
    ApplyLink(usize),
    /// Caret inside a word with no selection, then Ctrl+Shift+K and a URL.
    ApplyLinkViaShortcut(usize),
    RemoveLink,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublishOutcomeKind {
    AllOk,
    PartialFailure,
    AllErr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubstackWizardOpKind {
    Open,
    SwitchStep(u8),
    SwitchBrowser(bool),
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AsyncCancelMode {
    ExplicitCancel,
    InterleavedEdit,
    TabSwitch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnsavedChoice {
    Save,
    DontSave,
    Cancel,
}

pub const PALETTE_QUERIES: &[&str] = &[
    "",
    "replace",
    "history",
    "bookmarks",
    "spell",
    "status",
    "split",
    "cut",
    "undo",
    "dark ink",
    "font",
    "zzzz_no_match",
];

pub const PALETTE_SMART_TOGGLE_COMMANDS: &[PaletteCommandId] = &[
    PaletteCommandId::ToggleOutline,
    PaletteCommandId::ToggleSearch,
    PaletteCommandId::ToggleReplace,
    PaletteCommandId::ToggleSpelling,
    PaletteCommandId::ToggleCitations,
    PaletteCommandId::ToggleLibrary,
    PaletteCommandId::ToggleBookmarks,
    PaletteCommandId::ToggleHistory,
];

pub const PALETTE_GUARDED_COMMANDS: &[PaletteCommandId] = &[
    PaletteCommandId::ClosePane,
    PaletteCommandId::KeepOnlyPane,
    PaletteCommandId::FocusNextPane,
    PaletteCommandId::NextTab,
    PaletteCommandId::ClearRecentFiles,
    PaletteCommandId::Undo,
    PaletteCommandId::Redo,
    PaletteCommandId::Cut,
    PaletteCommandId::Copy,
    PaletteCommandId::PublishStandardSite,
];

pub const PALETTE_GENERAL_COMMANDS: &[PaletteCommandId] = &[
    PaletteCommandId::ToggleWorkbench,
    PaletteCommandId::NewTab,
    PaletteCommandId::SplitPaneRight,
    PaletteCommandId::SplitPaneBelow,
    PaletteCommandId::CloseTab,
    PaletteCommandId::OpenSettings,
    PaletteCommandId::SettingsTypography,
    PaletteCommandId::SettingsWriting,
    PaletteCommandId::SettingsAuthor,
    PaletteCommandId::SettingsCitations,
    PaletteCommandId::SettingsIntegrations,
    PaletteCommandId::SettingsUpdates,
    PaletteCommandId::ThemeSystemDark,
    PaletteCommandId::ThemeSystemOled,
    PaletteCommandId::ThemePaperLight,
    PaletteCommandId::ThemeWarmSepia,
    PaletteCommandId::ThemeDarkInk,
    PaletteCommandId::ThemeOledBlack,
    PaletteCommandId::CycleFocusDimming,
    PaletteCommandId::ToggleTypewriterScroll,
    PaletteCommandId::TogglePageBreaks,
    PaletteCommandId::ToggleStatusBar,
    PaletteCommandId::ToggleSpellcheck,
    PaletteCommandId::IncreaseFontSize,
    PaletteCommandId::DecreaseFontSize,
    PaletteCommandId::DuplicateBlock,
    PaletteCommandId::DeleteBlock,
    PaletteCommandId::TurnIntoText,
    PaletteCommandId::TurnIntoHeading1,
    PaletteCommandId::TurnIntoHeading2,
    PaletteCommandId::TurnIntoQuote,
    PaletteCommandId::TurnIntoCalloutNote,
    PaletteCommandId::TurnIntoCalloutWarning,
    PaletteCommandId::ToggleTodoFlag,
    PaletteCommandId::TurnIntoBullet,
    PaletteCommandId::InsertHorizontalRule,
];

#[derive(Debug, Clone, Copy)]
pub enum EmacsChord {
    SplitBelow,
    SplitRight,
    ClosePane,
    KeepOnlyPane,
    FocusNextPane,
    NextTab,
    CloseTab,
    MarkWholeBuffer,
    Undo,
    ToggleOutline,
    ToggleCitations,
    ToggleBookmarks,
    ToggleFocusDimming,
    ToggleTypewriter,
    BrowseKillRing,
    AbortCtrlX,
    AbortCtrlC,
}

#[derive(Debug, Clone, Copy)]
pub enum SelectMotionKind {
    CharForward,
    CharBackward,
    WordForward,
    WordBackward,
    CrossBlockForward,
    SetMarkForwardWord,
    /// Ctrl+Shift+B in Emacs (shift-select backward-char); Shift+Left in Hybrid CUA, where
    /// Ctrl+Shift+B toggles the workbench.
    ChordCharBackward,
    /// Ctrl+Shift+F in Emacs (shift-select forward-char); Shift+Right in Hybrid CUA, where
    /// Ctrl+Shift+F stays Find.
    ChordCharForward,
    /// Alt+Shift+F, checked against Ctrl+Shift+Right from the same anchor.
    MetaShiftWordForward,
}

#[derive(Debug, Clone, Copy)]
pub enum KillOpKind {
    KillLine,
    KillRegion,
    CopyRegion,
    Yank,
    YankPop,
}

#[derive(Debug, Clone, Copy)]
pub enum ContextOpKind {
    Cut,
    Copy,
    Paste(usize),
    SelectAll,
}

#[derive(Debug, Clone, Copy)]
pub enum LinkActionChoice {
    ExternalUrl(usize),
    RelativeFixture(usize),
    AbsoluteFixture(usize),
    FileUriFixture(usize),
    BinaryPdf,
    MissingRelative,
}

/// Unified operation AST covering all coupled headless inputs across Folio.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InsertPosition {
    Top,
    Slot(usize),
    End,
}

impl InsertPosition {
    pub fn resolve(self, block_count: usize) -> usize {
        match self {
            Self::Top => 0,
            Self::Slot(slot) => slot % (block_count + 1),
            Self::End => block_count,
        }
    }
}

fn arb_insert_position() -> impl Strategy<Value = InsertPosition> {
    prop_oneof![
        1 => Just(InsertPosition::Top),
        3 => (0usize..8).prop_map(InsertPosition::Slot),
        1 => Just(InsertPosition::End),
    ]
}

/// Target file choice returned by the OS file manager hook for transclusion PBT actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransclusionTargetChoice {
    PlainDisk,
    NestedDisk,
    MissingDisk,
    OtherOpenOrFixture(usize),
    ActiveSelf,
    CancelDialog,
}

fn arb_transclusion_target_choice() -> impl Strategy<Value = TransclusionTargetChoice> {
    prop_oneof![
        3 => Just(TransclusionTargetChoice::PlainDisk),
        2 => Just(TransclusionTargetChoice::NestedDisk),
        1 => Just(TransclusionTargetChoice::MissingDisk),
        3 => (0usize..4).prop_map(TransclusionTargetChoice::OtherOpenOrFixture),
        1 => Just(TransclusionTargetChoice::ActiveSelf),
        1 => Just(TransclusionTargetChoice::CancelDialog),
    ]
}

#[derive(Debug, Clone)]
pub enum UiAction {
    // --- Workspace, tabs, splits & persistence ---
    NewTab,
    OpenFixtureOrSaved(usize),
    OpenLargeFixture,
    SelectTab {
        pane_slot: usize,
        tab_slot: usize,
    },
    CloseTab {
        pane_slot: usize,
        tab_slot: usize,
    },
    SaveActiveToSlot(usize),
    SaveActiveInPlace,
    RecordPublishedPost {
        pub_slot: usize,
        rkey_seed: u32,
    },
    RecordSubstackDraft {
        pub_slot: usize,
        draft_seed: u32,
    },
    DragTab {
        from_pane_slot: usize,
        from_tab_slot: usize,
        to_pane_slot: usize,
        zone: SimDropZone,
    },
    SplitPaneKeyboard {
        vertical: bool,
    },
    FocusNextPane,
    FocusPaneClick(usize),
    NextTabKeyboard,
    CloseTabKeyboard,
    CloseCurrentPane(UnsavedChoice),
    KeepOnlyCurrentPane(UnsavedChoice),
    HoverLink(Option<usize>),
    ActivateLink(LinkActionChoice),

    // --- Core block & text editing ---
    TypeInBlock {
        block_slot: usize,
        pos_kind: BlockOffsetPos,
        snippet_idx: usize,
    },
    PressEnter {
        block_slot: usize,
        pos_kind: BlockOffsetPos,
    },
    PressBackspace {
        block_slot: usize,
        pos_kind: BlockOffsetPos,
    },
    ImeReplaceSurrounding {
        delete_before_chars: usize,
        delete_after_chars: usize,
        text: String,
    },
    InsertBlock {
        position: InsertPosition,
        block_type: BlockType,
    },
    ConvertBlock {
        block_slot: usize,
        target: BlockType,
    },
    DuplicateBlock(usize),
    DeleteBlock(usize),
    MoveBlock {
        from_slot: usize,
        to_slot: usize,
    },
    MoveSelectedBlocks {
        selection_mask: u8,
        gap_slot: usize,
    },
    ConvertSelectedBlocks {
        selection_mask: u8,
        target: BlockType,
    },
    ConvertBlocksToMetadata {
        selection_mask: u8,
        confirm: bool,
        toggle_count: u8,
    },
    ToggleBlockFlag {
        block_slot: usize,
        flag_idx: usize,
    },
    AppendBlockComment {
        block_slot: usize,
        flag_idx: usize,
        author_idx: usize,
        text_idx: usize,
    },
    EditBlockCommentTurn {
        block_slot: usize,
        turn_slot: usize,
        author_idx: usize,
        text_idx: usize,
    },
    RemoveBlockComment {
        block_slot: usize,
    },
    InsertDocumentMetadata {
        insert_slot: usize,
    },
    InsertTransclusion {
        insert_slot: usize,
        target: TransclusionTargetChoice,
    },
    ReplaceTransclusion {
        block_slot: usize,
        target: TransclusionTargetChoice,
    },
    MutateExternalTransclusionFile {
        to_nested: bool,
        variant: usize,
    },
    EditDocumentMetadataField {
        field_idx: usize,
        value_idx: usize,
    },
    RefreshDocumentMetadataInferred,
    ContextUndo,
    ContextRedo,

    // --- Action Group 1: Unified Search & Replace ---
    OpenSearchPanel {
        replace: bool,
    },
    SetSearchMode(SearchPanelMode),
    ApplySearchPreset(usize),
    ToggleSearchRegex,
    ToggleSearchExactCase,
    StepSearchMatch {
        forward: bool,
    },
    FocusSearchMatchAt(usize),
    SearchPreviewOverrideChanged(usize),
    ResetSearchPreviewOverride,
    ReplaceFocusedSearchMatch,
    ReplaceAllSearchMatches,
    IgnoreFocusedSearchMatch,
    ClearIgnoredSearchMatches,

    // --- Action Group 2: Keymap, Chords, Selection, Kill-Ring & Context Menu ---
    EmacsPrefixChord(EmacsChord),
    PositionCursorAndSelect {
        block_slot: usize,
        pos_kind: BlockOffsetPos,
        motion: SelectMotionKind,
    },
    EditorKillOp(KillOpKind),
    UseKillRingPicker {
        query_slot: usize,
        pick_slot: usize,
        accept: bool,
    },
    OpenUnicodePickerAndInsert {
        query_slot: usize,
        step_right: usize,
        accept: bool,
    },
    ContextMenuOp(ContextOpKind),
    DeleteSelectedBlocks {
        start_slot: usize,
        count: usize,
    },

    // --- Action Group 3: Markdown Shortcuts & `raw_edit` Transitions ---
    TypeMarkdownPrefixShortcut {
        block_slot: usize,
        shortcut_idx: usize,
    },
    TriggerEnterBlockShortcut {
        block_slot: usize,
        trigger_idx: usize,
        /// Type the trigger through real keystrokes (smart typography applies when enabled)
        /// instead of raw insertion.
        via_keys: bool,
    },
    ExitBlockNewline {
        block_slot: usize,
    },
    RawEditLifecycle {
        block_slot: usize,
        kind: RawEditKind,
        edit_idx: usize,
        commit: bool,
    },
    TypeSmartQuoteSnippet {
        block_slot: usize,
        pos_kind: BlockOffsetPos,
        snippet_idx: usize,
    },
    SelectionFormatOp {
        block_slot: usize,
        op: SelectionFormatOpKind,
    },
    BlockExportOp {
        kind: BlockExportKind,
        format_slot: usize,
        close_only: bool,
    },
    AppUpdateOp(AppUpdateOp),
    SessionTimerOp(SessionTimerOp),
    VideoFixtureOp(VideoFixtureOp),
    MotionOp(MotionOp),
    RemoveSubstackPublication(usize),
    SubstackWizardOp(SubstackWizardOpKind),
    StartAndCancelReplaceAll {
        cancel_mode: AsyncCancelMode,
    },
    StartAndCancelSpellFixAll {
        cancel_mode: AsyncCancelMode,
    },

    // --- Action Group 4: Interactive Spellcheck & Word-Ghost ---
    ApplySpellSuggestion {
        issue_slot: usize,
        suggestion_slot: usize,
    },
    AddWordToDictionary {
        issue_slot: usize,
    },
    IgnoreWordInSession {
        issue_slot: usize,
    },
    StepSpellingIssue {
        forward: bool,
    },
    FocusSpellingIssueAt(usize),
    AutoCorrectFocusedIssue,
    AutoCorrectAllIssues,
    TypePartialWordAndAcceptGhost {
        block_slot: usize,
        prefix_idx: usize,
    },
    StepGhostMinChars(i8),

    // --- Action Group 5: Live Citations, `[@` Autocomplete & CitationEditor ---
    TriggerCitationAutocomplete {
        block_slot: usize,
        query_idx: usize,
        move_delta: isize,
        accept: bool,
    },
    /// Types `/query` at offset 0 of a block, then accepts the popup (Enter) or dismisses it (Escape).
    SlashConvert {
        block_slot: usize,
        query_idx: usize,
        accept: bool,
    },
    /// Opens the non-fullscreen `Ctrl+/` Turn-into block picker, fuzzy-searches, and submits or cancels.
    CtrlSlashConvert {
        block_slot: usize,
        query_idx: usize,
        accept: bool,
    },
    /// Opens the WordStar `Ctrl+N` Insert-below block picker, fuzzy-searches, and submits or cancels.
    CtrlNInsertBelow {
        block_slot: usize,
        query_idx: usize,
        accept: bool,
    },
    CiteBookmarkKey(usize),
    EditCitationModal {
        key_slot: usize,
        title_slot: usize,
        author_slot: usize,
        save: bool,
    },
    ForgetCitationUrl(usize),
    ForgetCitationDomain(usize),

    // --- Action Group 6: Document Map & Virtual-Window Navigation ---
    ToggleDocumentMapSection(usize),
    MoveDocumentMapBlocks {
        start_slot: usize,
        span_len: usize,
        target_gap_slot: usize,
    },
    ScrollActivePaneFromMap(i16),
    /// A pixel-wheel scroll on the document canvas (`DocumentSignal::WheelScrolled`).
    WheelScrollActivePane(i16),
    ScrubActivePaneFromMap(u8),
    JumpToBlock(usize),

    // --- Action Group 7: Explicit Async `WorkerEvent` Drain Interleaving ---
    DrainWorkerEvents,

    // --- Action Group 8: Composable Screenwriting ---
    InsertScriptBlock {
        kind: ScriptElementKind,
        text_seed: usize,
    },
    SmartTab,
    ToggleDualDialogue {
        block_seed: usize,
    },
    AltLineCycle {
        block_seed: usize,
        text_seed: usize,
        forward: bool,
    },
    RenameCharacter {
        old_seed: usize,
        new_seed: usize,
        include_actions: bool,
    },
    DragOutlineSection {
        section_seed: usize,
        target_seed: usize,
    },
    SetSearchBlockScope {
        scope_seed: usize,
    },
    TogglePageBreaks,
    ToggleSpeakerFocus {
        block_seed: usize,
    },
    EditTitlePage {
        title_seed: usize,
    },
    InsertEntityTag {
        name_seed: usize,
        display_seed: Option<usize>,
    },
    CreateEntityViaAutocomplete {
        name_seed: usize,
        category_idx: u8,
    },
    EditOrAddEntity {
        target_seed: usize,
        new_name_seed: usize,
        category_idx: u8,
        alias_seed: Option<usize>,
        case_sensitive: bool,
        include_prose: bool,
    },

    // --- Sidebars, citation settings, chrome overlays & cold relaunch ---
    ResizeWindow {
        width: u16,
        height: u16,
    },
    SetSafeInsets(folio_ui::SafeInsets),
    SetDisplayScale(f32),
    SetSystemAppearance {
        appearance: SystemAppearance,
        via_worker_event: bool,
    },
    ToggleWorkbench,
    ToggleOutline,
    SelectLeftDrawer(LeftDrawer),
    ToggleRightPanel,
    SelectRightDrawer(RightDrawer),
    SetLibraryFilter(LibraryFilter),
    SetDocCitationStyle(CitationStyle),
    SetDocPlacement(BibliographyPlacement),
    ResetDocCitations,
    SetDefaultCitationStyle(CitationStyle),
    SetDefaultPlacement(BibliographyPlacement),
    ToggleFileMenu,
    SetFileSubmenu(FileMenuSubmenu),
    ClearRecentFiles,
    OpenOrToggleSettings,
    SelectSettingsTab(SettingsTab),
    MutateSetting(TypoMutation),
    ToggleLocalFirefoxArchive(bool),
    ToggleLocalChromeArchive(bool),
    ToggleAutoCheckUpdates(bool),
    SetFirefoxSyncSession {
        signed_in: bool,
    },
    ToggleFirefoxSyncEnabled(bool),
    SetAtprotoSession {
        signed_in: bool,
        pub_set: u8,
    },
    ToggleAtprotoPublishingEnabled(bool),
    SetSubstackPublications {
        pub_set: u8,
    },
    ToggleSubstackPublishingEnabled(bool),
    PublishWorkflow {
        toggle_mask: u8,
        override_format_slot: Option<u8>,
        submit: bool,
        rkey_seed: u32,
        outcome_kind: PublishOutcomeKind,
        edit_title_desc: bool,
        set_post_url: bool,
    },
    PaletteHotkey(PaletteHotkey),
    PaletteQueryAndNav {
        query_idx: usize,
        nav_delta: i8,
    },
    PaletteRunCommand {
        cmd: PaletteCommandId,
        via_search_submit: bool,
    },
    AdvancePaletteClockHours(u16),
    AdvanceClockMs(u64),
    SetAutosaveIoFailure(bool),
    ExternalDiskModify {
        slot: usize,
        marker: u16,
    },
    ResolveExternalDiskConflict {
        slot: usize,
        reload: bool,
    },
    CloseTabWithChoice {
        pane_slot: usize,
        tab_slot: usize,
        choice: UnsavedChoice,
    },
    RequestQuitWithChoice {
        choice: UnsavedChoice,
        via_window_close: bool,
    },
    PressEscape,
    Relaunch {
        cli_slot: Option<usize>,
    },
    CorruptSidecarOnDisk {
        fixture_slot: usize,
    },
    ConcurrentEditBeforeWritebackDrain {
        block_slot: usize,
        snippet_idx: usize,
    },
}

/// Ten targeted swarm distributions exercising both deep single-subsystem chains
/// and every cross-cluster bridge without generator dilution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwarmProfile {
    Balanced,
    SearchHeavy,
    EditAndKillRingHeavy,
    CiteAndSpellHeavy,
    DocMapAndConcurrencyHeavy,
    TilingHeavy,
    ChromeAndRelaunch,
    ScreenplayHeavy,
    AutosaveAndDurability,
    MotionAndLiveChrome,
}

impl SwarmProfile {
    pub fn name(self) -> &'static str {
        match self {
            Self::Balanced => "Balanced",
            Self::SearchHeavy => "SearchHeavy",
            Self::EditAndKillRingHeavy => "EditAndKillRingHeavy",
            Self::CiteAndSpellHeavy => "CiteAndSpellHeavy",
            Self::DocMapAndConcurrencyHeavy => "DocMapAndConcurrencyHeavy",
            Self::TilingHeavy => "TilingHeavy",
            Self::ChromeAndRelaunch => "ChromeAndRelaunch",
            Self::ScreenplayHeavy => "ScreenplayHeavy",
            Self::AutosaveAndDurability => "AutosaveAndDurability",
            Self::MotionAndLiveChrome => "MotionAndLiveChrome",
        }
    }

    pub fn uses_large_fixture(self) -> bool {
        matches!(self, Self::DocMapAndConcurrencyHeavy)
    }

    pub fn uses_live_motion(self) -> bool {
        matches!(self, Self::MotionAndLiveChrome)
    }

    pub fn async_interleave_mode(self) -> bool {
        matches!(
            self,
            Self::DocMapAndConcurrencyHeavy
                | Self::Balanced
                | Self::ScreenplayHeavy
                | Self::MotionAndLiveChrome
        )
    }
}

pub fn arb_style() -> impl Strategy<Value = CitationStyle> {
    prop_oneof![
        Just(CitationStyle::Mla),
        Just(CitationStyle::ChicagoAuthorDate),
        Just(CitationStyle::ChicagoNotes),
    ]
}

pub fn arb_placement() -> impl Strategy<Value = BibliographyPlacement> {
    prop_oneof![
        Just(BibliographyPlacement::Bibliography),
        Just(BibliographyPlacement::Footnote),
    ]
}

fn arb_drop_zone() -> impl Strategy<Value = SimDropZone> {
    prop_oneof![
        Just(SimDropZone::Left),
        Just(SimDropZone::Right),
        Just(SimDropZone::Top),
        Just(SimDropZone::Bottom),
        Just(SimDropZone::Center),
        (0usize..4).prop_map(SimDropZone::TabSlot),
    ]
}

fn arb_offset_pos() -> impl Strategy<Value = BlockOffsetPos> {
    prop_oneof![
        Just(BlockOffsetPos::Start),
        Just(BlockOffsetPos::Middle),
        Just(BlockOffsetPos::End),
    ]
}

fn arb_block_type() -> impl Strategy<Value = BlockType> {
    (0usize..EDITABLE_BLOCK_TYPES.len()).prop_map(|i| EDITABLE_BLOCK_TYPES[i])
}

fn arb_typo_mutation() -> impl Strategy<Value = TypoMutation> {
    prop_oneof![
        prop_oneof![
            Just(ThemePreference::SystemDark),
            Just(ThemePreference::SystemOled),
            Just(ThemePreference::PaperLight),
            Just(ThemePreference::WarmSepia),
            Just(ThemePreference::DarkInk),
            Just(ThemePreference::OledBlack),
        ]
        .prop_map(TypoMutation::Theme),
        prop_oneof![
            Just(ArticleFont::IaWriterQuattro),
            Just(ArticleFont::IaWriterDuospace),
            Just(ArticleFont::IaWriterMono),
            Just(ArticleFont::IosevkaEtoile),
            Just(ArticleFont::IosevkaComfyDuo),
            Just(ArticleFont::CourierPrime),
            Just(ArticleFont::StixTwoText),
        ]
        .prop_map(TypoMutation::Font),
        prop_oneof![
            Just(AlignmentMode::Justified),
            Just(AlignmentMode::RaggedRight),
        ]
        .prop_map(TypoMutation::Alignment),
        prop_oneof![
            Just(HeadingAlignment::Left),
            Just(HeadingAlignment::Centered),
        ]
        .prop_map(TypoMutation::HeadingAlignment),
        prop_oneof![Just(RasterMode::Grayscale), Just(RasterMode::LcdSubpixel)]
            .prop_map(TypoMutation::Raster),
        any::<bool>().prop_map(TypoMutation::Ligatures),
        any::<bool>().prop_map(TypoMutation::Hyphenation),
        any::<bool>().prop_map(TypoMutation::HangingPunct),
        prop_oneof![
            Just(FocusDimmingMode::Off),
            Just(FocusDimmingMode::Paragraph),
            Just(FocusDimmingMode::Sentence),
        ]
        .prop_map(TypoMutation::FocusDimming),
        any::<bool>().prop_map(TypoMutation::Typewriter),
        any::<bool>().prop_map(TypoMutation::ShowStatusBar),
        any::<bool>().prop_map(TypoMutation::HideStatusBarInFocus),
        any::<bool>().prop_map(TypoMutation::ShowPageBreaks),
        any::<bool>().prop_map(TypoMutation::ShowScriptPageBreaks),
        prop_oneof![
            Just(KeymapMode::Cua),
            Just(KeymapMode::Emacs),
            Just(KeymapMode::WordStar),
        ]
        .prop_map(TypoMutation::Keymap),
        any::<bool>().prop_map(TypoMutation::Spellcheck),
        any::<bool>().prop_map(TypoMutation::SmartQuotes),
        any::<bool>().prop_map(TypoMutation::Autosave),
        any::<bool>().prop_map(TypoMutation::ConfirmBlockDelete),
        any::<bool>().prop_map(TypoMutation::ReduceMotion),
        prop_oneof![Just(-1i8), Just(1i8), Just(2i8), Just(-2i8)]
            .prop_map(TypoMutation::StepLineHeight),
        prop_oneof![Just(-1i8), Just(1i8), Just(2i8), Just(-2i8)]
            .prop_map(TypoMutation::StepMeasure),
        (0u8..3).prop_map(TypoMutation::AuthorProfileSlot),
    ]
}

fn arb_search_action() -> impl Strategy<Value = UiAction> {
    prop_oneof![
        2 => any::<bool>().prop_map(|replace| UiAction::OpenSearchPanel { replace }),
        2 => prop_oneof![Just(SearchPanelMode::Find), Just(SearchPanelMode::Replace)]
            .prop_map(UiAction::SetSearchMode),
        5 => (0usize..SEARCH_PRESETS.len()).prop_map(UiAction::ApplySearchPreset),
        2 => Just(UiAction::ToggleSearchRegex),
        2 => Just(UiAction::ToggleSearchExactCase),
        3 => any::<bool>().prop_map(|forward| UiAction::StepSearchMatch { forward }),
        2 => (0usize..6).prop_map(UiAction::FocusSearchMatchAt),
        2 => (0usize..PREVIEW_OVERRIDES.len()).prop_map(UiAction::SearchPreviewOverrideChanged),
        1 => Just(UiAction::ResetSearchPreviewOverride),
        4 => Just(UiAction::ReplaceFocusedSearchMatch),
        3 => Just(UiAction::ReplaceAllSearchMatches),
        2 => arb_async_cancel_mode()
            .prop_map(|cancel_mode| UiAction::StartAndCancelReplaceAll { cancel_mode }),
        4 => Just(UiAction::IgnoreFocusedSearchMatch),
        2 => Just(UiAction::ClearIgnoredSearchMatches),
    ]
}

fn arb_async_cancel_mode() -> impl Strategy<Value = AsyncCancelMode> {
    prop_oneof![
        Just(AsyncCancelMode::ExplicitCancel),
        Just(AsyncCancelMode::InterleavedEdit),
        Just(AsyncCancelMode::TabSwitch),
    ]
}

fn arb_publish_outcome_kind() -> impl Strategy<Value = PublishOutcomeKind> {
    prop_oneof![
        2 => Just(PublishOutcomeKind::AllOk),
        2 => Just(PublishOutcomeKind::PartialFailure),
        1 => Just(PublishOutcomeKind::AllErr),
    ]
}

fn arb_publish_workflow_action() -> impl Strategy<Value = UiAction> {
    (
        0u8..8u8,
        prop::option::of(0u8..5u8),
        prop_oneof![3 => Just(true), 1 => Just(false)],
        0u32..10_000u32,
        arb_publish_outcome_kind(),
        any::<bool>(),
        any::<bool>(),
    )
        .prop_map(
            |(
                toggle_mask,
                override_format_slot,
                submit,
                rkey_seed,
                outcome_kind,
                edit_title_desc,
                set_post_url,
            )| UiAction::PublishWorkflow {
                toggle_mask,
                override_format_slot,
                submit,
                rkey_seed,
                outcome_kind,
                edit_title_desc,
                set_post_url,
            },
        )
}

fn arb_keymap_and_kill_action() -> impl Strategy<Value = UiAction> {
    let chords = prop_oneof![
        Just(EmacsChord::SplitBelow),
        Just(EmacsChord::SplitRight),
        Just(EmacsChord::ClosePane),
        Just(EmacsChord::KeepOnlyPane),
        Just(EmacsChord::FocusNextPane),
        Just(EmacsChord::NextTab),
        Just(EmacsChord::CloseTab),
        Just(EmacsChord::MarkWholeBuffer),
        Just(EmacsChord::Undo),
        Just(EmacsChord::ToggleOutline),
        Just(EmacsChord::ToggleCitations),
        Just(EmacsChord::ToggleBookmarks),
        Just(EmacsChord::ToggleFocusDimming),
        Just(EmacsChord::ToggleTypewriter),
        Just(EmacsChord::BrowseKillRing),
        Just(EmacsChord::AbortCtrlX),
        Just(EmacsChord::AbortCtrlC),
    ];
    let motions = prop_oneof![
        Just(SelectMotionKind::CharForward),
        Just(SelectMotionKind::CharBackward),
        Just(SelectMotionKind::WordForward),
        Just(SelectMotionKind::WordBackward),
        Just(SelectMotionKind::CrossBlockForward),
        Just(SelectMotionKind::SetMarkForwardWord),
        Just(SelectMotionKind::ChordCharBackward),
        Just(SelectMotionKind::ChordCharForward),
        Just(SelectMotionKind::MetaShiftWordForward),
    ];
    let kills = prop_oneof![
        Just(KillOpKind::KillLine),
        Just(KillOpKind::KillRegion),
        Just(KillOpKind::CopyRegion),
        Just(KillOpKind::Yank),
        Just(KillOpKind::YankPop),
    ];
    let ctx_ops = prop_oneof![
        Just(ContextOpKind::Cut),
        Just(ContextOpKind::Copy),
        (0usize..TEXT_SNIPPETS.len()).prop_map(ContextOpKind::Paste),
        Just(ContextOpKind::SelectAll),
    ];
    prop_oneof![
        3 => chords.prop_map(UiAction::EmacsPrefixChord),
        4 => (0usize..8, arb_offset_pos(), motions).prop_map(|(block_slot, pos_kind, motion)| {
            UiAction::PositionCursorAndSelect {
                block_slot,
                pos_kind,
                motion,
            }
        }),
        4 => kills.prop_map(UiAction::EditorKillOp),
        2 => (0usize..3, 0usize..4, any::<bool>()).prop_map(|(query_slot, pick_slot, accept)| {
            UiAction::UseKillRingPicker {
                query_slot,
                pick_slot,
                accept,
            }
        }),
        2 => (0usize..4, 0usize..3, any::<bool>()).prop_map(|(query_slot, step_right, accept)| {
            UiAction::OpenUnicodePickerAndInsert {
                query_slot,
                step_right,
                accept,
            }
        }),
        3 => ctx_ops.prop_map(UiAction::ContextMenuOp),
        2 => (0usize..8, 1usize..=3).prop_map(|(start_slot, count)| {
            UiAction::DeleteSelectedBlocks { start_slot, count }
        }),
    ]
}

fn arb_markdown_and_raw_action() -> impl Strategy<Value = UiAction> {
    prop_oneof![
        3 => (0usize..8, 0usize..MD_PREFIX_SHORTCUTS.len()).prop_map(
            |(block_slot, shortcut_idx)| UiAction::TypeMarkdownPrefixShortcut {
                block_slot,
                shortcut_idx,
            }
        ),
        2 => (0usize..8, 0usize..ENTER_TRIGGER_TEXTS.len(), any::<bool>()).prop_map(
            |(block_slot, trigger_idx, via_keys)| UiAction::TriggerEnterBlockShortcut {
                block_slot,
                trigger_idx,
                via_keys,
            }
        ),
        2 => (0usize..8).prop_map(|block_slot| UiAction::ExitBlockNewline { block_slot }),
        3 => (
            0usize..8,
            prop_oneof![
                Just(RawEditKind::Image),
                Just(RawEditKind::Table),
                Just(RawEditKind::Video),
            ],
            0usize..3,
            any::<bool>(),
        )
            .prop_map(|(block_slot, kind, edit_idx, commit)| UiAction::RawEditLifecycle {
                block_slot,
                kind,
                edit_idx,
                commit,
            }),
        3 => (0usize..8, arb_offset_pos(), 0usize..SMART_QUOTE_SNIPPETS.len()).prop_map(
            |(block_slot, pos_kind, snippet_idx)| UiAction::TypeSmartQuoteSnippet {
                block_slot,
                pos_kind,
                snippet_idx,
            },
        ),
        3 => (
            0usize..8,
            prop_oneof![
                Just(SelectionFormatOpKind::Bold),
                Just(SelectionFormatOpKind::Italic),
                Just(SelectionFormatOpKind::Underline),
                Just(SelectionFormatOpKind::Strikethrough),
                (0usize..3).prop_map(SelectionFormatOpKind::ApplyLink),
                (0usize..3).prop_map(SelectionFormatOpKind::ApplyLinkViaShortcut),
                Just(SelectionFormatOpKind::RemoveLink),
            ],
        )
            .prop_map(|(block_slot, op)| UiAction::SelectionFormatOp { block_slot, op }),
        2 => (
            prop_oneof![Just(BlockExportKind::Table), Just(BlockExportKind::Bibliography)],
            0usize..6,
            any::<bool>(),
        )
            .prop_map(|(kind, format_slot, close_only)| UiAction::BlockExportOp {
                kind,
                format_slot,
                close_only,
            }),
    ]
}

fn arb_spell_action() -> impl Strategy<Value = UiAction> {
    prop_oneof![
        3 => (0usize..6, 0usize..3).prop_map(|(issue_slot, suggestion_slot)| {
            UiAction::ApplySpellSuggestion {
                issue_slot,
                suggestion_slot,
            }
        }),
        2 => (0usize..6).prop_map(|issue_slot| UiAction::AddWordToDictionary { issue_slot }),
        2 => (0usize..6).prop_map(|issue_slot| UiAction::IgnoreWordInSession { issue_slot }),
        2 => any::<bool>().prop_map(|forward| UiAction::StepSpellingIssue { forward }),
        2 => (0usize..6).prop_map(UiAction::FocusSpellingIssueAt),
        2 => Just(UiAction::AutoCorrectFocusedIssue),
        2 => Just(UiAction::AutoCorrectAllIssues),
        2 => arb_async_cancel_mode()
            .prop_map(|cancel_mode| UiAction::StartAndCancelSpellFixAll { cancel_mode }),
        3 => (0usize..8, 0usize..GHOST_PREFIXES.len()).prop_map(|(block_slot, prefix_idx)| {
            UiAction::TypePartialWordAndAcceptGhost {
                block_slot,
                prefix_idx,
            }
        }),
        1 => prop_oneof![Just(-1i8), Just(1i8)].prop_map(UiAction::StepGhostMinChars),
    ]
}

fn arb_citation_action() -> impl Strategy<Value = UiAction> {
    prop_oneof![
        3 => (0usize..8, 0usize..SLASH_QUERIES.len(), any::<bool>()).prop_map(
            |(block_slot, query_idx, accept)| UiAction::SlashConvert {
                block_slot,
                query_idx,
                accept,
            },
        ),
        3 => (0usize..8, 0usize..SLASH_QUERIES.len(), any::<bool>()).prop_map(
            |(block_slot, query_idx, accept)| UiAction::CtrlSlashConvert {
                block_slot,
                query_idx,
                accept,
            },
        ),
        3 => (0usize..8, 0usize..SLASH_QUERIES.len(), any::<bool>()).prop_map(
            |(block_slot, query_idx, accept)| UiAction::CtrlNInsertBelow {
                block_slot,
                query_idx,
                accept,
            },
        ),
        4 => (
            0usize..8,
            0usize..AUTOCOMPLETE_QUERIES.len(),
            -2isize..=2,
            any::<bool>(),
        )
            .prop_map(|(block_slot, query_idx, move_delta, accept)| {
                UiAction::TriggerCitationAutocomplete {
                    block_slot,
                    query_idx,
                    move_delta,
                    accept,
                }
            }),
        3 => (0usize..4).prop_map(UiAction::CiteBookmarkKey),
        3 => (
            0usize..4,
            0usize..CITATION_EDIT_TITLES.len(),
            0usize..CITATION_EDIT_AUTHORS.len(),
            any::<bool>(),
        )
            .prop_map(|(key_slot, title_slot, author_slot, save)| {
                UiAction::EditCitationModal {
                    key_slot,
                    title_slot,
                    author_slot,
                    save,
                }
            }),
        1 => (0usize..4).prop_map(UiAction::ForgetCitationUrl),
        1 => (0usize..4).prop_map(UiAction::ForgetCitationDomain),
        2 => arb_style().prop_map(UiAction::SetDocCitationStyle),
        2 => arb_placement().prop_map(UiAction::SetDocPlacement),
        1 => Just(UiAction::ResetDocCitations),
        1 => arb_style().prop_map(UiAction::SetDefaultCitationStyle),
        1 => arb_placement().prop_map(UiAction::SetDefaultPlacement),
    ]
}

fn arb_doc_map_action(allow_large_open: bool) -> impl Strategy<Value = UiAction> {
    let w_open_large = u32::from(allow_large_open) * 2;
    prop_oneof![
        3 => (0usize..16).prop_map(UiAction::ToggleDocumentMapSection),
        3 => (0usize..12, 1usize..=3, 0usize..16).prop_map(
            |(start_slot, span_len, target_gap_slot)| UiAction::MoveDocumentMapBlocks {
                start_slot,
                span_len,
                target_gap_slot,
            }
        ),
        3 => (-600i16..=600).prop_map(UiAction::ScrollActivePaneFromMap),
        3 => (-600i16..=600).prop_map(UiAction::WheelScrollActivePane),
        3 => (0u8..=100).prop_map(UiAction::ScrubActivePaneFromMap),
        3 => (0usize..16).prop_map(UiAction::JumpToBlock),
        w_open_large => Just(UiAction::OpenLargeFixture),
        2 => (0usize..FIXTURES.len())
            .prop_map(|fixture_slot| UiAction::CorruptSidecarOnDisk { fixture_slot }),
        3 => (0usize..8, 0usize..TEXT_SNIPPETS.len()).prop_map(|(block_slot, snippet_idx)| {
            UiAction::ConcurrentEditBeforeWritebackDrain {
                block_slot,
                snippet_idx,
            }
        }),
    ]
}

const IME_REPLACEMENT_SNIPPETS: &[&str] = &[
    "",
    "the ",
    "hello",
    "café",
    "日本語",
    "👨‍👩‍👧‍👦",
    "world ",
    "rust",
    "—",
];

fn arb_core_edit_action() -> impl Strategy<Value = UiAction> {
    prop_oneof![
        4 => (0usize..8, arb_offset_pos(), 0usize..TEXT_SNIPPETS.len()).prop_map(
            |(block_slot, pos_kind, snippet_idx)| UiAction::TypeInBlock {
                block_slot,
                pos_kind,
                snippet_idx,
            }
        ),
        4 => (0usize..=8, 0usize..=6, 0usize..IME_REPLACEMENT_SNIPPETS.len()).prop_map(
            |(delete_before_chars, delete_after_chars, snippet_idx)| {
                UiAction::ImeReplaceSurrounding {
                    delete_before_chars,
                    delete_after_chars,
                    text: IME_REPLACEMENT_SNIPPETS[snippet_idx].to_owned(),
                }
            }
        ),
        3 => (0usize..8, arb_offset_pos())
            .prop_map(|(block_slot, pos_kind)| UiAction::PressEnter { block_slot, pos_kind }),
        3 => (0usize..8, arb_offset_pos())
            .prop_map(|(block_slot, pos_kind)| UiAction::PressBackspace { block_slot, pos_kind }),
        2 => (arb_insert_position(), arb_block_type()).prop_map(|(position, block_type)| {
            UiAction::InsertBlock {
                position,
                block_type,
            }
        }),
        2 => (0usize..8, arb_block_type())
            .prop_map(|(block_slot, target)| UiAction::ConvertBlock { block_slot, target }),
        2 => (0usize..8).prop_map(UiAction::DuplicateBlock),
        2 => (0usize..8).prop_map(UiAction::DeleteBlock),
        3 => (0usize..8, 0usize..8)
            .prop_map(|(from_slot, to_slot)| UiAction::MoveBlock { from_slot, to_slot }),
        3 => (1u8..=255u8, 0usize..10).prop_map(|(selection_mask, gap_slot)| {
            UiAction::MoveSelectedBlocks {
                selection_mask,
                gap_slot,
            }
        }),
        2 => (1u8..=255u8, arb_block_type()).prop_map(|(selection_mask, target)| {
            UiAction::ConvertSelectedBlocks {
                selection_mask,
                target,
            }
        }),
        2 => (1u8..=15u8, any::<bool>(), 0u8..4u8).prop_map(
            |(selection_mask, confirm, toggle_count)| UiAction::ConvertBlocksToMetadata {
                selection_mask,
                confirm,
                toggle_count,
            },
        ),
        3 => (0usize..8, 0usize..6).prop_map(|(block_slot, flag_idx)| UiAction::ToggleBlockFlag {
            block_slot,
            flag_idx,
        }),
        3 => (0usize..8, 0usize..5, 0usize..4, 0usize..4).prop_map(
            |(block_slot, flag_idx, author_idx, text_idx)| UiAction::AppendBlockComment {
                block_slot,
                flag_idx,
                author_idx,
                text_idx,
            },
        ),
        2 => (0usize..8, 0usize..4, 0usize..3, 0usize..4).prop_map(
            |(block_slot, turn_slot, author_idx, text_idx)| UiAction::EditBlockCommentTurn {
                block_slot,
                turn_slot,
                author_idx,
                text_idx,
            },
        ),
        2 => (0usize..8).prop_map(|block_slot| UiAction::RemoveBlockComment { block_slot }),
        2 => (0usize..8).prop_map(|insert_slot| UiAction::InsertDocumentMetadata { insert_slot }),
        3 => (0usize..8, arb_transclusion_target_choice()).prop_map(|(insert_slot, target)| {
            UiAction::InsertTransclusion {
                insert_slot,
                target,
            }
        }),
        2 => (0usize..8, arb_transclusion_target_choice()).prop_map(|(block_slot, target)| {
            UiAction::ReplaceTransclusion { block_slot, target }
        }),
        2 => (any::<bool>(), 0usize..4).prop_map(|(to_nested, variant)| {
            UiAction::MutateExternalTransclusionFile { to_nested, variant }
        }),
        2 => (0usize..13, 0usize..4).prop_map(|(field_idx, value_idx)| {
            UiAction::EditDocumentMetadataField {
                field_idx,
                value_idx,
            }
        }),
        1 => Just(UiAction::RefreshDocumentMetadataInferred),
        2 => Just(UiAction::ContextUndo),
        2 => Just(UiAction::ContextRedo),
    ]
}

fn arb_workspace_and_tiling_action() -> impl Strategy<Value = UiAction> {
    let open_choices = FIXTURES.len() + SAVE_SLOT_COUNT;
    prop_oneof![
        2 => Just(UiAction::NewTab),
        3 => (0usize..open_choices).prop_map(UiAction::OpenFixtureOrSaved),
        3 => (0usize..4, 0usize..6)
            .prop_map(|(pane_slot, tab_slot)| UiAction::SelectTab { pane_slot, tab_slot }),
        2 => (0usize..4, 0usize..6)
            .prop_map(|(pane_slot, tab_slot)| UiAction::CloseTab { pane_slot, tab_slot }),
        2 => (0usize..SAVE_SLOT_COUNT).prop_map(UiAction::SaveActiveToSlot),
        2 => (0usize..3, 0u32..10_000).prop_map(|(pub_slot, rkey_seed)| {
            UiAction::RecordPublishedPost {
                pub_slot,
                rkey_seed,
            }
        }),
        2 => (0usize..2, 0u32..10_000).prop_map(|(pub_slot, draft_seed)| {
            UiAction::RecordSubstackDraft {
                pub_slot,
                draft_seed,
            }
        }),
        4 => (0usize..4, 0usize..6, 0usize..4, arb_drop_zone()).prop_map(
            |(from_pane_slot, from_tab_slot, to_pane_slot, zone)| UiAction::DragTab {
                from_pane_slot,
                from_tab_slot,
                to_pane_slot,
                zone,
            }
        ),
        3 => any::<bool>().prop_map(|vertical| UiAction::SplitPaneKeyboard { vertical }),
        2 => Just(UiAction::FocusNextPane),
        2 => (0usize..4).prop_map(UiAction::FocusPaneClick),
        2 => Just(UiAction::NextTabKeyboard),
        2 => Just(UiAction::CloseTabKeyboard),
        2 => arb_unsaved_choice().prop_map(UiAction::CloseCurrentPane),
        2 => arb_unsaved_choice().prop_map(UiAction::KeepOnlyCurrentPane),
        3 => arb_link_action_choice().prop_map(UiAction::ActivateLink),
    ]
}

fn arb_link_action_choice() -> impl Strategy<Value = LinkActionChoice> {
    prop_oneof![
        2 => (0usize..2).prop_map(LinkActionChoice::ExternalUrl),
        3 => (0usize..FIXTURES.len()).prop_map(LinkActionChoice::RelativeFixture),
        2 => (0usize..FIXTURES.len()).prop_map(LinkActionChoice::AbsoluteFixture),
        2 => (0usize..FIXTURES.len()).prop_map(LinkActionChoice::FileUriFixture),
        2 => Just(LinkActionChoice::BinaryPdf),
        2 => Just(LinkActionChoice::MissingRelative),
    ]
}

fn arb_chrome_action() -> impl Strategy<Value = UiAction> {
    prop_oneof![
        3 => prop_oneof![
            Just((1380u16, 900u16)),
            Just((1280u16, 800u16)),
            Just((820u16, 1180u16)),
            Just((768u16, 1024u16)),
            Just((390u16, 844u16)),
            Just((375u16, 812u16)),
            Just((320u16, 568u16)),
            Just((800u16, 360u16)),
        ]
        .prop_map(|(width, height)| UiAction::ResizeWindow { width, height }),
        2 => prop_oneof![
            Just((0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32)),
            Just((44.0, 0.0, 24.0, 0.0, 0.0)),
            Just((44.0, 0.0, 24.0, 0.0, 280.0)),
            Just((24.0, 48.0, 20.0, 48.0, 220.0)),
            Just((-12.0, f32::NAN, f32::INFINITY, -0.5, f32::NEG_INFINITY)),
        ]
        .prop_map(|(top, right, bottom, left, ime_bottom)| {
            UiAction::SetSafeInsets(folio_ui::SafeInsets {
                top,
                right,
                bottom,
                left,
                ime_bottom,
            })
        }),
        2 => prop_oneof![
            Just(1.0_f32),
            Just(1.5_f32),
            Just(2.0_f32),
            Just(2.625_f32),
            Just(3.0_f32),
            Just(3.5_f32),
            Just(0.0_f32),
            Just(-2.0_f32),
            Just(f32::NAN),
            Just(f32::INFINITY),
        ]
        .prop_map(UiAction::SetDisplayScale),
        2 => (
            prop_oneof![Just(SystemAppearance::Light), Just(SystemAppearance::Dark)],
            any::<bool>(),
        )
            .prop_map(|(appearance, via_worker_event)| UiAction::SetSystemAppearance {
                appearance,
                via_worker_event,
            }),
        2 => Just(UiAction::ToggleWorkbench),
        2 => Just(UiAction::ToggleOutline),
        3 => prop_oneof![
            Just(LeftDrawer::Outline),
            Just(LeftDrawer::Search),
            Just(LeftDrawer::Spelling),
        ]
        .prop_map(UiAction::SelectLeftDrawer),
        2 => Just(UiAction::ToggleRightPanel),
        2 => prop_oneof![
            Just(RightDrawer::DocumentCitations),
            Just(RightDrawer::AllBookmarks),
            Just(RightDrawer::Entities),
        ]
        .prop_map(UiAction::SelectRightDrawer),
        2 => prop_oneof![
            Just(LibraryFilter::All),
            Just(LibraryFilter::Bookmarks),
            Just(LibraryFilter::History),
        ]
        .prop_map(UiAction::SetLibraryFilter),
        2 => Just(UiAction::ToggleFileMenu),
        2 => prop_oneof![
            Just(FileMenuSubmenu::None),
            Just(FileMenuSubmenu::Recent),
            Just(FileMenuSubmenu::Import),
            Just(FileMenuSubmenu::Export),
        ]
        .prop_map(UiAction::SetFileSubmenu),
        1 => Just(UiAction::ClearRecentFiles),
        2 => Just(UiAction::OpenOrToggleSettings),
        2 => prop_oneof![
            Just(SettingsTab::Typography),
            Just(SettingsTab::Writing),
            Just(SettingsTab::Author),
            Just(SettingsTab::Citations),
            Just(SettingsTab::Integrations),
            Just(SettingsTab::Updates),
        ]
        .prop_map(UiAction::SelectSettingsTab),
        3 => arb_typo_mutation().prop_map(UiAction::MutateSetting),
        1 => any::<bool>().prop_map(UiAction::ToggleLocalFirefoxArchive),
        1 => any::<bool>().prop_map(UiAction::ToggleLocalChromeArchive),
        1 => any::<bool>().prop_map(UiAction::ToggleAutoCheckUpdates),
        1 => any::<bool>().prop_map(|signed_in| UiAction::SetFirefoxSyncSession { signed_in }),
        1 => any::<bool>().prop_map(UiAction::ToggleFirefoxSyncEnabled),
        3 => (any::<bool>(), prop_oneof![1 => Just(0u8), 2 => Just(1u8), 2 => Just(2u8)])
            .prop_map(|(signed_in, pub_set)| UiAction::SetAtprotoSession { signed_in, pub_set }),
        1 => any::<bool>().prop_map(UiAction::ToggleAtprotoPublishingEnabled),
        4 => prop_oneof![1 => Just(0u8), 2 => Just(1u8), 2 => Just(2u8)]
            .prop_map(|pub_set| UiAction::SetSubstackPublications { pub_set }),
        1 => (0usize..3).prop_map(UiAction::RemoveSubstackPublication),
        1 => prop_oneof![
            Just(SubstackWizardOpKind::Open),
            (0u8..3).prop_map(SubstackWizardOpKind::SwitchStep),
            any::<bool>().prop_map(SubstackWizardOpKind::SwitchBrowser),
            Just(SubstackWizardOpKind::Cancel),
        ]
        .prop_map(UiAction::SubstackWizardOp),
        1 => any::<bool>().prop_map(UiAction::ToggleSubstackPublishingEnabled),
        6 => arb_publish_workflow_action(),
        2 => prop_oneof![
            Just(None),
            (0usize..3).prop_map(Some),
        ]
        .prop_map(UiAction::HoverLink),
        3 => Just(UiAction::PressEscape),
    ]
}

fn arb_app_update_action() -> impl Strategy<Value = UiAction> {
    prop_oneof![
        2 => (any::<bool>(), any::<bool>())
            .prop_map(|(enabled, writable)| AppUpdateOp::Configure { enabled, writable }),
        2 => Just(AppUpdateOp::CheckNow),
        1 => Just(AppUpdateOp::AutoCheckTick),
        3 => (
            any::<bool>(),
            any::<bool>(),
            prop_oneof![
                Just(UpdateCheckResultKind::UpToDate),
                (0u8..3).prop_map(UpdateCheckResultKind::Available),
                Just(UpdateCheckResultKind::Error),
            ],
        )
            .prop_map(|(stale_seq, manual, outcome)| AppUpdateOp::CheckFinished {
                stale_seq,
                manual,
                outcome,
            }),
        2 => Just(AppUpdateOp::TogglePopover),
        1 => Just(AppUpdateOp::ClosePopover),
        2 => Just(AppUpdateOp::SkipAvailableVersion),
        2 => Just(AppUpdateOp::StartInstall),
        2 => (any::<bool>(), 0u8..=100u8)
            .prop_map(|(stale_seq, pct)| AppUpdateOp::InstallProgress { stale_seq, pct }),
        2 => Just(AppUpdateOp::CancelInstall),
        2 => (any::<bool>(), any::<bool>())
            .prop_map(|(stale_seq, ok)| AppUpdateOp::InstallFinished { stale_seq, ok }),
    ]
    .prop_map(UiAction::AppUpdateOp)
}

fn arb_session_timer_action() -> impl Strategy<Value = UiAction> {
    prop_oneof![
        2 => Just(SessionTimerOp::TogglePopover),
        3 => Just(SessionTimerOp::ToggleStartPause),
        2 => prop_oneof![Just(25u32), Just(45u32), Just(1u32)]
            .prop_map(SessionTimerOp::StartPreset),
        2 => prop_oneof![Just(0u32), Just(1u32), Just(5u32), Just(15u32)]
            .prop_map(SessionTimerOp::StartCustom),
        2 => (
            prop_oneof![Just(SessionTargetKind::Words), Just(SessionTargetKind::Pages)],
            prop_oneof![Just(0u32), Just(50u32), Just(250u32), Just(2u32)],
        )
            .prop_map(|(kind, goal)| SessionTimerOp::SetTarget { kind, goal }),
        1 => Just(SessionTimerOp::ClearTarget),
        2 => Just(SessionTimerOp::ResetClock),
        2 => Just(SessionTimerOp::ResetSessionStats),
        3 => prop_oneof![Just(1u8), Just(5u8), Just(60u8)].prop_map(SessionTimerOp::Tick),
    ]
    .prop_map(UiAction::SessionTimerOp)
}

fn arb_video_and_motion_action(include_motion: bool) -> impl Strategy<Value = UiAction> {
    let w_motion = if include_motion { 12 } else { 2 };
    let video = prop_oneof![
        2 => (0usize..6, 0usize..2)
            .prop_map(|(after_slot, clip_idx)| VideoFixtureOp::InsertVideo { after_slot, clip_idx }),
        2 => (0usize..6, 0usize..2)
            .prop_map(|(block_slot, clip_idx)| VideoFixtureOp::EditRawPath { block_slot, clip_idx }),
        2 => (0usize..6).prop_map(|block_slot| VideoFixtureOp::TogglePlay { block_slot }),
        2 => (0usize..6, 0u8..=12u8)
            .prop_map(|(block_slot, tenths)| VideoFixtureOp::Seek { block_slot, tenths }),
        2 => (0usize..6).prop_map(|block_slot| VideoFixtureOp::ToggleMute { block_slot }),
        2 => Just(VideoFixtureOp::Tick),
        1 => (0usize..6).prop_map(|block_slot| VideoFixtureOp::DeleteVideo { block_slot }),
    ]
    .prop_map(UiAction::VideoFixtureOp);
    let motion = prop_oneof![
        4 => (1u8..=4u8).prop_map(MotionOp::StepMs),
        3 => Just(MotionOp::StepToRest),
        3 => Just(MotionOp::FocusVeilTimeout),
        3 => Just(MotionOp::FocusVeilWake),
    ]
    .prop_map(UiAction::MotionOp);
    prop_oneof![
        6 => video,
        w_motion => motion,
    ]
}

fn arb_live_chrome_action(include_motion: bool) -> impl Strategy<Value = UiAction> {
    prop_oneof![
        4 => arb_app_update_action(),
        4 => arb_session_timer_action(),
        4 => arb_video_and_motion_action(include_motion),
    ]
}

fn arb_palette_command() -> impl Strategy<Value = PaletteCommandId> {
    prop_oneof![
        5 => (0usize..PALETTE_SMART_TOGGLE_COMMANDS.len())
            .prop_map(|i| PALETTE_SMART_TOGGLE_COMMANDS[i]),
        3 => (0usize..PALETTE_GUARDED_COMMANDS.len())
            .prop_map(|i| PALETTE_GUARDED_COMMANDS[i]),
        3 => (0usize..PALETTE_GENERAL_COMMANDS.len())
            .prop_map(|i| PALETTE_GENERAL_COMMANDS[i]),
    ]
}

fn arb_palette_action() -> impl Strategy<Value = UiAction> {
    prop_oneof![
        3 => prop_oneof![Just(PaletteHotkey::CtrlShiftP), Just(PaletteHotkey::AltX)]
            .prop_map(UiAction::PaletteHotkey),
        2 => (0usize..PALETTE_QUERIES.len(), -5i8..=5i8).prop_map(|(query_idx, nav_delta)| {
            UiAction::PaletteQueryAndNav {
                query_idx,
                nav_delta,
            }
        }),
        10 => (arb_palette_command(), any::<bool>()).prop_map(|(cmd, via_search_submit)| {
            UiAction::PaletteRunCommand {
                cmd,
                via_search_submit,
            }
        }),
        2 => prop_oneof![1u16..=6, 24u16..=168].prop_map(UiAction::AdvancePaletteClockHours),
    ]
}

fn arb_script_element_kind() -> impl Strategy<Value = ScriptElementKind> {
    (0usize..ScriptElementKind::ALL.len()).prop_map(|i| ScriptElementKind::ALL[i])
}

fn arb_screenwriting_action() -> impl Strategy<Value = UiAction> {
    prop_oneof![
        8 => (arb_script_element_kind(), 0usize..12).prop_map(|(kind, text_seed)| {
            UiAction::InsertScriptBlock { kind, text_seed }
        }),
        4 => Just(UiAction::SmartTab),
        4 => (0usize..8).prop_map(|block_seed| UiAction::ToggleDualDialogue { block_seed }),
        4 => (0usize..8, 0usize..6, any::<bool>()).prop_map(
            |(block_seed, text_seed, forward)| UiAction::AltLineCycle {
                block_seed,
                text_seed,
                forward,
            }
        ),
        3 => (0usize..6, 0usize..6, any::<bool>()).prop_map(
            |(old_seed, new_seed, include_actions)| UiAction::RenameCharacter {
                old_seed,
                new_seed,
                include_actions,
            }
        ),
        4 => (0usize..8, 0usize..16).prop_map(|(section_seed, target_seed)| {
            UiAction::DragOutlineSection {
                section_seed,
                target_seed,
            }
        }),
        4 => (0usize..14).prop_map(|scope_seed| UiAction::SetSearchBlockScope { scope_seed }),
        2 => Just(UiAction::TogglePageBreaks),
        3 => (0usize..8).prop_map(|block_seed| UiAction::ToggleSpeakerFocus { block_seed }),
        3 => (0usize..8).prop_map(|title_seed| UiAction::EditTitlePage { title_seed }),
        5 => (0usize..6, prop::option::of(0usize..4)).prop_map(|(name_seed, display_seed)| {
            UiAction::InsertEntityTag {
                name_seed,
                display_seed,
            }
        }),
        4 => (0usize..6, 0u8..4).prop_map(|(name_seed, category_idx)| {
            UiAction::CreateEntityViaAutocomplete {
                name_seed,
                category_idx,
            }
        }),
        4 => (
            0usize..6,
            0usize..6,
            0u8..4,
            prop::option::of(0usize..4),
            any::<bool>(),
            any::<bool>(),
        )
            .prop_map(
                |(
                    target_seed,
                    new_name_seed,
                    category_idx,
                    alias_seed,
                    case_sensitive,
                    include_prose,
                )| {
                    UiAction::EditOrAddEntity {
                        target_seed,
                        new_name_seed,
                        category_idx,
                        alias_seed,
                        case_sensitive,
                        include_prose,
                    }
                },
            ),
        4 => (0usize..12).prop_map(|block_slot| UiAction::ToggleBlockFlag {
            block_slot,
            flag_idx: 3, // BlockFlags::OMITTED
        }),
    ]
}

struct ProfileWeights {
    workspace: u32,
    edit: u32,
    search: u32,
    keymap_kill: u32,
    md_raw: u32,
    spell: u32,
    cite: u32,
    doc_map: u32,
    tick: u32,
    chrome: u32,
    palette: u32,
    relaunch: u32,
    screenplay: u32,
    live_chrome: u32,
}

fn profile_weights(profile: SwarmProfile) -> ProfileWeights {
    match profile {
        SwarmProfile::Balanced => ProfileWeights {
            workspace: 10,
            edit: 12,
            search: 10,
            keymap_kill: 8,
            md_raw: 7,
            spell: 8,
            cite: 8,
            doc_map: 6,
            tick: 5,
            chrome: 6,
            palette: 9,
            relaunch: 2,
            screenplay: 11,
            live_chrome: 6,
        },
        SwarmProfile::SearchHeavy => ProfileWeights {
            workspace: 8,
            edit: 13,
            search: 36,
            keymap_kill: 4,
            md_raw: 4,
            spell: 4,
            cite: 4,
            doc_map: 5,
            tick: 2,
            chrome: 4,
            palette: 6,
            relaunch: 2,
            screenplay: 8,
            live_chrome: 2,
        },
        SwarmProfile::EditAndKillRingHeavy => ProfileWeights {
            workspace: 7,
            edit: 20,
            search: 4,
            keymap_kill: 28,
            md_raw: 18,
            spell: 4,
            cite: 2,
            doc_map: 2,
            tick: 1,
            chrome: 2,
            palette: 5,
            relaunch: 1,
            screenplay: 8,
            live_chrome: 4,
        },
        SwarmProfile::CiteAndSpellHeavy => ProfileWeights {
            workspace: 7,
            edit: 9,
            search: 5,
            keymap_kill: 4,
            md_raw: 5,
            spell: 24,
            cite: 24,
            doc_map: 2,
            tick: 4,
            chrome: 3,
            palette: 5,
            relaunch: 2,
            screenplay: 7,
            live_chrome: 2,
        },
        SwarmProfile::DocMapAndConcurrencyHeavy => ProfileWeights {
            workspace: 7,
            edit: 13,
            search: 16,
            keymap_kill: 4,
            md_raw: 4,
            spell: 7,
            cite: 5,
            doc_map: 22,
            tick: 10,
            chrome: 3,
            palette: 4,
            relaunch: 1,
            screenplay: 7,
            live_chrome: 2,
        },
        SwarmProfile::TilingHeavy
        | SwarmProfile::ChromeAndRelaunch
        | SwarmProfile::ScreenplayHeavy
        | SwarmProfile::AutosaveAndDurability
        | SwarmProfile::MotionAndLiveChrome => profile_weights_secondary(profile),
    }
}

fn profile_weights_secondary(profile: SwarmProfile) -> ProfileWeights {
    match profile {
        SwarmProfile::TilingHeavy => ProfileWeights {
            workspace: 38,
            edit: 12,
            search: 8,
            keymap_kill: 7,
            md_raw: 4,
            spell: 4,
            cite: 4,
            doc_map: 4,
            tick: 2,
            chrome: 4,
            palette: 6,
            relaunch: 2,
            screenplay: 5,
            live_chrome: 2,
        },
        SwarmProfile::ChromeAndRelaunch => ProfileWeights {
            workspace: 10,
            edit: 8,
            search: 7,
            keymap_kill: 5,
            md_raw: 5,
            spell: 5,
            cite: 5,
            doc_map: 4,
            tick: 3,
            chrome: 14,
            palette: 16,
            relaunch: 9,
            screenplay: 6,
            live_chrome: 10,
        },
        SwarmProfile::ScreenplayHeavy => ProfileWeights {
            workspace: 8,
            edit: 12,
            search: 8,
            keymap_kill: 4,
            md_raw: 4,
            spell: 6,
            cite: 3,
            doc_map: 6,
            tick: 4,
            chrome: 5,
            palette: 5,
            relaunch: 3,
            screenplay: 36,
            live_chrome: 2,
        },
        SwarmProfile::AutosaveAndDurability => ProfileWeights {
            workspace: 16,
            edit: 24,
            search: 3,
            keymap_kill: 4,
            md_raw: 3,
            spell: 2,
            cite: 2,
            doc_map: 2,
            tick: 2,
            chrome: 6,
            palette: 3,
            relaunch: 30,
            screenplay: 4,
            live_chrome: 4,
        },
        SwarmProfile::MotionAndLiveChrome => ProfileWeights {
            workspace: 8,
            edit: 10,
            search: 6,
            keymap_kill: 4,
            md_raw: 8,
            spell: 5,
            cite: 4,
            doc_map: 4,
            tick: 3,
            chrome: 14,
            palette: 6,
            relaunch: 6,
            screenplay: 4,
            live_chrome: 32,
        },
        _ => unreachable!(),
    }
}

fn arb_unsaved_choice() -> impl Strategy<Value = UnsavedChoice> {
    prop_oneof![
        Just(UnsavedChoice::Save),
        Just(UnsavedChoice::DontSave),
        Just(UnsavedChoice::Cancel),
    ]
}

fn arb_durability_and_relaunch_action(open_choices: usize) -> impl Strategy<Value = UiAction> {
    prop_oneof![
        5 => prop_oneof![Just(100u64), Just(250), Just(400), Just(500), Just(800), Just(1_200)]
            .prop_map(UiAction::AdvanceClockMs),
        4 => (0usize..FIXTURES.len(), 1u16..999)
            .prop_map(|(slot, marker)| UiAction::ExternalDiskModify { slot, marker }),
        3 => (0usize..FIXTURES.len(), any::<bool>())
            .prop_map(|(slot, reload)| UiAction::ResolveExternalDiskConflict { slot, reload }),
        2 => (0usize..4, 0usize..6, arb_unsaved_choice()).prop_map(
            |(pane_slot, tab_slot, choice)| UiAction::CloseTabWithChoice {
                pane_slot,
                tab_slot,
                choice,
            }
        ),
        2 => (arb_unsaved_choice(), any::<bool>()).prop_map(|(choice, via_window_close)| {
            UiAction::RequestQuitWithChoice {
                choice,
                via_window_close,
            }
        }),
        3 => prop::option::of(0usize..open_choices)
            .prop_map(|cli_slot| UiAction::Relaunch { cli_slot }),
        3 => Just(UiAction::NewTab),
        2 => Just(UiAction::SaveActiveInPlace),
        3 => (0usize..2).prop_map(UiAction::SaveActiveToSlot),
        4 => (0usize..3, 0u32..10_000).prop_map(|(pub_slot, rkey_seed)| {
            UiAction::RecordPublishedPost {
                pub_slot,
                rkey_seed,
            }
        }),
        4 => (0usize..2, 0u32..10_000).prop_map(|(pub_slot, draft_seed)| {
            UiAction::RecordSubstackDraft {
                pub_slot,
                draft_seed,
            }
        }),
        2 => (any::<bool>(), prop_oneof![1 => Just(0u8), 2 => Just(1u8), 2 => Just(2u8)])
            .prop_map(|(signed_in, pub_set)| UiAction::SetAtprotoSession { signed_in, pub_set }),
        3 => prop_oneof![1 => Just(0u8), 2 => Just(1u8), 2 => Just(2u8)]
            .prop_map(|pub_set| UiAction::SetSubstackPublications { pub_set }),
        5 => arb_publish_workflow_action(),
        2 => any::<bool>().prop_map(UiAction::SetAutosaveIoFailure),
    ]
}

pub fn arb_ui_action(profile: SwarmProfile) -> impl Strategy<Value = UiAction> {
    let w = profile_weights(profile);
    let open_choices = FIXTURES.len() + SAVE_SLOT_COUNT;
    prop_oneof![
        w.workspace => arb_workspace_and_tiling_action(),
        w.edit => arb_core_edit_action(),
        w.search => arb_search_action(),
        w.keymap_kill => arb_keymap_and_kill_action(),
        w.md_raw => arb_markdown_and_raw_action(),
        w.spell => arb_spell_action(),
        w.cite => arb_citation_action(),
        w.doc_map => arb_doc_map_action(profile.uses_large_fixture()),
        w.tick => Just(UiAction::DrainWorkerEvents),
        w.chrome => arb_chrome_action(),
        w.palette => arb_palette_action(),
        w.relaunch => arb_durability_and_relaunch_action(open_choices),
        w.screenplay => arb_screenwriting_action(),
        w.live_chrome => arb_live_chrome_action(profile.uses_live_motion()),
    ]
}

pub fn arb_trace_for(profile: SwarmProfile) -> impl Strategy<Value = Vec<UiAction>> {
    let range = if profile.uses_large_fixture() {
        12..28
    } else {
        16..44
    };
    prop::collection::vec(arb_ui_action(profile), range)
}
